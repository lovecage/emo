//! Drawing with Direct2D and DirectWrite: colours, text styles, shapes, pictures and icons. Sizes
//! are in device-independent pixels; the render target scales them to the window's DPI.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;

use windows::core::{Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_BEZIER_SEGMENT, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_F,
    D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Brush, ID2D1DCRenderTarget, ID2D1DeviceContext, ID2D1Factory1,
    ID2D1HwndRenderTarget, ID2D1LinearGradientBrush, ID2D1PathGeometry, ID2D1RenderTarget, ID2D1SolidColorBrush,
    ID2D1StrokeStyle, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL,
    D2D1_BITMAP_PROPERTIES, D2D1_CAP_STYLE_ROUND, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_ELLIPSE,
    D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_GAMMA_2_2, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_LINE_JOIN_ROUND, D2D1_PRESENT_OPTIONS_NONE,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES1,
    D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE, D2D1_TEXT_ANTIALIAS_MODE_DEFAULT,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteFontCollection, IDWriteInlineObject, IDWriteTextFormat,
    IDWriteTextLayout, IDWriteTextLayout1, IDWriteTypography, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FEATURE,
    DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, DWRITE_FONT_METRICS, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_LINE_SPACING_METHOD_UNIFORM, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::HDC;
use windows_numerics::{Matrix3x2, Vector2};

use crate::cover::Cover;

/// Straight-alpha RGBA.
pub type Color = [f32; 4];

pub const WHITE: Color = [1.0; 4];

pub const fn rgb(hex: u32) -> Color {
    rgba(hex, 1.0)
}

pub const fn rgba(hex: u32, alpha: f32) -> Color {
    [
        ((hex >> 16) & 0xFF) as f32 / 255.0,
        ((hex >> 8) & 0xFF) as f32 / 255.0,
        (hex & 0xFF) as f32 / 255.0,
        alpha,
    ]
}

/// `a` turned `share` of the way into `b`.
pub fn mix(a: Color, b: Color, share: f32) -> Color {
    let s = share.clamp(0.0, 1.0);
    [0, 1, 2, 3].map(|i| a[i] + (b[i] - a[i]) * s)
}

/// What a shape or text is filled with. A gradient spans the shape's own box.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Paint {
    Solid(Color),
    /// From the left edge to the right.
    Across(Color, Color),
    /// From the top left corner to the bottom right.
    Corner(Color, Color),
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    /// Shrunk by `by` on every side.
    pub fn inset(&self, by: f32) -> Rect {
        Rect::new(
            self.x + by,
            self.y + by,
            (self.w - 2.0 * by).max(0.0),
            (self.h - 2.0 * by).max(0.0),
        )
    }

    pub fn offset(&self, dy: f32) -> Rect {
        Rect::new(self.x, self.y + dy, self.w, self.h)
    }

    pub fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.right(),
            bottom: self.bottom(),
        }
    }
}

/// The text styles: a size, a weight and a line height each.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Style {
    /// The "emo" logo.
    Logo,
    /// The big line under the rings while no song is in.
    Headline,
    /// A song's title.
    Title,
    Body,
    BodyBold,
    Small,
    SmallBold,
    Tiny,
    TinyBold,
    /// emo's version.
    Micro,
}

impl Style {
    const ALL: [Style; 10] = [
        Style::Logo,
        Style::Headline,
        Style::Title,
        Style::Body,
        Style::BodyBold,
        Style::Small,
        Style::SmallBold,
        Style::Tiny,
        Style::TinyBold,
        Style::Micro,
    ];

    pub fn size(self) -> f32 {
        match self {
            Style::Logo => 32.0,
            Style::Headline => 30.0,
            Style::Title => 24.0,
            Style::Body | Style::BodyBold => 14.0,
            Style::Small | Style::SmallBold => 13.0,
            Style::Tiny | Style::TinyBold => 12.0,
            Style::Micro => 11.0,
        }
    }

    fn weight(self) -> DWRITE_FONT_WEIGHT {
        match self {
            Style::Logo => DWRITE_FONT_WEIGHT_BOLD,
            Style::Headline | Style::Title | Style::BodyBold | Style::SmallBold | Style::TinyBold => {
                DWRITE_FONT_WEIGHT_SEMI_BOLD
            }
            _ => DWRITE_FONT_WEIGHT_NORMAL,
        }
    }

    /// The sizes drawn in the font's display cut, whose letters sit closer.
    fn large(self) -> bool {
        matches!(self, Style::Logo | Style::Headline | Style::Title)
    }

