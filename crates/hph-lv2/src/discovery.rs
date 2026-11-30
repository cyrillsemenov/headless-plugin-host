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
use hph_core::{HostError, HostResult};
#[cfg(all(
    feature = "system-lilv",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
use hph_lv2_sys::lilv_instance_free;
use hph_lv2_sys::{LilvInstance, Lv2Descriptor, Lv2Handle};
use std::ffi::c_void;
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
    pub latency_port_index: Option<u32>,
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

#[cfg(all(
    feature = "system-lilv",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
pub(crate) type LilvWorldHandle = imp::World;
#[cfg(not(all(
    feature = "system-lilv",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
)))]
#[allow(dead_code)]
pub(crate) struct LilvWorldHandle;

/// A live Lilv instance together with the world that owns its plugin library.
#[allow(dead_code)]
pub(crate) struct InstantiatedPlugin {
    pub(crate) instance: *mut LilvInstance,
    _world: LilvWorldHandle,
    _features: crate::features::HostFeatures,
}

impl std::fmt::Debug for InstantiatedPlugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstantiatedPlugin")
            .field("instance", &self.instance)
            .finish_non_exhaustive()
    }
}

// `PluginInstance` is `Send` but not `Sync`: the live instance may be moved to
// another thread, while all calls are serialized through `&mut self`. The
// pointer is never shared concurrently.
unsafe impl Send for InstantiatedPlugin {}

#[allow(dead_code)]
impl InstantiatedPlugin {
    pub(crate) fn new(
        instance: *mut LilvInstance,
        world: LilvWorldHandle,
        features: crate::features::HostFeatures,
    ) -> Self {
        Self {
            instance,
            _world: world,
            _features: features,
        }
    }

    /// Audio port indices ordered as hph should map its planar buffers.
    pub(crate) fn audio_port_indices(ports: &[DiscoveredPort]) -> (Vec<u32>, Vec<u32>) {
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        for port in ports.iter().filter(|port| port.is_audio) {
            if port.is_input {
                inputs.push(port.index);
            } else {
                outputs.push(port.index);
            }
        }
        inputs.sort_unstable();
        outputs.sort_unstable();
        (inputs, outputs)
    }

    fn instance_parts(&self) -> HostResult<(&Lv2Descriptor, Lv2Handle)> {
        if self.instance.is_null() {
            return Err(HostError::InitError("LV2 instance pointer is NULL".into()));
        }
        let instance = unsafe { &*self.instance };
        if instance.lv2_descriptor.is_null() {
            return Err(HostError::InitError(
                "LV2 instance descriptor pointer is NULL".into(),
            ));
        }
        let descriptor = unsafe { &*instance.lv2_descriptor };
        Ok((descriptor, instance.lv2_handle))
    }

    /// # Safety
    /// `data` must point to a valid buffer of the port's declared type and must
    /// remain valid until the next `connect_port` call or instance teardown.
    pub(crate) unsafe fn connect_port(&self, index: u32, data: *mut c_void) -> HostResult<()> {
        let (descriptor, handle) = self.instance_parts()?;
        let connect_port = descriptor.connect_port.ok_or_else(|| {
            HostError::InitError("LV2 descriptor has no connect_port callback".into())
        })?;
        unsafe { connect_port(handle, index, data) };
        Ok(())
    }

    pub(crate) fn activate(&self) -> HostResult<()> {
        let (descriptor, handle) = self.instance_parts()?;
        if let Some(activate) = descriptor.activate {
            unsafe { activate(handle) };
        }
        Ok(())
    }

    pub(crate) fn deactivate(&self) -> HostResult<()> {
        let (descriptor, handle) = self.instance_parts()?;
        if let Some(deactivate) = descriptor.deactivate {
            unsafe { deactivate(handle) };
        }
        Ok(())
    }

    pub(crate) fn run(&self, sample_count: u32) -> HostResult<()> {
        let (descriptor, handle) = self.instance_parts()?;
        let run = descriptor
            .run
            .ok_or_else(|| HostError::InitError("LV2 descriptor has no run callback".into()))?;
        unsafe { run(handle, sample_count) };
        Ok(())
    }
}

impl Drop for InstantiatedPlugin {
    fn drop(&mut self) {
        #[cfg(all(
            feature = "system-lilv",
            any(target_os = "linux", target_os = "macos", target_os = "windows")
        ))]
        if !self.instance.is_null() {
            unsafe {
                lilv_instance_free(self.instance);
            }
        }
    }
}

pub(crate) trait LilvDiscovery {
    fn load_bundle(&self, bundle_dir: &Path) -> HostResult<DiscoveredBundle>;

