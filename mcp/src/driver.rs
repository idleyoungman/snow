//! Drives a Mac in Snow the way a person would, from outside it: input goes in
//! as mouse and keyboard events, and what the guest shows is read from its
//! memory as the Toolbox's data structures.
//!
//! The emulator is single-threaded and only runs while the driver steps it, so
//! the guest is paused between calls.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow, bail};
use snow_core::cpu_m68k::cpu::{HistoryEntry, SystrapHistoryEntry};
use snow_core::cpu_m68k::regs::{Register, RegisterFile};
use snow_core::devices::{
    DeviceConfig, DeviceModel, DisplayConfig, EthernetConfig, EthernetLinkType, FunctionConfig,
    HardDiskConfig, built_in, bus_id,
};
use snow_core::emulator::Emulator;
use snow_core::emulator::MachineConfig;
use snow_core::emulator::MouseMode;
use snow_core::emulator::comm::{
    ApplicationWaits, Breakpoint, DrawnText, EmulatorCommand, EmulatorCommandSender, EmulatorEvent,
    EmulatorEventReceiver, EmulatorSpeed, EventWaits, GuestRead,
};
use snow_core::emulator::save::load_state_header;
use snow_core::keymap::{KeyEvent, Keymap};
use snow_core::mac::MacModel;
use snow_core::mac::scc::SccCh;
use snow_core::renderer::DisplayBuffer;
use snow_core::tickable::Tickable;
use snow_core::util::mac::{CodeSegments, Menu, MenuBar, Rect, Window, WindowList};

use crate::condition::Condition;
use crate::deploy::Scratch;
use crate::diagnosis::diagnose;
use crate::guard::Guard;
use crate::keys;
use crate::serial::SerialLog;

/// Cycles for the guest to see input before the next: the cursor only moves,
/// and a key only goes down, at the guest's next poll of the ADB devices
/// (about every 80 ms, 2M cycles at 25 MHz)
const POLL: u64 = 2_000_000;

/// How long an application has to quit when asked to, and how often to look
const QUIT_WAIT: u64 = 150_000_000;
/// How long the Force Quit dialog takes to come up, at least
const FORCE_QUIT_DIALOG: u64 = 60_000_000;
/// Where its Force Quit button is, right of and above the centre of the
/// screen
const FORCE_QUIT_BUTTON: (u16, u16) = (104, 52);
/// How long to wait for the launcher to ask for an event: it does when it
/// takes a turn in the background, about every half second
const LAUNCHER_WAIT: u64 = 60_000_000;
const QUIT_POLL: u64 = 5_000_000;

/// How the application that was running ended, for another to start
#[derive(Debug, PartialEq, Eq)]
pub enum Quit {
    /// There was none: the launcher was waiting for a disk
    AlreadyThere,
    /// It quit when asked to
    Quit,
    /// It didn't, and was forced to
    ForceQuit,
}

/// How long to wait for an application's next request for an event, to read
/// what it shows, at least
const REQUEST_WAIT: u64 = 50_000_000;

/// Reads that find the Toolbox mid-change are retried this often, with a
/// little run between
const READ_ATTEMPTS: u32 = 50;

/// A wait that ran out of cycles. What happened is in the message; the state
/// of the guest is for the caller to read.
#[derive(Debug)]
pub struct Timeout(pub String);

impl fmt::Display for Timeout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Timeout {}

/// The CPU has stopped, at a breakpoint or on request, so nothing that waits
/// for the guest to do something can finish. What it is stopped at is in the
/// debugger's tools; `resume` lets it go on.
#[derive(Debug, Clone)]
pub struct Halted {
    pub cycles: u64,
    /// The breakpoint, or none for a stop on request
    pub cause: Option<Breakpoint>,
}

impl fmt::Display for Halted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the CPU is stopped at cycle {}", self.cycles)?;
        if let Some(cause) = &self.cause {
            write!(f, ": {}", crate::debug::describe_breakpoint(cause))?;
        }
        Ok(())
    }
}

impl std::error::Error for Halted {}

/// How far to run a stopped CPU
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepTo {
    /// To the instruction after a call
    Over,
    /// To the return from the routine it is in
    Out,
}

/// The video card a Mac needs a ROM for: a Mac II's, or an SE/30's video
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayCard {
    /// The Macintosh II Video Card (ROM 342-0008)
    Toby,
    /// The Macintosh Display Card 8-24 (ROM 341-0868)
    Mdc12,
    /// The SE/30's video ROM
    Se30,
}

impl DisplayCard {
    /// The device model of this card
    pub const fn device_model(self) -> DeviceModel {
        match self {
            Self::Toby => DeviceModel::MacIIVideoCard,
            Self::Mdc12 => DeviceModel::DisplayCard824,
            Self::Se30 => DeviceModel::SE30Video,
        }
    }

    pub fn parse(name: &str) -> Result<Self> {
        match name {
            "toby" => Ok(Self::Toby),
            "mdc12" => Ok(Self::Mdc12),
            "se30" => Ok(Self::Se30),
            other => bail!("display_card is toby, mdc12 or se30, not {other}"),
        }
    }
}

/// What to boot
pub struct BootConfig {
    pub rom: PathBuf,
    /// The ROM of the video card, for the models that need one (a Mac II, an SE/30)
    pub display_card: Option<(DisplayCard, PathBuf)>,
    /// Hard disk images, at SCSI IDs 0 and up
    pub disks: Vec<PathBuf>,
    /// Where PRAM is kept; none for a fresh one that isn't saved
    pub pram: Option<PathBuf>,
    pub ram_mb: usize,
    /// The SCSI ID of a DaynaPORT Ethernet adapter, linked to the userland
    /// NAT, if the Mac has one
    pub ethernet_scsi_id: Option<usize>,
    /// A pcap file for the adapter to write every frame it sends and
    /// receives to, from the first one; it is not overwritten
    pub ethernet_capture: Option<PathBuf>,
}

/// The latest answer to each kind of read, `Some(None)` if the guest couldn't
/// be read. Events are taken off the channel at every step, so it doesn't fill
/// up, and a read starts from an empty slot, so it never gets an old answer.
#[derive(Default)]
struct Answers {
    window_list: Option<Option<WindowList>>,
    menu_bar: Option<Option<MenuBar>>,
    code_segments: Option<Option<CodeSegments>>,
    event_waits: Option<Option<EventWaits>>,
}

/// A picture of the guest's screen
struct Frame {
    width: u16,
    height: u16,
    rgba: Vec<u8>,
}

/// How an application's wait for input ended
#[derive(Debug)]
pub struct Idle {
    pub application: String,
    /// Cycles since the last input
    pub after_input: u64,
    /// Requests for events the application has made in all
    pub requests: u64,
    /// What it did between them: see [`ApplicationWaits`]
    pub waits: ApplicationWaits,
}

