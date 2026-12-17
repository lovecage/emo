//! Lines for the end-to-end test (`examples/e2e.rs`): with `EMO_E2E` set, emo prints Spotify mode's
//! jumps and joins as JSON, one a line, on its standard output.

use std::io::Write;
use std::sync::OnceLock;

use crate::live;

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("EMO_E2E").is_some())
}

/// Prints a Spotify-mode event, with the milliseconds since emo started.
pub fn live(event: &live::Event) {
    if !on() || !matches!(event, live::Event::Jump(_) | live::Event::Joined { .. }) {
        return;
    }
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    let at = START.get_or_init(std::time::Instant::now).elapsed().as_millis();
    if let Ok(json) = serde_json::to_string(event) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{{\"at\":{at},\"live\":{json}}}");
        let _ = out.flush();
    }
}
