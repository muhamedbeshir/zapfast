//! "Remind me" about a message: a desktop notification at a later time.
//! Reminders are kept in the settings, so they survive a restart; one that
//! came due while ZapFast was closed is shown when it next starts.

use std::time::Duration;

use super::App;
use crate::model::ChatId;
use crate::settings::Reminder;

/// How often the clock thread wakes the app while reminders are waiting.
const CLOCK: Duration = Duration::from_secs(30);

impl App {
    pub(super) fn add_reminder(&mut self, chat: ChatId, message: String, seconds: i64) {
        let account = self.account().id.clone();
        self.settings
            .reminders
            .retain(|r| !(r.account == account && r.chat == chat && r.message == message));
        self.settings.reminders.push(Reminder {
            account,
            chat,
            message,
            at: crate::util::now() + seconds,
        });
        self.settings_dirty = true;
        self.toast(crate::i18n::gettext(self.locale, "Reminder set").into_owned());
    }

    pub(super) fn tick_reminders(&mut self) {
        if self.settings.reminders.is_empty() {
            return;
        }
        self.start_reminder_clock();
        let now = crate::util::now();
        let (due, waiting): (Vec<Reminder>, Vec<Reminder>) =
            std::mem::take(&mut self.settings.reminders)
                .into_iter()
                .partition(|reminder| reminder.at <= now);
        self.settings.reminders = waiting;
        for reminder in due {
            self.settings_dirty = true;
            self.show_reminder(reminder);
        }
    }

    fn start_reminder_clock(&mut self) {
        if self.reminder_clock || cfg!(test) {
            return;
        }
        let waker = self.waker.clone();
        self.reminder_clock = std::thread::Builder::new()
            .name("zapfast-reminders".to_owned())
            .spawn(move || {
                loop {
                    std::thread::sleep(CLOCK);
                    waker.wake();
                }
            })
            .is_ok();
    }

    fn show_reminder(&mut self, reminder: Reminder) {
        // Privacy mode and the app lock keep the chat's name off the desktop.
        let named = !self.app_lock.is_locked()
            && !self.settings.privacy_mode
            && reminder.account == self.account().id;
        let title = named
            .then(|| self.chat(&reminder.chat).map(|chat| self.chat_title(chat)))
            .flatten()
            .unwrap_or_else(|| "ZapFast".to_owned());
        let body = crate::i18n::gettext(self.locale, "Reminder about a message").into_owned();
        self.toast(format!("{title}: {body}"));
        let waker = self.waker.clone();
        self.notifications.show(
            self.locale,
            title,
            body,
            None,
            crate::settings::NotificationSound::System,
            crate::notify::NotificationTarget {
                account: reminder.account,
                chat: reminder.chat,
                message: Some(reminder.message),
            },
            std::sync::Arc::clone(&self.notification_opens),
            move || waker.wake(),
            false,
            false,
        );
    }
}