pub struct Driver {
    emu: Emulator,
    cmd: EmulatorCommandSender,
    events: EmulatorEventReceiver,
    frames: Arc<Mutex<Option<DisplayBuffer>>>,
    last_frame: Option<Frame>,
    answers: Answers,
    /// What breakpoints need to be true to stop, for those that have it
    guards: Vec<(Breakpoint, Guard)>,
    /// What the guest wrote to its serial ports: the modem port, then the printer port
    serial: [SerialLog; 2],
    /// The cycle of the last input
    last_input: u64,
    /// The disk the Mac booted from
    disk: Option<PathBuf>,
    pub model: String,
    /// Why the CPU stopped, if it has: it is not running then, and time
    /// doesn't pass until [`Driver::resume`]
    halted: Option<Halted>,
    /// The folder a restored state's disk is in, which is removed when the
    /// driver is: after the emulator, which has the disk open
    restored: Option<Scratch>,
}

impl Driver {
    /// Starts the emulator, running, with the guest's requests for events
    /// tracked
    pub fn boot(config: &BootConfig) -> Result<Self> {
        let rom =
            std::fs::read(&config.rom).with_context(|| format!("reading {:?}", config.rom))?;
        let model = MacModel::detect_from_rom(&rom).context("not a known Mac ROM")?;
        // The machine's devices: the video card, the hard disks, and the Ethernet adapter
        let mut devices: Vec<DeviceConfig> = Vec::new();
        if let Some((kind, path)) = &config.display_card {
            // Where the machine takes its video: the built-in video of a Mac that
            // has this one on its logic board (an SE/30), or a card in the first
            // NuBus slot (a Macintosh II). The core reads the ROM file, and says
            // why if it can't.
            let device = if model.has_built_in(kind.device_model()) {
                DeviceConfig {
                    bus: bus_id::BUILT_IN.into(),
                    slot: built_in::VIDEO.into(),
                    model: Some(kind.device_model()),
                    rom: Some(path.clone()),
                    function: FunctionConfig::Display(DisplayConfig::default()),
                }
            } else {
                let buses = model.buses();
                let nubus = buses
                    .iter()
                    .find(|b| b.id == bus_id::NUBUS)
                    .with_context(|| format!("a {model:?} has no NuBus for a video card"))?;
                DeviceConfig {
                    bus: nubus.id.clone(),
                    slot: nubus.slots[0].id.clone(),
                    model: Some(kind.device_model()),
                    rom: Some(path.clone()),
                    function: FunctionConfig::Display(DisplayConfig::default()),
                }
            };
            devices.push(device);
        }
        for (id, disk) in config.disks.iter().enumerate() {
            devices.push(DeviceConfig {
                bus: bus_id::SCSI.into(),
                slot: id.to_string(),
                model: Some(DeviceModel::ScsiHardDisk),
                rom: None,
                function: FunctionConfig::HardDisk(HardDiskConfig {
                    media: Some(disk.clone()),
                }),
            });
        }
        if let Some(id) = config.ethernet_scsi_id {
            if id < config.disks.len() {
                bail!("SCSI ID {id} has a disk: the adapter needs an ID of its own");
            }
            if let Some(capture) = &config.ethernet_capture
                && capture.exists()
            {
                bail!("{capture:?} exists: a capture is written to a new file");
            }
            devices.push(DeviceConfig {
                bus: bus_id::SCSI.into(),
                slot: id.to_string(),
                model: Some(DeviceModel::DaynaPortScsiLink),
                rom: None,
                function: FunctionConfig::Ethernet(EthernetConfig {
                    mac: None,
                    link: EthernetLinkType::NAT,
                }),
            });
        }
        let machine = MachineConfig {
            model,
            rom: &rom,
            extension_rom: None,
            ram_size: Some(config.ram_mb * 1024 * 1024),
            mouse_mode: MouseMode::default(),
            pmmu_enabled: false,
            fpu_enabled: false,
        };
        let (mut emu, displays, refused) = Emulator::new(&machine, devices)?;
        if !refused.is_empty() {
            let why = refused
                .iter()
                .map(|r| format!("{} #{}: {}", r.config.bus, r.config.slot, r.reason))
                .collect::<Vec<_>>()
                .join("; ");
            bail!("{why}");
        }
        // The driver shows and clicks on the machine's first display
        let frames = displays
            .into_iter()
            .next()
            .context("the machine has no display")?
            .receiver;
        if let Some(pram) = &config.pram {
            emu.persist_pram(pram);
        }
        if let (Some(id), Some(capture)) = (config.ethernet_scsi_id, &config.ethernet_capture) {
            let slot = id.to_string();
            emu.create_cmd_sender()
                .send(EmulatorCommand::EthernetStartCapture(
                    bus_id::SCSI.into(),
                    slot,
                    capture.clone(),
                ))?;
        }
        Self::running(
            emu,
            frames,
            format!("{model:?}"),
            config.disks.first().cloned(),
            None,
        )
    }

    /// Sets an emulator going, with the guest's requests for events tracked
    fn running(
        emu: Emulator,
        frames: Arc<Mutex<Option<DisplayBuffer>>>,
        model: String,
        disk: Option<PathBuf>,
        restored: Option<Scratch>,
    ) -> Result<Self> {
        let cmd = emu.create_cmd_sender();
        let events = emu.create_event_recv();
        cmd.send(EmulatorCommand::SetEventWaitTracking(true))?;
        cmd.send(EmulatorCommand::Run)?;
        cmd.send(EmulatorCommand::SetSpeed(EmulatorSpeed::Uncapped))?;
        Ok(Self {
            emu,
            cmd,
            events,
            frames,
            last_frame: None,
            answers: Answers::default(),
            guards: Vec::new(),
            serial: [SerialLog::default(), SerialLog::default()],
            last_input: 0,
            disk,
            model,
            halted: None,
            restored,
        })
    }

    /// Saves the Mac's whole state, memory and disk, to `path`, which is new:
    /// a state is never written over another. The guest is paused between
    /// calls, so it is as it was. Returns the size of the file.
    pub fn save_state(&mut self, path: &Path) -> Result<u64> {
        if path.exists() {
            bail!("{path:?} exists: a state is not written over another");
        }
        if !path.parent().is_some_and(|dir| dir.is_dir()) {
            bail!("{path:?} has no folder to be written in");
        }
        // The picture goes in its header
        let screenshot = self.screenshot().ok();
        self.cmd
            .send(EmulatorCommand::SaveState(path.to_owned(), screenshot))?;
        // A state can be saved while the CPU is stopped
        self.pump()?;
        // The emulator tells a failure to its log, not to us
        std::fs::metadata(path)
            .map(|m| m.len())
            .map_err(|_| anyhow!("{path:?} wasn't written: the server's log says why"))
    }

    /// A Mac as it was when `path` was saved, running. Its disk is restored to
    /// a copy in a folder next to the state, which is removed when the
    /// driver is dropped: what the Mac does to the disk isn't kept.
    pub fn restore(path: &Path) -> Result<Self> {
        let header = std::fs::File::open(path)
            .map_err(anyhow::Error::from)
            .and_then(|mut f| load_state_header(&mut f))
            .with_context(|| format!("reading the state {path:?}"))?;
        let folder = path.parent().context("the state has no folder")?;
        let restored = Scratch::new(folder, "restored")?;
        let (emu, displays) = Emulator::load_state(path, &*restored)
            .with_context(|| format!("restoring the state {path:?}"))?;
        let frames = displays
            .into_iter()
            .next()
            .context("the machine has no display")?
            .receiver;
        // The disk the Mac boots from is the image at the lowest SCSI ID of the
        // state: the load wrote it to a file named for its place in the state
        let disk = header
            .images
            .iter()
            .enumerate()
            .filter(|(_, image)| image.bus.to_string() == bus_id::SCSI)
            .filter_map(|(index, image)| {
                Some((image.slot.to_string().parse::<usize>().ok()?, index))
            })
            .min_by_key(|(id, _)| *id)
            .map(|(_, index)| {
                restored.join(format!("snow_state_{}_{}.img", std::process::id(), index))
            });
        let mut driver =
            Self::running(emu, frames, header.model.to_string(), disk, Some(restored))?;
        // A frame, for a screenshot
        driver.run(POLL)?;
        Ok(driver)
    }

