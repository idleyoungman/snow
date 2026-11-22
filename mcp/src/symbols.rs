//! The names of a program's functions, from the ELF file Retro68 writes next
//! to a build (`Program.code.bin.gdb`), and where its code is in the guest.
//!
//! A program is linked at addresses from 0 and loaded as CODE segments, each
//! a resource of its own that the Segment Loader puts where it likes. So an
//! address in the guest is a segment's start, which the guest's resource maps
//! say ([`snow_core::util::mac::CodeSegment`]), and an offset into it, and the
//! ELF file has the segment's section and the symbols in it.
//!
//! The ELF file is read by hand, for the little of it that is needed: 32-bit
//! big-endian, the section headers, and the symbol table.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{Value, json};
use snow_core::util::mac::CodeSegment;

use crate::elf::{ElfFile, c_string};
use crate::lines::{LineTable, Strings};

/// A line of source: the file, as the build has it (a full path), and the line
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLine {
    pub file: String,
    pub line: u32,
}

impl SourceLine {
    /// `looptest.c:233`: the file without its directories
    pub fn short(&self) -> String {
        format!(
            "{}:{}",
            self.file.rsplit('/').next().unwrap_or(&self.file),
            self.line
        )
    }

    /// The text of the line, trimmed, read from the file on the host, if it is
    /// there: the build's path is where the program was built
    pub fn text(&self) -> Option<String> {
        let source = std::fs::read(&self.file).ok()?;
        let line = source
            .split(|&b| b == b'\n')
            .nth(usize::try_from(self.line).ok()?.checked_sub(1)?)?;
        Some(String::from_utf8_lossy(line).trim().to_string())
    }
}

/// Names addresses, and addresses names: what the debugger asks of symbols
pub trait Symbolize {
    /// `Name+0x1E` for an address in a function, or `Name` at its start
    fn name_of(&self, address: u32) -> Option<String>;
    /// The address of a function, in the guest
    fn address_of(&self, name: &str) -> Option<u32>;
    /// The line of source an address is, if the program was built with `-g`
    fn line_of(&self, _address: u32) -> Option<SourceLine> {
        None
    }
    /// The address of the code of a line of a file, and the line that has it: the
    /// one asked for, or the next that has code. `file` can be the end of the
    /// file's path: `looptest.c`, or `testapp/looptest.c`.
    fn address_of_line(&self, _file: &str, _line: u32) -> Option<(u32, u32)> {
        None
    }
}

/// No symbols
impl Symbolize for () {
    fn name_of(&self, _: u32) -> Option<String> {
        None
    }
    fn address_of(&self, _: &str) -> Option<u32> {
        None
    }
}

/// A section of code in the ELF file, which is one CODE segment
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeSection {
    /// The CODE resource's ID
    pub segment: i16,
    /// The address the section is linked at
    pub vma: u32,
    pub size: u32,
}

/// A symbol in a section of code
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    /// The address it is linked at
    pub address: u32,
    /// 0 for a label without a size
    pub size: u32,
    /// The segment it is in
    pub segment: i16,
}

/// A global variable: a symbol in the program's data or bss
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Global {
    pub name: String,
    /// The address it is linked at
    pub address: u32,
    pub size: u32,
}

/// The program's globals, which a multi-segment program keeps in its A5
/// world: the data and then the bss end where A5 points, so a global is at
/// `A5 - (end - address)`, `end` being the link address of the end of the bss
/// (Retro68's relocate.c: `data_displacement = a5 - _ebss`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Data {
    pub globals: Vec<Global>,
    pub end: u32,
}

/// What is in an ELF file that matters here
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elf {
    pub sections: Vec<CodeSection>,
    /// In the order of the file's symbol table
    pub symbols: Vec<Symbol>,
    /// The global variables, if the program keeps them in its A5 world (is
    /// multi-segment: the linker says so with the symbol `_MULTISEG_APP`)
    pub data: Option<Data>,
    /// The source lines, if the program has debug info and it could be read
    pub lines: Option<LineTable>,
    /// Why there are no lines, or what is missing from them
    pub lines_note: Option<String>,
}