    /// The height of one line.
    pub fn line(self) -> f32 {
        let height = if self.large() { LARGE_LINE } else { LINE };
        (self.size() * height * 100.0).round() / 100.0
    }

    /// The space added between letters, as a fraction of the size.
    fn spacing(self) -> f32 {
        match self {
            Style::Logo => -0.044,
            Style::Headline => -0.017,
            Style::Title => -0.012,
            _ => 0.0,
        }
    }
}

/// Line heights as multiples of the font size.
const LINE: f32 = 1.4;
const LARGE_LINE: f32 = 1.25;
/// The window's font in its two cuts, and the one used where it's missing (Windows 10).
const FONT: &str = "Segoe UI Variable Text";
const FONT_LARGE: &str = "Segoe UI Variable Display";
const FONT_FALLBACK: &str = "Segoe UI";
/// Brushes kept; a colour change makes new ones every frame.
const BRUSHES: usize = 256;

/// How a text is laid out.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Text {
    pub style: Style,
    pub align: Align,
    /// Cut with "…" when it doesn't fit on one line.
    pub ellipsis: bool,
    /// Wrapped onto more lines when it doesn't fit.
    pub wrap: bool,
    /// Digits all the same width, so a running time doesn't shake.
    pub tabular: bool,
    pub underline: bool,
}

impl Text {
    pub const fn new(style: Style) -> Text {
        Text {
            style,
            align: Align::Left,
            ellipsis: false,
            wrap: false,
            tabular: false,
            underline: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Icon {
    Folder,
    Speaker,
    /// The speaker's waves, near and far.
    Near,
    Far,
    Play,
    Pause,
    Arrow,
}

impl Icon {
    const ALL: [Icon; 7] = [
        Icon::Folder,
        Icon::Speaker,
        Icon::Near,
        Icon::Far,
        Icon::Play,
        Icon::Pause,
        Icon::Arrow,
    ];

    /// SVG paths in a 24-unit box: the parts filled, then the parts stroked.
    fn paths(self) -> (&'static str, &'static str) {
        match self {
            Icon::Folder => ("", "M3 7h6l2 2h10v10H3z"),
            // MingCute's `volume-line`, its waves as strokes.
            Icon::Speaker => (
                "M6.678 16.005L6.628 16H4c-.645-.024-1.244-.307-1.624-.838A2.1 2.1 0 0 1 2 \
                 14v-4c.021-.569.239-1.103.667-1.487C3.039 8.18 3.506 8.018 4 \
                 8h2.628c.135-.029-.033.025.094-.03l6.697-4.784c.322-.198.691-.254 \
                 1.039-.075c.347.179.516.512.542.889v16c-.019.284-.105.534-.319.732c-.362.337-.859.33-1.262.082L6.722 \
                 16.03zm-2.672-5.999v3.988c.888.033 1.786-.025 2.674.006a2.2 2.2 0 0 1 1.162.373L13 \
                 18.057V5.943L7.842 9.627A2.2 2.2 0 0 1 6.68 10c-.888.031-1.786-.027-2.674.006z",
                "",
            ),
            Icon::Near => ("", "M17 10a3 3 0 0 1 0 4"),
            Icon::Far => ("", "M19 7.4a6.6 6.6 0 0 1 0 9.2"),
            Icon::Play => ("M8 5.5v13l10.5-6.5z", ""),
            Icon::Pause => ("M7 5h3.5v14H7zM13.5 5H17v14h-3.5z", ""),
            Icon::Arrow => ("", "M4 12h16M13.5 5.5l6.5 6.5l-6.5 6.5"),
        }
    }
}

/// The units the icons' paths are drawn in.
pub const ICON_BOX: f32 = 24.0;

enum Target {
    /// The installer's window.
    Window(ID2D1HwndRenderTarget),
    /// One of the installer's controls, which Windows asks emo to paint.
    Context(ID2D1DCRenderTarget),
    /// emo's window (gpu.rs).
    Device(ID2D1DeviceContext),
}

/// A font family, and its ascent and descent as fractions of its size, to centre a line's letters.
struct Font {
    family: HSTRING,
    ascent: f32,
    descent: f32,
}

/// An opaque target, so text gets ClearType.
fn properties(dpi: f32) -> D2D1_RENDER_TARGET_PROPERTIES {
    D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_IGNORE,
        },
        dpiX: dpi,
        dpiY: dpi,
        ..Default::default()
    }
}

#[derive(Hash, PartialEq, Eq)]
struct LayoutKey {
    text: String,
    style: Style,
    align: Align,
    flags: u8,
    width: u32,
}

pub struct Painter {
    d2d: ID2D1Factory1,
    dwrite: IDWriteFactory,
    font: Font,
    font_large: Font,
    formats: HashMap<(Style, bool), (IDWriteTextFormat, IDWriteInlineObject)>,
    tabular: IDWriteTypography,
    round: ID2D1StrokeStyle,
    icons: HashMap<Icon, (Option<ID2D1PathGeometry>, Option<ID2D1PathGeometry>)>,
    /// The render target and what lives on it.
    target: Option<Target>,
    dpi: f32,
    brushes: RefCell<HashMap<[u32; 4], ID2D1SolidColorBrush>>,
    gradients: RefCell<HashMap<[u32; 8], ID2D1LinearGradientBrush>>,
    /// The cover last drawn, at the size it was drawn in pixels.
    picture: RefCell<Option<(Arc<Cover>, u32, ID2D1Bitmap)>>,
    /// Text layouts, kept while every frame with text in it draws them.
    layouts: RefCell<HashMap<LayoutKey, (IDWriteTextLayout, u64)>>,
    frame: Cell<u64>,
    drew_text: Cell<bool>,
}

impl Painter {
    pub fn new() -> windows::core::Result<Painter> {
        unsafe {
            let d2d: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let (font, font_large) = (font(&dwrite, FONT)?, font(&dwrite, FONT_LARGE)?);
            let tabular = dwrite.CreateTypography()?;
            tabular.AddFontFeature(DWRITE_FONT_FEATURE {
                nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                parameter: 1,
            })?;
            let round = d2d
                .CreateStrokeStyle(
                    &D2D1_STROKE_STYLE_PROPERTIES1 {
                        startCap: D2D1_CAP_STYLE_ROUND,
                        endCap: D2D1_CAP_STYLE_ROUND,
                        dashCap: D2D1_CAP_STYLE_ROUND,
                        lineJoin: D2D1_LINE_JOIN_ROUND,
                        miterLimit: 10.0,
                        ..Default::default()
                    },
                    None,
                )?
                .into();
            let mut painter = Painter {
                d2d,
                dwrite,
                font,
                font_large,
                formats: HashMap::new(),
                tabular,
                round,
                icons: HashMap::new(),
                target: None,
                dpi: 96.0,
                brushes: RefCell::new(HashMap::new()),
                gradients: RefCell::new(HashMap::new()),
                picture: RefCell::new(None),
                layouts: RefCell::new(HashMap::new()),
                frame: Cell::new(0),
                drew_text: Cell::new(false),
            };
            for icon in Icon::ALL {
                let (fill, stroke) = icon.paths();
                let geometry = (painter.path(fill)?, painter.path(stroke)?);
                painter.icons.insert(icon, geometry);
            }
            for style in Style::ALL {
                painter.format(style, false)?;
                painter.format(style, true)?;
            }
            Ok(painter)
        }
    }

