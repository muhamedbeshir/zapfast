//! Saved replies: typing `/name` in the composer offers the saved text.

use egui::{Key, Layout, Sense, Stroke, pos2, vec2};

use crate::app::App;
use crate::model::Action;
use crate::settings::QuickReply;
use crate::theme;
use crate::ui::widgets;

/// What is typed after the slash, while the composer holds only `/name`.
fn query(composer: &str) -> Option<&str> {
    let name = composer.strip_prefix('/')?;
    (!name.contains(char::is_whitespace)).then_some(name)
}

/// The saved replies above the composer. Enter, Tab or a click fills one in;
/// nothing is sent until the reader sends it.
pub(super) fn suggestions(app: &mut App, ui: &mut egui::Ui) {
    let Some(name) = query(&app.composer) else {
        return;
    };
    let matches: Vec<QuickReply> = app
        .settings
        .quick_replies
        .iter()
        .filter(|reply| reply.name.starts_with(name))
        .take(6)
        .cloned()
        .collect();
    if matches.is_empty() {
        return;
    }
    let id = egui::Id::unique("quick-reply-selected");
    let mut selected: usize = ui.data(|data| data.get_temp(id)).unwrap_or(0);
    let take = |ui: &egui::Ui, key| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));
    if take(ui, Key::ArrowDown) {
        selected += 1;
    }
    if take(ui, Key::ArrowUp) {
        selected += matches.len() - 1;
    }
    selected %= matches.len();
    ui.data_mut(|data| data.insert_temp(id, selected));
    let mut picked =
        (take(ui, Key::Enter) || take(ui, Key::Tab)).then(|| matches[selected].text.clone());

    let palette = app.palette;
    widgets::raised(
        ui,
        &palette,
        egui::Frame::new()
            .fill(palette.overlay)
            .stroke(Stroke::new(1.0, palette.outline))
            .corner_radius(14)
            .inner_margin(6),
        |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (index, reply) in matches.iter().enumerate() {
                let (rect, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::click());
                if index == selected {
                    ui.painter()
                        .rect_filled(rect, 8.0, palette.accent.gamma_multiply(0.18));
                } else if response.hovered() {
                    ui.painter().rect_filled(rect, 8.0, palette.surface_hover);
                }
                let label = widgets::line(
                    ui,
                    &format!("/{}", reply.name),
                    theme::medium(13.0),
                    palette.text,
                    rect.width() * 0.3,
                    1,
                );
                label.paint(
                    ui,
                    pos2(rect.left() + 8.0, rect.center().y - label.size().y / 2.0),
                    palette.text,
                );
                let x = rect.left() + 20.0 + label.size().x;
                let text = widgets::line(
                    ui,
                    &reply.text.replace('\n', " "),
                    theme::regular(12.5),
                    palette.secondary,
                    (rect.right() - x - 8.0).max(0.0),
                    1,
                );
                text.paint(
                    ui,
                    pos2(x, rect.center().y - text.size().y / 2.0),
                    palette.secondary,
                );
                if response
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    picked = Some(reply.text.clone());
                }
            }
        },
    );
    ui.add_space(6.0);
    if let Some(text) = picked {
        app.actions.push(Action::InsertQuickReply(text));
    }
}

/// The list in Settings, with a form to add one.
pub(super) fn editor(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    let mut removed = None;
    for (index, reply) in app.settings.quick_replies.iter().enumerate() {
        ui.horizontal(|ui| {
            theme::text(
                ui,
                format!("/{}", reply.name),
                theme::medium(13.5),
                palette.text,
            );
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::pill_button(ui, &palette, &crate::i18n::gettext(locale, "Delete"), false)
                    .clicked()
                {
                    removed = Some(index);
                }
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(reply.text.replace('\n', " ")).color(palette.secondary),
                    )
                    .truncate(),
                );
            });
        });
        ui.add_space(4.0);
    }
    let id = egui::Id::unique("quick-reply-draft");
    let (mut name, mut text): (String, String) =
        ui.data(|data| data.get_temp(id)).unwrap_or_default();
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut name)
                .desired_width(90.0)
                .hint_text(crate::i18n::gettext(locale, "Name")),
        );
        ui.add(
            egui::TextEdit::singleline(&mut text)
                .desired_width((ui.available_width() - 80.0).max(80.0))
                .hint_text(crate::i18n::gettext(locale, "Reply text")),
        );
        let add = theme::pill_button(ui, &palette, &crate::i18n::gettext(locale, "Add"), false);
        let clean = name.trim().trim_start_matches('/').to_owned();
        if add.clicked()
            && !clean.is_empty()
            && !clean.contains(char::is_whitespace)
            && !text.trim().is_empty()
        {
            app.settings
                .quick_replies
                .retain(|reply| reply.name != clean);
            app.settings.quick_replies.push(QuickReply {
                name: clean,
                text: text.trim().to_owned(),
            });
            app.actions.push(Action::SettingsChanged);
            name.clear();
            text.clear();
        }
    });
    ui.add_space(10.0);
    ui.data_mut(|data| data.insert_temp(id, (name, text)));
    if let Some(index) = removed {
        app.settings.quick_replies.remove(index);
        app.actions.push(Action::SettingsChanged);
    }
}

#[cfg(test)]
mod tests {
    use super::query;

    #[test]
    fn only_a_lone_slash_word_asks_for_replies() {
        assert_eq!(query("/"), Some(""));
        assert_eq!(query("/سعر"), Some("سعر"));
        assert_eq!(query("/price now"), None);
        assert_eq!(query("see /price"), None);
    }
}
