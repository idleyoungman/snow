//! National Semiconductor SONIC (DP83932) Ethernet controller, which the Quadra
//! 800 puts on the I/O bus.
//!
//! This is a **stub**: the registers are there, with their documented reset
//! values, the self-clearing command bits and the interrupt status/mask pair, but
//! neither the DMA engine, the buffer management (the RRA/RDA/TDA descriptor
//! lists and the buffer areas) nor the media path are modelled. Its purpose is to
//! make the ROM's probes of the Ethernet option visible, rather than having them
//! fall through to the bus' "unimplemented address" warning.
//!
//! References:
//! * `docs/sonic_dp83932.md`, for the machine's integration and the open questions
//! * National Semiconductor, *DP83932C-20/25/33 MHz SONIC Systems-Oriented
//!   Network Interface Controller* (sections 4 and 5), `DP83932C-20.PDF`

use std::fmt::{Display, Formatter};

use crate::bus::Address;
use crate::debuggable::{Debuggable, DebuggableProperties};
use crate::types::Byte;

use log::debug;
use serde::{Deserialize, Serialize};

/// The SONIC answers at $5000_A000 (Developer Note, "Addresses of I/O devices").
/// It has 64 16-bit registers, selected by RA5-RA0, inside a $2000 byte window,
/// which therefore aliases. How far apart the registers are inside that window is
/// not documented; here one register takes one word, and the even byte of the
/// word holds its high byte.
const REGS: usize = 0x40;

/// The Ethernet PROM answers next to it, at $5000_8000, in another $2000 window.
/// What it holds is not documented: here it is an empty array of the right size,
/// which the ROM's reads and writes go through.
const PROM_SIZE: usize = 0x2000;

// Registers, by their RA[5:0] value (data sheet tables 4-1 and 4-2)
const REG_CR: usize = 0x00;
const REG_DCR: usize = 0x01;
const REG_RCR: usize = 0x02;
const REG_TCR: usize = 0x03;
const REG_IMR: usize = 0x04;
const REG_ISR: usize = 0x05;
const REG_UTDA: usize = 0x06;
const REG_CTDA: usize = 0x07;
const REG_TPS: usize = 0x08;
const REG_TFC: usize = 0x09;
const REG_TSA0: usize = 0x0A;
const REG_TSA1: usize = 0x0B;
const REG_TFS: usize = 0x0C;
const REG_URDA: usize = 0x0D;
const REG_CRDA: usize = 0x0E;
const REG_EOBC: usize = 0x13;
const REG_URRA: usize = 0x14;
const REG_RSA: usize = 0x15;
const REG_REA: usize = 0x16;
const REG_RRP: usize = 0x17;
const REG_RWP: usize = 0x18;
const REG_TTDA: usize = 0x20;
const REG_CEP: usize = 0x21;
const REG_CAP2: usize = 0x22;
const REG_CAP1: usize = 0x23;
const REG_CAP0: usize = 0x24;
const REG_CE: usize = 0x25;
const REG_CDP: usize = 0x26;
const REG_CDC: usize = 0x27;
const REG_SR: usize = 0x28;
const REG_WT0: usize = 0x29;
const REG_WT1: usize = 0x2A;
const REG_RSC: usize = 0x2B;
const REG_CRCT: usize = 0x2C;
const REG_FAET: usize = 0x2D;
const REG_MPT: usize = 0x2E;
const REG_MDT: usize = 0x2F;
const REG_DCR2: usize = 0x3F;

/// The DP83932 reads 6h here. The DP83934 (SONIC-T), which Apple may have used
/// instead, reads 0101h: which of the two is in the machine shows in the value
/// the ROM accepts (docs/sonic_dp83932.md, section 1).
const REVISION: u16 = 0x0006;

// Command register: these are the bits a stub has to care about
const CR_LCAM: u16 = 1 << 9;
const CR_RRRA: u16 = 1 << 8;
const CR_RST: u16 = 1 << 7;
const CR_STP: u16 = 1 << 4;
const CR_TXP: u16 = 1 << 1;

/// A hardware reset leaves the chip in software reset, with the general purpose
/// timer stopped
const CR_RESET: u16 = CR_RST | CR_STP;

/// National Semiconductor SONIC Ethernet controller
#[derive(Serialize, Deserialize)]
pub struct Sonic {
    /// The registers, selected by RA5-RA0 (see `reg_index`). A `Vec`, since
    /// serde won't derive over an array of more than 32 elements.
    regs: Vec<u16>,

    /// The Ethernet PROM at $5000_8000
    prom: Vec<u8>,
}

impl Sonic {
    pub fn new() -> Self {
        Self {
            regs: vec![0; REGS],
            prom: vec![0; PROM_SIZE],
        }
        .with_reset()
    }

    /// Put the chip back to its state after a hardware reset. The registers
    /// keep their contents otherwise, except for the mask and the status
    /// (`CR` goes back to its reset value, the mask, the status and the
    /// extended bus mode are cleared).
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// The register addressed by `addr`, one per word
    fn reg_index(addr: Address) -> usize {
        ((addr >> 1) as usize) & (REGS - 1)
    }

