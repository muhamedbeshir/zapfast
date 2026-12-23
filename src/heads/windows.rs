//! The Windows heads: per-pixel-alpha layered windows, drawn with tiny-skia,
//! their words with GDI, which shapes and orders Arabic itself.

use std::collections::HashMap;
use std::os::windows::ffi::OsStringExt;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use resvg::tiny_skia::{
    Color, FillRule, FilterQuality, GradientStop, LinearGradient, Paint, PathBuilder, Pattern,
    Pixmap, PixmapMut, Point, SpreadMode, Stroke, Transform,
};
use windows_sys::Win32::Foundation::{HWND, POINT, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::{Event, Head, Key, MAX, Model, Note, POPUP};

/// Sizes in points.
const HEAD: f32 = 60.0;
/// Room around a head for its shadow and badge.
const PAD: f32 = 9.0;
const GAP: f32 = 10.0;
const EDGE: f32 = 6.0;
const BUBBLE: (f32, f32) = (260.0, 62.0);
const TARGET: f32 = 66.0;
/// How long a message's bubble stays.
const PREVIEW_FOR: Duration = Duration::from_secs(5);
/// How far the pointer moves, in points, before a press becomes a drag.
const SLOP: f32 = 5.0;
const FRAME_MS: u32 = 15;
const TIMER: usize = 1;
const WM_MODEL: u32 = WM_APP + 1;

pub struct Handle {
    model: Arc<Mutex<Model>>,
    events: Arc<Mutex<Vec<Event>>>,
    thread: u32,
}

impl Handle {
    /// Starts the heads' thread. `wake` is called when an event is waiting.
    pub fn spawn(wake: impl Fn() + Send + 'static) -> Option<Self> {
        let model = Arc::new(Mutex::new(Model::default()));
        let events = Arc::new(Mutex::new(Vec::new()));
        let (ready, started) = mpsc::channel();
        let shared = (Arc::clone(&model), Arc::clone(&events));
        std::thread::Builder::new()
            .name("chat-heads".into())
            .spawn(move || run(shared.0, shared.1, Box::new(wake), ready))
            .ok()?;
        Some(Self {
            model,
            events,
            thread: started.recv().ok()?,
        })
    }

    pub fn show(&self, model: Model) {
        *self.model.lock().unwrap_or_else(|p| p.into_inner()) = model;
        // SAFETY: a posted message with no pointers, to our own thread.
        unsafe { PostThreadMessageW(self.thread, WM_MODEL, 0, 0) };
    }

    pub fn events(&self) -> Vec<Event> {
        std::mem::take(&mut self.events.lock().unwrap_or_else(|p| p.into_inner()))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: as above; the loop ends and its windows go with the thread.
        unsafe { PostThreadMessageW(self.thread, WM_QUIT, 0, 0) };
    }
}

/// A position that eases towards where it belongs, in pixels.
#[derive(Clone, Copy, Default)]
struct Spring {
    at: (f32, f32),
    to: (f32, f32),
}

impl Spring {
    /// Goes `part` of the way there.
    fn step(&mut self, part: f32) -> bool {
        let (dx, dy) = (self.to.0 - self.at.0, self.to.1 - self.at.1);
        if dx.abs() < 1.0 && dy.abs() < 1.0 {
            let moved = self.at != self.to;
            self.at = self.to;
            return moved;
        }
        self.at.0 += dx * part;
        self.at.1 += dy * part;
        true
    }

    fn pixel(&self) -> (i32, i32) {
        (self.at.0.round() as i32, self.at.1.round() as i32)
    }
}

struct Press {
    /// The head pressed, or `None` for the message bubble. By its chat, since
    /// a message arriving reorders the column under the pointer.
    key: Option<Key>,
    from: (i32, i32),
    /// From the head's window corner to the pointer.
    grip: (f32, f32),
    dragging: bool,
}

struct Heads {
    scale: f32,
    model: Model,
    /// One window per head slot, then the message bubble and the cross.
    windows: [HWND; MAX],
    bubble: HWND,
    target: HWND,
    island: HWND,
    /// Until when the top bar shows a message.
    note_until: Option<Instant>,
    noted: u64,
    /// The pane that grows into the floating chat, which clicks go through.
    ghost: HWND,
    zoom: Option<Zoom>,
    springs: [Spring; MAX],
    shown: [bool; MAX],
    /// What each slot was last drawn from, so it is drawn again only when it
    /// changes.
    drawn: [String; MAX],
    pictures: HashMap<std::path::PathBuf, Option<Pixmap>>,
    /// The top head's window corner, wherever the reader left the column.
    anchor: Option<(f32, f32)>,
    /// When the springs last moved.
    stepped: Instant,
    /// What the message bubble and the top bar were last drawn from.
    bubble_drawn: String,
    island_drawn: String,
    press: Option<Press>,
    over_target: bool,
    preview_until: Option<Instant>,
    previewed: u64,
    events: Arc<Mutex<Vec<Event>>>,
    wake: Box<dyn Fn()>,
}

/// How long the pane takes to grow, and then to fade.
const GROW: Duration = Duration::from_millis(190);
const FADE: Duration = Duration::from_millis(170);
/// The top bar's size, in points.
const ISLAND: (f32, f32) = (380.0, 54.0);
const ISLAND_BUTTON: f32 = 40.0;

/// The pane standing in for the floating chat while its window gets there.
struct Zoom {
    from: [f32; 4],
    to: [i32; 4],
    start: Instant,
    /// The model's count when it began; a higher one says the window is there.
    floated: u64,
    /// When the window arrived, which starts the fade.
    arrived: Option<Instant>,
    /// Fully grown and painted, waiting.
    waiting: bool,
}

/// The longest the pane waits for a window that never says it arrived.
const PATIENCE: Duration = Duration::from_millis(1500);

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

unsafe fn window(class: &[u16]) -> HWND {
    // SAFETY: a registered class and null parent, menu and data.
    unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.as_ptr(),
            std::ptr::null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        )
    }
}

