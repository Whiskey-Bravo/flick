//! The live glass itself: a layer that Windows shows under the bar's page,
//! drawn on the graphics card straight from the captured screen (glass.hlsl).
//! Nothing of the picture passes through normal memory or the page, which is
//! what keeps it close behind what it shows. live.rs feeds it.
//!
//! A captured picture is still one screen refresh late, which shows when
//! something moves fast. So only the bent rim is made of it: the middle is
//! Windows' own backdrop, which is never late, with the shader's tint and the
//! selected row's light laid over it.

use std::cell::Cell;
use std::sync::mpsc;
use std::time::Duration;

use tauri::AppHandle;
use windows::core::{s, Interface, Result, PCSTR};
use windows::System::DispatcherQueue;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_HOSTBACKDROPBRUSH};
use windows::Win32::System::WinRT::Composition::{ICompositorDesktopInterop, ICompositorInterop};
use windows::Win32::System::WinRT::{CreateDispatcherQueueController, DispatcherQueueOptions, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT};
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{CompositionRoundedRectangleGeometry, Compositor, ContainerVisual, SpriteVisual};
use windows_numerics::{Vector2, Vector3};
use windows::Win32::Foundation::{E_FAIL, HWND, TRUE};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

const SOURCE: &str = include_str!("glass.hlsl");
const BLUR: f32 = 5.5;
const RIM_BLUR: f32 = 1.3;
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
    pub unused0: [f32; 3],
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
}

/// What Windows shows under the page: its backdrop in the panel's shape, and
/// the shader's picture over it. Made and taken apart on the main thread,
/// which hands every change on to Windows; the changes may come from any.
struct Tree {
    app: AppHandle,
    target: DesktopWindowTarget,
    root: ContainerVisual,
    backdrop: SpriteVisual,
    shape: CompositionRoundedRectangleGeometry,
    nudged: Cell<bool>,
}

impl Tree {
    fn new(app: &AppHandle, hwnd: HWND, swap: &IDXGISwapChain1, size: (u32, u32)) -> Result<Tree> {
        struct Sent(isize, IDXGISwapChain1);
        // SAFETY: a swap chain is free-threaded.
        unsafe impl Send for Sent {}
        let (tell, answer) = mpsc::channel();
        let (sent, handle) = (Sent(hwnd.0 as isize, swap.clone()), app.clone());
        let _ = app.run_on_main_thread(move || {
            let sent = sent;
            let _ = tell.send(Tree::on_main(&handle, HWND(sent.0 as _), &sent.1, size));
        });
        answer.recv_timeout(Duration::from_secs(2)).map_err(|_| windows::core::Error::from(E_FAIL))?
    }

    fn on_main(app: &AppHandle, hwnd: HWND, swap: &IDXGISwapChain1, size: (u32, u32)) -> Result<Tree> {
        if DispatcherQueue::GetForCurrentThread().is_err() {
            let about = DispatcherQueueOptions {
                dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_NONE,
            };
            // SAFETY: a valid description. The queue lives as long as the main
            // thread, so its controller is never shut down.
            std::mem::forget(unsafe { CreateDispatcherQueueController(about)? });
        }
        let on = TRUE;
        // SAFETY: the attribute takes a BOOL.
        unsafe { DwmSetWindowAttribute(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, (&on as *const windows::core::BOOL).cast(), 4)? };
        let compositor = Compositor::new()?;
        // SAFETY: the bar's live window; not topmost: behind its children,
        // which the page is one of.
        let target = unsafe { compositor.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(hwnd, false)? };
        let root = compositor.CreateContainerVisual()?;
        root.SetIsVisible(false)?;

        let backdrop = compositor.CreateSpriteVisual()?;
        backdrop.SetBrush(&compositor.CreateHostBackdropBrush()?)?;
        let shape = compositor.CreateRoundedRectangleGeometry()?;
        backdrop.SetClip(&compositor.CreateGeometricClipWithGeometry(&shape)?)?;

        let glass = compositor.CreateSpriteVisual()?;
        // SAFETY: a live swap chain made for composition.
        let picture = unsafe { compositor.cast::<ICompositorInterop>()?.CreateCompositionSurfaceForSwapChain(swap)? };
        glass.SetBrush(&compositor.CreateSurfaceBrushWithSurface(&picture)?)?;
        glass.SetSize(Vector2 { X: size.0 as f32, Y: size.1 as f32 })?;

        root.Children()?.InsertAtBottom(&backdrop)?;
        root.Children()?.InsertAtTop(&glass)?;
        target.SetRoot(&root)?;
        Ok(Tree { app: app.clone(), target, root, backdrop, shape, nudged: Cell::new(false) })
    }

    /// Fits the backdrop under the panel; a pixel inside it, so that only the
    /// shader's smooth edge is seen.
    ///
    /// Called whenever what is behind has changed. Windows can keep showing
    /// the backdrop from before the last change until the visual itself
    /// changes, so each call changes it by a hair.
    fn place(&self, scene: &Scene) -> Result<()> {
        let [left, top, scale, opacity] = scene.place;
        let to_px = scene.ratio;
        let size = Vector2 {
            X: (scene.panel[0] * scale * to_px - 2.0).max(0.0),
            Y: (scene.panel[1] * scale * to_px - 2.0).max(0.0),
        };
        let corner = (scene.panel[2] * scale * to_px - 1.0).max(0.0);
        self.backdrop.SetOffset(Vector3 { X: left * to_px + 1.0, Y: top * to_px + 1.0, Z: 0.0 })?;
        self.backdrop.SetSize(size)?;
        self.nudged.set(!self.nudged.get());
        self.backdrop.SetOpacity(if self.nudged.get() { opacity * 0.996 } else { opacity })?;
        self.shape.SetSize(size)?;
        self.shape.SetCornerRadius(Vector2 { X: corner, Y: corner })
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        // The window has room for one: closed before the next is asked for.
        let target = self.target.clone();
        let _ = self.app.run_on_main_thread(move || {
            let _ = target.Close();
        });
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
    /// shows nothing until `show`.
    pub fn new(app: &AppHandle, device: &ID3D11Device, hwnd: HWND, size: (u32, u32)) -> Result<Layer> {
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
            let tree = Tree::new(app, hwnd, &swap, size)?;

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
                context,
            })
        }
    }

    /// Puts the layer on the window, once something is drawn, or takes it off.
    pub fn show(&self, on: bool) -> Result<()> {
        self.tree.root.SetIsVisible(on)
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
    pub fn draw(&self, scene: &Scene) -> Result<()> {
        self.tree.place(scene)?;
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
            self.swap.Present(0, DXGI_PRESENT(0)).ok()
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
    }
}
