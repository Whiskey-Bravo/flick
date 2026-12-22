//! Keeps the Glass theme's picture live while the bar is open: Windows
//! captures the monitor with the bar itself left out, and glass_layer.rs draws
//! the piece behind the bar in a layer under the page.
//!
//! The still picture of backdrop.rs comes first and stays wherever this can't
//! run: Windows can't leave one window out of a capture, insists on its yellow
//! border, the monitor shows HDR (whose bright places a capture would clip), or
//! battery saver is on. Nothing here is reported to the user.
//!
//! Like the still picture, only the bar's own rectangle is copied out, only
//! while the bar is open, and never to disk or anywhere else.
//!
//! The page says where the
//! panel and the selected row are through a little memory the two share: u32
//! `VERSION` (odd while the page writes), u32 `MOVING` (1 while something in
//! the page moves), then the numbers of `Scene` as f32.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager};

use crate::glass_layer::{Layer, Scene};
use windows::Win32::Foundation::{HWND, RECT};

const VERSION: usize = 0;
const MOVING: usize = 1;
/// The first of the page's numbers, in words, and how many there are.
const NUMBERS: usize = 4;
const COUNT: usize = 16;
const SIZE: usize = (NUMBERS + COUNT) * 4;

/// The least time between frames, in the 100 ns units Windows counts in:
/// every frame of a 60 Hz screen, every second one at 144 Hz.
const INTERVAL: i64 = 100_000;
/// How often the bar's place is looked at while nothing changes behind it.
const IDLE_POLL: Duration = Duration::from_millis(250);
/// How often the page is told how bright the picture is, at most.
const INK_POLL: Duration = Duration::from_millis(200);

enum Event {
    Frame,
    /// Something in the page began to move.
    Wake,
    Stop,
}

/// Counts starts and stops: a thread whose number is not current ends.
static CURRENT: AtomicU64 = AtomicU64::new(0);
static RUNNING: Mutex<Option<Sender<Event>>> = Mutex::new(None);
/// Glass is off: nothing is kept for the next show.
static FORGOTTEN: AtomicBool = AtomicBool::new(false);

/// The bar is on screen under Glass: starts the live picture on its own thread.
pub fn start(app: &AppHandle) {
    stop();
    FORGOTTEN.store(false, Ordering::SeqCst);
    let id = CURRENT.load(Ordering::SeqCst);
    let (send, events) = mpsc::channel();
    *RUNNING.lock().unwrap_or_else(|e| e.into_inner()) = Some(send.clone());
    let app = app.clone();
    let _ = std::thread::Builder::new().name("flick-live-glass".into()).spawn(move || {
        if saves_battery() {
            return;
        }
        // Moved to another monitor or scale: begin again there.
        while matches!(session::run(&app, id, &send, &events), Ok(End::Moved)) && current(id) {
            std::thread::sleep(Duration::from_millis(100));
        }
    });
}

/// The bar has hidden, or Glass is off: nothing is captured from here on.
pub fn stop() {
    CURRENT.fetch_add(1, Ordering::SeqCst);
    if let Some(running) = RUNNING.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = running.send(Event::Stop);
    }
}

/// The panel or the selected row began to move: the layer keeps up with the
/// page until it says that nothing moves any more.
#[tauri::command]
pub fn glass_moves() {
    if let Some(running) = RUNNING.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = running.send(Event::Wake);
    }
}

/// Glass is off: also lets go of what is kept between shows.
pub fn forget() {
    FORGOTTEN.store(true, Ordering::SeqCst);
    stop();
    session::forget();
}

/// Flick is quitting: that is not the end a `Trial` is about.
pub fn quitting() {
    stop();
    Trial::settle();
}

fn current(id: u64) -> bool {
    CURRENT.load(Ordering::SeqCst) == id
}

fn saves_battery() -> bool {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: fills the struct it is given.
    unsafe { GetSystemPowerStatus(&mut status) }.is_ok() && status.SystemStatusFlag == 1
}

