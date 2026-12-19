//! `win-fullscreen MODE [SECS]`: a full-screen window whose colour is its
//! frame number, and what each capture route reads from it. "Behind" is how
//! many frames old the copy is (60 a second); a route that can't see the
//! window keeps the same number while the window moves on.
//!
//! MODE: gl (OpenGL, borderless over the whole monitor), gl-cds (the same
//! after ChangeDisplaySettings with CDS_FULLSCREEN, as SDL's real full
//! screen), flip (D3D11 flip model, borderless), excl (D3D11 exclusive),
//! small (OpenGL in an ordinary window, for comparison).
//! MODE+top and MODE+ghost put another window over it (see `OVER`).
//! MODE+stop draws 50 frames and then leaves the picture as it is.
//! With `cube` as a third argument only Cube's own capture is read; with
//! `cube-late` it begins 1.5 s in, after MODE+stop went still.
//! With `fps` the window draws uncapped, before and after Cube's first look.
//! With `hold` as a third argument nothing is captured: the window stays up
//! for SECS and logs the clicks and keys it gets, for another program to look at.

use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering::SeqCst};
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::OpenGL::*;
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, w};

static FRAME: AtomicU32 = AtomicU32::new(0);
static HWND_: AtomicIsize = AtomicIsize::new(0);
static STOP: AtomicU32 = AtomicU32::new(0);
/// `MODE+stop`: no more frames after this one (a still full-screen app).
static LAST: AtomicU32 = AtomicU32::new(u32::MAX);
/// `MODE+top`: 1, an ordinary window lies over a corner; `MODE+ghost`: 2, a
/// layered one left out of captures lies over the middle, where pixels are read.
static OVER: AtomicU32 = AtomicU32::new(0);
/// `fps`: draw as fast as the card goes.
static FAST: AtomicU32 = AtomicU32::new(0);
/// Frames left in which the click patch is drawn.
static PATCH: AtomicU32 = AtomicU32::new(0);

fn hwnd() -> HWND {
    HWND(HWND_.load(SeqCst) as *mut c_void)
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let at = (l.0 as i16, (l.0 >> 16) as i16);
    match m {
        WM_LBUTTONDOWN => {
            println!("frame {}: left down at {at:?}", FRAME.load(SeqCst));
            PATCH.store(60, SeqCst);
        }
        WM_LBUTTONUP => println!("frame {}: left up at {at:?}", FRAME.load(SeqCst)),
        WM_KEYDOWN => println!("frame {}: key down {:#x}", FRAME.load(SeqCst), w.0),
        WM_SETFOCUS => println!("frame {}: has focus", FRAME.load(SeqCst)),
        WM_KILLFOCUS => println!("frame {}: lost focus", FRAME.load(SeqCst)),
        WM_DESTROY => STOP.store(1, SeqCst),
        _ => return unsafe { DefWindowProcW(h, m, w, l) },
    }
    LRESULT(0)
}