    /// The factory emo's own device is made from (gpu.rs).
    pub fn factory(&self) -> &ID2D1Factory1 {
        &self.d2d
    }

    /// Starts drawing on `context`'s own target.
    pub fn begin_on(&mut self, context: &ID2D1DeviceContext, dpi: f32) {
        if !matches!(&self.target, Some(Target::Device(now)) if now == context) {
            self.set_target(Some(Target::Device(context.clone())));
        }
        self.start(dpi);
    }

    /// Lets go of the target and everything made on it.
    pub fn forget(&mut self) {
        self.set_target(None);
    }

    /// Starts a frame on `hwnd`'s client area of `size` pixels at `dpi`. Returns false when there
    /// is nothing to draw on.
    pub fn begin(&mut self, hwnd: HWND, size: (u32, u32), dpi: f32) -> bool {
        unsafe {
            if !matches!(self.target, Some(Target::Window(_))) {
                let made = self.d2d.CreateHwndRenderTarget(
                    &properties(dpi),
                    &D2D1_HWND_RENDER_TARGET_PROPERTIES {
                        hwnd,
                        pixelSize: D2D_SIZE_U {
                            width: size.0,
                            height: size.1,
                        },
                        presentOptions: D2D1_PRESENT_OPTIONS_NONE,
                    },
                );
                let Ok(target) = made else { return false };
                self.set_target(Some(Target::Window(target)));
            }
            let Some(Target::Window(target)) = &self.target else {
                return false;
            };
            let current = target.GetPixelSize();
            if current.width != size.0 || current.height != size.1 {
                let _ = target.Resize(&D2D_SIZE_U {
                    width: size.0,
                    height: size.1,
                });
            }
        }
        self.start(dpi);
        true
    }