    /// When a state was saved, from its header
    pub fn state_saved(path: &Path) -> Result<String> {
        let mut f = std::fs::File::open(path)?;
        Ok(load_state_header(&mut f)?.timestamp.to_string())
    }

    /// The disk image the Mac booted from, which it has open
    pub fn disk(&self) -> Option<&Path> {
        self.disk.as_deref()
    }

    /// The emulated machine's cycle count
    pub fn cycles(&self) -> u64 {
        self.emu.get_cycles()
    }

    /// Lets the emulator take its commands, and a step, and takes what it
    /// says. It also does this when the CPU is stopped: commands are taken
    /// then, and time doesn't pass.
    fn pump(&mut self) -> Result<()> {
        self.emu.tick(1, ())?;
        if let Some(frame) = self.frames.lock().unwrap().take() {
            self.last_frame = Some(Frame {
                width: frame.width(),
                height: frame.height(),
                rgba: frame.into_inner(),
            });
        }
        while let Ok(event) = self.events.try_recv() {
            match event {
                EmulatorEvent::WindowList(list) => self.answers.window_list = Some(list),
                EmulatorEvent::MenuBar(bar) => self.answers.menu_bar = Some(bar),
                EmulatorEvent::CodeSegments(segments) => {
                    self.answers.code_segments = Some(segments);
                }
                EmulatorEvent::EventWaits(waits) => self.answers.event_waits = Some(waits),
                EmulatorEvent::SccTransmitData(ch, bytes) => {
                    self.serial[ch as usize].write(&bytes);
                }
                EmulatorEvent::UserMessage(kind, message) => {
                    log::warn!("emulator ({kind:?}): {message}");
                }
                _ => (),
            }
        }
        Ok(())
    }

    /// Lets time pass, a step. It is an error once the CPU has stopped, at a
    /// breakpoint, so that whatever waits for the guest doesn't wait for one
    /// that isn't running: [`Halted`] says why.
    fn tick(&mut self) -> Result<()> {
        if let Some(halted) = &self.halted {
            return Err(halted.clone().into());
        }
        self.pump()?;
        if !self.emu.is_running() {
            let cause = self.emu.take_last_breakpoint();
            if cause.as_ref().is_some_and(|bp| !self.guard_stops(bp)) {
                // The breakpoint's condition doesn't hold, or it is one to let
                // by: the guest goes on
                self.cmd.send(EmulatorCommand::Run)?;
                self.pump()?;
                return Ok(());
            }
            let halted = Halted {
                cycles: self.emu.get_cycles(),
                cause,
            };
            self.halted = Some(halted.clone());
            return Err(halted.into());
        }
        Ok(())
    }

    /// Runs the guest for `cycles`
    pub fn run(&mut self, cycles: u64) -> Result<()> {
        let end = self.cycles() + cycles;
        while self.cycles() < end {
            self.tick()?;
        }
        Ok(())
    }

    fn input(&mut self, cmd: EmulatorCommand) -> Result<()> {
        self.cmd.send(cmd)?;
        self.tick()?;
        self.last_input = self.cycles();
        Ok(())
    }

    // ---- Reading the guest

    /// Reads the guest with `what` and returns the answer taken by `take`,
    /// retrying while the Toolbox is mid-change.
    ///
    /// Without an `application`, it is read at once, and so is of whichever
    /// process is current. With one, it is read when that application next asks
    /// for an event, within `budget` cycles; then the read is cancelled, so
    /// that it can't answer a later one.
    fn read<T>(
        &mut self,
        what: GuestRead,
        application: Option<&str>,
        budget: u64,
        take: fn(&mut Answers) -> &mut Option<Option<T>>,
    ) -> Result<T> {
        let start = self.cycles();
        for _ in 0..READ_ATTEMPTS {
            *take(&mut self.answers) = None;
            self.cmd.send(match application {
                None => match what {
                    GuestRead::WindowList => EmulatorCommand::ReadWindowList,
                    GuestRead::MenuBar => EmulatorCommand::ReadMenuBar,
                    GuestRead::CodeSegments => EmulatorCommand::ReadCodeSegments,
                },
                Some(application) => EmulatorCommand::ReadAtNextRequest {
                    application: application.to_string(),
                    what,
                },
            })?;
            let answer = loop {
                // An immediate read is answered when the emulator takes the
                // command, which it does while the CPU is stopped too
                if application.is_none() && self.halted.is_some() {
                    self.pump()?;
                } else {
                    self.tick()?;
                }
                if let Some(answer) = take(&mut self.answers).take() {
                    break answer;
                }
                if self.cycles() - start > budget {
                    self.cmd.send(EmulatorCommand::CancelPendingReads)?;
                    self.pump()?;
                    *take(&mut self.answers) = None;
                    return Err(Timeout(format!(
                        "{} asked for no event in {budget} cycles",
                        application.unwrap_or("the guest")
                    ))
                    .into());
                }
            };
            if let Some(answer) = answer {
                return Ok(answer);
            }
            self.run(1_000_000)?;
        }
        bail!("the guest's structures didn't hold together in {READ_ATTEMPTS} reads")
    }

    /// The windows of the current application, or of `application` as it is
    /// when it next asks for an event
    pub fn windows(&mut self, application: Option<&str>, budget: u64) -> Result<WindowList> {
        self.read(GuestRead::WindowList, application, budget, |a| {
            &mut a.window_list
        })
    }

    /// The menu bar, as for [`Self::windows`]. A menu that is pulled down is
    /// only seen when read at once.
    pub fn menu_bar(&mut self, application: Option<&str>, budget: u64) -> Result<MenuBar> {
        self.read(GuestRead::MenuBar, application, budget, |a| &mut a.menu_bar)
    }

    /// Where the CODE segments of the current process's application are
    /// loaded: of whichever process is current, or, with an `application`, of
    /// it as it is when it next asks for an event
    pub fn code_segments(
        &mut self,
        application: Option<&str>,
        budget: u64,
    ) -> Result<CodeSegments> {
        self.read(GuestRead::CodeSegments, application, budget, |a| {
            &mut a.code_segments
        })
    }

    fn event_waits(&mut self) -> Result<EventWaits> {
        self.answers.event_waits = None;
        self.cmd.send(EmulatorCommand::ReadEventWaits)?;
        loop {
            self.tick()?;
            if let Some(waits) = self.answers.event_waits.take() {
                return waits.context("the guest's requests for events aren't tracked");
            }
        }
    }

