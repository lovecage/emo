# The redesign

**Status:** built on the `redesign` branch. The owner tries it on the PC before anything goes to GitHub.

## The owner's calls

- Echo-style rings around the guy (fringe and headphones), who nods by tilting his head down from the neck on the beat.
- The icon is round: a dark circle with a bright violet-to-pink ring, the guy in it. A still picture everywhere; nothing moves on the taskbar.
- The colours follow the song's cover art. Purple and pink are emo's own, shown with no song or no cover.
- Nothing is drawn or measured while emo is minimised.
- The spotify tab and the installer get the same look, and the update gets a screen of its own.
- The spotify tab gets a volume of its own, heard at once.
- The speaker shows the volume's level: more waves the louder, drawn after an icon from icon-sets.iconify.design and animated.
- Nothing goes to GitHub before the owner has tried it.

## Design

**Pros**
- The window shows the song: its levels in the rings, its beat in his head, its cover in the colours, its waveform as the seek bar.
- Nothing runs while no one can see it: minimised, on another virtual desktop, behind a full-screen game, with the PC locked or the screen off.

**Cons**
- While a song plays and the window is visible, emo draws at the screen's pace, where it drew a few times a second.
- A song's cover from a link is one more small download.
- Text over the moving picture is drawn without ClearType.

Choices made while building:
- The graphics chip draws the rings (Direct3D 11, `gpu.rs`, `stage.hlsl`), Direct2D the rest. Drawn with Direct2D alone, the rings took too much of a core at 1920 × 1080.
- The shaders are compiled when emo is built, so the exe carries no compiler and compiles nothing at launch.
- The window keeps Windows' own title bar and buttons, painted in the window's colour.
- A PC with animation effects off, a contrast theme on or no usable graphics chip gets a still picture.
- A status line floats over the bottom of the rings, so nothing jumps when one appears.

## Open

- The owner: trying it, then the go to merge, push and release.
- Me, at the merge: delete this plan; `docs/window.md` has the rules.
