//! `PluginInstance` implementation for LV2 plugins.
//!
//! Phase 3 step 4 wires live instances into the normal hph lifecycle and audio
//! path. Step 5 applies host parameter events to LV2 control ports, step 6
//! reports LV2 latency-port values, and phase 4 adds state save/restore.
//! Atom/event ports remain deferred to phase 5.

use crate::discovery::{DiscoveredPlugin, InstantiatedPlugin};
use crate::uri;
use hph_core::{
    AudioPortInfo, ExtensionProbeResult, HostError, HostResult, NotePortInfo, ParamFlags,
    ParamInfo, PluginContractChecks, PluginDescriptorInfo, PluginGui, PluginInstance, ProcessEvent,
    ProcessStatus,
};
use std::ffi::c_void;
use std::path::PathBuf;

pub struct Lv2PluginInstance {
    descriptor: PluginDescriptorInfo,
    plugin: DiscoveredPlugin,
    bundle_dir: PathBuf,
    live: Option<InstantiatedPlugin>,
    activated: bool,
    sample_rate: f64,
    max_frames: usize,
    audio_inputs: Vec<u32>,
    audio_outputs: Vec<u32>,
    control_ports: Vec<u32>,
    control_values: Vec<f32>,
    latency_port: Option<u32>,
    latency_value: f32,
    latency: Option<u32>,
    cv_ports: Vec<u32>,
    cv_buffers: Vec<Vec<f32>>,
    silence: Vec<f32>,
}

impl Lv2PluginInstance {
    pub(crate) fn new(
        descriptor: PluginDescriptorInfo,
        plugin: DiscoveredPlugin,
        bundle_dir: PathBuf,
    ) -> Self {
        let (audio_inputs, audio_outputs) = InstantiatedPlugin::audio_port_indices(&plugin.ports);
        let latency_port = plugin.latency_port_index;
        let mut control_ports: Vec<(u32, f32)> = plugin
            .ports
            .iter()
            .filter(|port| port.is_control && !port.is_cv && Some(port.index) != latency_port)
            .map(|port| (port.index, port.default.unwrap_or(0.0) as f32))
            .collect();
        control_ports.sort_unstable_by_key(|(index, _)| *index);
        let mut cv_ports: Vec<u32> = plugin
            .ports
            .iter()
            .filter(|port| port.is_cv)
            .map(|port| port.index)
            .collect();
        cv_ports.sort_unstable();

        let control_values: Vec<f32> = control_ports.iter().map(|(_, value)| *value).collect();

        Self {
            descriptor,
            plugin,
            bundle_dir,
            live: None,
            activated: false,
            sample_rate: 0.0,
            max_frames: 0,
            audio_inputs,
            audio_outputs,
            control_ports: control_ports.into_iter().map(|(index, _)| index).collect(),
            control_values,
            latency_port,
            latency_value: 0.0,
            latency: latency_port.map(|_| 0),
            cv_ports,
            cv_buffers: Vec::new(),
            silence: Vec::new(),
        }
    }

    fn control_slot(&self, id: u32) -> Option<usize> {
        self.control_ports.iter().position(|&port| port == id)
    }

    fn control_port(&self, id: u32) -> Option<&crate::discovery::DiscoveredPort> {
        self.plugin
            .ports
            .iter()
            .find(|port| port.index == id && port.is_control && !port.is_cv)
    }