    /// Starts a frame on a device context, over `rect` in its pixels.
    pub fn begin_dc(&mut self, dc: HDC, rect: RECT, dpi: f32) -> bool {
        unsafe {
            if !matches!(self.target, Some(Target::Context(_))) {
                let Ok(target) = self.d2d.CreateDCRenderTarget(&properties(dpi)) else {
                    return false;
                };
                self.set_target(Some(Target::Context(target)));
            }
            let Some(Target::Context(target)) = &self.target else {
                return false;
            };
            if target.BindDC(dc, &rect).is_err() {
                return false;
            }
        }
        self.start(dpi);
        true
    }

    fn set_target(&mut self, target: Option<Target>) {
        self.target = target;
        self.brushes.borrow_mut().clear();
        self.gradients.borrow_mut().clear();
        *self.picture.borrow_mut() = None;
    }

    fn start(&mut self, dpi: f32) {
        self.dpi = dpi;
        let gray = matches!(self.target, Some(Target::Device(_)));
        let target = self.target();
        unsafe {
            target.SetDpi(dpi, dpi);
            // ClearType needs an opaque ground, and the controls are drawn on a clear one.
            target.SetTextAntialiasMode(if gray {
                D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE
            } else {
                D2D1_TEXT_ANTIALIAS_MODE_DEFAULT
            });
            target.BeginDraw();
            target.SetTransform(&Matrix3x2::identity());
        }
    }

    /// Ends the frame. False when the device was lost: the target is gone, to be made again.
    pub fn end(&mut self) -> bool {
        if self.target.is_none() {
            return false;
        }
        let done = unsafe { self.target().EndDraw(None, None) }.is_ok();
        if !done {
            self.forget();
        }
        if self.brushes.borrow().len() > BRUSHES {
            self.brushes.borrow_mut().clear();
        }
        if self.gradients.borrow().len() > BRUSHES {
            self.gradients.borrow_mut().clear();
        }
        // Layouts not drawn in this frame go. A frame without any text keeps them.
        if self.drew_text.take() {
            let frame = self.frame.get();
            self.layouts.borrow_mut().retain(|_, (_, used)| *used >= frame);
            self.frame.set(frame + 1);
        }
        done
    }

    fn target(&self) -> &ID2D1RenderTarget {
        match self.target.as_ref().expect("drawing happens between begin and end") {
            Target::Window(t) => t,
            Target::Context(t) => t,
            Target::Device(t) => t,
        }
    }

    fn solid(&self, color: Color) -> ID2D1SolidColorBrush {
        let key = color.map(f32::to_bits);
        let brush = self
            .brushes
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| unsafe { self.target().CreateSolidColorBrush(&self::color(color), None).unwrap() })
            .clone();
        // The last one to draw with it may have faded it.
        unsafe { brush.SetOpacity(1.0) };
        brush
    }

    /// The brush for `paint` over `rect`, at `opacity`.
    fn brush(&self, paint: Paint, rect: Rect, opacity: f32) -> windows::core::Result<ID2D1Brush> {
        let (from, to, end) = match paint {
            Paint::Solid(c) => {
                let brush = self.solid(c);
                unsafe { brush.SetOpacity(opacity) };
                return brush.cast();
            }
            Paint::Across(from, to) => (from, to, (rect.right(), rect.y)),
            Paint::Corner(from, to) => (from, to, (rect.right(), rect.bottom())),
        };
        let key: [u32; 8] = std::array::from_fn(|i| if i < 4 { from[i] } else { to[i - 4] }.to_bits());
        let made = self.gradients.borrow().get(&key).cloned();
        let brush = match made {
            Some(brush) => brush,
            None => {
                let brush = self.gradient(from, to)?;
                self.gradients.borrow_mut().insert(key, brush.clone());
                brush
            }
        };
        unsafe {
            brush.SetStartPoint(Vector2::new(rect.x, rect.y));
            brush.SetEndPoint(Vector2::new(end.0, end.1));
            brush.SetOpacity(opacity);
        }
        brush.cast()
    }

    fn gradient(&self, from: Color, to: Color) -> windows::core::Result<ID2D1LinearGradientBrush> {
        let stops = [(0.0, from), (1.0, to)].map(|(position, c)| D2D1_GRADIENT_STOP {
            position,
            color: color(c),
        });
        unsafe {
            let target = self.target();
            let stops = target.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
            target.CreateLinearGradientBrush(&D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES::default(), None, &stops)
        }
    }

