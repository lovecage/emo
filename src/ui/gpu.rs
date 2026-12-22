//! emo's window on the graphics chip (docs/window.md, *Drawing*). Direct3D draws the rings, then
//! Direct2D him, then the controls, which wait in a layer of their own that's drawn again only when
//! one of them changes.

use windows::core::Interface;
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE, D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, D2D1_BITMAP_OPTIONS, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11BlendState, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader,
    ID3D11RasterizerState, ID3D11RenderTargetView, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_SHADER_RESOURCE, D3D11_BLEND_DESC, D3D11_BLEND_INV_SRC_ALPHA,
    D3D11_BLEND_ONE, D3D11_BLEND_OP_ADD, D3D11_BUFFER_DESC, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_FLAG,
    D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS, D3D11_CULL_NONE, D3D11_FILL_SOLID,
    D3D11_RASTERIZER_DESC, D3D11_RENDER_TARGET_BLEND_DESC, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_UNKNOWN,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIAdapter, IDXGIDevice1, IDXGIDevice3, IDXGIFactory2, IDXGIOutput, IDXGISurface, IDXGISwapChain1,
    DXGI_MWA_NO_ALT_ENTER, DXGI_MWA_NO_WINDOW_CHANGES, DXGI_PRESENT, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
    DXGI_SWAP_EFFECT_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};

use super::app::Tab;
use super::paint::{Color, Painter, Rect};
use super::stage::{Stage, ROWS};
use crate::cover::Palette;
use crate::sound::spectrum::HEIGHTS;

/// Points around a ring, two vertices each (`COLS` in stage.hlsl).
const RING_VERTICES: u32 = 2 * 361;

/// Where the rings go in the window, in DIPs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    /// The picture's own part of the window.
    pub area: Rect,
    pub centre: (f32, f32),
    /// One unit of the drawing.
    pub unit: f32,
}

impl Place {
    /// `t` of the way from this place to another.
    pub fn towards(self, to: Place, t: f32) -> Place {
        let mix = |from: f32, to: f32| from + (to - from) * t;
        let (a, b) = (self.area, to.area);
        Place {
            area: Rect::new(mix(a.x, b.x), mix(a.y, b.y), mix(a.w, b.w), mix(a.h, b.h)),
            centre: (mix(self.centre.0, to.centre.0), mix(self.centre.1, to.centre.1)),
            unit: mix(self.unit, to.unit),
        }
    }
}

/// How far a page is from its place, to the right and down in DIPs, and its opacity.
pub type Shift = ((f32, f32), f32);

/// One page taking another's place.
#[derive(Clone, Copy)]
pub struct Turn {
    /// Another tab opened; else another song came in.
    pub tabs: bool,
    /// The part of the window that changes, from its top to its bottom. The rest is the open page's.
    pub from: f32,
    pub to: f32,
    pub open: Shift,
    pub left: Shift,
}

/// The shaders' numbers, as `Stage` in stage.hlsl lays them out.
#[repr(C)]
struct Numbers {
    size: [f32; 2],
    centre: [f32; 2],
    unit: f32,
    part: f32,
    reverb: f32,
    bass: f32,
    background: Color,
    one: Color,
    two: Color,
    top: [f32; 2],
    sink: [f32; 2],
    reach: f32,
    rows: f32,
    seed: f32,
    spare: f32,
}

pub struct Gpu {
    context: ID3D11DeviceContext,
    device: ID3D11Device,
    chain: IDXGISwapChain1,
    d2d: ID2D1DeviceContext,
    /// Drawn by the processor: too slow for a moving picture.
    pub software: bool,
    ring: (ID3D11VertexShader, ID3D11PixelShader),
    sky: (ID3D11VertexShader, ID3D11PixelShader),
    numbers: ID3D11Buffer,
    heights: ID3D11Texture2D,
    heights_view: ID3D11ShaderResourceView,
    blend: ID3D11BlendState,
    raster: ID3D11RasterizerState,
    size: (u32, u32),
    dpi: f32,
    /// What depends on the window's size.
    surfaces: Option<Surfaces>,
    seed: u32,
}

struct Surfaces {
    back_view: ID3D11RenderTargetView,
    back: ID2D1Bitmap1,
    controls: ID2D1Bitmap1,
    /// The page `controls` holds (`App::shown`).
    shown: (Tab, u64),
    /// The page before it as it last was, while they change, and whether that was another tab's.
    left: Option<(ID2D1Bitmap1, bool)>,
}

