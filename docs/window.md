# The window

emo draws its own window from Rust (`src/ui/`) with what Windows has: Direct3D 11 for the rings, Direct2D and DirectWrite for everything else.

## Parts

- `window.rs`: the Win32 window, its messages, the mouse and keyboard, the link box, scrolling, tooltips, the title bar, display scaling, and when frames are drawn.
- `app.rs`: what the window shows and what each control does.
- `view.rs`: where each element sits and how it's drawn. One list of elements, rebuilt whenever something on the controls changes, serves drawing, the mouse, the keyboard and UI Automation.
- `stage.rs`: what moves in the middle: the rings' heights and how he holds his head. `guy.rs` draws him.
- `gpu.rs`, `stage.hlsl`: the graphics device, the rings' shaders, and putting a frame together.
- `ticker.rs`, `covered.rs`: the frames' clock, and whether other windows hide this one.
- `colors.rs`: every colour, made from a cover's palette or a contrast theme. `src/cover.rs` reads a cover and picks the palette.
- `paint.rs`: Direct2D and DirectWrite: text styles, shapes, the icons' SVG paths.
- `access.rs`: UI Automation.
- `dialogs.rs`, `drop.rs`: Windows' file dialogs, and dragging onto the window.

## The layout

- The rows keep their sizes and sit at the bottom; the rings get the height that's left. Content is at most `CONTENT_MAX` wide and centred. Content taller than the window scrolls with the mouse wheel, with a thin bar on the right.
- A song's rows: the cover, title, artist and volume; the play button and the waveform, which is the seek bar; speed; reverb and bass boost; the link box, the folder button and export with its format. A slider can be grabbed anywhere on the lower half of its card.
- The volume's speaker shows its level: a cross at 0, then the speaker alone, one wave, two waves (`speaker_level`). Each wave grows out of the speaker over `SPEAKER_STEP`.
- A status line floats over the rings' lower edge, so nothing moves when it appears. An error stays until "ok" or the next load, a done line for `DONE_FOR`.
- With no song in, a load or an update closes a ring around him, with its words and percentage below.
- Text is Segoe UI Variable (Segoe UI on Windows 10). It's drawn without ClearType, whose colour fringes would show over a moving picture. Song titles show in every script and with colour emoji.
- Beside the logo, small muted text gives emo's version (`CARGO_PKG_VERSION`; automation id `version`).
- The window first opens at `WIDTH` × `HEIGHT` and can't be made smaller than `MIN_WIDTH` × `MIN_HEIGHT`, in device-independent pixels; it follows each monitor's scaling. After an update it opens where the old emo's window was (`docs/updates.md`).
- The title bar is Windows' own, in the window's colour and without words (Windows 11), so snapping and its buttons work as in any window.

## One page for another

- **Another tab:** the two tabs' pages lie side by side, the song's on the left. One slides out and the other in over `TURN`, each fading with it, while the tabs' highlight slides along. Going back halfway turns the slide around from where it is.
- **The first song:** over `ARRIVE`, the words with no song in go up and fade, and the song's controls come up from below once they're gone (`RISE`, `WORDS_GONE`). The ring that closed around him fades.
- **One song after another:** only its cover, names and waveform fade over to the new ones. The controls below them stay as they are.
- The rings and him glide from their place on one page to that on the other. How he holds his head has no part in it: he goes on nodding, or resting, as he was.
- The new page is open from the first moment: its controls take clicks, keys and UI Automation where they will stand.
- `App::change` moves all of it, and `view::turn` says where both pages are. The page that leaves is the picture of it as it last was (`Gpu::show_page`), kept only while they change. A song that comes in while the tabs slide is on its page at once.
- When no frames are drawn, the pages change at once.

## The rings

- Each ring is the song's levels at one moment, bass at the bottom and treble at the top, the left ear on the left and the right ear on the right (`sound::spectrum`, `docs/sound.md`). A new one starts at the middle every `ROW_EVERY` of song and moves out, so a slowed song's rings move slower.
- The reverb slider sets how far out rings reach before they fade, and smooths them more the further they are.
- Paused, they settle into circles. With no song in they rest in soft waves (`at_rest`).

## The guy

- He nods by tilting his head down from the neck, lowest on the beat as it's heard (`sound::beats`, `docs/sound.md`, *What the window sees*). His face lies on the front of a ball, so a tilt moves and squeezes it as on a real head. The bass boost makes him nod further.
- To a song with no clear beat he sways slowly. A silent stretch leaves him still.
- He listens with his eye closed. When the sound stops he opens it, and blinks now and then.
- He looks up while something is dragged over the window, and shakes his head once when a song can't be opened.

