//! The live glass itself: a layer that Windows shows under the bar's page,
//! drawn on the graphics card straight from the captured screen (glass.hlsl).
//! Nothing of the picture passes through normal memory or the page, which is
//! what keeps it close behind what it shows. live.rs feeds it.
//!
//! A captured picture is still one screen refresh late, which shows when
//! something moves fast. So only the bent rim is made of it: in the middle
//! Windows itself shows what is behind the bar (`behind`), which is never
//! late, with the shader's tint and the selected row's light laid over it.
//! Where Windows can't do that, the captured picture fills the middle too.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use windows::core::{s, w, IUnknown, Interface, Result, BOOL, HRESULT, PCSTR};
use windows::Win32::Foundation::{FALSE, HMODULE, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::D2D1_BORDER_MODE_HARD;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Threading::{GetCurrentThreadId, INFINITE};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::Win32::Foundation::{E_FAIL, HWND, TRUE};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

const SOURCE: &str = include_str!("glass.hlsl");
const BLUR: f32 = 5.5;
const RIM_BLUR: f32 = 1.3;
const HOLD_DOWN: (f32, f32) = (0.24, 0.5);
const HOLD_UP: (f32, f32) = (0.78, 0.24);
/// The bar window's width, which its picture is as wide as (CSS px).
const WINDOW_WIDTH: f32 = 680.0;

/// Where everything is, as glass.hlsl's `Scene` takes it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Scene {
    pub window: [f32; 2],
    pub ratio: f32,
    pub dark_ink: f32,
    pub place: [f32; 4],
    pub panel: [f32; 4],
    pub row: [f32; 4],
    pub row_radius: f32,
    /// 1 when Windows shows the middle (`Behind`); filled in by `draw`.
    pub split: f32,
    pub unused0: [f32; 2],
    pub origin: [f32; 2],
    pub unused1: [f32; 2],
}

#[repr(C)]
struct Soften {
    step: [f32; 2],
    sigma: f32,
    unused: f32,
}

/// A picture that can be drawn to and read from.
#[derive(Clone)]
struct Surface {
    texture: ID3D11Texture2D,
    target: ID3D11RenderTargetView,
    view: ID3D11ShaderResourceView,
}

pub struct Layer {
    pub size: (u32, u32),
    context: ID3D11DeviceContext,
    /// The two last pictures: the one shown, and room for the next.
    pictures: [Surface; 2],
    shown: usize,
    between: Surface,
    soft: Surface,
    sharp: Surface,
    mean: Surface,
    mean_out: ID3D11Texture2D,
    corners: ID3D11VertexShader,
    soften: ID3D11PixelShader,
    differ: ID3D11PixelShader,
    average: ID3D11PixelShader,
    bend: ID3D11PixelShader,
    scene: ID3D11Buffer,
    softening: ID3D11Buffer,
    counted: ID3D11Query,
    swap: IDXGISwapChain1,
    tree: Tree,
    /// Windows showed the middle once and then failed to.
    pub lost_middle: bool,
}

/// What Windows shows under the page: what is behind the bar, where it can
/// (`behind`), and the shader's picture over it.
struct Tree {
    device: IDCompositionDesktopDevice,
    target: IDCompositionTarget,
    root: IDCompositionVisual2,
    behind: Option<Behind>,
}

impl Tree {
    fn new(dxgi: &IDXGIDevice, hwnd: HWND, swap: &IDXGISwapChain1, blur: Option<f32>) -> Result<Tree> {
        // SAFETY: plain creation calls on live objects.
        unsafe {
            let device: IDCompositionDesktopDevice = DCompositionCreateDevice3(dxgi)?;
            // Not topmost: behind the window's children, which the page is one of.
            let target = device.CreateTargetForHwnd(hwnd, false)?;
            let root = device.CreateVisual()?;
            let glass = device.CreateVisual()?;
            glass.SetContent(swap)?;
            let behind = blur.and_then(|blur| Behind::new(&device, hwnd, blur).ok());
            // With no sibling named, `false` puts a visual over all others.
            if let Some(behind) = &behind {
                root.AddVisual(&behind.shape, false, None)?;
            }
            root.AddVisual(&glass, false, None)?;
            Ok(Tree { device, target, root, behind })
        }
    }
}

