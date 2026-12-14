# Phase 1: Skeleton

- The Tauri 2 app: `src-tauri/` (Rust) and `ui/` (HTML, CSS, JS), built with `@tauri-apps/cli` from `package.json`.
- The temp folder: `%TEMP%\emo\<pid>\<n>\` per fetch, deleted after reading. Startup and exit delete folders whose emo process is gone.
- The job object: emo puts itself in a job with kill-on-close, so every child process dies with emo.
- Git: a local repo and a private GitHub repo `emo`.
