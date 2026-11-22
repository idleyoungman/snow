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

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use snow_core::util::mac::CodeSegment;

/// Names addresses, and addresses names: what the debugger asks of symbols
pub trait Symbolize {
    /// `Name+0x1E` for an address in a function, or `Name` at its start
    fn name_of(&self, address: u32) -> Option<String>;
    /// The address of a function, in the guest
    fn address_of(&self, name: &str) -> Option<u32>;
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

/// What is in an ELF file that matters here
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elf {
    pub sections: Vec<CodeSection>,
    /// In the order of the file's symbol table
    pub symbols: Vec<Symbol>,
}

fn be16(bytes: &[u8], at: usize) -> Result<u16> {
    let b = bytes.get(at..at + 2).context("the ELF file is cut short")?;
    Ok(u16::from_be_bytes([b[0], b[1]]))
}

fn be32(bytes: &[u8], at: usize) -> Result<u32> {
    let b = bytes.get(at..at + 4).context("the ELF file is cut short")?;
    Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// A NUL-ended string in a string table
fn c_string(table: &[u8], at: usize) -> Result<String> {
    let rest = table.get(at..).context("a name is outside its table")?;
    let len = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
    Ok(String::from_utf8_lossy(&rest[..len]).into_owned())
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
    if bytes.get(..4) != Some(b"\x7FELF") {
        bail!("not an ELF file");
    }
    if bytes.get(4) != Some(&1) || bytes.get(5) != Some(&2) {
        bail!("not a 32-bit big-endian ELF file, as a 68k program's is");
    }
    let shoff = be32(bytes, 0x20)? as usize;
    let shentsize = be16(bytes, 0x2E)? as usize;
    let shnum = be16(bytes, 0x30)? as usize;
    let shstrndx = be16(bytes, 0x32)? as usize;
    if shentsize < 40 || shnum == 0 {
        bail!("the ELF file has no section headers: was it stripped?");
    }

    // The section headers: name offset, type, flags, address, file offset, size,
    // link, info, alignment, entry size
    let header = |i: usize| -> Result<[u32; 10]> {
        let at = shoff + i * shentsize;
        let mut h = [0u32; 10];
        for (n, field) in h.iter_mut().enumerate() {
            *field = be32(bytes, at + 4 * n)?;
        }
        Ok(h)
    };
    let slice = |h: &[u32; 10]| -> Result<&[u8]> {
        bytes
            .get(h[4] as usize..(h[4] as usize).saturating_add(h[5] as usize))
            .context("a section is outside the ELF file")
    };
    let names = slice(&header(shstrndx)?)?;

    let mut sections = Vec::new();
    // Section index to segment, for the symbols
    let mut segment_of_section = BTreeMap::new();
    let mut symtab = None;
    for i in 0..shnum {
        let h = header(i)?;
        let name = c_string(names, h[0] as usize)?;
        match (h[1], segment_of(&name)) {
            // Program bits: SHT_PROGBITS. `.strippedmacsbugnames` has none.
            (1, Some(segment)) => {
                sections.push(CodeSection {
                    segment,
                    vma: h[3],
                    size: h[5],
                });
                segment_of_section.insert(i as u16, segment);
            }
            (2, _) => symtab = Some(h),
            _ => (),
        }
    }
    let symtab = symtab.context("the ELF file has no symbol table: was it stripped?")?;
    let strings = slice(&header(symtab[6] as usize)?)?;

    let mut symbols = Vec::new();
    for entry in slice(&symtab)?.chunks_exact(16) {
        let name_at = u32::from_be_bytes([entry[0], entry[1], entry[2], entry[3]]) as usize;
        let address = u32::from_be_bytes([entry[4], entry[5], entry[6], entry[7]]);
        let size = u32::from_be_bytes([entry[8], entry[9], entry[10], entry[11]]);
        let kind = entry[12] & 0x0F;
        let section = u16::from_be_bytes([entry[14], entry[15]]);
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
    Ok(Elf { sections, symbols })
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
        }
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

    /// The function an address is in, and how far into it
    pub fn locate(&self, address: u32) -> Option<(&Symbol, u32)> {
        for section in &self.sections {
            let Some(&start) = self.starts.get(&section.segment) else {
                continue;
            };
            let offset = address.wrapping_sub(start);
            if offset >= section.size {
                continue;
            }
            let link = section.vma + offset;
            // The last symbol of the segment at or before it
            let symbol = self
                .symbols
                .iter()
                .filter(|s| s.segment == section.segment && s.address <= link)
                .max_by_key(|s| s.address)?;
            // A function ends where its size says; a label without one, at
            // the end of the section
            if symbol.size != 0 && link >= symbol.address + symbol.size {
                return None;
            }
            return Some((symbol, link - symbol.address));
        }
        None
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
            "placed": self.is_placed(),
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
        let mut add_name = |table: &mut Vec<u8>, name: &str| -> u32 {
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

    #[test]
    fn no_symbols_name_nothing() {
        assert_eq!(().name_of(5), None);
        assert_eq!(().address_of("x"), None);
    }
}