/// The desktop and the windows behind the bar, as Windows itself has them:
/// never late, blurred as much as the glass needs. The bar is left out.
///
/// dwmapi.dll has this for the shell and exports it without a name or a
/// promise: each function is found by its number and may be missing, and any
/// failure means doing without it.
struct Behind {
    /// While the bar is open. First, so that it ends before what it uses goes.
    watch: Option<Watch>,
    /// Where the bar was when last told.
    bar: RECT,
    hwnd: HWND,
    /// Cuts the panel's shape out of the blurred picture.
    shape: IDCompositionVisual3,
    clip: IDCompositionRectangleClip,
    curve: IDCompositionTableTransferEffect,
    dark_ink: std::cell::Cell<Option<bool>>,
    shell: HWND,
    desktop: Thumbnail,
    windows: Thumbnail,
    update: UpdateWindows,
}

/// Windows' number for a picture it keeps up to date, let go when dropped.
struct Thumbnail(isize);

impl Drop for Thumbnail {
    fn drop(&mut self) {
        // SAFETY: the number came from dwmapi and is let go once.
        let _ = unsafe { DwmUnregisterThumbnail(self.0) };
    }
}

type Pointer = *mut std::ffi::c_void;
/// 147, DwmpCreateSharedThumbnailVisual(to, from, flags, properties, device, visual, thumbnail)
type CreateThumbnail =
    unsafe extern "system" fn(HWND, HWND, u32, *const DWM_THUMBNAIL_PROPERTIES, Pointer, *mut Pointer, *mut isize) -> HRESULT;
/// 163, DwmpCreateSharedMultiWindowVisual(to, device, visual, thumbnail)
type CreateWindows = unsafe extern "system" fn(HWND, Pointer, *mut Pointer, *mut isize) -> HRESULT;
/// 164, DwmpUpdateSharedMultiWindowVisual(thumbnail, include, count, exclude, count, source, size, flags)
type UpdateWindows = unsafe extern "system" fn(isize, *const HWND, u32, *const HWND, u32, *const RECT, *const SIZE, u32) -> HRESULT;

impl Behind {
    fn new(device: &IDCompositionDesktopDevice, hwnd: HWND, blur: f32) -> Result<Behind> {
        // SAFETY: the signatures are those above; a visual that is handed out
        // is owned by whoever asked for it.
        unsafe {
            let dwm = LoadLibraryW(w!("dwmapi.dll"))?;
            let entry = |module: HMODULE, name: PCSTR| GetProcAddress(module, name).ok_or_else(|| windows::core::Error::from(E_FAIL));
            let numbered = |number: usize| entry(dwm, PCSTR(number as *const u8));
            let create_thumbnail: CreateThumbnail = std::mem::transmute(numbered(147)?);
            let create_windows: CreateWindows = std::mem::transmute(numbered(163)?);
            let update: UpdateWindows = std::mem::transmute(numbered(164)?);
            leave_out(hwnd, entry(LoadLibraryW(w!("user32.dll"))?, s!("SetWindowCompositionAttribute"))?)?;

            let shell = FindWindowW(w!("Progman"), None)?;
            let (mut visual, mut number) = (std::ptr::null_mut(), 0);
            let about = desktop_at(RECT { right: 1, bottom: 1, ..Default::default() }, SIZE { cx: 1, cy: 1 });
            create_thumbnail(hwnd, shell, 2, &about, device.as_raw(), &mut visual, &mut number).ok()?;
            let desktop = Thumbnail(number);
            let wallpaper = owned(visual)?;
            let (mut visual, mut number) = (std::ptr::null_mut(), 0);
            create_windows(hwnd, device.as_raw(), &mut visual, &mut number).ok()?;
            let windows = Thumbnail(number);
            let open = owned(visual)?;

            let effects: IDCompositionDevice3 = device.cast()?;
            let soften = effects.CreateGaussianBlurEffect()?;
            soften.SetStandardDeviation2(blur)?;
            soften.SetBorderMode(D2D1_BORDER_MODE_HARD)?;
            let curve = effects.CreateTableTransferEffect()?;
            curve.SetInput(0, &soften, 0)?;
            let picture = device.CreateVisual()?;
            picture.AddVisual(&wallpaper, false, None)?;
            picture.AddVisual(&open, false, None)?;
            picture.SetEffect(&curve)?;
            let clip = device.CreateRectangleClip()?;
            let shape: IDCompositionVisual3 = device.CreateVisual()?.cast()?;
            shape.SetClip(&clip)?;
            shape.AddVisual(&picture, false, None)?;
            Ok(Behind { watch: None, bar: RECT::default(), hwnd, shape, clip, curve, dark_ink: Default::default(), shell, desktop, windows, update })
        }
    }