/// Whether glass_layer.rs may use what dwmapi.dll has but doesn't promise.
/// Should an update of Windows change it, using it could end Flick where no
/// error can be caught. So a file says "trying" from before it is first used
/// on a version of the dll until it has worked for a while, then "fine". Found
/// still "trying", Flick ended there: that version is left alone.
struct Trial {
    path: PathBuf,
    dll: String,
    allowed: bool,
    proven: bool,
}

/// The note of a trial that is still running.
static TRYING: Mutex<Option<PathBuf>> = Mutex::new(None);

/// How long it has to work.
const TRIAL: Duration = Duration::from_secs(3);

impl Trial {
    fn begin(path: PathBuf, dll: String) -> Trial {
        let said = std::fs::read_to_string(&path).unwrap_or_default();
        let proven = said == format!("fine {dll}");
        let trial = Trial { allowed: said != format!("trying {dll}"), path, dll, proven };
        // Not without a note of it.
        let noted = trial.proven || !trial.allowed || trial.note("trying").is_ok();
        if noted && !trial.proven && trial.allowed {
            *TRYING.lock().unwrap_or_else(|e| e.into_inner()) = Some(trial.path.clone());
        }
        let allowed = trial.allowed && noted;
        Trial { allowed, ..trial }
    }

    fn worked(&mut self) {
        if self.allowed && !self.proven {
            TRYING.lock().unwrap_or_else(|e| e.into_inner()).take();
            self.proven = self.note("fine").is_ok();
        }
    }

    /// Takes back a "trying" that ended without a crash: it says nothing.
    fn settle() {
        if let Some(path) = TRYING.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = std::fs::remove_file(path);
        }
    }

    fn note(&self, word: &str) -> std::io::Result<()> {
        crate::config_edit::write_atomic(&self.path, &format!("{word} {}", self.dll))
    }
}

/// Tells one version of dwmapi.dll from another: its size and when it was made.
fn dwmapi() -> Option<String> {
    let dll = std::path::Path::new(&std::env::var_os("SystemRoot")?).join(r"System32\dwmapi.dll");
    let about = std::fs::metadata(dll).ok()?;
    let made = about.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(format!("{}-{}", about.len(), made.as_secs()))
}

#[derive(Debug, PartialEq)]
enum End {
    Stopped,
    Moved,
}

/// The part of the bar window that is on the monitor (at high scaling the
/// window's empty lower end can reach below it).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Piece {
    /// Its corner in the monitor's pixels, and in the window's.
    on_monitor: (u32, u32),
    in_window: (u32, u32),
    size: (u32, u32),
}

/// `None` when no part of `bar` is on `monitor`.
fn piece_on(monitor: RECT, bar: RECT) -> Option<Piece> {
    let (left, top) = (bar.left.max(monitor.left), bar.top.max(monitor.top));
    let (right, bottom) = (bar.right.min(monitor.right), bar.bottom.min(monitor.bottom));
    (right > left && bottom > top).then(|| Piece {
        on_monitor: ((left - monitor.left) as u32, (top - monitor.top) as u32),
        in_window: ((left - bar.left) as u32, (top - bar.top) as u32),
        size: ((right - left) as u32, (bottom - top) as u32),
    })
}

/// The memory shared with the page. It belongs to the WebView and is let go
/// on the main thread when this is dropped.
struct Shared {
    app: AppHandle,
    id: u64,
    at: *mut u8,
}

impl Shared {
    fn read(&self, word: usize) -> u32 {
        // SAFETY: inside the memory, which is page aligned; the page may write
        // at any time, hence volatile.
        unsafe { self.at.cast::<u32>().add(word).read_volatile() }
    }

    /// What the page last said, or `None` while it is writing or before it has.
    fn scene(&self, size: (u32, u32)) -> Option<Scene> {
        let version = self.read(VERSION);
        if version == 0 || version % 2 == 1 {
            return None;
        }
        std::sync::atomic::fence(Ordering::Acquire);
        let n: [f32; COUNT] = std::array::from_fn(|i| f32::from_bits(self.read(NUMBERS + i)));
        std::sync::atomic::fence(Ordering::Acquire);
        (self.read(VERSION) == version).then(|| scene(n, size))
    }
}

