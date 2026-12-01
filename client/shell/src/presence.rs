//! Where the account's other devices are editing, and telling them where
//! this one is: the chips in the note list and the carets in the open note.
//!
//! The core seals and sends the place ([`Core::presence`]); this only picks
//! the moments: soon after the caret moved, at once when the server's event
//! stream says another device moved, and every few seconds to keep the
//! place alive. Without the stream it asks every second while someone is
//! around or a note is open. (The core sends the
//! place itself only when it changed or needs renewing; otherwise asking
//! only reads where the others are.)

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use notes_core::hal::Platform;
use notes_core::{Core, Here, Peer};
use slint::{Color, Timer, TimerMode};

use crate::now_ms;
use crate::tasks::spawn;

const TICK: Duration = Duration::from_secs(1);
/// Ticks between asks while nobody is around and no note is open.
const IDLE_TICKS: u32 = 4;
/// How soon a moved caret goes out: a burst of keys makes one request.
const SOON: Duration = Duration::from_millis(150);
/// Peers not confirmed by the server for this long are dropped (the
/// server forgets them after 15 s, too).
const STALE_MS: i64 = 15_000;

/// Colours for other devices' carets and chips: readable white text on
/// them, and visible on both the day and the night theme.
const COLOURS: [u32; 6] = [
    0x00d9_4f2b,
    0x002e_7fb8,
    0x0030_9a5b,
    0x00b0_42a8,
    0x00c7_8400,
    0x006d_5cc8,
];

/// The same colour for a device on every device of the account.
pub fn peer_color(device_id: &str) -> Color {
    let hash = device_id
        .bytes()
        .fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
    Color::from_argb_encoded(0xff00_0000 | COLOURS[hash as usize % COLOURS.len()])
}

type PeersHandler = RefCell<Option<Box<dyn Fn(&[Peer])>>>;

pub struct Presence<P: Platform + 'static> {
    core: Rc<Core<P>>,
    me: Weak<Self>,
    here: RefCell<Option<Here>>,
    peers: RefCell<Vec<Peer>>,
    tick: Timer,
    soon: Timer,
    ticks: Cell<u32>,
    started: Cell<bool>,
    running: Cell<bool>,
    again: Cell<bool>,
    last_answer: Cell<i64>,
    /// The server's event stream is open: it says when to ask.
    streaming: Cell<bool>,
    on_peers: PeersHandler,
}

/// What matters of a peer for the screen (not how old the news is).
fn same(a: &[Peer], b: &[Peer]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| {
            (&a.device_id, &a.name, &a.note_id, &a.block_id, a.offset)
                == (&b.device_id, &b.name, &b.note_id, &b.block_id, b.offset)
        })
}

impl<P: Platform + 'static> Presence<P> {
    pub fn new(core: Rc<Core<P>>) -> Rc<Self> {
        Rc::new_cyclic(|me| Self {
            core,
            me: me.clone(),
            here: RefCell::new(None),
            peers: RefCell::new(Vec::new()),
            tick: Timer::default(),
            soon: Timer::default(),
            ticks: Cell::new(0),
            started: Cell::new(false),
            running: Cell::new(false),
            again: Cell::new(false),
            last_answer: Cell::new(0),
            streaming: Cell::new(false),
            on_peers: RefCell::new(None),
        })
    }

    /// Called with the other devices whenever who or where changes.
    pub fn set_on_peers(&self, callback: impl Fn(&[Peer]) + 'static) {
        *self.on_peers.borrow_mut() = Some(Box::new(callback));
    }

    pub fn peers(&self) -> Vec<Peer> {
        self.peers.borrow().clone()
    }

    pub fn start(&self) {
        if self.started.replace(true) {
            return;
        }
        let me = self.me.clone();
        self.tick.start(TimerMode::Repeated, TICK, move || {
            if let Some(me) = me.upgrade() {
                me.on_tick();
            }
        });
        self.ask();
    }

    /// Stops asking and tells the others this device left.
    pub fn stop(&self) {
        if !self.started.replace(false) {
            return;
        }
        self.tick.stop();
        self.soon.stop();
        self.here.borrow_mut().take();
        self.show(Vec::new());
        let core = self.core.clone();
        spawn(async move {
            let _ = core.presence(None).await;
        });
    }

    /// Where this device is now; goes out soon if it changed.
    pub fn set_here(&self, here: Option<Here>) {
        if *self.here.borrow() == here {
            return;
        }
        *self.here.borrow_mut() = here;
        if !self.started.get() {
            return;
        }
        let me = self.me.clone();
        self.soon.start(TimerMode::SingleShot, SOON, move || {
            if let Some(me) = me.upgrade() {
                me.ask();
            }
        });
    }

    /// Whether the event stream is open. While it is, news comes through it
    /// ([`Presence::ask_now`]) and the timer only keeps this device's place
    /// alive.
    pub fn set_streaming(&self, streaming: bool) {
        self.streaming.set(streaming);
    }

    /// Asks at once: the server said another device moved.
    pub fn ask_now(&self) {
        self.ask();
    }

    fn on_tick(&self) {
        let n = self.ticks.get().wrapping_add(1);
        self.ticks.set(n);
        let busy = !self.streaming.get()
            && (self.here.borrow().is_some() || !self.peers.borrow().is_empty());
        if busy || n.is_multiple_of(IDLE_TICKS) {
            self.ask();
        }
    }

    fn ask(&self) {
        if !self.started.get() {
            return;
        }
        if self.running.replace(true) {
            self.again.set(true);
            return;
        }
        let Some(me) = self.me.upgrade() else {
            self.running.set(false);
            return;
        };
        spawn(async move {
            let here = me.here.borrow().clone();
            let result = me.core.presence(here.as_ref()).await;
            me.running.set(false);
            if !me.started.get() {
                return;
            }
            let now = now_ms();
            match result {
                Ok(peers) => {
                    me.last_answer.set(now);
                    me.show(peers);
                }
                // Offline or a server hiccup: the last news holds for a while.
                Err(_) if now - me.last_answer.get() > STALE_MS => me.show(Vec::new()),
                Err(_) => {}
            }
            if me.again.replace(false) {
                me.ask();
            }
        });
    }

    pub(crate) fn show(&self, peers: Vec<Peer>) {
        if same(&self.peers.borrow(), &peers) {
            return;
        }
        *self.peers.borrow_mut() = peers;
        let peers = self.peers();
        if let Some(callback) = self.on_peers.borrow().as_ref() {
            callback(&peers);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_keeps_its_colour() {
        let a = "3f1a6c2e-8b0d-4c55-9a1e-6f2b7d9e0c11";
        assert_eq!(peer_color(a), peer_color(a));
        // The palette is used, not one colour for all.
        let colours: std::collections::HashSet<u32> = (0..40)
            .map(|i| peer_color(&format!("device-{i}")).as_argb_encoded())
            .collect();
        assert!(colours.len() > 3);
    }
}