/// The CODE segment a section of this name is, if it is one: `.code00002` is
/// CODE 2, and `.text`, which a single-segment program has, is CODE 1
fn segment_of(name: &str) -> Option<i16> {
    if name == ".text" {
        return Some(1);
    }
    name.strip_prefix(".code")?.parse().ok()
}

/// Reads the code sections and the function symbols of a 32-bit big-endian ELF
pub fn parse_elf(bytes: &[u8]) -> Result<Elf> {
    let file = ElfFile::parse(bytes)?;

    let mut sections = Vec::new();
    // Section index to segment, for the symbols
    let mut segment_of_section = BTreeMap::new();
    for (i, section) in file.sections.iter().enumerate() {
        // Program bits: SHT_PROGBITS. `.strippedmacsbugnames` has none.
        if let (1, Some(segment)) = (section.kind, segment_of(&section.name)) {
            sections.push(CodeSection {
                segment,
                vma: section.addr,
                size: section.size,
            });
            segment_of_section.insert(i as u16, segment);
        }
    }
    // `.data` is program bits and `.bss` is NOBITS (8)
    let mut data_sections = BTreeMap::new();
    for (i, section) in file.sections.iter().enumerate() {
        if matches!(
            (section.kind, section.name.as_str()),
            (1, ".data") | (8, ".bss")
        ) {
            data_sections.insert(i as u16, section);
        }
    }
    let end = data_sections.values().map(|s| s.addr + s.size).max();
    let symtab = file
        .sections
        .iter()
        .find(|s| s.kind == 2)
        .context("the ELF file has no symbol table: was it stripped?")?;
    let strings = file
        .sections
        .get(symtab.link as usize)
        .context("the symbol table has no string table")?;
    let strings = file.data(strings)?;

    let mut symbols = Vec::new();
    let mut globals = Vec::new();
    let mut multiseg = false;
    for entry in file.data(symtab)?.chunks_exact(16) {
        let name_at = u32::from_be_bytes([entry[0], entry[1], entry[2], entry[3]]) as usize;
        let address = u32::from_be_bytes([entry[4], entry[5], entry[6], entry[7]]);
        let size = u32::from_be_bytes([entry[8], entry[9], entry[10], entry[11]]);
        let kind = entry[12] & 0x0F;
        let section = u16::from_be_bytes([entry[14], entry[15]]);
        if data_sections.contains_key(&section) && matches!(kind, 0 | 1) && size != 0 {
            let name = c_string(strings, name_at)?;
            if !name.is_empty() && !name.starts_with(['.', '$']) {
                globals.push(Global {
                    name,
                    address,
                    size,
                });
            }
            continue;
        }
        // An absolute symbol, 1 if the program is multi-segment
        if section == 0xFFF1 && address == 1 && c_string(strings, name_at)? == "_MULTISEG_APP" {
            multiseg = true;
        }
        // Functions and labels in code: not sections, files, or data
        let Some(&segment) = segment_of_section.get(&section) else {
            continue;
        };
        if !matches!(kind, 0 | 2) {
            continue;
        }
        let name = c_string(strings, name_at)?;
        // Local labels and the assembler's own
        if name.is_empty() || name.starts_with('.') || name.starts_with('$') {
            continue;
        }
        symbols.push(Symbol {
            name,
            address,
            size,
            segment,
        });
    }
    let (lines, lines_note) = read_lines(&file);
    let data = end.filter(|_| multiseg).map(|end| Data { globals, end });
    Ok(Elf {
        sections,
        symbols,
        data,
        lines,
        lines_note,
    })
}

/// The line table of an ELF file, if it has one that can be read: what is
/// wrong with it is said, and doesn't stop the symbols
fn read_lines(file: &ElfFile) -> (Option<LineTable>, Option<String>) {
    let section = |name| file.section_data(name).ok().flatten();
    let Some(debug_line) = section(".debug_line") else {
        return (
            None,
            Some("no .debug_line: build the program with -g for source lines".to_string()),
        );
    };
    let strings = Strings {
        debug_str: section(".debug_str"),
        debug_line_str: section(".debug_line_str"),
    };
    match LineTable::parse(debug_line, strings) {
        Ok(table) if table.row_count() == 0 => (None, Some("the line table is empty".to_string())),
        Ok(table) => {
            let note = (table.skipped_units() > 0).then(|| {
                format!(
                    "{} units left out: their files' names are in .debug_line_str, which the \
                     linker dropped (the program's own are not)",
                    table.skipped_units()
                )
            });
            (Some(table), note)
        }
        Err(e) => (
            None,
            Some(format!("the line table couldn't be read: {e:#}")),
        ),
    }
}

