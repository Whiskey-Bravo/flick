//! Keeps the Glass theme's picture live while the bar is open: Windows
//! captures the monitor with the bar itself left out, and the piece behind the
//! bar goes to the bar page through memory the two share.
//!
//! The still picture of backdrop.rs comes first and stays wherever this can't
//! run: Windows can't leave one window out of a capture, insists on its yellow
//! border, the monitor shows HDR (whose bright places a capture would clip), or
//! battery saver is on. Nothing here is reported to the user.
//!
//! Like the still picture, only the bar's own rectangle is copied out, only
//! while the bar is open, and never to disk or anywhere else.
//!
//! The shared memory is a header of u32 (`SEQ` the number of the newest frame,
//! `SEEN` the last one the page took over, `AWAKE` 1 while the page looks for
//! frames by itself, `BRIGHTNESS` one per slot), then `SLOTS` pictures of
//! top-down BGRA rows. Frame n is in slot n % `SLOTS`, so neither side ever
//! waits for the other: the page takes the newest, in far less time than it
//! takes to write the two that come before its slot's turn again.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager};
use windows::Win32::Foundation::{HWND, RECT};

const HEADER: usize = 32;
const SEQ: usize = 0;
const SEEN: usize = 1;
const AWAKE: usize = 2;
const BRIGHTNESS: usize = 3;
const SLOTS: usize = 3;

/// The least time between frames, in the 100 ns units Windows counts in:
/// every frame of a 60 Hz screen, every second one at 144 Hz.
const INTERVAL: i64 = 100_000;
/// How often the bar's place is looked at while nothing changes behind it.
const IDLE_POLL: Duration = Duration::from_millis(250);
/// A page that has not taken a frame for this long can't draw it: nothing more is captured.
const GIVE_UP: Duration = Duration::from_secs(5);

enum Event {
    Frame,
    Stop,
}

/// Counts starts and stops: a thread whose number is not current ends.
static CURRENT: AtomicU64 = AtomicU64::new(0);
static RUNNING: Mutex<Option<Sender<Event>>> = Mutex::new(None);

