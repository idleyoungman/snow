//! The little of a 32-bit big-endian ELF file that the symbols and the line
//! numbers need: its sections, and their contents.
//!
//! It is read by hand, as a 68k program's is: no crate for ELF is in the
//! dependency tree, and the part needed is the section headers.

use anyhow::{Context, Result, bail};

/// A section header
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub name: String,
    /// `SHT_PROGBITS` is 1, `SHT_SYMTAB` 2, `SHT_STRTAB` 3
    pub kind: u32,
    /// The address it is linked at
    pub addr: u32,
    pub offset: u32,
    pub size: u32,
    /// For a symbol table, the index of its string table
    pub link: u32,
}

/// An ELF file's bytes, and its sections
#[derive(Debug)]
pub struct ElfFile<'a> {
    bytes: &'a [u8],
    pub sections: Vec<Section>,
}

pub(crate) fn be16(bytes: &[u8], at: usize) -> Result<u16> {
    let b = bytes.get(at..at + 2).context("the ELF file is cut short")?;
    Ok(u16::from_be_bytes([b[0], b[1]]))
}

pub(crate) fn be32(bytes: &[u8], at: usize) -> Result<u32> {
    let b = bytes.get(at..at + 4).context("the ELF file is cut short")?;
    Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// A NUL-ended string in a string table
pub(crate) fn c_string(table: &[u8], at: usize) -> Result<String> {
    let rest = table.get(at..).context("a name is outside its table")?;
    let len = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
    Ok(String::from_utf8_lossy(&rest[..len]).into_owned())
}

impl<'a> ElfFile<'a> {
    /// Reads the section headers of a 32-bit big-endian ELF file
    pub fn parse(bytes: &'a [u8]) -> Result<Self> {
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

        // name offset, type, flags, address, file offset, size, link, info,
        // alignment, entry size
        let header = |i: usize| -> Result<[u32; 10]> {
            let at = shoff + i * shentsize;
            let mut h = [0u32; 10];
            for (n, field) in h.iter_mut().enumerate() {
                *field = be32(bytes, at + 4 * n)?;
            }
            Ok(h)
        };
        let names_header = header(shstrndx)?;
        let names = bytes
            .get(
                names_header[4] as usize
                    ..(names_header[4] as usize).saturating_add(names_header[5] as usize),
            )
            .context("the section names are outside the ELF file")?;

        let mut sections = Vec::with_capacity(shnum);
        for i in 0..shnum {
            let h = header(i)?;
            sections.push(Section {
                name: c_string(names, h[0] as usize)?,
                kind: h[1],
                addr: h[3],
                offset: h[4],
                size: h[5],
                link: h[6],
            });
        }
        Ok(Self { bytes, sections })
    }

    /// What is in a section
    pub fn data(&self, section: &Section) -> Result<&'a [u8]> {
        let start = section.offset as usize;
        self.bytes
            .get(start..start.saturating_add(section.size as usize))
            .context("a section is outside the ELF file")
    }

    /// The first section of this name
    pub fn section(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.name == name)
    }

    /// The contents of the first section of this name, if there is one
    pub fn section_data(&self, name: &str) -> Result<Option<&'a [u8]>> {
        self.section(name).map(|s| self.data(s)).transpose()
    }
}
