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
use hph_lv2_sys::{LilvInstance, Lv2Descriptor, Lv2Handle, Lv2StateInterface};
use std::ffi::{c_void, CString};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiscoveredPortGroup {
    pub uri: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiscoveredAudioBus {
    pub name: String,
    pub is_input: bool,
    pub is_main: bool,
    pub port_indices: Vec<u32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct DiscoveredParamMetadata {
    /// `lv2:designation`, such as `lv2:enabled` or `lv2:latency`.
    pub designation: Option<String>,
    /// `lv2:portProperty` values, such as `lv2:integer` or
    /// `port-props:logarithmic`.
    pub port_properties: Vec<String>,
    /// `units:unit` metadata, when the port declares a unit.
    pub unit: Option<DiscoveredUnit>,
    /// `lv2:scalePoint` labels sorted by value.
    pub scale_points: Vec<DiscoveredScalePoint>,
    /// `port-props:rangeSteps`, when the plugin declares discrete steps.
    pub range_steps: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DiscoveredUnit {
    pub uri: String,
    /// `units:symbol`, the short suffix used in compact displays.
    pub symbol: Option<String>,
    /// `units:render`, the printf-style display format.
    pub render: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DiscoveredScalePoint {
    pub label: String,
    pub value: f64,
}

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
    /// `atom:bufferType` values declared by the port, usually one type.
    pub atom_buffer_types: Vec<String>,
    /// `atom:supports` event/object types declared by the port.
    pub atom_supports: Vec<String>,
    /// `rsz:minimumSize` in bytes, when the plugin declares a minimum buffer
    /// size for this port.
    pub minimum_size: Option<u64>,
    /// `rsz:asLargeAs` port symbol, when this port must be at least as large as
    /// another port's buffer.
    pub as_large_as: Option<String>,
    pub group: Option<DiscoveredPortGroup>,
    // Read in 10.1 and consumed by parameter mapping/text in 10.2+.
    pub metadata: DiscoveredParamMetadata,
    pub default: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

impl DiscoveredPort {
    /// True when the port declares support for `midi:MidiEvent`.
    pub(crate) fn supports_midi(&self) -> bool {
        self.atom_supports
            .iter()
            .any(|value| value == uri::LV2_MIDI_EVENT)
    }

    /// True when the port is an `atom:Sequence` buffer.
    pub(crate) fn is_sequence(&self) -> bool {
        self.is_atom
            && self
                .atom_buffer_types
                .iter()
                .any(|value| value == uri::LV2_ATOM_SEQUENCE)
    }

    /// True when the port is an `atom:Sequence` carrying MIDI events.
    pub(crate) fn is_midi_sequence(&self) -> bool {
        self.is_sequence() && self.supports_midi()
    }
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
    pub main_input_group: Option<String>,
    pub main_output_group: Option<String>,
    pub latency_port_index: Option<u32>,
    /// Whether the plugin advertises the LV2 state interface.
    ///
    /// Recorded at discovery time so callers can query state support before the
    /// first `activate()`, when no live instance exists yet.
    pub supports_state: bool,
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

    /// Group LV2's per-channel audio ports into hph's bus-oriented model.
    ///
    /// Ports that declare the same `pg:group` become one bus. When no port in a
    /// direction declares a group, all ports in that direction form one bus,
    /// which is the useful default for stereo/multichannel plugins that omit
    /// port-group metadata. The `pg:mainInput`/`pg:mainOutput` groups are
    /// preferred for `is_main`; otherwise the first group in each direction is
    /// treated as main.
    pub(crate) fn audio_buses(&self) -> Vec<DiscoveredAudioBus> {
        let mut buses = Vec::new();

        for is_input in [true, false] {
            let ports: Vec<&DiscoveredPort> = self
                .ports
                .iter()
                .filter(|port| port.is_audio && port.is_input == is_input)
                .collect();
            if ports.is_empty() {
                continue;
            }

            let main_group = if is_input {
                self.main_input_group.as_deref()
            } else {
                self.main_output_group.as_deref()
            };

            if ports.iter().any(|port| port.group.is_some()) {
                let mut groups: Vec<(Option<String>, String, Vec<&DiscoveredPort>)> = Vec::new();
                for port in &ports {
                    let key = port.group.as_ref().map(|group| group.uri.clone());
                    if let Some(group) = groups
                        .iter_mut()
                        .find(|(uri, _, _)| uri.as_ref() == key.as_ref())
                    {
                        group.2.push(*port);
                    } else {
                        let name = port
                            .group
                            .as_ref()
                            .map(|group| group.name.clone())
                            .filter(|name| !name.is_empty())
                            .unwrap_or_else(|| port.name.clone());
                        groups.push((key, name, vec![*port]));
                    }
                }

                groups.sort_unstable_by_key(|(_, _, members)| {
                    members
                        .iter()
                        .map(|port| port.index)
                        .min()
                        .unwrap_or(u32::MAX)
                });

                let main_matches = main_group.is_some_and(|main| {
                    groups
                        .iter()
                        .any(|(uri, _, _)| uri.as_deref() == Some(main))
                });
                let mut main_assigned = false;

                for (uri, name, mut members) in groups {
                    members.sort_unstable_by_key(|port| port.index);
                    let is_main = match main_group {
                        Some(main) if main_matches => uri.as_deref() == Some(main),
                        _ => !main_assigned,
                    };
                    if is_main {
                        main_assigned = true;
                    }
                    buses.push(DiscoveredAudioBus {
                        name,
                        is_input,
                        is_main,
                        port_indices: members.iter().map(|port| port.index).collect(),
                    });
                }
            } else {
                let mut members = ports;
                members.sort_unstable_by_key(|port| port.index);
                let name = members
                    .first()
                    .map(|port| port.name.clone())
                    .unwrap_or_default();
                buses.push(DiscoveredAudioBus {
                    name,
                    is_input,
                    is_main: true,
                    port_indices: members.iter().map(|port| port.index).collect(),
                });
            }
        }

        buses
    }

    /// Audio port indices flattened in bus/channel order for `connect_port`.
    pub(crate) fn audio_port_indices(&self) -> (Vec<u32>, Vec<u32>) {
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        for bus in self.audio_buses() {
            if bus.is_input {
                inputs.extend(bus.port_indices);
            } else {
                outputs.extend(bus.port_indices);
            }
        }
        (inputs, outputs)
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
    features: crate::features::HostFeatures,
    /// Whether `activate()` has been called without a matching `deactivate()`.
    ///
    /// LV2 only allows `deactivate()` after a successful `activate()`, so this
    /// tracks the callback state independently of the host's own bookkeeping.
    active: std::cell::Cell<bool>,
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

fn state_interface_from_descriptor(
    descriptor: &Lv2Descriptor,
) -> HostResult<Option<&Lv2StateInterface>> {
    let Some(extension_data) = descriptor.extension_data else {
        return Ok(None);
    };

    let uri = uri::LV2_STATE_INTERFACE;
    let uri = CString::new(uri)
        .map_err(|error| HostError::InitError(format!("Invalid C string '{uri}': {error}")))?;
    let data = unsafe { extension_data(uri.as_ptr()) };
    if data.is_null() {
        return Ok(None);
    }

    // LV2 state extension data remains valid for the lifetime of the plugin.
    Ok(Some(unsafe { &*(data as *const Lv2StateInterface) }))
}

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
            features,
            active: std::cell::Cell::new(false),
        }
    }

    /// The plugin instance handle passed to LV2 callbacks.
    pub(crate) fn handle(&self) -> HostResult<Lv2Handle> {
        self.instance_parts().map(|(_, handle)| handle)
    }

    /// Host features owned by this instance.
    pub(crate) fn features(&self) -> &crate::features::HostFeatures {
        &self.features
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
        self.active.set(true);
        Ok(())
    }

    /// Stop processing.
    ///
    /// Idempotent and safe to call from `Drop`: the plugin callback is only
    /// invoked when `activate()` previously succeeded.
    pub(crate) fn deactivate(&self) -> HostResult<()> {
        if !self.active.get() {
            return Ok(());
        }
        let result = match self.instance_parts() {
            Ok((descriptor, handle)) => {
                if let Some(deactivate) = descriptor.deactivate {
                    unsafe { deactivate(handle) };
                }
                Ok(())
            }
            Err(error) => Err(error),
        };
        self.active.set(false);
        result
    }

    pub(crate) fn run(&self, sample_count: u32) -> HostResult<()> {
        let (descriptor, handle) = self.instance_parts()?;
        let run = descriptor
            .run
            .ok_or_else(|| HostError::InitError("LV2 descriptor has no run callback".into()))?;
        unsafe { run(handle, sample_count) };
        Ok(())
    }

    /// Look up the plugin's `LV2_State_Interface` extension data.
    ///
    /// The returned interface is owned by the plugin library and remains valid
    /// for the lifetime of the plugin; callers must not free it.
    pub(crate) fn state_interface(&self) -> HostResult<Option<&Lv2StateInterface>> {
        let (descriptor, _) = self.instance_parts()?;
        state_interface_from_descriptor(descriptor)
    }
}

impl Drop for InstantiatedPlugin {
    fn drop(&mut self) {
        // LV2 requires deactivate() before cleanup, so do it even when the host
        // forgot (for example because a sample-rate change replaced the live
        // instance, or because the owner was dropped while still processing).
        let _ = self.deactivate();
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
        max_block_frames: u32,
        sequence_size: u32,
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
        _max_block_frames: u32,
        _sequence_size: u32,
    ) -> HostResult<InstantiatedPlugin> {
        Err(HostError::Unsupported(
            "LV2 instantiation requires lilv; build with `--features hph-cli/lv2` and install lilv via vcpkg (Windows) or your system package manager (Linux/macOS)".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::{c_char, CStr};
    use std::ptr;

    fn plugin_with_features(required: &[&str], optional: &[&str]) -> DiscoveredPlugin {
        DiscoveredPlugin {
            uri: "http://example.org/plugin".into(),
            name: "Test".into(),
            vendor: String::new(),
            version: String::new(),
            description: String::new(),
            required_features: required.iter().map(|s| (*s).to_string()).collect(),
            optional_features: optional.iter().map(|s| (*s).to_string()).collect(),
            main_input_group: None,
            main_output_group: None,
            latency_port_index: None,
            supports_state: false,
            ports: Vec::new(),
        }
    }

    fn plugin_with_ports(
        ports: Vec<DiscoveredPort>,
        main_input_group: Option<&str>,
        main_output_group: Option<&str>,
    ) -> DiscoveredPlugin {
        let mut plugin = plugin_with_features(&[], &[]);
        plugin.ports = ports;
        plugin.main_input_group = main_input_group.map(str::to_string);
        plugin.main_output_group = main_output_group.map(str::to_string);
        plugin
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
            atom_buffer_types: Vec::new(),
            atom_supports: Vec::new(),
            minimum_size: None,
            as_large_as: None,
            group: None,
            metadata: DiscoveredParamMetadata::default(),
            default: None,
            min: None,
            max: None,
        }
    }

    fn grouped_audio_port(
        index: u32,
        is_input: bool,
        group_uri: &str,
        group_name: &str,
    ) -> DiscoveredPort {
        DiscoveredPort {
            group: Some(DiscoveredPortGroup {
                uri: group_uri.into(),
                name: group_name.into(),
            }),
            ..audio_port(index, is_input)
        }
    }

    #[test]
    fn audio_port_indices_are_sorted_by_lv2_index() {
        let plugin = plugin_with_ports(
            vec![
                audio_port(2, false),
                DiscoveredPort {
                    is_audio: false,
                    ..audio_port(1, true)
                },
                audio_port(0, true),
            ],
            None,
            None,
        );
        let (inputs, outputs) = plugin.audio_port_indices();
        assert_eq!(inputs, vec![0]);
        assert_eq!(outputs, vec![2]);
    }

    #[test]
    fn audio_buses_group_stereo_channels_and_use_main_metadata() {
        let plugin = plugin_with_ports(
            vec![
                grouped_audio_port(0, true, "urn:test:in", "Input"),
                grouped_audio_port(1, true, "urn:test:in", "Input"),
                grouped_audio_port(2, false, "urn:test:out", "Output"),
                grouped_audio_port(3, false, "urn:test:out", "Output"),
            ],
            Some("urn:test:in"),
            Some("urn:test:out"),
        );

        let buses = plugin.audio_buses();
        assert_eq!(buses.len(), 2);
        assert_eq!(buses[0].name, "Input");
        assert!(buses[0].is_input && buses[0].is_main);
        assert_eq!(buses[0].port_indices, vec![0, 1]);
        assert_eq!(buses[1].name, "Output");
        assert!(!buses[1].is_input && buses[1].is_main);
        assert_eq!(buses[1].port_indices, vec![2, 3]);

        let (inputs, outputs) = plugin.audio_port_indices();
        assert_eq!(inputs, vec![0, 1]);
        assert_eq!(outputs, vec![2, 3]);
    }

    #[test]
    fn audio_buses_form_one_bus_per_direction_without_group_metadata() {
        let plugin = plugin_with_ports(
            vec![
                audio_port(0, true),
                audio_port(1, true),
                audio_port(2, false),
                audio_port(3, false),
            ],
            None,
            None,
        );

        let buses = plugin.audio_buses();
        assert_eq!(buses.len(), 2);
        assert!(buses[0].is_input && buses[0].is_main);
        assert_eq!(buses[0].port_indices, vec![0, 1]);
        assert!(!buses[1].is_input && buses[1].is_main);
        assert_eq!(buses[1].port_indices, vec![2, 3]);
    }

    #[test]
    fn audio_buses_fall_back_to_first_group_as_main() {
        let plugin = plugin_with_ports(
            vec![
                grouped_audio_port(0, true, "urn:test:aux", "Aux"),
                grouped_audio_port(1, true, "urn:test:main", "Main"),
            ],
            Some("urn:test:missing"),
            None,
        );

        let buses = plugin.audio_buses();
        assert_eq!(buses.len(), 2);
        assert_eq!(buses[0].name, "Aux");
        assert!(buses[0].is_main);
        assert!(!buses[1].is_main);
    }

    #[test]
    fn atom_port_midi_classification_uses_buffer_type_and_supports() {
        // A sequence port that declares MIDI support is a MIDI sequence.
        let mut midi = audio_port(0, true);
        midi.is_audio = false;
        midi.is_atom = true;
        midi.atom_buffer_types = vec![uri::LV2_ATOM_SEQUENCE.into()];
        midi.atom_supports = vec![uri::LV2_MIDI_EVENT.into()];
        assert!(midi.supports_midi());
        assert!(midi.is_sequence());
        assert!(midi.is_midi_sequence());

        // Declaring MIDI support on a non-sequence buffer type is not a MIDI
        // sequence, so it must not be wired up as one.
        let mut non_sequence = midi.clone();
        non_sequence.atom_buffer_types = vec![uri::LV2_ATOM_NS.to_string() + "Chunk"];
        assert!(non_sequence.supports_midi());
        assert!(!non_sequence.is_sequence());
        assert!(!non_sequence.is_midi_sequence());

        // A sequence that does not declare MIDI support carries other events.
        let mut non_midi = midi.clone();
        non_midi.atom_supports = vec![uri::LV2_ATOM_NS.to_string() + "Object"];
        assert!(!non_midi.supports_midi());
        assert!(non_midi.is_sequence());
        assert!(!non_midi.is_midi_sequence());

        // Non-atom ports are never sequences even if the metadata is set.
        let mut not_atom = midi.clone();
        not_atom.is_atom = false;
        assert!(!not_atom.is_sequence());
        assert!(!not_atom.is_midi_sequence());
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
                    512,
                    32 * 1024,
                )
                .unwrap_err();
            assert!(matches!(err, HostError::Unsupported(_)));
        }
    }

    static STATE_INTERFACE: Lv2StateInterface = Lv2StateInterface {
        save: None,
        restore: None,
    };

    fn descriptor_with_extension_data(
        extension_data: Option<unsafe extern "C" fn(*const c_char) -> *const c_void>,
    ) -> Lv2Descriptor {
        Lv2Descriptor {
            uri: ptr::null(),
            instantiate: None,
            connect_port: None,
            activate: None,
            run: None,
            deactivate: None,
            cleanup: None,
            extension_data,
        }
    }

    unsafe extern "C" fn extension_data_with_state(uri: *const c_char) -> *const c_void {
        if uri.is_null() {
            return ptr::null();
        }
        let requested = unsafe { CStr::from_ptr(uri) }.to_str().ok();
        if requested == Some(uri::LV2_STATE_INTERFACE) {
            &STATE_INTERFACE as *const Lv2StateInterface as *const c_void
        } else {
            ptr::null()
        }
    }

    unsafe extern "C" fn extension_data_without_state(_uri: *const c_char) -> *const c_void {
        ptr::null()
    }

    #[test]
    fn state_interface_is_looked_up_by_uri() {
        let descriptor = descriptor_with_extension_data(Some(extension_data_with_state));
        let interface = state_interface_from_descriptor(&descriptor)
            .expect("state lookup should succeed")
            .expect("state interface should be present");

        assert_eq!(
            interface as *const Lv2StateInterface as *const c_void,
            &STATE_INTERFACE as *const Lv2StateInterface as *const c_void
        );
    }

    #[test]
    fn state_interface_lookup_returns_none_when_extension_is_absent() {
        let descriptor = descriptor_with_extension_data(Some(extension_data_without_state));
        assert!(state_interface_from_descriptor(&descriptor)
            .expect("state lookup should succeed")
            .is_none());
    }

    #[test]
    fn state_interface_lookup_returns_none_without_extension_callback() {
        let descriptor = descriptor_with_extension_data(None);
        assert!(state_interface_from_descriptor(&descriptor)
            .expect("state lookup should succeed")
            .is_none());
    }
}