    pub fn clear(&self, background: Color) {
        unsafe { self.target().Clear(Some(&color(background))) };
    }

    pub fn fill(&self, rect: Rect, radius: f32, paint: Paint) {
        self.fill_faded(rect, radius, paint, 1.0);
    }

    pub fn fill_faded(&self, rect: Rect, radius: f32, paint: Paint, opacity: f32) {
        self.fill_across(rect, radius, paint, rect, opacity);
    }

    /// Fills `rect` with a gradient that runs across `across` instead of `rect` itself.
    pub fn fill_across(&self, rect: Rect, radius: f32, paint: Paint, across: Rect, opacity: f32) {
        let Ok(brush) = self.brush(paint, across, opacity) else {
            return;
        };
        let radius = radius.min(rect.w / 2.0).min(rect.h / 2.0);
        unsafe {
            self.target().FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: rect.d2d(),
                    radiusX: radius,
                    radiusY: radius,
                },
                &brush,
            )
        };
    }

    /// A 1 px border inside `rect`.
    pub fn border(&self, rect: Rect, radius: f32, color: Color) {
        let inner = rect.inset(0.5);
        let radius = (radius - 0.5).max(0.0).min(inner.w / 2.0).min(inner.h / 2.0);
        unsafe {
            self.target().DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: inner.d2d(),
                    radiusX: radius,
                    radiusY: radius,
                },
                &self.solid(color),
                1.0,
                None,
            )
        };
    }

    pub fn circle(&self, x: f32, y: f32, radius: f32, paint: Paint) {
        let box_ = Rect::new(x - radius, y - radius, 2.0 * radius, 2.0 * radius);
        let Ok(brush) = self.brush(paint, box_, 1.0) else {
            return;
        };
        unsafe {
            self.target().FillEllipse(
                &D2D1_ELLIPSE {
                    point: Vector2::new(x, y),
                    radiusX: radius,
                    radiusY: radius,
                },
                &brush,
            )
        };
    }

    /// Draws everything after this through `place`.
    pub fn place(&self, place: Matrix3x2) {
        unsafe { self.target().SetTransform(&place) };
    }

    /// The outline through `points`.
    fn outline(&self, points: &[(f32, f32)], closed: bool) -> windows::core::Result<ID2D1PathGeometry> {
        let points: Vec<Vector2> = points.iter().map(|p| Vector2::new(p.0, p.1)).collect();
        unsafe {
            let geometry = self.d2d.CreatePathGeometry()?;
            let sink = geometry.Open()?;
            let (begin, end) = if closed {
                (D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED)
            } else {
                (D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_OPEN)
            };
            sink.BeginFigure(points[0], begin);
            sink.AddLines(&points[1..]);
            sink.EndFigure(end);
            sink.Close()?;
            geometry.cast()
        }
    }

    pub fn polygon(&self, points: &[(f32, f32)], paint: Paint) {
        let box_ = bounds(points);
        if let (Ok(shape), Ok(brush)) = (self.outline(points, true), self.brush(paint, box_, 1.0)) {
            unsafe { self.target().FillGeometry(&shape, &brush, None) };
        }
    }

    /// A line through `points`, with round ends and corners.
    pub fn stroke(&self, points: &[(f32, f32)], closed: bool, paint: Paint, width: f32) {
        let box_ = bounds(points);
        if let (Ok(shape), Ok(brush)) = (self.outline(points, closed), self.brush(paint, box_, 1.0)) {
            unsafe { self.target().DrawGeometry(&shape, &brush, width, &self.round) };
        }
    }

    /// `cover` in `rect`, scaled to its exact pixels first, so it's sharp at any size.
    pub fn picture(&self, cover: &Arc<Cover>, rect: Rect, radius: f32) {
        let side = (rect.w * self.dpi / 96.0).round().max(1.0) as u32;
        let mut kept = self.picture.borrow_mut();
        if !matches!(&*kept, Some((c, s, _)) if Arc::ptr_eq(c, cover) && *s == side) {
            let size = D2D_SIZE_U {
                width: side,
                height: side,
            };
            let properties = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            let pixels = cover.scaled(side as usize);
            let made = unsafe {
                self.target()
                    .CreateBitmap(size, Some(pixels.as_ptr() as *const _), side * 4, &properties)
            };
            *kept = made.ok().map(|bitmap| (cover.clone(), side, bitmap));
        }
        let Some((_, _, bitmap)) = &*kept else { return };
        let scale = rect.w / side as f32;
        unsafe {
            let Ok(brush) = self.target().CreateBitmapBrush(bitmap, None, None) else {
                return;
            };
            brush.SetTransform(&(Matrix3x2::scale(scale, scale) * Matrix3x2::translation(rect.x, rect.y)));
            self.target().FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: rect.d2d(),
                    radiusX: radius,
                    radiusY: radius,
                },
                &brush,
            );
        }
    }

    /// Draws `icon` in `rect`, filled and stroked with `color`.
    pub fn icon(&self, icon: Icon, rect: Rect, color: Color, stroke: f32) {
        let Some((fill, outline)) = self.icons.get(&icon) else {
            return;
        };
        let target = self.target();
        let brush = self.solid(color);
        let scale = rect.w / ICON_BOX;
        unsafe {
            target.SetTransform(&(Matrix3x2::scale(scale, scale) * Matrix3x2::translation(rect.x, rect.y)));
            if let Some(fill) = fill {
                target.FillGeometry(fill, &brush, None);
            }
            if let Some(outline) = outline {
                target.DrawGeometry(outline, &brush, stroke, &self.round);
            }
            target.SetTransform(&Matrix3x2::identity());
        }
    }

    /// A line with round ends.
    pub fn line(&self, from: (f32, f32), to: (f32, f32), color: Color, width: f32) {
        unsafe {
            self.target().DrawLine(
                Vector2::new(from.0, from.1),
                Vector2::new(to.0, to.1),
                &self.solid(color),
                width,
                &self.round,
            )
        };
    }

    pub fn clip(&self, rect: Rect) {
        unsafe {
            self.target()
                .PushAxisAlignedClip(&rect.d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE)
        };
    }

    pub fn unclip(&self) {
        unsafe { self.target().PopAxisAlignedClip() };
    }

    /// Draws `text` in `rect` (its width for wrapping and alignment; its top for the first line).
    pub fn text(&self, text: &str, rect: Rect, layout: Text, paint: Paint) {
        self.text_faded(text, rect, layout, paint, 1.0);
    }

    pub fn text_faded(&self, text: &str, rect: Rect, layout: Text, paint: Paint, opacity: f32) {
        let Some(made) = self.layout(text, layout, rect.w) else {
            return;
        };
        self.drew_text.set(true);
        let box_ = match paint {
            Paint::Solid(_) => rect,
            // The gradient spans the text's own width.
            _ => Rect::new(rect.x, rect.y, self.measure(text, layout, rect.w).0, rect.h),
        };
        let Ok(brush) = self.brush(paint, box_, opacity) else {
            return;
        };
        unsafe {
            self.target().DrawTextLayout(
                Vector2::new(rect.x, rect.y),
                &made,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            )
        };
    }

    fn font(&self, style: Style) -> &Font {
        if style.large() {
            &self.font_large
        } else {
            &self.font
        }
    }

    /// How far below a line's top its baseline sits: the font's height is centred in the line.
    pub fn baseline(&self, style: Style) -> f32 {
        let (size, font) = (style.size(), self.font(style));
        (style.line() - (font.ascent + font.descent) * size) / 2.0 + font.ascent * size
    }

    /// The width and height `text` takes, within `width`.
    pub fn measure(&self, text: &str, layout: Text, width: f32) -> (f32, f32) {
        let Some(made) = self.layout(text, layout, width) else {
            return (0.0, layout.style.line());
        };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        unsafe {
            let _ = made.GetMetrics(&mut metrics);
        }
        (
            metrics.widthIncludingTrailingWhitespace,
            metrics.height.max(layout.style.line()),
        )
    }

    fn format(&mut self, style: Style, wrap: bool) -> windows::core::Result<()> {
        unsafe {
            let format = self.dwrite.CreateTextFormat(
                &self.font(style).family,
                None::<&IDWriteFontCollection>,
                style.weight(),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                style.size(),
                &HSTRING::from("en-us"),
            )?;
            format.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            })?;
            format.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, style.line(), self.baseline(style))?;
            let sign = self.dwrite.CreateEllipsisTrimmingSign(&format)?;
            self.formats.insert((style, wrap), (format, sign));
        }
        Ok(())
    }

    fn layout(&self, text: &str, layout: Text, width: f32) -> Option<IDWriteTextLayout> {
        let flags = layout.ellipsis as u8
            | (layout.wrap as u8) << 1
            | (layout.tabular as u8) << 2
            | (layout.underline as u8) << 3;
        let key = LayoutKey {
            text: text.to_string(),
            style: layout.style,
            align: layout.align,
            flags,
            width: width.to_bits(),
        };
        let frame = self.frame.get();
        if let Some((made, used)) = self.layouts.borrow_mut().get_mut(&key) {
            *used = frame;
            return Some(made.clone());
        }
        let (format, sign) = self.formats.get(&(layout.style, layout.wrap))?;
        let wide: Vec<u16> = text.encode_utf16().collect();
        let all = DWRITE_TEXT_RANGE {
            startPosition: 0,
            length: wide.len() as u32,
        };
        unsafe {
            let made = self
                .dwrite
                .CreateTextLayout(&wide, format, width.max(0.0), f32::MAX)
                .ok()?;
            let _ = made.SetTextAlignment(match layout.align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            if layout.ellipsis {
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                let _ = made.SetTrimming(&trimming, sign);
            }
            if layout.tabular {
                let _ = made.SetTypography(&self.tabular, all);
            }
            if layout.underline {
                let _ = made.SetUnderline(true, all);
            }
            if layout.style.spacing() != 0.0 {
                if let Ok(spaced) = made.cast::<IDWriteTextLayout1>() {
                    let added = layout.style.spacing() * layout.style.size();
                    let _ = spaced.SetCharacterSpacing(0.0, added, 0.0, all);
                }
            }
            self.layouts.borrow_mut().insert(key, (made.clone(), frame));
            Some(made)
        }
    }

    /// A path geometry from an SVG path with the commands the icons use: M, L, H, V, C, A and Z, in
    /// either case.
    fn path(&self, svg: &str) -> windows::core::Result<Option<ID2D1PathGeometry>> {
        if svg.is_empty() {
            return Ok(None);
        }
        unsafe {
            let geometry = self.d2d.CreatePathGeometry()?;
            let sink = geometry.Open()?;
            let mut tokens = Tokens::new(svg);
            let (mut x, mut y) = (0.0f32, 0.0f32);
            let (mut start_x, mut start_y) = (0.0, 0.0);
            let mut open = false;
            while let Some(command) = tokens.command() {
                let relative = command.is_ascii_lowercase();
                let (ox, oy) = if relative { (x, y) } else { (0.0, 0.0) };
                match command.to_ascii_uppercase() {
                    'M' => {
                        if open {
                            sink.EndFigure(D2D1_FIGURE_END_OPEN);
                        }
                        x = ox + tokens.number();
                        y = oy + tokens.number();
                        (start_x, start_y) = (x, y);
                        sink.BeginFigure(Vector2::new(x, y), D2D1_FIGURE_BEGIN_FILLED);
                        open = true;
                    }
                    'L' => {
                        x = ox + tokens.number();
                        y = oy + tokens.number();
                        sink.AddLine(Vector2::new(x, y));
                    }
                    'H' => {
                        x = ox + tokens.number();
                        sink.AddLine(Vector2::new(x, y));
                    }
                    'V' => {
                        y = oy + tokens.number();
                        sink.AddLine(Vector2::new(x, y));
                    }
                    'C' => {
                        let mut point = || Vector2::new(ox + tokens.number(), oy + tokens.number());
                        let curve = D2D1_BEZIER_SEGMENT {
                            point1: point(),
                            point2: point(),
                            point3: point(),
                        };
                        (x, y) = (curve.point3.X, curve.point3.Y);
                        sink.AddBezier(&curve);
                    }
                    'A' => {
                        let (rx, ry, rotation) = (tokens.number(), tokens.number(), tokens.number());
                        let (large, sweep) = (tokens.number() != 0.0, tokens.number() != 0.0);
                        x = ox + tokens.number();
                        y = oy + tokens.number();
                        sink.AddArc(&D2D1_ARC_SEGMENT {
                            point: Vector2::new(x, y),
                            size: D2D_SIZE_F { width: rx, height: ry },
                            rotationAngle: rotation,
                            sweepDirection: if sweep {
                                D2D1_SWEEP_DIRECTION_CLOCKWISE
                            } else {
                                D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE
                            },
                            arcSize: if large {
                                D2D1_ARC_SIZE_LARGE
                            } else {
                                D2D1_ARC_SIZE_SMALL
                            },
                        });
                    }
                    'Z' => {
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        open = false;
                        (x, y) = (start_x, start_y);
                    }
                    _ => {}
                }
                // Repeated coordinates after M are lines; after the others, the same command again.
                while tokens.more_numbers() {
                    let (ox, oy) = if relative { (x, y) } else { (0.0, 0.0) };
                    match command.to_ascii_uppercase() {
                        'H' => x = ox + tokens.number(),
                        'V' => y = oy + tokens.number(),
                        _ => {
                            x = ox + tokens.number();
                            y = oy + tokens.number();
                        }
                    }
                    sink.AddLine(Vector2::new(x, y));
                }
            }
            if open {
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
            sink.Close()?;
            Ok(Some(geometry.into()))
        }
    }
}

fn color(c: Color) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c[0],
        g: c[1],
        b: c[2],
        a: c[3],
    }
}

