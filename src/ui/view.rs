//! The window's layout and look: every element's place, from the window's width and the app's
//! state, and how each is drawn. The sizes are the old page's CSS (docs/window.md). One list of
//! elements serves drawing, the mouse, the keyboard and UI Automation.

use super::app::{App, Bar, LiveView, StatusKind, Tab};
use super::paint::{rgb, rgba, Align, Color, Icon, Paint, Painter, Rect, Style, Text};

/// The widest the content gets, and its padding inside the window.
const MAIN_MAX: f32 = 440.0;
const MAIN_PAD_X: f32 = 22.0;
const MAIN_PAD_Y: f32 = 24.0;
/// The gap between the page's main blocks, and the extra space under the header.
const GAP: f32 = 14.0;
const HEADER_GAP: f32 = 4.0;
/// The space between the logo and the version beside it.
const VERSION_GAP: f32 = 8.0;
/// Inside a panel: its padding and the gap between its rows.
const PANEL_PAD: f32 = 18.0;
const PANEL_GAP: f32 = 16.0;
const PANEL_RADIUS: f32 = 14.0;
/// Buttons and boxes.
const BOX_RADIUS: f32 = 10.0;
const BOX_PAD_X: f32 = 12.0;
const BOX_PAD_Y: f32 = 10.0;
const BUTTON_PAD_X: f32 = 16.0;
const ICON_BUTTON: f32 = 42.0;
const ICON: f32 = 18.0;
const ICON_STROKE: f32 = 1.8;
const DROP_PAD_Y: f32 = 120.0;
const DROP_RADIUS: f32 = 12.0;
/// The tabs: their pill's padding and each tab's.
const TABS_PAD: f32 = 3.0;
const TAB_PAD_X: f32 = 16.0;
const TAB_PAD_Y: f32 = 6.0;
/// Sliders: the input's height, the track's, the thumb's and its halo's.
const SLIDER_HEIGHT: f32 = 20.0;
const TRACK: f32 = 4.0;
const THUMB: f32 = 14.0;
const HALO: f32 = 4.0;
const SLIDER_ROW_GAP: f32 = 4.0;
const VOLUME_WIDTH: f32 = 76.0;
const VOLUME_GAP: f32 = 6.0;
/// The round play button and its icon.
const PLAY: f32 = 44.0;
const PLAY_ICON: f32 = 22.0;
const TRANSPORT_GAP: f32 = 12.0;
/// Progress bars.
const BAR: f32 = 3.0;
const BAR_RADIUS: f32 = 2.0;
/// The busy bar's moving part: its share of the bar, and the time one sweep takes.
const BUSY_SHARE: f32 = 0.3;
pub const BUSY_SWEEP: f32 = 1.2;
const STATUS_GAP: f32 = 6.0;
const STATUS_ROW_GAP: f32 = 12.0;
/// The spotify tab's waiting message and its dot.
const WAITING_PAD_Y: f32 = 40.0;
const WAITING_GAP: f32 = 6.0;
const DOT: f32 = 8.0;
const DOT_HALO: f32 = 4.0;
const LIVE_GAP: f32 = 8.0;
/// The format select: its text's inset, and its arrow's size, stroke and inset from the right.
const SELECT_PAD_X: f32 = 14.0;
const SELECT_ARROW_W: f32 = 8.0;
const SELECT_ARROW_H: f32 = 4.5;
const SELECT_ARROW_STROKE: f32 = 1.8;
const SELECT_ARROW_RIGHT: f32 = 4.5;
/// The format menu's rows.
const MENU_ROW: f32 = 28.0;
/// The keyboard focus ring: its width and its gap from the element.
const FOCUS_RING: f32 = 2.0;
const FOCUS_GAP: f32 = 2.0;
/// The scroll bar drawn when the content is taller than the window.
const SCROLLBAR: f32 = 4.0;

/// The window's colours: emo's own, or the contrast theme's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colors {
    pub background: Color,
    pub panel: Color,
    pub line: Color,
    pub text: Color,
    pub muted: Color,
    pub error: Color,
    /// Text and icons on the gradient.
    pub on_glow: Color,
    /// A focused or hovered box's border.
    pub focus: Color,
    /// The link box's placeholder, Chromium's colour for one.
    pub placeholder: Color,
    pub drop_hover: Color,
    pub halo: Color,
    pub dot: Color,
    pub dot_halo: Color,
    /// The gradient's two ends.
    pub glow: (Color, Color),
}

impl Colors {
    pub const EMO: Colors = Colors {
        background: rgb(0x121016),
        panel: rgb(0x1b1720),
        line: rgb(0x2b2532),
        text: rgb(0xece8f1),
        muted: rgb(0x8f879a),
        error: rgb(0xfda4af),
        on_glow: rgb(0x1a1320),
        focus: rgb(0x6d5a86),
        placeholder: rgb(0x757575),
        drop_hover: rgb(0x18141d),
        halo: rgba(0xc4b5fd, 0.15),
        dot: rgb(0xf0abfc),
        dot_halo: rgba(0xf0abfc, 0.15),
        glow: (rgb(0xc4b5fd), rgb(0xf0abfc)),
    };
}