/// Owns the window and draws until STOP.
fn window(mode: String) {
    unsafe {
        let inst = GetModuleHandleW(None).unwrap();
        let class = w!("CubeFullscreenProbe");
        RegisterClassW(&WNDCLASSW { style: CS_OWNDC, lpfnWndProc: Some(proc), hInstance: inst.into(), lpszClassName: class, ..Default::default() });
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        if mode == "gl-cds" {
            let mut dm = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
            let _ = EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut dm);
            println!("ChangeDisplaySettings: {:?}", ChangeDisplaySettingsExW(None, Some(&dm), None, CDS_FULLSCREEN, None));
        }
        let (style, ex, x, y, w, h) = if mode == "small" {
            (WS_OVERLAPPEDWINDOW, WINDOW_EX_STYLE(0), 200, 200, 900, 600)
        } else {
            (WS_POPUP, WS_EX_APPWINDOW, 0, 0, sw, sh)
        };
        let h = CreateWindowExW(ex, class, w!("Cube full-screen probe"), style | WS_VISIBLE, x, y, w, h, None, None, Some(inst.into()), None).unwrap();
        let _ = SetForegroundWindow(h);
        HWND_.store(h.0 as isize, SeqCst);
        let over = OVER.load(SeqCst);
        if over > 0 {
            let (ex, x, y) = if over == 1 { (WS_EX_TOPMOST, 60, 60) } else { (WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT, sw / 2 - 150, sh / 2 - 100) };
            let o = CreateWindowExW(ex | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, w!("Static"), w!("over"), WS_POPUP, x, y, 300, 200, None, None, Some(inst.into()), None).unwrap();
            if over == 2 {
                let _ = SetLayeredWindowAttributes(o, COLORREF(0), 255, LWA_ALPHA);
                println!("left out of captures: {:?}", SetWindowDisplayAffinity(o, WDA_EXCLUDEFROMCAPTURE));
            }
            let _ = ShowWindow(o, SW_SHOWNOACTIVATE);
        }
        let colour = |n: u32| [(n & 255) as f32 / 255.0, (n >> 8 & 255) as f32 / 255.0, 90.0 / 255.0, 1.0];
        let pump = || {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        };
        if mode.starts_with("gl") || mode == "small" {
            let dc = GetDC(Some(h));
            let pfd = PIXELFORMATDESCRIPTOR {
                nSize: size_of::<PIXELFORMATDESCRIPTOR>() as u16,
                nVersion: 1,
                dwFlags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER,
                iPixelType: PFD_TYPE_RGBA,
                cColorBits: 32,
                ..Default::default()
            };
            SetPixelFormat(dc, ChoosePixelFormat(dc, &pfd), &pfd).unwrap();
            let gl = wglCreateContext(dc).unwrap();
            wglMakeCurrent(dc, gl).unwrap();
            let name = std::ffi::CStr::from_ptr(glGetString(GL_RENDERER) as *const i8).to_string_lossy().into_owned();
            println!("renderer: {name}");
            let fast = FAST.load(SeqCst) == 1;
            if fast {
                let f = wglGetProcAddress(windows::core::s!("wglSwapIntervalEXT")).unwrap();
                std::mem::transmute::<_, unsafe extern "system" fn(i32) -> i32>(f)(0);
            }
            while STOP.load(SeqCst) == 0 {
                pump();
                let n = FRAME.load(SeqCst) + 1;
                if n > LAST.load(SeqCst) {
                    sleep(Duration::from_millis(12));
                    continue;
                }
                let c = colour(n);
                glDisable(GL_SCISSOR_TEST);
                glClearColor(c[0], c[1], c[2], 1.0);
                glClear(GL_COLOR_BUFFER_BIT);
                if PATCH.load(SeqCst) > 0 {
                    PATCH.fetch_sub(1, SeqCst);
                    glEnable(GL_SCISSOR_TEST);
                    glScissor(100, 100, 400, 300);
                    glClearColor(1.0, 1.0, 1.0, 1.0);
                    glClear(GL_COLOR_BUFFER_BIT);
                }
                let _ = SwapBuffers(dc);
                FRAME.store(n, SeqCst);
                // Never faster than about 60 a second, vsync or not.
                if !fast {
                    sleep(Duration::from_millis(12));
                }
            }
            let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
            let _ = wglDeleteContext(gl);
        } else {
            let (dev, ctx) = device(None).unwrap();
            let dx: IDXGIDevice = dev.cast().unwrap();
            let factory: IDXGIFactory2 = dx.GetAdapter().unwrap().GetParent().unwrap();
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w as u32,
                Height: sh as u32,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                ..Default::default()
            };
            let chain = factory.CreateSwapChainForHwnd(&dev, h, &desc, None, None).unwrap();
            if mode == "excl" {
                println!("SetFullscreenState: {:?}", chain.SetFullscreenState(true, None));
                let _ = chain.ResizeBuffers(2, w as u32, sh as u32, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0));
            }
            while STOP.load(SeqCst) == 0 {
                pump();
                let n = FRAME.load(SeqCst) + 1;
                if n > LAST.load(SeqCst) {
                    sleep(Duration::from_millis(12));
                    continue;
                }
                let back: ID3D11Texture2D = chain.GetBuffer(0).unwrap();
                let mut rtv = None;
                dev.CreateRenderTargetView(&back, None, Some(&mut rtv)).unwrap();
                ctx.ClearRenderTargetView(rtv.as_ref().unwrap(), &colour(n));
                let _ = chain.Present(1, DXGI_PRESENT(0));
                FRAME.store(n, SeqCst);
            }
            let _ = chain.SetFullscreenState(false, None);
        }
        if mode == "gl-cds" {
            let _ = ChangeDisplaySettingsExW(None, None, None, CDS_TYPE(0), None);
        }
        let _ = DestroyWindow(h);
    }
}