/// The page's numbers (`tellLayer` in main.ts) for a window of `size` screen px.
fn scene(n: [f32; COUNT], size: (u32, u32)) -> Scene {
    let ratio = n[0].max(0.1);
    Scene {
        window: [size.0 as f32 / ratio, size.1 as f32 / ratio],
        ratio,
        dark_ink: n[1],
        place: [n[2], n[3], n[4].max(0.01), n[5]],
        panel: [n[6], n[7], n[8], 0.0],
        row: [n[9], n[10], n[11], n[12]],
        row_radius: n[13],
        origin: [n[14], n[15]],
        ..Default::default()
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        let id = self.id;
        let _ = self.app.run_on_main_thread(move || buffers::close(id));
    }
}

/// Creating, handing over and closing shared memory: main thread only.
mod buffers {
    use std::cell::RefCell;

    use tauri::webview::PlatformWebview;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Environment12, ICoreWebView2SharedBuffer, ICoreWebView2_17, COREWEBVIEW2_SHARED_BUFFER_ACCESS_READ_WRITE,
    };

    thread_local! {
        static OPEN: RefCell<Vec<(u64, ICoreWebView2SharedBuffer)>> = const { RefCell::new(Vec::new()) };
    }

    /// Makes `size` bytes, zeroed, and hands them to the page together with
    /// `about` (JSON). Returns where they are.
    pub(super) fn open(webview: &PlatformWebview, id: u64, size: usize, about: &str) -> Option<usize> {
        // SAFETY: runs inside `with_webview`: main thread, live objects. The
        // two interface ids are those of the types asked for.
        unsafe {
            let environment: ICoreWebView2Environment12 =
                crate::webview_memory::interface(&webview.environment(), 0xf503db9b_739f_48dd_b151_fdfcf253f54e)?;
            let core = webview.controller().CoreWebView2().ok()?;
            let view: ICoreWebView2_17 = crate::webview_memory::interface(&core, 0x702e75d4_fd44_434d_9d70_1a68a6b1192a)?;
            let buffer = environment.CreateSharedBuffer(size as u64).ok()?;
            let mut at = std::ptr::null_mut();
            buffer.Buffer(&mut at).ok()?;
            if at.is_null() {
                return None;
            }
            std::ptr::write_bytes(at, 0, size);
            let about = webview2_com::CoTaskMemPWSTR::from(about);
            view.PostSharedBufferToScript(&buffer, COREWEBVIEW2_SHARED_BUFFER_ACCESS_READ_WRITE, *about.as_ref().as_pcwstr()).ok()?;
            OPEN.with_borrow_mut(|open| open.push((id, buffer)));
            Some(at as usize)
        }
    }

    pub(super) fn close(id: u64) {
        OPEN.with_borrow_mut(|open| {
            open.retain(|(of, buffer)| {
                if *of == id {
                    // SAFETY: the thread that wrote to it has let go of it.
                    let _ = unsafe { buffer.Close() };
                }
                *of != id
            })
        });
    }
}

