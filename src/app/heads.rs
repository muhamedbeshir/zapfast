//! Which chats have a floating head ([`crate::heads`]), and floating the
//! window as the chat a head opens.

use super::{Action, App};
use crate::audio::State;
use crate::heads::{Event, Head, Island, Key, MAX, Model, Note, Voice};
use crate::popup_window::Away;

/// The window floating under the heads.
#[derive(Clone, Copy, Debug)]
pub(super) struct Popup {
    /// Left, top, width and height in pixels, until the window takes them.
    pending: Option<[i32; 4]>,
    /// The window was closed to the tray before a head was pressed.
    was_hidden: bool,
    /// The window was minimized or behind other programs then.
    was_behind: bool,
    /// The window is made ready one pass and placed exactly the next.
    ready: bool,
    /// The floating chat has had the keyboard, so losing it means something.
    focused: bool,
}

#[derive(Default)]
pub(super) struct Heads {
    handle: Option<crate::heads::Handle>,
    /// Newest first.
    list: Vec<Head>,
    open: Option<Key>,
    popup: Option<Popup>,
    sequence: u64,
    shown: String,
    /// The newest message, for the bar at the top of the screen.
    note: Option<Note>,
    /// Rises each time the window has taken its floating place.
    floated: u64,
}

impl Heads {
    /// Whether the window is floating as a head's chat.
    pub(super) fn floating(&self) -> bool {
        self.popup.is_some()
    }
}

impl App {
    /// Gives a chat a head, or brings its head to the front. `preview` is the
    /// message that arrived, or `None` when the reader asked for the head.
    pub(crate) fn push_head(&mut self, chat_id: &str, preview: Option<String>) {
        let heads_on = self.settings.chat_heads;
        if !heads_on && !self.settings.mods.island || self.app_lock.is_locked() {
            return;
        }
        let Some(chat) = self.chat(chat_id) else {
            return;
        };
        if chat.locked {
            return;
        }
        let (name, unread) = (self.chat_title(chat), chat.unread);
        let picture = self.avatar(chat_id).or_else(|| self.cached_avatar(chat_id));
        let account = self.account();
        let color = crate::theme::account_color(&account.settings)
            .map(|color| [color.r(), color.g(), color.b()]);
        let key = Key {
            account: account.id.to_string(),
            chat: chat_id.to_owned(),
        };
        let preview = preview.filter(|_| self.settings.notification_content && !self.veiled());
        if self.settings.mods.island
            && let Some(preview) = &preview
        {
            self.heads.sequence += 1;
            self.heads.note = Some(Note {
                key: key.clone(),
                name: name.clone(),
                preview: preview.clone(),
                sequence: self.heads.sequence,
            });
        }
        if !heads_on {
            return;
        }
        let heads = &mut self.heads;
        let sequence = if preview.is_some() {
            heads.sequence += 1;
            heads.sequence
        } else {
            0
        };
        heads.list.retain(|head| head.key != key);
        heads.list.insert(
            0,
            Head {
                key,
                name,
                picture,
                unread,
                color,
                preview,
                sequence,
            },
        );
        heads.list.truncate(MAX);
    }

    /// Follows what the reader did to the heads, and what changed under them.
    pub(super) fn tick_heads(&mut self, ctx: &egui::Context) {
        if !self.settings.chat_heads {
            self.heads.list.clear();
        }
        let events = self
            .heads
            .handle
            .as_ref()
            .map(crate::heads::Handle::events)
            .unwrap_or_default();
        for event in events {
            match event {
                Event::Open(key, rect) => self.open_head(key, rect),
                Event::Close => self.close_head(ctx),
                Event::Move(rect) => {
                    if let Some(popup) = self.heads.popup.as_mut() {
                        popup.pending = Some(rect);
                        popup.ready = false;
                        ctx.request_repaint();
                    }
                }
                Event::Reply(key, rect) => {
                    self.heads.note = None;
                    self.open_head(key, rect);
                    // Answering from the top bar fans no heads out.
                    if self.heads.list.is_empty() {
                        self.heads.open = None;
                    }
                }
                Event::Drop(key, paths, rect) => {
                    self.open_head(key.clone(), rect);
                    if self.heads.open == Some(key) {
                        self.actions.push(Action::SendFiles(paths));
                    }
                }
                Event::ToggleVoice => self.actions.push(Action::ToggleVoice),
                Event::StopVoice => self.actions.push(Action::StopVoice),
                Event::Dismiss(keys) => {
                    self.heads.list.retain(|head| !keys.contains(&head.key));
                    if self
                        .heads
                        .open
                        .as_ref()
                        .is_some_and(|key| keys.contains(key))
                    {
                        self.close_head(ctx);
                    }
                }
            }
        }
        self.show_heads();
    }

