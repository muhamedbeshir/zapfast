//! What the floating chat a head opens asks of its window that egui cannot
//! say: an exact place in screen pixels, rounded corners, and whether a press
//! has landed outside it. Windows only, as the heads are.

#[cfg(windows)]
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};

/// Puts the window at `rect`: left, top, width and height in screen pixels.
/// egui's own commands go through points, whose size changes with the zoom
/// and the monitor, which left the floating chat hanging off the screen.
pub fn place(window: isize, rect: [i32; 4]) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            HWND_TOPMOST, SWP_NOACTIVATE, SetWindowPos,
        };
        let [x, y, width, height] = rect;
        // SAFETY: the window's own handle, on the thread that made it.
        unsafe {
            SetWindowPos(
                window as HWND,
                HWND_TOPMOST,
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE,
            );
        }
    }
    #[cfg(not(windows))]
    let _ = (window, rect);
}

/// Makes the window a bare card with round corners, or an ordinary window
/// again. Cheap to call every frame.
pub fn card(window: isize, on: bool) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Graphics::Dwm::{
            DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DEFAULT, DWMWCP_ROUND, DwmSetWindowAttribute,
        };
        let corners = if on { DWMWCP_ROUND } else { DWMWCP_DEFAULT };
        // SAFETY: the window's own handle and a value of the stated size.
        unsafe {
            DwmSetWindowAttribute(
                window as HWND,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                (&raw const corners).cast(),
                size_of_val(&corners) as u32,
            );
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GWL_STYLE, GetWindowLongPtrW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
            SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, WS_MAXIMIZEBOX, WS_MINIMIZEBOX,
            WS_SYSMENU,
        };
        // Where the frame reaches into the window, as under the glass theme,
        // DWM draws these buttons behind the chat even without a title bar.
        // winit writes the style back whenever it changes the window.
        let buttons = (WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX) as isize;
        // SAFETY: the window's own handle, on the thread that made it.
        unsafe {
            let style = GetWindowLongPtrW(window as HWND, GWL_STYLE);
            let wanted = if on {
                style & !buttons
            } else {
                style | buttons
            };
            if wanted != style {
                SetWindowLongPtrW(window as HWND, GWL_STYLE, wanted);
                SetWindowPos(
                    window as HWND,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        }
    }
    #[cfg(not(windows))]
    let _ = (window, on);
}

/// Where the reader's attention went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Away {
    /// Another program has the keyboard but a button is still down: it may be
    /// a file being dragged in.
    Held,
    /// Let go outside the window.
    Outside,
    /// Let go over the window, or the keyboard is still ours.
    No,
}

/// Whether another program was pressed, outside the window.
pub fn away(window: isize) -> Away {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::GetCurrentProcessId;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetCursorPos, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId,
        };
        // SAFETY: plain queries with somewhere for each answer.
        unsafe {
            let mut process = 0;
            GetWindowThreadProcessId(GetForegroundWindow(), &mut process);
            // Our own file picker and dialogs are not somewhere else.
            if process == GetCurrentProcessId() {
                return Away::No;
            }
            if [VK_LBUTTON, VK_RBUTTON]
                .iter()
                .any(|&button| GetAsyncKeyState(i32::from(button)) < 0)
            {
                return Away::Held;
            }
            let mut at = POINT { x: 0, y: 0 };
            let mut rect: RECT = std::mem::zeroed();
            GetCursorPos(&mut at);
            GetWindowRect(window as HWND, &mut rect);
            if at.x >= rect.left && at.x < rect.right && at.y >= rect.top && at.y < rect.bottom {
                return Away::No;
            }
        }
        Away::Outside
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        Away::No
    }
}
