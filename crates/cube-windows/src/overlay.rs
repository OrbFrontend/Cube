//! The ghost cursor: a click-through, always-on-top window that shows where
//! the agent is about to act, and says so when it borrows the real mouse.
//! A layered tool window (no taskbar button, never activated) whose magenta
//! background is keyed out; excluded from screen captures, so Cube never
//! sees its own ghost. The thread that creates it must pump (`pump`).

use std::sync::Mutex;
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreatePen, CreateSolidBrush, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW, Ellipse, EndPaint,
    FillRect, GetStockObject, HGDIOBJ, InvalidateRect, NULL_BRUSH, PAINTSTRUCT, PS_SOLID, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
    UpdateWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, HTTRANSPARENT, HWND_TOPMOST, LWA_ALPHA, LWA_COLORKEY, MSG, PM_REMOVE,
    PeekMessageW, RegisterClassW, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetLayeredWindowAttributes, SetWindowDisplayAffinity, SetWindowPos,
    ShowWindow, TranslateMessage, WDA_EXCLUDEFROMCAPTURE, WINDOW_EX_STYLE, WM_NCHITTEST, WM_PAINT, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

/// Size at 96 dpi; scaled by the monitor's DPI.
const W: i32 = 340;
const H: i32 = 70;
const RING: i32 = 34;
/// Ring centre inside the window.
const CX: i32 = 4 + RING / 2;
const CY: i32 = H / 2;
/// Keyed out: everything painted this colour is see-through.
const KEY: COLORREF = COLORREF(0x00FF00FF);

/// What the window paints (one ghost per process).
struct Look {
    text: Vec<u16>,
    rgb: (u8, u8, u8),
    pulse: bool,
}
static LOOK: Mutex<Look> = Mutex::new(Look { text: Vec::new(), rgb: (92, 140, 255), pulse: false });

pub struct Overlay {
    hwnd: HWND,
    pos: Option<(f64, f64)>,
}

/// Let the window draw and move for `secs` (also the way Cube sleeps on the
/// thread that owns the ghost).
pub fn pump(secs: f64) {
    let end = Instant::now() + Duration::from_secs_f64(secs.max(0.0));
    loop {
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        sleep(left.min(Duration::from_millis(8)));
    }
}

fn colorref((r, g, b): (u8, u8, u8)) -> COLORREF {
    COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
}

unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_PAINT => {
            unsafe { paint(h) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(h, msg, w, l) },
    }
}

unsafe fn paint(h: HWND) {
    let look = LOOK.lock().unwrap();
    let s = unsafe { GetDpiForWindow(h) }.max(96) as i32;
    let px = |v: i32| v * s / 96;
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(h, &mut ps);
        let bg = CreateSolidBrush(KEY);
        FillRect(dc, &RECT { left: 0, top: 0, right: px(W), bottom: px(H) }, bg);
        let _ = DeleteObject(bg.into());
        // The ring (filled while pulsing).
        let pen = CreatePen(PS_SOLID, px(3), colorref(look.rgb));
        let fill = if look.pulse { HGDIOBJ(CreateSolidBrush(colorref(look.rgb)).0) } else { GetStockObject(NULL_BRUSH) };
        let old_pen = SelectObject(dc, pen.into());
        let old_brush = SelectObject(dc, fill);
        let _ = Ellipse(dc, px(CX - RING / 2), px(CY - RING / 2), px(CX + RING / 2), px(CY + RING / 2));
        SelectObject(dc, old_pen);
        SelectObject(dc, old_brush);
        let _ = DeleteObject(pen.into());
        if look.pulse {
            let _ = DeleteObject(fill);
        }
        // The label on a dark plate.
        if !look.text.is_empty() {
            let mut r = RECT { left: px(CX + RING / 2 + 6), top: px(CY - 11), right: px(W - 4), bottom: px(CY + 11) };
            let plate = CreateSolidBrush(COLORREF(0x002E1F1A));
            FillRect(dc, &r, plate);
            let _ = DeleteObject(plate.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0x00FFFFFF));
            r.left += px(6);
            let mut text = look.text.clone();
            DrawTextW(dc, &mut text, &mut r, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        }
        let _ = EndPaint(h, &ps);
    }
}

impl Overlay {
    /// None if Windows refused the window.
    pub fn new() -> Option<Self> {
        unsafe {
            let module = GetModuleHandleW(None).ok()?;
            let class = w!("CubeGhost");
            let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: module.into(), lpszClassName: class, ..Default::default() };
            RegisterClassW(&wc); // a second ghost finds the class registered already
            let ex: WINDOW_EX_STYLE = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let hwnd = CreateWindowExW(ex, class, PCWSTR::null(), WS_POPUP, 0, 0, W, H, None, None, Some(module.into()), None).ok()?;
            SetLayeredWindowAttributes(hwnd, KEY, 235, LWA_COLORKEY | LWA_ALPHA).ok()?;
            // Windows 10 2004+: invisible to captures, Cube's included.
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            Some(Self { hwnd, pos: None })
        }
    }

    fn place(&self, x: f64, y: f64) {
        let s = unsafe { GetDpiForWindow(self.hwnd) }.max(96) as i32;
        let (cx, cy) = (CX * s / 96, CY * s / 96);
        let _ = unsafe {
            SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x as i32 - cx, y as i32 - cy, W * s / 96, H * s / 96, SWP_NOACTIVATE | SWP_SHOWWINDOW)
        };
    }

    fn redraw(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, true);
            let _ = UpdateWindow(self.hwnd);
        }
    }

    /// Glide the ghost to global point (x, y) and show `text` beside it.
    /// `borrowing` turns it orange: the real cursor is about to move.
    pub fn show(&mut self, x: f64, y: f64, text: &str, borrowing: bool) {
        {
            let mut look = LOOK.lock().unwrap();
            look.rgb = if borrowing { (255, 140, 38) } else { (92, 140, 255) };
            look.text = text.encode_utf16().collect();
        }
        let (fx, fy) = self.pos.unwrap_or((x, y));
        // Glide and beat come before every borrowed action: ~170 ms in all.
        let frames = if self.pos.is_some() { 8 } else { 1 };
        for i in 1..=frames {
            let t = i as f64 / frames as f64;
            let e = 1.0 - (1.0 - t).powi(3); // ease out
            self.place(fx + (x - fx) * e, fy + (y - fy) * e);
            self.redraw();
            pump(0.014);
        }
        self.pos = Some((x, y));
        pump(0.06); // a beat so the user can see where it is going
    }

    /// A short flash at the click.
    pub fn pulse(&self) {
        LOOK.lock().unwrap().pulse = true;
        self.redraw();
        pump(0.12);
        LOOK.lock().unwrap().pulse = false;
        self.redraw();
    }

    pub fn hide(&mut self) {
        let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
        self.pos = None;
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}
