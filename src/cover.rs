//! A song's cover art (docs/window.md, *The cover*): any picture file as a small square, and the
//! colours the window takes from it.

use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICBitmapSource, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnDemand, WICRect,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};

use crate::ui::paint::{mix, rgb, Color};

/// The kept picture's side, in pixels: more than the window ever shows.
const SIDE: usize = 256;
/// The biggest picture file read.
pub const MAX_BYTES: usize = 20 << 20;

/// A cover with less colour than this is grey, and leaves the window in emo's own colours. It's the
/// root mean square of the pixels' chroma in OKLCh.
const GREY: f32 = 0.03;
/// Hues are counted in this many steps around the circle.
const HUES: usize = 72;
/// A second hue this far from the main one, in steps, with this share of its weight, is used too.
const SECOND_NEAR: usize = 5;
const SECOND_FAR: usize = 16;
const SECOND_SHARE: f32 = 0.25;
/// The lightness and the chroma of the window's three colours.
const ONE: (f32, f32) = (0.86, 0.11);
const TWO: (f32, f32) = (0.74, 0.15);
const BACKGROUND: (f32, f32) = (0.15, 0.012);

/// The three colours everything in the window is made from: its ground, and the gradient's two ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub background: Color,
    pub one: Color,
    pub two: Color,
}

impl Palette {
    /// emo's own: violet to pink.
    pub const EMO: Palette = Palette {
        background: rgb(0x0c0a11),
        one: rgb(0xc4b5fd),
        two: rgb(0xf0abfc),
    };

    /// `self` turned `share` of the way into `to`.
    pub fn towards(self, to: Palette, share: f32) -> Palette {
        Palette {
            background: mix(self.background, to.background, share),
            one: mix(self.one, to.one, share),
            two: mix(self.two, to.two, share),
        }
    }
}

pub struct Cover {
    /// `SIDE` × `SIDE`, blue, green, red and an unused byte each.
    pixels: Vec<u8>,
    pub palette: Palette,
}

impl Cover {
    /// Reads a picture file: its middle square. For a worker thread.
    pub fn read(file: &[u8]) -> Option<Cover> {
        if file.len() > MAX_BYTES {
            return None;
        }
        let pixels = unsafe { middle(file) }.ok()?;
        let palette = palette(&pixels).unwrap_or(Palette::EMO);
        Some(Cover { pixels, palette })
    }

    /// The picture at `side` × `side` pixels, each the average of what it covers.
    pub fn scaled(&self, side: usize) -> Vec<u8> {
        let cells: Vec<(usize, usize)> = (0..side)
            .map(|i| {
                let from = i * SIDE / side;
                (from, ((i + 1) * SIDE).div_ceil(side).clamp(from + 1, SIDE))
            })
            .collect();
        let mut out = Vec::with_capacity(side * side * 4);
        for (top, bottom) in &cells {
            for (left, right) in &cells {
                let count = ((bottom - top) * (right - left)) as u32;
                for channel in 0..4 {
                    let sum: u32 = (*top..*bottom)
                        .flat_map(|y| (*left..*right).map(move |x| (y * SIDE + x) * 4 + channel))
                        .map(|at| self.pixels[at] as u32)
                        .sum();
                    out.push((sum / count) as u8);
                }
            }
        }
        out
    }
}

unsafe fn middle(file: &[u8]) -> windows::core::Result<Vec<u8>> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = wic.CreateStream()?;
        stream.InitializeFromMemory(file)?;
        let decoder = wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
        let frame = decoder.GetFrame(0)?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h)?;
        let side = w.min(h).max(1);
        let square = wic.CreateBitmapClipper()?;
        square.Initialize(
            &frame,
            &WICRect {
                X: ((w - side) / 2) as i32,
                Y: ((h - side) / 2) as i32,
                Width: side as i32,
                Height: side as i32,
            },
        )?;
        let plain = wic.CreateFormatConverter()?;
        plain.Initialize(
            &square,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let small = wic.CreateBitmapScaler()?;
        small.Initialize(&plain, SIDE as u32, SIDE as u32, WICBitmapInterpolationModeFant)?;
        let mut pixels = vec![0u8; SIDE * SIDE * 4];
        let source: IWICBitmapSource = small.into();
        source.CopyPixels(std::ptr::null(), SIDE as u32 * 4, &mut pixels)?;
        Ok(pixels)
    }
}

/// The colours of a picture: its strongest hue, and a second one close to it when it has one.
/// `None` when it's grey.
fn palette(pixels: &[u8]) -> Option<Palette> {
    let mut weights = [0f32; HUES];
    let mut count = 0;
    // Every third pixel tells as much as all of them.
    for p in pixels.chunks_exact(4).step_by(3) {
        let [_, a, b] = to_oklab([p[2], p[1], p[0]].map(|v| v as f32 / 255.0));
        let hue = b.atan2(a).rem_euclid(std::f32::consts::TAU) / std::f32::consts::TAU;
        weights[((hue * HUES as f32) as usize).min(HUES - 1)] += a * a + b * b;
        count += 1;
    }
    if (weights.iter().sum::<f32>() / count.max(1) as f32).sqrt() < GREY {
        return None;
    }
    // A hue's neighbours belong to it.
    let around = |i: usize| -> f32 {
        (0..5)
            .map(|k| weights[(i + HUES + k - 2) % HUES] * [0.3, 0.8, 1.0, 0.8, 0.3][k])
            .sum()
    };
    let main = (0..HUES).max_by(|a, b| around(*a).total_cmp(&around(*b)))?;
    let second = (SECOND_NEAR..=SECOND_FAR)
        .flat_map(|step| [(main + step) % HUES, (main + HUES - step) % HUES])
        .max_by(|a, b| around(*a).total_cmp(&around(*b)))
        .filter(|i| around(*i) >= SECOND_SHARE * around(main))
        .unwrap_or(main);
    let turn = |i: usize| (i as f32 + 0.5) / HUES as f32 * std::f32::consts::TAU;
    Some(Palette {
        background: from_oklch(BACKGROUND, turn(main)),
        one: from_oklch(ONE, turn(second)),
        two: from_oklch(TWO, turn(main)),
    })
}

