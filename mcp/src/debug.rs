//! The debugger's vocabulary, as an agent writes and reads it: addresses,
//! breakpoints, registers, memory and instructions.
//!
//! Nothing here touches the emulator. Memory is a closure, so what is read
//! is the test's.

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use snow_core::cpu_m68k::cpu::HistoryEntry;
use snow_core::cpu_m68k::disassembler::Disassembler;
use snow_core::cpu_m68k::regs::{Register, RegisterFile};
use snow_core::emulator::comm::{Breakpoint, BusBreakpoint};
use snow_core::util::mac::traps::{TRAPS, trap_name, vector_name};

use crate::symbols::Symbolize;

/// Exceptions by name: the offset of their vector in the vector table
const EXCEPTIONS: [(&str, u32); 11] = [
    ("bus_error", 0x08),
    ("address_error", 0x0C),
    ("illegal_instruction", 0x10),
    ("zero_divide", 0x14),
    ("chk", 0x18),
    ("trapv", 0x1C),
    ("privilege_violation", 0x20),
    ("trace", 0x24),
    ("line_a", 0x28),
    ("line_f", 0x2C),
    ("format_error", 0x38),
];

/// The exceptions that are a program going wrong: not the A-line and F-line
/// traps, which are how it calls the system, or trace
const CRASHES: [&str; 7] = [
    "bus_error",
    "address_error",
    "illegal_instruction",
    "zero_divide",
    "chk",
    "trapv",
    "privilege_violation",
];

// ---- Addresses

/// An address: `$40A1B2` or `0x40A1B2` in hex, or decimal, or a register
/// (`pc`, `sp`, `a0` to `a7`, `d0` to `d7`, `usp`, `isp`, `vbr`), or the name of
/// a function of the program, with an offset added or taken off: `a7+4`,
/// `pc-$10`, `DoMenu+$20`. Or a line of the program's source: `looptest.c:233`.
pub fn parse_address(text: &str, regs: &RegisterFile, syms: &dyn Symbolize) -> Result<u32> {
    let text = text.trim();
    // A line of source, `looptest.c:233`, is the code of that line (or of the
    // next that has some): the digits after the last colon, and then nothing,
    // or an offset
    if let Some((file, rest)) = text.rsplit_once(':') {
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        let (line, offset) = rest.split_at(digits);
        let offset = offset.trim_start();
        if !file.is_empty() && digits > 0 && (offset.is_empty() || offset.starts_with(['+', '-'])) {
            let base = syms
                .address_of_line(file.trim(), line.parse().unwrap_or(u32::MAX))
                .map(|(address, _)| address)
                .with_context(|| {
                    format!(
                        "no code at {file}:{line}: the program's symbols with source lines (built with -g), \
                         loaded and in memory?"
                    )
                })?;
            return with_offset(base, offset, regs, syms);
        }
    }
    // The first term ends at the first + or - that isn't its first character
    let split = text
        .char_indices()
        .skip(1)
        .find(|&(_, c)| c == '+' || c == '-')
        .map_or(text.len(), |(i, _)| i);
    let (base, offset) = text.split_at(split);
    let base = number_or_register(base.trim(), regs, syms)?;
    with_offset(base, offset, regs, syms)
}

/// `base` with an offset added or taken off: `+4`, `-$10`, or nothing
fn with_offset(base: u32, offset: &str, regs: &RegisterFile, syms: &dyn Symbolize) -> Result<u32> {
    if offset.is_empty() {
        return Ok(base);
    }
    let amount = number_or_register(offset[1..].trim(), regs, syms)?;
    Ok(if offset.starts_with('+') {
        base.wrapping_add(amount)
    } else {
        base.wrapping_sub(amount)
    })
}

fn number_or_register(term: &str, regs: &RegisterFile, syms: &dyn Symbolize) -> Result<u32> {
    let lower = term.to_ascii_lowercase();
    if let Some(hex) = lower.strip_prefix('$').or_else(|| lower.strip_prefix("0x")) {
        return u32::from_str_radix(hex, 16)
            .with_context(|| format!("{term:?} isn't a hex number"));
    }
    if let Ok(n) = lower.parse::<u32>() {
        return Ok(n);
    }
    let register = |prefix: char, limit: usize| {
        lower
            .strip_prefix(prefix)
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|&n| n < limit && lower.len() == 2)
    };
    Ok(match lower.as_str() {
        "pc" => regs.pc,
        "sp" => regs.read_a::<u32>(7),
        "usp" => regs.usp,
        "isp" => regs.isp,
        "vbr" => regs.vbr,
        _ => match (register('a', 8), register('d', 8)) {
            (Some(n), _) => regs.read_a::<u32>(n),
            (_, Some(n)) => regs.d[n],
            // A name that isn't a register is a function, if the program's
            // symbols have it
            _ => syms.address_of(term).with_context(|| {
                format!(
                    "{term:?} isn't an address: $hex, 0xhex or decimal, a register (pc, sp, usp, \
                     isp, vbr, a0 to a7, d0 to d7), or a function of the program (symbols, if it \
                     is loaded and in memory)"
                )
            })?,
        },
    })
}

// ---- Writing

