//! Watches, on a thread of its own, for the screen being shared, and keeps
//! ZapFast's windows out of screen captures where the reader asked for that.
//! Windows only; elsewhere nothing is ever seen.
//!
//! Windows offers no notice of a share starting. Two signs are read: the
//! capture consent records, where an app using the system's capture API has a
//! start with no stop while it runs (Discord, browsers), and the control bars
//! that meeting programs put up while sharing.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::backend::Waker;

#[derive(Default)]
pub struct Flags {
    /// The reader wants the screen watched.
    pub watch: AtomicBool,
    /// The reader wants ZapFast left out of captures.
    pub exclude: AtomicBool,
    /// The screen is being shared now.
    pub sharing: AtomicBool,
}

/// Starts the watcher for as long as the process runs.
pub fn start(flags: Arc<Flags>, waker: Waker) {
    if cfg!(test) {
        return;
    }
    #[cfg(windows)]
    {
        let spawned = std::thread::Builder::new()
            .name("zapfast-share-watch".to_owned())
            .spawn(move || windows::run(&flags, &waker));
        if let Err(error) = spawned {
            log::warn!("screen share watch: {error}");
        }
    }
    #[cfg(not(windows))]
    let _ = (flags.sharing.load(Ordering::Relaxed), waker);
}

/// Wakes a minimized window so it takes a pass.
///
/// A repaint asked for while the window is minimized can be lost: a redraw
/// due at the moment it was minimized runs the logic alone, after which egui
/// takes later requests as already served. A pointer message outside the
/// window reaches the event loop whatever egui believes.
pub fn nudge() {
    #[cfg(windows)]
    windows::nudge();
}

