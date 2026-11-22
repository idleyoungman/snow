//! Communication between emulator and frontend

use serde::{Deserialize, Serialize};
use snow_floppy::FloppyImage;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::bus::Address;
use crate::cpu_m68k::bus::InspectView;
use crate::cpu_m68k::cpu::{HistoryEntry, SystrapHistoryEntry};
use crate::cpu_m68k::regs::{Register, RegisterFile};
use crate::debuggable::DebuggableProperties;
use crate::devices::{Bus, DeviceConfig, EthernetLinkType, FunctionStatus};
use crate::emulator::MouseMode;
use crate::keymap::KeyEvent;
use crate::mac::MacModel;
use crate::mac::maclc::pds_iie::GamePort;
use crate::mac::scc::SccCh;
use crate::mac::serial_bridge::{SerialBridgeConfig, SerialBridgeStatus};
use crate::tickable::Ticks;

pub use crate::cpu_m68k::cpu::{Breakpoint, BusBreakpoint};
use crate::renderer::AudioProvider;

pub type EmulatorCommandSender = crossbeam_channel::Sender<EmulatorCommand>;
pub type EmulatorEventReceiver = crossbeam_channel::Receiver<EmulatorEvent>;

pub type InputRecording = Vec<(Ticks, EmulatorCommand)>;

/// What [`EmulatorCommand::ReadAtNextRequest`] reads
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestRead {
    /// Answered by [`EmulatorEvent::WindowList`]
    WindowList,
    /// Answered by [`EmulatorEvent::MenuBar`]
    MenuBar,
    /// Answered by [`EmulatorEvent::CodeSegments`]
    CodeSegments,
}