    /// Shows what is behind `bar` (screen px) and keeps it so. `wake` is called
    /// when that fails later on.
    fn look(&mut self, device: &IDCompositionDesktopDevice, bar: RECT, wake: impl Fn() + Send + 'static) -> Result<()> {
        let size = SIZE { cx: bar.right - bar.left, cy: bar.bottom - bar.top };
        // SAFETY: live numbers and structs that outlive the calls.
        unsafe {
            let mut shell = RECT::default();
            GetWindowRect(self.shell, &mut shell)?;
            let on_shell = RECT {
                left: bar.left - shell.left,
                top: bar.top - shell.top,
                right: bar.right - shell.left,
                bottom: bar.bottom - shell.top,
            };
            DwmUpdateThumbnailProperties(self.desktop.0, &desktop_at(on_shell, size))?;
            // The bar's own move wakes the watch too: two requests at once would flicker.
            if self.watch.is_none() {
                let look = Look { hwnd: self.hwnd, windows: self.windows.0, update: self.update, device: device.clone() };
                look.again(&left_out(self.hwnd))?;
                self.watch = Some(Watch::start(look, wake)?);
            }
            device.Commit()?;
        }
        self.bar = bar;
        Ok(())
    }

    /// Fits the picture under the panel; a pixel inside it, so that only the
    /// shader's smooth edge is seen.
    fn place(&self, scene: &Scene) -> Result<()> {
        let [left, top, scale, opacity] = scene.place.map(|n| n * scene.ratio);
        let (scale, opacity) = (scale, opacity / scene.ratio);
        let corner = (scene.panel[2] * scale - 1.0).max(0.0);
        let dark_ink = scene.dark_ink > 0.5;
        // SAFETY: plain setters on live objects.
        unsafe {
            if self.dark_ink.replace(Some(dark_ink)) != Some(dark_ink) {
                let table: Vec<f32> = (0..=32).map(|n| readable(n as f32 / 32.0, dark_ink)).collect();
                self.curve.SetRedTable(&table)?;
                self.curve.SetGreenTable(&table)?;
                self.curve.SetBlueTable(&table)?;
            }
            let c = &self.clip;
            c.SetLeft2(left + 1.0)?;
            c.SetTop2(top + 1.0)?;
            c.SetRight2((left + scene.panel[0] * scale - 1.0).max(left + 1.0))?;
            c.SetBottom2((top + scene.panel[1] * scale - 1.0).max(top + 1.0))?;
            c.SetTopLeftRadiusX2(corner)?;
            c.SetTopLeftRadiusY2(corner)?;
            c.SetTopRightRadiusX2(corner)?;
            c.SetTopRightRadiusY2(corner)?;
            c.SetBottomLeftRadiusX2(corner)?;
            c.SetBottomLeftRadiusY2(corner)?;
            c.SetBottomRightRadiusX2(corner)?;
            c.SetBottomRightRadiusY2(corner)?;
            self.shape.SetOpacity2(opacity)
        }
    }
}

/// Asks Windows again where the open windows are. It shows what is in them
/// live, but where they are only as it was when last asked.
struct Look {
    hwnd: HWND,
    windows: isize,
    update: UpdateWindows,
    device: IDCompositionDesktopDevice,
}

// SAFETY: DirectComposition is free-threaded, and the rest are numbers.
unsafe impl Send for Look {}

impl Look {
    fn again(&self, left_out: &[HWND]) -> Result<()> {
        // SAFETY: structs that outlive the call; a number that was let go is an error.
        unsafe {
            let mut bar = RECT::default();
            GetWindowRect(self.hwnd, &mut bar)?;
            let size = SIZE { cx: bar.right - bar.left, cy: bar.bottom - bar.top };
            (self.update)(self.windows, std::ptr::null(), 0, left_out.as_ptr(), left_out.len() as u32, &bar, &size, 1).ok()?;
            self.device.Commit()
        }
    }
}