    /// Runs until the application has asked for events for `settle` cycles
    /// without finding any to handle since the last input, within `budget`
    /// cycles. By default it is the application that asked last.
    ///
    /// `settle` has to be longer than the longest time the application takes
    /// between two requests: 2M cycles after a click or a key, and 20M after
    /// boot, as the Finder starts up in chunks.
    pub fn until_idle(
        &mut self,
        settle: u64,
        budget: u64,
        application: Option<&str>,
    ) -> Result<Idle> {
        let start = self.cycles();
        loop {
            let now = self.cycles();
            let waits = self.event_waits()?;
            if let Some(name) = application.or(waits.last_application.as_deref()) {
                if waits.is_idle(name, now, self.last_input, settle) {
                    return Ok(Idle {
                        application: name.to_string(),
                        after_input: now - self.last_input,
                        requests: waits.applications[name].count,
                        waits: waits.applications[name],
                    });
                }
            }
            if now - start >= budget {
                let name = application.or(waits.last_application.as_deref());
                let why = match name {
                    Some(name) => {
                        let current = self.windows(None, 0).ok().and_then(|l| l.application);
                        diagnose(name, current.as_deref(), &waits, now).message(name)
                    }
                    None => "no application has asked for an event".to_string(),
                };
                return Err(Timeout(format!(
                    "{} not idle after {budget} cycles: {why}",
                    name.unwrap_or("no application")
                ))
                .into());
            }
            self.run(settle / 4)?;
        }
    }

    /// Runs until `condition` holds of the windows, looking every `poll`
    /// cycles, within `budget` cycles. The windows are the current process's,
    /// or, with an `application`, as it is when it next asks for an event.
    /// Returns the cycles it took.
    pub fn until_holds(
        &mut self,
        condition: &Condition,
        application: Option<&str>,
        poll: u64,
        budget: u64,
    ) -> Result<u64> {
        let start = self.cycles();
        loop {
            match self.windows(application, poll.max(REQUEST_WAIT)) {
                Ok(list) if condition.holds(&list) => return Ok(self.cycles() - start),
                Ok(_) => (),
                // An application that doesn't ask for an event now may later
                Err(e) if e.downcast_ref::<Timeout>().is_some() => (),
                Err(e) => return Err(e),
            }
            if self.cycles() - start >= budget {
                return Err(Timeout(format!("not met after {budget} cycles: {condition}")).into());
            }
            self.run(poll)?;
        }
    }

    // ---- Debugging

    /// Why the CPU is stopped, if it is
    pub const fn halted(&self) -> Option<&Halted> {
        self.halted.as_ref()
    }

    /// The CPU's registers
    pub fn registers(&self) -> RegisterFile {
        self.emu.registers()
    }

    /// `len` bytes of memory from the logical address `addr`, as the CPU sees
    /// them, with None for what can't be read. Reading changes nothing.
    pub fn read_memory(&mut self, addr: u32, len: usize) -> Vec<Option<u8>> {
        self.emu.read_memory(addr, len)
    }

    /// Writes `data` at the logical address `addr`. Returns how many bytes
    /// were written: fewer than there are if one can't be, such as ROM.
    pub fn write_memory(&mut self, addr: u32, data: &[u8]) -> usize {
        self.emu.write_memory(addr, data)
    }

    /// Sets a register. Setting the PC refills the CPU's prefetch.
    pub fn write_register(&mut self, register: Register, value: u32) -> Result<()> {
        self.cmd
            .send(EmulatorCommand::WriteRegister(register, value))?;
        self.pump()
    }

    pub fn breakpoints(&self) -> Vec<Breakpoint> {
        self.emu.breakpoints()
    }

    /// Stops the CPU on request
    pub fn halt(&mut self) -> Result<()> {
        if self.halted.is_some() {
            return Ok(());
        }
        self.cmd.send(EmulatorCommand::Stop)?;
        self.pump()?;
        self.halted = Some(Halted {
            cycles: self.cycles(),
            cause: None,
        });
        Ok(())
    }

    /// Lets a stopped CPU go on. Returns whether it was stopped.
    pub fn resume(&mut self) -> Result<bool> {
        if self.halted.take().is_none() {
            return Ok(false);
        }
        self.cmd.send(EmulatorCommand::Run)?;
        self.pump()?;
        Ok(true)
    }

    fn require_halted(&self) -> Result<()> {
        if self.halted.is_none() {
            bail!("the CPU isn't stopped: stop it first, with cpu halt");
        }
        Ok(())
    }

    /// Runs the one instruction a stopped CPU is at
    pub fn step(&mut self) -> Result<()> {
        self.require_halted()?;
        self.cmd.send(EmulatorCommand::Step)?;
        self.pump()?;
        // It is stopped by the step now, not by what stopped it before: but
        // the step can have hit a breakpoint itself
        self.halted = Some(Halted {
            cycles: self.cycles(),
            cause: self.emu.take_last_breakpoint(),
        });
        Ok(())
    }

    /// Runs a stopped CPU to the instruction after a call (`step_over`) or to
    /// the return from the routine it is in (`step_out`): `command` says
    /// which. Returns whether it stopped there within `budget` cycles; if not,
    /// it is still running.
    pub fn step_to(&mut self, command: StepTo, budget: u64) -> Result<bool> {
        self.require_halted()?;
        self.halted = None;
        self.cmd.send(match command {
            StepTo::Over => EmulatorCommand::StepOver,
            StepTo::Out => EmulatorCommand::StepOut,
        })?;
        self.pump()?;
        // Stopped already: over an instruction that isn't a call it stays
        // stopped, and the breakpoint the command sets can be hit in the same
        // step
        if !self.emu.is_running() {
            self.halted = Some(Halted {
                cycles: self.cycles(),
                cause: self.emu.take_last_breakpoint(),
            });
            return Ok(true);
        }
        let start = self.cycles();
        loop {
            match self.tick() {
                Err(e) if e.downcast_ref::<Halted>().is_some() => return Ok(true),
                Err(e) => return Err(e),
                Ok(()) if self.cycles() - start >= budget => return Ok(false),
                Ok(()) => (),
            }
        }
    }

    /// Whether a hit of `breakpoint` stops the CPU: it does unless the
    /// breakpoint has a condition that doesn't hold, or hits to let by
    fn guard_stops(&mut self, breakpoint: &Breakpoint) -> bool {
        let Some(at) = self.guards.iter().position(|(bp, _)| bp == breakpoint) else {
            return true;
        };
        let regs = self.emu.registers();
        let emu = &mut self.emu;
        let mut read = |addr: u32, len: usize| -> Option<Vec<u8>> {
            emu.read_memory(addr, len).into_iter().collect()
        };
        self.guards[at].1.stops(&regs, &mut read)
    }

    /// What the breakpoint needs to be true to stop, if it has that
    pub fn guard_of(&self, breakpoint: &Breakpoint) -> Option<&Guard> {
        self.guards
            .iter()
            .find(|(bp, _)| bp == breakpoint)
            .map(|(_, guard)| guard)
    }