/// The box around `points`.
fn bounds(points: &[(f32, f32)]) -> Rect {
    let start = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    let (left, top, right, bottom) = points
        .iter()
        .fold(start, |b, p| (b.0.min(p.0), b.1.min(p.1), b.2.max(p.0), b.3.max(p.1)));
    Rect::new(left, top, right - left, bottom - top)
}

/// The font called `name`, or the fallback.
fn font(dwrite: &IDWriteFactory, name: &str) -> windows::core::Result<Font> {
    unsafe {
        let mut fonts = None;
        dwrite.GetSystemFontCollection(&mut fonts, false)?;
        let fonts = fonts.ok_or(windows::core::Error::empty())?;
        for name in [name, FONT_FALLBACK] {
            let family = HSTRING::from(name);
            let (mut index, mut exists) = (0u32, false.into());
            fonts.FindFamilyName(PCWSTR(family.as_ptr()), &mut index, &mut exists)?;
            if !exists.as_bool() {
                continue;
            }
            let font = fonts.GetFontFamily(index)?.GetFirstMatchingFont(
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
            )?;
            let mut metrics = DWRITE_FONT_METRICS::default();
            font.GetMetrics(&mut metrics);
            let em = metrics.designUnitsPerEm as f32;
            return Ok(Font {
                family,
                ascent: metrics.ascent as f32 / em,
                descent: metrics.descent as f32 / em,
            });
        }
        // No Segoe UI at all: DirectWrite falls back on its own.
        Ok(Font {
            family: HSTRING::from(FONT_FALLBACK),
            ascent: 1.08,
            descent: 0.25,
        })
    }
}