fn run(
    model: Arc<Mutex<Model>>,
    events: Arc<Mutex<Vec<Event>>>,
    wake: Box<dyn Fn()>,
    ready: mpsc::Sender<u32>,
) {
    let class = wide("ZapFastChatHead");
    // SAFETY: the window class lives for the process, its procedure is the
    // system's default, and every handle below belongs to this thread.
    unsafe {
        let definition = WNDCLASSW {
            lpfnWndProc: Some(DefWindowProcW),
            hInstance: GetModuleHandleW(std::ptr::null()),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_HAND),
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&definition);
        let mut heads = Heads {
            scale: (GetDpiForSystem() as f32 / 96.0).max(1.0),
            model: Model::default(),
            windows: std::array::from_fn(|_| window(&class)),
            bubble: window(&class),
            target: window(&class),
            island: window(&class),
            note_until: None,
            noted: 0,
            ghost: window(&class),
            zoom: None,
            springs: [Spring::default(); MAX],
            shown: [false; MAX],
            drawn: Default::default(),
            pictures: HashMap::new(),
            anchor: None,
            stepped: Instant::now(),
            bubble_drawn: String::new(),
            island_drawn: String::new(),
            press: None,
            over_target: false,
            preview_until: None,
            previewed: 0,
            events,
            wake,
        };
        // The growing pane never takes a click.
        let style = GetWindowLongW(heads.ghost, GWL_EXSTYLE);
        SetWindowLongW(heads.ghost, GWL_EXSTYLE, style | WS_EX_TRANSPARENT as i32);
        // Makes the thread's message queue before anything is posted to it.
        let mut message: MSG = std::mem::zeroed();
        PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
        let _ = ready.send(GetCurrentThreadId());
        let mut timing = false;
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
            match message.message {
                WM_MODEL if message.hwnd.is_null() => {
                    let next = model.lock().unwrap_or_else(|p| p.into_inner()).clone();
                    heads.take(next);
                }
                WM_LBUTTONDOWN => heads.press(message.hwnd),
                WM_MOUSEMOVE => heads.moved(message.wParam),
                WM_LBUTTONUP if message.hwnd == heads.island => heads.island_click(),
                WM_LBUTTONUP => heads.release(),
                WM_DROPFILES => heads.dropped(message.hwnd, message.wParam as HDROP),
                WM_TIMER => heads.tick(),
                _ => {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            // The timer runs only while something moves or waits.
            let busy = heads.busy();
            if busy != timing {
                timing = busy;
                if busy {
                    heads.stepped = Instant::now();
                    SetTimer(heads.bubble, TIMER, FRAME_MS, None);
                } else {
                    KillTimer(heads.bubble, TIMER);
                }
            }
        }
        for hwnd in
            heads
                .windows
                .into_iter()
                .chain([heads.bubble, heads.target, heads.island, heads.ghost])
        {
            DestroyWindow(hwnd);
        }
    }
}

fn cursor() -> (i32, i32) {
    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: a plain out parameter.
    unsafe { GetCursorPos(&mut point) };
    (point.x, point.y)
}

/// The work area of the monitor nearest `at`.
fn work_area(at: (i32, i32)) -> RECT {
    // SAFETY: a plain point and an out structure of the size it declares.
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: at.0, y: at.1 }, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(monitor, &mut info);
        info.rcWork
    }
}

impl Heads {
    fn px(&self, points: f32) -> f32 {
        points * self.scale
    }

    fn canvas(&self) -> i32 {
        self.px(HEAD + 2.0 * PAD).round() as i32
    }

    fn visible(&self) -> usize {
        if self.model.hidden {
            0
        } else {
            self.model.heads.len().min(MAX)
        }
    }

    /// How far apart the heads of the column sit.
    fn step(&self) -> f32 {
        self.px(HEAD + GAP)
    }

    /// The work area of the monitor the column is on.
    fn area(&self) -> RECT {
        let half = self.canvas() / 2;
        work_area(
            self.anchor
                .map_or((0, 0), |(x, y)| (x as i32 + half, y as i32 + half)),
        )
    }

    /// `at`, kept where the whole column shows.
    fn within(&self, at: (f32, f32), area: RECT) -> (f32, f32) {
        let size = self.canvas() as f32;
        // The window's margin may reach past the edge; the circle may not.
        let slack = self.px(PAD - EDGE);
        let column = size + self.step() * self.visible().saturating_sub(1) as f32;
        let low = (area.left as f32 - slack, area.top as f32 - slack);
        let high = (
            area.right as f32 - size + slack,
            area.bottom as f32 - column + slack,
        );
        (
            at.0.clamp(low.0, high.0.max(low.0)),
            at.1.clamp(low.1, high.1.max(low.1)),
        )
    }

    /// Where the column stands: where the reader left it, or else near an edge.
    fn stand(&self) -> (f32, f32) {
        let area = self.area();
        let at = self.anchor.unwrap_or_else(|| {
            let x = if self.model.left {
                area.left
            } else {
                area.right
            };
            let y = area.top as f32 + (area.bottom - area.top) as f32 * 0.28;
            (x as f32, y)
        });
        self.within(at, area)
    }

    /// Whether the column is on the right half of its screen, so that what
    /// opens beside it opens to its left.
    fn on_right(&self) -> bool {
        let area = self.area();
        self.stand().0 + self.canvas() as f32 / 2.0 > (area.left + area.right) as f32 / 2.0
    }

    fn open_index(&self) -> Option<usize> {
        let open = self.model.open.as_ref()?;
        self.model.heads.iter().position(|head| &head.key == open)
    }

    /// Where the floating chat goes: beside the column, whole on the screen.
    fn popup(&self) -> [i32; 4] {
        let area = self.area();
        let (gap, side) = (self.px(GAP), self.px(HEAD));
        let (left, top) = (area.left as f32 + gap, area.top as f32 + gap);
        let (right, bottom) = (area.right as f32 - gap, area.bottom as f32 - gap);
        let (x, y) = self.stand();
        let (near, far) = (x + self.px(PAD), x + self.px(PAD) + side);
        let width = self.px(POPUP.0).min(right - left);
        let height = self.px(POPUP.1).min(bottom - top);
        let beside = if self.on_right() {
            near - gap - width
        } else {
            far + gap
        };
        let x = beside.min(right - width).max(left);
        let y = (y + self.px(PAD)).min(bottom - height).max(top);
        [x as i32, y as i32, width as i32, height as i32]
    }