    fn open_head(&mut self, key: Key, rect: [i32; 4]) {
        if self.app_lock.is_locked() {
            return;
        }
        let Some(account) = self
            .accounts
            .iter()
            .find(|account| account.id.to_string() == key.account)
            .map(|account| account.id.clone())
        else {
            return;
        };
        self.switch_account(&account);
        if let Some(head) = self.heads.list.iter_mut().find(|head| head.key == key) {
            head.unread = 0;
        }
        // Pressing from head to head keeps how the window was at first.
        let (was_hidden, was_behind, focused) = self
            .heads
            .popup
            .map_or((self.window_hidden, !self.has_focus, false), |popup| {
                (popup.was_hidden, popup.was_behind, popup.focused)
            });
        self.heads.popup = Some(Popup {
            pending: Some(rect),
            was_hidden,
            was_behind,
            ready: false,
            focused,
        });
        self.actions.push(Action::OpenChat(key.chat.clone()));
        self.actions.push(Action::ShowWindow);
        self.heads.open = Some(key);
    }

    fn close_head(&mut self, ctx: &egui::Context) {
        self.heads.open = None;
        let Some(popup) = self.heads.popup.take() else {
            return;
        };
        if self.window_hidden {
            // Still on its way: it is not wanted any more.
            self.wants_show = false;
            return;
        }
        self.unfloat(ctx);
        if popup.was_hidden {
            if self.keeps_running_on_close() {
                self.hide_intent = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            }
        }
    }

