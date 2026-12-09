//! LV2 backend for `hph`.
//!
//! Phase 2 implements discovery and descriptor/port reporting via `lilv`.
//! Phase 3 adds live instances, host features, audio/control-port processing,
//! and latency reporting. Phase 4 adds state save/restore. Phase 5 adds MIDI
//! 1.0 event processing over atom sequences.

pub mod bundle;
pub mod contracts;
pub(crate) mod discovery;
pub(crate) mod events;
#[cfg_attr(
    not(all(
        feature = "system-lilv",
        any(target_os = "linux", target_os = "macos", target_os = "windows")
    )),
    allow(dead_code)
)]
pub(crate) mod features;
pub mod gui;
pub mod instance;
pub(crate) mod state;
pub mod uri;

pub use bundle::Lv2Bundle;
pub use instance::Lv2PluginInstance;

use hph_core::PluginFormat;
use hph_lv2_sys as _;

/// The format identifier used by hph for LV2 plugins.
pub const FORMAT: PluginFormat = PluginFormat::Lv2;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lv2_backend_uses_lv2_format() {
        assert_eq!(FORMAT, PluginFormat::Lv2);
    }
}
