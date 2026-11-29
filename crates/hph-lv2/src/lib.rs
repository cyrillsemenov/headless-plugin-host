//! LV2 backend for `hph`.
//!
//! Phase 2 implements discovery and descriptor/port reporting via `lilv`.
//! Audio processing and state remain explicitly unsupported until later phases.

pub mod bundle;
pub(crate) mod discovery;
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