/// The register a name is: `pc`, `sr`, `d0` to `d7`, `a0` to `a7` (`sp` is
/// `a7`), `usp`, `isp`, `vbr`
pub fn parse_register(name: &str) -> Result<Register> {
    let lower = name.trim().to_ascii_lowercase();
    let numbered = |prefix: char| {
        lower
            .strip_prefix(prefix)
            .filter(|n| n.len() == 1)
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|&n| n < 8)
    };
    Ok(match lower.as_str() {
        "pc" => Register::PC,
        "sr" => Register::SR,
        "sp" => Register::An(7),
        "usp" => Register::USP,
        "isp" => Register::ISP,
        "vbr" => Register::VBR,
        _ => match (numbered('a'), numbered('d')) {
            (Some(n), _) => Register::An(n),
            (_, Some(n)) => Register::Dn(n),
            _ => bail!("no register {name:?}: pc, sr, d0 to d7, a0 to a7, sp, usp, isp or vbr"),
        },
    })
}

/// Bytes from hex digits, which may have spaces, `$` or `0x` in them:
/// `4E71`, `4E 71`, `$4E71`
pub fn parse_bytes(text: &str) -> Result<Vec<u8>> {
    let digits: String = text
        .replace("0x", " ")
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '$')
        .collect();
    if digits.is_empty() || digits.len() % 2 != 0 {
        bail!("bytes are an even number of hex digits, two to a byte: `4E71` or `4E 71`");
    }
    (0..digits.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&digits[i..i + 2], 16)
                .with_context(|| format!("{:?} isn't hex", &digits[i..i + 2]))
        })
        .collect()
}

// ---- Breakpoints

/// What a `breakpoint` call asks to set or clear, as breakpoints. `crash` is
/// the exceptions of [`CRASHES`] together.
pub fn parse_breakpoints(
    args: &Value,
    regs: &RegisterFile,
    syms: &dyn Symbolize,
) -> Result<Vec<Breakpoint>> {
    let kind = args.get("kind").and_then(Value::as_str).context(
        "kind is required: exec, read, write, access, exception, crash, trap or interrupt",
    )?;
    let address = || -> Result<u32> {
        parse_address(
            args.get("address")
                .and_then(Value::as_str)
                .context("address is required for this kind")?,
            regs,
            syms,
        )
    };
    Ok(match kind {
        "exec" => vec![Breakpoint::Execution(address()?)],
        "read" => vec![Breakpoint::Bus(BusBreakpoint::Read, address()?)],
        "write" => vec![Breakpoint::Bus(BusBreakpoint::Write, address()?)],
        "access" => vec![Breakpoint::Bus(BusBreakpoint::ReadWrite, address()?)],
        "exception" => vec![Breakpoint::ExceptionVector(exception(args)?)],
        "crash" => CRASHES
            .iter()
            .map(|name| Breakpoint::ExceptionVector(named_vector(name).unwrap_or_default()))
            .collect(),
        "trap" => vec![Breakpoint::LineA(trap_word(args)?)],
        "interrupt" => {
            let level = args
                .get("level")
                .and_then(Value::as_u64)
                .filter(|l| (1..=7).contains(l))
                .context("level is an interrupt level, 1 to 7")?;
            vec![Breakpoint::InterruptLevel(level as u8)]
        }
        other => bail!(
            "no kind {other:?}: exec, read, write, access, exception, crash, trap or interrupt"
        ),
    })
}

fn named_vector(name: &str) -> Option<u32> {
    EXCEPTIONS.iter().find(|(n, _)| *n == name).map(|(_, v)| *v)
}

/// The vector of an `exception` breakpoint, by name or by its offset
fn exception(args: &Value) -> Result<u32> {
    match args.get("exception") {
        Some(Value::String(name)) => {
            named_vector(&name.to_ascii_lowercase().replace([' ', '-'], "_")).with_context(|| {
                let names: Vec<_> = EXCEPTIONS.iter().map(|(n, _)| *n).collect();
                format!("no exception {name:?}: {names:?}, or the vector's offset as a number")
            })
        }
        Some(Value::Number(n)) => n
            .as_u64()
            .filter(|v| v % 4 == 0 && *v < 0x400)
            .map(|v| v as u32)
            .context("an exception vector's offset is a multiple of 4 below $400"),
        _ => bail!("exception is a name, such as bus_error, or the vector's offset"),
    }
}

/// The trap word of a `trap` breakpoint, by name (`NewWindow` or `_NewWindow`)
/// or as the word
fn trap_word(args: &Value) -> Result<u16> {
    match args.get("trap") {
        Some(Value::String(name)) => {
            let bare = name.trim().trim_start_matches('_');
            if let Some(hex) = bare.strip_prefix('$').or_else(|| bare.strip_prefix("0x")) {
                return u16::from_str_radix(hex, 16)
                    .with_context(|| format!("{name:?} isn't a trap word"));
            }
            TRAPS
                .iter()
                .find(|(_, n)| n.eq_ignore_ascii_case(bare))
                .map(|(w, _)| *w)
                .with_context(|| {
                    format!("no trap {name:?}: its name, such as NewWindow, or the word, $A913")
                })
        }
        Some(Value::Number(n)) => n
            .as_u64()
            .and_then(|w| u16::try_from(w).ok())
            .filter(|w| w & 0xF000 == 0xA000)
            .context("a trap word is $A000 to $AFFF"),
        _ => bail!("trap is a name, such as NewWindow, or the word, $A913"),
    }
}

