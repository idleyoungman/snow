//! Why an application didn't become idle, said from its requests for events
//! and from which process is current.
//!
//! A wait that runs out of cycles says only that. The cases differ, and what
//! to do about them with them:
//!
//! - the application never asked for an event: if it is the current process it
//!   runs without asking (a program that polls the mouse does); if not, it
//!   didn't start, or failed before its event loop;
//! - it asked, and then stopped, and another process is current: it quit or
//!   crashed (System 7 ends an application that causes an error, and the
//!   Finder says so in an alert);
//! - it stopped asking, is still current, and is inside a request that hasn't
//!   returned: it is asleep, waiting for an event with a sleep longer than the
//!   `settle` it was given;
//! - it stopped asking and is still current: hung, or busy without asking, as
//!   a program that polls the mouse is;
//! - it keeps asking, and each request finds something to handle.

use snow_core::emulator::comm::EventWaits;
use snow_core::tickable::Ticks;

/// An application that hasn't asked for an event for this long isn't waiting
/// for input: 50M cycles are 2 s of guest time at the Quadra 700's 25 MHz.
/// Applications that do wait for input ask many times a second.
pub const SILENT: Ticks = 50_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Diagnosis {
    /// It has made no request for an event, and is the current process
    NeverAskedRunning,
    /// It has made no request for an event, and isn't the current process (or
    /// that isn't known)
    NeverAsked,
    /// Its last request was `silent` cycles ago, and `current` is the current
    /// process
    Gone { silent: Ticks, current: String },
    /// Its last request was `silent` cycles ago, it is still current, and that
    /// request has not returned to it: it is asleep in the Event Manager
    Asleep { silent: Ticks },
    /// Its last request was `silent` cycles ago, and it is still current
    Silent { silent: Ticks },
    /// Its last request was `ago` cycles ago, and it is asking. It did `worked`
    /// cycles of its own work between requests, and spent `waited` inside them.
    Asking {
        ago: Ticks,
        worked: u64,
        waited: u64,
    },
}

/// Why `application` isn't idle at cycle `now`. `current` is the name of the
/// current process, if it is known.
pub fn diagnose(
    application: &str,
    current: Option<&str>,
    waits: &EventWaits,
    now: Ticks,
) -> Diagnosis {
    let Some((last, own)) = waits
        .applications
        .get(application)
        .and_then(|w| Some((w.last_request?, w)))
    else {
        return if current == Some(application) {
            Diagnosis::NeverAskedRunning
        } else {
            Diagnosis::NeverAsked
        };
    };
    let ago = now.saturating_sub(last);
    if ago <= SILENT {
        return Diagnosis::Asking {
            ago,
            worked: own.working,
            waited: own.waiting,
        };
    }
    match current {
        Some(current) if current != application => Diagnosis::Gone {
            silent: ago,
            current: current.to_owned(),
        },
        _ if own.in_request => Diagnosis::Asleep { silent: ago },
        _ => Diagnosis::Silent { silent: ago },
    }
}

