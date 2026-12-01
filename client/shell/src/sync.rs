//! Decides when to sync and tells the window how sync is doing.
//!
//! The core's `sync()` does the work; this only chooses the moments: soon
//! after local changes, on a timer, and again after a failure. Mirrors the
//! web app's SyncController.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use notes_core::hal::Platform;
use notes_core::{Core, CoreError, SyncReport};
use slint::{ComponentHandle, Timer, TimerMode};

use crate::model::{sync_label, SyncPhase};
use crate::tasks::spawn;
use crate::ui::{AppWindow, Shell};

const AFTER_EDIT: Duration = Duration::from_millis(1200);
/// While another device watches the note.
const AFTER_EDIT_TOGETHER: Duration = Duration::from_millis(30);
/// Changes from other devices arrive through the server's event stream;
/// without it, or when it is down, polling is how they arrive.
const POLL: Duration = Duration::from_secs(30);
const RETRY_OFFLINE: Duration = Duration::from_secs(15);
const RETRY_ERROR: Duration = Duration::from_secs(30);

type RemoteChangeHandler = RefCell<Option<Box<dyn Fn(&SyncReport)>>>;

pub struct SyncController<P: Platform + 'static> {
    core: Rc<Core<P>>,
    ui: slint::Weak<AppWindow>,
    me: Weak<Self>,
    timer: Timer,
    poll: Timer,
    started: Cell<bool>,
    running: Cell<bool>,
    again: Cell<bool>,
    phase: Cell<SyncPhase>,
    /// Another device is in the open note: changes go out at once.
    hurry: Cell<bool>,
    /// Called after a sync that brought changes from other devices.
    on_remote: RemoteChangeHandler,
}

impl<P: Platform + 'static> SyncController<P> {
    pub fn new(core: Rc<Core<P>>, ui: slint::Weak<AppWindow>) -> Rc<Self> {
        Rc::new_cyclic(|me| Self {
            core,
            ui,
            me: me.clone(),
            timer: Timer::default(),
            poll: Timer::default(),
            started: Cell::new(false),
            running: Cell::new(false),
            again: Cell::new(false),
            phase: Cell::new(SyncPhase::Idle),
            hurry: Cell::new(false),
            on_remote: RefCell::new(None),
        })
    }

    pub fn set_on_remote(&self, callback: impl Fn(&SyncReport) + 'static) {
        *self.on_remote.borrow_mut() = Some(Box::new(callback));
    }

    pub fn start(&self) {
        if self.started.replace(true) {
            return;
        }
        let me = self.me.clone();
        self.poll.start(TimerMode::Repeated, POLL, move || {
            if let Some(me) = me.upgrade() {
                me.request(Duration::ZERO);
            }
        });
        self.show(None);
        self.request(Duration::ZERO);
    }

    pub fn stop(&self) {
        self.started.set(false);
        self.poll.stop();
        self.timer.stop();
    }

    /// Something was changed on this device.
    pub fn note_local_change(&self) {
        self.show(None);
        self.request(if self.hurry.get() {
            AFTER_EDIT_TOGETHER
        } else {
            AFTER_EDIT
        });
    }

    /// While another device has the open note, local changes go out at once
    /// (otherwise they are gathered for a moment).
    pub fn set_hurry(&self, hurry: bool) {
        self.hurry.set(hurry);
    }

    /// Syncs after `delay`. Several requests in a row become one sync.
    pub fn request(&self, delay: Duration) {
        if !self.started.get() || self.phase.get() == SyncPhase::Revoked {
            return;
        }
        let me = self.me.clone();
        self.timer.start(TimerMode::SingleShot, delay, move || {
            if let Some(me) = me.upgrade() {
                me.run();
            }
        });
    }

    fn run(&self) {
        if self.running.replace(true) {
            self.again.set(true);
            return;
        }
        let Some(me) = self.me.upgrade() else {
            return;
        };
        self.phase.set(SyncPhase::Syncing);
        self.show(None);
        spawn(async move {
            let result = me.core.sync().await;
            match result {
                Ok(report) => {
                    me.phase.set(SyncPhase::Idle);
                    me.show(describe(&report));
                    if report.pulled > 0 || !report.changed_notes.is_empty() || report.full_resync {
                        if let Some(callback) = me.on_remote.borrow().as_ref() {
                            callback(&report);
                        }
                    }
                }
                Err(error) => me.failed(&error),
            }
            me.running.set(false);
            if me.again.replace(false) {
                me.request(Duration::ZERO);
            }
        });
    }

    fn failed(&self, error: &CoreError) {
        match error.code.as_str() {
            "unauthorized" => {
                // Removed from another device; nothing to do until the user
                // signs in again.
                self.phase.set(SyncPhase::Revoked);
                self.show(Some("This device was removed from the account.".into()));
            }
            "offline" | "network" => {
                self.phase.set(SyncPhase::Offline);
                self.show(None);
                self.request(RETRY_OFFLINE);
            }
            "rate_limited" => {
                self.phase.set(SyncPhase::Error);
                self.show(Some("The server is busy. Trying again shortly.".into()));
                let seconds = error.retry_after.unwrap_or(30);
                self.request(Duration::from_secs(u64::from(seconds)));
            }
            "busy" => {
                // A sync is running already (started elsewhere); try once more later.
                self.phase.set(SyncPhase::Idle);
                self.show(None);
                self.request(AFTER_EDIT);
            }
            "not_signed_in" => {
                self.phase.set(SyncPhase::Idle);
                self.show(None);
            }
            code => {
                self.phase.set(SyncPhase::Error);
                self.show(Some(format!("Sync failed ({code}). Trying again.")));
                self.request(RETRY_ERROR);
            }
        }
    }

    /// Puts phase, pending count and `problem` on screen.
    fn show(&self, problem: Option<String>) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let pending = self.core.status().pending;
        let (label, tone) = sync_label(self.phase.get(), pending);
        let shell = ui.global::<Shell>();
        shell.set_sync_label(label.into());
        shell.set_sync_tone(tone.into());
        shell.set_sync_problem(problem.unwrap_or_default().into());
    }
}

fn describe(report: &SyncReport) -> Option<String> {
    if report.clock_skew {
        Some(
            "This computer's clock is too far ahead. Changes are kept here until it is corrected."
                .into(),
        )
    } else if report.rejected > 0 {
        Some("The server refused some changes. They are kept on this computer only.".into())
    } else if report.undecryptable > 0 {
        Some("Some data from the server failed its integrity check and was ignored.".into())
    } else {
        None
    }
}