/// The elements a click, a key or a screen reader can reach.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Id {
    TabSong,
    TabSpotify,
    Link,
    Load,
    Open,
    Drop,
    Cancel,
    Volume,
    Play,
    Seek,
    Speed,
    Reverb,
    Bass,
    Format,
    FormatMp3,
    FormatWav,
    Export,
    LivePlay,
    LiveSpeed,
    LiveReverb,
    LiveBass,
}

impl Id {
    /// Elements that take keyboard focus, in Tab order.
    pub fn focusable(self) -> bool {
        !matches!(self, Id::Drop | Id::FormatMp3 | Id::FormatWav)
    }

    pub fn is_slider(self) -> bool {
        matches!(
            self,
            Id::Volume | Id::Seek | Id::Speed | Id::Reverb | Id::Bass | Id::LiveSpeed | Id::LiveReverb | Id::LiveBass
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Look {
    Logo,
    TabStrip,
    Tab {
        label: &'static str,
        selected: bool,
    },
    LinkBox {
        focused: bool,
    },
    GlowButton {
        label: &'static str,
        enabled: bool,
    },
    FolderButton,
    /// `lit`: how far the hover highlight has faded in, 0 to 1.
    Drop {
        lit: f32,
    },
    Label {
        text: String,
        layout: Text,
        color: Color,
    },
    TextButton {
        label: &'static str,
    },
    Bar(Bar),
    Panel,
    Speaker,
    Slider {
        fraction: f32,
    },
    Play {
        playing: bool,
    },
    Select {
        label: &'static str,
    },
    Menu,
    MenuItem {
        label: &'static str,
        lit: bool,
    },
    Dot {
        paused: bool,
    },
}

#[derive(Clone, Debug)]
pub struct Element {
    pub id: Option<Id>,
    pub rect: Rect,
    pub look: Look,
    /// What a screen reader calls it; empty for decoration.
    pub name: String,
    /// A text's id for UI Automation: the old page's element id.
    pub key: &'static str,
}

pub struct Frame {
    pub elements: Vec<Element>,
    /// The content's full height; more than the window's when it scrolls.
    pub height: f32,
}

impl Frame {
    pub fn get(&self, id: Id) -> Option<&Element> {
        self.elements.iter().find(|e| e.id == Some(id))
    }

    /// The interactive element at a point, topmost first.
    pub fn hit(&self, x: f32, y: f32) -> Option<Id> {
        self.elements
            .iter()
            .rev()
            .find(|e| e.id.is_some() && e.id != Some(Id::Link) && e.rect.contains(x, y))
            .and_then(|e| e.id)
    }
}

/// Builds the frame for a window `width` wide.
pub fn build(app: &App, painter: &Painter, colors: &Colors, width: f32) -> Frame {
    let mut b = Builder {
        elements: Vec::new(),
        painter,
        colors,
    };
    let main_w = width.min(MAIN_MAX);
    let left = ((width - main_w) / 2.0).max(0.0) + MAIN_PAD_X;
    let inner = (main_w - 2.0 * MAIN_PAD_X).max(0.0);
    let mut y = MAIN_PAD_Y;

    // Header: the logo, and the tabs on the right, centred on the logo's line.
    let logo_h = Style::Logo.line();
    let logo_w = painter.measure("emo", Text::new(Style::Logo), f32::MAX).0;
    b.push(None, Rect::new(left, y, logo_w, logo_h), Look::Logo, "emo");
    // emo's version beside the logo, on its baseline.
    let version = env!("CARGO_PKG_VERSION");
    let version_text = Text::new(Style::Small);
    let version_y = y + painter.baseline(Style::Logo) - painter.baseline(Style::Small);
    b.label(
        version,
        Rect::new(
            left + logo_w + VERSION_GAP,
            version_y,
            b.text_width(version, version_text) + 1.0,
            Style::Small.line(),
        ),
        version_text,
        colors.muted,
    );
    b.keyed("version");
    let tab_text = Text::new(Style::SmallBold);
    let tab_h = Style::SmallBold.line() + 2.0 * TAB_PAD_Y;
    let tab_ws = ["song", "spotify"].map(|t| painter.measure(t, tab_text, f32::MAX).0 + 2.0 * TAB_PAD_X);
    let strip_w = tab_ws[0] + tab_ws[1] + 2.0 * (TABS_PAD + 1.0);
    let strip_h = tab_h + 2.0 * (TABS_PAD + 1.0);
    let strip = Rect::new(left + inner - strip_w, y + (logo_h - strip_h) / 2.0, strip_w, strip_h);
    b.push(None, strip, Look::TabStrip, "");
    let mut tx = strip.x + 1.0 + TABS_PAD;
    for (i, (id, label)) in [(Id::TabSong, "song"), (Id::TabSpotify, "spotify")]
        .into_iter()
        .enumerate()
    {
        let selected = (app.tab == Tab::Song) == (i == 0);
        b.push(
            Some(id),
            Rect::new(tx, strip.y + 1.0 + TABS_PAD, tab_ws[i], tab_h),
            Look::Tab { label, selected },
            label,
        );
        tx += tab_ws[i];
    }
    y += logo_h + HEADER_GAP + GAP;

    match app.tab {
        Tab::Song => y = b.song_tab(app, left, inner, y),
        Tab::Spotify => y = b.spotify_tab(app, left, inner, y),
    }

    Frame {
        elements: b.elements,
        height: y + MAIN_PAD_Y,
    }
}

struct Builder<'a> {
    elements: Vec<Element>,
    painter: &'a Painter,
    colors: &'a Colors,
}

impl Builder<'_> {
    fn push(&mut self, id: Option<Id>, rect: Rect, look: Look, name: &str) {
        self.elements.push(Element {
            id,
            rect,
            look,
            name: name.to_string(),
            key: "",
        });
    }

    /// Gives the last element an id for UI Automation.
    fn keyed(&mut self, key: &'static str) {
        if let Some(last) = self.elements.last_mut() {
            last.key = key;
        }
    }

    fn label(&mut self, text: &str, rect: Rect, layout: Text, color: Color) {
        self.push(
            None,
            rect,
            Look::Label {
                text: text.to_string(),
                layout,
                color,
            },
            text,
        );
    }

    fn text_width(&self, text: &str, layout: Text) -> f32 {
        self.painter.measure(text, layout, f32::MAX).0
    }

    /// The height `text` wraps to in `width`.
    fn wrapped_height(&self, text: &str, layout: Text, width: f32) -> f32 {
        self.painter.measure(text, Text { wrap: true, ..layout }, width).1
    }

    fn song_tab(&mut self, app: &App, left: f32, inner: f32, mut y: f32) -> f32 {
        let c = *self.colors;
        // The link box, the load button and, once a song is in, the folder button.
        let row_h = Style::Body.line() + 2.0 * BOX_PAD_Y + 2.0;
        let load_w = self.text_width("load", Text::new(Style::BodyBold)) + 2.0 * BUTTON_PAD_X;
        let open_w = if app.song.is_some() { ICON_BUTTON + 8.0 } else { 0.0 };
        let box_w = (inner - load_w - 8.0 - open_w).max(0.0);
        self.push(
            Some(Id::Link),
            Rect::new(left, y, box_w, row_h),
            Look::LinkBox {
                focused: app.link_focused,
            },
            "link",
        );
        self.push(
            Some(Id::Load),
            Rect::new(left + box_w + 8.0, y, load_w, row_h),
            Look::GlowButton {
                label: "load",
                enabled: true,
            },
            "load",
        );
        if app.song.is_some() {
            self.push(
                Some(Id::Open),
                Rect::new(left + inner - ICON_BUTTON, y, ICON_BUTTON, row_h),
                Look::FolderButton,
                "open a file",
            );
        }
        y += row_h;

        if app.song.is_none() {
            y += GAP;
            let h = 2.0 * DROP_PAD_Y + Style::Body.line() + 2.0;
            self.push(
                Some(Id::Drop),
                Rect::new(left, y, inner, h),
                Look::Drop {
                    lit: app.drop_lit.value(),
                },
                "drop a song here or open a file",
            );
            y += h;
        }

        if let Some(status) = &app.status {
            y += GAP;
            let text = Text {
                ellipsis: true,
                ..Text::new(Style::Small)
            };
            let color = if status.kind == StatusKind::Error {
                c.error
            } else {
                c.muted
            };
            let cancel_w = if status.cancel {
                self.text_width("cancel", Text::new(Style::Small)) + STATUS_ROW_GAP
            } else {
                0.0
            };
            let line = Style::Small.line();
            let text_h = if status.kind == StatusKind::Error {
                self.wrapped_height(&status.text, Text::new(Style::Small), inner - cancel_w)
            } else {
                line
            };
            let layout = if status.kind == StatusKind::Error {
                Text {
                    wrap: true,
                    ..Text::new(Style::Small)
                }
            } else {
                text
            };
            self.label(
                &status.text,
                Rect::new(left, y, inner - cancel_w, text_h),
                layout,
                color,
            );
            self.keyed("status");
            if status.cancel {
                let w = cancel_w - STATUS_ROW_GAP;
                self.push(
                    Some(Id::Cancel),
                    Rect::new(left + inner - w, y, w, line),
                    Look::TextButton { label: "cancel" },
                    "cancel",
                );
            }
            y += text_h;
            if let Some(mut bar) = status.bar() {
                if let Bar::Fill(_) = bar {
                    bar = Bar::Fill(app.bar_fill.value());
                }
                y += STATUS_GAP;
                self.push(None, Rect::new(left, y, inner, BAR), Look::Bar(bar), "");
                y += BAR;
            }
        }

        if let Some(song) = &app.song {
            y += GAP;
            let panel_top = y;
            let panel_index = self.elements.len();
            self.push(None, Rect::default(), Look::Panel, "");
            let x = left + 1.0 + PANEL_PAD;
            let w = (inner - 2.0 * (1.0 + PANEL_PAD)).max(0.0);
            y += 1.0 + PANEL_PAD;

            // The song's names, and the volume on the right.
            let volume_w = ICON + VOLUME_GAP + VOLUME_WIDTH;
            let names_w = (w - volume_w - TRANSPORT_GAP).max(0.0);
            let title = Text {
                ellipsis: true,
                ..Text::new(Style::Title)
            };
            self.label(
                &song.title,
                Rect::new(x, y, names_w, Style::Title.line()),
                title,
                c.text,
            );
            self.keyed("title");
            let mut names_h = Style::Title.line();
            if !song.subtitle.is_empty() {
                let subtitle = Text {
                    ellipsis: true,
                    ..Text::new(Style::Small)
                };
                self.label(
                    &song.subtitle,
                    Rect::new(x, y + names_h, names_w, Style::Small.line()),
                    subtitle,
                    c.muted,
                );
                self.keyed("subtitle");
                names_h += Style::Small.line();
            }
            let volume_y = y + 2.0;
            let volume_x = x + w - volume_w;
            self.push(None, Rect::new(volume_x, volume_y + 1.0, ICON, ICON), Look::Speaker, "");
            self.push(
                Some(Id::Volume),
                Rect::new(volume_x + ICON + VOLUME_GAP, volume_y, VOLUME_WIDTH, SLIDER_HEIGHT),
                Look::Slider {
                    fraction: app.volume as f32,
                },
                "volume",
            );
            y += names_h.max(SLIDER_HEIGHT + 2.0) + PANEL_GAP;

            // Play, the position, and the times.
            let playing = app.player.playing();
            self.push(
                Some(Id::Play),
                Rect::new(x, y, PLAY, PLAY),
                Look::Play { playing },
                if playing { "pause" } else { "play" },
            );
            let time = app.time_text();
            let time_text = Text {
                tabular: true,
                ..Text::new(Style::Tiny)
            };
            let time_w = self.text_width(&time, time_text);
            let seek_x = x + PLAY + TRANSPORT_GAP;
            let seek_w = (w - PLAY - time_w - 2.0 * TRANSPORT_GAP).max(0.0);
            self.push(
                Some(Id::Seek),
                Rect::new(seek_x, y + (PLAY - SLIDER_HEIGHT) / 2.0, seek_w, SLIDER_HEIGHT),
                Look::Slider {
                    fraction: app.seek_fraction() as f32,
                },
                "position",
            );
            let line = Style::Tiny.line();
            self.label(
                &time,
                Rect::new(x + w - time_w, y + (PLAY - line) / 2.0, time_w, line),
                time_text,
                c.muted,
            );
            self.keyed("time");
            y += PLAY + PANEL_GAP;

            y = self.slider(
                Id::Speed,
                "speed",
                &speed_text(app.speed),
                app.speed_fraction(),
                x,
                w,
                y,
            );
            y += PANEL_GAP;
            y = self.slider(Id::Reverb, "reverb", &percent(app.reverb), app.reverb, x, w, y);
            y += PANEL_GAP;
            y = self.slider(Id::Bass, "bass boost", &percent(app.bass), app.bass, x, w, y);
            y += PANEL_GAP;

            // The format and the export button, on the right.
            let export_w = self.text_width("export", Text::new(Style::BodyBold)) + 2.0 * BUTTON_PAD_X;
            let row_h = Style::Body.line() + 2.0 * BOX_PAD_Y;
            let format = app.format.extension();
            let select_w =
                self.text_width("mp3", Text::new(Style::Body)) + SELECT_PAD_X + ICON + SELECT_ARROW_RIGHT + 4.0;
            let select = Rect::new(x + w - export_w - 8.0 - select_w, y, select_w, row_h);
            self.push(Some(Id::Format), select, Look::Select { label: format }, "format");
            self.push(
                Some(Id::Export),
                Rect::new(x + w - export_w, y, export_w, row_h),
                Look::GlowButton {
                    label: "export",
                    enabled: !app.exporting,
                },
                "export",
            );
            y += row_h + PANEL_PAD + 1.0;
            self.elements[panel_index].rect = Rect::new(left, panel_top, inner, y - panel_top);
            if app.format_open {
                self.menu(select, app);
            }
        }
        y
    }

    /// The format's list, under the select.
    fn menu(&mut self, select: Rect, app: &App) {
        let rect = Rect::new(
            select.x,
            select.bottom() + 4.0,
            select.w.max(80.0),
            2.0 * MENU_ROW + 2.0,
        );
        self.push(None, rect, Look::Menu, "");
        for (i, (id, label)) in [(Id::FormatMp3, "mp3"), (Id::FormatWav, "wav")].into_iter().enumerate() {
            self.push(
                Some(id),
                Rect::new(rect.x + 1.0, rect.y + 1.0 + i as f32 * MENU_ROW, rect.w - 2.0, MENU_ROW),
                Look::MenuItem {
                    label,
                    lit: app.menu_choice == i,
                },
                label,
            );
        }
    }

    /// A named slider with its value on the right. Returns the y under it.
    #[allow(clippy::too_many_arguments)]
    fn slider(&mut self, id: Id, name: &str, value: &str, fraction: f64, x: f32, w: f32, y: f32) -> f32 {
        let c = *self.colors;
        let line = Style::Body.line();
        self.label(name, Rect::new(x, y, w / 2.0, line), Text::new(Style::BodyBold), c.text);
        let value_text = Text {
            align: Align::Right,
            tabular: true,
            ..Text::new(Style::Body)
        };
        self.label(value, Rect::new(x + w / 2.0, y, w / 2.0, line), value_text, c.muted);
        self.keyed(match id {
            Id::Speed => "speed-out",
            Id::Reverb => "reverb-out",
            Id::Bass => "bass-out",
            Id::LiveSpeed => "live-speed-out",
            Id::LiveBass => "live-bass-out",
            _ => "live-reverb-out",
        });
        let y = y + line + SLIDER_ROW_GAP;
        self.push(
            Some(id),
            Rect::new(x, y, w, SLIDER_HEIGHT),
            Look::Slider {
                fraction: fraction as f32,
            },
            name,
        );
        y + SLIDER_HEIGHT
    }

    fn spotify_tab(&mut self, app: &App, left: f32, inner: f32, mut y: f32) -> f32 {
        let c = *self.colors;
        let panel_top = y;
        let panel_index = self.elements.len();
        self.push(None, Rect::default(), Look::Panel, "");
        let x = left + 1.0 + PANEL_PAD;
        let w = (inner - 2.0 * (1.0 + PANEL_PAD)).max(0.0);
        y += 1.0 + PANEL_PAD;

        match &app.live_view {
            LiveView::Waiting => {
                y += WAITING_PAD_Y;
                let heading = Text {
                    align: Align::Center,
                    ..Text::new(Style::Heading)
                };
                let line = Style::Heading.line();
                self.label(
                    "open spotify and play a song",
                    Rect::new(x, y, w, line),
                    heading,
                    c.text,
                );
                self.keyed("live-waiting");
                y += line + WAITING_GAP;
                let body = Text {
                    align: Align::Center,
                    wrap: true,
                    ..Text::new(Style::Body)
                };
                let text = "emo picks it up as soon as it plays.";
                let h = self.wrapped_height(text, body, w);
                self.label(text, Rect::new(x, y, w, h), body, c.muted);
                y += h + WAITING_PAD_Y + PANEL_GAP;
            }
            LiveView::Song { title, artist, playing } => {
                let line = Style::TinyBold.line();
                self.push(
                    None,
                    Rect::new(x, y + (line - DOT) / 2.0, DOT, DOT),
                    Look::Dot { paused: !playing },
                    "",
                );
                let state = if *playing {
                    "playing from spotify"
                } else {
                    "paused in spotify"
                };
                self.label(
                    state,
                    Rect::new(x + DOT + LIVE_GAP, y, w - DOT - LIVE_GAP, line),
                    Text::new(Style::TinyBold),
                    c.muted,
                );
                self.keyed("live-state");
                y += line + PANEL_GAP;
                let title_text = if title.is_empty() { "spotify" } else { title };
                let names = Text {
                    ellipsis: true,
                    ..Text::new(Style::Title)
                };
                self.label(title_text, Rect::new(x, y, w, Style::Title.line()), names, c.text);
                self.keyed("live-title");
                y += Style::Title.line();
                if !artist.is_empty() {
                    let subtitle = Text {
                        ellipsis: true,
                        ..Text::new(Style::Small)
                    };
                    self.label(artist, Rect::new(x, y, w, Style::Small.line()), subtitle, c.muted);
                    self.keyed("live-artist");
                    y += Style::Small.line();
                }
                y += PANEL_GAP;
                self.push(
                    Some(Id::LivePlay),
                    Rect::new(x, y, PLAY, PLAY),
                    Look::Play { playing: *playing },
                    if *playing { "pause" } else { "play" },
                );
                let lead_x = x + PLAY + TRANSPORT_GAP;
                let lead_w = (w - PLAY - TRANSPORT_GAP).max(0.0);
                let line = Style::Tiny.line();
                let lead_h = line + STATUS_GAP + BAR;
                let lead_y = y + (PLAY - lead_h) / 2.0;
                if *playing {
                    let behind = Text {
                        tabular: true,
                        ..Text::new(Style::Tiny)
                    };
                    self.label(
                        &format!("{:.1} s behind spotify", app.behind),
                        Rect::new(lead_x, lead_y, lead_w, line),
                        behind,
                        c.muted,
                    );
                    self.keyed("live-behind");
                }
                let fill = if *playing { app.lead_fraction() } else { 0.0 };
                self.push(
                    None,
                    Rect::new(lead_x, lead_y + line + STATUS_GAP, lead_w, BAR),
                    Look::Bar(Bar::Fill(fill as f32)),
                    "",
                );
                y += PLAY + PANEL_GAP;
            }
        }
        if let Some(error) = &app.live_error {
            let text = Text {
                wrap: true,
                ..Text::new(Style::Small)
            };
            let h = self.wrapped_height(error, text, w);
            self.label(error, Rect::new(x, y, w, h), text, c.error);
            self.keyed("live-error");
            y += h + PANEL_GAP;
        }
        y = self.slider(
            Id::LiveSpeed,
            "speed",
            &speed_text(app.live_speed),
            app.live_speed_fraction(),
            x,
            w,
            y,
        );
        y += PANEL_GAP;
        y = self.slider(
            Id::LiveReverb,
            "reverb",
            &percent(app.live_reverb),
            app.live_reverb,
            x,
            w,
            y,
        );
        y += PANEL_GAP;
        y = self.slider(
            Id::LiveBass,
            "bass boost",
            &percent(app.live_bass),
            app.live_bass,
            x,
            w,
            y,
        );
        y += PANEL_GAP;
        let note = Text {
            wrap: true,
            ..Text::new(Style::Tiny)
        };
        let text = "spotify is turned down in the volume mixer while emo plays it, and spotify's own volume slider sets how loud emo plays it. the song tab turns spotify back up.";
        let h = self.wrapped_height(text, note, w);
        self.label(text, Rect::new(x, y, w, h), note, c.muted);
        y += h + PANEL_PAD + 1.0;
        self.elements[panel_index].rect = Rect::new(left, panel_top, inner, y - panel_top);
        y
    }
}

pub fn speed_text(speed: f64) -> String {
    format!("{speed:.2}×")
}

pub fn percent(value: f64) -> String {
    format!("{}%", (value * 100.0).round())
}

/// Where a slider's thumb sits, and how a pointer's x maps to a fraction.
pub fn slider_fraction(rect: Rect, x: f32) -> f64 {
    let travel = (rect.w - THUMB).max(1.0);
    (((x - rect.x - THUMB / 2.0) / travel) as f64).clamp(0.0, 1.0)
}

/// Draws the frame, scrolled up by `scroll`, in a window `view_w` by `view_h`.
#[allow(clippy::too_many_arguments)]
pub fn paint(
    frame: &Frame,
    painter: &Painter,
    colors: &Colors,
    focus: Option<Id>,
    time: f32,
    scroll: f32,
    view_w: f32,
    view_h: f32,
) {
    let c = colors;
    painter.clear(c.background);
    for element in &frame.elements {
        let r = element.rect.offset(-scroll);
        if r.bottom() < 0.0 || r.y > view_h {
            continue;
        }
        match &element.look {
            Look::Logo => painter.text("emo", r, Text::new(Style::Logo), Paint::Glow),
            Look::TabStrip => {
                painter.fill(r, r.h / 2.0, Paint::Solid(c.panel));
                painter.border(r, r.h / 2.0, c.line, false);
            }
            Look::Tab { label, selected } => {
                if *selected {
                    painter.fill(r, r.h / 2.0, Paint::Glow);
                }
                let color = if *selected { c.on_glow } else { c.muted };
                centered(painter, label, r, Style::SmallBold, color);
            }
            Look::LinkBox { focused } => {
                painter.fill(r, BOX_RADIUS, Paint::Solid(c.panel));
                painter.border(r, BOX_RADIUS, if *focused { c.focus } else { c.line }, false);
            }
            Look::GlowButton { label, enabled } => {
                let opacity = if *enabled { 1.0 } else { 0.5 };
                painter.fill_faded(r, BOX_RADIUS, Paint::Glow, opacity);
                let line = Style::BodyBold.line();
                let text = Text {
                    align: Align::Center,
                    ..Text::new(Style::BodyBold)
                };
                painter.text_faded(
                    label,
                    Rect::new(r.x, r.y + (r.h - line) / 2.0, r.w, line),
                    text,
                    Paint::Solid(c.on_glow),
                    opacity,
                );
            }
            Look::FolderButton => {
                painter.fill(r, BOX_RADIUS, Paint::Solid(c.panel));
                painter.border(r, BOX_RADIUS, c.line, false);
                let icon = Rect::new(r.x + (r.w - ICON) / 2.0, r.y + (r.h - ICON) / 2.0, ICON, ICON);
                painter.icon(Icon::Folder, icon, c.muted, ICON_STROKE);
            }
            Look::Drop { lit } => {
                if *lit > 0.0 {
                    painter.fill(r, DROP_RADIUS, Paint::Solid(mix(c.background, c.drop_hover, *lit)));
                }
                painter.border(r, DROP_RADIUS, mix(c.line, c.focus, *lit), true);
                // "drop a song here or open a file", the last three words underlined.
                let lead = "drop a song here or ";
                let link = "open a file";
                let plain = Text::new(Style::Body);
                let underlined = Text {
                    underline: true,
                    ..plain
                };
                let (lead_w, link_w) = (
                    painter.measure(lead, plain, f32::MAX).0,
                    painter.measure(link, plain, f32::MAX).0,
                );
                let line = Style::Body.line();
                let x = r.x + (r.w - lead_w - link_w) / 2.0;
                let y = r.y + (r.h - line) / 2.0;
                painter.text(lead, Rect::new(x, y, lead_w + 1.0, line), plain, Paint::Solid(c.muted));
                painter.text(
                    link,
                    Rect::new(x + lead_w, y, link_w + 1.0, line),
                    underlined,
                    Paint::Solid(c.muted),
                );
            }
            Look::Label { text, layout, color } => painter.text(text, r, *layout, Paint::Solid(*color)),
            Look::TextButton { label } => {
                let text = Text {
                    underline: true,
                    ..Text::new(Style::Small)
                };
                painter.text(label, r, text, Paint::Solid(c.text));
            }
            Look::Bar(bar) => {
                painter.fill(r, BAR_RADIUS, Paint::Solid(c.line));
                painter.clip(r);
                match bar {
                    Bar::Fill(fraction) => {
                        if *fraction > 0.0 {
                            painter.fill(
                                Rect::new(r.x, r.y, r.w * fraction.min(1.0), r.h),
                                BAR_RADIUS,
                                Paint::Glow,
                            );
                        }
                    }
                    Bar::Busy => {
                        // The page's `busy` animation: a 30% part sliding from -100% to 340% of its
                        // own width, eased in and out.
                        let part = r.w * BUSY_SHARE;
                        let t = (time % BUSY_SWEEP) / BUSY_SWEEP;
                        let eased = ease_in_out(t);
                        let x = r.x + part * (-1.0 + 4.4 * eased);
                        painter.fill(Rect::new(x, r.y, part, r.h), BAR_RADIUS, Paint::Glow);
                    }
                }
                painter.unclip();
            }
            Look::Panel => {
                painter.fill(r, PANEL_RADIUS, Paint::Solid(c.panel));
                painter.border(r, PANEL_RADIUS, c.line, false);
            }
            Look::Speaker => painter.icon(Icon::Speaker, r, c.muted, ICON_STROKE),
            Look::Slider { fraction } => {
                let f = fraction.clamp(0.0, 1.0);
                let track = Rect::new(r.x, r.y + (r.h - TRACK) / 2.0, r.w, TRACK);
                painter.fill(track, TRACK / 2.0, Paint::Solid(c.line));
                if f > 0.0 {
                    // The whole gradient runs across the filled part, as the page's track did.
                    let filled = Rect::new(track.x, track.y, track.w * f, track.h);
                    painter.clip(filled);
                    painter.fill_across(track, TRACK / 2.0, Paint::Glow, filled, 1.0);
                    painter.unclip();
                }
                let cx = r.x + THUMB / 2.0 + f * (r.w - THUMB);
                let cy = r.y + r.h / 2.0;
                painter.circle(cx, cy, THUMB / 2.0 + HALO, Paint::Solid(c.halo));
                painter.circle(cx, cy, THUMB / 2.0, Paint::Solid(c.text));
            }
            Look::Play { playing } => {
                painter.circle(r.x + r.w / 2.0, r.y + r.h / 2.0, r.w / 2.0, Paint::Glow);
                let icon = Rect::new(
                    r.x + (r.w - PLAY_ICON) / 2.0,
                    r.y + (r.h - PLAY_ICON) / 2.0,
                    PLAY_ICON,
                    PLAY_ICON,
                );
                painter.icon(if *playing { Icon::Pause } else { Icon::Play }, icon, c.on_glow, 0.0);
            }
            Look::Select { label } => {
                painter.fill(r, BOX_RADIUS, Paint::Solid(c.background));
                painter.border(r, BOX_RADIUS, c.line, false);
                let line = Style::Body.line();
                painter.text(
                    label,
                    Rect::new(r.x + SELECT_PAD_X, r.y + (r.h - line) / 2.0, r.w, line),
                    Text::new(Style::Body),
                    Paint::Solid(c.text),
                );
                chevron(painter, r, c.text);
            }
            Look::Menu => {
                painter.fill(r, 6.0, Paint::Solid(c.panel));
                painter.border(r, 6.0, c.line, false);
            }
            Look::MenuItem { label, lit } => {
                if *lit {
                    painter.fill(r.inset(2.0), 4.0, Paint::Solid(c.line));
                }
                let line = Style::Body.line();
                painter.text(
                    label,
                    Rect::new(r.x + BOX_PAD_X - 1.0, r.y + (r.h - line) / 2.0, r.w, line),
                    Text::new(Style::Body),
                    Paint::Solid(c.text),
                );
            }
            Look::Dot { paused } => {
                let (cx, cy) = (r.x + DOT / 2.0, r.y + DOT / 2.0);
                if !paused {
                    painter.circle(cx, cy, DOT / 2.0 + DOT_HALO, Paint::Solid(c.dot_halo));
                }
                painter.circle(cx, cy, DOT / 2.0, Paint::Solid(if *paused { c.muted } else { c.dot }));
            }
        }
        if focus.is_some() && element.id == focus {
            focus_ring(painter, element, r, c);
        }
    }
    // A thin scroll bar while the content is taller than the window.
    if frame.height > view_h {
        let share = view_h / frame.height;
        let thumb_h = (view_h * share).max(24.0);
        let top = (scroll / (frame.height - view_h)) * (view_h - thumb_h);
        painter.fill(
            Rect::new(view_w - SCROLLBAR - 2.0, top, SCROLLBAR, thumb_h),
            SCROLLBAR / 2.0,
            Paint::Solid(c.line),
        );
    }
}

fn centered(painter: &Painter, text: &str, r: Rect, style: Style, color: Color) {
    let line = style.line();
    let layout = Text {
        align: Align::Center,
        ..Text::new(style)
    };
    painter.text(
        text,
        Rect::new(r.x, r.y + (r.h - line) / 2.0, r.w, line),
        layout,
        Paint::Solid(color),
    );
}

/// The select's down arrow: Chromium's thin chevron.
fn chevron(painter: &Painter, r: Rect, color: Color) {
    let x = r.right() - SELECT_ARROW_RIGHT - SELECT_ARROW_W;
    let y = r.y + (r.h - SELECT_ARROW_H) / 2.0;
    let middle = (x + SELECT_ARROW_W / 2.0, y + SELECT_ARROW_H);
    painter.line((x, y), middle, color, SELECT_ARROW_STROKE);
    painter.line(middle, (x + SELECT_ARROW_W, y), color, SELECT_ARROW_STROKE);
}

/// The keyboard focus ring around an element.
fn focus_ring(painter: &Painter, element: &Element, r: Rect, c: &Colors) {
    let radius = match element.look {
        Look::Tab { .. } | Look::Play { .. } => r.h / 2.0 + FOCUS_GAP,
        Look::Slider { .. } => SLIDER_HEIGHT / 2.0,
        _ => BOX_RADIUS + FOCUS_GAP,
    };
    let out = FOCUS_GAP + FOCUS_RING;
    let ring = Rect::new(r.x - out, r.y - out, r.w + 2.0 * out, r.h + 2.0 * out);
    painter.border(ring, radius + FOCUS_RING, c.glow.0, false);
    painter.border(ring.inset(1.0), radius + FOCUS_RING - 1.0, c.glow.0, false);
}

/// A CSS timing curve, `cubic-bezier(p1.0, p1.1, p2.0, p2.1)`, at `t` from 0 to 1.
pub fn bezier(t: f32, p1: (f32, f32), p2: (f32, f32)) -> f32 {
    let curve = |s: f32, a: f32, b: f32| 3.0 * (1.0 - s) * (1.0 - s) * s * a + 3.0 * (1.0 - s) * s * s * b + s * s * s;
    // Find s where the curve's x is t, by bisection, then take its y.
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..20 {
        let mid = (lo + hi) / 2.0;
        if curve(mid, p1.0, p2.0) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    curve((lo + hi) / 2.0, p1.1, p2.1)
}

/// CSS's `ease-in-out`.
fn ease_in_out(t: f32) -> f32 {
    bezier(t, (0.42, 0.0), (0.58, 1.0))
}

/// `a` turned `share` of the way into `b`.
fn mix(a: Color, b: Color, share: f32) -> Color {
    let s = share.clamp(0.0, 1.0);
    [0, 1, 2, 3].map(|i| a[i] + (b[i] - a[i]) * s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eases_in_and_out() {
        assert!(ease_in_out(0.0).abs() < 1e-3);
        assert!((ease_in_out(0.5) - 0.5).abs() < 1e-3);
        assert!((ease_in_out(1.0) - 1.0).abs() < 1e-3);
        assert!(ease_in_out(0.1) < 0.1);
    }

    #[test]
    fn maps_a_pointer_to_a_slider() {
        let r = Rect::new(100.0, 0.0, 214.0, 20.0);
        assert_eq!(slider_fraction(r, 107.0), 0.0);
        assert_eq!(slider_fraction(r, 314.0 - 7.0), 1.0);
        assert!((slider_fraction(r, 207.0) - 0.5).abs() < 1e-9);
        assert_eq!(slider_fraction(r, 0.0), 0.0);
    }

    #[test]
    fn writes_values_as_the_page_did() {
        assert_eq!(speed_text(0.8), "0.80×");
        assert_eq!(percent(0.35), "35%");
        assert_eq!(percent(0.0), "0%");
    }
}
