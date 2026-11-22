//! Source lines: which file and line an address is, and which address a line
//! is, from the DWARF line table in the ELF file Retro68 writes next to a
//! build.
//!
//! The toolchain's own `addr2line` can't do this for these files: the linker
//! drops `.debug_rnglists`, which it needs to find the compilation unit, and it
//! answers `file.c:?`. The line table itself is whole, so it is read here: the
//! line number program of each unit (DWARF 2 to 5; the toolchain writes 5), run
//! to the rows it makes. A program has them only if it was built with `-g`.
//!
//! Everything is big-endian, as the 68k is.

use anyhow::{Context, Result, bail};

/// One row of the table: from this address on, until the next row, the code is
/// at this line
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    address: u32,
    /// An index into [`LineTable::files`]
    file: usize,
    line: u32,
    is_stmt: bool,
    /// The end of a sequence of rows: where the code of the unit stops
    end: bool,
}

/// The lines of a program
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LineTable {
    /// Units whose files' names weren't in the ELF file, and so are left out
    skipped_units: usize,
    /// Full paths, as the units give them
    files: Vec<String>,
    /// By address, with the end of a sequence before a row at the same address
    rows: Vec<Row>,
}

/// The names of a unit's files are in a section the ELF file doesn't have: the
/// linker that makes Retro68's `.gdb` files drops `.debug_line_str`, which
/// DWARF 5 units use. Such a unit is left out, not the whole table.
#[derive(Debug)]
struct MissingSection(&'static str);

impl std::fmt::Display for MissingSection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the line table names a file in {}, which the ELF file doesn't have",
            self.0
        )
    }
}

impl std::error::Error for MissingSection {}

