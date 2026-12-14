# Phase 3: Sliders

- Speed: `playbackRate` on the source, live, pitch follows; range set by `SPEED_MIN` and `SPEED_MAX`.
- Reverb: equal-power dry and wet gains around a `ConvolverNode`, live.
- The hall impulse response: seeded noise with an exponential decay and treble that fades faster than bass, normalized so the wet signal is as loud as the dry one.
- Double-clicking a slider resets it.
