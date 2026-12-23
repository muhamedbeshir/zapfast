//! System-wide shortcuts: Ctrl+Alt+Z shows or hides the window, and
//! Ctrl+Alt+Space searches the chats. Windows only; elsewhere this does
//! nothing.

use std::sync::{Arc, Mutex};

use crate::backend::Waker;
use crate::single_instance::ControlCommand;

/// Listens for the shortcut on its own thread for as long as the process runs.
/// Another program holding the same keys leaves ZapFast without it.
pub fn start(commands: Arc<Mutex<Vec<ControlCommand>>>, waker: Waker) {
    if cfg!(test) {
        return;
    }
    #[cfg(windows)]
    {
        let spawned = std::thread::Builder::new()
            .name("zapfast-hotkey".to_owned())
            .spawn(move || listen(&commands, &waker));
        if let Err(error) = spawned {
            log::warn!("global shortcut: {error}");
        }
    }
    #[cfg(not(windows))]
    let _ = (commands, waker);
}

#[cfg(windows)]
fn listen(commands: &Mutex<Vec<ControlCommand>>, waker: &Waker) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};

    // SAFETY: a null window posts the hot key to this thread's own queue.
    let registered = unsafe {
        RegisterHotKey(
            std::ptr::null_mut(),
            1,
            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            u32::from(b'Z'),
        )
    };
    if registered == 0 {
        log::warn!("global shortcut: Ctrl+Alt+Z is taken by another program");
    }
    // SAFETY: as above.
    let switch = unsafe {
        RegisterHotKey(
            std::ptr::null_mut(),
            2,
            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            // VK_SPACE
            0x20,
        )
    };
    if switch == 0 {
        log::warn!("global shortcut: Ctrl+Alt+Space is taken by another program");
    }
    // SAFETY: `MSG` is plain data that `GetMessageW` fills in.
    let mut message: MSG = unsafe { std::mem::zeroed() };
    // SAFETY: `message` outlives the call, and a null window takes this
    // thread's messages. 0 and -1 end the loop.
    while unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) } > 0 {
        if message.message == WM_HOTKEY {
            commands
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(if message.wParam == 2 {
                    ControlCommand::QuickSwitch
                } else {
                    ControlCommand::Toggle
                });
            waker.wake();
            crate::share_watch::nudge();
        }
    }
}
