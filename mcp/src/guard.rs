//! A condition on a breakpoint, and a number of hits to let by: what makes
//! the debugger stop only when `d0` is 5, or the fourth time.
//!
//! The core stops at every hit; [`Guard::stops`] is asked then, and the
//! driver lets the guest go on if it says no. A condition is `left op right`,
//! the operands being a register (`d0`, `a1`, `sp`, `pc`, `sr`...), a number
//! or the address of a function or global of the program (resolved when the
//! breakpoint is set, as the guest may move), or memory, `[a0+4]`, `[gCount]`,
//! with `.b`, `.w` or `.l` (the default) for its size.

use std::fmt;

use anyhow::{Result, bail};
use snow_core::cpu_m68k::regs::{Register, RegisterFile};

use crate::debug::{parse_address, parse_register};
use crate::symbols::Symbolize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Operand {
    Constant(u32),
    Register(Register),
    /// The `size` bytes at `base` + `offset`, `base` being a register or not
    Memory {
        base: Option<Register>,
        offset: u32,
        size: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    /// The bits of the right are all set in the left
    Mask,
}

/// `left op right`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    text: String,
    left: Operand,
    op: Op,
    right: Operand,
}

/// What a breakpoint needs to be true to stop
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Guard {
    pub condition: Option<Condition>,
    /// Hits to let by, of those the condition holds for
    pub skip: u32,
    hits: u32,
}

impl Guard {
    pub const fn new(condition: Option<Condition>, skip: u32) -> Self {
        Self {
            condition,
            skip,
            hits: 0,
        }
    }

    /// Whether there is nothing to check
    pub const fn is_empty(&self) -> bool {
        self.condition.is_none() && self.skip == 0
    }

    /// Whether a hit stops the CPU, which it counts if the condition holds.
    /// `read` reads `len` bytes of memory.
    pub fn stops(
        &mut self,
        regs: &RegisterFile,
        read: &mut dyn FnMut(u32, usize) -> Option<Vec<u8>>,
    ) -> bool {
        // What can't be evaluated stops: better a stop too many than a missed one
        if self
            .condition
            .as_ref()
            .is_some_and(|c| c.holds(regs, read) == Some(false))
        {
            return false;
        }
        self.hits += 1;
        self.hits > self.skip
    }

    /// How the breakpoint was asked for: `if d0 == 5, skip 3`
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(c) = &self.condition {
            parts.push(format!("if {}", c.text));
        }
        if self.skip > 0 {
            parts.push(format!("skip {}", self.skip));
        }
        parts.join(", ")
    }
}

impl fmt::Display for Guard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.describe())
    }
}

impl Condition {
    /// `d0 == 5`, `[a7] != $0`, `a0 >= sp`, `d1 & $80`. Names of the program's
    /// functions and globals are resolved now.
    pub fn parse(text: &str, regs: &RegisterFile, syms: &dyn Symbolize) -> Result<Self> {
        // Two-character operators first, so that `<=` isn't `<`
        const OPS: [(&str, Op); 7] = [
            ("==", Op::Eq),
            ("!=", Op::Ne),
            ("<=", Op::Le),
            (">=", Op::Ge),
            ("<", Op::Lt),
            (">", Op::Gt),
            ("&", Op::Mask),
        ];
        let Some((at, token, op)) = OPS
            .iter()
            .filter_map(|&(token, op)| text.find(token).map(|at| (at, token, op)))
            .min_by_key(|&(at, token, _)| (at, std::cmp::Reverse(token.len())))
        else {
            bail!("{text:?} isn't a condition: `left op right`, with ==, !=, <, <=, >, >= or &");
        };
        Ok(Self {
            text: text.trim().to_string(),
            left: operand(&text[..at], regs, syms)?,
            op,
            right: operand(&text[at + token.len()..], regs, syms)?,
        })
    }

    /// None if memory it reads can't be
    fn holds(
        &self,
        regs: &RegisterFile,
        read: &mut dyn FnMut(u32, usize) -> Option<Vec<u8>>,
    ) -> Option<bool> {
        let (l, r) = (
            value(self.left, regs, read)?,
            value(self.right, regs, read)?,
        );
        Some(match self.op {
            Op::Eq => l == r,
            Op::Ne => l != r,
            Op::Lt => l < r,
            Op::Le => l <= r,
            Op::Gt => l > r,
            Op::Ge => l >= r,
            Op::Mask => l & r == r,
        })
    }
}