    /// Create a live plugin instance. The returned handle keeps the Lilv world
    /// alive because the instance relies on the plugin library loaded by it.
    #[allow(dead_code)]
    fn instantiate(
        &self,
        bundle_dir: &Path,
        plugin_uri: &str,
        sample_rate: f64,
    ) -> HostResult<InstantiatedPlugin>;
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

    fn instantiate(
        &self,
        _bundle_dir: &Path,
        _plugin_uri: &str,
        _sample_rate: f64,
    ) -> HostResult<InstantiatedPlugin> {
        Err(HostError::Unsupported(
            "LV2 instantiation requires lilv; build with `--features hph-cli/lv2` and install lilv via vcpkg (Windows) or your system package manager (Linux/macOS)".into(),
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
            latency_port_index: None,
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

    fn audio_port(index: u32, is_input: bool) -> DiscoveredPort {
        DiscoveredPort {
            index,
            symbol: format!("port-{index}"),
            name: format!("Port {index}"),
            is_input,
            is_audio: true,
            is_control: false,
            is_cv: false,
            is_atom: false,
            supports_midi: false,
            default: None,
            min: None,
            max: None,
        }
    }

    #[test]
    fn audio_port_indices_are_sorted_by_lv2_index() {
        let ports = vec![
            audio_port(2, false),
            DiscoveredPort {
                is_audio: false,
                ..audio_port(1, true)
            },
            audio_port(0, true),
        ];
        let (inputs, outputs) = InstantiatedPlugin::audio_port_indices(&ports);
        assert_eq!(inputs, vec![0]);
        assert_eq!(outputs, vec![2]);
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

            let err = system_discovery()
                .instantiate(
                    Path::new("/does/not/matter"),
                    "http://example.org/plugin",
                    48_000.0,
                )
                .unwrap_err();
            assert!(matches!(err, HostError::Unsupported(_)));
        }
    }

    #[cfg(all(
        feature = "system-lilv",
        any(target_os = "linux", target_os = "macos", target_os = "windows")
    ))]
    mod live_instance {
        use super::*;
        use hph_core::{AudioProcessBuffers, PluginBundle, ProcessEvent, ProcessStatus};
        use std::fs;
        use std::path::{Path, PathBuf};
        use std::process::Command;
        use std::sync::atomic::{AtomicU32, Ordering};

        const PLUGIN_URI: &str = "http://hph.example.org/lv2/step1#instance";

        fn gain_event(value: f64) -> ProcessEvent {
            ProcessEvent::ParamValue {
                sample_offset: 0,
                param_id: 2,
                note_id: -1,
                port_index: -1,
                channel: -1,
                key: -1,
                value,
            }
        }

        static BUNDLE_COUNTER: AtomicU32 = AtomicU32::new(0);

        fn library_name() -> &'static str {
            match std::env::consts::OS {
                "windows" => "hph_lv2_test_plugin.dll",
                "macos" => "libhph_lv2_test_plugin.dylib",
                _ => "libhph_lv2_test_plugin.so",
            }
        }

        fn workspace_root() -> PathBuf {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .canonicalize()
                .unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        }

        fn built_library() -> Result<PathBuf, Box<dyn std::error::Error>> {
            let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
            let output = Command::new(cargo)
                .current_dir(workspace_root())
                .args(["build", "-p", "hph-lv2-test-plugin"])
                .output()?;
            if !output.status.success() {
                return Err(format!(
                    "failed to build hph-lv2-test-plugin: {}",
                    String::from_utf8_lossy(&output.stderr)
                )
                .into());
            }

            // Check alongside the current test executable first, which handles
            // target/<triple>/debug layouts, then fall back to the workspace
            // target directory.
            if let Ok(exe) = std::env::current_exe() {
                if let Some(profile_dir) = exe.parent().and_then(Path::parent) {
                    let candidate = profile_dir.join(library_name());
                    if candidate.exists() {
                        return Ok(candidate);
                    }
                }
            }

            let target_dir = std::env::var_os("CARGO_TARGET_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| workspace_root().join("target"));
            let library = target_dir.join("debug").join(library_name());
            if !library.exists() {
                return Err(format!(
                    "hph-lv2-test-plugin output was not found at {}",
                    library.display()
                )
                .into());
            }
            Ok(library)
        }

        fn temp_bundle() -> Result<PathBuf, Box<dyn std::error::Error>> {
            temp_bundle_with_required_feature(None)
        }

        fn temp_bundle_with_required_feature(
            extra_required: Option<&str>,
        ) -> Result<PathBuf, Box<dyn std::error::Error>> {
            let id = BUNDLE_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("hph-lv2-step3-{}-{id}", std::process::id()));
            if dir.exists() {
                fs::remove_dir_all(&dir)?;
            }
            fs::create_dir_all(&dir)?;

            let binary = library_name();
            let binary_path = dir.join(binary);
            fs::copy(built_library()?, &binary_path)?;
            let binary_uri = format!(
                "file:///{}",
                binary_path.to_string_lossy().replace('\\', "/")
            );
            let required_features = match extra_required {
                Some(feature) => format!("urid:map , urid:unmap , <{feature}>"),
                None => "urid:map , urid:unmap".to_string(),
            };
            fs::write(
                dir.join("manifest.ttl"),
                format!(
                    "@prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n\
                     @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n\
                     \n\
                     <{PLUGIN_URI}>\n\
                     \x20   a lv2:Plugin ;\n\
                     \x20   rdfs:seeAlso <live.ttl> .\n"
                ),
            )?;
            fs::write(
                dir.join("live.ttl"),
                format!(
                    "@prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n\
                     @prefix doap: <http://usefulinc.com/ns/doap#> .\n\
                     @prefix urid: <http://lv2plug.in/ns/ext/urid#> .\n\
                     \n\
                     <{PLUGIN_URI}>\n\
                     \x20   a lv2:Plugin ;\n\
                     \x20   doap:name \"Phase 3 Live Instance Test\" ;\n\
                     \x20   lv2:requiredFeature {required_features} ;\n\
                     \x20   lv2:minorVersion 1 ;\n\
                     \x20   lv2:microVersion 0 ;\n\
                     \x20   lv2:port [\n\
                     \x20       a lv2:InputPort , lv2:AudioPort ;\n\
                     \x20       lv2:index 0 ;\n\
                     \x20       lv2:symbol \"in\" ;\n\
                     \x20       lv2:name \"Input\"\n\
                     \x20   ] ;\n\
                     \x20   lv2:port [\n\
                     \x20       a lv2:OutputPort , lv2:AudioPort ;\n\
                     \x20       lv2:index 1 ;\n\
                     \x20       lv2:symbol \"out\" ;\n\
                     \x20       lv2:name \"Output\"\n\
                     \x20   ] ;\n\
                     \x20   lv2:port [\n\
                     \x20       a lv2:InputPort , lv2:ControlPort ;\n\
                     \x20       lv2:index 2 ;\n\
                     \x20       lv2:symbol \"gain\" ;\n\
                     \x20       lv2:name \"Gain\" ;\n\
                     \x20       lv2:default 0.5 ;\n\
                     \x20       lv2:minimum 0.0 ;\n\
                     \x20       lv2:maximum 1.0\n\
                     \x20   ] ;\n\
                     \x20   lv2:port [\n\
                     \x20       a lv2:OutputPort , lv2:ControlPort ;\n\
                     \x20       lv2:index 3 ;\n\
                     \x20       lv2:symbol \"latency\" ;\n\
                     \x20       lv2:name \"Latency\" ;\n\
                     \x20       lv2:designation lv2:latency\n\
                     \x20   ] ;\n\
                     \x20   lv2:binary <{binary_uri}> .\n"
                ),
            )?;
            Ok(dir)
        }

        #[test]
        fn real_lilv_creates_and_frees_live_instance() -> Result<(), Box<dyn std::error::Error>> {
            let dir = temp_bundle()?;
            let instantiated = system_discovery().instantiate(&dir, PLUGIN_URI, 48_000.0)?;
            assert!(!instantiated.instance.is_null());
            drop(instantiated);
            fs::remove_dir_all(&dir)?;
            Ok(())
        }

        #[test]
        fn real_lilv_connects_audio_ports_and_runs() -> Result<(), Box<dyn std::error::Error>> {
            let dir = temp_bundle()?;

            let discovered = system_discovery().load_bundle(&dir)?;
            let plugin = discovered
                .plugins
                .first()
                .ok_or_else(|| "test bundle contained no plugin".to_string())?;
            let (inputs, outputs) = InstantiatedPlugin::audio_port_indices(&plugin.ports);
            assert_eq!(inputs, vec![0]);
            assert_eq!(outputs, vec![1]);
            assert_eq!(plugin.latency_port_index, Some(3));
            let control = plugin
                .ports
                .iter()
                .find(|port| port.is_control)
                .ok_or_else(|| "test bundle contained no control port".to_string())?;
            assert_eq!(control.index, 2);

            let instantiated = system_discovery().instantiate(&dir, PLUGIN_URI, 48_000.0)?;
            instantiated.activate()?;

            let mut input: Vec<f32> = (0..64).map(|value| value as f32).collect();
            let mut output = vec![0.0f32; input.len()];
            let mut gain = 0.5f32;
            let frames = input.len() as u32;
            unsafe { instantiated.connect_port(inputs[0], input.as_mut_ptr() as *mut c_void) }?;
            unsafe { instantiated.connect_port(outputs[0], output.as_mut_ptr() as *mut c_void) }?;
            unsafe {
                instantiated.connect_port(control.index, &mut gain as *mut f32 as *mut c_void)
            }?;
            instantiated.run(frames)?;
            instantiated.deactivate()?;

            let expected: Vec<f32> = input.iter().map(|value| value * 0.5).collect();
            assert_eq!(output, expected);

            drop(instantiated);
            fs::remove_dir_all(&dir)?;
            Ok(())
        }

        #[test]
        fn real_lilv_runs_through_plugin_instance_lifecycle(
        ) -> Result<(), Box<dyn std::error::Error>> {
            let dir = temp_bundle()?;
            let bundle = crate::bundle::Lv2Bundle::load_with(system_discovery(), &dir)?;
            let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;

            instance.deactivate();

            let input: Vec<f32> = (0..64).map(|value| value as f32).collect();
            let mut output = vec![0.0f32; input.len()];

            let status = {
                let inputs: [&[f32]; 1] = [&input];
                let mut outputs: [&mut [f32]; 1] = [&mut output];
                let mut buffers = AudioProcessBuffers {
                    inputs: &inputs,
                    outputs: &mut outputs,
                    num_frames: input.len(),
                    steady_time: 0,
                };
                let mut out_events = Vec::new();

                assert!(matches!(
                    instance.process(&mut buffers, &[], &mut out_events),
                    Err(hph_core::HostError::ProcessError(_))
                ));

                instance.activate(48_000.0, 1, 512)?;
                instance.activate(48_000.0, 1, 512)?;

                let note = ProcessEvent::NoteOn {
                    sample_offset: 0,
                    port_index: 0,
                    channel: 0,
                    key: 60,
                    note_id: 1,
                    velocity: 0.5,
                };
                assert!(matches!(
                    instance.process(&mut buffers, &[note], &mut out_events),
                    Err(hph_core::HostError::Unsupported(_))
                ));

                instance.start_processing()?;
                instance.process(&mut buffers, &[], &mut out_events)?
            };

            assert_eq!(status, ProcessStatus::Continue);
            let expected: Vec<f32> = input.iter().map(|value| value * 0.5).collect();
            assert_eq!(output, expected);

            instance.stop_processing();
            instance.deactivate();
            drop(instance);
            drop(bundle);
            fs::remove_dir_all(&dir)?;
            Ok(())
        }

        #[test]
        fn real_lilv_param_events_and_flush_change_output() -> Result<(), Box<dyn std::error::Error>>
        {
            let dir = temp_bundle()?;
            let bundle = crate::bundle::Lv2Bundle::load_with(system_discovery(), &dir)?;
            let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;
            assert_eq!(instance.get_param_value(2), Some(0.5));
            assert_eq!(instance.latency_samples(), Some(0));

            let mut out_events = Vec::new();
            instance.flush_params(&[gain_event(0.25)], &mut out_events)?;
            assert_eq!(instance.get_param_value(2), Some(0.25));

            instance.activate(48_000.0, 1, 512)?;
            instance.start_processing()?;
            assert_eq!(instance.get_param_value(2), Some(0.25));

            let input = vec![2.0f32; 64];
            let mut output = vec![0.0f32; input.len()];

            {
                let inputs: [&[f32]; 1] = [&input];
                let mut outputs: [&mut [f32]; 1] = [&mut output];
                let mut buffers = AudioProcessBuffers {
                    inputs: &inputs,
                    outputs: &mut outputs,
                    num_frames: input.len(),
                    steady_time: 0,
                };
                instance.process(&mut buffers, &[], &mut out_events)?;
            }
            assert_eq!(output, vec![0.5f32; input.len()]);
            assert_eq!(instance.latency_samples(), Some(64));

            output.fill(0.0);
            {
                let inputs: [&[f32]; 1] = [&input];
                let mut outputs: [&mut [f32]; 1] = [&mut output];
                let mut buffers = AudioProcessBuffers {
                    inputs: &inputs,
                    outputs: &mut outputs,
                    num_frames: input.len(),
                    steady_time: 64,
                };
                instance.process(&mut buffers, &[gain_event(0.75)], &mut out_events)?;
            }
            assert_eq!(instance.get_param_value(2), Some(0.75));
            assert_eq!(output, vec![1.5f32; input.len()]);
            assert_eq!(instance.latency_samples(), Some(64));

            instance.stop_processing();
            instance.deactivate();
            drop(instance);
            drop(bundle);
            fs::remove_dir_all(&dir)?;
            Ok(())
        }

        #[test]
        fn unsupported_required_feature_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
            let dir = temp_bundle_with_required_feature(Some(
                "http://hph.example.org/lv2/features#unsupported",
            ))?;
            let err = system_discovery()
                .instantiate(&dir, PLUGIN_URI, 48_000.0)
                .unwrap_err();
            assert!(matches!(err, hph_core::HostError::Unsupported(_)));
            fs::remove_dir_all(&dir)?;
            Ok(())
        }
    }
}