/// The bar, and the windows that ask to be in no screenshot: they are not in
/// the captured rim either, and the glass must not carry them into one.
fn left_out(bar: HWND) -> Vec<HWND> {
    unsafe extern "system" fn each(hwnd: HWND, list: LPARAM) -> BOOL {
        // SAFETY: the list below, for as long as the enumeration runs.
        let list = unsafe { &mut *(list.0 as *mut Vec<HWND>) };
        let mut asks = 0;
        // SAFETY: a window that is gone is an error.
        if unsafe { IsWindowVisible(hwnd).as_bool() && GetWindowDisplayAffinity(hwnd, &mut asks).is_ok() } && asks != WDA_NONE.0 {
            list.push(hwnd);
        }
        TRUE
    }
    let mut list = vec![bar];
    // SAFETY: `each` gets the list it expects, and only during the call.
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut list as *mut Vec<HWND> as isize)) };
    list
}

/// How long the list above is good for while windows only move.
const LIST_KEEPS: std::time::Duration = std::time::Duration::from_millis(500);

/// Looks again the moment a window moves, opens, closes or comes to the front,
/// on a thread of its own, until dropped.
struct Watch {
    failed: Arc<AtomicBool>,
    thread: u32,
    running: Option<std::thread::JoinHandle<()>>,
}

impl Watch {
    fn start(look: Look, wake: impl Fn() + Send + 'static) -> Result<Watch> {
        let failed = Arc::new(AtomicBool::new(false));
        let says = failed.clone();
        let (tell, answer) = std::sync::mpsc::channel();
        let running = std::thread::Builder::new()
            .name("flick-glass-watch".into())
            .spawn(move || {
                // SAFETY: a message queue is made before the thread's number is
                // handed out; the hooks are let go on the thread that made them.
                unsafe {
                    let mut message = MSG::default();
                    let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
                    let _ = tell.send(GetCurrentThreadId());
                    let hook = |from, to| SetWinEventHook(from, to, None, Some(window_event), 0, 0, WINEVENT_OUTOFCONTEXT);
                    let hooks = [
                        hook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
                        hook(EVENT_OBJECT_SHOW, EVENT_OBJECT_LOCATIONCHANGE),
                        hook(EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
                    ];
                    let mut list = left_out(look.hwnd);
                    let mut listed = std::time::Instant::now();
                    'watching: loop {
                        MsgWaitForMultipleObjects(None, false, INFINITE, QS_ALLINPUT);
                        // Windows calls `window_event` from in here, once for each event waiting.
                        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                            if message.message == WM_QUIT {
                                break 'watching;
                            }
                        }
                        if let Some(only_moved) = SEEN.take() {
                            if !only_moved || listed.elapsed() > LIST_KEEPS {
                                list = left_out(look.hwnd);
                                listed = std::time::Instant::now();
                            }
                            if look.again(&list).is_err() {
                                says.store(true, Ordering::SeqCst);
                                wake();
                                break;
                            }
                            // Asked twice for one picture, Windows now and
                            // then leaves the windows out of it.
                            let _ = DwmFlush();
                        }
                    }
                    for hook in hooks {
                        let _ = UnhookWinEvent(hook);
                    }
                }
            })
            .map_err(|_| windows::core::Error::from(E_FAIL))?;
        let thread = answer.recv().map_err(|_| windows::core::Error::from(E_FAIL))?;
        Ok(Watch { failed, thread, running: Some(running) })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: the thread's queue exists until it takes this message.
        let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(running) = self.running.take() {
            let _ = running.join();
        }
    }
}

