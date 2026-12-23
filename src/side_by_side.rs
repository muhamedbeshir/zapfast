//! A second ZapFast window beside this one, so two numbers are on screen at
//! once. It is a copy of the program with its own `second` profile, linked as
//! a device of its own.

use std::sync::atomic::{AtomicBool, Ordering};

use egui::{ViewportCommand, pos2, vec2};

/// The profile the second window keeps its files under.
pub const PROFILE: &str = "second";

/// Whether this copy is the second window.
static SECONDARY: AtomicBool = AtomicBool::new(false);

pub fn set_secondary() {
    SECONDARY.store(true, Ordering::Relaxed);
}

pub fn is_secondary() -> bool {
    SECONDARY.load(Ordering::Relaxed)
}

/// Starts the second window on the right half of the screen. A copy already
/// running is brought forward instead.
pub fn open() -> std::io::Result<()> {
    std::process::Command::new(std::env::current_exe()?)
        .args(["--profile", PROFILE])
        .spawn()
        .map(drop)
}

/// Room kept under a snapped window for its title bar and the taskbar.
const BELOW: f32 = 88.0;

/// Moves this window to one half of the screen. `false` until the screen's
/// size is known.
pub fn snap(ctx: &egui::Context, right: bool) -> bool {
    let Some(screen) = ctx.input(|input| input.viewport().monitor_size) else {
        return false;
    };
    let half = screen.x / 2.0;
    ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos2(
        if right { half } else { 0.0 },
        0.0,
    )));
    ctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(half, screen.y - BELOW)));
    true
}
