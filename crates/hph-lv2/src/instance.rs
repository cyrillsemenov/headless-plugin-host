//! Discovery-oriented `PluginInstance` implementation for LV2 plugins.
//!
//! Phase 2 exposes descriptors, ports, parameters, and feature support through
//! the existing `hph inspect` path. Audio processing and state remain deferred
//! to later Phase 3 steps and report `Unsupported`.

use crate::discovery::DiscoveredPlugin;
use crate::uri;
use hph_core::{
    AudioPortInfo, ExtensionProbeResult, HostError, HostResult, ParamFlags, ParamInfo,
    PluginContractChecks, PluginDescriptorInfo, PluginGui, PluginInstance, ProcessEvent,
    ProcessStatus,
};

pub struct Lv2PluginInstance {
    descriptor: PluginDescriptorInfo,
    plugin: DiscoveredPlugin,
}

impl Lv2PluginInstance {
    pub(crate) fn new(descriptor: PluginDescriptorInfo, plugin: DiscoveredPlugin) -> Self {
        Self { descriptor, plugin }
    }

    fn control_port(&self, id: u32) -> Option<&crate::discovery::DiscoveredPort> {
        self.plugin
            .ports
            .iter()
            .find(|port| port.index == id && port.is_control && !port.is_cv)
    }
}

impl PluginGui for Lv2PluginInstance {}

impl PluginContractChecks for Lv2PluginInstance {
    fn probe_extensions(&self) -> Vec<ExtensionProbeResult> {
        let mut out = Vec::new();

        for feature in &self.plugin.required_features {
            let supported = uri::SUPPORTED_FEATURES.contains(&feature.as_str());
            out.push(ExtensionProbeResult {
                name: format!("required:{feature}"),
                supported,
                valid_vtable: supported,
                notes: if supported {
                    String::new()
                } else {
                    "Required LV2 feature is not supported by hph; plugin will not be processed"
                        .into()
                },
            });
        }

        for feature in &self.plugin.optional_features {
            let supported = uri::SUPPORTED_FEATURES.contains(&feature.as_str());
            out.push(ExtensionProbeResult {
                name: format!("optional:{feature}"),
                supported,
                valid_vtable: supported,
                notes: if supported {
                    String::new()
                } else {
                    "Optional LV2 feature is not provided by hph".into()
                },
            });
        }

        if self
            .plugin
            .ports
            .iter()
            .any(|port| port.is_atom && port.supports_midi)
        {
            out.push(ExtensionProbeResult {
                name: uri::LV2_MIDI_EVENT.into(),
                supported: false,
                valid_vtable: false,
                notes: "LV2 MIDI/event ports are not implemented until Phase 5".into(),
            });
        }

        if self.plugin.has_latency_port {
            out.push(ExtensionProbeResult {
                name: "latency-reporting".into(),
                supported: false,
                valid_vtable: false,
                notes: "LV2 latency port values are not read until Phase 3".into(),
            });
        }

        out
    }
}

impl PluginInstance for Lv2PluginInstance {
    fn descriptor(&self) -> &PluginDescriptorInfo {
        &self.descriptor
    }

    fn audio_ports(&self) -> Vec<AudioPortInfo> {
        let mut input_index = 0;
        let mut output_index = 0;
        self.plugin
            .ports
            .iter()
            .filter(|port| port.is_audio)
            .map(|port| {
                let is_main = if port.is_input {
                    let main = input_index == 0;
                    input_index += 1;
                    main
                } else {
                    let main = output_index == 0;
                    output_index += 1;
                    main
                };
                AudioPortInfo {
                    id: port.index,
                    index: port.index,
                    name: port.name.clone(),
                    is_input: port.is_input,
                    channel_count: 1,
                    is_main,
                    port_type: "audio".into(),
                    in_place_pair_id: None,
                    prefers_64bit: false,
                }
            })
            .collect()
    }

    fn note_ports(&self) -> Vec<hph_core::NotePortInfo> {
        Vec::new()
    }

    fn params(&self) -> Vec<ParamInfo> {
        self.plugin
            .ports
            .iter()
            .filter(|port| port.is_control && !port.is_cv)
            .map(|port| ParamInfo {
                id: port.index,
                index: port.index,
                name: port.name.clone(),
                module: port.symbol.clone(),
                min_value: port.min.unwrap_or(0.0),
                max_value: port.max.unwrap_or(1.0),
                default_value: port.default.unwrap_or(0.0),
                flags: ParamFlags {
                    is_stepped: false,
                    is_periodic: false,
                    is_hidden: false,
                    is_readonly: false,
                    is_bypass: false,
                    is_automatable: false,
                    is_automatable_per_note_id: false,
                    is_automatable_per_key: false,
                    is_automatable_per_channel: false,
                    is_automatable_per_port: false,
                    is_modulatable: false,
                    is_modulatable_per_note_id: false,
                    is_modulatable_per_key: false,
                    is_modulatable_per_channel: false,
                    is_modulatable_per_port: false,
                    requires_process: false,
                    raw_bits: 0,
                },
            })
            .collect()
    }