fn operand(text: &str, regs: &RegisterFile, syms: &dyn Symbolize) -> Result<Operand> {
    let text = text.trim();
    if let Some(inner) = text.strip_prefix('[') {
        let Some((inner, suffix)) = inner.rsplit_once(']') else {
            bail!("{text:?} has no closing ]");
        };
        let size = match suffix.trim().to_ascii_lowercase().as_str() {
            "" | ".l" => 4,
            ".w" => 2,
            ".b" => 1,
            other => bail!("{other:?} isn't a size: .b, .w or .l"),
        };
        // A register, with an offset, or an address
        let split = inner
            .char_indices()
            .skip(1)
            .find(|&(_, c)| c == '+' || c == '-')
            .map_or(inner.len(), |(i, _)| i);
        let (base, offset) = inner.split_at(split);
        return Ok(match parse_register(base) {
            Ok(register) => Operand::Memory {
                base: Some(register),
                offset: if offset.is_empty() {
                    0
                } else {
                    parse_address(&format!("0{offset}"), regs, syms)?
                },
                size,
            },
            Err(_) => Operand::Memory {
                base: None,
                offset: parse_address(inner, regs, syms)?,
                size,
            },
        });
    }
    Ok(match parse_register(text) {
        Ok(register) => Operand::Register(register),
        Err(_) => Operand::Constant(parse_address(text, regs, syms)?),
    })
}

fn value(
    operand: Operand,
    regs: &RegisterFile,
    read: &mut dyn FnMut(u32, usize) -> Option<Vec<u8>>,
) -> Option<u32> {
    match operand {
        Operand::Constant(n) => Some(n),
        Operand::Register(r) => Some(regs.read::<u32>(r)),
        Operand::Memory { base, offset, size } => {
            let at = base.map_or(0, |r| regs.read::<u32>(r)).wrapping_add(offset);
            let bytes = read(at, size)?;
            (bytes.len() == size).then(|| bytes.iter().fold(0, |n, &b| (n << 8) | u32::from(b)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn regs() -> RegisterFile {
        let mut r = RegisterFile::new();
        r.d[0] = 5;
        r.d[1] = 0x81;
        r.write_a::<u32>(0, 0x2000);
        r
    }

    /// Memory with $0000002A at $3000
    fn memory(at: u32, len: usize) -> Option<Vec<u8>> {
        let mem = |a: u32| match a {
            0x3003 => Some(0x2A),
            0x3000..=0x3002 => Some(0),
            _ => None,
        };
        (0..len).map(|i| mem(at + i as u32)).collect()
    }

    fn holds(text: &str) -> Option<bool> {
        Condition::parse(text, &regs(), &())
            .unwrap()
            .holds(&regs(), &mut memory)
    }

    #[test]
    fn registers_numbers_and_memory_compare() {
        assert_eq!(holds("d0 == 5"), Some(true));
        assert_eq!(holds("d0 != 5"), Some(false));
        assert_eq!(holds("d0 < $6"), Some(true));
        assert_eq!(holds("d0 <= 4"), Some(false));
        assert_eq!(holds("d0 >= 5"), Some(true));
        assert_eq!(holds("a0 > $1FFF"), Some(true));
        assert_eq!(holds("d1 & $80"), Some(true));
        assert_eq!(holds("d1 & $4"), Some(false));
        assert_eq!(holds("[$3000] == $2A"), Some(true));
        assert_eq!(holds("[$3003].b == 42"), Some(true));
        assert_eq!(holds("[$3002].w == $2A"), Some(true));
        // A register and an offset
        assert_eq!(holds("[a0+$1000] == 42"), Some(true));
        assert_eq!(holds("d0 == [a0+$1000]"), Some(false));
    }

    #[test]
    fn what_cant_be_read_isnt_decided() {
        assert_eq!(holds("[$9000] == 0"), None);
    }

    #[test]
    fn bad_conditions() {
        for bad in [
            "d0",
            "d0 = 5",
            "== 5",
            "d0 == ",
            "[d0 == 5",
            "[a0].x == 1",
            "zz == 1",
        ] {
            assert!(Condition::parse(bad, &regs(), &()).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_guard_counts_the_hits_the_condition_holds_for() {
        let c = Condition::parse("d0 == 5", &regs(), &()).unwrap();
        let mut g = Guard::new(Some(c), 2);
        let mut other = regs();
        let mut stops = |g: &mut Guard, r: &RegisterFile| g.stops(r, &mut memory);
        assert!(!stops(&mut g, &regs())); // hit 1, skipped
        other.d[0] = 6;
        assert!(!stops(&mut g, &other)); // not counted
        assert!(!stops(&mut g, &regs())); // hit 2, skipped
        assert!(stops(&mut g, &regs())); // hit 3
        assert_eq!(g.describe(), "if d0 == 5, skip 2");
        assert!(Guard::default().is_empty());
    }
}