/// A command/event that can be sent to the emulator
#[derive(Serialize, Deserialize, Clone)]
pub enum EmulatorCommand {
    Quit,
    /// Sets the joystick and buttons on the Apple IIe card's game port.
    SetIieGamePort(GamePort),
    // The commands below name a slot by the id of its bus and the id of the slot
    /// Adds a device to the machine: see `Emulator::add_device()`
    AddDevice(DeviceConfig),
    /// Removes the device in a slot
    RemoveDevice(String, String),
    /// Loads the image in a file in the drive in a slot: a floppy drive, a CD-ROM drive, or a
    /// hard disk that takes another image while the machine runs. The last argument asks for
    /// the image to be write-protected, for a floppy drive that can write.
    LoadMedia(String, String, PathBuf, bool),
    /// Ejects the disk of the drive in a slot
    EjectMedia(String, String),
    /// Inserts a floppy image, passing the image as boxed object.
    /// Parameters: bus id, slot id, image, write-protect
    #[serde(skip)]
    InsertFloppyImage(String, String, Box<FloppyImage>, bool),
    /// Saves the disk of the floppy drive in a slot to this file
    SaveFloppy(String, String, PathBuf),
    /// Toggle automatic writeback for a floppy drive.
    /// Parameters: bus id, slot id, enabled
    SetFloppyWriteback(String, String, bool),
    /// Makes the disk of the floppy drive in a slot turn faster or slower, by this many RPM
    SetFloppyRpmAdjustment(String, String, i32),
    /// Makes the hard disk in a slot carry on from a copy of its image, in this file
    BranchDisk(String, String, PathBuf),
    /// Gives the CD-ROM drive in a slot a folder of disc images
    CdromSetFolder(String, String, PathBuf),
    EthernetSetLink(String, String, EthernetLinkType),
    EthernetStartCapture(String, String, PathBuf),
    EthernetStopCapture(String, String),
    /// A position on one of the displays of the machine, in its pixels. `display` is the
    /// index of the display in the list that the frontend was given.
    MouseUpdateAbsolute {
        x: u16,
        y: u16,
        #[serde(default)]
        display: usize,
    },
    MouseUpdateRelative {
        relx: i16,
        rely: i16,
        btn: Option<bool>,
    },
    Run,
    Stop,
    Reset,
    Step,
    StepOut,
    StepOver,
    ToggleBreakpoint(Breakpoint),
    /// Writes memory, at physical addresses if `phys`, else logical ones
    InspectWrite {
        addr: Address,
        data: Vec<u8>,
        phys: bool,
    },
    /// Sets or replaces the notifier with this id, see [`MemoryNotifierRange`]
    MemoryNotifierSet(u32, MemoryNotifierRange),
    MemoryNotifierRemove(u32),
    /// Reads the text of the guest's clipboard: answered by
    /// [`EmulatorEvent::ScrapText`]
    ReadScrapText,
    /// Reads the Window Manager's window list of the current application:
    /// answered by [`EmulatorEvent::WindowList`]
    ReadWindowList,
    /// Reads the Menu Manager's menu bar of the current application:
    /// answered by [`EmulatorEvent::MenuBar`]
    ReadMenuBar,
    /// Reads where the CODE segments of the current application are loaded:
    /// answered by [`EmulatorEvent::CodeSegments`]. The resource maps are
    /// the current process's, so for an application's own, use
    /// [`EmulatorCommand::ReadAtNextRequest`].
    ReadCodeSegments,
    /// Reads from the guest when `application` next asks for an event, which
    /// is when the Toolbox structures are the ones of that process, and
    /// between its operations. Answered by the event for what is read, which
    /// comes in the order of the requests. Starts tracking the guest's
    /// requests for events if they aren't, and `SetEventWaitTracking(false)`
    /// drops the reads still waiting.
    ///
    /// The application is named as in [`crate::util::mac::WindowList`]. If it
    /// never asks, nothing is answered. A menu is never pulled down at a
    /// request, as the application is then in the Menu Manager's
    /// `_MenuSelect`: use [`EmulatorCommand::ReadMenuBar`] for that.
    ReadAtNextRequest {
        application: String,
        what: GuestRead,
    },
    /// Drops the reads still waiting for [`EmulatorCommand::ReadAtNextRequest`],
    /// such as of an application that never asked
    CancelPendingReads,
    /// Looks for bytes from an address on: answered by
    /// [`EmulatorEvent::MemorySearchResult`]
    MemorySearch {
        start: Address,
        needle: Vec<u8>,
        view: InspectView,
    },
    /// Writes a range of memory to a file, with zeros for what can't be read
    MemoryExport {
        path: PathBuf,
        start: Address,
        len: usize,
        view: InspectView,
    },
    KeyEvent(KeyEvent),
    ReleaseAllInputs,
    CpuSetPC(u32),
    #[serde(skip)]
    SetSpeed(EmulatorSpeed),
    SetOverclock(Option<u64>),
    /// Makes a data cache flush also clear the instruction cache (68040)
    SetCacheFlushWorkaround(bool),
    /// Makes a user-mode PFLUSH flush the ATCs (68040)
    SetVmPflushWorkaround(bool),
    ProgKey,
    #[serde(skip)]
    WriteRegister(Register, u32),
    StartRecordingInput,
    EndRecordingInput,
    ReplayInputRecording(InputRecording, bool),
    SetInstructionHistory(bool),
    SetPeripheralDebug(bool),
    SccReceiveData(SccCh, Vec<u8>),
    SetSystrapHistory(bool),
    /// Starts or stops keeping the text the guest draws with QuickDraw
    /// (`DrawString`, `DrawText` and `DrawChar`): see [`DrawnText`]. Starting
    /// begins a new list.
    SetDrawnTextCapture(bool),
    /// Starts or stops tracking the guest's requests for events, for
    /// [`EmulatorCommand::ReadEventWaits`]
    SetEventWaitTracking(bool),
    /// Reads what the guest found when it asked for events: answered by
    /// [`EmulatorEvent::EventWaits`]
    ReadEventWaits,
    SetSharedDir(Option<PathBuf>),
    /// Gives the folder for the pages of every printer whose Config names none
    SetDefaultPrintDir(PathBuf),
    #[cfg(feature = "savestates")]
    SaveState(PathBuf, Option<Vec<u8>>),
    SetDebugFramebuffers(bool),
    /// Seeds the floppy noise (weak bits) RNG for deterministic behaviour.
    /// `None` reverts to non-deterministic randomness.
    SetFloppyWeakBitsSeed(Option<u64>),
    #[serde(skip)]
    SerialBridgeEnable(SccCh, SerialBridgeConfig),
    SerialBridgeDisable(SccCh),
    SetMouseMode(MouseMode),
    #[serde(skip)]
    ReplaceAudioProvider(Arc<Mutex<dyn AudioProvider>>),
}

/// Emulator speed tweak
#[derive(Debug, Copy, Clone, strum::Display, PartialEq, Serialize, Deserialize)]
pub enum EmulatorSpeed {
    /// Actual speed accurate to the real hardware
    Accurate,
    /// Actual speed when sound is played, otherwise uncapped
    Dynamic,
    /// Uncapped at all times, sound disabled
    Uncapped,
    /// Sync to 60 fps video, sound disabled
    Video,
    /// Fast-forward capped at a maximum speedup multiplier, sound disabled
    FastForward(f64),
}

