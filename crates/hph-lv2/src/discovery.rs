//! Format-neutral discovery results produced by the LV2 backend.
//!
//! The real `lilv` implementation converts its C objects into these owned
//! structs. Bundle and instance construction then work with plain Rust data,
//! which keeps descriptor/port mapping testable without a native `lilv`
//! installation.

#[cfg(all(
    feature = "system-lilv",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
mod imp;

use crate::uri;
#[cfg(not(all(
    feature = "system-lilv",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
)))]
use hph_core::HostError;
use hph_core::HostResult;
use std::path::Path;

#[derive(Debug, Clone)]
pub(crate) struct DiscoveredPort {
    pub index: u32,
    pub symbol: String,
    pub name: String,
    pub is_input: bool,
    pub is_audio: bool,
    pub is_control: bool,
    pub is_cv: bool,
    pub is_atom: bool,
    pub supports_midi: bool,
    pub default: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

#[derive(Debug, Clone)]
pub(crate) struct DiscoveredPlugin {
    pub uri: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub description: String,
    pub required_features: Vec<String>,
    pub optional_features: Vec<String>,
    pub has_latency_port: bool,
    pub ports: Vec<DiscoveredPort>,
}

impl DiscoveredPlugin {
    pub(crate) fn unsupported_required_features(&self) -> Vec<&str> {
        self.required_features
            .iter()
            .map(String::as_str)
            .filter(|uri| !uri::SUPPORTED_FEATURES.contains(uri))
            .collect()
    }

    pub(crate) fn feature_strings(&self) -> Vec<String> {
        let mut out =
            Vec::with_capacity(self.required_features.len() + self.optional_features.len());
        for feature in &self.required_features {
            out.push(format!("required:{feature}"));
        }
        for feature in &self.optional_features {
            out.push(format!("optional:{feature}"));
        }
        out
    }
}

#[derive(Debug, Clone)]
pub(crate) struct DiscoveredBundle {
    pub uri: String,
    pub plugins: Vec<DiscoveredPlugin>,
}

pub(crate) trait LilvDiscovery {
    fn load_bundle(&self, bundle_dir: &Path) -> HostResult<DiscoveredBundle>;
}

#[cfg(all(
    feature = "system-lilv",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
pub(crate) fn system_discovery() -> &'static dyn LilvDiscovery {
    &imp::LilvSystemDiscovery
}

#[cfg(not(all(
    feature = "system-lilv",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
)))]
pub(crate) fn system_discovery() -> &'static dyn LilvDiscovery {
    &UnsupportedDiscovery
}

#[cfg(not(all(
    feature = "system-lilv",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
)))]
struct UnsupportedDiscovery;

#[cfg(not(all(
    feature = "system-lilv",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
)))]
impl LilvDiscovery for UnsupportedDiscovery {
    fn load_bundle(&self, _bundle_dir: &Path) -> HostResult<DiscoveredBundle> {
        Err(HostError::Unsupported(
            "LV2 discovery requires lilv; build with `--features hph-cli/lv2` and install lilv via vcpkg (Windows) or your system package manager (Linux/macOS)".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin_with_features(required: &[&str], optional: &[&str]) -> DiscoveredPlugin {
        DiscoveredPlugin {
            uri: "http://example.org/plugin".into(),
            name: "Test".into(),
            vendor: String::new(),
            version: String::new(),
            description: String::new(),
            required_features: required.iter().map(|s| (*s).to_string()).collect(),
            optional_features: optional.iter().map(|s| (*s).to_string()).collect(),
            has_latency_port: false,
            ports: Vec::new(),
        }
    }

    #[test]
    fn required_features_not_in_supported_set_are_reported() {
        let plugin = plugin_with_features(
            &[
                "http://example.org/unsupported",
                uri::SUPPORTED_FEATURES
                    .first()
                    .copied()
                    .unwrap_or("http://lv2plug.in/ns/ext/urid#map"),
            ],
            &["http://example.org/optional"],
        );
        let unsupported = plugin.unsupported_required_features();
        assert!(unsupported.contains(&"http://example.org/unsupported"));

        let strings = plugin.feature_strings();
        assert!(strings.contains(&"required:http://example.org/unsupported".to_string()));
        assert!(strings.contains(&"optional:http://example.org/optional".to_string()));
    }

    #[test]
    fn system_discovery_without_lilv_is_explicitly_unsupported() {
        #[cfg(not(all(
            feature = "system-lilv",
            any(target_os = "linux", target_os = "macos", target_os = "windows")
        )))]
        {
            let err = system_discovery()
                .load_bundle(Path::new("/does/not/matter"))
                .unwrap_err();
            assert!(matches!(err, HostError::Unsupported(_)));
        }
    }
}