    /// Sets a breakpoint, if it isn't set: the emulator's command toggles.
    /// Returns whether it was set now. `guard` is what it needs to be true to
    /// stop: it replaces the one it had, so setting it again changes that.
    pub fn set_breakpoint(&mut self, breakpoint: Breakpoint, guard: Guard) -> Result<bool> {
        self.guards.retain(|(bp, _)| *bp != breakpoint);
        if !guard.is_empty() {
            self.guards.push((breakpoint, guard));
        }
        if self.emu.breakpoints().contains(&breakpoint) {
            return Ok(false);
        }
        self.cmd
            .send(EmulatorCommand::ToggleBreakpoint(breakpoint))?;
        self.pump()?;
        Ok(true)
    }

    /// Clears a breakpoint, if it is set. Returns whether it was cleared now.
    pub fn clear_breakpoint(&mut self, breakpoint: Breakpoint) -> Result<bool> {
        self.guards.retain(|(bp, _)| *bp != breakpoint);
        if !self.emu.breakpoints().contains(&breakpoint) {
            return Ok(false);
        }
        self.cmd
            .send(EmulatorCommand::ToggleBreakpoint(breakpoint))?;
        self.pump()?;
        Ok(true)
    }

    // ---- Serial ports

    /// What the guest wrote to a port
    pub fn serial(&self, port: SccCh) -> &SerialLog {
        &self.serial[port as usize]
    }

    pub fn serial_mut(&mut self, port: SccCh) -> &mut SerialLog {
        &mut self.serial[port as usize]
    }

    /// Sends bytes to the guest's port, as if they came in on the line
    pub fn serial_send(&mut self, port: SccCh, bytes: Vec<u8>) -> Result<()> {
        self.cmd
            .send(EmulatorCommand::SccReceiveData(port, bytes))?;
        self.pump()
    }

    /// Starts or stops keeping the A-line traps the guest calls: starting
    /// begins a new history
    pub fn set_trap_history(&mut self, on: bool) -> Result<()> {
        self.cmd.send(EmulatorCommand::SetSystrapHistory(on))?;
        self.pump()
    }

    /// The traps called since the history was started, oldest first, or none
    /// if it isn't kept
    pub fn trap_history(&mut self) -> Option<Vec<SystrapHistoryEntry>> {
        self.emu.systrap_history()
    }

    /// Starts or stops keeping the instructions the CPU runs: starting begins
    /// a new history. It slows the CPU down while it is kept.
    pub fn set_instruction_history(&mut self, on: bool) -> Result<()> {
        self.emu.set_history_events(false);
        self.cmd.send(EmulatorCommand::SetInstructionHistory(on))?;
        self.pump()
    }

    /// The last `last` instructions run since the history was started, oldest
    /// first, or none if it isn't kept
    pub fn instruction_history(&mut self, last: usize) -> Option<Vec<HistoryEntry>> {
        self.emu.instruction_history(last)
    }

    /// Starts or stops keeping the text the guest draws with QuickDraw:
    /// starting begins a new list
    pub fn set_drawn_text_capture(&mut self, on: bool) -> Result<()> {
        self.cmd.send(EmulatorCommand::SetDrawnTextCapture(on))?;
        self.pump()
    }

    /// The last `last` pieces of text drawn since the capture was started,
    /// oldest first, or none if it isn't on
    pub fn drawn_text(&self, last: usize) -> Option<Vec<DrawnText>> {
        self.emu.drawn_text(last)
    }

    // ---- Starting a program without a reboot

    /// The name of the current process, if it has one
    pub fn current_application(&mut self) -> Result<Option<String>> {
        Ok(self.windows(None, 0)?.application)
    }

    /// Puts a floppy image in the internal drive, write-protected. This
    /// counts as input, so that an application started from it has to wait
    /// for input after it.
    pub fn insert_floppy(&mut self, image: &Path) -> Result<()> {
        self.input(EmulatorCommand::LoadMedia(
            bus_id::SWIM.into(),
            "1".into(),
            image.to_owned(),
            true,
        ))?;
        self.run(POLL)
    }