    fn get_param_value(&self, param_id: u32) -> Option<f64> {
        self.control_port(param_id).and_then(|port| port.default)
    }

    fn param_value_to_text(&self, _param_id: u32, value: f64) -> Option<String> {
        Some(format!("{value:.3}"))
    }

    fn param_text_to_value(&self, _param_id: u32, text: &str) -> Option<f64> {
        text.trim().parse::<f64>().ok()
    }

    fn activate(
        &mut self,
        _sample_rate: f64,
        _min_frames: u32,
        _max_frames: u32,
    ) -> HostResult<()> {
        let unsupported = self.plugin.unsupported_required_features();
        if !unsupported.is_empty() {
            return Err(HostError::Unsupported(format!(
                "LV2 plugin requires unsupported feature(s): {}",
                unsupported.join(", ")
            )));
        }
        Err(HostError::Unsupported(
            "LV2 audio processing is not implemented until Phase 3".into(),
        ))
    }

    fn deactivate(&mut self) {}

    fn process(
        &mut self,
        _buffers: &mut hph_core::AudioProcessBuffers<'_>,
        _in_events: &[ProcessEvent],
        _out_events: &mut Vec<ProcessEvent>,
    ) -> HostResult<ProcessStatus> {
        Err(HostError::Unsupported(
            "LV2 audio processing is not implemented until Phase 3".into(),
        ))
    }

    fn supports_state(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::DiscoveredPort;
    use hph_core::PluginDescriptorInfo;

    fn instance() -> Lv2PluginInstance {
        let ports = vec![
            DiscoveredPort {
                index: 0,
                symbol: "in".into(),
                name: "Audio In".into(),
                is_input: true,
                is_audio: true,
                is_control: false,
                is_cv: false,
                is_atom: false,
                supports_midi: false,
                default: None,
                min: None,
                max: None,
            },
            DiscoveredPort {
                index: 1,
                symbol: "out".into(),
                name: "Audio Out".into(),
                is_input: false,
                is_audio: true,
                is_control: false,
                is_cv: false,
                is_atom: false,
                supports_midi: false,
                default: None,
                min: None,
                max: None,
            },
            DiscoveredPort {
                index: 2,
                symbol: "level".into(),
                name: "Level".into(),
                is_input: true,
                is_audio: false,
                is_control: true,
                is_cv: false,
                is_atom: false,
                supports_midi: false,
                default: Some(0.25),
                min: Some(0.0),
                max: Some(1.0),
            },
        ];
        let plugin = DiscoveredPlugin {
            uri: "http://example.org/plugin".into(),
            name: "Plugin".into(),
            vendor: String::new(),
            version: String::new(),
            description: String::new(),
            required_features: Vec::new(),
            optional_features: Vec::new(),
            has_latency_port: false,
            ports,
        };
        Lv2PluginInstance::new(
            PluginDescriptorInfo {
                format: hph_core::PluginFormat::Lv2,
                id: plugin.uri.clone(),
                name: plugin.name.clone(),
                vendor: String::new(),
                version: String::new(),
                url: String::new(),
                manual_url: String::new(),
                support_url: String::new(),
                description: String::new(),
                features: Vec::new(),
            },
            plugin,
        )
    }

    #[test]
    fn audio_ports_and_params_are_derived_from_discovery() {
        let inst = instance();
        let audio = inst.audio_ports();
        assert_eq!(audio.len(), 2);
        assert!(audio[0].is_input && audio[0].is_main);
        assert!(!audio[1].is_input && audio[1].is_main);

        let params = inst.params();
        assert_eq!(params.len(), 1);
        assert_eq!(params[0].id, 2);
        assert_eq!(params[0].default_value, 0.25);
        assert_eq!(inst.get_param_value(2), Some(0.25));
    }

    #[test]
    fn urid_features_are_reported_as_supported() {
        let mut inst = instance();
        inst.plugin.required_features = vec![uri::LV2_URID_MAP.into()];
        inst.plugin.optional_features = vec![uri::LV2_URID_UNMAP.into()];

        let probes = inst.probe_extensions();
        assert!(probes.iter().any(|probe| {
            probe.name == format!("required:{}", uri::LV2_URID_MAP)
                && probe.supported
                && probe.valid_vtable
        }));
        assert!(probes.iter().any(|probe| {
            probe.name == format!("optional:{}", uri::LV2_URID_UNMAP)
                && probe.supported
                && probe.valid_vtable
        }));
    }

    #[test]
    fn processing_reports_unsupported_until_later_steps() {
        let mut inst = instance();
        assert!(matches!(
            inst.activate(48000.0, 1, 256),
            Err(HostError::Unsupported(_))
        ));
    }
}