/// The symbols of a program, and where its segments are in the guest
#[derive(Debug, Clone)]
pub struct SymbolTable {
    /// The name the program has when it runs, which the guest calls it
    pub application: String,
    pub file: PathBuf,
    sections: Vec<CodeSection>,
    /// By link address
    symbols: Vec<Symbol>,
    /// The guest address of the first instruction of each loaded segment
    starts: BTreeMap<i16, u32>,
    lines: Option<LineTable>,
    lines_note: Option<String>,
    data: Option<Data>,
    /// The program's A5, where its globals are placed
    a5: Option<u32>,
}

impl SymbolTable {
    pub fn new(application: &str, file: &Path, mut elf: Elf) -> Self {
        elf.symbols.sort_by_key(|s| (s.address, s.name.clone()));
        Self {
            application: application.to_owned(),
            file: file.to_owned(),
            sections: elf.sections,
            symbols: elf.symbols,
            starts: BTreeMap::new(),
            lines: elf.lines,
            lines_note: elf.lines_note,
            data: elf.data,
            a5: None,
        }
    }

    /// Takes where the program's A5 world is now: None if it isn't known, and
    /// then the globals have no address
    pub fn place_a5(&mut self, a5: Option<u32>) {
        self.a5 = a5;
    }

    /// The address in the guest of a global variable of the program, and its
    /// size, if the program's A5 is known
    pub fn global(&self, name: &str) -> Option<(u32, u32)> {
        let (data, a5) = (self.data.as_ref()?, self.a5?);
        let global = data.globals.iter().find(|g| g.name == name)?;
        Some((a5.wrapping_sub(data.end - global.address), global.size))
    }

    /// Takes where the segments are now: those that aren't loaded are gone
    pub fn place(&mut self, segments: &[CodeSegment]) {
        self.starts = segments
            .iter()
            .filter_map(|s| s.start.map(|start| (s.id, start)))
            .filter(|(id, _)| self.sections.iter().any(|sec| sec.segment == *id))
            .collect();
    }

    /// Whether any of the program's segments is placed
    pub fn is_placed(&self) -> bool {
        !self.starts.is_empty()
    }

    pub const fn symbol_count(&self) -> usize {
        self.symbols.len()
    }

    /// The guest address of a symbol, if its segment is loaded
    fn runtime(&self, symbol: &Symbol) -> Option<u32> {
        let section = self.sections.iter().find(|s| s.segment == symbol.segment)?;
        let start = self.starts.get(&symbol.segment)?;
        Some(start.wrapping_add(symbol.address.wrapping_sub(section.vma)))
    }

    /// The symbols that are placed, with their guest addresses, by address
    pub fn placed(&self) -> Vec<(u32, &Symbol)> {
        let mut placed: Vec<_> = self
            .symbols
            .iter()
            .filter_map(|s| self.runtime(s).map(|a| (a, s)))
            .collect();
        placed.sort_by_key(|(a, s)| (*a, s.name.clone()));
        placed
    }

    /// The address a guest address is linked at, if it is in the code of a
    /// segment that is loaded
    fn link_of(&self, address: u32) -> Option<(&CodeSection, u32)> {
        self.sections.iter().find_map(|section| {
            let start = *self.starts.get(&section.segment)?;
            let offset = address.wrapping_sub(start);
            // Lazily: an address below the segment wraps to a huge offset
            (offset < section.size).then(|| (section, section.vma + offset))
        })
    }

    /// The guest address of a linked address, if its segment is loaded
    fn runtime_of(&self, link: u32) -> Option<u32> {
        let section = self
            .sections
            .iter()
            .find(|s| (s.vma..s.vma + s.size).contains(&link))?;
        Some(
            self.starts
                .get(&section.segment)?
                .wrapping_add(link - section.vma),
        )
    }

