//! The window's layout and look: every element's place, from the window's size and the app's state,
//! and how each is drawn (docs/window.md). One list of elements serves drawing, the mouse, the
//! keyboard and UI Automation.

use super::app::{App, LiveView, Status, StatusKind, Tab};
use super::colors::Colors;
use super::gpu::{Place, Turn};
use super::paint::{mix, Align, Color, Icon, Paint, Painter, Rect, Style, Text, ICON_BOX};

/// The space beside the content, and the widest it gets.
const SIDE: f32 = 22.0;
const CONTENT_MAX: f32 = 416.0;
/// The space under the last row.
const BOTTOM: f32 = 20.0;
/// The header's middle line, and the tabs in it.
const HEADER_MIDDLE: f32 = 32.0;
const VERSION_GAP: f32 = 6.0;
const TABS_HEIGHT: f32 = 34.0;
const TABS_PAD: f32 = 3.0;
const TAB_PAD_X: f32 = 14.0;
/// The rings' part of the window: where it starts, the least height it gets, and the space it
/// takes over the names while it sinks away.
const STAGE_TOP: f32 = 26.0;
const STAGE_MIN: f32 = 110.0;
const STAGE_SINK: f32 = 12.0;
const STAGE_GAP: f32 = 22.0;
/// The size the rings are drawn for, their middle's place in it, and the scales they stay between.
const STAGE_WIDTH: f32 = 460.0;
const STAGE_HEIGHT: f32 = 302.0;
const STAGE_MIDDLE: f32 = 0.56;
const STAGE_SCALE: (f32, f32) = (0.4, 2.6);
/// Him, in the rings' units, and the ring that closes around him while something loads.
const GUY: f32 = 192.0;
const LOADING_RADIUS: f32 = 88.0;
const LOADING_WIDTH: f32 = 5.0;
/// While a load says nothing of how far it is, this share of the ring goes around in this time.
const BUSY_SHARE: f32 = 0.24;
const BUSY_TURN: f32 = 1.4;
/// The rows under the rings and the gaps between them.
const NAMES: f32 = 48.0;
const NAMES_GAP: f32 = 16.0;
const TRANSPORT: f32 = 52.0;
const TRANSPORT_GAP: f32 = 16.0;
const CARD: f32 = 50.0;
const CARD_GAP: f32 = 8.0;
const BAR_GAP: f32 = 10.0;
const BAR: f32 = 40.0;
/// The cover, and the names beside it.
const COVER_RADIUS: f32 = 10.0;
const COVER_GAP: f32 = 14.0;
/// The volume at the end of the names.
const VOLUME: f32 = 70.0;
const VOLUME_HEIGHT: f32 = 20.0;
const SPEAKER: f32 = 22.0;
const VOLUME_GAP: f32 = 7.0;
/// The waveform: its height, and each bar's step and width.
const WAVE: f32 = 34.0;
const WAVE_STEP: f32 = 4.0;
const WAVE_BAR: f32 = 2.4;
const WAVE_LEAST: f32 = 2.5;
/// Cards: their corner, their padding, and the slider in them.
const CARD_RADIUS: f32 = 13.0;
const CARD_PAD: f32 = 14.0;
const CARD_TEXT: f32 = 8.0;
const TRACK: f32 = 5.0;
const TRACK_BOTTOM: f32 = 11.0;
const THUMB: f32 = 6.5;
const THUMB_LIT: f32 = 7.5;
const HALO: f32 = 12.0;
/// How far a slider's own area reaches up from a card's bottom.
const GRAB: f32 = 27.0;
const SMALL_TRACK: f32 = 4.0;
const SMALL_THUMB: f32 = 6.0;
/// The bottom row: the folder button, and the export button with its format.
const BOX_RADIUS: f32 = 12.0;
const FOLDER: f32 = 40.0;
const EXPORT: f32 = 80.0;
const FORMAT: f32 = 68.0;
const ICON: f32 = 18.0;
const ICON_STROKE: f32 = 1.7;
/// The link box's text inset and its arrow button's inset.
const LINK_PAD: f32 = 14.0;
const ARROW_INSET: f32 = 5.0;
const ARROW: f32 = 15.0;
/// The format menu, over its button.
const MENU_ROW: f32 = 32.0;
const MENU_PAD: f32 = 4.0;
/// With no song in: the link box, and the words from the rings down to it.
const LINK_TALL: f32 = 44.0;
const HEADLINE_GAP: f32 = 26.0;
const OPEN_GAP: f32 = 7.0;
const EMPTY_BOTTOM: f32 = 224.0;
const EMPTY_REACH: f32 = 14.0;
/// How far the first song's controls come up as they fade in, and the words before them go up.
const RISE: f32 = 40.0;
/// The share of the way after which the words are gone and the controls begin to show.
const WORDS_GONE: f32 = 0.35;
/// The status line over the rings' lower edge.
const PILL_PAD: (f32, f32) = (14.0, 9.0);
const PILL_GAP: f32 = 10.0;
const PILL_BAR: f32 = 3.0;
const PILL_WORD_GAP: f32 = 12.0;
/// The time one sweep of its busy bar takes, and the moving part's share of it.
const SWEEP: f32 = 1.2;
const SWEEP_SHARE: f32 = 0.3;
/// The spotify tab: the state over the names, the bar of the sound held back.
const STATE_GAP: f32 = 6.0;
const DOT: f32 = 8.0;
const DOT_HALO: f32 = 4.0;
const DOT_GAP: f32 = 8.0;
const BEHIND_BAR: f32 = 4.0;
/// The keyboard focus ring: its width and its gap from the element.
const FOCUS_RING: f32 = 2.0;
const FOCUS_GAP: f32 = 2.0;
/// The scroll bar drawn when the content is taller than the window.
const SCROLLBAR: f32 = 4.0;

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
    Dismiss,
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
    LiveVolume,
    LivePlay,
    LiveSpeed,
    LiveReverb,
    LiveBass,
}

impl Id {
    /// Elements that take keyboard focus, in Tab order.
    pub fn focusable(self) -> bool {
        !matches!(self, Id::FormatMp3 | Id::FormatWav)
    }