fn device(adapter: Option<&IDXGIAdapter>) -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut dev, mut ctx) = (None, None);
    let kind = if adapter.is_some() { D3D_DRIVER_TYPE_UNKNOWN } else { D3D_DRIVER_TYPE_HARDWARE };
    unsafe {
        D3D11CreateDevice(adapter, kind, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))?;
    }
    Ok((dev.unwrap(), ctx.unwrap()))
}

/// The frame number in the pixel at (x, y) of a BGRA image, if it is ours.
fn decode(b: u8, g: u8, r: u8) -> Option<u32> {
    (b == 90).then_some(r as u32 | (g as u32) << 8)
}

type Read = Result<Option<u32>, String>;

fn gdi(h: HWND, print: bool) -> Read {
    unsafe {
        let mut r = RECT::default();
        GetWindowRect(h, &mut r).map_err(|e| e.to_string())?;
        let (w, hh) = (r.right - r.left, r.bottom - r.top);
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, hh);
        let old = SelectObject(mem, bmp.into());
        let ok = if print {
            PrintWindow(h, mem, PRINT_WINDOW_FLAGS(2)).as_bool()
        } else {
            BitBlt(mem, 0, 0, w, hh, Some(screen), r.left, r.top, SRCCOPY | CAPTUREBLT).is_ok()
        };
        let p = GetPixel(mem, w / 2, hh / 2).0;
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        if !ok {
            return Err("failed".into());
        }
        Ok(decode((p >> 16) as u8, (p >> 8) as u8, p as u8))
    }
}

/// The pixel in the middle of a texture, through a staging copy of all of it.
fn middle(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, tex: &ID3D11Texture2D) -> Read {
    unsafe {
        let mut d = D3D11_TEXTURE2D_DESC::default();
        tex.GetDesc(&mut d);
        let want = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
            MipLevels: 1,
            ArraySize: 1,
            ..d
        };
        let mut st = None;
        dev.CreateTexture2D(&want, None, Some(&mut st)).map_err(|e| e.to_string())?;
        let st = st.unwrap();
        ctx.CopyResource(&st, tex);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m)).map_err(|e| e.to_string())?;
        let at = (d.Height / 2 * m.RowPitch + d.Width / 2 * 4) as usize;
        let p = std::slice::from_raw_parts((m.pData as *const u8).add(at), 4).to_vec();
        ctx.Unmap(&st, 0);
        if d.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
            return Err(format!("format {:?}, pixel {p:?}", d.Format));
        }
        Ok(decode(p[0], p[1], p[2]))
    }
}

/// The duplication kept between grabs, and what its device needs.
struct Dup {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    output: IDXGIOutput1,
    dup: Option<IDXGIOutputDuplication>,
}

impl Dup {
    fn new() -> windows::core::Result<Self> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            let adapter = factory.EnumAdapters1(0)?;
            let output: IDXGIOutput1 = adapter.EnumOutputs(0)?.cast()?;
            let (dev, ctx) = device(Some(&adapter.cast()?))?;
            Ok(Self { dev, ctx, output, dup: None })
        }
    }

    /// Wait for a frame that was presented since the duplication (or the last
    /// grab) began; notes every frame on the way.
    fn read(&mut self, keep: bool, note: &mut String) -> Read {
        let e = |e: windows::core::Error| e.to_string();
        unsafe {
            let t = Instant::now();
            if self.dup.is_none() {
                self.dup = Some(self.output.DuplicateOutput(&self.dev).map_err(e)?);
            }
            let dup = self.dup.as_ref().unwrap();
            *note = format!("duplicated {} ms", t.elapsed().as_millis());
            let mut out = Err("no presented frame in 500 ms".to_string());
            while t.elapsed() < Duration::from_millis(500) {
                let (mut info, mut res) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
                if let Err(x) = dup.AcquireNextFrame(100, &mut info, &mut res) {
                    *note += &format!(" · {} at {} ms", x.message(), t.elapsed().as_millis());
                    continue;
                }
                let tex: ID3D11Texture2D = res.unwrap().cast().map_err(e)?;
                let r = middle(&self.dev, &self.ctx, &tex);
                let _ = dup.ReleaseFrame();
                let set = info.LastPresentTime != 0;
                *note += &format!(" · {} {r:?} at {} ms", if set { "presented" } else { "unpresented" }, t.elapsed().as_millis());
                if set {
                    out = r;
                    break;
                }
            }
            if !keep {
                self.dup = None;
            }
            out
        }
    }
}