/// An SVG path's commands and numbers.
struct Tokens<'a> {
    rest: &'a str,
}

impl<'a> Tokens<'a> {
    fn new(svg: &'a str) -> Tokens<'a> {
        Tokens { rest: svg }
    }

    fn skip(&mut self) {
        self.rest = self.rest.trim_start_matches([' ', ',', '\n']);
    }

    fn command(&mut self) -> Option<char> {
        self.skip();
        let c = self.rest.chars().next()?;
        self.rest = &self.rest[c.len_utf8()..];
        Some(c)
    }

    fn more_numbers(&mut self) -> bool {
        self.skip();
        self.rest
            .starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '.')
    }

    fn number(&mut self) -> f32 {
        self.skip();
        // A number ends at a second sign, a second point after the first, a letter or a separator.
        let mut end = 0;
        let mut seen_point = false;
        for (i, c) in self.rest.char_indices() {
            let sign = (c == '-' || c == '+') && i > 0;
            let point = c == '.' && seen_point;
            if sign || point || !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+') {
                break;
            }
            seen_point |= c == '.';
            end = i + 1;
        }
        let (number, rest) = self.rest.split_at(end);
        self.rest = rest;
        number.parse().unwrap_or(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_svg_numbers() {
        let mut tokens = Tokens::new("M15.5 8.5a5 5 0 0 1 0 7M18.5-6h-3.5z");
        assert_eq!(tokens.command(), Some('M'));
        assert_eq!((tokens.number(), tokens.number()), (15.5, 8.5));
        assert_eq!(tokens.command(), Some('a'));
        let arc: Vec<f32> = (0..7).map(|_| tokens.number()).collect();
        assert_eq!(arc, [5.0, 5.0, 0.0, 0.0, 1.0, 0.0, 7.0]);
        assert_eq!(tokens.command(), Some('M'));
        assert_eq!((tokens.number(), tokens.number()), (18.5, -6.0));
        assert_eq!(tokens.command(), Some('h'));
        assert_eq!(tokens.number(), -3.5);
        assert_eq!(tokens.command(), Some('z'));
        assert_eq!(tokens.command(), None);
    }

    #[test]
    fn reads_colours() {
        assert_eq!(rgb(0xFF8000), [1.0, 128.0 / 255.0, 0.0, 1.0]);
    }
}