    pub fn is_slider(self) -> bool {
        matches!(
            self,
            Id::Volume
                | Id::Seek
                | Id::Speed
                | Id::Reverb
                | Id::Bass
                | Id::LiveVolume
                | Id::LiveSpeed
                | Id::LiveReverb
                | Id::LiveBass
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Look {
    Logo,
    TabStrip,
    /// The ground under the open tab's word.
    TabLit,
    Tab {
        label: &'static str,
        selected: bool,
    },
    LinkBox,
    /// The link box's arrow; `raised` on the gradient while no song is in.
    Arrow {
        raised: bool,
    },
    Folder,
    /// Decoration under other elements.
    Card,
    Cover,
    Label {
        text: String,
        layout: Text,
        color: Color,
    },
    /// Underlined words to press.
    Words {
        label: &'static str,
        style: Style,
    },
    Bar(Bar),
    Speaker,
    /// A card's slider; `tick`: where it stands for nothing changed.
    Slider {
        fraction: f32,
        tick: Option<f32>,
    },
    SmallSlider {
        fraction: f32,
    },
    /// The song's waveform; `over`: where the pointer is on it.
    Wave {
        fraction: f32,
        over: Option<f32>,
    },
    Play {
        playing: bool,
    },
    /// The export button and the format beside it, on one ground.
    Split,
    Export {
        enabled: bool,
    },
    Format {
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

/// How far something is.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Bar {
    Fill(f32),
    /// Working, with no measure of how far.
    Busy,
}

#[derive(Clone, Debug)]
pub struct Element {
    pub id: Option<Id>,
    pub rect: Rect,
    pub look: Look,
    /// What a screen reader calls it; empty for decoration.
    pub name: String,
    /// A text's id for UI Automation.
    pub key: &'static str,
}

impl Element {
    /// A slider's travel: where its lowest value sits, and the length to its highest.
    fn travel(&self) -> (f32, f32) {
        let inset = match self.look {
            Look::Slider { .. } => CARD_PAD + THUMB,
            Look::SmallSlider { .. } => SMALL_THUMB,
            _ => 0.0,
        };
        (self.rect.x + inset, (self.rect.w - 2.0 * inset).max(1.0))
    }

    /// The value under a pointer at `x`, as a share of the slider's range.
    pub fn fraction_at(&self, x: f32) -> f64 {
        let (start, length) = self.travel();
        ((x - start) / length).clamp(0.0, 1.0) as f64
    }
}

pub struct Frame {
    pub elements: Vec<Element>,
    /// The content's full height; more than the window's when it scrolls.
    pub height: f32,
    /// Where the rings go, unscrolled.
    pub stage: Place,
    /// The ring around him while something loads with no song in, and its opacity.
    pub loading: Option<(Bar, f32)>,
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

/// Builds the frame for a window of `width` by `height`.
pub fn build(app: &App, painter: &Painter, colors: &Colors, width: f32, height: f32) -> Frame {
    let w = (width - 2.0 * SIDE).clamp(0.0, CONTENT_MAX);
    let mut b = Builder {
        elements: Vec::new(),
        painter,
        c: *colors,
        x: (width - w) / 2.0,
        w,
        top: 0.0,
    };
    // The rows go from the window's bottom up, and the rings get what's left over them.
    let (song, spotify) = (b.song_height(), b.spotify_height() + STAGE_GAP);
    let rows = match app.tab {
        Tab::Song if app.song.is_none() => EMPTY_BOTTOM,
        Tab::Song => song,
        Tab::Spotify => spotify,
    };
    let content = |rows: f32| height.max(STAGE_TOP + STAGE_MIN + rows);
    let stage = |rows: f32| {
        let stage = Rect::new(0.0, STAGE_TOP, width, content(rows) - rows - STAGE_TOP);
        Place {
            area: Rect::new(0.0, 0.0, width, stage.bottom() + STAGE_SINK),
            centre: (width / 2.0, stage.y + STAGE_MIDDLE * stage.h),
            unit: (width / STAGE_WIDTH)
                .min(stage.h / STAGE_HEIGHT)
                .clamp(STAGE_SCALE.0, STAGE_SCALE.1),
        }
    };
    let content = content(rows);
    b.top = content - rows;
    // While one page takes another's place, the rings glide from their place on it to that on the
    // other.
    let stage = stage(EMPTY_BOTTOM)
        .towards(stage(song), app.filled())
        .towards(stage(spotify), app.page());
    b.header(app);
    let mut loading = None;
    match app.tab {
        Tab::Song if app.song.is_none() => loading = b.empty(app, content).map(|bar| (bar, 1.0)),
        Tab::Song => {
            b.song(app, content);
            let left = 1.0 - app.filled();
            loading = app.last_ring.filter(|_| left > 0.0).map(|bar| (bar, left));
        }
        Tab::Spotify => b.spotify(app, content),
    }
    Frame {
        elements: b.elements,
        height: content,
        stage,
        loading,
    }
}

/// How one page takes another's place at this moment; `None` once the open one stands.
pub fn turn(app: &App, frame: &Frame, width: f32, scroll: f32) -> Option<Turn> {
    // The header is the same on every page.
    let from = HEADER_MIDDLE + TABS_HEIGHT / 2.0 + FOCUS_GAP + FOCUS_RING - scroll;
    if app.turning() {
        let (side, open) = match app.tab {
            Tab::Song => (-1.0, 1.0 - app.page()),
            Tab::Spotify => (1.0, app.page()),
        };
        // As far as the page is wide, so one never lies over the other.
        let way = side * width.min(CONTENT_MAX + 2.0 * SIDE);
        return Some(Turn {
            tabs: true,
            from,
            to: f32::INFINITY,
            open: ((way * (1.0 - open), 0.0), open),
            left: ((-way * open, 0.0), 1.0 - open),
        });
    }
    let fresh = app.fresh();
    if fresh >= 1.0 || app.tab != Tab::Song {
        return None;
    }
    if app.filled() < 1.0 {
        // The first song: the words are gone before the controls are there, so they never mix.
        return Some(Turn {
            tabs: false,
            from,
            to: f32::INFINITY,
            open: (
                (0.0, RISE * (1.0 - fresh)),
                ((fresh - WORDS_GONE) / (1.0 - WORDS_GONE)).max(0.0),
            ),
            left: ((0.0, -RISE * fresh), (1.0 - fresh / WORDS_GONE).max(0.0)),
        });
    }
    // One song after another: only its names and its waveform are others.
    let speed = frame.get(Id::Speed)?.rect.bottom() - CARD - scroll;
    Some(Turn {
        tabs: false,
        from,
        to: speed - TRANSPORT_GAP / 2.0,
        open: ((0.0, 0.0), fresh),
        left: ((0.0, 0.0), 1.0 - fresh),
    })
}

struct Builder<'a> {
    elements: Vec<Element>,
    painter: &'a Painter,
    c: Colors,
    /// The content's left edge and width, and the bottom of the rings' part.
    x: f32,
    w: f32,
    top: f32,
}

fn center(style: Style) -> Text {
    Text {
        align: Align::Center,
        wrap: true,
        ..Text::new(style)
    }
}

fn one_line(style: Style) -> Text {
    Text {
        ellipsis: true,
        ..Text::new(style)
    }
}

fn digits(style: Style, align: Align) -> Text {
    Text {
        align,
        tabular: true,
        ..Text::new(style)
    }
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

    fn label(&mut self, key: &'static str, text: &str, rect: Rect, layout: Text, color: Color) {
        let look = Look::Label {
            text: text.to_string(),
            layout,
            color,
        };
        self.push(None, rect, look, text);
        self.elements.last_mut().unwrap().key = key;
    }

    fn text_width(&self, text: &str, style: Style) -> f32 {
        self.painter.measure(text, Text::new(style), f32::MAX).0
    }

    /// The height `text` wraps to in `width`.
    fn text_height(&self, text: &str, layout: Text, width: f32) -> f32 {
        self.painter.measure(text, Text { wrap: true, ..layout }, width).1
    }

    /// The logo with emo's version, and the tabs on the right.
    fn header(&mut self, app: &App) {
        let logo = Rect::new(
            self.x,
            HEADER_MIDDLE - Style::Logo.line() / 2.0,
            self.text_width("emo", Style::Logo),
            Style::Logo.line(),
        );
        self.push(None, logo, Look::Logo, "emo");
        let version = env!("CARGO_PKG_VERSION");
        let baseline = logo.y + self.painter.baseline(Style::Logo) - self.painter.baseline(Style::Micro);
        self.label(
            "version",
            version,
            Rect::new(
                logo.right() + VERSION_GAP,
                baseline,
                self.text_width(version, Style::Micro) + 1.0,
                Style::Micro.line(),
            ),
            Text::new(Style::Micro),
            self.c.placeholder,
        );
        let tabs = [
            (Id::TabSong, "song", Tab::Song),
            (Id::TabSpotify, "spotify", Tab::Spotify),
        ];
        let widths = tabs.map(|t| self.text_width(t.1, Style::SmallBold) + 2.0 * TAB_PAD_X);
        let strip_w = widths[0] + widths[1] + 2.0 * TABS_PAD;
        let strip = Rect::new(
            self.x + self.w - strip_w,
            HEADER_MIDDLE - TABS_HEIGHT / 2.0,
            strip_w,
            TABS_HEIGHT,
        );
        self.push(None, strip, Look::TabStrip, "");
        let mut x = strip.x + TABS_PAD;
        let page = app.page();
        let lit = Rect::new(
            x + widths[0] * page,
            strip.y + TABS_PAD,
            widths[0] + (widths[1] - widths[0]) * page,
            TABS_HEIGHT - 2.0 * TABS_PAD,
        );
        self.push(None, lit, Look::TabLit, "");
        for ((id, label, tab), w) in tabs.into_iter().zip(widths) {
            let selected = app.tab == tab;
            self.push(
                Some(id),
                Rect::new(x, strip.y + TABS_PAD, w, TABS_HEIGHT - 2.0 * TABS_PAD),
                Look::Tab { label, selected },
                label,
            );
            x += w;
        }
    }

    // The song tab with no song in ----------------------------------------------------------------

    /// Returns the ring that closes around him.
    fn empty(&mut self, app: &App, bottom: f32) -> Option<Bar> {
        let (x, w, c) = (self.x, self.w, self.c);
        let link = Rect::new(x, bottom - BOTTOM - LINK_TALL, w, LINK_TALL);
        self.link_box(link, true);
        let y = self.top + HEADLINE_GAP;
        let status = app.status.as_ref();
        if let Some(status) = status.filter(|s| matches!(s.kind, StatusKind::Busy | StatusKind::Progress)) {
            // What's going on takes the place of the words.
            let layout = center(Style::Title);
            let h = self.text_height(&status.text, layout, w);
            self.label("status", &status.text, Rect::new(x, y, w, h), layout, c.text);
            let mut under = y + h + OPEN_GAP;
            let bar = app.bar(status);
            if let Bar::Fill(share) = bar {
                let line = Style::BodyBold.line();
                let layout = digits(Style::BodyBold, Align::Center);
                self.label(
                    "percent",
                    &percent(share as f64),
                    Rect::new(x, under, w, line),
                    layout,
                    c.accent,
                );
                under += line + OPEN_GAP;
            }
            if status.cancel {
                self.words(Id::Cancel, "cancel", Style::Small, x + w / 2.0, under);
            }
            return Some(bar);
        }
        let headline = if app.dragging_over {
            "let go to play it"
        } else {
            "drop a song here"
        };
        let (big, small) = (Style::Headline.line(), Style::Body.line());
        self.label("", headline, Rect::new(x, y, w, big), center(Style::Headline), c.text);
        // Anywhere on the words opens a file.
        self.push(
            Some(Id::Drop),
            Rect::new(x, y - EMPTY_REACH, w, big + OPEN_GAP + small + 2.0 * EMPTY_REACH),
            Look::Words {
                label: "or open a file",
                style: Style::Body,
            },
            "drop a song here or open a file",
        );
        if let Some(status) = status {
            let layout = center(Style::Small);
            let h = self.text_height(&status.text, layout, w);
            let color = if status.kind == StatusKind::Error {
                c.error
            } else {
                c.muted
            };
            let y = link.y - BAR_GAP - h;
            self.label("status", &status.text, Rect::new(x, y, w, h), layout, color);
        }
        None
    }

    /// The link box with its arrow button inside.
    fn link_box(&mut self, r: Rect, raised: bool) {
        self.push(Some(Id::Link), r, Look::LinkBox, "link");
        let side = r.h - 2.0 * ARROW_INSET;
        self.push(
            Some(Id::Load),
            Rect::new(r.right() - ARROW_INSET - side, r.y + ARROW_INSET, side, side),
            Look::Arrow { raised },
            "load",
        );
    }

    /// Underlined words to press, centred on `middle`.
    fn words(&mut self, id: Id, label: &'static str, style: Style, middle: f32, y: f32) {
        let w = self.text_width(label, style) + 1.0;
        self.push(
            Some(id),
            Rect::new(middle - w / 2.0, y, w, style.line()),
            Look::Words { label, style },
            label,
        );
    }

    // The song tab --------------------------------------------------------------------------------

    fn song_height(&self) -> f32 {
        BOTTOM + BAR + BAR_GAP + 2.0 * CARD + CARD_GAP + TRANSPORT_GAP + TRANSPORT + NAMES_GAP + NAMES + STAGE_GAP
    }

    fn song(&mut self, app: &App, bottom: f32) {
        let (x, w, c) = (self.x, self.w, self.c);
        let Some(song) = &app.song else { return };
        // Drawn from the bottom up, and listed from the top down, the order Tab goes in.
        let bar = bottom - BOTTOM - BAR;
        let pair = bar - BAR_GAP - CARD;
        let speed = pair - CARD_GAP - CARD;
        let transport = speed - TRANSPORT_GAP - TRANSPORT;
        let names = transport - NAMES_GAP - NAMES;

        if let Some(status) = &app.status {
            self.pill(app, status, names - PILL_GAP);
        }
        let volume = (Id::Volume, app.volume);
        self.names(app, &song.names.title, &song.names.subtitle, volume, names);

        let playing = app.player.playing();
        self.play(Id::Play, playing, transport);
        let (sx, sw) = self.beside_play();
        self.push(
            Some(Id::Seek),
            Rect::new(sx, transport - 1.0, sw, WAVE),
            Look::Wave {
                fraction: app.seek_fraction() as f32,
                over: app.seek_over,
            },
            "position",
        );
        let (position, duration) = app.times();
        let line = Style::Tiny.line();
        let times = Rect::new(sx, transport + TRANSPORT - line + 1.0, sw, line);
        self.label("time", &position, times, digits(Style::Tiny, Align::Left), c.text);
        self.label("duration", &duration, times, digits(Style::Tiny, Align::Right), c.muted);

        self.slider(
            Id::Speed,
            "speed",
            &speed_text(app.speed),
            app.speed_fraction(),
            Some(app.normal_speed()),
            Rect::new(x, speed, w, CARD),
        );
        self.pair((Id::Reverb, app.reverb), (Id::Bass, app.bass), pair);

        // In on the left, out on the right.
        let export = EXPORT + FORMAT;
        let link_w = w - export - FOLDER - 2.0 * CARD_GAP;
        self.link_box(Rect::new(x, bar, link_w, BAR), false);
        self.push(
            Some(Id::Open),
            Rect::new(x + link_w + CARD_GAP, bar, FOLDER, BAR),
            Look::Folder,
            "open a file",
        );
        let ex = x + w - export;
        self.push(None, Rect::new(ex, bar, export, BAR), Look::Split, "");
        self.push(
            Some(Id::Export),
            Rect::new(ex, bar, EXPORT, BAR),
            Look::Export {
                enabled: !app.exporting,
            },
            "export",
        );
        let format = Rect::new(ex + EXPORT, bar, FORMAT, BAR);
        self.push(
            Some(Id::Format),
            format,
            Look::Format {
                label: app.format.extension(),
            },
            "format",
        );
        if app.format_open {
            self.menu(format, app);
        }
    }

    /// The cover, title and artist, and the volume at the end of the title's line.
    fn names(&mut self, app: &App, title: &str, subtitle: &str, volume: (Id, f64), y: f32) {
        let (mut x, c) = (self.x, self.c);
        let mut room = self.w - VOLUME - VOLUME_GAP - SPEAKER - COVER_GAP;
        if app.cover().is_some() {
            self.push(None, Rect::new(x, y, NAMES, NAMES), Look::Cover, "");
            x += NAMES + COVER_GAP;
            room -= NAMES + COVER_GAP;
        }
        let live = app.tab == Tab::Spotify;
        let line = Style::Title.line();
        // A title alone sits in the middle of the row.
        let top = if subtitle.is_empty() {
            y + (NAMES - line) / 2.0
        } else {
            y
        };
        self.label(
            if live { "live-title" } else { "title" },
            title,
            Rect::new(x, top, room.max(0.0), line),
            one_line(Style::Title),
            c.text,
        );
        if !subtitle.is_empty() {
            let w = self.x + self.w - x;
            self.label(
                if live { "live-artist" } else { "subtitle" },
                subtitle,
                Rect::new(x, y + line, w, Style::Small.line()),
                one_line(Style::Small),
                c.muted,
            );
        }
        self.volume(volume.0, volume.1, top);
    }

    /// The speaker and the volume slider, in the middle of a title's line that starts at `y`.
    fn volume(&mut self, id: Id, volume: f64, y: f32) {
        let line = Style::Title.line();
        let x = self.x + self.w - VOLUME;
        self.push(
            None,
            Rect::new(x - VOLUME_GAP - SPEAKER, y + (line - SPEAKER) / 2.0, SPEAKER, SPEAKER),
            Look::Speaker,
            "",
        );
        self.push(
            Some(id),
            Rect::new(x, y + (line - VOLUME_HEIGHT) / 2.0, VOLUME, VOLUME_HEIGHT),
            Look::SmallSlider {
                fraction: volume as f32,
            },
            "volume",
        );
    }

    fn play(&mut self, id: Id, playing: bool, y: f32) {
        self.push(
            Some(id),
            Rect::new(self.x, y, TRANSPORT, TRANSPORT),
            Look::Play { playing },
            if playing { "pause" } else { "play" },
        );
    }

    /// The left edge and the width of what sits beside the play button.
    fn beside_play(&self) -> (f32, f32) {
        let by = TRANSPORT + TRANSPORT_GAP;
        (self.x + by, (self.w - by).max(0.0))
    }

    /// A card with a name, its value and its slider.
    fn slider(&mut self, id: Id, name: &str, value: &str, fraction: f64, tick: Option<f64>, card: Rect) {
        self.push(None, card, Look::Card, "");
        let line = Style::SmallBold.line();
        let text = Rect::new(
            card.x + CARD_PAD,
            card.y + CARD_TEXT,
            (card.w - 2.0 * CARD_PAD).max(0.0),
            line,
        );
        self.label("", name, text, Text::new(Style::SmallBold), self.c.text);
        let key = match id {
            Id::Speed => "speed-out",
            Id::Reverb => "reverb-out",
            Id::Bass => "bass-out",
            Id::LiveSpeed => "live-speed-out",
            Id::LiveBass => "live-bass-out",
            _ => "live-reverb-out",
        };
        self.label(key, value, text, digits(Style::SmallBold, Align::Right), self.c.accent);
        self.push(
            Some(id),
            Rect::new(card.x, card.bottom() - GRAB, card.w, GRAB),
            Look::Slider {
                fraction: fraction as f32,
                tick: tick.map(|t| t as f32),
            },
            name,
        );
    }

    /// The reverb and the bass boost, side by side.
    fn pair(&mut self, reverb: (Id, f64), bass: (Id, f64), y: f32) {
        let half = (self.w - CARD_GAP) / 2.0;
        for (i, (name, (id, value))) in [("reverb", reverb), ("bass boost", bass)].into_iter().enumerate() {
            let x = self.x + i as f32 * (half + CARD_GAP);
            self.slider(id, name, &percent(value), value, None, Rect::new(x, y, half, CARD));
        }
    }

    /// The status line, its bottom at `bottom`: it floats over the rings, so nothing moves for it.
    fn pill(&mut self, app: &App, status: &Status, bottom: f32) {
        let word = match status.kind {
            _ if status.cancel => Some((Id::Cancel, "cancel")),
            StatusKind::Error => Some((Id::Dismiss, "ok")),
            _ => None,
        };
        let bar = matches!(status.kind, StatusKind::Busy | StatusKind::Progress).then(|| app.bar(status));
        self.notice(
            "status",
            &status.text,
            status.kind == StatusKind::Error,
            word,
            bar,
            bottom,
        );
    }

    fn notice(
        &mut self,
        key: &'static str,
        text: &str,
        error: bool,
        word: Option<(Id, &'static str)>,
        bar: Option<Bar>,
        bottom: f32,
    ) {
        let (pad_x, pad_y) = PILL_PAD;
        let word_w = word.map_or(0.0, |(_, label)| self.text_width(label, Style::Small) + 1.0);
        let gap = if word.is_some() { PILL_WORD_GAP } else { 0.0 };
        let room = (self.w - 2.0 * pad_x - word_w - gap).max(0.0);
        let layout = if error {
            Text {
                wrap: true,
                ..Text::new(Style::Small)
            }
        } else {
            one_line(Style::Small)
        };
        let text_h = if error {
            self.text_height(text, layout, room)
        } else {
            Style::Small.line()
        };
        let h = text_h + 2.0 * pad_y + if bar.is_some() { PILL_BAR + 3.0 } else { 0.0 };
        let r = Rect::new(self.x, bottom - h, self.w, h);
        self.push(None, r, Look::Card, "");
        let color = if error { self.c.error } else { self.c.text };
        self.label(
            key,
            text,
            Rect::new(r.x + pad_x, r.y + pad_y, room, text_h),
            layout,
            color,
        );
        if let Some((id, label)) = word {
            self.words(id, label, Style::Small, r.right() - pad_x - word_w / 2.0, r.y + pad_y);
        }
        if let Some(bar) = bar {
            let y = r.bottom() - pad_y - PILL_BAR + 2.0;
            self.push(
                None,
                Rect::new(r.x + pad_x, y, r.w - 2.0 * pad_x, PILL_BAR),
                Look::Bar(bar),
                "",
            );
        }
    }

    /// The format's list, over its button.
    fn menu(&mut self, button: Rect, app: &App) {
        let h = 2.0 * MENU_ROW + 2.0 * MENU_PAD;
        let rect = Rect::new(button.x, button.y - 6.0 - h, button.w, h);
        self.push(None, rect, Look::Menu, "");
        for (i, (id, label)) in [(Id::FormatMp3, "mp3"), (Id::FormatWav, "wav")].into_iter().enumerate() {
            self.push(
                Some(id),
                Rect::new(
                    rect.x + MENU_PAD,
                    rect.y + MENU_PAD + i as f32 * MENU_ROW,
                    rect.w - 2.0 * MENU_PAD,
                    MENU_ROW,
                ),
                Look::MenuItem {
                    label,
                    lit: app.menu_choice == i,
                },
                label,
            );
        }
    }

    // The spotify tab -----------------------------------------------------------------------------

    fn spotify_height(&self) -> f32 {
        BOTTOM
            + 2.0 * CARD
            + CARD_GAP
            + TRANSPORT_GAP
            + TRANSPORT
            + NAMES_GAP
            + NAMES
            + STATE_GAP
            + Style::TinyBold.line()
    }

    fn spotify(&mut self, app: &App, bottom: f32) {
        let (x, w, c) = (self.x, self.w, self.c);
        let pair = bottom - BOTTOM - CARD;
        let speed = pair - CARD_GAP - CARD;
        let transport = speed - TRANSPORT_GAP - TRANSPORT;
        let names = transport - NAMES_GAP - NAMES;
        let state = names - STATE_GAP - Style::TinyBold.line();
        if let Some(error) = &app.live_error {
            self.notice("live-error", error, true, None, None, state - PILL_GAP);
        }
        match &app.live_view {
            LiveView::Waiting => {
                let (big, small) = (center(Style::Title), center(Style::Body));
                let words = "open spotify and play a song";
                let h = self.text_height(words, big, w);
                let y = state + (speed - TRANSPORT_GAP - state - h - OPEN_GAP - Style::Body.line()) / 2.0;
                self.label("live-waiting", words, Rect::new(x, y, w, h), big, c.text);
                self.label(
                    "",
                    "emo picks it up as soon as it plays.",
                    Rect::new(x, y + h + OPEN_GAP, w, Style::Body.line()),
                    small,
                    c.muted,
                );
            }
            LiveView::Song { title, artist, playing } => {
                let line = Style::TinyBold.line();
                self.push(
                    None,
                    Rect::new(x, state + (line - DOT) / 2.0, DOT, DOT),
                    Look::Dot { paused: !playing },
                    "",
                );
                let words = if *playing {
                    "playing from spotify"
                } else {
                    "paused in spotify"
                };
                self.label(
                    "live-state",
                    words,
                    Rect::new(x + DOT + DOT_GAP, state, w - DOT - DOT_GAP, line),
                    Text::new(Style::TinyBold),
                    c.muted,
                );
                let title = if title.is_empty() { "spotify" } else { title };
                self.names(app, title, artist, (Id::LiveVolume, app.live_volume), names);
                self.play(Id::LivePlay, *playing, transport);
                let (bx, bw) = self.beside_play();
                let line = Style::Tiny.line();
                let y = transport + (TRANSPORT - line - STATE_GAP - BEHIND_BAR) / 2.0;
                if *playing {
                    self.label(
                        "live-behind",
                        &format!("{:.1} s behind spotify", app.behind),
                        Rect::new(bx, y, bw, line),
                        digits(Style::Tiny, Align::Left),
                        c.muted,
                    );
                }
                let held = if *playing { app.lead_fraction() } else { 0.0 };
                self.push(
                    None,
                    Rect::new(bx, y + line + STATE_GAP, bw, BEHIND_BAR),
                    Look::Bar(Bar::Fill(held as f32)),
                    "",
                );
            }
        }
        self.slider(
            Id::LiveSpeed,
            "speed",
            &speed_text(app.live_speed),
            app.live_speed_fraction(),
            None,
            Rect::new(x, speed, w, CARD),
        );
        self.pair((Id::LiveReverb, app.live_reverb), (Id::LiveBass, app.live_bass), pair);
    }
}

pub fn speed_text(speed: f64) -> String {
    format!("{speed:.2}×")
}

pub fn percent(value: f64) -> String {
    format!("{}%", (value * 100.0).round())
}

/// What the drawing needs beyond the frame.
pub struct Now<'a> {
    pub app: &'a App,
    /// The keyboard's focus, when it shows.
    pub focus: Option<Id>,
    /// Seconds emo has run.
    pub time: f32,
    pub scroll: f32,
    /// The window's size.
    pub view: (f32, f32),
}

/// Him and the ring around him, between the rings and the controls.
pub fn paint_middle(frame: &Frame, painter: &Painter, c: &Colors, pose: super::guy::Pose, time: f32, scroll: f32) {
    let Place { centre, unit, .. } = frame.stage;
    let middle = (centre.0, centre.1 - scroll);
    super::guy::draw(painter, middle, GUY * unit, pose, (c.one, c.two), c.hair);
    let Some((bar, opacity)) = frame.loading else { return };
    let faded = |[red, green, blue, alpha]: Color| [red, green, blue, alpha * opacity];
    let arc = |from: f32, share: f32, paint: Paint| {
        let points: Vec<(f32, f32)> = (0..=(120.0 * share).ceil() as usize)
            .map(|i| {
                let turn = from + (i as f32 / 120.0).min(share) - 0.25;
                let angle = turn * std::f32::consts::TAU;
                let radius = LOADING_RADIUS * unit;
                (middle.0 + radius * angle.cos(), middle.1 + radius * angle.sin())
            })
            .collect();
        painter.stroke(&points, false, paint, LOADING_WIDTH * unit);
    };
    arc(0.0, 1.0, Paint::Solid(faded(mix(c.background, c.one, 0.22))));
    let bright = Paint::Corner(faded(mix(c.one, super::paint::WHITE, 0.3)), faded(c.two));
    match bar {
        Bar::Fill(share) if share > 0.0 => arc(0.0, share.min(1.0), bright),
        Bar::Fill(_) => {}
        Bar::Busy => arc(time / BUSY_TURN % 1.0, BUSY_SHARE, bright),
    }
}

/// Draws the controls, scrolled up by `now.scroll`.
pub fn paint(frame: &Frame, painter: &Painter, c: &Colors, now: &Now) {
    let app = now.app;
    for element in &frame.elements {
        let r = element.rect.offset(-now.scroll);
        if r.bottom() < 0.0 || r.y > now.view.1 {
            continue;
        }
        let lit = element.id.map_or(0.0, |id| app.lights.of(id));
        let down = element.id.is_some() && app.pressed == element.id && app.hover == element.id;
        match &element.look {
            Look::Logo => painter.text("emo", r, Text::new(Style::Logo), c.glow()),
            Look::TabStrip => card(painter, c, r, r.h / 2.0, c.panel),
            Look::TabLit => {
                let ground = if c.edge.is_some() { c.one } else { c.button_lit };
                painter.fill(r, r.h / 2.0, Paint::Solid(ground));
            }
            Look::Tab { label, selected } => {
                let page = app.page();
                let open = if element.id == Some(Id::TabSpotify) {
                    page
                } else {
                    1.0 - page
                };
                let color = match (selected, c.edge) {
                    (true, Some(_)) => c.on_glow,
                    _ => mix(c.muted, c.text, lit.max(open)),
                };
                centered(painter, label, r, Style::SmallBold, color);
            }
            Look::LinkBox => {
                card(painter, c, r, BOX_RADIUS, c.panel);
                if app.link_focused {
                    painter.border(r, BOX_RADIUS, mix(c.panel, c.one, 0.5));
                }
                // The edit control covers its words, but while the page slides it's hidden.
                let ((words, hint), inner) = (app.win.link_words(), link_text(r));
                let color = if hint { c.placeholder } else { c.text };
                painter.clip(inner);
                painter.text(&words, inner, Text::new(Style::Body), Paint::Solid(color));
                painter.unclip();
            }
            Look::Arrow { raised } => {
                let radius = BOX_RADIUS - ARROW_INSET + 1.0;
                let color = if *raised {
                    painter.fill(r, radius, c.raised(lit));
                    c.on_glow
                } else {
                    painter.fill_faded(r, radius, Paint::Solid(c.button_lit), lit);
                    mix(c.muted, c.text, lit)
                };
                painter.icon(Icon::Arrow, middle(r, ARROW), color, 2.0);
            }
            Look::Folder => {
                card(painter, c, r, BOX_RADIUS, mix(c.panel, c.button_lit, lit));
                painter.icon(
                    Icon::Folder,
                    middle(r, ICON),
                    mix(c.muted, c.text, 0.6 + 0.4 * lit),
                    ICON_STROKE,
                );
            }
            Look::Card => card(painter, c, r, CARD_RADIUS, c.panel),
            Look::Cover => {
                if let Some(cover) = app.cover() {
                    painter.picture(cover, r, COVER_RADIUS);
                }
            }
            Look::Label { text, layout, color } => painter.text(text, r, *layout, Paint::Solid(*color)),
            Look::Words { label, style } => {
                let text = Text {
                    align: Align::Center,
                    underline: true,
                    ..Text::new(*style)
                };
                // The words sit at the bottom of a bigger area to press.
                let inset = if element.id == Some(Id::Drop) { EMPTY_REACH } else { 0.0 };
                let y = r.bottom() - inset - style.line();
                painter.text(
                    label,
                    Rect::new(r.x, y, r.w, style.line()),
                    text,
                    Paint::Solid(mix(c.muted, c.text, lit)),
                );
            }
            Look::Bar(bar) => {
                painter.fill(r, r.h / 2.0, Paint::Solid(c.track));
                match bar {
                    Bar::Fill(share) if *share > 0.0 => {
                        let filled = Rect::new(r.x, r.y, r.w * share.min(1.0), r.h);
                        painter.fill(filled, r.h / 2.0, c.filled());
                    }
                    Bar::Fill(_) => {}
                    Bar::Busy => {
                        let part = r.w * SWEEP_SHARE;
                        let t = now.time / SWEEP % 1.0;
                        let x = r.x - part + (r.w + part) * t * t * (3.0 - 2.0 * t);
                        painter.clip(r);
                        painter.fill(Rect::new(x, r.y, part, r.h), r.h / 2.0, c.filled());
                        painter.unclip();
                    }
                }
            }
            Look::Speaker => speaker(painter, r, now.app.speaker, c.muted),
            Look::Slider { fraction, tick } => {
                let (start, length) = element.travel();
                let y = r.bottom() - TRACK_BOTTOM - TRACK;
                let track = Rect::new(r.x + CARD_PAD, y, r.w - 2.0 * CARD_PAD, TRACK);
                painter.fill(track, TRACK / 2.0, Paint::Solid(c.track));
                if let Some(tick) = tick {
                    let x = start + tick * length;
                    painter.fill(
                        Rect::new(x - 1.0, y - 1.5, 2.0, TRACK + 3.0),
                        1.0,
                        Paint::Solid(c.muted),
                    );
                }
                let (x, middle) = (start + fraction.clamp(0.0, 1.0) * length, y + TRACK / 2.0);
                if *fraction > 0.0 {
                    painter.fill(Rect::new(track.x, y, x - track.x, TRACK), TRACK / 2.0, c.filled());
                }
                thumb(painter, c, (x, middle), THUMB + (THUMB_LIT - THUMB) * lit, lit);
            }
            Look::SmallSlider { fraction } => {
                let (start, length) = element.travel();
                let y = r.y + (r.h - SMALL_TRACK) / 2.0;
                painter.fill(Rect::new(r.x, y, r.w, SMALL_TRACK), 2.0, Paint::Solid(c.track));
                let x = start + fraction.clamp(0.0, 1.0) * length;
                painter.fill(
                    Rect::new(r.x, y, x - r.x, SMALL_TRACK),
                    2.0,
                    Paint::Solid(mix(c.muted, c.accent, lit)),
                );
                thumb(painter, c, (x, r.y + r.h / 2.0), SMALL_THUMB, lit);
            }
            Look::Wave { fraction, over } => {
                if let Some(song) = &app.song {
                    wave(painter, c, r, &song.wave, *fraction, *over);
                }
            }
            Look::Play { playing } => {
                let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
                let size = r.w / 2.0 * if down { 0.95 } else { 1.0 };
                painter.circle(x, y, size, c.raised(lit));
                let icon = if *playing { Icon::Pause } else { Icon::Play };
                painter.icon(icon, middle(r, 25.0), c.on_glow, 0.0);
            }
            Look::Split => card(painter, c, r, BOX_RADIUS, c.button),
            Look::Export { enabled } => {
                painter.fill_faded(r.inset(3.0), BOX_RADIUS - 3.0, Paint::Solid(c.button_lit), lit);
                let opacity = if *enabled { 1.0 } else { 0.45 };
                let color = [c.accent[0], c.accent[1], c.accent[2], opacity];
                centered(painter, "export", r, Style::BodyBold, color);
            }
            Look::Format { label } => {
                painter.fill(
                    Rect::new(r.x, r.y + 11.0, 1.0, r.h - 22.0),
                    0.0,
                    Paint::Solid(mix(c.button, c.one, 0.25)),
                );
                painter.fill_faded(r.inset(3.0), BOX_RADIUS - 3.0, Paint::Solid(c.button_lit), lit);
                let line = Style::Body.line();
                painter.text(
                    label,
                    Rect::new(r.x + 12.0, r.y + (r.h - line) / 2.0, r.w, line),
                    Text::new(Style::Body),
                    Paint::Solid(c.text),
                );
                let (x, y) = (
                    r.right() - 16.0,
                    r.y + r.h / 2.0 + if app.format_open { 2.0 } else { -2.0 },
                );
                let tip = if app.format_open { -4.0 } else { 4.0 };
                painter.stroke(
                    &[(x - 4.0, y), (x, y + tip), (x + 4.0, y)],
                    false,
                    Paint::Solid(c.muted),
                    1.5,
                );
            }
            Look::Menu => card(painter, c, r, BOX_RADIUS, c.button),
            Look::MenuItem { label, lit } => {
                if *lit {
                    let ground = if c.edge.is_some() {
                        c.one
                    } else {
                        mix(c.button, c.one, 0.18)
                    };
                    painter.fill(r, BOX_RADIUS - MENU_PAD, Paint::Solid(ground));
                }
                let color = if *lit && c.edge.is_some() { c.on_glow } else { c.text };
                centered(painter, label, r, Style::Body, color);
            }
            Look::Dot { paused } => {
                let (x, y) = (r.x + DOT / 2.0, r.y + DOT / 2.0);
                let color = if *paused { c.muted } else { c.two };
                if !paused {
                    let halo = [color[0], color[1], color[2], 0.18];
                    painter.circle(x, y, DOT / 2.0 + DOT_HALO, Paint::Solid(halo));
                }
                painter.circle(x, y, DOT / 2.0, Paint::Solid(color));
            }
        }
        if now.focus.is_some() && element.id == now.focus {
            focus_ring(painter, element, r, c);
        }
    }
    let (w, h) = now.view;
    if frame.height > h {
        let thumb_h = (h * h / frame.height).max(24.0);
        let top = now.scroll / (frame.height - h) * (h - thumb_h);
        painter.fill(
            Rect::new(w - SCROLLBAR - 2.0, top, SCROLLBAR, thumb_h),
            SCROLLBAR / 2.0,
            Paint::Solid(c.track),
        );
    }
}

/// A ground for other elements, with an edge where the colours have one.
fn card(painter: &Painter, c: &Colors, r: Rect, radius: f32, ground: Color) {
    painter.fill(r, radius, Paint::Solid(ground));
    if let Some(edge) = c.edge {
        painter.border(r, radius, edge);
    }
}

fn thumb(painter: &Painter, c: &Colors, (x, y): (f32, f32), size: f32, lit: f32) {
    if lit > 0.0 {
        let halo = [c.halo[0], c.halo[1], c.halo[2], c.halo[3] * lit];
        painter.circle(x, y, HALO, Paint::Solid(halo));
    }
    painter.circle(x, y, size, Paint::Solid(c.thumb));
}

/// The waveform as bars: the played ones in the gradient, those up to the pointer a little brighter.
fn wave(painter: &Painter, c: &Colors, r: Rect, wave: &[f32], fraction: f32, over: Option<f32>) {
    let bars = ((r.w / WAVE_STEP) as usize).max(1);
    let played = Rect::new(r.x, r.y, r.w * fraction, r.h);
    for i in 0..bars {
        let (from, to) = (i * wave.len() / bars, ((i + 1) * wave.len()).div_ceil(bars));
        let loud = wave[from.min(wave.len())..to.min(wave.len())]
            .iter()
            .copied()
            .fold(0.0, f32::max);
        let h = (r.h * loud).max(WAVE_LEAST);
        let bar = Rect::new(r.x + i as f32 * WAVE_STEP, r.y + (r.h - h) / 2.0, WAVE_BAR, h);
        let at = (i as f32 + 0.5) / bars as f32;
        let paint = if at <= fraction {
            c.filled()
        } else if over.is_some_and(|over| at <= over) {
            Paint::Solid(c.wave_lit)
        } else {
            Paint::Solid(c.wave)
        };
        painter.fill_across(bar, WAVE_BAR / 2.0, paint, played, 1.0);
    }
}

/// A square of `side` in the middle of `r`.
fn middle(r: Rect, side: f32) -> Rect {
    Rect::new(r.x + (r.w - side) / 2.0, r.y + (r.h - side) / 2.0, side, side)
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

/// The speaker at `level`: crossed out at 0, alone at 1, with one wave at 2 and two at 3. In between,
/// the next wave is on its way out, and the cross is being drawn.
fn speaker(painter: &Painter, r: Rect, level: f32, color: Color) {
    const STROKE: f32 = 2.0;
    /// How big a wave is when it starts, around the middle of the icon.
    const START: f32 = 0.6;
    let unit = r.w / ICON_BOX;
    painter.icon(Icon::Speaker, r, color, STROKE);
    for (wave, from) in [(Icon::Near, 1.0), (Icon::Far, 2.0)] {
        let part = (level - from).clamp(0.0, 1.0);
        if part > 0.0 {
            let size = START + (1.0 - START) * part;
            let [red, green, blue, alpha] = color;
            let grown = r.inset(r.w * (1.0 - size) / 2.0);
            painter.icon(wave, grown, [red, green, blue, alpha * part], STROKE);
        }
    }
    let point = |x: f32, y: f32| (r.x + x * unit, r.y + y * unit);
    for (from, side, after) in [(17.0, 1.0, 0.0), (21.0, -1.0, 1.0)] {
        let length = ((1.0 - level) * 2.0 - after).clamp(0.0, 1.0) * 4.0;
        if length > 0.0 {
            let to = point(from + side * length, 10.0 + length);
            painter.line(point(from, 10.0), to, color, STROKE * unit);
        }
    }
}

/// The keyboard focus ring around an element.
fn focus_ring(painter: &Painter, element: &Element, r: Rect, c: &Colors) {
    let r = match element.look {
        // A slider's is around its whole card.
        Look::Slider { .. } => Rect::new(r.x, r.bottom() - CARD, r.w, CARD),
        _ => r,
    };
    let radius = match element.look {
        Look::Tab { .. } | Look::Play { .. } => r.h / 2.0,
        Look::Slider { .. } => CARD_RADIUS,
        Look::Words { .. } => 4.0,
        _ => BOX_RADIUS,
    };
    let out = FOCUS_GAP + FOCUS_RING;
    let ring = r.inset(-out);
    painter.border(ring, radius + out, c.one);
    painter.border(ring.inset(1.0), radius + out - 1.0, c.one);
}

/// Where the text goes inside the link box, for Windows' edit control.
pub fn link_text(link: Rect) -> Rect {
    let line = Style::Body.line();
    // The arrow button is as wide as the box is high, and its focus ring needs room too.
    let arrow = link.h + FOCUS_GAP + FOCUS_RING;
    Rect::new(
        link.x + LINK_PAD,
        link.y + (link.h - line) / 2.0,
        (link.w - LINK_PAD - arrow).max(0.0),
        line,
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_a_pointer_to_a_slider() {
        let element = |look| Element {
            id: None,
            rect: Rect::new(100.0, 0.0, 241.0, 20.0),
            look,
            name: String::new(),
            key: "",
        };
        let card = element(Look::Slider {
            fraction: 0.0,
            tick: None,
        });
        let start = 100.0 + CARD_PAD + THUMB;
        assert_eq!(card.fraction_at(start), 0.0);
        assert_eq!(card.fraction_at(341.0 - CARD_PAD - THUMB), 1.0);
        assert!((card.fraction_at(220.5) - 0.5).abs() < 1e-6);
        assert_eq!(card.fraction_at(0.0), 0.0);
        let wave = element(Look::Wave {
            fraction: 0.0,
            over: None,
        });
        assert_eq!((wave.fraction_at(100.0), wave.fraction_at(341.0)), (0.0, 1.0));
    }

    #[test]
    fn writes_values() {
        assert_eq!(speed_text(0.8), "0.80×");
        assert_eq!(percent(0.35), "35%");
        assert_eq!(percent(0.0), "0%");
    }
}
