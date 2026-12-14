# Phase 2: Open a file

- An Open button (`<input type="file">`) and drag-and-drop onto the window (Tauri's own drag-drop handler is off, so the page gets `File` objects).
- The window decodes the file with `decodeAudioData`; the title comes from the file name.
- Play and pause (also Space), a seek bar, and the time as heard at the current speed.
- Check which formats WebView2 decodes (MP3, WAV, FLAC, M4A, OGG, Opus, and video files).