/// Structure with general emulator status
#[derive(Debug)]
pub struct EmulatorStatus {
    pub regs: RegisterFile,
    pub running: bool,
    pub breakpoints: Vec<Breakpoint>,
    pub cycles: Ticks,

    pub model: MacModel,
    pub has_pmmu: bool,
    pub speed: EmulatorSpeed,
    /// Size of the RAM
    pub ram_size: usize,
    pub effective_speed: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EthernetCaptureStatus {
    pub active: bool,
    pub filename: Option<PathBuf>,
    pub packet_count: usize,
    pub error: Option<String>,
}

/// A friendly message ready for display to a user
#[derive(Debug)]
pub enum UserMessageType {
    Success,
    Notice,
    Warning,
    Error,
}

/// A range of memory that the frontend wants to be told about when what it holds
/// changes
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryNotifierRange {
    pub addr: Address,
    pub len: u32,
    pub view: InspectView,
    /// Starts at the PC, not at `addr`. Moves with the status updates.
    pub follow_pc: bool,
}

/// A status message/event received from the emulator
#[derive(strum::Display)]
pub enum EmulatorEvent {
    Status(Box<EmulatorStatus>),
    UserMessage(UserMessageType, String),
    /// The guest or the user ejected the disk of the floppy drive in a slot: its image
    FloppyEjected(String, String, Box<FloppyImage>),
    /// The buses of the machine, their slots and the devices in them. Sent when the machine is
    /// made, and again when a device is added, removed or gets another Config. The statuses
    /// received before it are those of the list before it.
    Buses(Arc<Vec<Bus>>),
    /// The status of the device in a slot, by the ids of its bus and of the slot, when it
    /// differs from the last one sent
    DeviceStatus(String, String, Option<FunctionStatus>),
    /// What a notifier's range holds, when it has changed. None for what can't
    /// be read.
    MemoryNotify {
        id: u32,
        addr: Address,
        data: Vec<Option<u8>>,
    },
    MemorySearchResult(Option<Address>),
    /// The text of the guest's clipboard, if it has any
    ScrapText(Option<String>),
    /// The current application's windows, front to back, if the window list
    /// can be read
    WindowList(Option<crate::util::mac::WindowList>),
    /// The current application's menus, left to right, if the menu list can
    /// be read
    MenuBar(Option<crate::util::mac::MenuBar>),
    /// The current application's CODE segments and where they are in memory,
    /// if the resource maps can be read
    CodeSegments(Option<crate::util::mac::CodeSegments>),
    /// What the guest found when it asked for events, if they are tracked
    EventWaits(Option<EventWaits>),
    RecordedInput(InputRecording),
    InstructionHistory(Vec<HistoryEntry>),
    PeripheralDebug(DebuggableProperties),
    SccTransmitData(SccCh, Vec<u8>),
    SystrapHistory(Vec<SystrapHistoryEntry>),
    /// Serial bridge status update
    SerialBridgeStatus(SccCh, Option<SerialBridgeStatus>),
    /// The Apple IIe Card came to the front (true) or left it
    IieInFront(bool),
    /// Where the guest puts the displays of a machine that has several, when that changes
    Screens(Vec<GuestScreen>),
}

/// Where the guest puts one of the displays of the machine on its desktop
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuestScreen {
    /// The index of the display in the list that the frontend was given
    pub display: usize,
    /// Its bounds in the guest's global coordinates, where the top left of the main screen is
    /// (0, 0)
    pub left: i16,
    pub top: i16,
    pub right: i16,
    pub bottom: i16,
    /// It has the menu bar
    pub main: bool,
    /// The guest uses it: until then, the pointer can't go there
    pub active: bool,
}

/// The guest's requests for events (_WaitNextEvent and _GetNextEvent), and
/// whether they found anything to handle: see [`crate::util::mac::EventState`].
///
/// An application asks for an event once it has handled the last one, and
/// under cooperative multitasking, other processes only run when the frontmost
/// one asks. So the requests are kept by application, named by the one that is
/// current when it asks: one that keeps finding nothing is waiting for input,
/// whatever the others do meanwhile. While an application makes no request at
/// all, it is busy, as while it starts up: see [`Self::is_idle`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventWaits {
    /// Requests since tracking started, including those by no named
    /// application
    pub count: u64,
    /// The application that made the last request with a name
    pub last_application: Option<String>,
    /// The requests by each application
    pub applications: std::collections::BTreeMap<String, ApplicationWaits>,
}