/// A breakpoint in words
pub fn describe_breakpoint(bp: &Breakpoint) -> String {
    match bp {
        Breakpoint::Execution(a) => format!("exec ${a:08X}"),
        Breakpoint::Bus(kind, a) => format!(
            "{} ${a:08X}",
            match kind {
                BusBreakpoint::Read => "read",
                BusBreakpoint::Write => "write",
                BusBreakpoint::ReadWrite => "access",
            }
        ),
        Breakpoint::InterruptLevel(l) => format!("interrupt level {l}"),
        Breakpoint::ExceptionVector(v) => format!(
            "exception {} (vector ${v:02X})",
            vector_name(*v).unwrap_or("unknown")
        ),
        Breakpoint::LineA(w) => format!("trap _{} (${w:04X})", trap_name(*w).unwrap_or("unknown")),
        Breakpoint::LineF(w) => format!("F-line ${w:04X}"),
        Breakpoint::StepOver(a) => format!("step over to ${a:08X}"),
        Breakpoint::StepOut(a) => format!("step out of the frame at ${a:08X}"),
    }
}

/// A breakpoint in words, with the function an address is in
pub fn describe_breakpoint_at(bp: &Breakpoint, syms: &dyn Symbolize) -> String {
    let address = match bp {
        Breakpoint::Execution(a) | Breakpoint::Bus(_, a) => Some(*a),
        _ => None,
    };
    format!(
        "{}{}",
        describe_breakpoint(bp),
        address.map_or_else(String::new, |a| where_is(syms, a))
    )
}

// ---- Registers

fn hex(v: u32) -> String {
    format!("${v:08X}")
}

/// The registers, as JSON: A7 is the stack pointer in use, and the stack
/// pointers not in use are kept as they are
pub fn format_registers(regs: &RegisterFile, syms: &dyn Symbolize) -> Value {
    let mut o = Map::new();
    o.insert("pc".into(), json!(hex(regs.pc)));
    if let Some(name) = syms.name_of(regs.pc) {
        o.insert("pc_in".into(), json!(name));
    }
    if let Some(line) = syms.line_of(regs.pc) {
        o.insert("pc_line".into(), json!(line.short()));
        if let Some(text) = line.text() {
            o.insert("pc_source".into(), json!(text));
        }
    }
    let sr = regs.sr;
    o.insert("sr".into(), json!(format!("${:04X}", sr.sr())));
    // Upper case: set
    let flag = |set: bool, c: char| if set { c } else { c.to_ascii_lowercase() };
    o.insert(
        "flags".into(),
        json!(format!(
            "{}{}{}{}{}",
            flag(sr.x(), 'X'),
            flag(sr.n(), 'N'),
            flag(sr.z(), 'Z'),
            flag(sr.v(), 'V'),
            flag(sr.c(), 'C')
        )),
    );
    o.insert(
        "mode".into(),
        json!(if sr.supervisor() {
            "supervisor"
        } else {
            "user"
        }),
    );
    o.insert("interrupt_mask".into(), json!(sr.int_prio_mask()));
    o.insert(
        "d".into(),
        json!(regs.d.iter().map(|&v| hex(v)).collect::<Vec<_>>()),
    );
    let mut a: Vec<String> = regs.a.iter().map(|&v| hex(v)).collect();
    a.push(hex(regs.read_a::<u32>(7)));
    o.insert("a".into(), json!(a));
    o.insert("usp".into(), json!(hex(regs.usp)));
    o.insert("isp".into(), json!(hex(regs.isp)));
    o.insert("msp".into(), json!(hex(regs.msp)));
    o.insert("vbr".into(), json!(hex(regs.vbr)));
    Value::Object(o)
}

// ---- Memory and instructions

/// ` <DoMenu+0x1E>` after an address that is in a function of the program, or
/// nothing
pub fn place(syms: &dyn Symbolize, address: u32) -> String {
    syms.name_of(address)
        .map_or_else(String::new, |name| format!(" <{name}>"))
}

/// The function and the line of source an address is in: ` <DoMenu+0x1E>
/// looptest.c:233`, or what of them is known
pub fn where_is(syms: &dyn Symbolize, address: u32) -> String {
    format!(
        "{}{}",
        place(syms, address),
        syms.line_of(address)
            .map_or_else(String::new, |l| format!(" {}", l.short()))
    )
}

/// Bytes as a hex dump, 16 to a line, `??` for what can't be read
pub fn hex_dump(addr: u32, bytes: &[Option<u8>]) -> String {
    let mut out = String::new();
    for (i, line) in bytes.chunks(16).enumerate() {
        let at = addr.wrapping_add((i * 16) as u32);
        let hexes: Vec<String> = line
            .iter()
            .map(|b| b.map_or("??".to_string(), |b| format!("{b:02X}")))
            .collect();
        let ascii: String = line
            .iter()
            .map(|b| match b {
                Some(b) if (0x20..0x7F).contains(b) => char::from(*b),
                Some(_) => '.',
                None => '?',
            })
            .collect();
        out.push_str(&format!("${at:08X}  {:<47}  |{ascii}|\n", hexes.join(" ")));
    }
    out
}

/// `count` instructions from `addr`, one to a line, with the system call an
/// A-line trap makes. `bytes` is what is read from `addr` on: it ends where
/// the memory does.
pub fn disassemble(
    addr: u32,
    bytes: &[Option<u8>],
    count: usize,
    syms: &dyn Symbolize,
) -> Vec<String> {
    let mut readable = bytes.iter().map_while(|b| *b);
    let mut previous = None;
    Disassembler::from(&mut readable, addr)
        .take(count)
        .map(|entry| {
            // The comment: the line of source, where it changes, and the
            // system call a trap makes
            let line = syms.line_of(entry.addr);
            let mut notes = Vec::new();
            if let Some(l) = &line {
                if previous.as_ref() != Some(l) {
                    notes.push(l.short());
                }
                previous = line.clone();
            }
            if entry.is_linea() {
                notes.extend(trap_name(entry.opcode()).map(|n| format!("_{n}")));
            }
            format!(
                "${:08X}{}  {:<16} {}{}",
                entry.addr,
                place(syms, entry.addr),
                entry.raw_as_string(),
                entry.str,
                if notes.is_empty() {
                    String::new()
                } else {
                    format!("   ; {}", notes.join("  "))
                }
            )
        })
        .collect()
}