    /// Whether `waiting` holds of the launcher's windows: its title says what
    /// it is doing. Not the name of the current process: that is of whichever
    /// process is executing, which the launcher is too when it takes its
    /// turns in the background, and not of what is in front.
    ///
    /// A launcher that doesn't ask for an event isn't waiting: it isn't
    /// running, or an application in front of it has it starved, as one that
    /// is hung does, because background applications only run when the one in
    /// front asks for an event.
    fn launcher_is(&mut self, launcher: &str, waiting: &Condition) -> Result<bool> {
        match self.windows(Some(launcher), LAUNCHER_WAIT) {
            Ok(list) => Ok(waiting.holds(&list)),
            Err(e) if e.downcast_ref::<Timeout>().is_some() => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Whether the launcher takes its turns: it asks for an event
    pub fn launcher_answers(&mut self, launcher: &str) -> Result<bool> {
        match self.windows(Some(launcher), LAUNCHER_WAIT) {
            Ok(_) => Ok(true),
            Err(e) if e.downcast_ref::<Timeout>().is_some() => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Runs for up to `cycles` until the launcher is waiting for a disk
    fn until_launcher_waits(
        &mut self,
        launcher: &str,
        waiting: &Condition,
        cycles: u64,
    ) -> Result<bool> {
        let start = self.cycles();
        loop {
            if self.launcher_is(launcher, waiting)? {
                return Ok(true);
            }
            if self.cycles() - start >= cycles {
                return Ok(false);
            }
            self.run(QUIT_POLL)?;
        }
    }

    /// Gets the application that the launcher started to quit, so that the
    /// launcher is waiting for a disk again: `waiting` is what its windows say
    /// then. It asks the way a person does, with Command-Q, and if that isn't
    /// enough, with Command-Option-Escape and the Force Quit button.
    pub fn quit_launched(&mut self, launcher: &str, waiting: &Condition) -> Result<Quit> {
        if self.launcher_is(launcher, waiting)? {
            return Ok(Quit::AlreadyThere);
        }
        let (q, _) = keys::for_char('q').context("no key for q")?;
        let command = keys::named("command").context("no command key")?;
        self.key(q, &[command])?;
        if self.until_launcher_waits(launcher, waiting, QUIT_WAIT)? {
            return Ok(Quit::Quit);
        }

        // Command-Option-Escape: the Process Manager asks 'Force "X" to quit?'.
        // That dialog is the system's, not a window of the application, so it
        // can't be read like one, and it ignores the keyboard (Return, though
        // Force Quit is its default button). It is centred on the screen,
        // which puts its Force Quit button at a fixed distance from the
        // centre: the one of System 7.5's dialog.
        let escape = keys::named("escape").context("no escape key")?;
        let option = keys::named("option").context("no option key")?;
        self.key(escape, &[command, option])?;
        self.run(FORCE_QUIT_DIALOG)?;
        let (width, height) = self
            .last_frame
            .as_ref()
            .map_or((640, 480), |f| (f.width, f.height));
        self.click(
            (width / 2).saturating_add(FORCE_QUIT_BUTTON.0),
            (height / 2).saturating_sub(FORCE_QUIT_BUTTON.1),
        )?;
        if self.until_launcher_waits(launcher, waiting, QUIT_WAIT)? {
            Ok(Quit::ForceQuit)
        } else {
            bail!(
                "the application didn't quit with Command-Q or Force Quit, or {launcher} isn't \
                 running to start the next"
            )
        }
    }

    // ---- Input

    /// Moves the mouse to the global point (x, y)
    pub fn move_mouse(&mut self, x: u16, y: u16) -> Result<()> {
        self.input(EmulatorCommand::MouseUpdateAbsolute { x, y, display: 0 })?;
        self.run(POLL)
    }

    /// Presses or releases the mouse button
    pub fn mouse_button(&mut self, down: bool) -> Result<()> {
        self.input(EmulatorCommand::MouseUpdateRelative {
            relx: 0,
            rely: 0,
            btn: Some(down),
        })?;
        self.run(POLL)
    }

    pub fn click(&mut self, x: u16, y: u16) -> Result<()> {
        self.move_mouse(x, y)?;
        self.mouse_button(true)?;
        self.mouse_button(false)
    }

    pub fn double_click(&mut self, x: u16, y: u16) -> Result<()> {
        self.click(x, y)?;
        self.click(x, y)
    }

    fn key_event(&mut self, scancode: u8, down: bool) -> Result<()> {
        let key = if down {
            KeyEvent::KeyDown(scancode, Keymap::Universal)
        } else {
            KeyEvent::KeyUp(scancode, Keymap::Universal)
        };
        self.input(EmulatorCommand::KeyEvent(key))?;
        self.run(POLL)
    }

    /// Presses and releases a key, with the `held` keys down meanwhile
    pub fn key(&mut self, scancode: u8, held: &[u8]) -> Result<()> {
        for &h in held {
            self.key_event(h, true)?;
        }
        self.key_event(scancode, true)?;
        self.key_event(scancode, false)?;
        for &h in held.iter().rev() {
            self.key_event(h, false)?;
        }
        Ok(())
    }

    /// Presses a key, or releases it, and leaves it so: a key held down while
    /// other input happens, such as a modifier for a click
    pub fn key_state(&mut self, scancode: u8, down: bool) -> Result<()> {
        self.key_event(scancode, down)
    }

    /// Types text on a US keyboard
    pub fn type_text(&mut self, text: &str) -> Result<()> {
        for c in text.chars() {
            let (scancode, shift) =
                keys::for_char(c).with_context(|| format!("no key types {c:?}"))?;
            self.key(scancode, if shift { &[keys::SHIFT] } else { &[] })?;
        }
        Ok(())
    }

    /// Chooses an item of a menu with the mouse. The menu is "apple" for the
    /// Apple menu, and the item's text is matched without trailing spaces.
    /// With `subitems`, the item opens a hierarchical menu, and it is the first
    /// of them that is chosen in that; if that opens one in turn, the next of
    /// them is chosen in it, and so on.
    pub fn choose_menu(&mut self, title: &str, item: &str, subitems: &[&str]) -> Result<()> {
        const BUDGET: u64 = 500_000_000;
        let bar = self.menu_bar(None, BUDGET)?;
        let menu = find_menu(&bar, title)?;
        self.move_mouse_to(menu.title_bounds)?;
        self.mouse_button(true)?;
        let result = self
            .pick_item(title, item)
            .and_then(|submenu| self.pick_subitems(title, item, submenu, subitems));
        // Whatever happened, don't leave the button down. After a failure the
        // mouse may be on an item, which releasing it there would choose: it
        // goes to a corner of the screen, off every menu, first.
        if result.is_err() {
            let _ = self.move_mouse(630, 470);
        }
        let released = self.mouse_button(false);
        result?;
        released
    }

    /// With the button down on the title of a menu, moves to one of its items.
    /// Returns the ID of the hierarchical menu the item opens, if it does.
    fn pick_item(&mut self, title: &str, item: &str) -> Result<Option<u8>> {
        let menu = self
            .until_menu(title, "to pull down", |m| m.open.is_some())?
            .1;
        let number = find_item_number(&menu, item).with_context(|| {
            format!("no item {item} in {title}; it has {:?}", item_texts(&menu))
        })?;
        let target = &menu.items[number as usize - 1];
        if !menu.enabled || !target.enabled {
            bail!("{title}/{item} is disabled");
        }
        let open = menu.open.context("the menu isn't open")?;
        match target.bounds {
            Some(bounds) => self.move_mouse_to(bounds)?,
            None => self.walk_to_item(&MenuRef::Bar(title), title, number, open)?,
        }
        self.until_menu(title, "to highlight the item", |m| {
            m.items.iter().any(|i| i.number == number && i.highlighted)
        })?;
        Ok(target.submenu)
    }

    /// With the mouse on an item that opens the hierarchical menu `submenu`,
    /// goes through `subitems`: waits for the menu to open, moves to the first,
    /// and, if that opens a menu, on to the next. Each goes to its item in one
    /// step, so that it doesn't cross the parent's other items on the way and
    /// close the menu.
    fn pick_subitems(
        &mut self,
        title: &str,
        item: &str,
        mut submenu: Option<u8>,
        subitems: &[&str],
    ) -> Result<()> {
        let mut label = format!("{title}/{item}");
        for subitem in subitems {
            let id = submenu.with_context(|| format!("{label} doesn't open a submenu"))?;
            let menu = self.wait_open_submenu(Some(i16::from(id)), &label)?;
            submenu = self.pick_in_submenu(&menu, &label, subitem)?;
            label = format!("{label}/{subitem}");
        }
        Ok(())
    }

    /// Waits for a hierarchical menu to be pulled down: the one with ID `id`,
    /// or with none, whichever is. `label` says what it is the menu of.
    fn wait_open_submenu(&mut self, id: Option<i16>, label: &str) -> Result<Menu> {
        let start = self.cycles();
        loop {
            // A read that fails is the Menu Manager mid-change: look again
            if let Ok(bar) = self.menu_bar(None, 10_000_000) {
                let open = bar
                    .submenus
                    .iter()
                    .find(|m| id.is_none_or(|id| m.id == id) && m.open.is_some());
                if let Some(m) = open {
                    return Ok(m.clone());
                }
            }
            if self.cycles() - start > 500_000_000 {
                return Err(Timeout(format!("the menu of {label} didn't open")).into());
            }
            self.run(1_000_000)?;
        }
    }

    /// Moves the mouse to the item `subitem` of the hierarchical menu `menu`,
    /// which is pulled down, and waits for it to be highlighted. Returns the
    /// ID of the menu the item opens, if it opens one.
    fn pick_in_submenu(&mut self, menu: &Menu, label: &str, subitem: &str) -> Result<Option<u8>> {
        let id = menu.id;
        let number = find_item_number(menu, subitem).with_context(|| {
            format!(
                "no item {subitem} in {label}; it has {:?}",
                item_texts(menu)
            )
        })?;
        let target = &menu.items[number as usize - 1];
        if !target.enabled {
            bail!("{label}/{subitem} is disabled");
        }
        match target.bounds {
            Some(bounds) => self.move_mouse_to(bounds)?,
            // Items of different heights have no known position: walk down
            None => {
                let open = menu.open.context("the submenu isn't open")?;
                self.walk_to_item(&MenuRef::Sub(id), label, number, open)?;
            }
        }
        let start = self.cycles();
        let mut last = None;
        loop {
            if let Ok(bar) = self.menu_bar(None, 10_000_000) {
                let submenu = bar.submenus.iter().find(|m| m.id == id);
                if submenu
                    .is_some_and(|m| m.items.iter().any(|i| i.number == number && i.highlighted))
                {
                    return Ok(target.submenu);
                }
                last = submenu.map(|m| {
                    format!(
                        "open at {:?}, highlighted item {:?}",
                        m.open,
                        m.items.iter().find(|i| i.highlighted).map(|i| i.number)
                    )
                });
            }
            if self.cycles() - start > 500_000_000 {
                return Err(Timeout(format!(
                    "{subitem} wasn't highlighted: the mouse went to {:?}, the menu had been open at {:?}, and now it is {}",
                    target.bounds,
                    menu.open,
                    last.as_deref().unwrap_or("not in the menu list")
                ))
                .into());
            }
            self.run(1_000_000)?;
        }
    }

    /// Items of different heights have no known position: walk down the menu
    /// until the item is under the mouse
    fn walk_to_item(
        &mut self,
        which: &MenuRef,
        title: &str,
        number: i16,
        open: Rect,
    ) -> Result<()> {
        log::debug!("walking down {title} to item {number}: its place isn't known");
        let x = ((i32::from(open.left) + i32::from(open.right)) / 2) as u16;
        let mut y = open.top + 1;
        let start = self.cycles();
        loop {
            if self.cycles() - start > 500_000_000 {
                return Err(Timeout(format!("item {number} of {title} not reached")).into());
            }
            self.input(EmulatorCommand::MouseUpdateAbsolute {
                x,
                y: y as u16,
                display: 0,
            })?;
            self.run(1_000_000)?;
            let Ok(bar) = self.menu_bar(None, 10_000_000) else {
                continue;
            };
            let Some(menu) = which.find(&bar) else {
                continue;
            };
            match menu.items.iter().find(|i| i.highlighted) {
                Some(i) if i.number == number => return Ok(()),
                Some(i) if i.number < number => {
                    y = i.bounds.map_or(y + 2, |b| b.bottom.max(y + 1));
                }
                _ => y += 2,
            }
            if y >= open.bottom {
                bail!("item {number} not found walking down {title}");
            }
        }
    }

    /// Runs until `done` holds for the menu `title`, checking every 1M
    /// cycles; returns the menu bar and the menu
    fn until_menu(
        &mut self,
        title: &str,
        what: &str,
        done: impl Fn(&Menu) -> bool,
    ) -> Result<(MenuBar, Menu)> {
        let start = self.cycles();
        loop {
            // A read that fails is the Menu Manager mid-change: look again
            if let Ok(bar) = self.menu_bar(None, 10_000_000) {
                if let Ok(menu) = find_menu(&bar, title) {
                    if done(menu) {
                        let menu = menu.clone();
                        return Ok((bar, menu));
                    }
                }
            }
            if self.cycles() - start > 500_000_000 {
                return Err(Timeout(format!("{title} menu didn't get {what}")).into());
            }
            self.run(1_000_000)?;
        }
    }

    fn move_mouse_to(&mut self, r: Rect) -> Result<()> {
        let (x, y) = center(r);
        self.move_mouse(x, y)
    }

    /// Clicks in the middle of an item of a window: see [`find_item`]
    pub fn click_item(&mut self, window: Option<&str>, item: &str) -> Result<()> {
        let list = self.windows(None, 500_000_000)?;
        let r = find_item(&list, window, item)?;
        let (x, y) = center(r);
        self.click(x, y)
    }

    // ---- Seeing

    /// A region of the screen, exactly: see [`crate::pixels::describe`]
    pub fn pixels(&self, region: crate::pixels::Region) -> Result<String> {
        let frame = self.last_frame.as_ref().context("no frame yet")?;
        crate::pixels::describe(frame.width.into(), frame.height.into(), &frame.rgba, region)
    }

    /// The screen as a PNG
    pub fn screenshot(&self) -> Result<Vec<u8>> {
        let frame = self.last_frame.as_ref().context("no frame yet")?;
        let mut out = vec![];
        let mut enc = png::Encoder::new(&mut out, frame.width.into(), frame.height.into());
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()?.write_image_data(&frame.rgba)?;
        Ok(out)
    }
}

/// The middle of a rectangle, as a global point
fn center(r: Rect) -> (u16, u16) {
    let x = (i32::from(r.left) + i32::from(r.right)) / 2;
    let y = (i32::from(r.top) + i32::from(r.bottom)) / 2;
    (x.max(0) as u16, y.max(0) as u16)
}

/// A menu to look for in the menu bar as it is read again and again: one of the
/// bar's by title, or a hierarchical menu by ID
enum MenuRef<'a> {
    Bar(&'a str),
    Sub(i16),
}

impl MenuRef<'_> {
    fn find<'b>(&self, bar: &'b MenuBar) -> Option<&'b Menu> {
        match self {
            Self::Bar(title) => find_menu(bar, title).ok(),
            Self::Sub(id) => bar.submenus.iter().find(|m| m.id == *id),
        }
    }
}

fn find_menu<'a>(bar: &'a MenuBar, title: &str) -> Result<&'a Menu> {
    bar.menus
        .iter()
        .find(|m| match m.title.as_deref() {
            Some("\u{F8FF}") => title.eq_ignore_ascii_case("apple"),
            t => t == Some(title),
        })
        .ok_or_else(|| {
            let titles: Vec<_> = bar
                .menus
                .iter()
                .filter_map(|m| m.title.as_deref())
                .collect();
            anyhow!("no menu {title}; the menus are {titles:?}")
        })
}

