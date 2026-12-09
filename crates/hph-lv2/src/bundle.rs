//! LV2 bundle discovery and descriptor construction.

use crate::discovery::{self, DiscoveredBundle, DiscoveredPlugin, LilvDiscovery};
use crate::instance::Lv2PluginInstance;
use hph_core::{
    FormatLoader, HostError, HostResult, PluginBundle, PluginDescriptorInfo, PluginFormat,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Resolve an LV2 bundle path to its containing directory.
///
/// Accepts a bundle directory or a direct `manifest.ttl` path, which is the
/// common way hosts are pointed at an LV2 bundle during development.
pub(crate) fn resolve_bundle_dir(path: &Path) -> HostResult<PathBuf> {
    if !path.exists() {
        return Err(HostError::LoadError(format!(
            "LV2 bundle path does not exist: {}",
            path.display()
        )));
    }

    let dir = if path.is_dir() {
        path.to_path_buf()
    } else if path
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.eq_ignore_ascii_case("manifest.ttl"))
        .unwrap_or(false)
    {
        path.parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| HostError::LoadError("manifest.ttl has no parent directory".into()))?
    } else {
        return Err(HostError::LoadError(format!(
            "LV2 path must be a bundle directory or manifest.ttl: {}",
            path.display()
        )));
    };

    if !dir.join("manifest.ttl").is_file() {
        return Err(HostError::LoadError(format!(
            "LV2 bundle has no manifest.ttl: {}",
            dir.display()
        )));
    }

    std::fs::canonicalize(&dir)
        .map_err(|e| HostError::LoadError(format!("Cannot resolve LV2 bundle path: {e}")))
}

struct Lv2BundleInner {
    discovered: DiscoveredBundle,
    bundle_dir: PathBuf,
}

#[derive(Clone)]
pub struct Lv2Bundle {
    inner: Arc<Lv2BundleInner>,
}

impl std::fmt::Debug for Lv2Bundle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lv2Bundle")
            .field("uri", &self.inner.discovered.uri)
            .field("plugins", &self.inner.discovered.plugins.len())
            .finish()
    }
}

impl Lv2Bundle {
    pub const FORMAT: PluginFormat = PluginFormat::Lv2;
    pub const EXTENSIONS: &'static [&'static str] = &[".lv2", "manifest.ttl"];
    pub const LOADER: FormatLoader = FormatLoader::new::<Self>(Self::FORMAT, Self::EXTENSIONS);

    pub(crate) fn load_with(discovery: &dyn LilvDiscovery, path: &Path) -> HostResult<Arc<Self>> {
        let bundle_dir = resolve_bundle_dir(path)?;
        let discovered = discovery.load_bundle(&bundle_dir)?;
        Ok(Arc::new(Self {
            inner: Arc::new(Lv2BundleInner {
                discovered,
                bundle_dir,
            }),
        }))
    }
}

impl PluginBundle for Lv2Bundle {
    fn loader() -> FormatLoader {
        Self::LOADER
    }

    fn load(path: &Path) -> HostResult<Arc<Self>> {
        Self::load_with(discovery::system_discovery(), path)
    }

    fn format(&self) -> PluginFormat {
        Self::FORMAT
    }

    fn descriptors(&self) -> Vec<PluginDescriptorInfo> {
        self.inner
            .discovered
            .plugins
            .iter()
            .map(descriptor_from_plugin)
            .collect()
    }

    fn create_instance(&self, id: Option<&str>) -> HostResult<Box<dyn hph_core::PluginInstance>> {
        let plugin = match id {
            Some(id) => self
                .inner
                .discovered
                .plugins
                .iter()
                .find(|plugin| plugin.uri == id)
                .ok_or_else(|| {
                    let available: Vec<&str> = self
                        .inner
                        .discovered
                        .plugins
                        .iter()
                        .map(|plugin| plugin.uri.as_str())
                        .collect();
                    HostError::LoadError(format!(
                        "LV2 plugin URI '{id}' was not found in bundle '{}'. Available: {}",
                        self.inner.discovered.uri,
                        available.join(", ")
                    ))
                })?,
            None => self.inner.discovered.plugins.first().ok_or_else(|| {
                HostError::LoadError(format!(
                    "LV2 bundle '{}' contains no plugins",
                    self.inner.discovered.uri
                ))
            })?,
        };

        Ok(Box::new(Lv2PluginInstance::new(
            descriptor_from_plugin(plugin),
            plugin.clone(),
            self.inner.bundle_dir.clone(),
        )))
    }
}