/// The requests of one application: see [`EventWaits`]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ApplicationWaits {
    /// Requests since tracking started
    pub count: u64,
    /// The cycle of the first of the requests, up to now, that found nothing
    /// to handle. None if the last request found something, or if there was
    /// none yet.
    pub idle_since: Option<crate::tickable::Ticks>,
    /// The cycle of the last request
    pub last_request: Option<crate::tickable::Ticks>,
    /// The cycle of the last request the application itself made, which the
    /// time inside and between requests is counted from
    pub requested: Option<crate::tickable::Ticks>,
    /// Whether that request is still inside the Event Manager: the application
    /// is waiting for an event, or other processes run
    pub in_request: bool,
    /// The cycle at which the last request returned to the application, if it
    /// has, and it is seen to
    pub returned: Option<crate::tickable::Ticks>,
    /// Cycles spent inside requests that have returned: waiting for an event,
    /// while other processes run
    pub waiting: u64,
    /// Cycles between a request's return and the next request: the
    /// application's own work, with its Toolbox calls
    pub working: u64,
    /// The work before the last request, if it followed a request that returned
    pub last_work: Option<crate::tickable::Ticks>,
    /// The most work between two requests since the application last found
    /// something to handle, or since tracking started
    pub longest_work: crate::tickable::Ticks,
}

impl EventWaits {
    /// Notes a request at cycle `now` by `application`, which found nothing to
    /// handle if `idle`. `outermost` is whether the application itself made it,
    /// from its own code, and not the System in the course of another request
    /// (`WaitNextEvent` calls `GetNextEvent`): only those count the time inside
    /// requests and between them.
    pub fn record(
        &mut self,
        application: Option<&str>,
        idle: bool,
        outermost: bool,
        now: crate::tickable::Ticks,
    ) {
        self.count += 1;
        let Some(name) = application else {
            return;
        };
        self.last_application = Some(name.to_owned());
        let waits = self.applications.entry(name.to_owned()).or_default();
        waits.count += 1;
        waits.last_request = Some(now);
        if outermost {
            waits.requested = Some(now);
            waits.in_request = true;
            waits.last_work = waits
                .returned
                .take()
                .map(|returned| now.saturating_sub(returned));
            if let Some(work) = waits.last_work {
                waits.working += work;
                waits.longest_work = waits.longest_work.max(work);
            }
        }
        if idle {
            waits.idle_since.get_or_insert(now);
        } else {
            waits.idle_since = None;
            waits.longest_work = 0;
        }
    }

    /// Notes that the last request by `application` returned to it at cycle
    /// `now`
    pub fn returned(&mut self, application: &str, now: crate::tickable::Ticks) {
        if let Some(waits) = self.applications.get_mut(application) {
            if let (true, Some(request)) = (waits.in_request, waits.requested) {
                waits.in_request = false;
                waits.returned = Some(now);
                waits.waiting += now.saturating_sub(request);
            }
        }
    }

    /// Whether the application is idle: see [`ApplicationWaits::is_idle`].
    /// False if it hasn't made a request.
    pub fn is_idle(
        &self,
        application: &str,
        now: crate::tickable::Ticks,
        since: crate::tickable::Ticks,
        settle: crate::tickable::Ticks,
    ) -> bool {
        self.applications
            .get(application)
            .is_some_and(|w| w.is_idle(now, since, settle))
    }
}

impl ApplicationWaits {
    pub const fn new() -> Self {
        Self {
            count: 0,
            idle_since: None,
            last_request: None,
            requested: None,
            in_request: false,
            returned: None,
            waiting: 0,
            working: 0,
            last_work: None,
            longest_work: 0,
        }
    }