/// System 7.5's Apple menu starts the text of items that have an icon with two
/// NULs
pub(crate) fn clean_text(text: &str) -> &str {
    text.trim_start_matches('\0').trim_end()
}

fn find_item_number(menu: &Menu, item: &str) -> Option<i16> {
    menu.items
        .iter()
        .find(|i| clean_text(&i.text) == item)
        .map(|i| i.number)
}

fn item_texts(menu: &Menu) -> Vec<&str> {
    menu.items.iter().map(|i| clean_text(&i.text)).collect()
}

/// Where an item of a window is, in global coordinates. `item` is the title of
/// a control, the text of a dialog item, or `#<number>` for a dialog item by
/// its number, matched ignoring case; `window` is the title of a window, or
/// none for the frontmost visible one that has the item.
///
/// It is an error for the item to be missing, or for the window to have
/// several of it at different places.
pub fn find_item(list: &WindowList, window: Option<&str>, item: &str) -> Result<Rect> {
    let mut candidates = list
        .windows
        .iter()
        .filter(|w| w.visible)
        .filter(|w| window.is_none_or(|t| clean_text(&w.title).eq_ignore_ascii_case(t.trim())));
    let (win, found) = candidates
        .find_map(|w| {
            let found = hits_in(w, item);
            (!found.is_empty()).then_some((w, found))
        })
        .ok_or_else(|| anyhow!("no item {item} in {}", describe(list, window)))?;
    if found
        .windows(2)
        .any(|pair| pair[0].bounds != pair[1].bounds)
    {
        bail!("{item} is in {} places in {:?}", found.len(), win.title);
    }
    Ok(found[0].bounds)
}

/// An item of a window that was asked for by name: where it is, and what it
/// has to say
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// In global coordinates
    pub bounds: Rect,
    /// A control's value, including the control of a dialog item
    pub value: Option<i16>,
    /// A control's title, or a dialog item's text
    pub text: Option<String>,
}

