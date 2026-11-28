//! LV2 backend for `hph`.
//!
//! Phase 1 only establishes the crate layout, format identity, and stable URI
//! constants. Discovery and instance implementation are added in later phases.

pub mod bundle;
pub mod instance;
pub mod uri;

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
