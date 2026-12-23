use crate::instance::Lv2PluginInstance;
use crate::uri;
use hph_core::*;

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

        if self.plugin.ports.iter().any(|port| port.is_midi_sequence()) {
            out.push(ExtensionProbeResult {
                name: uri::LV2_MIDI_EVENT.into(),
                supported: true,
                valid_vtable: true,
                notes: "MIDI 1.0 events are exchanged over atom:Sequence ports".into(),
            });
        }

        for port in self
            .plugin
            .ports
            .iter()
            .filter(|port| port.is_atom && !port.is_midi_sequence())
        {
            let buffer_types = if port.atom_buffer_types.is_empty() {
                "none".to_string()
            } else {
                port.atom_buffer_types.join(", ")
            };
            let behavior = if port.is_sequence() {
                "hph connects an empty atom:Sequence but does not exchange its events"
            } else {
                "hph connects a zeroed buffer but does not exchange its events"
            };
            out.push(ExtensionProbeResult {
                name: format!("atom-port:{}", port.index),
                supported: false,
                valid_vtable: false,
                notes: format!(
                    "Atom port '{}' (bufferType: {buffer_types}) is not a midi:MidiEvent atom:Sequence; {behavior}",
                    port.name
                ),
            });
        }

        if self.plugin.latency_port_index.is_some() {
            out.push(ExtensionProbeResult {
                name: "latency-reporting".into(),
                supported: true,
                valid_vtable: true,
                notes: String::new(),
            });
        }

        out
    }
}