    /// The function an address is in, and how far into it
    pub fn locate(&self, address: u32) -> Option<(&Symbol, u32)> {
        let (section, link) = self.link_of(address)?;
        // The last symbol of the segment at or before it
        let symbol = self
            .symbols
            .iter()
            .filter(|s| s.segment == section.segment && s.address <= link)
            .max_by_key(|s| s.address)?;
        // A function ends where its size says; a label without one, at the end
        // of the section
        if symbol.size != 0 && link >= symbol.address + symbol.size {
            return None;
        }
        Some((symbol, link - symbol.address))
    }

    /// What the table says of itself
    pub fn status(&self) -> Value {
        let segments: Vec<Value> = self
            .sections
            .iter()
            .map(|s| {
                json!({
                    "segment": s.segment,
                    "size": s.size,
                    "start": self.starts.get(&s.segment).map(|a| format!("${a:08X}")),
                })
            })
            .collect();
        json!({
            "application": self.application,
            "file": self.file,
            "symbols": self.symbols.len(),
            "lines": self.lines.as_ref().map(LineTable::row_count),
            "lines_note": self.lines_note,
            "placed": self.is_placed(),
            "globals": self.data.as_ref().map(|d| d.globals.len()),
            "a5": self.a5.map(|a| format!("${a:08X}")),
            "segments": segments,
        })
    }
}

impl Symbolize for SymbolTable {
    fn name_of(&self, address: u32) -> Option<String> {
        self.locate(address).map(|(s, offset)| {
            if offset == 0 {
                s.name.clone()
            } else {
                format!("{}+0x{offset:X}", s.name)
            }
        })
    }

    fn address_of(&self, name: &str) -> Option<u32> {
        self.symbols
            .iter()
            .filter(|s| s.name == name)
            .find_map(|s| self.runtime(s))
            .or_else(|| self.global(name).map(|(address, _)| address))
    }

    fn line_of(&self, address: u32) -> Option<SourceLine> {
        let (_, link) = self.link_of(address)?;
        let (file, line) = self.lines.as_ref()?.lookup(link)?;
        Some(SourceLine {
            file: file.to_owned(),
            line,
        })
    }

    fn address_of_line(&self, file: &str, line: u32) -> Option<(u32, u32)> {
        let (link, actual) = self.lines.as_ref()?.address_of(file, line)?;
        Some((self.runtime_of(link)?, actual))
    }
}

