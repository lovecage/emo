# Phase 5: Export

- The save dialog (`rfd`) first, then an `OfflineAudioContext` render of the same graph, with the reverb tail.
- Scaled down only when it would clip; trailing silence trimmed.
- The interleaved float PCM goes to Rust as a raw invoke body; Rust writes MP3 (LAME, constant bitrate) or 16-bit WAV.
- A suggested name like `<title> (slowed + reverb).mp3`, and title and artist tags in the MP3.
- Measure how long the PCM transfer takes for a long song.