/// Whether a window's title or class is a meeting program's sharing bar.
#[cfg_attr(not(windows), allow(dead_code))]
fn sharing_bar(title: &str, class: &str) -> bool {
    let title = title.to_lowercase();
    class == "ZPFloatToolbarClass"
        || [
            "is sharing your screen",
            "is sharing a window",
            "screen sharing toolbar",
            "screen sharing meeting controls",
            "sharing control bar",
        ]
        .iter()
        .any(|sign| title.contains(sign))
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HWND, LPARAM};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_QWORD, RegCloseKey, RegEnumKeyExW,
        RegGetValueW, RegOpenKeyExW,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowDisplayAffinity, GetWindowTextW,
        GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostMessageW,
        SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_MOUSEMOVE,
    };

    const STORE: &str =
        r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore";
    /// Programs whose captures are a screenshot, not a share.
    const IGNORED: [&str; 3] = ["screensketch", "svchost", "zapfast"];

    pub fn run(flags: &Flags, waker: &Waker) {
        let mut excluded = false;
        loop {
            let watch = flags.watch.load(Ordering::Relaxed);
            let sharing = watch && (capturing() || bar_shown());
            if flags.sharing.swap(sharing, Ordering::Relaxed) != sharing {
                waker.wake();
            }
            let exclude = flags.exclude.load(Ordering::Relaxed);
            // Also run once after it is turned off, to show the windows again.
            if exclude || excluded {
                apply(exclude);
                excluded = exclude;
            }
            // For what nothing else announces: a held message coming due,
            // a new message, a reminder.
            nudge();
            std::thread::sleep(Duration::from_millis(1200));
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn capturing() -> bool {
        [
            "graphicsCaptureProgrammatic",
            "graphicsCaptureWithoutBorder",
        ]
        .iter()
        .any(|kind| {
            let path = format!(r"{STORE}\{kind}");
            in_use(&path) || in_use(&format!(r"{path}\NonPackaged"))
        })
    }

    /// Whether any program listed under `path` started capturing and has not
    /// stopped.
    fn in_use(path: &str) -> bool {
        let path = wide(path);
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: a terminated path and somewhere to put the key.
        if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_READ, &mut key) }
            != ERROR_SUCCESS
        {
            return false;
        }
        let mut found = false;
        for index in 0.. {
            let mut name = [0u16; 512];
            let mut length = name.len() as u32;
            // SAFETY: the name buffer and its length, and no other outputs.
            let status = unsafe {
                RegEnumKeyExW(
                    key,
                    index,
                    name.as_mut_ptr(),
                    &mut length,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if status != ERROR_SUCCESS {
                break;
            }
            let lower = String::from_utf16_lossy(&name[..length as usize]).to_lowercase();
            if IGNORED.iter().any(|ignored| lower.contains(ignored)) {
                continue;
            }
            let read = |value: &str| {
                let value = wide(value);
                let mut data = 0u64;
                let mut size = 8u32;
                // SAFETY: the subkey's terminated name and eight bytes.
                let status = unsafe {
                    RegGetValueW(
                        key,
                        name.as_ptr(),
                        value.as_ptr(),
                        RRF_RT_REG_QWORD,
                        std::ptr::null_mut(),
                        (&raw mut data).cast(),
                        &mut size,
                    )
                };
                (status == ERROR_SUCCESS).then_some(data)
            };
            if read("LastUsedTimeStop") == Some(0)
                && read("LastUsedTimeStart").is_some_and(|start| start > 0)
            {
                found = true;
                break;
            }
        }
        // SAFETY: opened above.
        unsafe { RegCloseKey(key) };
        found
    }

    unsafe extern "system" fn look(hwnd: HWND, found: LPARAM) -> i32 {
        let mut title = [0u16; 256];
        let mut class = [0u16; 128];
        // SAFETY: each buffer with its length; `found` is the bool below.
        unsafe {
            if IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            let t = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32).max(0) as usize;
            let c = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
            if sharing_bar(
                &String::from_utf16_lossy(&title[..t]),
                &String::from_utf16_lossy(&class[..c]),
            ) {
                *(found as *mut bool) = true;
                return 0;
            }
        }
        1
    }

    fn bar_shown() -> bool {
        let mut found = false;
        // SAFETY: the callback writes only to `found`, which outlives the call.
        unsafe { EnumWindows(Some(look), (&raw mut found) as LPARAM) };
        found
    }

    unsafe extern "system" fn mark(hwnd: HWND, affinity: LPARAM) -> i32 {
        let mut process = 0;
        // SAFETY: a window being enumerated and somewhere for each answer.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut process);
            if process == GetCurrentProcessId() {
                let mut now = 0;
                if GetWindowDisplayAffinity(hwnd, &mut now) != 0 && now != affinity as u32 {
                    SetWindowDisplayAffinity(hwnd, affinity as u32);
                }
            }
        }
        1
    }

    unsafe extern "system" fn poke(hwnd: HWND, point: LPARAM) -> i32 {
        let mut process = 0;
        // SAFETY: a window being enumerated and somewhere for its owner; the
        // message carries only numbers.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut process);
            if process == GetCurrentProcessId() && IsIconic(hwnd) != 0 {
                PostMessageW(hwnd, WM_MOUSEMOVE, 0, point);
            }
        }
        1
    }

    pub fn nudge() {
        // The position has to change to be noticed.
        static TURN: AtomicBool = AtomicBool::new(false);
        let at: i16 = if TURN.fetch_xor(true, Ordering::Relaxed) {
            -1
        } else {
            -2
        };
        let word = u32::from(at as u16);
        // SAFETY: the callback reads only its argument.
        unsafe { EnumWindows(Some(poke), (word | (word << 16)) as LPARAM) };
    }

    fn apply(exclude: bool) {
        let affinity = if exclude {
            WDA_EXCLUDEFROMCAPTURE
        } else {
            WDA_NONE
        };
        // SAFETY: the callback reads only its argument.
        unsafe { EnumWindows(Some(mark), affinity as LPARAM) };
    }
}

#[cfg(test)]
mod tests {
    use super::sharing_bar;

    #[test]
    fn meeting_bars_are_recognised() {
        assert!(sharing_bar(
            "meet.google.com is sharing your screen.",
            "Chrome_WidgetWin_1"
        ));
        assert!(sharing_bar("", "ZPFloatToolbarClass"));
        assert!(!sharing_bar("Sharing a recipe - Notepad", "Notepad"));
    }
}
