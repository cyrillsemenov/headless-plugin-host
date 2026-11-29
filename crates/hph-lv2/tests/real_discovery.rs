//! Real `lilv` discovery test.
//!
//! This only compiles when the `system-lilv` feature is enabled on a platform
//! where the build script can link against a native `lilv` installation.

#![cfg(all(
    feature = "system-lilv",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

use hph_core::{HostError, PluginBundle};
use hph_lv2::Lv2Bundle;
use std::path::{Path, PathBuf};

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/phase2.lv2")
}

fn find_by_suffix<'a>(
    items: &'a [hph_core::PluginDescriptorInfo],
    suffix: &str,
) -> Option<&'a hph_core::PluginDescriptorInfo> {
    items.iter().find(|item| item.id.ends_with(suffix))
}

#[test]
fn real_lilv_discovers_fixture_bundle() -> Result<(), Box<dyn std::error::Error>> {
    let bundle = Lv2Bundle::load(&fixture_dir())?;
    let descriptors = bundle.descriptors();
    assert_eq!(descriptors.len(), 2);

    let gain = find_by_suffix(&descriptors, "#gain")
        .ok_or_else(|| HostError::LoadError("gain plugin missing".into()))?;
    assert_eq!(gain.name, "Phase 2 Test Gain");
    assert_eq!(gain.version, "1.0");

    let gain_instance = bundle.create_instance(Some(&gain.id))?;
    assert_eq!(gain_instance.audio_ports().len(), 2);
    assert_eq!(gain_instance.params().len(), 1);
    assert_eq!(gain_instance.get_param_value(0), Some(0.5));

    let gated = find_by_suffix(&descriptors, "#gated")
        .ok_or_else(|| HostError::LoadError("gated plugin missing".into()))?;
    let gated_instance = bundle.create_instance(Some(&gated.id))?;
    assert!(gated_instance.probe_extensions().iter().any(|probe| {
        !probe.supported
            && probe
                .name
                .contains("http://hph.example.org/lv2/features#unsupported")
    }));

    Ok(())
}

#[test]
fn real_lilv_accepts_direct_manifest_path() -> Result<(), Box<dyn std::error::Error>> {
    let bundle = Lv2Bundle::load(&fixture_dir().join("manifest.ttl"))?;
    assert_eq!(bundle.descriptors().len(), 2);
    Ok(())
}