/// Cube's own capture of the window, as the agent gets it.
fn cube(h: HWND, note: &mut String) -> Read {
    let w = cube_windows::screen::window(h.0 as usize as u32).ok_or("not in Cube's window list")?;
    let f = cube_windows::screen::capture(&w, 1440)?;
    *note = format!("{}x{}{}", f.width, f.height, if f.maybe_old { ", maybe old" } else { "" });
    let at = (f.height / 2 * f.width + f.width / 2) * 4;
    let p = &f.rgba()[at..at + 3];
    Ok(decode(p[2], p[1], p[0]))
}

/// One-shot Windows.Graphics.Capture of the window or its monitor.
fn wgc(h: HWND, monitor: bool) -> Read {
    let e = |e: windows::core::Error| e.to_string();
    unsafe {
        let (dev, ctx) = device(None).map_err(e)?;
        let dx: IDXGIDevice = dev.cast().map_err(e)?;
        let rt: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dx).map_err(e)?.cast().map_err(e)?;
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(e)?;
        let item: GraphicsCaptureItem = if monitor {
            interop.CreateForMonitor(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST))
        } else {
            interop.CreateForWindow(h)
        }
        .map_err(e)?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&rt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 1, item.Size().map_err(e)?).map_err(e)?;
        let session = pool.CreateCaptureSession(&item).map_err(e)?;
        session.StartCapture().map_err(e)?;
        let t = Instant::now();
        let frame = loop {
            match pool.TryGetNextFrame() {
                Ok(f) => break f,
                Err(_) if t.elapsed() < Duration::from_millis(800) => sleep(Duration::from_millis(2)),
                Err(x) => return Err(format!("no frame in 800 ms: {x}")),
            }
        };
        let access: IDirect3DDxgiInterfaceAccess = frame.Surface().map_err(e)?.cast().map_err(e)?;
        let tex: ID3D11Texture2D = access.GetInterface().map_err(e)?;
        let r = middle(&dev, &ctx, &tex);
        let _ = session.Close();
        let _ = pool.Close();
        r
    }
}

/// `win-fullscreen hit PID X Y [N]`: what Cube's accessibility lookups cost on
/// another app, at N points from (x, y) on. Reads only.
fn hit(args: &[String]) {
    let n = |i: usize, or: f64| args.get(i).and_then(|s| s.parse().ok()).unwrap_or(or);
    let (pid, x, y, count) = (n(0, 0.0) as i32, n(1, 0.0), n(2, 0.0), n(3, 8.0) as usize);
    let time = |what: &str, f: &mut dyn FnMut() -> String| {
        let t = Instant::now();
        let r = f();
        println!("{what}: {} ms, {r}", t.elapsed().as_millis());
    };
    let mut map = cube_windows::ax::ChromeMap::new(pid);
    for i in 0..count {
        time("toolbar or content", &mut || format!("{:?}", map.at(x + i as f64 * 6.0, y)));
    }
    let all = cube_windows::ax::Rect { x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 };
    time("controls in the window", &mut || format!("{} found", cube_windows::ax::controls_in(pid, all, 120).len()));
}

/// `win-fullscreen map PID`: the same lookup over a grid on the app's front
/// window: T toolbar, . content, ? no answer. Reads only.
fn map(pid: i32) {
    let Some(w) = cube_windows::screen::front_window(pid) else { return println!("no window") };
    let (cols, rows) = (40, 24);
    let t = Instant::now();
    let mut map = cube_windows::ax::ChromeMap::new(pid);
    let made = t.elapsed();
    for r in 0..rows {
        let at = |i: usize, n: usize, from: f64, len: f64| from + (i as f64 + 0.5) * len / n as f64;
        let line: String = (0..cols)
            .map(|c| match map.at(at(c, cols, w.bounds.x, w.bounds.w), at(r, rows, w.bounds.y, w.bounds.h)) {
                Some(true) => 'T',
                Some(false) => '.',
                None => '?',
            })
            .collect();
        println!("{line}");
    }
    eprintln!("pid {pid}: {} points in {} ms, {} ms of it before the first", cols * rows, t.elapsed().as_millis(), made.as_millis());
}