/// The bar is on screen under Glass: starts the live picture on its own thread.
pub fn start(app: &AppHandle) {
    stop();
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

/// Glass is off: also lets go of what is kept between shows.
pub fn forget() {
    stop();
    session::forget();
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

impl Piece {
    /// The bytes of the piece within a row of the window.
    fn columns(&self) -> std::ops::Range<usize> {
        let start = self.in_window.0 as usize * 4;
        start..start + self.size.0 as usize * 4
    }

    /// Whether the window's pixels `old`, `width` pixels wide, show at the
    /// piece's place what is in `new`, whose rows are `pitch` bytes apart.
    fn is_in(&self, old: &[u8], width: u32, new: &[u8], pitch: usize) -> bool {
        let at = self.columns();
        let lines = old.chunks_exact(width as usize * 4).skip(self.in_window.1 as usize);
        lines.zip(new.chunks(pitch)).take(self.size.1 as usize).all(|(old, new)| old[at.clone()] == new[..at.len()])
    }

    /// Copies `new` to the piece's place in `to`; see `is_in`.
    fn copy(&self, to: &mut [u8], width: u32, new: &[u8], pitch: usize) {
        let at = self.columns();
        let lines = to.chunks_exact_mut(width as usize * 4).skip(self.in_window.1 as usize);
        for (to, new) in lines.zip(new.chunks(pitch)).take(self.size.1 as usize) {
            to[at.clone()].copy_from_slice(&new[..at.len()]);
        }
    }
}

/// The memory shared with the page. It belongs to the WebView and is let go
/// on the main thread when this is dropped.
struct Shared {
    app: AppHandle,
    id: u64,
    at: *mut u8,
    /// Bytes of one picture.
    pixels: usize,
}

impl Shared {
    fn word(&self, index: usize) -> *mut u32 {
        // SAFETY: the header's words are inside the memory, which is page aligned.
        unsafe { self.at.cast::<u32>().add(index) }
    }

    fn read(&self, index: usize) -> u32 {
        // SAFETY: see `word`; the page may write at any time, hence volatile.
        unsafe { self.word(index).read_volatile() }
    }

    fn write(&self, index: usize, value: u32) {
        std::sync::atomic::fence(Ordering::Release);
        // SAFETY: see `word`.
        unsafe { self.word(index).write_volatile(value) }
    }

    fn taken(&self) -> bool {
        self.read(SEEN) == self.read(SEQ)
    }

    fn slot(&self, frame: u32) -> *mut u8 {
        // SAFETY: `SLOTS` pictures follow the header.
        unsafe { self.at.add(HEADER + frame as usize % SLOTS * self.pixels) }
    }

    /// The pixels of the newest frame.
    fn newest(&self) -> &[u8] {
        // SAFETY: see `slot`; nobody writes to this one, the page only reads.
        unsafe { std::slice::from_raw_parts(self.slot(self.read(SEQ)), self.pixels) }
    }

    /// Where the next frame goes.
    fn next(&mut self) -> &mut [u8] {
        // SAFETY: see `slot`; not the newest one's, which is all the page reads.
        unsafe { std::slice::from_raw_parts_mut(self.slot(self.read(SEQ).wrapping_add(1)), self.pixels) }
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
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN};
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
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

    pub(super) fn forget() {
        *KEPT.lock().unwrap_or_else(|e| e.into_inner()) = None;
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
        // SAFETY: a plain call.
        let context = unsafe { device.GetImmediateContext()? };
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

        let mut shared = share(app, id, width, height).ok_or_else(failed)?;
        let staging = staging(&device, width, height)?;
        if !current(id) {
            return Ok(End::Stopped);
        }
        open.session.StartCapture()?;

        let (mut seq, mut seen_at) = (0u32, Instant::now());
        loop {
            let arrived = match events.recv_timeout(IDLE_POLL) {
                Ok(Event::Frame) => true,
                Ok(Event::Stop) | Err(RecvTimeoutError::Disconnected) => return Ok(End::Stopped),
                Err(RecvTimeoutError::Timeout) => false,
            };
            if !current(id) {
                return Ok(End::Stopped);
            }
            let now = rect_of(hwnd).ok_or_else(failed)?;
            if ((now.right - now.left) as u32, (now.bottom - now.top) as u32) != (width, height) || monitor_of(hwnd) != Some((monitor, area)) {
                return Ok(End::Moved);
            }
            if shared.taken() {
                seen_at = Instant::now();
            } else if seen_at.elapsed() > GIVE_UP {
                return Ok(End::Stopped);
            } else if !arrived {
                // It went to sleep just as the last frame came.
                let _ = app.emit_to(crate::window::LABEL, "bar:frame", ());
            }
            if !arrived {
                continue;
            }
            let Some(piece) = piece_on(area, now) else { continue };
            let Some(frame) = newest(&open.pool) else { continue };
            let content = frame.ContentSize()?;
            if (content.Width, content.Height) != (size.Width, size.Height) {
                return Ok(End::Moved);
            }
            let step = crate::timing::span("live.frame");
            let brightness = take_over(&context, &staging, &frame, piece, width, &mut shared)?;
            drop(step);
            let _ = frame.Close();
            // The rest of the screen changed, not what is behind the bar.
            let Some(brightness) = brightness else { continue };
            seq += 1;
            if seq == 1 {
                crate::timing::mark("live.first", started.elapsed().as_micros() as u64);
            }
            shared.write(BRIGHTNESS + seq as usize % SLOTS, u32::from(brightness));
            shared.write(SEQ, seq);
            if shared.read(AWAKE) == 0 {
                let _ = app.emit_to(crate::window::LABEL, "bar:frame", ());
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
    fn share(app: &AppHandle, id: u64, width: u32, height: u32) -> Option<Shared> {
        let pixels = width as usize * height as usize * 4;
        let (tell, answer) = mpsc::channel();
        let about = format!(r#"{{"glass":{{"width":{width},"height":{height}}}}}"#);
        let window = app.get_webview_window(crate::window::LABEL)?;
        window
            .with_webview(move |webview| {
                let at = if current(id) { buffers::open(&webview, id, HEADER + SLOTS * pixels, &about) } else { None };
                // Nobody waits for it any more.
                if tell.send(at).is_err() {
                    buffers::close(id);
                }
            })
            .ok()?;
        let at = answer.recv_timeout(Duration::from_secs(2)).ok()??;
        Some(Shared { app: app.clone(), id, at: at as *mut u8, pixels })
    }

    fn staging(device: &ID3D11Device, width: u32, height: u32) -> windows::core::Result<ID3D11Texture2D> {
        let about = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut made = None;
        // SAFETY: a valid description; the texture is written to the local.
        unsafe { device.CreateTexture2D(&about, None, Some(&mut made))? };
        made.ok_or_else(|| E_FAIL.into())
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

    /// Copies `piece` out of `frame` into the shared memory. Its
    /// brightness, or `None` when nothing in it has changed.
    fn take_over(
        context: &ID3D11DeviceContext, staging: &ID3D11Texture2D, frame: &Direct3D11CaptureFrame,
        piece: Piece, width: u32, shared: &mut Shared,
    ) -> windows::core::Result<Option<u8>> {
        let ((x, y), (w, h)) = (piece.on_monitor, piece.size);
        let cut = D3D11_BOX { left: x, top: y, front: 0, right: x + w, bottom: y + h, back: 1 };
        // SAFETY: the piece lies inside the frame (`piece_on`, unchanged size)
        // and is no larger than `staging`; the mapping holds `RowPitch` bytes for
        // each row but the last, which holds at least the piece's.
        unsafe {
            let surface: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
            let screen: ID3D11Texture2D = surface.GetInterface()?;
            context.CopySubresourceRegion(staging, 0, 0, 0, 0, &screen, 0, Some(&cut));
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let pitch = mapped.RowPitch as usize;
            let from = std::slice::from_raw_parts(mapped.pData as *const u8, pitch * (h as usize - 1) + w as usize * 4);
            let changed = !piece.is_in(shared.newest(), width, from, pitch);
            if changed {
                piece.copy(shared.next(), width, from, pitch);
            }
            context.Unmap(staging, 0);
            // Only of the rows that are on the monitor; the others stay black.
            let line = width as usize * 4;
            let rows = piece.in_window.1 as usize * line..(piece.in_window.1 + h) as usize * line;
            Ok(changed.then(|| crate::backdrop::mean_brightness(&shared.next()[rows])))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_piece_is_copied_to_its_place_without_the_padding() {
        // Two rows of 4 bytes, 6 apart in the source; the last one is not padded.
        let from = [1, 2, 3, 4, 99, 99, 5, 6, 7, 8];
        let mut to = [0; 8];
        let all = Piece { on_monitor: (0, 0), in_window: (0, 0), size: (1, 2) };
        assert!(!all.is_in(&to, 1, &from, 6));
        all.copy(&mut to, 1, &from, 6);
        assert_eq!(to, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(all.is_in(&to, 1, &from, 6), "the same picture again is no news");
        to[7] = 0;
        assert!(!all.is_in(&to, 1, &from, 6));
        // One pixel of a window of 2 x 2, at its lower right.
        let mut to = [0; 16];
        let corner = Piece { on_monitor: (0, 0), in_window: (1, 1), size: (1, 1) };
        corner.copy(&mut to, 2, &from, 6);
        assert!(corner.is_in(&to, 2, &from, 6));
        assert_eq!(to, [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4]);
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
    fn stopping_makes_an_older_thread_end() {
        let before = CURRENT.load(Ordering::SeqCst);
        stop();
        assert!(!current(before));
    }
}
