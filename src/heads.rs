//! Chat heads: round avatars floating over other programs, as Messenger's on
//! Android, in a column the reader puts anywhere. Each is a small layered window of its own on a thread of its own,
//! so they stay while ZapFast's window is closed to the tray.
//!
//! The thread only draws and reports gestures. Which chats have a head, and
//! what opening one does, is the app's ([`crate::app`]).

use std::path::PathBuf;

/// The most chats with a head at once; a newer one replaces the oldest.
pub const MAX: usize = 5;

/// The floating chat's size, in points.
pub const POPUP: (f32, f32) = (400.0, 600.0);

/// Which chat a head stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub account: String,
    pub chat: String,
}

#[derive(Clone, Debug)]
pub struct Head {
    pub key: Key,
    pub name: String,
    pub picture: Option<PathBuf>,
    pub unread: u32,
    /// The number's colour, where the reader chose one.
    pub color: Option<[u8; 3]>,
    /// The last message, shown in a bubble beside the heads. `None` where
    /// its words must not show.
    pub preview: Option<String>,
    /// Rises with each new message, which shows the bubble again.
    pub sequence: u64,
}

/// What the heads show.
#[derive(Clone, Debug, Default)]
pub struct Model {
    /// Newest first.
    pub heads: Vec<Head>,
    /// The head whose chat is floating.
    pub open: Option<Key>,
    /// Behind the app lock nothing shows.
    pub hidden: bool,
    /// Heads first appear on the left edge: the second window's, so the two
    /// do not sit on each other.
    pub left: bool,
    /// The bar at the top of the screen, when it has something to say.
    pub island: Option<Island>,
    /// Files may be dropped on a head.
    pub drop_files: bool,
    /// The floating chat grows out of its head.
    pub zoom: bool,
    /// Rises each time the window has taken the floating chat's place, which
    /// lets the pane that grew there fade.
    pub floated: u64,
}

/// What the bar at the top of the screen shows.
#[derive(Clone, Debug, Default)]
pub struct Island {
    /// The newest message, shown for a few seconds.
    pub note: Option<Note>,
    /// The voice message playing out of sight.
    pub voice: Option<Voice>,
}

#[derive(Clone, Debug)]
pub struct Note {
    pub key: Key,
    pub name: String,
    pub preview: String,
    /// Rises with each message, which shows the bar again.
    pub sequence: u64,
}

#[derive(Clone, Debug)]
pub struct Voice {
    pub title: String,
    pub playing: bool,
    /// How far it has got, in hundredths.
    pub progress: u8,
}

/// What the reader did to the heads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Float this chat at `rect`: left, top, width and height in pixels.
    Open(Key, [i32; 4]),
    /// Put the floating chat away.
    Close,
    /// The heads were moved: the floating chat follows to `rect`.
    Move([i32; 4]),
    /// Heads dragged onto the cross.
    Dismiss(Vec<Key>),
    /// Float this chat to answer from the top bar.
    Reply(Key, [i32; 4]),
    /// Files dropped on a head: float its chat with them ready.
    Drop(Key, Vec<PathBuf>, [i32; 4]),
    ToggleVoice,
    StopVoice,
}

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::Handle;

#[cfg(not(windows))]
pub struct Handle;

#[cfg(not(windows))]
impl Handle {
    pub fn spawn(_wake: impl Fn() + Send + 'static) -> Option<Self> {
        None
    }

    pub fn show(&self, _model: Model) {}

    pub fn events(&self) -> Vec<Event> {
        Vec::new()
    }
}