fn descriptor_from_plugin(plugin: &DiscoveredPlugin) -> PluginDescriptorInfo {
    PluginDescriptorInfo {
        format: PluginFormat::Lv2,
        id: plugin.uri.clone(),
        name: plugin.name.clone(),
        vendor: plugin.vendor.clone(),
        version: plugin.version.clone(),
        url: plugin.uri.clone(),
        manual_url: String::new(),
        support_url: String::new(),
        description: plugin.description.clone(),
        features: plugin.feature_strings(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::{
        DiscoveredParamMetadata, DiscoveredPort, InstantiatedPlugin, LilvDiscovery,
    };
    use std::collections::HashMap;

    struct FakeDiscovery {
        plugins: Vec<DiscoveredPlugin>,
    }

    impl LilvDiscovery for FakeDiscovery {
        fn load_bundle(&self, _bundle_dir: &Path) -> HostResult<DiscoveredBundle> {
            Ok(DiscoveredBundle {
                uri: "file:///fake/bundle.lv2/".into(),
                plugins: self.plugins.clone(),
            })
        }

        fn instantiate(
            &self,
            _bundle_dir: &Path,
            _plugin_uri: &str,
            _sample_rate: f64,
            _max_block_frames: u32,
            _sequence_size: u32,
        ) -> HostResult<InstantiatedPlugin> {
            Err(HostError::Unsupported(
                "fake discovery does not instantiate plugins".into(),
            ))
        }
    }

    fn test_plugin(uri: &str, required: &[&str]) -> DiscoveredPlugin {
        DiscoveredPlugin {
            uri: uri.into(),
            name: format!("Plugin {uri}"),
            vendor: "Test Vendor".into(),
            version: "1.2.3".into(),
            description: "Fake discovery result".into(),
            required_features: required.iter().map(|s| (*s).to_string()).collect(),
            optional_features: vec!["http://example.org/optional".into()],
            main_input_group: None,
            main_output_group: None,
            latency_port_index: None,
            supports_state: false,
            ports: vec![DiscoveredPort {
                index: 0,
                symbol: "gain".into(),
                name: "Gain".into(),
                is_input: true,
                is_audio: false,
                is_control: true,
                is_cv: false,
                is_atom: false,
                atom_buffer_types: Vec::new(),
                atom_supports: Vec::new(),
                minimum_size: None,
                as_large_as: None,
                group: None,
                metadata: DiscoveredParamMetadata::default(),
                default: Some(0.5),
                min: Some(0.0),
                max: Some(1.0),
            }],
        }
    }

    fn temp_bundle(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("hph-lv2-phase2-{name}-{}", std::process::id()))
    }

    fn make_bundle(name: &str) -> std::result::Result<PathBuf, std::io::Error> {
        let dir = temp_bundle(name);
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("manifest.ttl"), "# test fixture\n")?;
        Ok(dir)
    }

    #[test]
    fn loader_matches_lv2_dirs_and_manifest_files() {
        assert_eq!(Lv2Bundle::LOADER.format, PluginFormat::Lv2);
        assert!(Lv2Bundle::LOADER.matches_path(Path::new("/plugins/Reverb.lv2")));
        assert!(Lv2Bundle::LOADER.matches_path(Path::new("/plugins/Reverb.lv2/manifest.ttl")));
        assert!(!Lv2Bundle::LOADER.matches_path(Path::new("/plugins/Reverb.vst3")));
    }

    #[test]
    fn resolve_bundle_dir_accepts_dir_and_manifest(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let dir = make_bundle("resolve")?;
        assert_eq!(resolve_bundle_dir(&dir)?, std::fs::canonicalize(&dir)?);
        assert_eq!(
            resolve_bundle_dir(&dir.join("manifest.ttl"))?,
            std::fs::canonicalize(&dir)?
        );
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn resolve_bundle_dir_rejects_missing_path() {
        let missing = temp_bundle("missing");
        if missing.exists() {
            std::fs::remove_dir_all(&missing).expect("remove stale test directory");
        }
        let err = resolve_bundle_dir(&missing).unwrap_err();
        assert!(matches!(err, HostError::LoadError(_)));
    }

    #[test]
    fn resolve_bundle_dir_rejects_missing_manifest(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let dir = temp_bundle("no-manifest");
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        std::fs::create_dir_all(&dir)?;
        let err = resolve_bundle_dir(&dir).unwrap_err();
        assert!(matches!(err, HostError::LoadError(_)));
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn multi_plugin_bundle_selects_by_uri() -> std::result::Result<(), Box<dyn std::error::Error>> {
        let dir = make_bundle("multi")?;
        let discovery = FakeDiscovery {
            plugins: vec![
                test_plugin("http://example.org/a", &[]),
                test_plugin("http://example.org/b", &[]),
            ],
        };
        let bundle = Lv2Bundle::load_with(&discovery, &dir)?;
        assert_eq!(bundle.descriptors().len(), 2);

        let instance = bundle.create_instance(Some("http://example.org/b"))?;
        assert_eq!(instance.descriptor().id, "http://example.org/b");

        let missing = bundle.create_instance(Some("http://example.org/missing"));
        assert!(matches!(missing, Err(HostError::LoadError(_))));
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn unsupported_required_feature_is_reported_not_claimed(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let dir = make_bundle("unsupported")?;
        let discovery = FakeDiscovery {
            plugins: vec![test_plugin(
                "http://example.org/gated",
                &["http://example.org/needs-special-host"],
            )],
        };
        let bundle = Lv2Bundle::load_with(&discovery, &dir)?;
        let descriptor = &bundle.descriptors()[0];
        assert!(descriptor
            .features
            .contains(&"required:http://example.org/needs-special-host".to_string()));

        let mut instance = bundle.create_instance(None)?;
        let probes: HashMap<String, bool> = instance
            .probe_extensions()
            .into_iter()
            .map(|probe| (probe.name, probe.supported))
            .collect();
        assert_eq!(
            probes.get("required:http://example.org/needs-special-host"),
            Some(&false)
        );
        assert!(matches!(
            instance.activate(48000.0, 1, 256),
            Err(HostError::Unsupported(_))
        ));
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }
}