    /// A read from the register window. `REG_SR` is read only, and so is
    /// `REG_MDT`.
    pub fn read(&mut self, addr: Address) -> Option<Byte> {
        let reg = Self::reg_index(addr);
        let val = if reg == REG_SR {
            REVISION
        } else {
            self.regs[reg]
        };
        Some(if addr & 1 == 0 {
            (val >> 8) as Byte
        } else {
            val as Byte
        })
    }

    /// A write to the register window. A byte access writes half of the 16-bit
    /// register: the even byte its high half, the odd byte its low half.
    pub fn write(&mut self, addr: Address, val: Byte) -> Option<()> {
        let reg = Self::reg_index(addr);
        let old = self.regs[reg];
        match reg {
            REG_SR | REG_MDT => {}
            REG_ISR => {
                // A bit is cleared by writing a 1 to it; writing 0 does nothing
                let clear = if addr & 1 == 0 {
                    (u16::from(val)) << 8
                } else {
                    u16::from(val)
                };
                self.regs[reg] = old & !clear;
            }
            REG_CR => {
                self.regs[reg] = Self::merge(old, addr, val);
                // The command is the whole register: act on it once its low byte
                // has arrived
                if addr & 1 != 0 {
                    self.command();
                }
            }
            _ => self.regs[reg] = Self::merge(old, addr, val),
        }
        Some(())
    }

    /// A read from the Ethernet PROM.
    pub fn prom_read(&self, addr: Address) -> Option<Byte> {
        Some(self.prom[addr as usize & (PROM_SIZE - 1)])
    }

    /// A write to the Ethernet PROM. What it holds, and whether it is writable
    /// at all, is not documented (docs/sonic_dp83932.md, section 6).
    pub fn prom_write(&mut self, addr: Address, val: Byte) -> Option<()> {
        debug!("Write to the Ethernet PROM: {:08X} {:02X}", addr, val);
        self.prom[addr as usize & (PROM_SIZE - 1)] = val;
        Some(())
    }

    /// `ENET_IRQ` in the schematic. It goes to the interrupt PAL, and which
    /// autovector level that gives is not known (docs/sonic_dp83932.md,
    /// section 6), so nothing connects to it yet.
    pub fn get_irq(&self) -> bool {
        self.regs[REG_ISR] & self.regs[REG_IMR] != 0
    }

    fn merge(old: u16, addr: Address, val: Byte) -> u16 {
        if addr & 1 == 0 {
            (old & 0x00FF) | (u16::from(val) << 8)
        } else {
            (old & 0xFF00) | u16::from(val)
        }
    }

    /// CR is a command register, and these bits clear themselves once the chip
    /// is done. Nothing is done, since the DMA engine and the media path are not
    /// modelled; the receiver enable/disable bits just hold state, and the timer
    /// start/stop bits are ignored.
    fn command(&mut self) {
        let cr = self.regs[REG_CR];
        if cr & CR_TXP != 0 {
            debug!(
                "SONIC: transmission requested; the packet is dropped, the DMA engine is not modelled"
            );
        }
        if cr & CR_RRRA != 0 {
            debug!("SONIC: reading the next receive resource descriptor is not modelled");
        }
        if cr & CR_LCAM != 0 {
            debug!("SONIC: loading the CAM from a descriptor is not modelled");
        }
        self.regs[REG_CR] = cr & !(CR_TXP | CR_RRRA | CR_LCAM);
    }

    fn with_reset(mut self) -> Self {
        self.regs[REG_CR] = CR_RESET;
        self
    }
}

impl Default for Sonic {
    fn default() -> Self {
        Self::new()
    }
}

