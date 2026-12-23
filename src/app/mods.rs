//! The extras under "MOD" that live in the app: messages held back so they can
//! be taken back, and the watch for a shared screen.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::{AccountId, Action, App, ChatId, Command, ComposerMention, Pending};
use crate::model::ReplyTarget;

/// A message waiting out its chance to be taken back.
pub(super) struct Held {
    account: AccountId,
    chat: ChatId,
    commands: Vec<Command>,
    /// What was typed, and the names mentioned in it.
    words: String,
    mentions: Vec<ComposerMention>,
    quoting: Option<ReplyTarget>,
    due: Instant,
}

/// The held message the bar speaks of.
pub(crate) struct HeldSummary {
    pub words: String,
    /// Whole seconds left, at least one.
    pub seconds: u64,
    /// How many messages are waiting.
    pub count: usize,
}

impl App {
    /// Sends `commands` for the open chat, after the wait the reader chose.
    pub(super) fn dispatch_send(
        &mut self,
        chat: ChatId,
        commands: Vec<Command>,
        words: String,
        mentions: Vec<ComposerMention>,
        quoting: Option<ReplyTarget>,
    ) {
        if !self.settings.mods.undo_send {
            for command in commands {
                self.backend.send(command);
            }
            self.follow_outgoing();
            return;
        }
        let wait = Duration::from_secs(u64::from(self.settings.mods.undo_seconds));
        self.held.push(Held {
            account: self.account().id.clone(),
            chat,
            commands,
            words,
            mentions,
            quoting,
            due: Instant::now() + wait,
        });
        self.waker.wake_after(wait);
    }

    pub(crate) fn held_summary(&self) -> Option<HeldSummary> {
        let held = self.held.last()?;
        let left = held.due.saturating_duration_since(Instant::now());
        Some(HeldSummary {
            words: held.words.clone(),
            seconds: left.as_secs_f32().ceil().max(1.0) as u64,
            count: self.held.len(),
        })
    }

    /// Sends what has waited long enough, or everything when `all`.
    pub(super) fn flush_held(&mut self, all: bool) {
        if self.held.is_empty() {
            return;
        }
        let now = Instant::now();
        let (due, waiting): (Vec<Held>, Vec<Held>) = std::mem::take(&mut self.held)
            .into_iter()
            .partition(|held| all || held.due <= now);
        self.held = waiting;
        if let Some(next) = self.held.iter().map(|held| held.due).min() {
            self.waker.wake_after(next.saturating_duration_since(now));
        }
        for held in due {
            let open = held.account == self.account().id
                && self.open_chat.as_deref() == Some(held.chat.as_str());
            // A number unlinked meanwhile takes its messages with it.
            let Some(account) = self
                .accounts
                .iter()
                .find(|account| account.id == held.account)
            else {
                continue;
            };
            for command in held.commands {
                account.backend.send(command);
            }
            if open {
                self.follow_outgoing();
            }
        }
    }

    /// Takes the newest held message back into its chat's composer.
    pub(super) fn undo_send(&mut self, ctx: &egui::Context) {
        let Some(held) = self.held.pop() else {
            return;
        };
        if !self.accounts.iter().any(|known| known.id == held.account) {
            return;
        }
        self.switch_account(&held.account);
        self.apply(Action::OpenChat(held.chat.clone()), ctx);
        if self.open_chat.as_deref() != Some(held.chat.as_str()) {
            return;
        }
        let empty = self.composer.trim().is_empty();
        self.restore_text(&held.chat, held.words);
        if empty {
            self.composer_mentions = held.mentions;
        }
        if held.quoting.is_some() {
            self.reply_to = held.quoting;
        }
        for command in held.commands {
            match command {
                Command::SendFiles {
                    paths, documents, ..
                } => {
                    for path in paths {
                        self.stage(if documents {
                            Pending::Document(path)
                        } else {
                            Pending::File(path)
                        });
                    }
                }
                Command::SendImage {
                    width,
                    height,
                    rgba,
                    ..
                } => {
                    self.stage(Pending::Picture {
                        width: width as usize,
                        height: height as usize,
                        rgba: Arc::new(rgba),
                        texture: None,
                    });
                }
                // Kept as a refused recording is: Send tries it again.
                Command::SendVoice { chat, samples, .. } => {
                    self.unsent_voice = Some((chat, samples));
                }
                _ => {}
            }
        }
        self.focus_composer = true;
    }

    /// Whether names and messages must be hidden now.
    pub(crate) fn veiled(&self) -> bool {
        self.settings.privacy_mode
            || (self.settings.mods.blur_on_share && self.share.sharing.load(Ordering::Relaxed))
    }

    /// Keeps the watcher told what the settings ask for, starting it when
    /// first needed.
    pub(super) fn tick_share_watch(&mut self) {
        let mods = &self.settings.mods;
        let (watch, exclude) = (mods.blur_on_share, mods.hide_from_capture);
        self.share.watch.store(watch, Ordering::Relaxed);
        self.share.exclude.store(exclude, Ordering::Relaxed);
        // Also what wakes a minimized window, so it always runs.
        if !self.share_started {
            self.share_started = true;
            crate::share_watch::start(Arc::clone(&self.share), self.waker.clone());
        }
    }
}