/// What is `item` in a window: a control's title, a dialog item's text, or
/// `#<number>` for a dialog item by its number, matched ignoring case
pub fn hits_in(w: &Window, item: &str) -> Vec<Hit> {
    let number = item.strip_prefix('#').and_then(|n| n.parse::<i16>().ok());
    let matches = |text: &str| clean_text(text).eq_ignore_ascii_case(item.trim());
    let mut found = vec![];
    if number.is_none() {
        found.extend(
            w.controls
                .iter()
                .filter(|c| c.visible && matches(&c.title))
                .map(|c| Hit {
                    bounds: c.bounds,
                    value: Some(c.value),
                    text: Some(c.title.clone()),
                }),
        );
    }
    if let Some(dialog) = &w.dialog {
        found.extend(dialog.items.iter().filter_map(|i| {
            let hit = match number {
                Some(n) => i.number == n,
                None => i.text.as_deref().is_some_and(matches),
            };
            // A control item has its control's title and value
            let control = i
                .control
                .and_then(|handle| w.controls.iter().find(|c| c.handle == handle));
            hit.then(|| Hit {
                bounds: i.bounds,
                value: control.map(|c| c.value),
                text: i.text.clone().or_else(|| control.map(|c| c.title.clone())),
            })
        }));
    }
    found
}

fn describe(list: &WindowList, window: Option<&str>) -> String {
    match window {
        Some(title) => format!("the window {title:?}"),
        None => format!(
            "the {} visible windows",
            list.windows.iter().filter(|w| w.visible).count()
        ),
    }
}

/// Where a PRAM or disk path is: refuses the pristine copies, which are never
/// to be booted or written to
pub fn check_not_base(path: &Path) -> Result<()> {
    if path.components().any(|c| c.as_os_str() == "base") {
        bail!("{path:?} is under a base/ folder, which is for pristine images: boot a copy");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use snow_core::util::mac::{
        Control, ControlHilite, ControlKind, Dialog, DialogItem, DialogItemKind, MenuItem,
        WindowKind,
    };

    const fn rect(left: i16, top: i16, right: i16, bottom: i16) -> Rect {
        Rect {
            top,
            left,
            bottom,
            right,
        }
    }

    fn control(title: &str, bounds: Rect) -> Control {
        Control {
            handle: 0,
            kind: ControlKind::PushButton,
            title: title.to_string(),
            bounds,
            visible: true,
            hilite: ControlHilite::Active,
            value: 0,
            min: 0,
            max: 1,
            ref_con: 0,
        }
    }

    fn window(
        title: &str,
        visible: bool,
        controls: Vec<Control>,
        dialog: Option<Dialog>,
    ) -> Window {
        Window {
            ptr: 0,
            title: title.to_string(),
            kind: WindowKind::Application,
            visible,
            hilited: false,
            has_close_box: false,
            structure: None,
            content: None,
            ref_con: 0,
            controls,
            dialog,
        }
    }

    fn text_item(number: i16, text: &str, bounds: Rect) -> DialogItem {
        DialogItem {
            number,
            kind: DialogItemKind::StaticText,
            enabled: false,
            bounds,
            text: Some(text.to_string()),
            control: None,
        }
    }

    fn list() -> WindowList {
        WindowList {
            application: Some("App".to_string()),
            windows: vec![
                window(
                    "Alert",
                    true,
                    vec![control("OK", rect(100, 100, 160, 120))],
                    Some(Dialog {
                        items: vec![text_item(3, "Shut down?", rect(10, 10, 90, 30))],
                        edit_field: None,
                        default_item: 1,
                    }),
                ),
                window(
                    "Hidden",
                    false,
                    vec![control("OK", rect(0, 0, 10, 10))],
                    None,
                ),
                window(
                    "Back",
                    true,
                    vec![
                        control("Cancel", rect(200, 100, 260, 120)),
                        control("OK", rect(300, 0, 310, 10)),
                    ],
                    None,
                ),
            ],
        }
    }

    #[test]
    fn finds_the_frontmost_visible_control() {
        assert_eq!(
            find_item(&list(), None, "ok").unwrap(),
            rect(100, 100, 160, 120)
        );
    }

    #[test]
    fn finds_in_a_named_window() {
        assert_eq!(
            find_item(&list(), Some("Back"), "OK").unwrap(),
            rect(300, 0, 310, 10)
        );
        assert_eq!(
            find_item(&list(), None, "Cancel").unwrap(),
            rect(200, 100, 260, 120)
        );
    }

    #[test]
    fn finds_dialog_text_and_numbers() {
        assert_eq!(
            find_item(&list(), None, "Shut down?").unwrap(),
            rect(10, 10, 90, 30)
        );
        assert_eq!(
            find_item(&list(), None, "#3").unwrap(),
            rect(10, 10, 90, 30)
        );
    }

    #[test]
    fn missing_items() {
        assert!(find_item(&list(), Some("Hidden"), "OK").is_err());
        assert!(find_item(&list(), Some("Nope"), "OK").is_err());
        assert!(find_item(&list(), None, "#9").is_err());
    }

    #[test]
    fn ambiguous_items() {
        let mut l = list();
        l.windows[0].controls.push(control("OK", rect(1, 1, 2, 2)));
        assert!(
            find_item(&l, None, "OK")
                .unwrap_err()
                .to_string()
                .contains("2 places")
        );
    }

    fn menu_item(number: i16, text: &str) -> MenuItem {
        MenuItem {
            number,
            text: text.to_string(),
            enabled: true,
            key_equivalent: None,
            mark: None,
            submenu: None,
            icon: 0,
            style: 0,
            bounds: None,
            highlighted: false,
        }
    }

    #[test]
    fn menu_items_ignore_icon_marks_and_padding() {
        let menu = Menu {
            handle: 0,
            id: 1,
            title: Some("Apple".to_string()),
            title_bounds: rect(0, 0, 10, 20),
            enabled: true,
            open: None,
            items: vec![menu_item(1, "About  "), menu_item(2, "\0\0Calculator")],
        };
        assert_eq!(find_item_number(&menu, "Calculator"), Some(2));
        assert_eq!(find_item_number(&menu, "About"), Some(1));
        assert_eq!(find_item_number(&menu, "Nope"), None);
    }

    #[test]
    fn the_apple_menu_by_name() {
        let bar = MenuBar {
            submenus: vec![],
            application: None,
            height: 20,
            menus: vec![Menu {
                handle: 0,
                id: 1,
                title: Some("\u{F8FF}".to_string()),
                title_bounds: rect(0, 0, 10, 20),
                enabled: true,
                open: None,
                items: vec![],
            }],
        };
        assert!(find_menu(&bar, "apple").is_ok());
        assert!(
            find_menu(&bar, "File")
                .unwrap_err()
                .to_string()
                .contains("File")
        );
    }

    #[test]
    fn centers() {
        assert_eq!(center(rect(10, 20, 30, 60)), (20, 40));
    }

    #[test]
    fn base_images_are_refused() {
        assert!(check_not_base(Path::new("/x/quadra700/base/disk.img")).is_err());
        assert!(check_not_base(Path::new("/x/quadra700/runs/a/hdd0.img")).is_ok());
    }
}