    /// Whether, at cycle `now`, the application has been waiting for input for
    /// at least `settle` cycles since cycle `since` (such as that of the last
    /// input), with a request in the last `settle` cycles.
    ///
    /// `settle` must be longer than the time input takes to reach the event
    /// queue, and than the time between two requests of an application
    /// waiting for input.
    pub fn is_idle(
        &self,
        now: crate::tickable::Ticks,
        since: crate::tickable::Ticks,
        settle: crate::tickable::Ticks,
    ) -> bool {
        match (self.idle_since, self.last_request) {
            (Some(idle_since), Some(last)) => {
                now.saturating_sub(idle_since.max(since)) >= settle
                    && now.saturating_sub(last) <= settle
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod event_waits_tests {
    use super::{ApplicationWaits, EventWaits};

    const fn waits(idle_since: Option<u64>, last_request: Option<u64>) -> ApplicationWaits {
        ApplicationWaits {
            count: 1,
            idle_since,
            last_request,
            ..ApplicationWaits::new()
        }
    }

    #[test]
    fn work_is_the_time_between_a_return_and_the_next_request() {
        let mut w = EventWaits::default();
        // Asks at 100, returns at 400: 300 cycles inside the request
        w.record(Some("App"), true, true, 100);
        assert!(w.applications["App"].in_request);
        w.returned("App", 400);
        let a = w.applications["App"];
        assert_eq!((a.waiting, a.working, a.last_work), (300, 0, None));
        assert!(!a.in_request);
        // Works for 50, asks again at 450, returns at 460
        w.record(Some("App"), true, true, 450);
        w.returned("App", 460);
        let a = w.applications["App"];
        assert_eq!((a.waiting, a.working, a.last_work), (310, 50, Some(50)));
        assert_eq!(a.longest_work, 50);
        // A longer stretch of work, then a request that has something to handle,
        // which starts the longest again
        w.record(Some("App"), true, true, 560);
        assert_eq!(w.applications["App"].longest_work, 100);
        w.returned("App", 570);
        w.record(Some("App"), false, true, 600);
        assert_eq!(w.applications["App"].longest_work, 0);
        assert_eq!(w.applications["App"].working, 50 + 100 + 30);
    }

    #[test]
    fn a_request_the_system_makes_inside_one_is_not_counted() {
        let mut w = EventWaits::default();
        // WaitNextEvent at 100 calls GetNextEvent at 110, which returns at 130;
        // the application's request returns at 500, and it asks again at 520
        w.record(Some("App"), true, true, 100);
        w.record(Some("App"), true, false, 110);
        assert_eq!(w.applications["App"].count, 2);
        w.returned("App", 500);
        w.record(Some("App"), true, true, 520);
        let a = w.applications["App"];
        assert_eq!((a.waiting, a.working, a.last_work), (400, 20, Some(20)));
    }

    #[test]
    fn a_return_nobody_asked_for_is_ignored() {
        let mut w = EventWaits::default();
        w.returned("App", 10);
        w.record(Some("App"), true, true, 100);
        w.returned("App", 200);
        // The same return seen again is not a second one
        w.returned("App", 900);
        assert_eq!(w.applications["App"].waiting, 100);
    }

    #[test]
    fn idle_for_long_enough() {
        assert!(waits(Some(100), Some(250)).is_idle(300, 0, 200));
        assert!(!waits(Some(100), Some(250)).is_idle(299, 0, 200));
    }

    #[test]
    fn counts_from_the_input() {
        assert!(!waits(Some(100), Some(450)).is_idle(500, 400, 200));
        assert!(waits(Some(100), Some(550)).is_idle(600, 400, 200));
    }

    #[test]
    fn busy_without_recent_requests() {
        assert!(!waits(Some(100), Some(150)).is_idle(500, 0, 200));
    }

    #[test]
    fn busy_after_a_request_with_something_to_handle() {
        assert!(!waits(None, Some(450)).is_idle(500, 0, 200));
    }

    #[test]
    fn applications_are_kept_apart() {
        let mut w = EventWaits::default();
        w.record(Some("Finder"), true, true, 100);
        // The application in front is busy, as while it launches; the Finder
        // keeps asking in the background
        w.record(Some("Calc"), false, true, 150);
        w.record(Some("Finder"), true, true, 300);
        assert!(w.is_idle("Finder", 400, 0, 200));
        assert!(!w.is_idle("Calc", 400, 0, 200));
        assert!(!w.is_idle("Other", 400, 0, 200));
        assert_eq!(w.last_application.as_deref(), Some("Finder"));
        assert_eq!(w.count, 3);
    }

    #[test]
    fn a_request_by_no_named_application() {
        let mut w = EventWaits::default();
        w.record(None, true, true, 100);
        assert_eq!(w.count, 1);
        assert!(w.applications.is_empty());
        assert_eq!(w.last_application, None);
    }
}

/// Text drawn with QuickDraw, as the call had it
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrawnText {
    /// The cycle of the call
    pub cycles: crate::tickable::Ticks,
    /// The routine: `$A883` for `DrawChar`, `$A884` for `DrawString` and `$A885` for `DrawText`
    pub trap: u16,
    /// The characters, as the guest has them (MacRoman)
    pub text: Vec<u8>,
    /// The `GrafPort` drawn in, which for a window is the `WindowPtr`
    pub port: crate::bus::Address,
    /// The pen's place in the port's own coordinates when the call was made,
    /// where the text starts (its baseline): horizontal, then vertical
    pub pen: (i16, i16),
}