thread_local! {
    /// What came since the last look; true when windows only moved.
    static SEEN: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

unsafe extern "system" fn window_event(_: HWINEVENTHOOK, event: u32, hwnd: HWND, object: i32, child: i32, _: u32, _: u32) {
    let inside = (EVENT_OBJECT_FOCUS..EVENT_OBJECT_LOCATIONCHANGE).contains(&event);
    // The cursor and everything inside windows moves too.
    if !inside && object == OBJID_WINDOW.0 && child == 0 && GetAncestor(hwnd, GA_PARENT) == GetDesktopWindow() {
        SEEN.set(Some(SEEN.get().unwrap_or(true) && event == EVENT_OBJECT_LOCATIONCHANGE));
    }
}

/// The part `from` of the desktop window, `size` large.
fn desktop_at(from: RECT, size: SIZE) -> DWM_THUMBNAIL_PROPERTIES {
    const ENABLE_3D: u32 = 0x400_0000;
    DWM_THUMBNAIL_PROPERTIES {
        dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_OPACITY | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY | ENABLE_3D,
        rcDestination: RECT { left: 0, top: 0, right: size.cx, bottom: size.cy },
        rcSource: from,
        opacity: 255,
        fVisible: TRUE,
        fSourceClientAreaOnly: FALSE,
    }
}

unsafe fn owned(visual: Pointer) -> Result<IDCompositionVisual2> {
    if visual.is_null() {
        return Err(E_FAIL.into());
    }
    IUnknown::from_raw(visual).cast()
}

/// Keeps the bar out of the pictures Windows makes of the open windows; it
/// would be in its own glass.
unsafe fn leave_out(hwnd: HWND, set: unsafe extern "system" fn() -> isize) -> Result<()> {
    #[repr(C)]
    struct Attribute {
        kind: u32,
        value: *const BOOL,
        size: u32,
    }
    const EXCLUDED_FROM_LIVEPREVIEW: u32 = 13;
    let set: unsafe extern "system" fn(HWND, *const Attribute) -> BOOL = std::mem::transmute(set);
    set(hwnd, &Attribute { kind: EXCLUDED_FROM_LIVEPREVIEW, value: &TRUE, size: 4 }).ok()
}

/// What `readable` in glass.hlsl does to a grey: holds it down for light
/// text, or up for dark.
fn readable(y: f32, dark_ink: bool) -> f32 {
    if dark_ink {
        y.max(HOLD_UP.0 - HOLD_UP.1 * (1.0 - (-(HOLD_UP.0 - y).max(0.0) / HOLD_UP.1).exp()))
    } else if y > HOLD_DOWN.0 {
        HOLD_DOWN.0 + HOLD_DOWN.1 * (1.0 - (-(y - HOLD_DOWN.0) / HOLD_DOWN.1).exp())
    } else {
        y
    }
}

fn made<T>(thing: Option<T>) -> Result<T> {
    thing.ok_or_else(|| E_FAIL.into())
}

fn compile(entry: PCSTR, kind: PCSTR) -> Result<ID3DBlob> {
    let (mut code, mut errors) = (None, None);
    // SAFETY: the source outlives the call; the results are written to the locals.
    let done = unsafe {
        D3DCompile(SOURCE.as_ptr().cast(), SOURCE.len(), PCSTR::null(), None, None, entry, kind, 0, 0, &mut code, Some(&mut errors))
    };
    if let (Err(_), Some(errors)) = (&done, errors) {
        // SAFETY: a blob is as long as it says.
        let text = unsafe { std::slice::from_raw_parts(errors.GetBufferPointer() as *const u8, errors.GetBufferSize()) };
        eprintln!("glass.hlsl: {}", String::from_utf8_lossy(text));
    }
    done?;
    made(code)
}

fn bytes(blob: &ID3DBlob) -> &[u8] {
    // SAFETY: a blob is as long as it says and lives as long as the borrow.
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize()) }
}

fn texture(device: &ID3D11Device, (width, height): (u32, u32), format: DXGI_FORMAT, staging: bool) -> Result<ID3D11Texture2D> {
    let about = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: if staging { D3D11_USAGE_STAGING } else { D3D11_USAGE_DEFAULT },
        BindFlags: if staging { 0 } else { (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32 },
        CPUAccessFlags: if staging { D3D11_CPU_ACCESS_READ.0 as u32 } else { 0 },
        ..Default::default()
    };
    let mut texture = None;
    // SAFETY: a valid description; written to the local.
    unsafe { device.CreateTexture2D(&about, None, Some(&mut texture))? };
    made(texture)
}

fn surface(device: &ID3D11Device, size: (u32, u32), format: DXGI_FORMAT) -> Result<Surface> {
    let texture = texture(device, size, format, false)?;
    let (mut target, mut view) = (None, None);
    // SAFETY: views of a texture made for both uses.
    unsafe {
        device.CreateRenderTargetView(&texture, None, Some(&mut target))?;
        device.CreateShaderResourceView(&texture, None, Some(&mut view))?;
    }
    Ok(Surface { texture, target: made(target)?, view: made(view)? })
}

