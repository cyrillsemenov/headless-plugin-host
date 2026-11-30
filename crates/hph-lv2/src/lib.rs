//! LV2 backend for `hph`.
//!
//! Phase 2 implements discovery and descriptor/port reporting via `lilv`.
//! Phase 3 adds live instances and host features; audio processing and state
//! remain explicitly unsupported until later steps.

pub mod bundle;
pub(crate) mod discovery;
#[cfg_attr(
    not(all(
        feature = "system-lilv",
        any(target_os = "linux", target_os = "macos", target_os = "windows")
    )),
    allow(dead_code)
)]
pub(crate) mod features;
pub mod instance;
pub mod uri;

pub use bundle::Lv2Bundle;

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
