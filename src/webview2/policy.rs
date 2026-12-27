// Copyright 2020-2023 Tauri Programme within The Commons Conservancy
// SPDX-License-Identifier: Apache-2.0
// SPDX-License-Identifier: MIT

//! Land patch boundary: Windows (WebView2) application-surface policy.
//!
//! Two pieces of the Windows patch are pure policy and live here so the upstream
//! `webview2/mod.rs` only carries a call:
//!
//! - `background_throttling_switches`: Chromium has no counterpart to WKWebView's
//!   inactive scheduling policy, so `BackgroundThrottlingPolicy::Disabled` maps to the
//!   browser switches that govern renderer and timer throttling. Without them a
//!   minimized, occluded or hidden-to-tray workbench has its timers clamped to roughly
//!   1 Hz and its renderer deprioritised, stalling JS-driven background work (task
//!   polling, terminal/extension-host timers, LSP scheduling). `Throttle`/`Suspend`
//!   keep WebView2's defaults. Upstream candidate: `tauri-apps/wry`.
//! - `CUSTOM_PROTOCOL_BODY_CHUNK_SIZE`: custom-protocol POST bodies are read from the
//!   WebView2 `IStream` in 64 KiB chunks (the upstream 1 KiB buffer did one COM
//!   round-trip per kilobyte). Upstream candidate: `tauri-apps/wry`.
//!
//! Removing the fork patch is deleting this file and the `policy::` call sites in
//! `webview2/mod.rs`.

use crate::BackgroundThrottlingPolicy;

/// Browser switches appended when background throttling is disabled.
///
/// The leading space lets the caller `push_str` onto existing arguments without
/// checking whether the string is empty.
pub(crate) const DISABLED_BACKGROUND_THROTTLING_SWITCHES: &str = " --disable-background-timer-throttling --disable-backgrounding-occluded-windows --disable-renderer-backgrounding";

/// Size of the buffer used to drain a WebView2 custom-protocol request body.
pub(crate) const CUSTOM_PROTOCOL_BODY_CHUNK_SIZE: usize = 64 * 1024;

/// Returns the browser switches to append for `policy`, or `None` to keep WebView2's
/// defaults.
///
/// Only `Disabled` maps to switches; `None`, `Throttle` and `Suspend` keep the defaults.
pub(crate) fn background_throttling_switches(
  policy: Option<&BackgroundThrottlingPolicy>,
) -> Option<&'static str> {
  match policy {
    Some(BackgroundThrottlingPolicy::Disabled) => Some(DISABLED_BACKGROUND_THROTTLING_SWITCHES),
    _ => None,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn disabled_policy_maps_to_chromium_switches() {
    let switches = background_throttling_switches(Some(&BackgroundThrottlingPolicy::Disabled))
      .expect("Disabled must map to switches");
    assert!(switches.starts_with(' '));
    assert!(switches.contains("--disable-background-timer-throttling"));
    assert!(switches.contains("--disable-backgrounding-occluded-windows"));
    assert!(switches.contains("--disable-renderer-backgrounding"));
  }

  #[test]
  fn other_policies_keep_webview2_defaults() {
    assert!(background_throttling_switches(None).is_none());
    assert!(background_throttling_switches(Some(&BackgroundThrottlingPolicy::Throttle)).is_none());
    assert!(background_throttling_switches(Some(&BackgroundThrottlingPolicy::Suspend)).is_none());
  }

  #[test]
  fn body_chunk_size_is_sixty_four_kibibytes() {
    assert_eq!(CUSTOM_PROTOCOL_BODY_CHUNK_SIZE, 65_536);
  }
}
