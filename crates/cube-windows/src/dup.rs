//! Desktop Duplication: what a monitor really shows, for apps that fill it.
//! The driver may put a full-screen app's frames on the monitor without the
//! desktop compositor (OpenGL on NVIDIA does). Every other way to copy the
//! screen (`BitBlt`, `PrintWindow`, Windows.Graphics.Capture) then returns the
//! last composed picture for as long as the app runs (lab note 36).
//!
//! The duplication is kept between grabs. It reports each new frame, so when
//! it has none, the last one is still what the monitor shows. A new one knows
//! nothing until the app draws again.

use std::sync::Mutex;
use std::thread::sleep;
use std::time::{Duration, Instant};

use cube_frame::{Frame, Rect};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIAdapter, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication,
};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::core::Interface;

/// How long a new duplication waits for the app to draw. A composed desktop
/// hands over a frame in about 12 ms, a 60 fps game in up to 28.
const FIRST: Duration = Duration::from_millis(250);
/// How long a kept one waits for a frame newer than its last: a 30 fps game's
/// next frame is due in 33 ms.
const NEXT: Duration = Duration::from_millis(50);
/// Unused this long, it is closed.
const KEEP: Duration = Duration::from_secs(60);

pub(crate) enum Grab {
    Frame(Frame),
    /// The app has drawn nothing since the duplication began.
    Nothing,
}

struct Dup {
    monitor: HMONITOR,
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    dup: IDXGIOutputDuplication,
    /// The last frame drawn, readable by the CPU.
    last: Option<ID3D11Texture2D>,
    made: Instant,
    used: Instant,
}

// The device and the duplication may be used from any thread; the context from
// one at a time, which `KEPT`'s lock sees to.
unsafe impl Send for Dup {}

static KEPT: Mutex<Option<Dup>> = Mutex::new(None);

/// What `monitor` shows now; `bounds` is its rectangle on the desktop.
pub(crate) fn grab(monitor: HMONITOR, bounds: Rect) -> Result<Grab, String> {
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(d) = kept.as_mut().filter(|d| d.monitor == monitor)
        && let Ok(g) = d.grab(bounds)
    {
        return Ok(g);
    }
    // None yet, another monitor's, or lost: entering or leaving full screen
    // and changing the display mode end a duplication. The old one goes first,
    // since Windows allows one per monitor and process.
    *kept = None;
    let d = kept.insert(Dup::new(monitor).map_err(|e| e.message())?);
    let made = d.made;
    std::thread::spawn(move || close_unused(made));
    let g = d.grab(bounds);
    if g.is_err() {
        *kept = None;
    }
    g
}

/// Close the duplication begun at `made` once nothing has used it for `KEEP`.
fn close_unused(made: Instant) {
    loop {
        sleep(Duration::from_secs(5));
        let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        match kept.as_ref() {
            Some(d) if d.made == made && d.used.elapsed() < KEEP => {}
            Some(d) if d.made == made => {
                *kept = None;
                return;
            }
            _ => return,
        }
    }
}

impl Dup {
    fn new(monitor: HMONITOR) -> windows::core::Result<Self> {
        let (adapter, output) = output_of(monitor)?;
        let (mut dev, mut ctx) = (None, None);
        unsafe {
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )?;
        }
        let (Some(dev), Some(ctx)) = (dev, ctx) else { return Err(windows::core::Error::empty()) };
        let dup = unsafe { output.DuplicateOutput(&dev)? };
        Ok(Self { monitor, dev, ctx, dup, last: None, made: Instant::now(), used: Instant::now() })
    }

    fn grab(&mut self, bounds: Rect) -> Result<Grab, String> {
        self.used = Instant::now();
        self.update(if self.last.is_some() { NEXT } else { FIRST }).map_err(|e| e.message())?;
        match &self.last {
            Some(t) => self.read(t, bounds).map(Grab::Frame),
            None => Ok(Grab::Nothing),
        }
    }

    /// Take the newest frame, if the app draws one within `wait`.
    fn update(&mut self, wait: Duration) -> windows::core::Result<()> {
        let end = Instant::now() + wait;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let (mut info, mut res) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
            match unsafe { self.dup.AcquireNextFrame(left.as_millis() as u32, &mut info, &mut res) } {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(()),
                Err(e) => return Err(e),
            }
            // Without a present time only the pointer moved, or the duplication
            // just began: its first image is blank.
            let drawn = info.LastPresentTime != 0;
            let kept = match res {
                Some(r) if drawn => self.keep(&r.cast()?),
                _ => Ok(()),
            };
            unsafe { self.dup.ReleaseFrame()? };
            kept?;
            if drawn || left.is_zero() {
                return Ok(());
            }
        }
    }

    fn keep(&mut self, frame: &ID3D11Texture2D) -> windows::core::Result<()> {
        if self.last.is_none() {
            let mut d = D3D11_TEXTURE2D_DESC::default();
            unsafe { frame.GetDesc(&mut d) };
            let d = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
                ..d
            };
            unsafe { self.dev.CreateTexture2D(&d, None, Some(&mut self.last))? };
        }
        if let Some(last) = &self.last {
            unsafe { self.ctx.CopyResource(last, frame) };
        }
        Ok(())
    }

    fn read(&self, t: &ID3D11Texture2D, bounds: Rect) -> Result<Frame, String> {
        let mut d = D3D11_TEXTURE2D_DESC::default();
        unsafe { t.GetDesc(&mut d) };
        let (w, h) = (d.Width as usize, d.Height as usize);
        if d.Format != DXGI_FORMAT_B8G8R8A8_UNORM || (w, h) != (bounds.w as usize, bounds.h as usize) {
            return Err(format!("the monitor's picture is {w}x{h} in format {}", d.Format.0));
        }
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { self.ctx.Map(t, 0, D3D11_MAP_READ, 0, Some(&mut m)) }.map_err(|e| e.message())?;
        let mut px = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            // Rows are padded to RowPitch.
            px.extend_from_slice(unsafe { std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), w * 4) });
        }
        unsafe { self.ctx.Unmap(t, 0) };
        crate::screen::bgra_to_rgba(&mut px);
        Ok(Frame::new(w, h, px, bounds))
    }
}

/// The monitor's output and the graphics card it hangs on.
fn output_of(monitor: HMONITOR) -> windows::core::Result<(IDXGIAdapter, IDXGIOutput1)> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
    for a in 0.. {
        let adapter = unsafe { factory.EnumAdapters(a)? };
        for o in 0.. {
            let Ok(output) = (unsafe { adapter.EnumOutputs(o) }) else { break };
            let d = unsafe { output.GetDesc()? };
            if d.Monitor != monitor {
                continue;
            }
            // Turned monitors come unturned: left to the other route.
            if d.Rotation != DXGI_MODE_ROTATION_IDENTITY && d.Rotation != DXGI_MODE_ROTATION_UNSPECIFIED {
                return Err(windows::core::Error::new(windows::Win32::Graphics::Dxgi::DXGI_ERROR_UNSUPPORTED, "the monitor is turned"));
            }
            return Ok((adapter, output.cast()?));
        }
    }
    unreachable!("EnumAdapters fails past the last card")
}