fn idle_ms() -> u32 {
    let mut l = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        let _ = GetLastInputInfo(&mut l);
        GetTickCount().wrapping_sub(l.dwTime)
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "hit") {
        cube_windows::init();
        return hit(&args[1..]);
    }
    if args.first().is_some_and(|a| a == "map") {
        cube_windows::init();
        return map(args.get(1).and_then(|s| s.parse().ok()).expect("PID"));
    }
    let mut mode = std::env::args().nth(1).unwrap_or_else(|| "gl".into());
    if let Some((m, how)) = mode.clone().split_once('+') {
        mode = m.into();
        match how {
            "stop" => LAST.store(50, SeqCst),
            "top" => OVER.store(1, SeqCst),
            "ghost" => OVER.store(2, SeqCst),
            _ => panic!("unknown {how}"),
        }
    }
    let secs: f64 = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(4.0);
    let how = std::env::args().nth(3).unwrap_or_default();
    let hold = how == "hold";
    FAST.store((how == "fps") as u32, SeqCst);
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    // It covers the screen and takes the keyboard: not while someone types.
    while idle_ms() < 3000 {
        sleep(Duration::from_millis(200));
    }
    let drawn = std::thread::spawn({
        let mode = mode.clone();
        move || window(mode)
    });
    while hwnd().is_invalid() && !drawn.is_finished() {
        sleep(Duration::from_millis(5));
    }
    let h = hwnd();
    println!("mode {mode}, window {:#x}", h.0 as usize);
    if hold {
        sleep(Duration::from_secs_f64(secs));
    } else if how == "fps" {
        sleep(Duration::from_millis(1000));
        let rate = |what: &str| {
            let (t, n) = (Instant::now(), FRAME.load(SeqCst));
            sleep(Duration::from_secs_f64(secs));
            println!("{what}: {:.0} frames/s", (FRAME.load(SeqCst) - n) as f64 / t.elapsed().as_secs_f64());
        };
        rate("no duplication yet");
        rate("no duplication yet");
        let _ = cube(h, &mut String::new());
        rate("Cube's kept open, unused");
        rate("Cube's kept open, unused");
    } else if how.starts_with("cube") {
        // Looks at a still app must begin before it stops to know its last picture.
        sleep(Duration::from_millis(if how == "cube-late" { 1500 } else { 500 }));
        let start = Instant::now();
        while start.elapsed().as_secs_f64() < secs {
            let (t, n0, mut note) = (Instant::now(), FRAME.load(SeqCst), String::new());
            let r = cube(h, &mut note);
            let ms = t.elapsed().as_millis();
            println!("at frame {n0}: Cube read {r:?} in {ms} ms ({note})");
            sleep(Duration::from_millis(350));
        }
    } else {
        sleep(Duration::from_millis(1200));
        let start = Instant::now();
        let (mut note, mut note_kept) = (String::new(), String::new());
        let mut once = Dup::new().unwrap();
        while start.elapsed().as_secs_f64() < secs {
            let mut line = format!("front {} ", unsafe { GetForegroundWindow() } == h);
            let mut run = |name: &str, f: &mut dyn FnMut() -> Read| {
                let (t, n0) = (Instant::now(), FRAME.load(SeqCst));
                let r = f();
                let ms = t.elapsed().as_millis();
                line += &match r {
                    Ok(Some(n)) => format!("| {name}: {} behind ({ms} ms) ", (n0 & 0xffff) as i64 - n as i64),
                    Ok(None) => format!("| {name}: NOT OURS ({ms} ms) "),
                    Err(e) => format!("| {name}: {e} ({ms} ms) "),
                };
            };
            run("BitBlt", &mut || gdi(h, false));
            run("PrintWindow", &mut || gdi(h, true));
            run("duplication, new", &mut || once.read(false, &mut note));
            let mut twice = || once.read(true, &mut note_kept).and_then(|_| once.read(true, &mut note_kept));
            run("duplication, kept (2nd)", &mut twice);
            sleep(Duration::from_millis(400));
            run("kept, after 400 ms", &mut || once.read(true, &mut note_kept));
            once.dup = None;
            run("WGC window", &mut || wgc(h, false));
            run("WGC monitor", &mut || wgc(h, true));
            println!("{line}");
            println!("    new: {note}\n    kept: {note_kept}");
            sleep(Duration::from_millis(300));
        }
    }
    STOP.store(1, SeqCst);
    let _ = drawn.join();
    println!("{} frames drawn", FRAME.load(SeqCst));
}