impl Debuggable for Sonic {
    fn get_debug_properties(&self) -> DebuggableProperties {
        use crate::dbgprop_header;
        use crate::dbgprop_word;
        use crate::debuggable::*;

        let w = |reg: usize| self.regs[reg];

        vec![
            dbgprop_header!("Command and status"),
            dbgprop_word!("CR command", w(REG_CR)),
            dbgprop_word!("DCR data configuration", w(REG_DCR)),
            dbgprop_word!("DCR2 data configuration 2", w(REG_DCR2)),
            dbgprop_word!("RCR receive control", w(REG_RCR)),
            dbgprop_word!("TCR transmit control", w(REG_TCR)),
            dbgprop_word!("IMR interrupt mask", w(REG_IMR)),
            dbgprop_word!("ISR interrupt status", w(REG_ISR)),
            dbgprop_word!("SR silicon revision", REVISION),
            dbgprop_header!("Transmit"),
            dbgprop_word!("UTDA upper transmit descriptor", w(REG_UTDA)),
            dbgprop_word!("CTDA current transmit descriptor", w(REG_CTDA)),
            dbgprop_word!("TPS packet size", w(REG_TPS)),
            dbgprop_word!("TFC fragment count", w(REG_TFC)),
            dbgprop_word!("TSA0 transmit start address 0", w(REG_TSA0)),
            dbgprop_word!("TSA1 transmit start address 1", w(REG_TSA1)),
            dbgprop_word!("TFS fragment size", w(REG_TFS)),
            dbgprop_word!("TTDA temporary transmit descriptor", w(REG_TTDA)),
            dbgprop_word!("MDT max deferral timer", w(REG_MDT)),
            dbgprop_header!("Receive"),
            dbgprop_word!("URDA upper receive descriptor", w(REG_URDA)),
            dbgprop_word!("CRDA current receive descriptor", w(REG_CRDA)),
            dbgprop_word!("EOBC end of buffer word count", w(REG_EOBC)),
            dbgprop_word!("URRA upper receive resource", w(REG_URRA)),
            dbgprop_word!("RSA resource start address", w(REG_RSA)),
            dbgprop_word!("REA resource end address", w(REG_REA)),
            dbgprop_word!("RRP resource read pointer", w(REG_RRP)),
            dbgprop_word!("RWP resource write pointer", w(REG_RWP)),
            dbgprop_word!("RSC receive sequence counter", w(REG_RSC)),
            dbgprop_header!("CAM"),
            dbgprop_word!("CEP entry pointer", w(REG_CEP)),
            dbgprop_word!("CAP2 address port 2", w(REG_CAP2)),
            dbgprop_word!("CAP1 address port 1", w(REG_CAP1)),
            dbgprop_word!("CAP0 address port 0", w(REG_CAP0)),
            dbgprop_word!("CE enable", w(REG_CE)),
            dbgprop_word!("CDP descriptor pointer", w(REG_CDP)),
            dbgprop_word!("CDC descriptor count", w(REG_CDC)),
            dbgprop_header!("Timers and tallies"),
            dbgprop_word!("WT0 watchdog timer 0", w(REG_WT0)),
            dbgprop_word!("WT1 watchdog timer 1", w(REG_WT1)),
            dbgprop_word!("CRCT CRC error tally", w(REG_CRCT)),
            dbgprop_word!("FAET frame align error tally", w(REG_FAET)),
            dbgprop_word!("MPT missed packet tally", w(REG_MPT)),
        ]
    }
}

impl Display for Sonic {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "SONIC (CR {:04X}, ISR {:04X}, IMR {:04X})",
            self.regs[REG_CR], self.regs[REG_ISR], self.regs[REG_IMR]
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Address of the high byte of register `reg` in the register window
    fn reg(addr: usize) -> Address {
        (addr << 1) as Address
    }

    #[test]
    fn reset_values() {
        let mut s = Sonic::new();
        assert_eq!(s.regs[REG_CR], CR_RESET);
        assert_eq!(s.regs[REG_ISR], 0);
        assert_eq!(s.regs[REG_IMR], 0);
        assert_eq!(s.read(reg(REG_SR) + 1).unwrap(), 0x06);
        assert_eq!(s.read(reg(REG_SR)).unwrap(), 0x00);

        s.regs[REG_RCR] = 0x1234;
        s.reset();
        assert_eq!(s.regs[REG_RCR], 0);
        assert_eq!(s.regs[REG_CR], CR_RESET);
    }

    #[test]
    fn byte_lanes() {
        let mut s = Sonic::new();
        s.write(reg(REG_RCR), 0x12).unwrap();
        s.write(reg(REG_RCR) + 1, 0x34).unwrap();
        assert_eq!(s.regs[REG_RCR], 0x1234);
        assert_eq!(s.read(reg(REG_RCR)).unwrap(), 0x12);
        assert_eq!(s.read(reg(REG_RCR) + 1).unwrap(), 0x34);
    }

    #[test]
    fn interrupt_is_cleared_by_writing_one() {
        let mut s = Sonic::new();
        s.regs[REG_ISR] = 0x0402;
        s.regs[REG_IMR] = 0x0402;
        assert!(s.get_irq());
        // Only the bits of the byte lane written go away, so the high byte keeps
        // the line active
        s.write(reg(REG_ISR) + 1, 0x02).unwrap();
        assert_eq!(s.regs[REG_ISR], 0x0400);
        assert!(s.get_irq());
        s.write(reg(REG_ISR), 0x04).unwrap();
        assert_eq!(s.regs[REG_ISR], 0);
        assert!(!s.get_irq());
    }

    #[test]
    fn read_only_registers() {
        let mut s = Sonic::new();
        s.write(reg(REG_SR), 0xFF).unwrap();
        s.write(reg(REG_MDT), 0xFF).unwrap();
        assert_eq!(s.regs[REG_MDT], 0);
        assert_eq!(s.read(reg(REG_SR) + 1).unwrap(), 0x06);
    }

    #[test]
    fn transmit_command_self_clears() {
        let mut s = Sonic::new();
        // A byte access writes a whole byte of the register: keep the reset bits
        s.write(reg(REG_CR) + 1, (CR_RST | CR_STP | CR_TXP) as Byte)
            .unwrap();
        assert_eq!(s.regs[REG_CR], CR_RST | CR_STP);
    }
}