/// A value a Windows call fills in, or an error where it left none.
fn made<T>(value: Option<T>) -> windows::core::Result<T> {
    value.ok_or_else(windows::core::Error::empty)
}

impl Gpu {
    /// A device for `hwnd`: the graphics chip's, or Windows' own software one with `software` set or
    /// no usable chip.
    pub fn new(hwnd: HWND, painter: &Painter, software: bool) -> windows::core::Result<Gpu> {
        let kinds: &[bool] = if software { &[true] } else { &[false, true] };
        let mut last = windows::core::Error::empty();
        for software in kinds {
            match unsafe { Gpu::make(hwnd, painter, *software) } {
                Ok(gpu) => return Ok(gpu),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    unsafe fn make(hwnd: HWND, painter: &Painter, software: bool) -> windows::core::Result<Gpu> {
        unsafe {
            let (mut device, mut context) = (None, None);
            // A driver's own threads help with big scenes. With one as small as this they cost the
            // processor more than they save: 8.8% of one core instead of 5.4% (RTX 4090, 72 frames a
            // second).
            let (kind, threads) = if software {
                (D3D_DRIVER_TYPE_WARP, D3D11_CREATE_DEVICE_FLAG(0))
            } else {
                (
                    D3D_DRIVER_TYPE_HARDWARE,
                    D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS,
                )
            };
            D3D11CreateDevice(
                None::<&IDXGIAdapter>,
                kind,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | threads,
                Some(&[D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let (device, context): (ID3D11Device, ID3D11DeviceContext) = (made(device)?, made(context)?);
            let dxgi: IDXGIDevice1 = device.cast()?;
            // A frame waits for the one before it, so what's shown is never behind the sound.
            dxgi.SetMaximumFrameLatency(1)?;
            let d2d = painter
                .factory()
                .CreateDevice(&dxgi)?
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            // The kind that copies its picture into the window: the link box is a window of its own
            // inside this one, and the other kinds would cover it.
            let chain = factory.CreateSwapChainForHwnd(
                &device,
                hwnd,
                &DXGI_SWAP_CHAIN_DESC1 {
                    Width: 1,
                    Height: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 1,
                    SwapEffect: DXGI_SWAP_EFFECT_DISCARD,
                    AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                    ..Default::default()
                },
                None,
                None::<&IDXGIOutput>,
            )?;
            let _ = factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER | DXGI_MWA_NO_WINDOW_CHANGES);

            let vertex = |code: &[u8]| {
                let mut shader = None;
                device.CreateVertexShader(code, None, Some(&mut shader))?;
                made(shader)
            };
            let pixel = |code: &[u8]| {
                let mut shader = None;
                device.CreatePixelShader(code, None, Some(&mut shader))?;
                made(shader)
            };
            let ring = (
                vertex(include_bytes!(concat!(env!("OUT_DIR"), "/vsRing.cso")))?,
                pixel(include_bytes!(concat!(env!("OUT_DIR"), "/psRing.cso")))?,
            );
            let sky = (
                vertex(include_bytes!(concat!(env!("OUT_DIR"), "/vsAll.cso")))?,
                pixel(include_bytes!(concat!(env!("OUT_DIR"), "/psSky.cso")))?,
            );
            let mut numbers = None;
            device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: size_of::<Numbers>() as u32,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut numbers),
            )?;
            let mut heights = None;
            device.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: HEIGHTS as u32,
                    Height: ROWS as u32,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_R32_FLOAT,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut heights),
            )?;
            let heights: ID3D11Texture2D = made(heights)?;
            let mut heights_view = None;
            device.CreateShaderResourceView(&heights, None, Some(&mut heights_view))?;
            // Colours already multiplied by their alpha, over what's there.
            let mut over = D3D11_BLEND_DESC::default();
            over.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: 15,
            };
            let mut blend = None;
            device.CreateBlendState(&over, Some(&mut blend))?;
            let mut raster = None;
            device.CreateRasterizerState(
                &D3D11_RASTERIZER_DESC {
                    FillMode: D3D11_FILL_SOLID,
                    CullMode: D3D11_CULL_NONE,
                    DepthClipEnable: true.into(),
                    ..Default::default()
                },
                Some(&mut raster),
            )?;
            Ok(Gpu {
                ring,
                sky,
                numbers: made(numbers)?,
                heights,
                heights_view: made(heights_view)?,
                blend: made(blend)?,
                raster: made(raster)?,
                device,
                context,
                chain,
                d2d,
                software,
                size: (0, 0),
                dpi: 0.0,
                surfaces: None,
                seed: 0,
            })
        }
    }