/// The instructions the CPU ran, one to a line, as `disassemble` says them,
/// from the bytes the CPU fetched, which are what ran if the code has changed
/// since; a branch says whether it was taken. An exception is a line of its
/// own, with the cycle.
pub fn format_history(history: &[HistoryEntry], syms: &dyn Symbolize) -> Vec<String> {
    history
        .iter()
        .map(|entry| match entry {
            HistoryEntry::Instruction(i) => {
                let bytes: Vec<Option<u8>> = i.raw.iter().map(|&b| Some(b)).collect();
                let line = disassemble(i.pc, &bytes, 1, syms)
                    .pop()
                    .unwrap_or_else(|| format!("${:08X}  ??", i.pc));
                match i.branch_taken {
                    Some(true) => format!("{line}   [taken]"),
                    Some(false) => format!("{line}   [not taken]"),
                    None => line,
                }
            }
            HistoryEntry::Exception { vector, cycles } => format!(
                "-- exception {} (vector ${vector:X}) at cycle {cycles}",
                vector_name(*vector).unwrap_or("unknown")
            ),
            HistoryEntry::Pagefault { address, write } => format!(
                "-- page fault at ${address:08X} ({})",
                if *write { "write" } else { "read" }
            ),
        })
        .collect()
}

// ---- Stopped

