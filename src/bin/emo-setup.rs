//! The installer, `emo_<version>_x64-setup.exe`: emo.exe inside it (src/setup.rs). Built after
//! emo.exe, with `EMO_EXE` naming it (docs/release.md).

#![windows_subsystem = "windows"]

fn main() {
    emo::setup::install(include_bytes!(env!("EMO_EXE")));
}