    /// Run in every pass of an open window: floats it where the head asked,
    /// and keeps a close of the floating chat from closing the whole window.
    /// Returns whether it took a close request.
    pub(super) fn float_for_head(&mut self, ctx: &egui::Context) -> bool {
        let Some(popup) = self.heads.popup else {
            return false;
        };
        if !popup.was_hidden
            && !self.quit_requested
            && ctx.input(|input| input.viewport().close_requested())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_head(ctx);
            return true;
        }
        let Some(rect) = popup.pending else {
            self.close_on_press_outside(ctx);
            return false;
        };
        // A window just made has not said where it is yet.
        let (inner, outer) =
            ctx.input(|input| (input.viewport().inner_rect, input.viewport().outer_rect));
        if inner.is_none() || outer.is_none() {
            ctx.request_repaint();
            return false;
        }
        use egui::ViewportCommand as Cmd;
        let scale = ctx.pixels_per_point();
        let size = egui::vec2(rect[2] as f32, rect[3] as f32) / scale;
        if !popup.ready {
            // A card with no title bar, free to be smaller than the window
            // otherwise may.
            ctx.send_viewport_cmd(Cmd::Decorations(false));
            ctx.send_viewport_cmd(Cmd::MinInnerSize(egui::vec2(200.0, 200.0)));
            self.float_window(ctx, None, size);
        }
        match self.native_window {
            Some(window) => {
                crate::popup_window::card(window, true);
                crate::popup_window::place(window, rect);
            }
            None => ctx.send_viewport_cmd(Cmd::OuterPosition(
                egui::pos2(rect[0] as f32, rect[1] as f32) / scale,
            )),
        }
        if let Some(popup) = self.heads.popup.as_mut() {
            if popup.ready {
                popup.pending = None;
                self.heads.floated += 1;
                ctx.send_viewport_cmd(Cmd::Focus);
            } else {
                // Placed once more after the commands above have landed.
                popup.ready = true;
            }
        }
        ctx.request_repaint();
        false
    }

    /// Puts the floating chat away when something else is pressed, as
    /// Messenger's does.
    fn close_on_press_outside(&mut self, ctx: &egui::Context) {
        let Some(window) = self.native_window else {
            return;
        };
        // The style comes back when the window changes, as on a theme change.
        if self.heads.popup.is_some() {
            crate::popup_window::card(window, true);
        }
        let focused = ctx.input(|input| input.viewport().focused) == Some(true);
        let Some(popup) = self.heads.popup.as_mut() else {
            return;
        };
        if focused {
            popup.focused = true;
            return;
        }
        if !popup.focused {
            return;
        }
        match crate::popup_window::away(window) {
            Away::Held => ctx.request_repaint_after(std::time::Duration::from_millis(40)),
            Away::No => popup.focused = false,
            Away::Outside => {
                let behind = popup.was_behind && !popup.was_hidden;
                self.close_head(ctx);
                // It was not in the way before the head was pressed.
                if behind {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
                ctx.request_repaint();
            }
        }
    }

    /// The window is gone, and whatever floated with it.
    pub(super) fn head_window_gone(&mut self) {
        self.heads.open = None;
        self.heads.popup = None;
    }

    /// The reader put the window back to its full size themselves.
    pub(super) fn head_popup_dismissed(&mut self) {
        self.heads.open = None;
        self.heads.popup = None;
    }

    /// What the bar at the top of the screen says: nothing while ZapFast is
    /// itself in front.
    fn island(&self) -> Option<Island> {
        if !self.settings.mods.island || self.app_lock.is_locked() {
            return None;
        }
        let away = self.window_hidden || !self.has_focus;
        let voice = self.player.current().filter(|_| away).map(|message| {
            let status = self.player.status(message);
            let title = match &self.voice_clip_chat {
                Some(chat) if !self.veiled() => self.voice_chat_title(chat),
                _ => crate::i18n::gettext(self.locale, "Voice message").into_owned(),
            };
            let progress = if status.total.is_zero() {
                0.0
            } else {
                status.position.as_secs_f32() / status.total.as_secs_f32()
            };
            Voice {
                title,
                playing: status.state == State::Playing,
                // In steps of two, so it is not drawn for nothing.
                progress: (progress.clamp(0.0, 1.0) * 50.0) as u8 * 2,
            }
        });
        let note = self.heads.note.clone().filter(|_| away);
        (note.is_some() || voice.is_some()).then_some(Island { note, voice })
    }

    fn show_heads(&mut self) {
        let veiled = self.veiled();
        let accounts = &self.accounts;
        self.heads.list.retain_mut(|head| {
            let chat = accounts
                .iter()
                .find(|account| account.id.to_string() == head.key.account)
                .and_then(|account| account.chats.iter().find(|chat| chat.id == head.key.chat));
            match chat {
                Some(chat) if !chat.locked => {
                    head.unread = chat.unread;
                    if veiled {
                        head.preview = None;
                    }
                    true
                }
                _ => false,
            }
        });
        // Nothing of an earlier message is kept once it must not show.
        // A message seen in the window itself is not announced again later.
        let seen = !self.window_hidden && self.has_focus;
        if veiled || seen || !self.settings.mods.island {
            self.heads.note = None;
        }
        let model = Model {
            island: self.island(),
            drop_files: self.settings.mods.drop_on_head,
            zoom: self.settings.mods.head_zoom,
            floated: self.heads.floated,
            heads: self.heads.list.clone(),
            open: self.heads.open.clone(),
            hidden: self.app_lock.is_locked(),
            left: crate::side_by_side::is_secondary(),
        };
        let stamp = format!("{model:?}");
        if stamp == self.heads.shown {
            return;
        }
        if self.heads.handle.is_none() {
            // Nothing to show: no thread. Tests draw no windows.
            if model.heads.is_empty() && model.island.is_none() || cfg!(test) {
                return;
            }
            let waker = self.waker.clone();
            self.heads.handle = crate::heads::Handle::spawn(move || waker.wake());
        }
        if let Some(handle) = &self.heads.handle {
            handle.show(model);
            self.heads.shown = stamp;
        }
    }
}