/// sRGB to OKLab (Ottosson, "A perceptual color space for image processing", 2020).
fn to_oklab(c: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = c.map(|v| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    let l = (0.412_221_47 * r + 0.536_332_54 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

/// A lightness, a chroma and a hue as sRGB, with less chroma where the screen can't show as much.
fn from_oklch((lightness, chroma): (f32, f32), hue: f32) -> Color {
    let mut chroma = chroma;
    loop {
        let (a, b) = (chroma * hue.cos(), chroma * hue.sin());
        let l = (lightness + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
        let m = (lightness - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
        let s = (lightness - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
        let linear = [
            4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
            -1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s,
            -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
        ];
        if linear.iter().all(|v| (-0.001..=1.001).contains(v)) || chroma < 0.005 {
            let [r, g, b] = linear.map(|v| {
                let v = v.clamp(0.0, 1.0);
                if v <= 0.003_130_8 {
                    12.92 * v
                } else {
                    1.055 * v.powf(1.0 / 2.4) - 0.055
                }
            });
            return [r, g, b, 1.0];
        }
        chroma *= 0.94;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(color: impl Fn(usize, usize) -> [u8; 3]) -> Vec<u8> {
        (0..SIDE * SIDE)
            .flat_map(|i| {
                let [r, g, b] = color(i % SIDE, i / SIDE);
                [b, g, r, 255]
            })
            .collect()
    }

    fn hue(c: Color) -> f32 {
        let [_, a, b] = to_oklab([c[0], c[1], c[2]]);
        b.atan2(a).to_degrees().rem_euclid(360.0)
    }

    /// The degrees between two hues.
    fn apart(a: f32, b: f32) -> f32 {
        let d = (a - b).rem_euclid(360.0);
        d.min(360.0 - d)
    }

    #[test]
    fn takes_a_covers_hues() {
        let teal = palette(&picture(|_, _| [20, 120, 110])).unwrap();
        assert!(apart(hue(teal.two), hue(rgb(0x14786e))) < 6.0);
        assert_eq!(hue(teal.one).round(), hue(teal.two).round());
        // A red cover with a third of it orange.
        let dusk = palette(&picture(|x, _| if x < 85 { [240, 160, 60] } else { [190, 40, 50] })).unwrap();
        assert!(apart(hue(dusk.two), hue(rgb(0xbe2832))) < 8.0);
        assert!(apart(hue(dusk.one), hue(rgb(0xf0a03c))) < 12.0);
        // Text sits on the ground, and the ground on the gradient.
        for p in [teal, dusk] {
            assert!(to_oklab([p.background[0], p.background[1], p.background[2]])[0] < 0.2);
            assert!(to_oklab([p.two[0], p.two[1], p.two[2]])[0] > 0.7);
        }
    }

    #[test]
    fn leaves_grey_covers_in_emos_colours() {
        assert!(palette(&picture(|x, y| [((x + y) / 2) as u8; 3])).is_none());
        assert!(palette(&picture(|_, _| [0; 3])).is_none());
    }

    #[test]
    fn reads_a_picture_file() {
        // A 4 × 2 bitmap file: red on the left half, blue on the right; its middle square has both.
        let mut file = b"BM".to_vec();
        file.extend(78u32.to_le_bytes());
        file.extend([0; 4]);
        file.extend(54u32.to_le_bytes());
        file.extend(40u32.to_le_bytes());
        file.extend(4i32.to_le_bytes());
        file.extend(2i32.to_le_bytes());
        file.extend([1, 0, 24, 0]);
        file.extend([0; 24]);
        for _ in 0..2 {
            file.extend([0, 0, 200, 0, 0, 200, 200, 0, 0, 200, 0, 0]);
        }
        let cover = Cover::read(&file).unwrap();
        let small = cover.scaled(16);
        assert_eq!(small.len(), 16 * 16 * 4);
        let row = 8 * 16 * 4;
        assert!(small[row + 2] > 150 && small[row] < 50, "red on the left");
        assert!(
            small[row + 15 * 4] > 150 && small[row + 15 * 4 + 2] < 50,
            "blue on the right"
        );
        assert!(Cover::read(b"not a picture").is_none());
    }

    #[test]
    fn colours_go_there_and_back() {
        for c in [0x123456u32, 0xffeedd, 0x808080, 0xff0000] {
            let from = rgb(c);
            let [l, a, b] = to_oklab([from[0], from[1], from[2]]);
            let back = from_oklch((l, (a * a + b * b).sqrt()), b.atan2(a));
            assert!((0..3).all(|i| (from[i] - back[i]).abs() < 0.01), "{c:x}: {back:?}");
        }
    }
}