mod session {
    use super::*;
    use windows::core::{factory, Interface, HRESULT, GUID};
    use windows::Foundation::{TimeSpan, TypedEventHandler};
    use windows::Graphics::Capture::{Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
    use windows::Graphics::DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat};
    use windows::Win32::Foundation::{E_FAIL, HMODULE};
    use windows::Win32::Graphics::Dwm::DwmFlush;
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN};
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIDevice, IDXGIFactory1, IDXGIOutput6};
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
    use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
    use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
    use windows::UI::WindowId;

    pub(super) fn run(app: &AppHandle, id: u64, send: &Sender<Event>, events: &mpsc::Receiver<Event>) -> windows::core::Result<End> {
        // The capture classes stay remembered by their address for the life of
        // the process, so COM must not unload them when this thread ends.
        crate::cliphistory::keep_com_loaded();
        // SAFETY: paired with the uninitialize below, after everything made in between is gone.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
        let end = capture(app, id, send, events);
        if end.is_err() {
            // Perhaps the graphics card was reset: begin afresh next time.
            forget();
        }
        // Switched off while this ran: `forget` could not have the layer then.
        if FORGOTTEN.load(Ordering::SeqCst) {
            forget();
        }
        unsafe { RoUninitialize() };
        end
    }

    /// What one monitor's captures are made with. Kept from show to show:
    /// Windows holds on to a few handles for each new one, and making them
    /// takes most of the time to the first frame.
    #[derive(Clone)]
    struct Tools {
        monitor: isize,
        area: RECT,
        device: ID3D11Device,
        direct: IDirect3DDevice,
        item: GraphicsCaptureItem,
    }

    // SAFETY: a Direct3D 11 device is free-threaded, its WinRT wrapper and the
    // capture item are agile, and `keep_com_loaded` keeps their apartment
    // alive when the thread that made them ends.
    unsafe impl Send for Tools {}

    static KEPT: Mutex<Option<Tools>> = Mutex::new(None);

    /// The layer, kept with the device it is made on. Held by the one session
    /// that runs: the next waits here until the one before has let go.
    struct Kept(isize, Layer);
    // SAFETY: as for `Tools`; the lock lets one thread at a time use its context.
    unsafe impl Send for Kept {}
    static LAYER: Mutex<Option<Kept>> = Mutex::new(None);

    pub(super) fn forget() {
        *KEPT.lock().unwrap_or_else(|e| e.into_inner()) = None;
        // In use: the session that has it lets it go itself when it fails.
        if let Ok(mut layer) = LAYER.try_lock() {
            *layer = None;
        }
    }

    /// The tools for `monitor`, which covers `area`. An error when it shows HDR.
    fn tools(monitor: HMONITOR, area: RECT) -> windows::core::Result<Tools> {
        let card = card_of(monitor)?;
        let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tools) = kept.as_ref().filter(|t| (t.monitor, t.area) == (monitor.0 as isize, area)) {
            return Ok(tools.clone());
        }
        let device = device_on(card)?;
        // SAFETY: plain calls on objects this function owns.
        let (direct, item) = unsafe {
            let dxgi: IDXGIDevice = device.cast()?;
            let direct: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?;
            let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            (direct, interop.CreateForMonitor::<GraphicsCaptureItem>(monitor)?)
        };
        Ok(kept.insert(Tools { monitor: monitor.0 as isize, area, device, direct, item }).clone())
    }

    /// Closes the capture however the function using it ends.
    struct Open {
        pool: Direct3D11CaptureFramePool,
        session: GraphicsCaptureSession,
    }

    impl Drop for Open {
        fn drop(&mut self) {
            let _ = self.session.Close();
            let _ = self.pool.Close();
        }
    }

    fn capture(app: &AppHandle, id: u64, send: &Sender<Event>, events: &mpsc::Receiver<Event>) -> windows::core::Result<End> {
        let started = Instant::now();
        let failed = || windows::core::Error::from(E_FAIL);
        let window = app.get_webview_window(crate::window::LABEL).ok_or_else(failed)?;
        let hwnd = HWND(window.hwnd().map_err(|_| failed())?.0 as _);
        let (monitor, area) = monitor_of(hwnd).ok_or_else(failed)?;
        let bar = rect_of(hwnd).ok_or_else(failed)?;
        piece_on(area, bar).ok_or_else(failed)?;
        let (width, height) = ((bar.right - bar.left) as u32, (bar.bottom - bar.top) as u32);

        let Tools { device, direct, item, .. } = tools(monitor, area)?;
        let size = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&direct, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size)?;
        let session = pool.CreateCaptureSession(&item)?;
        let open = Open { pool, session };
        // Each of these must work before anything is captured: a yellow border
        // round the screen, or the bar in its own picture, is worse than a still one.
        open.session.SetIsBorderRequired(false)?;
        leave_out(&open.session, hwnd)?;
        open.session.SetIsCursorCaptureEnabled(false)?;
        let _ = open.session.SetMinUpdateInterval(TimeSpan { Duration: INTERVAL });
        let arrived = send.clone();
        open.pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
            let _ = arrived.send(Event::Frame);
            Ok(())
        }))?;

        let shared = share(app, id).ok_or_else(failed)?;
        let mut kept = LAYER.lock().unwrap_or_else(|e| e.into_inner());
        if !current(id) {
            return Ok(End::Stopped);
        }
        let path = crate::config::config_path().with_file_name("glass-middle.txt");
        // However this ends, short of a crash.
        struct Settle;
        impl Drop for Settle {
            fn drop(&mut self) {
                Trial::settle();
            }
        }
        let _settle = Settle;
        let mut trial = dwmapi().map(|dll| Trial::begin(path, dll));
        let allowed = trial.as_ref().is_some_and(|t| t.allowed);
        let on = device.as_raw() as isize;
        // Also anew when the shell or the window manager came back since.
        if !kept.as_ref().is_some_and(|k| k.0 == on && k.1.size == (width, height) && !(allowed && k.1.lost_middle)) {
            // The window has room for one layer: the old one goes first.
            *kept = None;
            *kept = Some(Kept(on, Layer::new(&device, hwnd, (width, height), allowed)?));
        }
        let layer = &mut kept.as_mut().ok_or_else(failed)?.1;
        open.session.StartCapture()?;
        let mut shown = false;
        let end = follow(app, id, send, events, &open.pool, layer, &shared, &mut trial, &mut shown, (hwnd, monitor, area, size), started);
        // Nothing seen is kept, and the next show does not begin with it.
        let blank = layer.blank();
        if shown {
            if let Some(trial) = trial.as_mut().filter(|_| layer.has_middle()) {
                trial.worked();
            }
            // Still under the lock, so that it can't come after the next one's `true`.
            let _ = app.emit_to(crate::window::LABEL, "bar:layer", false);
        }
        if blank.is_err() {
            *kept = None;
        }
        end
    }

    /// Keeps the layer up to date until the bar hides.
    #[allow(clippy::too_many_arguments)]
    fn follow(
        app: &AppHandle, id: u64, send: &Sender<Event>, events: &mpsc::Receiver<Event>, pool: &Direct3D11CaptureFramePool, layer: &mut Layer,
        shared: &Shared, trial: &mut Option<Trial>, shown: &mut bool, (hwnd, monitor, area, size): (HWND, HMONITOR, RECT, windows::Graphics::SizeInt32), started: Instant,
    ) -> windows::core::Result<End> {
        let failed = || windows::core::Error::from(E_FAIL);
        let (mut have, mut drawn) = (false, Scene::default());
        let (mut told, mut told_at, mut ink_due) = (None, Instant::now(), false);
        loop {
            let moving = have && shared.read(MOVING) == 1;
            let mut arrived = false;
            if moving {
                // Once per picture Windows makes.
                // SAFETY: no arguments.
                let _ = unsafe { DwmFlush() };
            } else {
                match events.recv_timeout(if ink_due { INK_POLL } else { IDLE_POLL }) {
                    Ok(Event::Frame) => arrived = true,
                    Ok(Event::Wake) => {}
                    Err(RecvTimeoutError::Timeout) => layer.alive()?,
                    Ok(Event::Stop) | Err(RecvTimeoutError::Disconnected) => return Ok(End::Stopped),
                }
            }
            for event in events.try_iter() {
                match event {
                    Event::Frame => arrived = true,
                    Event::Wake => {}
                    Event::Stop => return Ok(End::Stopped),
                }
            }
            if !current(id) {
                return Ok(End::Stopped);
            }
            let now = rect_of(hwnd).ok_or_else(failed)?;
            if ((now.right - now.left) as u32, (now.bottom - now.top) as u32) != layer.size || monitor_of(hwnd) != Some((monitor, area)) {
                return Ok(End::Moved);
            }
            let wake = send.clone();
            let gave_up = layer.look_behind(now, move || drop(wake.send(Event::Wake)));
            let mut changed = gave_up;
            if let Some((frame, piece)) = arrived.then(|| newest(pool)).flatten().zip(piece_on(area, now)) {
                let content = frame.ContentSize()?;
                if (content.Width, content.Height) != (size.Width, size.Height) {
                    return Ok(End::Moved);
                }
                let _step = crate::timing::span("live.frame");
                let ((x, y), (w, h)) = (piece.on_monitor, piece.size);
                let cut = D3D11_BOX { left: x, top: y, front: 0, right: x + w, bottom: y + h, back: 1 };
                // SAFETY: a captured frame's surface is a texture.
                let screen: ID3D11Texture2D = unsafe { frame.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()? };
                changed |= layer.take(&screen, &cut, piece.in_window, !have)?;
                have = true;
                ink_due |= changed;
                let _ = frame.Close();
            }
            if have {
                let scene = shared.scene(layer.size).unwrap_or(drawn);
                if scene != Scene::default() && (changed || scene != drawn) {
                    layer.draw(&scene)?;
                    drawn = scene;
                    if !*shown {
                        *shown = true;
                        layer.show(true)?;
                        crate::timing::mark("live.first", started.elapsed().as_micros() as u64);
                        let _ = app.emit_to(crate::window::LABEL, "bar:layer", true);
                    }
                }
            }
            if *shown && started.elapsed() > TRIAL {
                if let Some(trial) = trial.as_mut().filter(|_| layer.has_middle()) {
                    trial.worked();
                }
            }
            if ink_due && told_at.elapsed() >= INK_POLL {
                ink_due = false;
                told_at = Instant::now();
                let brightness = layer.brightness()?;
                if told != Some(brightness) {
                    told = Some(brightness);
                    let _ = app.emit_to(crate::window::LABEL, "bar:brightness", brightness);
                }
            }
        }
    }

    fn rect_of(hwnd: HWND) -> Option<RECT> {
        let mut rect = RECT::default();
        // SAFETY: fills the struct; a window that is gone is an error.
        unsafe { GetWindowRect(hwnd, &mut rect) }.ok()?;
        Some(rect)
    }

    fn monitor_of(hwnd: HWND) -> Option<(HMONITOR, RECT)> {
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: `info` is a MONITORINFO that knows its size.
        unsafe {
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            GetMonitorInfoW(monitor, &mut info).as_bool().then_some((monitor, info.rcMonitor))
        }
    }

    /// The graphics card that drives `monitor`, so that no frame has to cross
    /// from one card to another. An error when the monitor shows HDR.
    fn card_of(monitor: HMONITOR) -> windows::core::Result<Option<IDXGIAdapter>> {
        // SAFETY: plain enumeration.
        unsafe {
            let cards: IDXGIFactory1 = CreateDXGIFactory1()?;
            let output_of = |card: &IDXGIAdapter| {
                (0..).map_while(|n| card.EnumOutputs(n).ok()).find(|o| o.GetDesc().is_ok_and(|d| d.Monitor == monitor))
            };
            let found = (0..).map_while(|n| cards.EnumAdapters(n).ok()).find_map(|card| output_of(&card).map(|o| (card, o)));
            let hdr = found.as_ref().and_then(|(_, o)| o.cast::<IDXGIOutput6>().ok()?.GetDesc1().ok());
            if hdr.is_some_and(|d| d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020) {
                return Err(E_FAIL.into());
            }
            Ok(found.map(|(card, _)| card))
        }
    }

    /// A device on `card`, or on the default one.
    fn device_on(card: Option<IDXGIAdapter>) -> windows::core::Result<ID3D11Device> {
        // SAFETY: the device is written to the local.
        unsafe {
            let kind = if card.is_some() { D3D_DRIVER_TYPE_UNKNOWN } else { D3D_DRIVER_TYPE_HARDWARE };
            let mut device = None;
            D3D11CreateDevice(
                card.as_ref(), kind, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, None,
            )?;
            device.ok_or_else(|| E_FAIL.into())
        }
    }

    /// Leaves the window `hwnd` out of the capture. `IDisplayGraphicsCaptureSession`
    /// is newer than the `windows` crate used here, so its one method that is
    /// needed, `SetWindowExclusionList(IIterable<WindowId>) -> u64`, is called
    /// by its place in the vtable (after IInspectable's six). An error on a
    /// Windows without it.
    fn leave_out(session: &GraphicsCaptureSession, hwnd: HWND) -> windows::core::Result<()> {
        const ID: GUID = GUID::from_u128(0xbb91f61b_218a_587d_8580_2701a74c0525);
        type SetWindowExclusionList =
            unsafe extern "system" fn(*mut std::ffi::c_void, *mut std::ffi::c_void, *mut u64) -> HRESULT;
        let windows: windows_collections::IIterable<WindowId> = vec![WindowId { Value: hwnd.0 as u64 }].into();
        // SAFETY: `query` succeeds only for an object that has the interface,
        // whose seventh entry is the method above; the reference it added is
        // released when `owned` goes.
        unsafe {
            let mut found = std::ptr::null_mut();
            session.query(&ID, &mut found).ok()?;
            let owned = windows::core::IInspectable::from_raw(found);
            let vtable = *(found as *const *const *const std::ffi::c_void);
            let set: SetWindowExclusionList = std::mem::transmute(*vtable.add(6));
            let mut first_frame = 0;
            let done = set(found, windows.as_raw(), &mut first_frame).ok();
            drop(owned);
            done
        }
    }

    /// Asks the main thread for shared memory and hands it to the page.
    fn share(app: &AppHandle, id: u64) -> Option<Shared> {
        let (tell, answer) = mpsc::channel();
        let window = app.get_webview_window(crate::window::LABEL)?;
        window
            .with_webview(move |webview| {
                let at = if current(id) { buffers::open(&webview, id, SIZE, r#"{"glass":true}"#) } else { None };
                // Nobody waits for it any more.
                if tell.send(at).is_err() {
                    buffers::close(id);
                }
            })
            .ok()?;
        let at = answer.recv_timeout(Duration::from_secs(2)).ok()??;
        Some(Shared { app: app.clone(), id, at: at as *mut u8 })
    }

    /// The latest frame; older ones are let go.
    fn newest(pool: &Direct3D11CaptureFramePool) -> Option<Direct3D11CaptureFrame> {
        let mut frame = pool.TryGetNextFrame().ok()?;
        while let Ok(newer) = pool.TryGetNextFrame() {
            let _ = frame.Close();
            frame = newer;
        }
        Some(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pages_numbers_become_a_scene() {
        let n = std::array::from_fn(|i| if i == 0 { 1.25 } else { i as f32 });
        let s = scene(n, (850, 575));
        assert_eq!((s.window, s.ratio, s.dark_ink, s.place), ([680.0, 460.0], 1.25, 1.0, [2.0, 3.0, 4.0, 5.0]));
        assert_eq!((s.panel, s.row, s.row_radius, s.origin), ([6.0, 7.0, 8.0, 0.0], [9.0, 10.0, 11.0, 12.0], 13.0, [14.0, 15.0]));
    }

    #[test]
    fn the_part_of_the_bar_on_its_monitor_is_found() {
        let r = |left, top, right, bottom| RECT { left, top, right, bottom };
        // A second monitor left of the first one.
        let monitor = r(-1920, 0, 0, 1080);
        let piece = |on_monitor, in_window, size| Some(Piece { on_monitor, in_window, size });
        assert_eq!(piece_on(monitor, r(-1300, 200, -620, 660)), piece((620, 200), (0, 0), (680, 460)));
        assert_eq!(piece_on(monitor, r(-1300, 900, -620, 1360)), piece((620, 900), (0, 0), (680, 180)), "200% scaling");
        assert_eq!(piece_on(monitor, r(-2000, -10, -1320, 450)), piece((0, 0), (80, 10), (600, 450)));
        assert_eq!(piece_on(monitor, r(0, 200, 680, 660)), None, "on the other one");
        assert_eq!(piece_on(monitor, r(-5, 5, -5, 5)), None);
    }

    #[test]
    fn what_ended_flick_is_not_tried_again_until_windows_changes() {
        let dir = std::env::temp_dir().join(format!("flick-trial-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let begin = |dll: &str| Trial::begin(dir.join("t.txt"), dll.into());
        let mut first = begin("1");
        assert!(first.allowed && !first.proven);
        assert!(!begin("1").allowed, "ended before it was fine");
        assert!(begin("2").allowed, "another Windows");
        first.worked();
        let again = begin("1");
        assert!(again.allowed && again.proven);
        begin("3");
        Trial::settle();
        assert!(begin("3").allowed, "ended without a crash");
        assert!(!Trial::begin(dir.join("no such folder").join("t.txt"), "1".into()).allowed, "can't be noted");
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(dwmapi().is_some());
    }

    #[test]
    fn stopping_makes_an_older_thread_end() {
        let before = CURRENT.load(Ordering::SeqCst);
        stop();
        assert!(!current(before));
    }
}