    /// Fits the window's size and scaling. Returns whether the controls have to be drawn again.
    pub fn fit(&mut self, painter: &mut Painter, size: (u32, u32), dpi: f32) -> windows::core::Result<bool> {
        if self.surfaces.is_some() && self.size == size && self.dpi == dpi {
            return Ok(false);
        }
        unsafe {
            // Nothing may hold the old buffer while its size changes.
            self.surfaces = None;
            painter.forget();
            self.d2d.SetTarget(None);
            self.context.ClearState();
            self.context.Flush();
            self.chain
                .ResizeBuffers(1, size.0, size.1, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
            let buffer: ID3D11Texture2D = self.chain.GetBuffer(0)?;
            let mut back_view = None;
            self.device
                .CreateRenderTargetView(&buffer, None, Some(&mut back_view))?;
            let surface: IDXGISurface = buffer.cast()?;
            let back = self.d2d.CreateBitmapFromDxgiSurface(
                &surface,
                Some(&properties(
                    dpi,
                    D2D1_ALPHA_MODE_IGNORE,
                    D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                )),
            )?;
            let controls = self.layer(size, dpi)?;
            self.surfaces = Some(Surfaces {
                back_view: made(back_view)?,
                back,
                controls,
                shown: (Tab::Song, 0),
                left: None,
            });
        }
        (self.size, self.dpi) = (size, dpi);
        Ok(true)
    }

    /// A clear layer as big as the window.
    fn layer(&self, (width, height): (u32, u32), dpi: f32) -> windows::core::Result<ID2D1Bitmap1> {
        let kind = properties(dpi, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BITMAP_OPTIONS_TARGET);
        unsafe { self.d2d.CreateBitmap(D2D_SIZE_U { width, height }, None, 0, &kind) }
    }

    /// Takes the controls for the page `shown`. The one before it is kept as it last was while `turn`
    /// lasts.
    pub fn show_page(&mut self, shown: (Tab, u64), turn: Option<&Turn>) -> windows::core::Result<()> {
        let Some(mut surfaces) = self.surfaces.take() else {
            return Ok(());
        };
        let before = std::mem::replace(&mut surfaces.shown, shown);
        surfaces.left = match (turn, surfaces.left.take()) {
            (None, _) => None,
            (Some(turn), left) => {
                let new = if turn.tabs {
                    before.0 != shown.0
                } else {
                    before.1 != shown.1
                };
                if new {
                    let page = match left {
                        Some((page, _)) => page,
                        None => self.layer(self.size, self.dpi)?,
                    };
                    Some((std::mem::replace(&mut surfaces.controls, page), turn.tabs))
                } else {
                    // A song that came in while the tabs slid has no page before it to show.
                    left.filter(|(_, tabs)| *tabs == turn.tabs)
                }
            }
        };
        self.surfaces = Some(surfaces);
        Ok(())
    }

    /// Draws the controls into their layer, which starts out clear.
    pub fn controls(&mut self, painter: &mut Painter, draw: impl FnOnce(&Painter)) -> bool {
        let Some(surfaces) = &self.surfaces else { return false };
        unsafe { self.d2d.SetTarget(&surfaces.controls) };
        painter.begin_on(&self.d2d, self.dpi);
        painter.clear([0.0; 4]);
        draw(painter);
        painter.end()
    }

    /// Draws one whole frame and shows it. `middle` draws between the rings and the controls.
    /// `None` for `rings` leaves the window's plain colour. `turn`: one page takes another's place.
    /// False when the device was lost.
    pub fn frame(
        &mut self,
        painter: &mut Painter,
        rings: Option<(&Stage, Place)>,
        palette: Palette,
        turn: Option<Turn>,
        middle: impl FnOnce(&Painter),
    ) -> bool {
        let Some(surfaces) = &self.surfaces else { return false };
        if let Some((stage, place)) = rings {
            self.seed = (self.seed + 1) % 64;
            unsafe { self.rings(surfaces, stage, place, palette) };
        }
        unsafe { self.d2d.SetTarget(&surfaces.back) };
        painter.begin_on(&self.d2d, self.dpi);
        if rings.is_none() {
            painter.clear(palette.background);
        }
        middle(painter);
        let scale = self.dpi / 96.0;
        let (width, height) = (self.size.0 as f32 / scale, self.size.1 as f32 / scale);
        let whole = |v: f32| (v * scale).round() / scale;
        // One part of a page, from `top` to `bottom`, shifted by whole pixels.
        let part = |page: &ID2D1Bitmap1, top: f32, bottom: f32, ((x, y), opacity): Shift| {
            let from = Rect::new(0.0, top, width, bottom - top);
            let to = Rect::new(whole(x), top + whole(y), from.w, from.h);
            let sharp = D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR;
            unsafe {
                self.d2d
                    .DrawBitmap(page, Some(&to.d2d()), opacity, sharp, Some(&from.d2d()), None)
            };
        };
        let controls = &surfaces.controls;
        const STILL: Shift = ((0.0, 0.0), 1.0);
        match turn.zip(surfaces.left.as_ref()) {
            Some((turn, (left, _))) => {
                let (from, to) = (whole(turn.from), whole(turn.to.min(height)));
                part(controls, 0.0, from, STILL);
                part(left, from, to, turn.left);
                part(controls, from, to, turn.open);
                part(controls, to, height, STILL);
            }
            None => part(controls, 0.0, height, STILL),
        }
        painter.end() && unsafe { self.chain.Present(0, DXGI_PRESENT(0)) }.is_ok()
    }

    unsafe fn rings(&self, surfaces: &Surfaces, stage: &Stage, place: Place, palette: Palette) {
        let scale = self.dpi / 96.0;
        let area = place.area;
        let numbers = Numbers {
            size: [self.size.0 as f32, self.size.1 as f32],
            centre: [place.centre.0 * scale, place.centre.1 * scale],
            unit: place.unit * scale,
            part: stage.part,
            reverb: stage.reverb,
            bass: stage.bass,
            background: palette.background,
            one: palette.one,
            two: palette.two,
            top: [area.y * scale, (area.y + TOP_FADE) * scale],
            sink: [(area.bottom() - SINK) * scale, area.bottom() * scale],
            reach: stage.reach,
            rows: ROWS as f32,
            seed: self.seed as f32,
            spare: 0.0,
        };
        let mut heights = [[0f32; HEIGHTS]; ROWS];
        for (to, row) in heights.iter_mut().zip(stage.rows()) {
            *to = *row;
        }
        unsafe {
            let c = &self.context;
            c.UpdateSubresource(&self.numbers, 0, None, &numbers as *const _ as *const _, 0, 0);
            c.UpdateSubresource(
                &self.heights,
                0,
                None,
                heights.as_ptr() as *const _,
                (HEIGHTS * 4) as u32,
                0,
            );
            // Direct2D shares the device and leaves its own state behind: all of it is set again.
            c.OMSetRenderTargets(Some(&[Some(surfaces.back_view.clone())]), None);
            c.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: numbers.size[0],
                Height: numbers.size[1],
                MaxDepth: 1.0,
                ..Default::default()
            }]));
            c.RSSetState(&self.raster);
            c.IASetInputLayout(None);
            let buffers = [Some(self.numbers.clone())];
            c.VSSetConstantBuffers(0, Some(&buffers));
            c.PSSetConstantBuffers(0, Some(&buffers));
            c.VSSetShaderResources(0, Some(&[Some(self.heights_view.clone())]));
            c.OMSetBlendState(None, None, u32::MAX);
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            c.VSSetShader(&self.sky.0, None);
            c.PSSetShader(&self.sky.1, None);
            c.Draw(3, 0);
            c.OMSetBlendState(&self.blend, None, u32::MAX);
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            c.VSSetShader(&self.ring.0, None);
            c.PSSetShader(&self.ring.1, None);
            c.DrawInstanced(RING_VERTICES, ROWS as u32, 0, 0);
            c.OMSetRenderTargets(None, None);
        }
    }

    /// Gives back what the driver keeps ready, while nothing is drawn.
    pub fn rest(&mut self) {
        unsafe {
            self.context.ClearState();
            if let Ok(device) = self.device.cast::<IDXGIDevice3>() {
                device.Trim();
            }
        }
    }
}

fn properties(dpi: f32, alpha: D2D1_ALPHA_MODE, options: D2D1_BITMAP_OPTIONS) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT(DXGI_FORMAT_B8G8R8A8_UNORM.0),
            alphaMode: alpha,
        },
        dpiX: dpi,
        dpiY: dpi,
        bitmapOptions: options,
        ..Default::default()
    }
}

/// How far the picture takes to fade in under the title bar and out above the names, in DIPs.
const TOP_FADE: f32 = 44.0;
const SINK: f32 = 46.0;