    /// Where each head's window belongs: one under the other.
    fn rest(&self, index: usize) -> (f32, f32) {
        let (x, y) = self.stand();
        (x, y + self.step() * index as f32)
    }

    fn settle(&mut self) {
        for index in 0..self.visible() {
            self.springs[index].to = self.rest(index);
        }
    }

    fn take(&mut self, model: Model) {
        let newest = model
            .heads
            .iter()
            .map(|head| head.sequence)
            .max()
            .unwrap_or(0);
        let arrived = newest > self.previewed;
        self.previewed = self.previewed.max(newest);
        // A head already on screen glides to its new slot.
        let before: Vec<(Key, Spring)> = self
            .model
            .heads
            .iter()
            .zip(self.springs)
            .zip(self.shown)
            .filter(|(_, shown)| *shown)
            .map(|((head, spring), _)| (head.key.clone(), spring))
            .collect();
        self.model = model;
        // A head gone from under the pointer ends the drag.
        let lost = self
            .press
            .as_ref()
            .and_then(|press| press.key.as_ref())
            .is_some_and(|key| !self.model.heads.iter().any(|head| &head.key == key));
        if lost {
            self.press = None;
            // SAFETY: releases this thread's capture.
            unsafe {
                ReleaseCapture();
                ShowWindow(self.target, SW_HIDE);
            }
        }
        if let Some(note) = self
            .model
            .island
            .as_ref()
            .and_then(|island| island.note.as_ref())
            && note.sequence > self.noted
        {
            self.noted = note.sequence;
            self.note_until = Some(Instant::now() + PREVIEW_FOR);
        }
        for hwnd in self.windows {
            // SAFETY: our own windows.
            unsafe { DragAcceptFiles(hwnd, i32::from(self.model.drop_files)) };
        }
        let on_right = self.on_right();
        for index in 0..self.visible() {
            let to = self.rest(index);
            let known = before
                .iter()
                .find(|(key, _)| *key == self.model.heads[index].key);
            self.springs[index] = match known {
                Some((_, spring)) => Spring { at: spring.at, to },
                // A new one slides in from its side.
                None => {
                    let off = self.px(HEAD) * if on_right { 1.0 } else { -1.0 };
                    Spring {
                        at: (to.0 + off, to.1),
                        to,
                    }
                }
            };
        }
        if arrived && self.model.open.is_none() {
            self.preview_until = Some(Instant::now() + PREVIEW_FOR);
        }
        if self.model.open.is_some() {
            self.preview_until = None;
        }
        self.draw_all();
        self.place();
        self.draw_bubble();
        self.draw_island();
    }

    fn draw_all(&mut self) {
        for index in 0..self.visible() {
            let head = &self.model.heads[index];
            let open = self.open_index() == Some(index);
            let stamp = format!(
                "{}|{}|{}|{:?}|{}|{open}|{:?}",
                head.key.account, head.key.chat, head.name, head.picture, head.unread, head.color,
            );
            if self.drawn[index] != stamp {
                let head = head.clone();
                if let Some(pixmap) = self.head_picture(&head, head.unread, open) {
                    let (x, y) = self.springs[index].pixel();
                    paint(self.windows[index], &pixmap, x, y);
                    self.drawn[index] = stamp;
                }
            }
        }
    }

