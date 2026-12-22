//! The window's colours, all made from a palette's three (docs/window.md, *The colours*), or a
//! Windows contrast theme's.

use windows::Win32::Graphics::Gdi::{
    GetSysColor, COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_HOTLIGHT, COLOR_WINDOW, COLOR_WINDOWTEXT,
    SYS_COLOR_INDEX,
};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

use super::paint::{mix, rgb, Color, Paint, WHITE};
use crate::cover::Palette;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colors {
    pub background: Color,
    /// Cards, the tabs' strip and the link box, and what a hovered one turns towards.
    pub panel: Color,
    pub panel_lit: Color,
    /// A card's edge: only a contrast theme draws one.
    pub edge: Option<Color>,
    /// The empty part of sliders and bars.
    pub track: Color,
    /// The part of the waveform not played yet, and the part a click would skip over.
    pub wave: Color,
    pub wave_lit: Color,
    pub text: Color,
    pub muted: Color,
    pub placeholder: Color,
    pub error: Color,
    /// Values and the export button's word.
    pub accent: Color,
    /// The export button and the chosen tab.
    pub button: Color,
    pub button_lit: Color,
    pub thumb: Color,
    pub halo: Color,
    /// The gradient's two ends, and what's drawn on it.
    pub one: Color,
    pub two: Color,
    pub on_glow: Color,
    /// The guy's hair.
    pub hair: Color,
}

impl Colors {
    pub fn of(p: Palette) -> Colors {
        let ground = p.background;
        let light = mix(WHITE, p.one, 0.5);
        let muted = mix(mix(WHITE, p.one, 0.25), ground, 0.42);
        let panel = mix(ground, light, 0.075);
        Colors {
            background: ground,
            panel,
            panel_lit: mix(ground, light, 0.115),
            edge: None,
            track: mix(panel, WHITE, 0.10),
            wave: mix(ground, muted, 0.42),
            wave_lit: mix(ground, muted, 0.72),
            text: rgb(0xf4f1f8),
            muted,
            placeholder: mix(ground, muted, 0.85),
            error: rgb(0xfda4af),
            accent: mix(p.one, WHITE, 0.35),
            button: mix(ground, p.one, 0.20),
            button_lit: mix(ground, p.one, 0.28),
            thumb: WHITE,
            halo: [p.one[0], p.one[1], p.one[2], 0.22],
            one: p.one,
            two: p.two,
            on_glow: ground,
            hair: rgb(0x1a1524),
        }
    }

    /// The gradient from left to right.
    pub fn glow(&self) -> Paint {
        Paint::Across(self.one, self.two)
    }

    /// The gradient of filled bars, brightest at their end.
    pub fn filled(&self) -> Paint {
        Paint::Across(self.two, self.one)
    }

    /// The gradient of the round and square buttons.
    pub fn raised(&self, lit: f32) -> Paint {
        if self.edge.is_some() {
            return Paint::Solid(self.one);
        }
        Paint::Corner(mix(self.one, WHITE, 0.25 + 0.2 * lit), mix(self.two, WHITE, 0.2 * lit))
    }

    /// The colours of the contrast theme Windows shows, when one is on.
    pub fn contrast() -> Option<Colors> {
        let mut contrast = HIGHCONTRASTW {
            cbSize: size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        unsafe {
            SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                contrast.cbSize,
                Some(&mut contrast as *mut _ as *mut _),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        }
        .ok()
        .filter(|_| contrast.dwFlags.contains(HCF_HIGHCONTRASTON))?;
        let system = |index: SYS_COLOR_INDEX| {
            let c = unsafe { GetSysColor(index) };
            let byte = |shift: u32| ((c >> shift) & 0xFF) as f32 / 255.0;
            [byte(0), byte(8), byte(16), 1.0]
        };
        let (ground, text, accent) = (system(COLOR_WINDOW), system(COLOR_WINDOWTEXT), system(COLOR_HIGHLIGHT));
        let gray = system(COLOR_GRAYTEXT);
        Some(Colors {
            background: ground,
            panel: ground,
            panel_lit: ground,
            edge: Some(text),
            track: gray,
            wave: gray,
            wave_lit: text,
            text,
            muted: gray,
            placeholder: gray,
            error: system(COLOR_HOTLIGHT),
            accent: text,
            button: ground,
            button_lit: ground,
            thumb: text,
            halo: [0.0; 4],
            one: accent,
            two: accent,
            on_glow: system(COLOR_HIGHLIGHTTEXT),
            hair: ground,
        })
    }

    /// The colours before any song: the contrast theme's, else emo's own.
    pub fn first() -> Colors {
        Colors::contrast().unwrap_or(Colors::of(Palette::EMO))
    }
}