/// The symbol file of a build: the file itself if it is one, or the one
/// Retro68 writes next to a program (`Program.bin`'s is
/// `Program.code.bin.gdb`)
pub fn symbol_file_of(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?;
    if name.ends_with(".gdb") {
        return Some(path.to_owned());
    }
    let stem = name.strip_suffix(".bin")?;
    let sibling = path.with_file_name(format!("{stem}.code.bin.gdb"));
    sibling.is_file().then_some(sibling)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 32-bit big-endian ELF with these sections, as (name, type, address,
    /// data), and these symbols, as (name, value, size, type, section index)
    fn elf(
        sections: &[(&str, u32, u32, Vec<u8>)],
        symbols: &[(&str, u32, u32, u8, u16)],
    ) -> Vec<u8> {
        let be32 = |v: u32| v.to_be_bytes();
        // Section 0 is the null section; then the given ones, then .symtab,
        // .strtab and .shstrtab
        let mut shstr = vec![0u8];
        let add_name = |table: &mut Vec<u8>, name: &str| -> u32 {
            let at = table.len() as u32;
            table.extend_from_slice(name.as_bytes());
            table.push(0);
            at
        };
        let mut strtab = vec![0u8];
        let mut symtab = vec![0u8; 16];
        for (name, value, size, kind, section) in symbols {
            let at = add_name(&mut strtab, name);
            symtab.extend_from_slice(&be32(at));
            symtab.extend_from_slice(&be32(*value));
            symtab.extend_from_slice(&be32(*size));
            symtab.push(*kind);
            symtab.push(0);
            symtab.extend_from_slice(&section.to_be_bytes());
        }

        // (name offset, type, address, data, link)
        let mut parts: Vec<(u32, u32, u32, Vec<u8>, u32)> = vec![(0, 0, 0, vec![], 0)];
        for (name, kind, addr, data) in sections {
            let n = add_name(&mut shstr, name);
            parts.push((n, *kind, *addr, data.clone(), 0));
        }
        let strtab_index = parts.len() as u32 + 1;
        let n = add_name(&mut shstr, ".symtab");
        parts.push((n, 2, 0, symtab, strtab_index));
        let n = add_name(&mut shstr, ".strtab");
        parts.push((n, 3, 0, strtab, 0));
        let n = add_name(&mut shstr, ".shstrtab");
        parts.push((n, 3, 0, shstr, 0));
        let shstrndx = parts.len() as u16 - 1;

        let mut out = vec![0u8; 52];
        out[..4].copy_from_slice(b"\x7FELF");
        out[4] = 1;
        out[5] = 2;
        let mut offsets = vec![];
        for (_, _, _, data, _) in &parts {
            offsets.push(out.len() as u32);
            out.extend_from_slice(data);
        }
        let shoff = out.len() as u32;
        for (i, (name, kind, addr, data, link)) in parts.iter().enumerate() {
            for v in [
                *name,
                *kind,
                0,
                *addr,
                offsets[i],
                data.len() as u32,
                *link,
                0,
                1,
                0,
            ] {
                out.extend_from_slice(&be32(v));
            }
        }
        out[0x20..0x24].copy_from_slice(&be32(shoff));
        out[0x2E..0x30].copy_from_slice(&40u16.to_be_bytes());
        out[0x30..0x32].copy_from_slice(&(parts.len() as u16).to_be_bytes());
        out[0x32..0x34].copy_from_slice(&shstrndx.to_be_bytes());
        out
    }

    const FUNC: u8 = 2;
    const NOTYPE: u8 = 0;

    /// A program: segment 1 at 0 (0x100 bytes), segment 2 at 0x100 (0x80)
    fn program() -> Vec<u8> {
        elf(
            &[
                (".code00001", 1, 0x0000, vec![0x4E; 0x100]),
                (".code00002", 1, 0x0100, vec![0x4E; 0x80]),
                (".data", 1, 0x0180, vec![0; 8]),
            ],
            &[
                ("_start", 0, 0x20, FUNC, 1),
                ("helper", 0x20, 0x40, FUNC, 1),
                ("tail_label", 0xE0, 0, NOTYPE, 1),
                ("DoMenu", 0x100, 0x40, FUNC, 2),
                ("ShowState", 0x140, 0x30, FUNC, 2),
                ("counter", 0x180, 4, 1, 3),
                (".L1", 0x110, 0, NOTYPE, 2),
                ("file.c", 0, 0, 4, 0xFFF1),
            ],
        )
    }

    #[test]
    fn globals_are_below_a5_by_their_distance_from_the_end_of_the_bss() {
        let mut elf = parse_elf(&program()).unwrap();
        elf.data = Some(Data {
            globals: vec![
                Global {
                    name: "gCount".into(),
                    address: 0xD904,
                    size: 4,
                },
                Global {
                    name: "gLast".into(),
                    address: 0xDD2C,
                    size: 4,
                },
            ],
            end: 0xDD30,
        });
        let mut t = SymbolTable::new("Prog", Path::new("P.gdb"), elf);
        // Without A5 they have no address
        assert_eq!(t.address_of("gCount"), None);
        t.place_a5(Some(0x0050_0000));
        assert_eq!(t.global("gLast"), Some((0x0050_0000 - 4, 4)));
        assert_eq!(t.address_of("gCount"), Some(0x0050_0000 - 0x42C));
        assert_eq!(t.address_of("nothing"), None);
        t.place_a5(None);
        assert_eq!(t.address_of("gLast"), None);
    }

    #[test]
    fn the_text_of_a_line_is_read_from_its_file() {
        let path = std::env::temp_dir().join("snow_mcp_source_text_test.c");
        std::fs::write(&path, "int a;\r\n\tcount++;  \nlast").unwrap();
        let at = |line| SourceLine {
            file: path.to_string_lossy().into(),
            line,
        };
        assert_eq!(at(1).text().as_deref(), Some("int a;"));
        assert_eq!(at(2).text().as_deref(), Some("count++;"));
        assert_eq!(at(3).text().as_deref(), Some("last"));
        assert_eq!(at(4).text(), None);
        assert_eq!(at(0).text(), None);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(at(1).text(), None);
    }

    #[test]
    fn sections_and_function_symbols() {
        let e = parse_elf(&program()).unwrap();
        assert_eq!(
            e.sections,
            [
                CodeSection {
                    segment: 1,
                    vma: 0,
                    size: 0x100
                },
                CodeSection {
                    segment: 2,
                    vma: 0x100,
                    size: 0x80
                },
            ]
        );
        let names: Vec<&str> = e.symbols.iter().map(|s| s.name.as_str()).collect();
        // Data, files and local labels aren't symbols of the code
        assert_eq!(
            names,
            ["_start", "helper", "tail_label", "DoMenu", "ShowState"]
        );
        let do_menu = e.symbols.iter().find(|s| s.name == "DoMenu").unwrap();
        assert_eq!(
            (do_menu.address, do_menu.size, do_menu.segment),
            (0x100, 0x40, 2)
        );
    }

    #[test]
    fn a_single_segment_program_is_segment_1() {
        let bytes = elf(
            &[
                (".text", 1, 0, vec![0; 0x40]),
                (".data", 1, 0x40, vec![0; 4]),
            ],
            &[("main", 0x10, 0x20, FUNC, 1)],
        );
        let e = parse_elf(&bytes).unwrap();
        assert_eq!(
            e.sections,
            [CodeSection {
                segment: 1,
                vma: 0,
                size: 0x40
            }]
        );
        assert_eq!(e.symbols[0].segment, 1);
    }

    #[test]
    fn files_that_arent_a_68k_programs_elf() {
        assert!(parse_elf(b"MZ not elf").is_err());
        assert!(parse_elf(&[]).is_err());
        let mut le = program();
        le[5] = 1;
        assert!(parse_elf(&le).is_err());
        // Cut short
        let whole = program();
        assert!(parse_elf(&whole[..whole.len() - 60]).is_err());
    }

    fn table() -> SymbolTable {
        SymbolTable::new(
            "Prog",
            Path::new("Prog.code.bin.gdb"),
            parse_elf(&program()).unwrap(),
        )
    }

    fn loaded(id: i16, start: Option<u32>) -> CodeSegment {
        CodeSegment {
            id,
            start,
            size: Some(0x100),
        }
    }

    #[test]
    fn nothing_has_a_name_until_the_segments_are_placed() {
        let t = table();
        assert!(!t.is_placed());
        assert_eq!(t.name_of(0x0074_6558), None);
        assert_eq!(t.address_of("DoMenu"), None);
    }

    #[test]
    fn addresses_in_a_loaded_segment_have_the_function_and_the_offset() {
        let mut t = table();
        // Segment 2 is loaded at $746558; segment 1 isn't
        t.place(&[loaded(1, None), loaded(2, Some(0x0074_6558))]);
        assert!(t.is_placed());
        assert_eq!(t.name_of(0x0074_6558).as_deref(), Some("DoMenu"));
        assert_eq!(
            t.name_of(0x0074_6558 + 0x1E).as_deref(),
            Some("DoMenu+0x1E")
        );
        assert_eq!(t.name_of(0x0074_6558 + 0x40).as_deref(), Some("ShowState"));
        // Past the end of ShowState, which is 0x30 long: no function, though
        // the segment goes on
        assert_eq!(t.name_of(0x0074_6558 + 0x70), None);
        // Outside the segment
        assert_eq!(t.name_of(0x0074_6558 + 0x80), None);
        assert_eq!(t.name_of(0x0074_6557), None);
        assert_eq!(t.address_of("ShowState"), Some(0x0074_6558 + 0x40));
        // In the segment that isn't loaded
        assert_eq!(t.address_of("helper"), None);
    }

    #[test]
    fn a_label_without_a_size_runs_to_the_end_of_the_section() {
        let mut t = table();
        t.place(&[loaded(1, Some(0x1000))]);
        assert_eq!(t.name_of(0x1000 + 0xE0).as_deref(), Some("tail_label"));
        assert_eq!(t.name_of(0x1000 + 0xF8).as_deref(), Some("tail_label+0x18"));
        // helper is 0x20 to 0x60
        assert_eq!(t.name_of(0x1000 + 0x30).as_deref(), Some("helper+0x10"));
        assert_eq!(t.name_of(0x1000 + 0x70), None);
    }

    #[test]
    fn placing_again_moves_the_code() {
        let mut t = table();
        t.place(&[loaded(2, Some(0x2000))]);
        assert_eq!(t.address_of("DoMenu"), Some(0x2000));
        // The Memory Manager moved the segment
        t.place(&[loaded(2, Some(0x5000))]);
        assert_eq!(t.address_of("DoMenu"), Some(0x5000));
        assert_eq!(t.name_of(0x2000), None);
        // A segment the program doesn't have is ignored
        t.place(&[loaded(9, Some(0x9000))]);
        assert!(!t.is_placed());
    }

    #[test]
    fn placed_symbols_are_listed_by_address() {
        let mut t = table();
        t.place(&[loaded(1, Some(0x4000)), loaded(2, Some(0x3000))]);
        let names: Vec<&str> = t.placed().iter().map(|(_, s)| s.name.as_str()).collect();
        assert_eq!(
            names,
            ["DoMenu", "ShowState", "_start", "helper", "tail_label"]
        );
    }

    #[test]
    fn the_symbol_file_of_a_program() {
        let dir = std::env::temp_dir().join("snow-mcp-tests");
        let dir = crate::deploy::Scratch::new(&dir, "symbolfile").unwrap();
        let bin = dir.join("Prog.bin");
        assert_eq!(symbol_file_of(&bin), None);
        let gdb = dir.join("Prog.code.bin.gdb");
        std::fs::write(&gdb, "x").unwrap();
        assert_eq!(symbol_file_of(&bin), Some(gdb.clone()));
        // The symbol file itself
        assert_eq!(symbol_file_of(&gdb), Some(gdb));
        assert_eq!(symbol_file_of(Path::new("Prog.txt")), None);
    }

    /// Against a real build, which is not in the repository: run it with
    /// `SNOW_MCP_GDB=<LoopTest.code.bin.gdb of mcp/testapp> cargo test -p snow-mcp
    /// symbols::tests::a_real_retro68_build -- --ignored`
    #[test]
    #[ignore = "needs a Retro68 build of mcp/testapp, named by SNOW_MCP_GDB"]
    fn a_real_retro68_build() {
        let path = std::env::var("SNOW_MCP_GDB").expect("SNOW_MCP_GDB names the .gdb file");
        let elf = parse_elf(&std::fs::read(&path).unwrap()).unwrap();
        // Segment 2 has LoopTest's own functions, linked from 0xD08C, and the
        // sections of segments 1 and 2 are the big and the small one
        let segment_2 = elf.sections.iter().find(|s| s.segment == 2).unwrap();
        assert_eq!(segment_2.vma, 0xD08C);
        let find = |name: &str| elf.symbols.iter().find(|s| s.name == name).unwrap();
        assert_eq!(
            (find("ShowState").address, find("ShowState").size),
            (0xD138, 0x166)
        );
        assert_eq!(
            (find("DoMenu").address, find("DoMenu").size),
            (0xD692, 0x126)
        );
        assert_eq!(find("DoMenu").segment, 2);
        assert_eq!(find("_start").segment, 1);

        // The guest had segment 2 at $746558 (the debugger's stop at the
        // `illegal` instruction was at $746C3E, in DoMenu)
        let mut table = SymbolTable::new("LoopTest", Path::new(&path), elf);
        table.place(&[loaded(2, Some(0x0074_6558))]);
        assert_eq!(table.name_of(0x0074_6C3E).as_deref(), Some("DoMenu+0xE0"));
        // The calls of _SetWTitle and _InvalRect, in ShowState
        assert_eq!(
            table.name_of(0x0074_6730).as_deref(),
            Some("ShowState+0x12C")
        );
        assert_eq!(
            table.name_of(0x0074_6762).as_deref(),
            Some("ShowState+0x15E")
        );
        assert_eq!(table.address_of("AppendP"), Some(0x0074_6558));
    }

    /// The program, with the line table of `lines::tests::sample_section`: line
    /// 10 at $100, 12 at $106, the code ends at $10E, which is in segment 2
    fn program_with_lines() -> Vec<u8> {
        elf(
            &[
                (".code00001", 1, 0x0000, vec![0x4E; 0x100]),
                (".code00002", 1, 0x0100, vec![0x4E; 0x80]),
                (".debug_line", 1, 0, crate::lines::tests::sample_section()),
            ],
            &[
                ("_start", 0, 0x20, FUNC, 1),
                ("DoMenu", 0x100, 0x40, FUNC, 2),
            ],
        )
    }

    #[test]
    fn lines_come_with_the_symbols_when_the_program_has_them() {
        let e = parse_elf(&program_with_lines()).unwrap();
        assert_eq!(e.lines.as_ref().map(|l| l.row_count()), Some(3));
        assert_eq!(e.lines_note, None);
        let mut t = SymbolTable::new("Prog", Path::new("Prog.code.bin.gdb"), e);
        // Segment 2 is loaded at $7000
        t.place(&[loaded(2, Some(0x7000))]);
        let at = |t: &SymbolTable, a| t.line_of(a).map(|l| (l.file, l.line));
        assert_eq!(at(&t, 0x7000), Some(("src/a.c".to_string(), 10)));
        assert_eq!(at(&t, 0x7005), Some(("src/a.c".to_string(), 10)));
        assert_eq!(at(&t, 0x7006), Some(("src/a.c".to_string(), 12)));
        // The code of the unit ends at $10E, which is $700E
        assert_eq!(at(&t, 0x700E), None);
        // Not in a loaded segment
        assert_eq!(at(&t, 0x6FFF), None);
        assert_eq!(t.line_of(0x7006).unwrap().short(), "a.c:12");
        // And the way back, to the guest's address
        assert_eq!(t.address_of_line("a.c", 12), Some((0x7006, 12)));
        assert_eq!(t.address_of_line("src/a.c", 10), Some((0x7000, 10)));
        // A line with no code is the next with some
        assert_eq!(t.address_of_line("a.c", 11), Some((0x7006, 12)));
        assert_eq!(t.address_of_line("a.c", 99), None);
        assert_eq!(t.address_of_line("other.c", 10), None);
        // The code moves, and so do the lines
        t.place(&[loaded(2, Some(0x9000))]);
        assert_eq!(t.address_of_line("a.c", 12), Some((0x9006, 12)));
        assert_eq!(at(&t, 0x7006), None);
        // Segment 2 not loaded: no address for its lines
        t.place(&[loaded(2, None)]);
        assert_eq!(t.address_of_line("a.c", 12), None);
    }

    #[test]
    fn a_program_built_without_debug_info_says_so() {
        let e = parse_elf(&program()).unwrap();
        assert!(e.lines.is_none());
        assert!(
            e.lines_note.as_deref().unwrap().contains("-g"),
            "{:?}",
            e.lines_note
        );
        let mut t = SymbolTable::new("Prog", Path::new("P.gdb"), e);
        t.place(&[loaded(2, Some(0x7000))]);
        // The names are there, the lines aren't
        assert!(t.name_of(0x7000).is_some());
        assert_eq!(t.line_of(0x7000), None);
        assert_eq!(t.address_of_line("a.c", 1), None);
        let status = t.status();
        assert!(status["lines"].is_null());
        assert!(status["lines_note"].as_str().unwrap().contains("-g"));
    }

    #[test]
    fn a_line_table_that_cant_be_read_doesnt_lose_the_symbols() {
        let bytes = elf(
            &[
                (".code00001", 1, 0, vec![0x4E; 0x100]),
                // DWARF 9, which isn't one
                (".debug_line", 1, 0, vec![0, 0, 0, 4, 0, 9, 0, 0]),
            ],
            &[("_start", 0, 0x20, FUNC, 1)],
        );
        let e = parse_elf(&bytes).unwrap();
        assert_eq!(e.symbols.len(), 1);
        assert!(e.lines.is_none());
        assert!(
            e.lines_note.as_deref().unwrap().contains("DWARF 9"),
            "{:?}",
            e.lines_note
        );
    }

    #[test]
    fn no_symbols_name_nothing() {
        assert_eq!(().name_of(5), None);
        assert_eq!(().address_of("x"), None);
    }
}