impl Diagnosis {
    /// What to tell the caller about `application`
    pub fn message(&self, application: &str) -> String {
        match self {
            Self::NeverAskedRunning => format!(
                "{application} is running but has never asked for an event \
                 (a program that polls the mouse doesn't)"
            ),
            Self::NeverAsked => format!(
                "{application} has never asked for an event: it didn't start, \
                 or failed before its event loop"
            ),
            Self::Gone { silent, current } => format!(
                "{application} is no longer running: it last asked for an event {silent} \
                 cycles ago and {current} is the current process, so it quit or crashed"
            ),
            Self::Asleep { silent } => format!(
                "{application} is waiting inside a request for an event, which has not returned \
                 for {silent} cycles: it is asleep, with a sleep longer than `settle`, so settle \
                 for longer, or give it input"
            ),
            Self::Silent { silent } => format!(
                "{application} has not asked for an event for {silent} cycles: it is hung, \
                 or busy without asking (a program that polls the mouse is)"
            ),
            Self::Asking {
                ago,
                worked,
                waited,
            } => format!(
                "{application} is asking for events (the last {ago} cycles ago), but has not \
                 stayed idle: each request finds an event or an update to handle. Between \
                 requests it did {worked} cycles of its own work, and it waited {waited} inside \
                 them"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use snow_core::emulator::comm::ApplicationWaits;

    fn waits(application: &str, last_request: Option<Ticks>) -> EventWaits {
        let mut waits = EventWaits::default();
        waits.applications.insert(
            application.to_owned(),
            ApplicationWaits {
                count: 3,
                idle_since: None,
                last_request,
                ..ApplicationWaits::new()
            },
        );
        waits
    }

    #[test]
    fn never_asked() {
        let w = waits("Finder", Some(100));
        assert_eq!(
            diagnose("LoopTest", Some("Finder"), &w, 1_000_000_000),
            Diagnosis::NeverAsked
        );
        // Known, but without a request, and not current
        let w = waits("LoopTest", None);
        assert_eq!(
            diagnose("LoopTest", Some("Finder"), &w, 1_000_000_000),
            Diagnosis::NeverAsked
        );
        assert_eq!(
            diagnose("LoopTest", None, &w, 1_000_000_000),
            Diagnosis::NeverAsked
        );
    }

    #[test]
    fn running_without_asking() {
        // Raytracer polls the mouse: it is current, and has no request
        let w = waits("Finder", Some(100));
        assert_eq!(
            diagnose("Raytracer", Some("Raytracer"), &w, 1_000_000_000),
            Diagnosis::NeverAskedRunning
        );
        let w = waits("Raytracer", None);
        assert_eq!(
            diagnose("Raytracer", Some("Raytracer"), &w, 1_000_000_000),
            Diagnosis::NeverAskedRunning
        );
    }

    #[test]
    fn crashed_or_quit() {
        let w = waits("LoopTest", Some(100));
        assert_eq!(
            diagnose("LoopTest", Some("Finder"), &w, 400_000_100),
            Diagnosis::Gone {
                silent: 400_000_000,
                current: "Finder".to_string()
            }
        );
    }

    #[test]
    fn hung_or_busy() {
        let w = waits("LoopTest", Some(100));
        assert_eq!(
            diagnose("LoopTest", Some("LoopTest"), &w, 400_000_100),
            Diagnosis::Silent {
                silent: 400_000_000
            }
        );
        // The current process isn't known: not taken for gone
        assert_eq!(
            diagnose("LoopTest", None, &w, 400_000_100),
            Diagnosis::Silent {
                silent: 400_000_000
            }
        );
    }

    #[test]
    fn asleep_inside_a_request() {
        let mut asleep = waits("LoopTest", Some(0));
        asleep.applications.get_mut("LoopTest").unwrap().in_request = true;
        // Still current, and the request hasn't returned
        assert_eq!(
            diagnose("LoopTest", Some("LoopTest"), &asleep, SILENT + 1),
            Diagnosis::Asleep { silent: SILENT + 1 }
        );
        // Another process current: it is gone, not asleep
        assert!(matches!(
            diagnose("LoopTest", Some("Finder"), &asleep, SILENT + 1),
            Diagnosis::Gone { .. }
        ));
        // A request that returned and was not followed by another: silent
        let returned = waits("LoopTest", Some(0));
        assert!(matches!(
            diagnose("LoopTest", Some("LoopTest"), &returned, SILENT + 1),
            Diagnosis::Silent { .. }
        ));
    }

    #[test]
    fn still_asking() {
        let w = waits("Launcher", Some(1_000));
        assert_eq!(
            diagnose("Launcher", Some("Launcher"), &w, 1_000 + SILENT),
            Diagnosis::Asking {
                ago: SILENT,
                worked: 0,
                waited: 0
            }
        );
        // Not current, but asking: a background process that doesn't settle
        assert_eq!(
            diagnose("Launcher", Some("Finder"), &w, 1_000 + SILENT),
            Diagnosis::Asking {
                ago: SILENT,
                worked: 0,
                waited: 0
            }
        );
        assert_eq!(
            diagnose("Launcher", Some("Launcher"), &w, 2_000 + SILENT),
            Diagnosis::Silent {
                silent: SILENT + 1_000
            }
        );
    }

    #[test]
    fn messages_name_the_case() {
        let msg = |d: Diagnosis| d.message("LoopTest");
        assert!(msg(Diagnosis::NeverAsked).contains("never asked"));
        assert!(msg(Diagnosis::NeverAsked).contains("didn't start"));
        assert!(msg(Diagnosis::NeverAskedRunning).contains("is running"));
        assert!(
            msg(Diagnosis::Gone {
                silent: 5,
                current: "Finder".to_string()
            })
            .contains("quit or crashed")
        );
        assert!(msg(Diagnosis::Silent { silent: 5 }).contains("hung"));
        assert!(
            msg(Diagnosis::Asking {
                ago: 5,
                worked: 7,
                waited: 9
            })
            .contains("did 7 cycles of its own work")
        );
        assert!(msg(Diagnosis::Asleep { silent: 5 }).contains("asleep"));
    }
}