fn constants(device: &ID3D11Device, size: usize) -> Result<ID3D11Buffer> {
    let about = D3D11_BUFFER_DESC { ByteWidth: size as u32, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default() };
    let mut buffer = None;
    // SAFETY: a valid description; written to the local.
    unsafe { device.CreateBuffer(&about, None, Some(&mut buffer))? };
    made(buffer)
}

impl Layer {
    /// A layer under the children of `hwnd`, `size` screen pixels large. It
    /// shows nothing until `show`. `middle`: Windows may show the middle.
    pub fn new(device: &ID3D11Device, hwnd: HWND, size: (u32, u32), middle: bool) -> Result<Layer> {
        // SAFETY: plain creation calls; everything is written to locals.
        unsafe {
            let context = device.GetImmediateContext()?;
            let pixel = |entry| -> Result<ID3D11PixelShader> {
                let mut shader = None;
                device.CreatePixelShader(bytes(&compile(entry, s!("ps_5_0"))?), None, Some(&mut shader))?;
                made(shader)
            };
            let mut corners = None;
            device.CreateVertexShader(bytes(&compile(s!("corners"), s!("vs_5_0"))?), None, Some(&mut corners))?;
            let about = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            device.CreateSamplerState(&about, Some(&mut sampler))?;
            context.PSSetSamplers(0, Some(&[sampler]));
            let mut counted = None;
            device.CreateQuery(&D3D11_QUERY_DESC { Query: D3D11_QUERY_OCCLUSION_PREDICATE, MiscFlags: 0 }, Some(&mut counted))?;

            let dxgi: IDXGIDevice = device.cast()?;
            let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let about = DXGI_SWAP_CHAIN_DESC1 {
                Width: size.0,
                Height: size.1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            };
            let swap = factory.CreateSwapChainForComposition(device, &about, None)?;
            let tree = Tree::new(&dxgi, hwnd, &swap, middle.then_some(BLUR * size.0 as f32 / WINDOW_WIDTH))?;

            let rgba = DXGI_FORMAT_R8G8B8A8_UNORM;
            let bgra = DXGI_FORMAT_B8G8R8A8_UNORM;
            Ok(Layer {
                size,
                pictures: [surface(device, size, bgra)?, surface(device, size, bgra)?],
                shown: 0,
                between: surface(device, size, rgba)?,
                soft: surface(device, size, rgba)?,
                sharp: surface(device, size, rgba)?,
                mean: surface(device, (1, 1), rgba)?,
                mean_out: texture(device, (1, 1), rgba, true)?,
                corners: made(corners)?,
                soften: pixel(s!("soften"))?,
                differ: pixel(s!("differ"))?,
                average: pixel(s!("average"))?,
                bend: pixel(s!("bend"))?,
                scene: constants(device, std::mem::size_of::<Scene>())?,
                softening: constants(device, std::mem::size_of::<Soften>())?,
                counted: made(counted)?,
                swap,
                tree,
                lost_middle: false,
                context,
            })
        }
    }

    /// The bar has hidden: lets go of everything seen of the screen, and
    /// stops following it.
    pub fn blank(&mut self) -> Result<()> {
        if let Some(behind) = &mut self.tree.behind {
            behind.watch = None;
        }
        self.show(false)?;
        let black = [0.0; 4];
        // SAFETY: plain calls on live objects.
        unsafe {
            let c = &self.context;
            c.PSSetShaderResources(0, Some(&[None, None]));
            for seen in self.pictures.iter().chain([&self.between, &self.soft, &self.sharp, &self.mean]) {
                c.ClearRenderTargetView(&seen.target, &black);
            }
            c.CopyResource(&self.mean_out, &self.mean.texture);
            // Both of the swap chain's pictures, one after the other.
            for _ in 0..2 {
                {
                    let back: ID3D11Texture2D = self.swap.GetBuffer(0)?;
                    let mut target = None;
                    c.GetDevice()?.CreateRenderTargetView(&back, None, Some(&mut target))?;
                    c.ClearRenderTargetView(&made(target)?, &black);
                }
                self.swap.Present(0, DXGI_PRESENT(0)).ok()?;
            }
            c.Flush();
        }
        Ok(())
    }