/// What to say when the CPU has stopped: why, where, and, for a CPU that took
/// an exception, where the instruction that caused it was, from the frame the
/// exception pushed. `read` reads `len` bytes from an address.
pub fn stop_report(
    cause: Option<&Breakpoint>,
    cycles: u64,
    regs: &RegisterFile,
    syms: &dyn Symbolize,
    mut read: impl FnMut(u32, usize) -> Vec<Option<u8>>,
) -> String {
    let mut out = String::new();
    let why = cause.map_or("stopped on request, or by a step".to_string(), |bp| {
        describe_breakpoint_at(bp, syms)
    });
    out.push_str(&format!("the CPU stopped at cycle {cycles}: {why}\n"));
    out.push_str(&format!("PC={}{}\n", hex(regs.pc), where_is(syms, regs.pc)));
    if let Some(text) = syms.line_of(regs.pc).and_then(|l| l.text()) {
        out.push_str(&format!("  {text}\n"));
    }

    // An exception pushes SR and a PC, and after them a word with the vector
    // offset (and a format, on the 68020 and later). The PC is that of the
    // instruction that faulted, or, for an A-line or F-line trap, that of the
    // trap's own word. The CPU is at the handler by now.
    let how = match cause {
        Some(Breakpoint::ExceptionVector(_)) => Some("the exception was taken at"),
        Some(Breakpoint::LineA(_) | Breakpoint::LineF(_)) => Some("the trap was called at"),
        _ => None,
    };
    if let Some(how) = how {
        let sp = regs.read_a::<u32>(7);
        let frame = read(sp, 8);
        if frame.iter().all(Option::is_some) {
            let b: Vec<u8> = frame.iter().map(|b| b.unwrap_or(0)).collect();
            let sr = u16::from_be_bytes([b[0], b[1]]);
            let pc = u32::from_be_bytes([b[2], b[3], b[4], b[5]]);
            out.push_str(&format!(
                "{how} {}{} (SR=${sr:04X}); PC is the system's handler\n",
                hex(pc),
                where_is(syms, pc)
            ));
            let code = read(pc, 30);
            for line in disassemble(pc, &code, 3, syms) {
                out.push_str(&format!("  {line}\n"));
            }
        }
    } else {
        let code = read(regs.pc, 24);
        out.push_str("next:\n");
        for line in disassemble(regs.pc, &code, 3, syms) {
            out.push_str(&format!("  {line}\n"));
        }
    }

    let sp = regs.read_a::<u32>(7);
    out.push_str(&format!("stack at SP={}:\n", hex(sp)));
    out.push_str(&hex_dump(sp, &read(sp, 32)));
    out.push_str(&format!("{}\n", format_registers(regs, syms)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use snow_core::cpu_m68k::cpu::HistoryEntryInstruction;

    #[test]
    fn history_is_disassembled_from_the_bytes_that_ran() {
        let mut nop = HistoryEntryInstruction {
            pc: 0x4000,
            ..Default::default()
        };
        nop.raw.try_extend_from_slice(&[0x4E, 0x71]).unwrap();
        let mut bra = HistoryEntryInstruction {
            pc: 0x4002,
            branch_taken: Some(true),
            ..Default::default()
        };
        bra.raw.try_extend_from_slice(&[0x60, 0xFC]).unwrap();
        let lines = format_history(
            &[
                HistoryEntry::Instruction(nop),
                HistoryEntry::Instruction(bra),
                HistoryEntry::Exception {
                    vector: 0x8,
                    cycles: 99,
                },
            ],
            &(),
        );
        assert!(
            lines[0].starts_with("$00004000") && lines[0].contains("NOP"),
            "{}",
            lines[0]
        );
        assert!(
            lines[1].starts_with("$00004002") && lines[1].ends_with("[taken]"),
            "{}",
            lines[1]
        );
        assert!(
            lines[2].contains("Bus Error") && lines[2].contains("cycle 99"),
            "{}",
            lines[2]
        );
    }

    #[test]
    fn registers_by_name() {
        assert_eq!(parse_register("PC").unwrap(), Register::PC);
        assert_eq!(parse_register("sp").unwrap(), Register::An(7));
        assert_eq!(parse_register("a3").unwrap(), Register::An(3));
        assert_eq!(parse_register(" d0 ").unwrap(), Register::Dn(0));
        for bad in ["d8", "a10", "x", "d"] {
            assert!(parse_register(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn bytes_from_hex() {
        assert_eq!(parse_bytes("4E71").unwrap(), [0x4E, 0x71]);
        assert_eq!(parse_bytes("4e 71 $0A").unwrap(), [0x4E, 0x71, 0x0A]);
        assert_eq!(parse_bytes("0x4E71").unwrap(), [0x4E, 0x71]);
        for bad in ["", "4E7", "zz"] {
            assert!(parse_bytes(bad).is_err(), "{bad:?}");
        }
    }

    fn regs() -> RegisterFile {
        let mut r = RegisterFile::new();
        r.pc = 0x0040_2A10;
        r.d[3] = 0x1234;
        r.a[0] = 0x0075_0000;
        r.usp = 0x00FF_0000;
        r
    }

    fn address(text: &str) -> Result<u32> {
        parse_address(text, &regs(), &())
    }

    #[test]
    fn addresses_in_hex_decimal_and_registers() {
        assert_eq!(address("$40A1B2").unwrap(), 0x0040_A1B2);
        assert_eq!(address("0x40a1b2").unwrap(), 0x0040_A1B2);
        assert_eq!(address("4096").unwrap(), 4096);
        assert_eq!(address("pc").unwrap(), 0x0040_2A10);
        assert_eq!(address("PC").unwrap(), 0x0040_2A10);
        assert_eq!(address("a0").unwrap(), 0x0075_0000);
        assert_eq!(address("d3").unwrap(), 0x1234);
        assert_eq!(address("usp").unwrap(), 0x00FF_0000);
    }

    #[test]
    fn addresses_with_an_offset() {
        assert_eq!(address("a0+4").unwrap(), 0x0075_0004);
        assert_eq!(address("pc - $10").unwrap(), 0x0040_2A00);
        assert_eq!(address("$100+d3").unwrap(), 0x1334);
        // Below zero wraps, as the CPU's addresses do
        assert_eq!(address("0-1").unwrap(), u32::MAX);
    }

    #[test]
    fn addresses_that_are_not() {
        for text in ["", "zz", "$xyz", "a9", "d8", "pcc", "a0+", "a0+$zz"] {
            assert!(address(text).is_err(), "{text:?}");
        }
    }

    fn breakpoints(args: Value) -> Result<Vec<Breakpoint>> {
        parse_breakpoints(&args, &regs(), &())
    }

    #[test]
    fn breakpoints_by_kind() {
        assert_eq!(
            breakpoints(json!({"kind": "exec", "address": "$402A10"})).unwrap(),
            [Breakpoint::Execution(0x0040_2A10)]
        );
        assert_eq!(
            breakpoints(json!({"kind": "write", "address": "a0"})).unwrap(),
            [Breakpoint::Bus(BusBreakpoint::Write, 0x0075_0000)]
        );
        assert_eq!(
            breakpoints(json!({"kind": "interrupt", "level": 3})).unwrap(),
            [Breakpoint::InterruptLevel(3)]
        );
    }

    #[test]
    fn exceptions_by_name_and_by_number() {
        assert_eq!(
            breakpoints(json!({"kind": "exception", "exception": "bus_error"})).unwrap(),
            [Breakpoint::ExceptionVector(0x08)]
        );
        assert_eq!(
            breakpoints(json!({"kind": "exception", "exception": "Illegal Instruction"})).unwrap(),
            [Breakpoint::ExceptionVector(0x10)]
        );
        assert_eq!(
            breakpoints(json!({"kind": "exception", "exception": 0x14})).unwrap(),
            [Breakpoint::ExceptionVector(0x14)]
        );
        assert!(breakpoints(json!({"kind": "exception", "exception": 6})).is_err());
        assert!(breakpoints(json!({"kind": "exception", "exception": "nope"})).is_err());
    }

    #[test]
    fn crash_is_the_program_going_wrong_and_not_its_system_calls() {
        let crash = breakpoints(json!({"kind": "crash"})).unwrap();
        assert_eq!(crash.len(), 7);
        assert!(crash.contains(&Breakpoint::ExceptionVector(0x08)));
        assert!(crash.contains(&Breakpoint::ExceptionVector(0x0C)));
        assert!(crash.contains(&Breakpoint::ExceptionVector(0x10)));
        // A-line and F-line are how a program calls the system
        assert!(!crash.contains(&Breakpoint::ExceptionVector(0x28)));
        assert!(!crash.contains(&Breakpoint::ExceptionVector(0x2C)));
    }

    #[test]
    fn traps_by_name_and_by_word() {
        assert_eq!(
            breakpoints(json!({"kind": "trap", "trap": "NewWindow"})).unwrap(),
            [Breakpoint::LineA(0xA913)]
        );
        assert_eq!(
            breakpoints(json!({"kind": "trap", "trap": "_launch"})).unwrap(),
            [Breakpoint::LineA(0xA9F2)]
        );
        assert_eq!(
            breakpoints(json!({"kind": "trap", "trap": "$A9F2"})).unwrap(),
            [Breakpoint::LineA(0xA9F2)]
        );
        assert!(breakpoints(json!({"kind": "trap", "trap": "NoSuchTrap"})).is_err());
        assert!(breakpoints(json!({"kind": "trap", "trap": 0x1234})).is_err());
    }

    #[test]
    fn breakpoints_that_make_no_sense() {
        for args in [
            json!({}),
            json!({"kind": "nope"}),
            json!({"kind": "exec"}),
            json!({"kind": "interrupt", "level": 9}),
            json!({"kind": "interrupt"}),
        ] {
            assert!(breakpoints(args.clone()).is_err(), "{args}");
        }
    }

    #[test]
    fn breakpoints_in_words() {
        assert_eq!(
            describe_breakpoint(&Breakpoint::ExceptionVector(0x08)),
            "exception Bus Error (vector $08)"
        );
        assert_eq!(
            describe_breakpoint(&Breakpoint::LineA(0xA913)),
            "trap _NewWindow ($A913)"
        );
        assert_eq!(
            describe_breakpoint(&Breakpoint::Bus(BusBreakpoint::ReadWrite, 0x90A)),
            "access $0000090A"
        );
    }

    #[test]
    fn registers_as_text_with_the_stack_pointer_in_use() {
        let mut r = regs();
        r.sr.set_supervisor(true);
        r.isp = 0x0001_0000;
        r.sr.set_z(true);
        r.sr.set_c(true);
        let v = format_registers(&r, &());
        assert_eq!(v["pc"], "$00402A10");
        assert_eq!(v["mode"], "supervisor");
        assert_eq!(v["flags"], "xnZvC");
        assert_eq!(v["d"][3], "$00001234");
        assert_eq!(v["a"][0], "$00750000");
        // A7 is the supervisor stack pointer while in supervisor mode
        assert_eq!(v["a"][7], "$00010000");
        r.sr.set_supervisor(false);
        assert_eq!(format_registers(&r, &())["a"][7], "$00FF0000");
    }

    #[test]
    fn a_hex_dump_with_unreadable_bytes() {
        let mut bytes: Vec<Option<u8>> = b"LoopTest\0\x01Zz~".iter().map(|&b| Some(b)).collect();
        bytes.push(None);
        bytes.push(Some(b'!'));
        bytes.push(None);
        bytes.extend(std::iter::repeat_n(Some(0x41), 3));
        let dump = hex_dump(0x90A, &bytes);
        let lines: Vec<&str> = dump.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(
            lines[0].starts_with(
                "$0000090A  4C 6F 6F 70 54 65 73 74 00 01 5A 7A 7E ?? 21 ??  |LoopTest..Zz~?!?|"
            ),
            "{}",
            lines[0]
        );
        assert!(lines[1].starts_with("$0000091A  41 41 41"), "{}", lines[1]);
    }

    /// NOP, then ILLEGAL, then the A-line trap _NewWindow
    const CODE: [u8; 6] = [0x4E, 0x71, 0x4A, 0xFC, 0xA9, 0x13];

    fn bytes(code: &[u8]) -> Vec<Option<u8>> {
        code.iter().map(|&b| Some(b)).collect()
    }

    #[test]
    fn instructions_with_the_system_call_a_trap_makes() {
        let lines = disassemble(0x1000, &bytes(&CODE), 5, &());
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[0].starts_with("$00001000  4E71"), "{}", lines[0]);
        assert!(lines[0].contains("NOP"), "{}", lines[0]);
        assert!(lines[1].starts_with("$00001002  4AFC"), "{}", lines[1]);
        assert!(lines[2].starts_with("$00001004  A913"), "{}", lines[2]);
        assert!(lines[2].ends_with("; _NewWindow"), "{}", lines[2]);
    }

    #[test]
    fn instructions_stop_where_memory_does() {
        let mut mem = bytes(&CODE);
        mem.insert(2, None);
        assert_eq!(disassemble(0, &mem, 5, &()).len(), 1);
        assert_eq!(disassemble(0, &[], 5, &()).len(), 0);
        assert_eq!(disassemble(0, &bytes(&CODE), 2, &()).len(), 2);
    }

    /// Memory for a report: the exception frame of a bus error at $402A00,
    /// on a stack at $1000, and the code there
    fn read(addr: u32, len: usize) -> Vec<Option<u8>> {
        let mut mem = std::collections::HashMap::new();
        for (i, b) in [0x20, 0x04, 0x00, 0x40, 0x2A, 0x00, 0x20, 0x08]
            .iter()
            .enumerate()
        {
            mem.insert(0x1000 + i as u32, *b);
        }
        for (i, b) in CODE.iter().enumerate() {
            mem.insert(0x0040_2A00 + i as u32, *b);
        }
        (0..len)
            .map(|i| mem.get(&(addr + i as u32)).copied())
            .collect()
    }

    #[test]
    fn a_stop_at_an_exception_says_where_it_was_taken() {
        let mut r = regs();
        r.pc = 0x0000_F000;
        r.sr.set_supervisor(true);
        r.isp = 0x1000;
        let report = stop_report(
            Some(&Breakpoint::ExceptionVector(0x08)),
            12345,
            &r,
            &(),
            read,
        );
        assert!(
            report.contains("cycle 12345: exception Bus Error"),
            "{report}"
        );
        assert!(report.contains("taken at $00402A00"), "{report}");
        assert!(report.contains("SR=$2004"), "{report}");
        assert!(report.contains("$00402A00  4E71"), "{report}");
        assert!(report.contains("stack at SP=$00001000"), "{report}");
        assert!(report.contains("PC=$0000F000"), "{report}");
    }

    #[test]
    fn a_stop_that_is_not_an_exception_says_what_is_next() {
        let mut r = regs();
        r.pc = 0x0040_2A00;
        let report = stop_report(Some(&Breakpoint::Execution(0x0040_2A00)), 7, &r, &(), read);
        assert!(report.contains("exec $00402A00"), "{report}");
        assert!(report.contains("next:"), "{report}");
        assert!(report.contains("$00402A00  4E71"), "{report}");
        let on_request = stop_report(None, 7, &r, &(), read);
        assert!(on_request.contains("stopped on request"), "{on_request}");
        assert!(on_request.contains("next:"), "{on_request}");
    }

    #[test]
    fn a_stop_at_a_trap_says_where_it_was_called_from() {
        // The A-line handler's frame: SR, the trap's address, vector offset $28
        let mut r = regs();
        r.sr.set_supervisor(true);
        r.isp = 0x1000;
        let frame_and_code = |addr: u32, len: usize| -> Vec<Option<u8>> {
            let mut mem = std::collections::HashMap::new();
            for (i, b) in [0x20, 0x04, 0x00, 0x40, 0x2A, 0x04, 0x00, 0x28]
                .iter()
                .enumerate()
            {
                mem.insert(0x1000 + i as u32, *b);
            }
            for (i, b) in CODE.iter().enumerate() {
                mem.insert(0x0040_2A00 + i as u32, *b);
            }
            (0..len)
                .map(|i| mem.get(&(addr + i as u32)).copied())
                .collect()
        };
        let report = stop_report(
            Some(&Breakpoint::LineA(0xA913)),
            99,
            &r,
            &(),
            frame_and_code,
        );
        assert!(report.contains("trap _NewWindow ($A913)"), "{report}");
        assert!(
            report.contains("the trap was called at $00402A04"),
            "{report}"
        );
        // The trap itself, with its name
        assert!(report.contains("$00402A04  A913"), "{report}");
        assert!(report.contains("; _NewWindow"), "{report}");
    }

    #[test]
    fn a_stop_with_an_unreadable_frame_doesnt_guess() {
        let mut r = regs();
        r.sr.set_supervisor(true);
        r.isp = 0x9000_0000;
        let report = stop_report(Some(&Breakpoint::ExceptionVector(0x10)), 1, &r, &(), read);
        assert!(!report.contains("taken at"), "{report}");
        assert!(report.contains("exception Illegal Instruction"), "{report}");
    }

    /// Functions at fixed places, (name, start, size), and lines of source
    /// that start at an address, (address, file, line)
    struct Names(Vec<(&'static str, u32, u32)>, Vec<(u32, &'static str, u32)>);

    impl Symbolize for Names {
        fn name_of(&self, address: u32) -> Option<String> {
            self.0
                .iter()
                .find(|(_, start, size)| (*start..start + size).contains(&address))
                .map(|(name, start, _)| match address - start {
                    0 => (*name).to_string(),
                    off => format!("{name}+0x{off:X}"),
                })
        }
        fn address_of(&self, name: &str) -> Option<u32> {
            self.0
                .iter()
                .find(|(n, _, _)| *n == name)
                .map(|(_, a, _)| *a)
        }
        fn line_of(&self, address: u32) -> Option<crate::symbols::SourceLine> {
            self.1
                .iter()
                .filter(|(a, _, _)| *a <= address)
                .max_by_key(|(a, _, _)| *a)
                .filter(|_| self.name_of(address).is_some())
                .map(|(_, file, line)| crate::symbols::SourceLine {
                    file: (*file).to_string(),
                    line: *line,
                })
        }
        fn address_of_line(&self, file: &str, line: u32) -> Option<(u32, u32)> {
            self.1
                .iter()
                .find(|(_, f, l)| f.ends_with(file) && *l >= line)
                .map(|(a, _, l)| (*a, *l))
        }
    }

    /// DoMenu is where `CODE` is in the stop reports' memory
    fn names() -> Names {
        Names(
            vec![
                ("DoMenu", 0x0040_2A00, 0x20),
                ("ShowState", 0x0040_2B00, 0x40),
            ],
            // NOP is 2 bytes, so line 233 is the ILLEGAL at +2
            vec![
                (0x0040_2A00, "/w/testapp/looptest.c", 232),
                (0x0040_2A02, "/w/testapp/looptest.c", 233),
                (0x0040_2B00, "/w/testapp/looptest.c", 77),
            ],
        )
    }

    #[test]
    fn a_function_is_an_address() {
        let n = names();
        let at = |text: &str| parse_address(text, &regs(), &n);
        assert_eq!(at("DoMenu").unwrap(), 0x0040_2A00);
        assert_eq!(at("DoMenu+$1E").unwrap(), 0x0040_2A1E);
        assert_eq!(at("ShowState - 4").unwrap(), 0x0040_2AFC);
        // A register comes first, whatever a function is called
        assert_eq!(at("pc").unwrap(), 0x0040_2A10);
        let err = at("NoSuchFunction").unwrap_err().to_string();
        assert!(err.contains("function of the program"), "{err}");
        // With no symbols at all it is the same error
        assert!(parse_address("DoMenu", &regs(), &()).is_err());
    }

    #[test]
    fn a_breakpoint_on_a_function() {
        let n = names();
        let args = json!({"kind": "exec", "address": "ShowState+4"});
        let bps = parse_breakpoints(&args, &regs(), &n).unwrap();
        assert_eq!(bps, [Breakpoint::Execution(0x0040_2B04)]);
        assert_eq!(
            describe_breakpoint_at(&bps[0], &n),
            "exec $00402B04 <ShowState+0x4> looptest.c:77"
        );
        // Not for what isn't an address
        assert_eq!(
            describe_breakpoint_at(&Breakpoint::ExceptionVector(8), &n),
            "exception Bus Error (vector $08)"
        );
    }

    #[test]
    fn instructions_and_registers_say_which_function() {
        let n = names();
        let lines = disassemble(0x0040_2A00, &bytes(&CODE), 3, &n);
        assert!(
            lines[0].starts_with("$00402A00 <DoMenu>  4E71"),
            "{}",
            lines[0]
        );
        assert!(
            lines[1].starts_with("$00402A02 <DoMenu+0x2>  4AFC"),
            "{}",
            lines[1]
        );
        // Outside any function, none
        let lines = disassemble(0x0010_0000, &bytes(&CODE), 1, &n);
        assert!(lines[0].starts_with("$00100000  4E71"), "{}", lines[0]);
        let v = format_registers(&regs(), &n);
        assert_eq!(v["pc_in"], "DoMenu+0x10");
        assert!(format_registers(&regs(), &())["pc_in"].is_null());
    }

    #[test]
    fn a_stop_report_says_where_in_the_program() {
        let n = names();
        let mut r = regs();
        r.pc = 0x0000_F000;
        r.sr.set_supervisor(true);
        r.isp = 0x1000;
        let report = stop_report(Some(&Breakpoint::ExceptionVector(0x08)), 5, &r, &n, read);
        // The exception was taken at $402A00, the start of DoMenu
        assert!(report.contains("taken at $00402A00 <DoMenu>"), "{report}");
        assert!(report.contains("$00402A00 <DoMenu>  4E71"), "{report}");
        // The handler is in the ROM or the System: no name
        assert!(report.contains("PC=$0000F000\n"), "{report}");

        let mut at = regs();
        at.pc = 0x0040_2B04;
        let report = stop_report(Some(&Breakpoint::Execution(0x0040_2B04)), 5, &at, &n, read);
        assert!(
            report.contains("exec $00402B04 <ShowState+0x4>"),
            "{report}"
        );
        assert!(report.contains("PC=$00402B04 <ShowState+0x4>"), "{report}");
    }

    #[test]
    fn a_line_of_source_is_an_address() {
        let n = names();
        let at = |text: &str| parse_address(text, &regs(), &n);
        assert_eq!(at("looptest.c:233").unwrap(), 0x0040_2A02);
        assert_eq!(at("testapp/looptest.c:233").unwrap(), 0x0040_2A02);
        // A line with no code is the next
        assert_eq!(at("looptest.c:233").unwrap(), at("looptest.c:233").unwrap());
        // With an offset, as any address
        assert_eq!(at("looptest.c:233+4").unwrap(), 0x0040_2A06);
        assert_eq!(at("looptest.c:233 - 2").unwrap(), 0x0040_2A00);
        assert_eq!(at("testapp/looptest.c:233+$10").unwrap(), 0x0040_2A12);
        // Not a file and a line
        assert_eq!(at("$402A00").unwrap(), 0x0040_2A00);
        assert!(at("looptest.c:233x").is_err());
        assert!(at(":233").is_err());
        let err = at("other.c:5").unwrap_err().to_string();
        assert!(err.contains("no code at"), "{err}");
        // Without symbols it says what to do
        let err = parse_address("looptest.c:233", &regs(), &())
            .unwrap_err()
            .to_string();
        assert!(err.contains("built with -g"), "{err}");
        // A breakpoint there, and said with its line
        let args = json!({"kind": "exec", "address": "looptest.c:233"});
        let bps = parse_breakpoints(&args, &regs(), &n).unwrap();
        assert_eq!(bps, [Breakpoint::Execution(0x0040_2A02)]);
        assert_eq!(
            describe_breakpoint_at(&bps[0], &n),
            "exec $00402A02 <DoMenu+0x2> looptest.c:233"
        );
    }

    #[test]
    fn disassembly_marks_where_the_source_line_changes() {
        let n = names();
        // NOP at +0 (line 232), ILLEGAL at +2 (233), then the A-line trap
        let lines = disassemble(0x0040_2A00, &bytes(&CODE), 3, &n);
        assert!(lines[0].ends_with("NOP   ; looptest.c:232"), "{}", lines[0]);
        assert!(
            lines[1].ends_with("ILLEGAL   ; looptest.c:233"),
            "{}",
            lines[1]
        );
        // Still line 233: no mark, but the call it makes
        assert!(lines[2].ends_with("; _NewWindow"), "{}", lines[2]);
        assert!(!lines[2].contains("looptest.c"), "{}", lines[2]);
        // With no line info, only the call
        let lines = disassemble(0x0040_2A00, &bytes(&CODE), 3, &());
        assert!(lines[0].ends_with("NOP"), "{}", lines[0]);
        assert!(lines[2].ends_with("; _NewWindow"), "{}", lines[2]);
    }

    #[test]
    fn a_report_and_the_registers_say_the_line() {
        let n = names();
        let mut r = regs();
        r.pc = 0x0040_2A02;
        let report = stop_report(Some(&Breakpoint::Execution(0x0040_2A02)), 5, &r, &n, read);
        assert!(
            report.contains("PC=$00402A02 <DoMenu+0x2> looptest.c:233"),
            "{report}"
        );
        let v = format_registers(&r, &n);
        assert_eq!(v["pc_line"], "looptest.c:233");
        assert!(format_registers(&r, &())["pc_line"].is_null());
        assert_eq!(where_is(&n, 0x0040_2B00), " <ShowState> looptest.c:77");
        assert_eq!(where_is(&n, 0x0000_0100), "");
    }
}
