#[cfg(any(target_os = "macos", target_os = "android", target_os = "ios"))]
use std::sync::atomic::{AtomicU32, Ordering};

/// Land patch boundary: writes `args` to stderr, ignoring a closed or broken pipe.
///
/// `eprintln!` panics when the write fails, which with `panic = "abort"` aborts the
/// host process; a diagnostic line must never do that. Mirrors Land's
/// `Hosted::Stdio` contract. Compiled on every target: the Windows WebView2
/// wakeup-failure path and the macOS/iOS download-failure path both call it.
/// Upstream candidate: `tauri-apps/wry`.
#[allow(dead_code)]
pub(crate) fn best_effort_stderr(args: std::fmt::Arguments<'_>) {
  let _ = std::io::Write::write_fmt(&mut std::io::stderr(), args);
}

#[cfg(any(target_os = "macos", target_os = "android", target_os = "ios"))]
pub struct Counter(AtomicU32);

#[cfg(any(target_os = "macos", target_os = "android", target_os = "ios"))]
impl Counter {
  pub const fn new() -> Self {
    Self(AtomicU32::new(1))
  }

  pub fn next(&self) -> u32 {
    self.0.fetch_add(1, Ordering::Relaxed)
  }
}