/// A big-endian reader that says so when the data runs out
struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    const fn new(data: &'a [u8], pos: usize) -> Self {
        Self { data, pos }
    }

    fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).context("a length is too long")?;
        let b = self
            .data
            .get(self.pos..end)
            .context("the line table is cut short")?;
        self.pos = end;
        Ok(b)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.bytes(1)?[0])
    }

    fn u16(&mut self) -> Result<u16> {
        let b = self.bytes(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32> {
        let b = self.bytes(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// An unsigned LEB128
    fn uleb(&mut self) -> Result<u64> {
        let mut value = 0u64;
        let mut shift = 0;
        loop {
            let byte = self.u8()?;
            if shift < 64 {
                value |= u64::from(byte & 0x7F) << shift;
            }
            shift += 7;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
    }

    /// A signed LEB128
    fn sleb(&mut self) -> Result<i64> {
        let mut value = 0i64;
        let mut shift = 0;
        loop {
            let byte = self.u8()?;
            if shift < 64 {
                value |= i64::from(byte & 0x7F) << shift;
            }
            shift += 7;
            if byte & 0x80 == 0 {
                if shift < 64 && byte & 0x40 != 0 {
                    value |= -1i64 << shift;
                }
                return Ok(value);
            }
        }
    }

    /// A NUL-ended string
    fn cstr(&mut self) -> Result<String> {
        let rest = self
            .data
            .get(self.pos..)
            .context("the line table is cut short")?;
        let len = rest
            .iter()
            .position(|&b| b == 0)
            .context("a string in the line table has no end")?;
        self.pos += len + 1;
        Ok(String::from_utf8_lossy(&rest[..len]).into_owned())
    }
}

/// The other sections that a line table's strings can be in
#[derive(Clone, Copy, Default)]
pub struct Strings<'a> {
    pub debug_str: Option<&'a [u8]>,
    pub debug_line_str: Option<&'a [u8]>,
}

/// A value of a DWARF form, of the few that file and directory entries use
enum Value {
    Text(String),
    Number(u64),
}

fn string_at(table: Option<&[u8]>, offset: u32, section: &'static str) -> Result<String> {
    let table = table.ok_or_else(|| anyhow::Error::new(MissingSection(section)))?;
    let rest = table
        .get(offset as usize..)
        .with_context(|| format!("a name is outside {section}"))?;
    let len = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
    Ok(String::from_utf8_lossy(&rest[..len]).into_owned())
}

fn read_form(cur: &mut Cursor, form: u64, strings: Strings) -> Result<Value> {
    Ok(match form {
        // DW_FORM_string
        0x08 => Value::Text(cur.cstr()?),
        // DW_FORM_line_strp, DW_FORM_strp
        0x1F => Value::Text(string_at(
            strings.debug_line_str,
            cur.u32()?,
            ".debug_line_str",
        )?),
        0x0E => Value::Text(string_at(strings.debug_str, cur.u32()?, ".debug_str")?),
        // DW_FORM_udata
        0x0F => Value::Number(cur.uleb()?),
        // DW_FORM_data1, data2, data4, data8
        0x0B => Value::Number(cur.u8()?.into()),
        0x05 => Value::Number(cur.u16()?.into()),
        0x06 => Value::Number(cur.u32()?.into()),
        0x07 => {
            let hi = u64::from(cur.u32()?);
            Value::Number(hi << 32 | u64::from(cur.u32()?))
        }
        // DW_FORM_data16, the MD5 of a file
        0x1E => {
            cur.bytes(16)?;
            Value::Number(0)
        }
        // DW_FORM_block
        0x09 => {
            let len = cur.uleb()? as usize;
            cur.bytes(len)?;
            Value::Number(0)
        }
        other => bail!("the line table uses the form ${other:02X}, which is not read"),
    })
}

/// The entries of a DWARF 5 directory or file table: each has the fields the
/// format names, and `path` and `directory` are what is kept
fn read_entries(cur: &mut Cursor, strings: Strings) -> Result<Vec<(String, usize)>> {
    let format_count = cur.u8()?;
    let mut format = Vec::new();
    for _ in 0..format_count {
        format.push((cur.uleb()?, cur.uleb()?));
    }
    let count = cur.uleb()?;
    let mut entries = Vec::new();
    for _ in 0..count {
        let (mut path, mut directory) = (String::new(), 0);
        for &(content, form) in &format {
            match (content, read_form(cur, form, strings)?) {
                // DW_LNCT_path
                (1, Value::Text(t)) => path = t,
                // DW_LNCT_directory_index
                (2, Value::Number(n)) => directory = n as usize,
                _ => (),
            }
        }
        entries.push((path, directory));
    }
    Ok(entries)
}

/// The directories as paths: one that isn't a full path is relative to the
/// compilation directory, which is the first
fn resolve_directories(mut dirs: Vec<String>) -> Vec<String> {
    if let Some(compilation) = dirs.first().cloned() {
        for dir in dirs.iter_mut().skip(1) {
            *dir = join(Some(&compilation), dir);
        }
    }
    dirs
}

/// `dir/name`, or `name` if it is a full path already or has no directory
fn join(dir: Option<&str>, name: &str) -> String {
    match dir {
        Some(dir) if !name.starts_with('/') && !dir.is_empty() => {
            format!("{}/{name}", dir.trim_end_matches('/'))
        }
        _ => name.to_owned(),
    }
}

impl LineTable {
    /// Runs the line number programs of a `.debug_line` section
    pub fn parse(debug_line: &[u8], strings: Strings) -> Result<Self> {
        let mut table = Self::default();
        let mut cur = Cursor::new(debug_line, 0);
        while cur.pos < debug_line.len() {
            table.unit(&mut cur, strings)?;
        }
        // The end of a sequence first, where the next one starts
        table.rows.sort_by_key(|r| (r.address, !r.end));
        Ok(table)
    }

    /// One unit: its header, and its program
    fn unit(&mut self, cur: &mut Cursor, strings: Strings) -> Result<()> {
        let length = cur.u32()?;
        if length == 0xFFFF_FFFF {
            bail!("the line table is 64-bit DWARF, which is not read");
        }
        let end = cur
            .pos
            .checked_add(length as usize)
            .context("a unit is too long")?;
        if end > cur.data.len() {
            bail!("the line table is cut short");
        }
        let version = cur.u16()?;
        if !(2..=5).contains(&version) {
            bail!("the line table is DWARF {version}: 2 to 5 are read");
        }
        if version >= 5 {
            // The address size, and the segment selector size
            cur.bytes(2)?;
        }
        let header_length = cur.u32()? as usize;
        let program = cur.pos + header_length;
        let min_instruction = u64::from(cur.u8()?);
        if version >= 4 {
            // The most operations in an instruction, which only a VLIW CPU has
            cur.u8()?;
        }
        let default_is_stmt = cur.u8()? != 0;
        let line_base = i64::from(cur.u8()? as i8);
        let line_range = u64::from(cur.u8()?);
        let opcode_base = cur.u8()?;
        if line_range == 0 {
            bail!("the line table has a line range of 0");
        }
        let operands: Vec<u8> = cur
            .bytes(usize::from(opcode_base).saturating_sub(1))?
            .to_vec();

        // The files, numbered as the program does: from 1 before DWARF 5, so
        // an unused 0 comes first
        let first_file = self.files.len();
        if version >= 5 {
            let tables = read_entries(cur, strings)
                .and_then(|dirs| read_entries(cur, strings).map(|files| (dirs, files)));
            let (dirs, files) = match tables {
                Ok(tables) => tables,
                // Without the names, the lines say nothing: the unit is left
                // out, and the addresses in it are no line, which they are
                // when the sequence before it ends
                Err(e) if e.is::<MissingSection>() => {
                    self.skipped_units += 1;
                    cur.pos = end;
                    return Ok(());
                }
                Err(e) => return Err(e),
            };
            let dirs = resolve_directories(dirs.into_iter().map(|(path, _)| path).collect());
            for (name, dir) in files {
                self.files
                    .push(join(dirs.get(dir).map(String::as_str), &name));
            }
        } else {
            // The first directory is the compilation directory, which the
            // table doesn't name
            let mut dirs = vec![String::new()];
            loop {
                let dir = cur.cstr()?;
                if dir.is_empty() {
                    break;
                }
                dirs.push(dir);
            }
            let dirs = resolve_directories(dirs);
            self.files.push(String::new());
            loop {
                let name = cur.cstr()?;
                if name.is_empty() {
                    break;
                }
                let dir = cur.uleb()? as usize;
                // The modification time and the length
                cur.uleb()?;
                cur.uleb()?;
                self.files
                    .push(join(dirs.get(dir).map(String::as_str), &name));
            }
        }

        cur.pos = program;
        self.program(
            cur,
            end,
            first_file,
            [min_instruction, line_range, u64::from(opcode_base)],
            line_base,
            default_is_stmt,
            &operands,
        )
    }

    /// The line number program: a state machine that makes rows
    #[allow(clippy::too_many_arguments)]
    fn program(
        &mut self,
        cur: &mut Cursor,
        end: usize,
        first_file: usize,
        [min_instruction, line_range, opcode_base]: [u64; 3],
        line_base: i64,
        default_is_stmt: bool,
        operands: &[u8],
    ) -> Result<()> {
        let fresh = || (0u32, 1usize, 1i64, default_is_stmt);
        let (mut address, mut file, mut line, mut is_stmt) = fresh();
        let emit = |rows: &mut Vec<Row>,
                    address: u32,
                    file: usize,
                    line: i64,
                    is_stmt: bool,
                    end_row: bool| {
            rows.push(Row {
                address,
                file: first_file + file,
                line: line.max(0) as u32,
                is_stmt,
                end: end_row,
            });
        };
        while cur.pos < end {
            let opcode = u64::from(cur.u8()?);
            if opcode >= opcode_base {
                // A special opcode: advance the address and the line, and make a row
                let adjusted = opcode - opcode_base;
                address = address.wrapping_add((adjusted / line_range * min_instruction) as u32);
                line += line_base + (adjusted % line_range) as i64;
                emit(&mut self.rows, address, file, line, is_stmt, false);
                continue;
            }
            match opcode {
                0 => {
                    // An extended opcode: a length, then the opcode and its operands
                    let length = cur.uleb()? as usize;
                    if length == 0 {
                        continue;
                    }
                    let next = cur.pos + length;
                    match cur.u8()? {
                        // DW_LNE_end_sequence
                        1 => {
                            emit(&mut self.rows, address, file, line, is_stmt, true);
                            (address, file, line, is_stmt) = fresh();
                        }
                        // DW_LNE_set_address
                        2 => {
                            address = match length - 1 {
                                4 => cur.u32()?,
                                2 => cur.u16()?.into(),
                                n => bail!("an address of {n} bytes in the line table"),
                            };
                        }
                        // DW_LNE_define_file, set_discriminator, and others
                        _ => (),
                    }
                    cur.pos = next;
                }
                // DW_LNS_copy
                1 => emit(&mut self.rows, address, file, line, is_stmt, false),
                // DW_LNS_advance_pc
                2 => address = address.wrapping_add((cur.uleb()? * min_instruction) as u32),
                // DW_LNS_advance_line
                3 => line += cur.sleb()?,
                // DW_LNS_set_file
                4 => file = cur.uleb()? as usize,
                // DW_LNS_set_column, set_isa
                5 | 12 => {
                    cur.uleb()?;
                }
                // DW_LNS_negate_stmt
                6 => is_stmt = !is_stmt,
                // DW_LNS_set_basic_block, set_prologue_end, set_epilogue_begin
                7 | 10 | 11 => (),
                // DW_LNS_const_add_pc: what special opcode 255 adds to the address
                8 => {
                    address = address
                        .wrapping_add(((255 - opcode_base) / line_range * min_instruction) as u32);
                }
                // DW_LNS_fixed_advance_pc
                9 => address = address.wrapping_add(cur.u16()?.into()),
                // One this reader doesn't know: its operands are skipped, as the
                // header says how many
                other => {
                    for _ in 0..operands.get(other as usize - 1).copied().unwrap_or(0) {
                        cur.uleb()?;
                    }
                }
            }
        }
        cur.pos = end;
        Ok(())
    }

    pub const fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// How many units were left out for want of their files' names
    pub const fn skipped_units(&self) -> usize {
        self.skipped_units
    }

    /// The file and line the code at an address is: None for an address that
    /// isn't in any unit's code
    pub fn lookup(&self, address: u32) -> Option<(&str, u32)> {
        let after = self.rows.partition_point(|r| r.address <= address);
        let row = self.rows.get(after.checked_sub(1)?)?;
        if row.end {
            return None;
        }
        Some((self.files.get(row.file)?.as_str(), row.line))
    }

    /// Whether a file's path is `wanted`, or ends in it at a directory: `a.c`
    /// and `src/a.c` are `/work/src/a.c`, and `c` isn't
    fn is_file(path: &str, wanted: &str) -> bool {
        path == wanted
            || path
                .strip_suffix(wanted)
                .is_some_and(|rest| rest.ends_with('/'))
    }

    /// Where the code of a line is: the lowest address of a statement on it.
    /// A line with no code is the next one that has some, as a debugger does,
    /// and the line returned is the one it was. None if the file has no code at
    /// or after the line.
    pub fn address_of(&self, file: &str, line: u32) -> Option<(u32, u32)> {
        self.rows
            .iter()
            .filter(|r| !r.end && r.is_stmt && r.line >= line)
            .filter(|r| {
                self.files
                    .get(r.file)
                    .is_some_and(|f| Self::is_file(f, file))
            })
            .map(|r| (r.line, r.address))
            .min()
            .map(|(line, address)| (address, line))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn uleb(mut v: u64) -> Vec<u8> {
        let mut out = vec![];
        loop {
            let byte = (v & 0x7F) as u8;
            v >>= 7;
            if v == 0 {
                out.push(byte);
                return out;
            }
            out.push(byte | 0x80);
        }
    }

    fn sleb(mut v: i64) -> Vec<u8> {
        let mut out = vec![];
        loop {
            let byte = (v & 0x7F) as u8;
            v >>= 7;
            let done = (v == 0 && byte & 0x40 == 0) || (v == -1 && byte & 0x40 != 0);
            out.push(if done { byte } else { byte | 0x80 });
            if done {
                return out;
            }
        }
    }

    fn cstr(s: &str) -> Vec<u8> {
        let mut v = s.as_bytes().to_vec();
        v.push(0);
        v
    }

    const OPERANDS: [u8; 12] = [0, 1, 1, 1, 1, 0, 0, 0, 1, 0, 0, 1];

    /// A unit: `version`, the header's tables as `tables`, the program
    fn unit(version: u16, tables: &[u8], program: &[u8]) -> Vec<u8> {
        let mut header = vec![2u8]; // the smallest instruction: 2 bytes, as the 68k's
        if version >= 4 {
            header.push(1);
        }
        // is_stmt by default, a line base of -5, a range of 14, opcode base 13
        header.extend_from_slice(&[1, (-5i8) as u8, 14, 13]);
        header.extend_from_slice(&OPERANDS);
        header.extend_from_slice(tables);

        let mut body = version.to_be_bytes().to_vec();
        if version >= 5 {
            body.extend_from_slice(&[4, 0]);
        }
        body.extend_from_slice(&(header.len() as u32).to_be_bytes());
        body.extend_from_slice(&header);
        body.extend_from_slice(program);
        let mut out = (body.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(&body);
        out
    }

    fn set_address(a: u32) -> Vec<u8> {
        let mut v = vec![0, 5, 2];
        v.extend_from_slice(&a.to_be_bytes());
        v
    }

    const END_SEQUENCE: [u8; 3] = [0, 1, 1];

    /// The unit of the tests, as a section: `src/a.c` has line 10 at $100, line 12
    /// at $106, and the code ends at $10E
    #[cfg(test)]
    pub(crate) fn sample_section() -> Vec<u8> {
        unit(4, &v4_tables(), &program(1))
    }

    /// Line 10 at $100, 12 at $106 (three 2-byte instructions on), and the
    /// end at $10E: a special opcode is (line - line_base) + 14 * instructions + 13
    fn program(file: u64) -> Vec<u8> {
        let mut p = set_address(0x100);
        p.extend_from_slice(&[4]);
        p.extend(uleb(file));
        p.push(3);
        p.extend(sleb(9));
        p.push(1);
        p.push((2 + 5) + 14 * 3 + 13);
        p.push(2);
        p.extend(uleb(4));
        p.extend_from_slice(&END_SEQUENCE);
        p
    }

    /// DWARF 5: directories and files by format, the names inline
    fn v5_tables() -> Vec<u8> {
        let mut t = vec![1, 1, 0x08];
        t.extend(uleb(2));
        t.extend(cstr("/work"));
        t.extend(cstr("inc"));
        // path as a string, directory as a data1
        t.extend_from_slice(&[2, 1, 0x08, 2, 0x0B]);
        t.extend(uleb(2));
        t.extend(cstr("a.c"));
        t.push(0);
        t.extend(cstr("b.h"));
        t.push(1);
        t
    }

    /// DWARF 4: the directory strings, then the files with their directory
    fn v4_tables() -> Vec<u8> {
        let mut t = cstr("src");
        t.push(0);
        t.extend(cstr("a.c"));
        t.extend_from_slice(&[1, 0, 0]);
        t.extend(cstr("b.h"));
        t.extend_from_slice(&[0, 0, 0]);
        t.push(0);
        t
    }

    #[test]
    fn a_dwarf_5_unit_makes_its_rows() {
        let bytes = unit(5, &v5_tables(), &program(0));
        let t = LineTable::parse(&bytes, Strings::default()).unwrap();
        assert_eq!(t.row_count(), 3);
        // The first row is at $100, line 10; the special opcode makes line 12 at $106
        assert_eq!(t.lookup(0x100), Some(("/work/a.c", 10)));
        assert_eq!(t.lookup(0x105), Some(("/work/a.c", 10)));
        assert_eq!(t.lookup(0x106), Some(("/work/a.c", 12)));
        assert_eq!(t.lookup(0x10D), Some(("/work/a.c", 12)));
        // $10E is where the sequence ends, and $FF is before it
        assert_eq!(t.lookup(0x10E), None);
        assert_eq!(t.lookup(0xFF), None);
        assert_eq!(t.lookup(0x500), None);
    }

    #[test]
    fn a_directory_is_part_of_the_path_and_a_full_path_isnt_joined() {
        let bytes = unit(5, &v5_tables(), &program(1));
        let t = LineTable::parse(&bytes, Strings::default()).unwrap();
        assert_eq!(t.lookup(0x100), Some(("/work/inc/b.h", 10)));
        assert_eq!(join(Some("/work"), "/abs/x.c"), "/abs/x.c");
        assert_eq!(join(Some(""), "x.c"), "x.c");
        assert_eq!(join(None, "x.c"), "x.c");
        assert_eq!(join(Some("/work/"), "x.c"), "/work/x.c");
    }

    #[test]
    fn a_dwarf_4_unit_numbers_its_files_from_1() {
        let bytes = unit(4, &v4_tables(), &program(1));
        let t = LineTable::parse(&bytes, Strings::default()).unwrap();
        assert_eq!(t.lookup(0x100), Some(("src/a.c", 10)));
        let bytes = unit(4, &v4_tables(), &program(2));
        let t = LineTable::parse(&bytes, Strings::default()).unwrap();
        assert_eq!(t.lookup(0x106), Some(("b.h", 12)));
        // DWARF 3 and 2 have no maximum-operations byte
        let bytes = unit(3, &v4_tables(), &program(1));
        assert_eq!(
            LineTable::parse(&bytes, Strings::default())
                .unwrap()
                .lookup(0x100),
            Some(("src/a.c", 10))
        );
    }

    #[test]
    fn names_in_the_string_sections() {
        // path as a line_strp, directory as a udata
        let mut tables = vec![1, 1, 0x1F];
        tables.extend(uleb(1));
        tables.extend(0u32.to_be_bytes());
        tables.extend_from_slice(&[2, 1, 0x1F, 2, 0x0F]);
        tables.extend(uleb(1));
        tables.extend(6u32.to_be_bytes());
        tables.extend(uleb(0));
        let bytes = unit(5, &tables, &program(0));
        let strings = Strings {
            debug_str: None,
            debug_line_str: Some(b"/work\0main.c\0"),
        };
        let t = LineTable::parse(&bytes, strings).unwrap();
        assert_eq!(t.lookup(0x100), Some(("/work/main.c", 10)));
        // Without the section the names are in, the unit is left out, and
        // counted, and the rest of the table is read
        let t = LineTable::parse(&bytes, Strings::default()).unwrap();
        assert_eq!((t.skipped_units(), t.row_count()), (1, 0));
        assert_eq!(t.lookup(0x100), None);
    }

    #[test]
    fn a_unit_without_its_names_doesnt_stop_the_others() {
        // The first unit, DWARF 5, names its files in .debug_line_str, which
        // isn't there; the second, DWARF 3, has them inline
        let mut tables = vec![1, 1, 0x1F];
        tables.extend(uleb(1));
        tables.extend(0u32.to_be_bytes());
        tables.extend_from_slice(&[1, 1, 0x1F]);
        tables.extend(uleb(1));
        tables.extend(0u32.to_be_bytes());
        let mut bytes = unit(5, &tables, &program(0));
        bytes.extend(unit(3, &v4_tables(), &program(1)));
        let t = LineTable::parse(&bytes, Strings::default()).unwrap();
        assert_eq!(t.skipped_units(), 1);
        assert_eq!(t.lookup(0x100), Some(("src/a.c", 10)));
    }

    #[test]
    fn two_units_and_two_sequences() {
        let mut bytes = unit(5, &v5_tables(), &program(0));
        // A second unit, at $200 in b.h
        let mut second = set_address(0x200);
        second.extend_from_slice(&[4, 1, 3]);
        second.extend(sleb(41));
        second.extend_from_slice(&[1, 2, 6, 0, 1, 1]);
        bytes.extend(unit(5, &v5_tables(), &second));
        let t = LineTable::parse(&bytes, Strings::default()).unwrap();
        // Each unit's file numbers are its own
        assert_eq!(t.lookup(0x100), Some(("/work/a.c", 10)));
        assert_eq!(t.lookup(0x200), Some(("/work/inc/b.h", 42)));
        assert_eq!(t.lookup(0x20B), Some(("/work/inc/b.h", 42)));
        // The sequence ends at $20C
        assert_eq!(t.lookup(0x20C), None);
    }

    #[test]
    fn the_end_of_one_sequence_is_the_start_of_the_next() {
        // A sequence ends at $110, and another starts there, in the same unit
        let mut p = set_address(0x100);
        p.extend_from_slice(&[4, 0, 1, 2, 8, 0, 1, 1]);
        p.extend(set_address(0x110));
        p.extend_from_slice(&[4, 0, 3, 19, 1, 2, 4, 0, 1, 1]);
        let t = LineTable::parse(&unit(5, &v5_tables(), &p), Strings::default()).unwrap();
        assert_eq!(t.lookup(0x10F), Some(("/work/a.c", 1)));
        assert_eq!(t.lookup(0x110), Some(("/work/a.c", 20)));
        assert_eq!(t.lookup(0x117), Some(("/work/a.c", 20)));
        assert_eq!(t.lookup(0x118), None);
    }

    #[test]
    fn the_other_standard_opcodes() {
        // fixed_advance_pc, const_add_pc, negate_stmt, set_column, prologue_end, and an
        // opcode of the header's that isn't known, with its operand
        let mut p = set_address(0x100);
        p.extend_from_slice(&[4, 0]);
        p.extend_from_slice(&[9, 0, 6]); // fixed_advance_pc 6
        p.extend_from_slice(&[5, 9, 10, 1]); // column 9, prologue_end, copy: line 1 at $106
        p.push(8); // const_add_pc: (255 - 13) / 14 * 2 = 34
        p.push(6); // negate_stmt: the next row isn't a statement
        p.extend_from_slice(&[3, 4, 1]); // advance_line 4, copy: line 5 at $128
        p.extend_from_slice(&END_SEQUENCE);
        let t = LineTable::parse(&unit(5, &v5_tables(), &p), Strings::default()).unwrap();
        assert_eq!(t.lookup(0x106), Some(("/work/a.c", 1)));
        assert_eq!(t.lookup(0x127), Some(("/work/a.c", 1)));
        assert_eq!(t.lookup(0x128), Some(("/work/a.c", 5)));
        // The row that isn't a statement is where code is, but not where to put a breakpoint
        assert_eq!(t.address_of("a.c", 5), None);
        assert_eq!(t.address_of("a.c", 1), Some((0x106, 1)));
    }

    #[test]
    fn a_line_is_where_its_code_is() {
        let t = LineTable::parse(&unit(5, &v5_tables(), &program(0)), Strings::default()).unwrap();
        assert_eq!(t.address_of("a.c", 10), Some((0x100, 10)));
        assert_eq!(t.address_of("a.c", 12), Some((0x106, 12)));
        // A line with no code is the next that has some
        assert_eq!(t.address_of("a.c", 11), Some((0x106, 12)));
        assert_eq!(t.address_of("a.c", 1), Some((0x100, 10)));
        // None after the last
        assert_eq!(t.address_of("a.c", 13), None);
        // The file by name, or by the end of its path at a directory
        assert_eq!(t.address_of("/work/a.c", 10), Some((0x100, 10)));
        assert_eq!(t.address_of("work/a.c", 10), Some((0x100, 10)));
        assert_eq!(t.address_of("k/a.c", 10), None);
        assert_eq!(t.address_of("c", 10), None);
        assert_eq!(t.address_of("nope.c", 10), None);
    }

    /// Against a real build with debug info, which is not in the repository.
    /// `SNOW_MCP_GDB` is the `.gdb` file of `mcp/testapp`; with
    /// `SNOW_MCP_DECODED_LINES` as well, the output of the toolchain's
    /// `objdump --dwarf=decodedline` on it, every row of `looptest.c` is checked
    /// against that, which is a test of the whole table:
    ///
    /// ```text
    /// SNOW_MCP_GDB=LoopTest.code.bin.gdb \
    ///   SNOW_MCP_DECODED_LINES=<(m68k-apple-macos-objdump --dwarf=decodedline LoopTest.code.bin.gdb) \
    ///   cargo test -p snow-mcp lines::tests::a_real_retro68_build -- --ignored
    /// ```
    #[test]
    #[ignore = "needs a Retro68 build of mcp/testapp with -g, named by SNOW_MCP_GDB"]
    fn a_real_retro68_build() {
        use crate::elf::ElfFile;
        let path = std::env::var("SNOW_MCP_GDB").expect("SNOW_MCP_GDB names the .gdb file");
        let bytes = std::fs::read(path).unwrap();
        let elf = ElfFile::parse(&bytes).unwrap();
        // Retro68's linker drops .debug_rnglists, and this build has no .debug_line_str
        let strings = Strings {
            debug_str: elf.section_data(".debug_str").unwrap(),
            debug_line_str: elf.section_data(".debug_line_str").unwrap(),
        };
        let table =
            LineTable::parse(elf.section_data(".debug_line").unwrap().unwrap(), strings).unwrap();
        assert!(table.row_count() > 500, "{}", table.row_count());

        // What the source says, at the addresses the debugger found in the guest
        let line = |address| {
            table
                .lookup(address)
                .map(|(f, l)| (f.rsplit('/').next().unwrap().to_string(), l))
        };
        // The `illegal` instruction of DoMenu: `__asm__ volatile("illegal")`
        assert_eq!(line(0xD772), Some(("looptest.c".to_string(), 233)));
        // The calls of _SetWTitle and _InvalRect in ShowState
        assert_eq!(line(0xD264), Some(("looptest.c".to_string(), 94)));
        assert_eq!(line(0xD296), Some(("looptest.c".to_string(), 100)));
        assert_eq!(table.address_of("looptest.c", 233), Some((0xD772, 233)));
        assert_eq!(
            table.address_of("mcp/testapp/looptest.c", 233),
            Some((0xD772, 233))
        );

        // Every row objdump decodes for looptest.c: `looptest.c  97  0xd266  x`
        let Ok(decoded) = std::env::var("SNOW_MCP_DECODED_LINES") else {
            return;
        };
        let decoded = std::fs::read_to_string(decoded).unwrap();
        let mut rows = Vec::new();
        for text in decoded.lines().filter(|l| l.starts_with("looptest.c ")) {
            let fields: Vec<&str> = text.split_whitespace().collect();
            if let (Ok(line), Some(addr)) = (fields[1].parse::<u32>(), fields[2].strip_prefix("0x"))
            {
                rows.push((u32::from_str_radix(addr, 16).unwrap(), line));
            }
        }
        assert!(rows.len() > 250, "{}", rows.len());
        for (i, &(address, expected)) in rows.iter().enumerate() {
            // Where rows share an address the last one is what the code is
            if rows.get(i + 1).is_some_and(|next| next.0 == address) {
                continue;
            }
            assert_eq!(
                line(address),
                Some(("looptest.c".to_string(), expected)),
                "${address:X}"
            );
        }
    }

    #[test]
    fn tables_that_cant_be_read_are_said() {
        let good = unit(5, &v5_tables(), &program(0));
        // Cut short, anywhere
        for cut in [2, 9, 20, good.len() - 4] {
            assert!(
                LineTable::parse(&good[..cut], Strings::default()).is_err(),
                "{cut}"
            );
        }
        // A version that isn't DWARF 2 to 5
        let mut bad = good.clone();
        bad[5] = 9;
        assert!(
            LineTable::parse(&bad, Strings::default())
                .unwrap_err()
                .to_string()
                .contains("DWARF 9")
        );
        // 64-bit DWARF
        let mut wide = good;
        wide[..4].copy_from_slice(&[0xFF; 4]);
        assert!(
            LineTable::parse(&wide, Strings::default())
                .unwrap_err()
                .to_string()
                .contains("64-bit")
        );
        // Nothing at all is a table with no rows
        assert_eq!(
            LineTable::parse(&[], Strings::default())
                .unwrap()
                .row_count(),
            0
        );
    }
}
