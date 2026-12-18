# The window

emo draws its own window with Windows' Direct2D and DirectWrite, from Rust (`src/ui/`), since 0.4.0; before, it was an HTML page in WebView2 (the owner's "convert emo to full rust", 2026-12-17). It looks as the page did: the same layout, colours, font, gradients and lowercase words.

## Parts

- `window.rs`: the Win32 window, its messages, the mouse and keyboard, the link box, scrolling, tooltips, the title bar, display scaling.
- `app.rs`: what the window shows and what each control does; the old `main.js`.
- `view.rs`: where each element sits and how it's drawn. One list of elements, rebuilt for every frame from the app's state and the window's width, serves drawing, the mouse, the keyboard and UI Automation.
- `paint.rs`: Direct2D and DirectWrite: colours, text styles, shapes, the icons' SVG paths.
- `access.rs`: UI Automation.
- `dialogs.rs`, `drop.rs`: Windows' file dialogs, and dragging onto the window.

## The look

- The layout's sizes are the old page's CSS, as named constants in `view.rs`: the content at most `MAIN_MAX` wide and centred, the panels, gaps, radii, slider tracks and thumbs.
- Text is Segoe UI Variable Text (Segoe UI on Windows 10) through DirectWrite with ClearType, as Chromium drew it; lines are placed as CSS's `line-height` places them. Song titles show in every script and with colour emoji.
- The gradient spans each shape's own box, as a CSS background did. A slider's fill squeezes the whole gradient into its filled part, as the page's track did.
- The page's two transitions stay: the drop zone's hover fades over `DROP_FADE`, the progress bar grows over `BAR_GROWTH`, both with CSS's `ease` curve; the busy bar sweeps with `ease-in-out`.
- Compared on 2026-12-17 against 0.3.0's window, screenshot to screenshot, with no song and with a song in: the same to within a pixel or two. The link box's placeholder is Chromium's colour (`placeholder`).
- The title bar is dark when Windows' apps use the dark theme. With a Windows contrast theme on, emo draws with that theme's colours (`colors`).
- The window is drawn again only when something on it changes. While a song plays, that's when the seek thumb has moved a quarter of a physical pixel or the time has changed; a transition, the busy bar or a dragged slider draw every `ANIMATION_MS`. Measured on 2026-12-17, release build: emo playing a 12-second song at 0.8× with 35% reverb took 1.6% of one core, the window included (`e2e cpu`); drawing every frame had taken 4.3%.
- Beside the logo, on its baseline, small muted text gives emo's version (`CARGO_PKG_VERSION`, `VERSION_GAP` from the logo; automation id `version`).
- The window first opens at `WIDTH` × `HEIGHT` and can't be made smaller than `MIN_WIDTH` × `MIN_HEIGHT`, in device-independent pixels; it follows each monitor's scaling. After an update it opens where the old emo's window was (`docs/updates.md`). Content taller than the window scrolls with the mouse wheel, with a thin bar on the right.

## The link box

The link box is a Windows edit control, so typing, IME input, selection, undo and its right-click menu are Windows' own. Its right-click menu and selection colour are therefore Windows' rather than emo's. emo draws its box, border and placeholder; Enter loads the link and Tab moves on.

## Keyboard and mouse

- Tab and Shift+Tab move through the controls in order, the link box among them; a ring shows the focus once the keyboard moved it.
- Space plays and pauses wherever the focus is, but in the link box; in the spotify tab it plays and pauses Spotify.
- On a slider, the arrow keys move it by 0.01 of its value (the seek bar by 1%), Page Up and Page Down by a tenth, Home and End to its ends. Double-clicking a slider resets it.
- Enter presses the focused control. The format opens a list; the arrow keys choose in it, Esc closes it, and a click outside it only closes it.
- Ctrl+V or Shift+Insert outside the link box loads a link from the clipboard. Dropping a file opens it; dropping a link from a browser loads it.
- Tooltips: the folder button, the volume ("double-click to reset"), the sliders, and a song title cut short by its full title.

## Screen readers

`access.rs` gives UI Automation every control and text: tabs as tab items, buttons, sliders with their values and ranges, the format as a combo box with its list, texts by their words. Each has an automation id, the old page's element id (`play`, `seek`, `speed`, `status`, `title`, `live-state`…), which the end-to-end test finds it by; the bass boost sliders, which the page didn't have, are `bass` and `live-bass`. UI Automation reads the edit control by itself; emo names it by its placeholder, as Chromium named the page's input.

## Threads

The window's state lives on its thread. Other threads (a link's fetch, decoding, export, the updater, Spotify mode) report back through a channel and wake the window with a message. Windows' dialogs run a message loop of their own, so they open after the message that asked for them, not inside it.