    /// Apply host parameter events to the control-port scratch values that are
    /// connected to the live LV2 instance for each process block.
    fn apply_param_events(&mut self, events: &[ProcessEvent]) -> HostResult<()> {
        for event in events {
            match event {
                ProcessEvent::ParamValue {
                    param_id, value, ..
                } => {
                    let port = self.control_port(*param_id).ok_or_else(|| {
                        HostError::Unsupported(format!(
                            "LV2 parameter ID {param_id} is not a control port"
                        ))
                    })?;
                    let slot = self.control_slot(*param_id).ok_or_else(|| {
                        HostError::Unsupported(format!(
                            "LV2 parameter ID {param_id} is not a control port"
                        ))
                    })?;
                    let min = port.min.unwrap_or(0.0);
                    let max = port.max.unwrap_or(1.0);
                    let (low, high) = if min <= max { (min, max) } else { (max, min) };
                    self.control_values[slot] = (*value).clamp(low, high) as f32;
                }
                ProcessEvent::ParamMod { .. } => {
                    return Err(HostError::Unsupported(
                        "LV2 parameter modulation is not supported until a later step".into(),
                    ));
                }
                ProcessEvent::NoteOn { .. }
                | ProcessEvent::NoteOff { .. }
                | ProcessEvent::Midi1 { .. } => {
                    return Err(HostError::Unsupported(
                        "LV2 note and MIDI events are not supported until Phase 5".into(),
                    ));
                }
            }
        }
        Ok(())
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

    fn note_ports(&self) -> Vec<NotePortInfo> {
        self.plugin
            .ports
            .iter()
            .filter(|port| port.is_atom && port.supports_midi)
            .map(|port| NotePortInfo {
                id: port.index,
                index: port.index,
                name: port.name.clone(),
                is_input: port.is_input,
                supported_dialects: 1,
                preferred_dialect: 1,
            })
            .collect()
    }

    fn params(&self) -> Vec<ParamInfo> {
        self.control_ports
            .iter()
            .filter_map(|&id| self.control_port(id))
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
                    is_automatable: true,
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
        self.control_slot(param_id)
            .and_then(|slot| self.control_values.get(slot))
            .map(|value| f64::from(*value))
            .or_else(|| self.control_port(param_id).and_then(|port| port.default))
    }

    fn param_value_to_text(&self, _param_id: u32, value: f64) -> Option<String> {
        Some(format!("{value:.3}"))
    }

    fn param_text_to_value(&self, _param_id: u32, text: &str) -> Option<f64> {
        text.trim().parse::<f64>().ok()
    }

    fn flush_params(
        &mut self,
        events: &[ProcessEvent],
        _out_events: &mut Vec<ProcessEvent>,
    ) -> HostResult<()> {
        self.apply_param_events(events)
    }

    fn activate(&mut self, sample_rate: f64, _min_frames: u32, max_frames: u32) -> HostResult<()> {
        if self.activated {
            return Ok(());
        }

        let unsupported = self.plugin.unsupported_required_features();
        if !unsupported.is_empty() {
            return Err(HostError::Unsupported(format!(
                "LV2 plugin requires unsupported feature(s): {}",
                unsupported.join(", ")
            )));
        }
        if self.plugin.ports.iter().any(|port| port.is_atom) {
            return Err(HostError::Unsupported(
                "LV2 atom/event ports are not supported until a later step".into(),
            ));
        }

        if self.live.is_none() || self.sample_rate != sample_rate {
            self.live = None;
            self.live = Some(crate::discovery::system_discovery().instantiate(
                &self.bundle_dir,
                &self.plugin.uri,
                sample_rate,
            )?);
            self.sample_rate = sample_rate;
        }

        let live = self
            .live
            .as_ref()
            .ok_or_else(|| HostError::InitError("LV2 instance was not created".into()))?;
        live.activate()?;

        self.max_frames = (max_frames as usize).max(256);
        // Control values are deliberately kept across activation so values
        // flushed before activate() are still connected to the live instance.
        self.latency_value = 0.0;
        self.latency = self.latency_port.map(|_| 0);
        self.cv_buffers = vec![vec![0.0f32; self.max_frames]; self.cv_ports.len()];
        self.silence = vec![0.0f32; self.max_frames];
        self.activated = true;
        Ok(())
    }

    fn deactivate(&mut self) {
        if !self.activated {
            return;
        }
        if let Some(live) = &self.live {
            let _ = live.deactivate();
        }
        self.activated = false;
    }

    fn start_processing(&mut self) -> HostResult<()> {
        if !self.activated {
            return Err(HostError::ProcessError(
                "Cannot start processing a deactivated LV2 plugin".into(),
            ));
        }
        Ok(())
    }

    fn process(
        &mut self,
        buffers: &mut hph_core::AudioProcessBuffers<'_>,
        in_events: &[ProcessEvent],
        _out_events: &mut Vec<ProcessEvent>,
    ) -> HostResult<ProcessStatus> {
        if !self.activated {
            return Err(HostError::ProcessError(
                "Cannot process a deactivated LV2 plugin".into(),
            ));
        }
        self.apply_param_events(in_events)?;

        let frames = buffers.num_frames;
        if frames > self.max_frames {
            return Err(HostError::ProcessError(format!(
                "Block size {frames} exceeds activated LV2 maximum of {}",
                self.max_frames
            )));
        }

        let live = self
            .live
            .as_ref()
            .ok_or_else(|| HostError::ProcessError("LV2 instance was not created".into()))?;

        for (slot, &index) in self.audio_inputs.iter().enumerate() {
            let ptr = buffers.inputs.get(slot).map_or_else(
                || self.silence.as_mut_ptr(),
                |slice| slice.as_ptr() as *mut f32,
            ) as *mut c_void;
            unsafe { live.connect_port(index, ptr)? };
        }
        for (slot, &index) in self.audio_outputs.iter().enumerate() {
            let ptr = buffers
                .outputs
                .get_mut(slot)
                .map_or_else(|| self.silence.as_mut_ptr(), |slice| slice.as_mut_ptr())
                as *mut c_void;
            unsafe { live.connect_port(index, ptr)? };
        }
        for (slot, &index) in self.control_ports.iter().enumerate() {
            let ptr = (&mut self.control_values[slot] as *mut f32) as *mut c_void;
            unsafe { live.connect_port(index, ptr)? };
        }
        if let Some(index) = self.latency_port {
            let ptr = (&mut self.latency_value as *mut f32) as *mut c_void;
            unsafe { live.connect_port(index, ptr)? };
        }
        for (slot, &index) in self.cv_ports.iter().enumerate() {
            let ptr = self.cv_buffers[slot].as_mut_ptr() as *mut c_void;
            unsafe { live.connect_port(index, ptr)? };
        }

        live.run(frames as u32)?;
        if self.latency_port.is_some() {
            self.latency = Some(self.latency_value.round().max(0.0) as u32);
        }
        Ok(ProcessStatus::Continue)
    }

    fn supports_state(&self) -> bool {
        self.live
            .as_ref()
            .and_then(|live| live.state_interface().ok().flatten())
            .is_some_and(|interface| interface.save.is_some() && interface.restore.is_some())
    }

    fn save_state(&self) -> HostResult<Vec<u8>> {
        let live = self.live.as_ref().ok_or_else(|| {
            HostError::StateError("LV2 state can only be saved after activate()".into())
        })?;
        let interface = live
            .state_interface()?
            .ok_or_else(|| HostError::StateError("LV2 plugin has no state interface".into()))?;
        let handle = live.handle()?;
        crate::state::save(interface, handle, live.features())
    }

    fn load_state(&mut self, data: &[u8]) -> HostResult<()> {
        let live = self.live.as_ref().ok_or_else(|| {
            HostError::StateError("LV2 state can only be loaded after activate()".into())
        })?;
        let interface = live
            .state_interface()?
            .ok_or_else(|| HostError::StateError("LV2 plugin has no state interface".into()))?;
        let handle = live.handle()?;
        crate::state::restore(interface, handle, live.features(), data)
    }

    fn latency_samples(&self) -> Option<u32> {
        self.latency
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::DiscoveredPort;
    use hph_core::PluginDescriptorInfo;

    fn instance() -> Lv2PluginInstance {
        instance_with_latency(None)
    }

    fn instance_with_latency(latency_port_index: Option<u32>) -> Lv2PluginInstance {
        let mut ports = vec![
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
        if let Some(index) = latency_port_index {
            ports.push(DiscoveredPort {
                index,
                symbol: "latency".into(),
                name: "Latency".into(),
                is_input: false,
                is_audio: false,
                is_control: true,
                is_cv: false,
                is_atom: false,
                supports_midi: false,
                default: None,
                min: None,
                max: None,
            });
        }
        let plugin = DiscoveredPlugin {
            uri: "http://example.org/plugin".into(),
            name: "Plugin".into(),
            vendor: String::new(),
            version: String::new(),
            description: String::new(),
            required_features: Vec::new(),
            optional_features: Vec::new(),
            latency_port_index,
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
            PathBuf::from("C:/fake/lv2/bundle.lv2"),
        )
    }

    fn atom_port(index: u32, is_input: bool, supports_midi: bool) -> DiscoveredPort {
        DiscoveredPort {
            index,
            symbol: format!("atom{index}"),
            name: format!("Atom {index}"),
            is_input,
            is_audio: false,
            is_control: false,
            is_cv: false,
            is_atom: true,
            supports_midi,
            default: None,
            min: None,
            max: None,
        }
    }

    fn param_event(param_id: u32, value: f64) -> ProcessEvent {
        ProcessEvent::ParamValue {
            sample_offset: 0,
            param_id,
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value,
        }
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
        assert!(params[0].flags.is_automatable);
        assert_eq!(inst.get_param_value(2), Some(0.25));
    }

    #[test]
    fn note_ports_include_only_midi_capable_atom_ports() {
        let mut inst = instance();
        inst.plugin.ports.push(atom_port(4, true, true));
        inst.plugin.ports.push(atom_port(5, false, true));
        inst.plugin.ports.push(atom_port(6, true, false));
        let mut non_atom = atom_port(7, true, true);
        non_atom.is_atom = false;
        inst.plugin.ports.push(non_atom);

        let ports = inst.note_ports();
        assert_eq!(ports.len(), 2);

        assert_eq!(ports[0].id, 4);
        assert_eq!(ports[0].index, 4);
        assert_eq!(ports[0].name, "Atom 4");
        assert!(ports[0].is_input);
        assert_eq!(ports[0].supported_dialects, 1);
        assert_eq!(ports[0].preferred_dialect, 1);

        assert_eq!(ports[1].id, 5);
        assert!(!ports[1].is_input);
    }

    #[test]
    fn note_ports_are_empty_without_midi_atom_ports() {
        assert!(instance().note_ports().is_empty());
    }

    #[test]
    fn flush_params_updates_live_control_values() {
        let mut inst = instance();
        let mut out_events = Vec::new();

        assert!(inst
            .flush_params(&[param_event(2, 0.75)], &mut out_events)
            .is_ok());
        assert_eq!(inst.get_param_value(2), Some(0.75));
    }

    #[test]
    fn control_values_are_clamped_to_port_range() {
        let mut inst = instance();
        let mut out_events = Vec::new();

        assert!(inst
            .flush_params(&[param_event(2, 5.0)], &mut out_events)
            .is_ok());
        assert_eq!(inst.get_param_value(2), Some(1.0));

        assert!(inst
            .flush_params(&[param_event(2, -1.0)], &mut out_events)
            .is_ok());
        assert_eq!(inst.get_param_value(2), Some(0.0));
    }

    #[test]
    fn latency_port_is_reported_but_not_exposed_as_a_param() {
        let inst = instance_with_latency(Some(3));

        let params = inst.params();
        assert_eq!(params.len(), 1);
        assert_eq!(params[0].id, 2);
        assert_eq!(inst.get_param_value(3), None);
        assert_eq!(inst.latency_samples(), Some(0));

        let probes = inst.probe_extensions();
        assert!(probes.iter().any(|probe| {
            probe.name == "latency-reporting" && probe.supported && probe.valid_vtable
        }));
    }

    #[test]
    fn unsupported_events_are_rejected() {
        let mut inst = instance();
        let mut out_events = Vec::new();
        let note = ProcessEvent::NoteOn {
            sample_offset: 0,
            port_index: 0,
            channel: 0,
            key: 60,
            note_id: 1,
            velocity: 0.5,
        };

        assert!(matches!(
            inst.flush_params(&[note], &mut out_events),
            Err(HostError::Unsupported(_))
        ));
        assert!(matches!(
            inst.flush_params(&[param_event(99, 0.5)], &mut out_events),
            Err(HostError::Unsupported(_))
        ));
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
    fn activation_rejects_unsupported_required_features() {
        let mut inst = instance();
        inst.plugin.required_features = vec!["http://example.org/unsupported".into()];
        assert!(matches!(
            inst.activate(48_000.0, 1, 256),
            Err(HostError::Unsupported(_))
        ));
        assert!(!inst.activated);
    }

    #[test]
    fn state_requires_an_activated_instance() {
        let mut inst = instance();

        assert!(!inst.supports_state());
        assert!(matches!(inst.save_state(), Err(HostError::StateError(_))));
        assert!(matches!(
            inst.load_state(&[]),
            Err(HostError::StateError(_))
        ));
    }

    #[test]
    fn processing_before_activation_is_rejected() {
        use hph_core::AudioProcessBuffers;

        let mut inst = instance();
        let input = [0.0f32; 4];
        let mut output = [0.0f32; 4];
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
            inst.process(&mut buffers, &[], &mut out_events),
            Err(HostError::ProcessError(_))
        ));
        assert!(matches!(
            inst.start_processing(),
            Err(HostError::ProcessError(_))
        ));
    }
}