    /// An error once the graphics card was reset. Nothing else tells while
    /// nothing is drawn.
    pub fn alive(&self) -> Result<()> {
        // SAFETY: plain calls on live objects.
        unsafe { self.context.GetDevice()?.GetDeviceRemovedReason() }
    }

    /// Whether Windows shows the middle.
    pub fn has_middle(&self) -> bool {
        self.tree.behind.is_some()
    }

    /// Puts the layer on the window, once something is drawn, or takes it off.
    pub fn show(&self, on: bool) -> Result<()> {
        // SAFETY: plain calls on live objects.
        unsafe {
            if on {
                self.tree.target.SetRoot(&self.tree.root)?;
            } else {
                self.tree.target.SetRoot(None)?;
            }
            self.tree.device.Commit()
        }
    }

    /// Tells Windows which part of the screen the bar covers, when that has
    /// changed. True when Windows can't show the middle any more: it has to be
    /// drawn. `wake` is called when that turns out while nobody asks.
    pub fn look_behind(&mut self, bar: RECT, wake: impl Fn() + Send + 'static) -> bool {
        let Some(behind) = &mut self.tree.behind else { return false };
        let failed = behind.watch.as_ref().is_some_and(|w| w.failed.load(Ordering::SeqCst));
        let started = behind.watch.is_some();
        if failed || ((!started || behind.bar != bar) && behind.look(&self.tree.device, bar, wake).is_err()) {
            self.do_without();
            return true;
        }
        false
    }

    /// Something Windows doesn't promise failed: the captured picture fills
    /// the middle from here on.
    fn do_without(&mut self) {
        self.lost_middle = true;
        if let Some(behind) = self.tree.behind.take() {
            // SAFETY: a child of the root since `Tree::new`.
            let _ = unsafe { self.tree.root.RemoveVisual(&behind.shape) };
        }
    }

    unsafe fn pass(&self, shader: &ID3D11PixelShader, from: [Option<ID3D11ShaderResourceView>; 2], to: &ID3D11RenderTargetView, size: (u32, u32)) {
        let c = &self.context;
        // A picture can't be read while it is still the target of the pass before.
        c.PSSetShaderResources(0, Some(&[None, None]));
        c.OMSetRenderTargets(Some(&[Some(to.clone())]), None);
        c.PSSetShaderResources(0, Some(&from));
        c.RSSetViewports(Some(&[D3D11_VIEWPORT { Width: size.0 as f32, Height: size.1 as f32, MaxDepth: 1.0, ..Default::default() }]));
        c.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        c.VSSetShader(&self.corners, None);
        c.PSSetShader(shader, None);
        c.PSSetConstantBuffers(0, Some(&[Some(self.scene.clone()), Some(self.softening.clone())]));
        c.Draw(3, 0);
    }

    /// Takes the piece `cut` of `screen` to `at` in the window's picture.
    /// False when the picture is the same as before (`fresh`: it counts as new).
    pub fn take(&mut self, screen: &ID3D11Texture2D, cut: &D3D11_BOX, at: (u32, u32), fresh: bool) -> Result<bool> {
        let next = 1 - self.shown;
        // SAFETY: the piece lies inside both pictures (live.rs); the query's
        // answer is a BOOL.
        unsafe {
            self.context.CopySubresourceRegion(&self.pictures[next].texture, 0, at.0, at.1, 0, screen, 0, Some(cut));
            if !fresh {
                self.context.Begin(&self.counted);
                let views = [Some(self.pictures[next].view.clone()), Some(self.pictures[self.shown].view.clone())];
                self.pass(&self.differ, views, &self.between.target, self.size);
                self.context.End(&self.counted);
                let mut differs = TRUE;
                let since = std::time::Instant::now();
                loop {
                    // S_FALSE (not ready) counts as success: told apart by a value that is neither.
                    differs.0 = -1;
                    self.context.GetData(&self.counted, Some((&mut differs as *mut windows::core::BOOL).cast()), 4, 0)?;
                    if differs.0 != -1 || since.elapsed().as_millis() > 50 {
                        break;
                    }
                    std::thread::yield_now();
                }
                if differs.0 == 0 {
                    return Ok(false);
                }
            }
            self.shown = next;
            let scale = self.size.0 as f32 / WINDOW_WIDTH;
            let blur = |from: &Surface, to: &Surface, sigma: f32, down: bool| {
                let step = if down { [0.0, 1.0 / self.size.1 as f32] } else { [1.0 / self.size.0 as f32, 0.0] };
                let about = Soften { step, sigma: sigma * scale, unused: 0.0 };
                self.context.UpdateSubresource(&self.softening, 0, None, (&about as *const Soften).cast(), 0, 0);
                self.pass(&self.soften, [Some(from.view.clone()), None], &to.target, self.size);
            };
            blur(&self.pictures[next], &self.between, RIM_BLUR, false);
            blur(&self.between, &self.sharp, RIM_BLUR, true);
            blur(&self.sharp, &self.between, BLUR, false);
            blur(&self.between, &self.soft, BLUR, true);
        }
        Ok(true)
    }