    /// Moves, shows and hides the head windows.
    fn place(&mut self) {
        let visible = self.visible();
        // SAFETY: our own windows, on their thread. Moved in one batch, the
        // column travels as one.
        unsafe {
            let mut batch = BeginDeferWindowPos(MAX as i32);
            // The newest is drawn over the others.
            for index in (0..visible).rev() {
                let (x, y) = self.springs[index].pixel();
                if !batch.is_null() {
                    batch = DeferWindowPos(
                        batch,
                        self.windows[index],
                        HWND_TOPMOST,
                        x,
                        y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
            }
            if !batch.is_null() {
                EndDeferWindowPos(batch);
            }
            for index in 0..MAX {
                let show = index < visible;
                if show != self.shown[index] {
                    ShowWindow(
                        self.windows[index],
                        if show { SW_SHOWNOACTIVATE } else { SW_HIDE },
                    );
                    self.shown[index] = show;
                }
            }
        }
    }

    fn press(&mut self, hwnd: HWND) {
        let at = cursor();
        let index = self.windows.iter().position(|window| *window == hwnd);
        if index.is_none() && hwnd != self.bubble {
            return;
        }
        let key = index.and_then(|index| Some(self.model.heads.get(index)?.key.clone()));
        let grip = index.map_or((0.0, 0.0), |index| {
            let spring = self.springs[index];
            (at.0 as f32 - spring.at.0, at.1 as f32 - spring.at.1)
        });
        self.press = Some(Press {
            key,
            from: at,
            grip,
            dragging: false,
        });
        // SAFETY: our own window; capture ends on release.
        unsafe { SetCapture(hwnd) };
    }

    /// The slot of the head being held.
    fn held(&self) -> Option<usize> {
        let key = self.press.as_ref()?.key.as_ref()?;
        self.model
            .heads
            .iter()
            .take(self.visible())
            .position(|head| &head.key == key)
    }

    fn moved(&mut self, buttons: usize) {
        if self.press.is_none() {
            return;
        }
        // The release went elsewhere: nothing follows a button that is up.
        // MK_LBUTTON.
        if buttons & 1 == 0 {
            self.release();
            return;
        }
        let slop = self.px(SLOP);
        let at = cursor();
        let Some(index) = self.held() else {
            return;
        };
        let Some(press) = self.press.as_mut() else {
            return;
        };
        if !press.dragging {
            let far = ((at.0 - press.from.0) as f32).hypot((at.1 - press.from.1) as f32);
            if far < slop {
                return;
            }
            press.dragging = true;
            self.preview_until = None;
            self.draw_bubble();
            self.draw_target(false);
            self.stepped = Instant::now();
        }
        let Some(press) = self.press.as_ref() else {
            return;
        };
        let to = (at.0 as f32 - press.grip.0, at.1 as f32 - press.grip.1);
        let top = (to.0, to.1 - self.step() * index as f32);
        // The column goes anywhere on the screen the pointer is on.
        self.anchor = Some(self.within(top, work_area(at)));
        self.settle();
        // The head held stays under the pointer; the others trail after it.
        self.springs[index] = Spring { at: to, to };
        let over = self.on_target(at);
        if over != self.over_target {
            self.draw_target(over);
        }
        self.place();
    }

    /// The cross's centre: low in the middle of the screen.
    fn target_centre(&self) -> (i32, i32) {
        let area = work_area(cursor());
        (
            (area.left + area.right) / 2,
            area.bottom - self.px(TARGET + 20.0) as i32,
        )
    }

    fn on_target(&self, at: (i32, i32)) -> bool {
        let centre = self.target_centre();
        ((at.0 - centre.0) as f32).hypot((at.1 - centre.1) as f32) < self.px(TARGET * 1.2)
    }

    fn release(&mut self) {
        let index = self.held();
        let Some(press) = self.press.take() else {
            return;
        };
        // SAFETY: releases this thread's capture.
        unsafe {
            ReleaseCapture();
            ShowWindow(self.target, SW_HIDE);
        }
        self.over_target = false;
        let at = cursor();
        if press.key.is_none() {
            // A click on the message bubble opens its chat.
            self.preview_until = None;
            self.draw_bubble();
            if let Some(head) = self.model.heads.first() {
                let key = head.key.clone();
                self.open(key);
            }
            return;
        }
        let Some(index) = index else {
            return;
        };
        let key = self.model.heads[index].key.clone();
        if press.dragging {
            if self.on_target(at) {
                self.send(Event::Dismiss(vec![key]));
                return;
            }
            self.settle();
            if self.model.open.is_some() {
                self.send(Event::Move(self.popup()));
            }
            return;
        }
        if self.model.open.as_ref() == Some(&key) {
            self.model.open = None;
            self.stop_zoom();
            self.send(Event::Close);
            self.draw_all();
        } else {
            self.open(key);
        }
    }

    /// Asks for `key`'s chat beside the column.
    fn open(&mut self, key: Key) {
        let rect = self.popup();
        let from = self
            .model
            .heads
            .iter()
            .position(|head| head.key == key)
            .map(|index| self.springs[index].at);
        self.model.open = Some(key.clone());
        self.preview_until = None;
        // Asked for at once: the pane grows while the window gets ready.
        self.send(Event::Open(key, rect));
        if let Some((x, y)) = from.filter(|_| self.model.zoom) {
            let (pad, side) = (self.px(PAD), self.px(HEAD));
            self.zoom_from([x + pad, y + pad, side, side], rect);
        }
        self.draw_all();
        self.draw_bubble();
    }

    fn zoom_from(&mut self, from: [f32; 4], to: [i32; 4]) {
        self.zoom = Some(Zoom {
            from,
            to,
            start: Instant::now(),
            floated: self.model.floated,
            arrived: None,
            waiting: false,
        });
        self.draw_zoom();
    }

    fn stop_zoom(&mut self) {
        self.zoom = None;
        // SAFETY: our own window.
        unsafe { ShowWindow(self.ghost, SW_HIDE) };
    }

    /// One frame of the growing pane.
    fn draw_zoom(&mut self) {
        let floated = self.model.floated;
        let Some(zoom) = &mut self.zoom else {
            return;
        };
        let age = zoom.start.elapsed();
        if zoom.arrived.is_none() && (floated > zoom.floated || age >= PATIENCE) {
            zoom.arrived = Some(Instant::now());
        }
        let t = (age.as_secs_f32() / GROW.as_secs_f32()).min(1.0);
        let grown = t >= 1.0;
        // It fades once it has both grown and been overtaken by the window.
        let fading = zoom
            .arrived
            .filter(|_| grown)
            .map(|at| at.elapsed().min(age.saturating_sub(GROW)));
        if grown && fading.is_none() && zoom.waiting {
            return;
        }
        zoom.waiting = grown && fading.is_none();
        let (from, to) = (zoom.from, zoom.to);
        // Quick out of the head, settling gently.
        let ease = 1.0 - (1.0 - t).powi(3);
        let mix = |from: f32, to: i32| from + (to as f32 - from) * ease;
        let [x, y, w, h] = [0, 1, 2, 3].map(|i| mix(from[i], to[i]));
        let fade = fading.map_or(0.0, |gone| {
            (gone.as_secs_f32() / FADE.as_secs_f32()).min(1.0)
        });
        let radius = (from[2] / 2.0) * (1.0 - ease) + self.px(14.0) * ease;
        let (width, height) = (w.max(2.0) as u32, h.max(2.0) as u32);
        if fade >= 1.0 {
            self.stop_zoom();
            return;
        }
        if let Some(mut pixmap) = Pixmap::new(width, height)
            && let Some(path) = rounded(
                1.0,
                1.0,
                width as f32 - 2.0,
                height as f32 - 2.0,
                radius.min(width.min(height) as f32 / 2.0 - 1.0),
            )
        {
            let alpha = |a: f32| (a * (1.0 - fade)) as u8;
            let mut paint = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            paint.set_color_rgba8(0x14, 0x15, 0x1a, alpha(245.0));
            pixmap.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
            paint.set_color_rgba8(255, 255, 255, alpha(70.0));
            let stroke = Stroke {
                width: 1.3 * self.scale,
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            self::paint(self.ghost, &pixmap, x as i32, y as i32);
        }
        // SAFETY: our own window. Raised over the window it stands in for.
        unsafe {
            SetWindowPos(
                self.ghost,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    /// Files let go over a head.
    fn dropped(&mut self, hwnd: HWND, drop: HDROP) {
        let mut paths = Vec::new();
        // SAFETY: the handle came with the message and is released once; each
        // name is read into a buffer of the length the system gave.
        unsafe {
            let count = DragQueryFileW(drop, u32::MAX, std::ptr::null_mut(), 0);
            for file in 0..count {
                let length = DragQueryFileW(drop, file, std::ptr::null_mut(), 0);
                let mut name = vec![0u16; length as usize + 1];
                DragQueryFileW(drop, file, name.as_mut_ptr(), length + 1);
                name.truncate(length as usize);
                let path = std::path::PathBuf::from(std::ffi::OsString::from_wide(&name));
                if path.is_file() {
                    paths.push(path);
                }
            }
            DragFinish(drop);
        }
        let index = self.windows.iter().position(|window| *window == hwnd);
        let Some(head) = index.and_then(|index| self.model.heads.get(index)) else {
            return;
        };
        if paths.is_empty() || !self.model.drop_files {
            return;
        }
        let key = head.key.clone();
        let rect = self.popup();
        self.model.open = Some(key.clone());
        self.preview_until = None;
        self.send(Event::Drop(key, paths, rect));
        self.draw_all();
        self.draw_bubble();
    }

    /// The top bar's window corner and size, in pixels.
    fn island_rect(&self) -> [i32; 4] {
        let area = work_area((0, 0));
        let (w, h) = (self.px(ISLAND.0), self.px(ISLAND.1));
        [
            ((area.left + area.right) as f32 / 2.0 - w / 2.0) as i32,
            area.top + self.px(8.0) as i32,
            w as i32,
            h as i32,
        ]
    }

    /// The message the bar is showing, which goes before a voice playing.
    fn note(&self) -> Option<&Note> {
        self.note_until?;
        self.model.island.as_ref()?.note.as_ref()
    }

    fn draw_island(&mut self) {
        let island = self.model.island.clone().filter(|_| !self.model.hidden);
        let note = self.note().cloned().filter(|_| !self.model.hidden);
        let voice = island.and_then(|island| island.voice);
        if note.is_none() && voice.is_none() {
            self.island_drawn.clear();
            // SAFETY: our own window.
            unsafe { ShowWindow(self.island, SW_HIDE) };
            return;
        }
        let stamp = format!("{note:?}|{voice:?}");
        if stamp == self.island_drawn {
            return;
        }
        self.island_drawn = stamp;
        let [x, y, width, height] = self.island_rect();
        let (w, h) = (width as f32, height as f32);
        let pad = self.px(PAD);
        let Some(mut pixmap) = Pixmap::new((w + pad * 2.0) as u32, (h + pad * 2.0) as u32) else {
            return;
        };
        glass_panel(&mut pixmap, pad, pad, w, h, h / 2.0, self.scale);
        let inset = self.px(22.0);
        let line = |top: f32, tall: f32, width: f32| {
            [
                (pad + inset) as i32,
                (pad + top) as i32,
                width as i32,
                tall as i32,
            ]
        };
        if let Some(note) = note {
            let room = w - inset * 2.0;
            text(
                &mut pixmap,
                &note.name,
                line(self.px(6.0), self.px(21.0), room),
                self.px(13.5),
                true,
                false,
                [255, 255, 255],
            );
            text(
                &mut pixmap,
                &note.preview.replace(['\n', '\r'], " "),
                line(self.px(27.0), self.px(20.0), room),
                self.px(12.5),
                false,
                false,
                [0xc4, 0xc4, 0xcc],
            );
        } else if let Some(voice) = voice {
            let button = self.px(ISLAND_BUTTON);
            let room = w - inset * 2.0 - button * 2.0;
            text(
                &mut pixmap,
                &voice.title,
                line(self.px(8.0), self.px(24.0), room),
                self.px(13.5),
                true,
                false,
                [255, 255, 255],
            );
            let track = self.px(3.0);
            let top = pad + self.px(38.0);
            for (length, alpha) in [(room, 50), (room * f32::from(voice.progress) / 100.0, 235)] {
                if let Some(path) = rounded(pad + inset, top, length.max(track), track, track / 2.0)
                {
                    let mut paint = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    paint.set_color_rgba8(255, 255, 255, alpha);
                    pixmap.fill_path(
                        &path,
                        &paint,
                        FillRule::Winding,
                        Transform::identity(),
                        None,
                    );
                }
            }
            self.island_buttons(&mut pixmap, voice.playing);
        }
        paint(self.island, &pixmap, x - pad as i32, y - pad as i32);
        // SAFETY: our own window.
        unsafe { ShowWindow(self.island, SW_SHOWNOACTIVATE) };
    }

    /// Play or pause, and stop, at the bar's right end.
    fn island_buttons(&self, pixmap: &mut Pixmap, playing: bool) {
        let pad = self.px(PAD);
        let (w, h) = (self.px(ISLAND.0), self.px(ISLAND.1));
        let button = self.px(ISLAND_BUTTON);
        let y = pad + h / 2.0;
        let stop = pad + w - self.px(8.0) - button / 2.0;
        let play = stop - button;
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.set_color_rgba8(255, 255, 255, 255);
        let r = self.px(7.0);
        let mut shape = PathBuilder::new();
        if playing {
            for left in [play - r * 0.75, play + r * 0.2] {
                if let Some(bar) = resvg::tiny_skia::Rect::from_xywh(left, y - r, r * 0.55, r * 2.0)
                {
                    shape.push_rect(bar);
                }
            }
        } else {
            shape.move_to(play - r * 0.6, y - r);
            shape.line_to(play + r, y);
            shape.line_to(play - r * 0.6, y + r);
            shape.close();
        }
        if let Some(path) = shape.finish() {
            pixmap.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        let arm = self.px(5.5);
        let mut cross = PathBuilder::new();
        cross.move_to(stop - arm, y - arm);
        cross.line_to(stop + arm, y + arm);
        cross.move_to(stop + arm, y - arm);
        cross.line_to(stop - arm, y + arm);
        if let Some(path) = cross.finish() {
            let stroke = Stroke {
                width: self.px(2.2),
                line_cap: resvg::tiny_skia::LineCap::Round,
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    }

    /// A message opens its chat under the bar; a voice has its two buttons.
    fn island_click(&mut self) {
        let [x, y, width, height] = self.island_rect();
        if let Some(note) = self.note() {
            let key = note.key.clone();
            let popup_width = self.px(POPUP.0) as i32;
            let area = work_area((0, 0));
            let top = y + height + self.px(8.0) as i32;
            let rect = [
                x + (width - popup_width) / 2,
                top,
                popup_width,
                (self.px(POPUP.1) as i32).min(area.bottom - top - self.px(GAP) as i32),
            ];
            self.note_until = None;
            self.draw_island();
            self.send(Event::Reply(key, rect));
            if self.model.zoom {
                let from = [x as f32, y as f32, width as f32, height as f32];
                self.zoom_from(from, rect);
            }
            return;
        }
        let right = x + width - self.px(8.0) as i32;
        let button = self.px(ISLAND_BUTTON) as i32;
        let at = cursor().0;
        if at >= right - button {
            self.send(Event::StopVoice);
        } else if at >= right - button * 2 {
            self.send(Event::ToggleVoice);
        }
    }

    fn send(&self, event: Event) {
        self.events
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(event);
        (self.wake)();
        crate::share_watch::nudge();
    }

    fn busy(&self) -> bool {
        self.preview_until.is_some()
            || self.note_until.is_some()
            || self.zoom.is_some()
            || (0..self.visible()).any(|index| self.springs[index].at != self.springs[index].to)
    }

    fn tick(&mut self) {
        // By the time passed, so a late timer does not slow the motion.
        let passed = self.stepped.elapsed().as_secs_f32().min(0.05);
        self.stepped = Instant::now();
        let held = self
            .press
            .as_ref()
            .filter(|press| press.dragging)
            .and_then(|_| self.held());
        let mut moved = false;
        for index in 0..self.visible() {
            if held != Some(index) {
                // Each one further from the head held trails a little more.
                let trail = held.map_or(0, |held| held.abs_diff(index)) as f32;
                let rate = (24.0 - trail * 3.0).max(10.0);
                moved |= self.springs[index].step(1.0 - (-rate * passed).exp());
            }
        }
        if moved {
            self.place();
        }
        self.draw_zoom();
        if self.note_until.is_some_and(|until| Instant::now() >= until) {
            self.note_until = None;
            self.draw_island();
        }
        if self
            .preview_until
            .is_some_and(|until| Instant::now() >= until)
        {
            self.preview_until = None;
            self.draw_bubble();
        }
    }

    fn picture(&mut self, path: &std::path::Path) -> Option<Pixmap> {
        self.pictures
            .entry(path.to_owned())
            .or_insert_with(|| load(path))
            .clone()
    }

    fn head_picture(&mut self, head: &Head, badge: u32, open: bool) -> Option<Pixmap> {
        let size = self.canvas() as u32;
        let mut pixmap = Pixmap::new(size, size)?;
        let centre = size as f32 / 2.0;
        let radius = self.px(HEAD) / 2.0;
        shadow(
            &mut pixmap,
            centre,
            centre + self.px(2.5),
            radius,
            self.px(PAD - 2.0),
        );
        let picture = head.picture.as_deref().and_then(|path| self.picture(path));
        let circle = PathBuilder::from_circle(centre, centre, radius)?;
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        if let Some(picture) = &picture {
            let scale = radius * 2.0 / picture.width().min(picture.height()) as f32;
            paint.shader = Pattern::new(
                picture.as_ref(),
                SpreadMode::Pad,
                FilterQuality::Bicubic,
                1.0,
                Transform::from_row(scale, 0.0, 0.0, scale, centre - radius, centre - radius),
            );
            pixmap.fill_path(
                &circle,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        } else {
            let [r, g, b] = head.color.unwrap_or([0x2f, 0x6f, 0xed]);
            paint.set_color_rgba8(r, g, b, 255);
            pixmap.fill_path(
                &circle,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
            let letter: String = head.name.trim().chars().take(1).collect();
            let square = [(centre - radius) as i32, (centre - radius) as i32];
            let side = (radius * 2.0) as i32;
            text(
                &mut pixmap,
                &letter,
                [square[0], square[1], side, side],
                self.px(26.0),
                true,
                true,
                [255, 255, 255],
            );
        }
        glass_rim(&mut pixmap, centre, centre, radius, self.scale);
        if head.color.is_some() || open {
            let [r, g, b] = head.color.unwrap_or([255, 255, 255]);
            ring(
                &mut pixmap,
                centre,
                centre,
                radius + self.px(1.2),
                self.px(2.4),
                Color::from_rgba8(r, g, b, 255),
            );
        }
        if badge > 0 {
            let r = self.px(11.0);
            let (x, y) = (centre + radius * 0.72, centre - radius * 0.72);
            disc(
                &mut pixmap,
                x,
                y,
                r + self.px(1.5),
                Color::from_rgba8(0, 0, 0, 255),
            );
            disc(
                &mut pixmap,
                x,
                y,
                r,
                Color::from_rgba8(0xff, 0x3b, 0x30, 255),
            );
            let count = if badge > 99 {
                "99+".to_owned()
            } else {
                badge.to_string()
            };
            text(
                &mut pixmap,
                &count,
                [
                    (x - r) as i32,
                    (y - r) as i32,
                    (r * 2.0) as i32,
                    (r * 2.0) as i32,
                ],
                self.px(if badge > 99 { 9.0 } else { 12.0 }),
                true,
                true,
                [255, 255, 255],
            );
        }
        Some(pixmap)
    }

    /// The newest message beside the folded stack, or nothing.
    fn draw_bubble(&mut self) {
        let head = self
            .model
            .heads
            .first()
            .filter(|_| self.preview_until.is_some() && self.visible() > 0);
        let Some((head, preview)) = head.and_then(|head| Some((head, head.preview.as_ref()?)))
        else {
            self.preview_until = None;
            self.bubble_drawn.clear();
            // SAFETY: our own window.
            unsafe { ShowWindow(self.bubble, SW_HIDE) };
            return;
        };
        let (on_right, at) = (self.on_right(), self.rest(0));
        let stamp = format!("{}|{preview}|{on_right}|{at:?}", head.name);
        if stamp == self.bubble_drawn {
            return;
        }
        let (w, h) = (self.px(BUBBLE.0), self.px(BUBBLE.1));
        let pad = self.px(PAD);
        let Some(mut pixmap) = Pixmap::new((w + pad * 2.0) as u32, (h + pad * 2.0) as u32) else {
            return;
        };
        glass_panel(&mut pixmap, pad, pad, w, h, self.px(20.0), self.scale);
        let inset = self.px(16.0);
        let line = |y: f32, height: f32| {
            [
                (pad + inset) as i32,
                (pad + y) as i32,
                (w - inset * 2.0) as i32,
                height as i32,
            ]
        };
        text(
            &mut pixmap,
            &head.name,
            line(self.px(9.0), self.px(22.0)),
            self.px(14.5),
            true,
            false,
            [255, 255, 255],
        );
        let preview = preview.replace(['\n', '\r'], " ");
        text(
            &mut pixmap,
            &preview,
            line(self.px(32.0), self.px(21.0)),
            self.px(13.5),
            false,
            false,
            [0xc4, 0xc4, 0xcc],
        );
        let size = self.canvas() as f32;
        let x = if on_right {
            at.0 - w - pad * 2.0 + pad
        } else {
            at.0 + size - pad
        };
        let y = at.1 + (size - (h + pad * 2.0)) / 2.0;
        paint(self.bubble, &pixmap, x as i32, y as i32);
        // SAFETY: our own window.
        unsafe { ShowWindow(self.bubble, SW_SHOWNOACTIVATE) };
        self.bubble_drawn = stamp;
    }

    fn draw_target(&mut self, over: bool) {
        self.over_target = over;
        let radius = self.px(TARGET / 2.0) * if over { 1.22 } else { 1.0 };
        let size = (self.px(TARGET * 1.3 + PAD * 2.0)) as u32;
        let Some(mut pixmap) = Pixmap::new(size, size) else {
            return;
        };
        let c = size as f32 / 2.0;
        shadow(&mut pixmap, c, c + self.px(3.0), radius, self.px(PAD));
        let fill = if over {
            Color::from_rgba8(0xff, 0x3b, 0x30, 235)
        } else {
            Color::from_rgba8(0x26, 0x26, 0x2c, 225)
        };
        disc(&mut pixmap, c, c, radius, fill);
        glass_rim(&mut pixmap, c, c, radius, self.scale);
        let arm = self.px(10.0);
        let mut path = PathBuilder::new();
        path.move_to(c - arm, c - arm);
        path.line_to(c + arm, c + arm);
        path.move_to(c + arm, c - arm);
        path.line_to(c - arm, c + arm);
        if let Some(path) = path.finish() {
            let mut paint = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            paint.set_color_rgba8(255, 255, 255, 255);
            let stroke = Stroke {
                width: self.px(3.0),
                line_cap: resvg::tiny_skia::LineCap::Round,
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
        let centre = self.target_centre();
        paint(
            self.target,
            &pixmap,
            centre.0 - size as i32 / 2,
            centre.1 - size as i32 / 2,
        );
        // SAFETY: our own window.
        unsafe { ShowWindow(self.target, SW_SHOWNOACTIVATE) };
    }
}

/// A picture file, decoded and premultiplied.
fn load(path: &std::path::Path) -> Option<Pixmap> {
    let picture = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?
        .thumbnail(256, 256)
        .to_rgba8();
    let mut pixmap = Pixmap::new(picture.width(), picture.height())?;
    for (to, from) in pixmap.pixels_mut().iter_mut().zip(picture.pixels()) {
        let [r, g, b, a] = from.0;
        *to = resvg::tiny_skia::ColorU8::from_rgba(r, g, b, a).premultiply();
    }
    Some(pixmap)
}

fn disc(pixmap: &mut Pixmap, x: f32, y: f32, radius: f32, color: Color) {
    if let Some(path) = PathBuilder::from_circle(x, y, radius) {
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.set_color(color);
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

fn ring(pixmap: &mut Pixmap, x: f32, y: f32, radius: f32, width: f32, color: Color) {
    if let Some(path) = PathBuilder::from_circle(x, y, radius) {
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.set_color(color);
        let stroke = Stroke {
            width,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

/// A soft drop shadow: faint discs stepping out from the shape.
fn shadow(pixmap: &mut Pixmap, x: f32, y: f32, radius: f32, spread: f32) {
    let steps = 8;
    for step in (0..steps).rev() {
        let out = spread * step as f32 / steps as f32;
        disc(pixmap, x, y, radius + out, Color::from_rgba8(0, 0, 0, 14));
    }
}

/// The light a glass edge catches: bright at the top left, a trace at the
/// bottom right, nothing between.
fn rim_paint<'a>(top: (f32, f32), bottom: (f32, f32)) -> Option<Paint<'a>> {
    let white = |alpha| Color::from_rgba8(255, 255, 255, alpha);
    Some(Paint {
        anti_alias: true,
        shader: LinearGradient::new(
            Point::from_xy(top.0, top.1),
            Point::from_xy(bottom.0, bottom.1),
            vec![
                GradientStop::new(0.0, white(190)),
                GradientStop::new(0.35, white(35)),
                GradientStop::new(0.65, white(12)),
                GradientStop::new(1.0, white(105)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        )?,
        ..Paint::default()
    })
}

fn glass_rim(pixmap: &mut Pixmap, x: f32, y: f32, radius: f32, scale: f32) {
    let width = 1.5 * scale;
    let path = PathBuilder::from_circle(x, y, radius - width / 2.0);
    let paint = rim_paint(
        (x - radius * 0.7, y - radius),
        (x + radius * 0.7, y + radius),
    );
    if let (Some(path), Some(paint)) = (path, paint) {
        let stroke = Stroke {
            width,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn rounded(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<resvg::tiny_skia::Path> {
    // A cubic's handle for a quarter circle.
    let k = r * 0.552_284_8;
    let mut path = PathBuilder::new();
    path.move_to(x + r, y);
    path.line_to(x + w - r, y);
    path.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    path.line_to(x + w, y + h - r);
    path.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    path.line_to(x + r, y + h);
    path.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    path.line_to(x, y + r);
    path.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    path.close();
    path.finish()
}

fn glass_panel(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, scale: f32) {
    for step in (0..7).rev() {
        let out = step as f32 * scale;
        if let Some(path) = rounded(
            x - out,
            y - out + 3.0 * scale,
            w + out * 2.0,
            h + out * 2.0,
            r + out,
        ) {
            let mut paint = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            paint.set_color_rgba8(0, 0, 0, 12);
            pixmap.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }
    let Some(path) = rounded(x, y, w, h, r) else {
        return;
    };
    // Cleared first, so the shadow does not darken the panel itself.
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color_rgba8(0x1c, 0x1d, 0x24, 240);
    paint.blend_mode = resvg::tiny_skia::BlendMode::Source;
    pixmap.fill_path(
        &path,
        &paint,
        FillRule::Winding,
        Transform::identity(),
        None,
    );
    if let Some(paint) = rim_paint((x, y), (x + h, y + h)) {
        let stroke = Stroke {
            width: 1.3 * scale,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

/// A screen-compatible bitmap of `width` by `height`, top row first, and the
/// context it is selected into.
struct Bitmap {
    context: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bytes: *mut u8,
    length: usize,
}

impl Bitmap {
    fn new(width: i32, height: i32) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }
        // SAFETY: a 32-bit top-down section of the stated size; its bytes
        // live until the bitmap is deleted in `drop`.
        unsafe {
            let context = CreateCompatibleDC(std::ptr::null_mut());
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = width;
            info.bmiHeader.biHeight = -height;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            let mut bytes = std::ptr::null_mut();
            let bitmap = CreateDIBSection(
                context,
                &info,
                DIB_RGB_COLORS,
                &mut bytes,
                std::ptr::null_mut(),
                0,
            );
            if bitmap.is_null() || bytes.is_null() {
                DeleteDC(context);
                return None;
            }
            let old = SelectObject(context, bitmap);
            Some(Self {
                context,
                bitmap,
                old,
                bytes: bytes.cast(),
                length: width as usize * height as usize * 4,
            })
        }
    }

    fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: the section's own memory, of exactly this length.
        unsafe { std::slice::from_raw_parts_mut(self.bytes, self.length) }
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        // SAFETY: handles made in `new`, released once.
        unsafe {
            SelectObject(self.context, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.context);
        }
    }
}

/// Puts `pixmap` on the layered window `hwnd` at `x`, `y`.
fn paint(hwnd: HWND, pixmap: &Pixmap, x: i32, y: i32) {
    let (width, height) = (pixmap.width() as i32, pixmap.height() as i32);
    let Some(mut bitmap) = Bitmap::new(width, height) else {
        return;
    };
    for (to, from) in bitmap
        .bytes()
        .chunks_exact_mut(4)
        .zip(pixmap.data().chunks_exact(4))
    {
        to.copy_from_slice(&[from[2], from[1], from[0], from[3]]);
    }
    let position = POINT { x, y };
    let size = SIZE {
        cx: width,
        cy: height,
    };
    let origin = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    // SAFETY: a layered window of this thread and a premultiplied BGRA
    // section of the stated size.
    unsafe {
        UpdateLayeredWindow(
            hwnd,
            std::ptr::null_mut(),
            &position,
            &size,
            bitmap.context,
            &origin,
            0,
            &blend,
            ULW_ALPHA,
        );
    }
}

/// Writes one line into `rect` (left, top, width, height). GDI draws white on
/// black, which is read back as how much of each pixel the letters cover.
fn text(
    pixmap: &mut Pixmap,
    words: &str,
    rect: [i32; 4],
    size: f32,
    bold: bool,
    centred: bool,
    color: [u8; 3],
) {
    let [left, top, width, height] = rect;
    let Some(mut bitmap) = Bitmap::new(width, height) else {
        return;
    };
    let rtl = words
        .chars()
        .find(|c| c.is_alphabetic())
        .is_some_and(|c| matches!(c, '\u{0590}'..='\u{08FF}' | '\u{FB1D}'..='\u{FEFF}'));
    let face = wide("Segoe UI");
    let encoded = wide(words);
    // SAFETY: the font is selected into this context only, and deleted after;
    // the string is terminated and its length passed.
    unsafe {
        let font = CreateFontW(
            -(size.round() as i32),
            0,
            0,
            0,
            if bold { 600 } else { 400 },
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            ANTIALIASED_QUALITY as u32,
            0,
            face.as_ptr(),
        );
        let old = SelectObject(bitmap.context, font);
        SetBkMode(bitmap.context, TRANSPARENT as _);
        SetTextColor(bitmap.context, 0x00ff_ffff);
        let mut area = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        let mut format = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;
        if rtl {
            format |= DT_RTLREADING | DT_RIGHT;
        }
        if centred {
            format = (format & !DT_RIGHT) | DT_CENTER;
        }
        DrawTextW(
            bitmap.context,
            encoded.as_ptr(),
            encoded.len() as i32 - 1,
            &mut area,
            format,
        );
        GdiFlush();
        SelectObject(bitmap.context, old);
        DeleteObject(font);
    }
    let (full_width, full_height) = (pixmap.width() as i32, pixmap.height() as i32);
    let coverage = bitmap.bytes();
    let mut target: PixmapMut = pixmap.as_mut();
    let data = target.data_mut();
    for row in 0..height {
        for column in 0..width {
            let (x, y) = (left + column, top + row);
            if x < 0 || y < 0 || x >= full_width || y >= full_height {
                continue;
            }
            let alpha = u32::from(coverage[((row * width + column) * 4) as usize + 1]);
            if alpha == 0 {
                continue;
            }
            let at = ((y * full_width + x) * 4) as usize;
            let under = 255 - alpha;
            for channel in 0..3 {
                let over = u32::from(color[channel]) * alpha;
                data[at + channel] = ((over + u32::from(data[at + channel]) * under) / 255) as u8;
            }
            data[at + 3] = (alpha + u32::from(data[at + 3]) * under / 255) as u8;
        }
    }
}