## The cover

- A song's cover comes from the file's own tags, from the link (`docs/links.md`), or from Spotify's media session (`docs/live.md`). It's read by Windows' imaging component, cut to its middle square.
- `cover::palette` takes the strongest hue and a second one near it, weighing each pixel by how colourful it is. The lightness and strength of the window's three colours are fixed, so text stays readable on every cover.
- Without a cover, or with a grey one, the window keeps emo's violet and pink (`Palette::EMO`). A new palette fades in over `FADE`.

## Drawing

The window draws only while something on it moves and someone can see it.

- `Shell::keep_going` decides after every message. While frames are needed the ticker posts one message for each picture Windows puts together, never a second before the first is handled, and at most one every `LEAST`. Otherwise its thread sleeps, and so does the window's.
- Nobody can see the window when it's minimized, on another virtual desktop, wholly behind other windows, on a locked or disconnected session, or when the screen is off. Drawing stops, and the graphics driver gives back its memory (`Gpu::rest`). The sound plays on.
- Windows doesn't tell a program that others cover it, so a drawing window checks every `LOOK_EVERY`, and a covered one every `LOOK_AGAIN` while a sound plays, else every `LOOK_IDLE`.
- Paused, the last frame stays up; only a blink draws a few more.
- A frame is the rings, him, and the controls, which are kept as a picture and drawn again only when one of them changes. The rings are shaders because Direct2D alone took too much of a core for them at 1920 × 1080. `build.rs` compiles the shaders, so emo compiles nothing at launch.
- The swap chain is the kind that copies into the window: the link box is a window inside this one, and the other kinds would cover it.
- The driver's helper threads are off (`Gpu::make`): with so small a scene they cost more than they save.
- Don't scale bitmaps with `D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC`: it hung an AMD integrated chip. `Cover::scaled` averages the pixels itself.
- After `LOSSES` lost devices within `LOSSES_IN`, Windows' software device takes over; after twice as many, drawing waits until the time has passed.
- With Windows' animation effects off, a contrast theme on, or the software device, the window shows a still picture and draws only when a control changes. A contrast theme also gets its own colours and no rings.

Measured on 2026-12-22 (RTX 4090, 144 Hz screen, so 72 frames a second): a playing song in sight took 5.4% of one core and under 1% of the graphics card. Minimized, covered or with the screen off it took 0.3% of a core and nothing of the card, and the paused window as little.

## The link box

The link box is a Windows edit control, so typing, IME input, selection, undo and its right-click menu are Windows' own. Its right-click menu and selection colour are therefore Windows' rather than emo's. emo draws its box, border and placeholder; Enter loads the link and Tab moves on.

Being a window of its own, it can't move or fade with its page. It waits outside the window (`OUTSIDE`) until the page stands, still taking keys if it had the focus, and emo draws its words underneath it, which show in the meantime.

## Keyboard and mouse

- Tab and Shift+Tab move through the controls in order, the link box among them; a ring shows the focus once the keyboard moved it.
- Space plays and pauses wherever the focus is, but in the link box; in the spotify tab it plays and pauses Spotify.
- On a slider, the arrow keys move it by 0.01 of its value (the seek bar by 1%), Page Up and Page Down by a tenth, Home and End to its ends. Double-clicking a slider resets it.
- Enter presses the focused control. The format opens a list; the arrow keys choose in it, Esc closes it, and a click outside it only closes it.
- Ctrl+V or Shift+Insert outside the link box loads a link from the clipboard. Dropping a file opens it; dropping a link from a browser loads it.
- Tooltips: the folder button, the volume ("double-click to reset"), the sliders, and a song title cut short by its full title.

## Screen readers

`access.rs` gives UI Automation every control and text: tabs as tab items, buttons, sliders with their values and ranges, the format as a combo box with its list, texts by their words. Each has an automation id (`play`, `seek`, `speed`, `status`, `title`, `live-state`…), which the end-to-end test finds it by. UI Automation reads the edit control by itself; emo names it by its placeholder.

## Threads

The window's state lives on its thread. Other threads (a link's fetch, decoding, finding the beats, covers, export, the updater, Spotify mode) report back through a channel and wake the window with a message. Windows' dialogs run a message loop of their own, so they open after the message that asked for them, not inside it.

## The icon

The icon is him in a dark circle with a violet-to-pink ring. It's a still picture everywhere: nothing moves on the taskbar. `icons/icon.svg` is the icon and `icons/icon-small.svg` its simpler drawing for sizes up to 24 pixels. `icons/icon.ico` holds both, rendered at 16, 20, 24, 32, 40, 48, 64, 128 and 256 pixels; it's made again by hand when they change.