    /// Draws the glass and hands it to Windows for its next picture.
    pub fn draw(&mut self, scene: &Scene) -> Result<()> {
        if self.tree.behind.as_ref().is_some_and(|b| b.place(scene).is_err()) {
            self.do_without();
        }
        let scene = &Scene { split: f32::from(u8::from(self.tree.behind.is_some())), ..*scene };
        // SAFETY: `Scene` is laid out as the shader's; the back buffer is let
        // go before it is presented.
        unsafe {
            self.context.UpdateSubresource(&self.scene, 0, None, (scene as *const Scene).cast(), 0, 0);
            {
                let device = self.context.GetDevice()?;
                let back: ID3D11Texture2D = self.swap.GetBuffer(0)?;
                let mut target = None;
                device.CreateRenderTargetView(&back, None, Some(&mut target))?;
                self.pass(&self.bend, [Some(self.soft.view.clone()), Some(self.sharp.view.clone())], &made(target)?, self.size);
                self.context.OMSetRenderTargets(None, None);
            }
            self.swap.Present(0, DXGI_PRESENT(0)).ok()?;
            self.tree.device.Commit()
        }
    }

    /// The picture's average brightness, 0 to 255. Waits for the graphics card.
    pub fn brightness(&self) -> Result<u8> {
        // SAFETY: one mapped pixel of four bytes.
        unsafe {
            self.pass(&self.average, [Some(self.soft.view.clone()), None], &self.mean.target, (1, 1));
            self.context.CopyResource(&self.mean_out, &self.mean.texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(&self.mean_out, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let [r, g, b, _] = *(mapped.pData as *const [u8; 4]);
            self.context.Unmap(&self.mean_out, 0);
            Ok(((299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b)) / 1000) as u8)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shaders_compile_and_the_scene_fits_them() {
        compile(s!("corners"), s!("vs_5_0")).unwrap();
        for entry in [s!("soften"), s!("differ"), s!("average"), s!("bend")] {
            compile(entry, s!("ps_5_0")).unwrap();
        }
        // As the shader lays `Scene` out: rows of four numbers, none split.
        assert_eq!(std::mem::size_of::<Scene>(), 96);
        assert_eq!((std::mem::offset_of!(Scene, row_radius), std::mem::offset_of!(Scene, origin)), (64, 80));
        assert_eq!(std::mem::offset_of!(Scene, split), 68);
    }

    #[test]
    fn the_middle_is_held_readable_like_the_rim() {
        for (name, (from, room)) in [("HOLD_DOWN", HOLD_DOWN), ("HOLD_UP", HOLD_UP)] {
            assert!(SOURCE.contains(&format!("{name} = float2({from:?}, {room:?})")), "{name}");
        }
        let greys = || (0..=32).map(|n| n as f32 / 32.0);
        // Light text: dark stays, bright is held down. Dark text: the other way round.
        assert_eq!(readable(0.2, false), 0.2);
        assert!(readable(1.0, false) < 0.65);
        assert_eq!(readable(0.9, true), 0.9);
        assert!(readable(0.0, true) > 0.5);
        for ink in [false, true] {
            assert!(greys().zip(greys().skip(1)).all(|(a, b)| readable(a, ink) <= readable(b, ink) + 1e-6), "never turned round");
        }
    }
}
