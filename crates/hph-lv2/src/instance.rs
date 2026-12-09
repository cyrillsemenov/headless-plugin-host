//! `PluginInstance` implementation for LV2 plugins.
//!
//! Phase 3 step 4 wires live instances into the normal hph lifecycle and audio
//! path. Step 5 applies host parameter events to LV2 control ports, step 6
//! reports LV2 latency-port values, and phase 4 adds state save/restore.
//! Phase 5 adds MIDI 1.0 atom/event-port processing.

use crate::discovery::{DiscoveredPlugin, DiscoveredPort, InstantiatedPlugin};
use crate::{events, uri};
use hph_core::{
    AudioPortInfo, ExtensionProbeResult, HostError, HostResult, NotePortInfo, ParamFlags,
    ParamInfo, PluginContractChecks, PluginDescriptorInfo, PluginGui, PluginInstance, ProcessEvent,
    ProcessStatus,
};
use std::ffi::c_void;
use std::path::PathBuf;

/// Default size of the per-port atom sequence buffers. Event payloads that
/// exceed the buffer are reported as processing errors rather than truncated.
/// Ports may require a larger buffer via `rsz:minimumSize`.
const ATOM_BUFFER_BYTES: usize = 32 * 1024;

/// Largest atom buffer hph allocates for a port. A declared `rsz:minimumSize`
/// above this limit is rejected instead of attempting an unbounded allocation.
const MAX_ATOM_BUFFER_BYTES: usize = 64 * 1024 * 1024;

/// Scratch storage for one atom port.
///
/// `LV2_Atom` event bodies are 64-bit aligned, so the backing storage is a
/// `u64` vector rather than a byte vector whose base alignment is unspecified.
struct AtomBuffer {
    words: Vec<u64>,
}

impl AtomBuffer {
    fn new(byte_len: usize) -> Self {
        let words = byte_len.div_ceil(std::mem::size_of::<u64>());
        Self {
            words: vec![0; words],
        }
    }

    fn len_bytes(&self) -> usize {
        self.words.len() * std::mem::size_of::<u64>()
    }

    fn as_bytes(&self) -> &[u8] {
        // SAFETY: `words` is a live allocation of `len_bytes()` contiguous
        // bytes, and the resulting slice borrows it immutably.
        unsafe { std::slice::from_raw_parts(self.words.as_ptr() as *const u8, self.len_bytes()) }
    }

    fn as_bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: `words` is a live allocation of `len_bytes()` contiguous
        // bytes, and the resulting slice borrows it mutably.
        unsafe {
            std::slice::from_raw_parts_mut(self.words.as_mut_ptr() as *mut u8, self.len_bytes())
        }
    }

    fn as_mut_ptr(&mut self) -> *mut c_void {
        self.words.as_mut_ptr() as *mut c_void
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct AtomPortBinding {
    index: u32,
    is_sequence: bool,
    accepts_midi: bool,
    /// Buffer size required by the port, including `rsz:minimumSize` and
    /// `rsz:asLargeAs` constraints.
    buffer_bytes: u64,
}

impl AtomPortBinding {
    /// Byte length to allocate for this port.
    ///
    /// `rsz:minimumSize` and `rsz:asLargeAs` are plugin metadata, so an
    /// unreasonable request is reported instead of attempting to allocate it.
    fn byte_len(&self) -> HostResult<usize> {
        let requested = usize::try_from(self.buffer_bytes).unwrap_or(usize::MAX);
        if requested > MAX_ATOM_BUFFER_BYTES {
            Err(HostError::Unsupported(format!(
                "LV2 atom port {} requires a buffer of at least {requested} bytes, which exceeds the host limit of {MAX_ATOM_BUFFER_BYTES} bytes",
                self.index
            )))
        } else {
            Ok(requested)
        }
    }
}

/// Atom ports hph can host. Every atom port gets a valid, connected buffer so
/// plugins never see a dangling port pointer; only `atom:Sequence` ports are
/// initialized as sequences, and only ports that declare `midi:MidiEvent` are
/// written with or decoded for MIDI.
///
/// Buffer sizes start at [`ATOM_BUFFER_BYTES`], grow to satisfy
/// `rsz:minimumSize`, and then resolve `rsz:asLargeAs` references between atom
/// ports (including chains) until no port needs to grow.
fn atom_port_bindings(ports: &[DiscoveredPort]) -> (Vec<AtomPortBinding>, Vec<AtomPortBinding>) {
    let atom_ports: Vec<&DiscoveredPort> = ports.iter().filter(|port| port.is_atom).collect();
    let mut sizes: Vec<u64> = atom_ports
        .iter()
        .map(|port| port.minimum_size.unwrap_or(0).max(ATOM_BUFFER_BYTES as u64))
        .collect();

    let by_symbol: std::collections::HashMap<&str, usize> = atom_ports
        .iter()
        .enumerate()
        .map(|(slot, port)| (port.symbol.as_str(), slot))
        .collect();

    // Resolve asLargeAs references to a fixed point. A cycle converges in at
    // most one pass because every member ends up with the largest member's
    // size; longer chains need one pass per link.
    for _ in 0..atom_ports.len() {
        let mut changed = false;
        for (slot, port) in atom_ports.iter().enumerate() {
            let Some(symbol) = port.as_large_as.as_deref() else {
                continue;
            };
            let Some(&target) = by_symbol.get(symbol) else {
                continue;
            };
            if sizes[target] > sizes[slot] {
                sizes[slot] = sizes[target];
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    for (slot, port) in atom_ports.into_iter().enumerate() {
        let binding = AtomPortBinding {
            index: port.index,
            is_sequence: port.is_sequence(),
            accepts_midi: port.is_midi_sequence(),
            buffer_bytes: sizes[slot],
        };
        if port.is_input {
            inputs.push(binding);
        } else {
            outputs.push(binding);
        }
    }
    inputs.sort_unstable_by_key(|port| port.index);
    outputs.sort_unstable_by_key(|port| port.index);
    (inputs, outputs)
}

/// Ordered `[min, max]` for a control port, using LV2's conventional `0..=1`
/// range when the plugin declares none.
///
/// A few plugins declare reversed bounds; normalizing them keeps clamping and
/// the reported `ParamInfo` range in agreement.
fn control_range(port: &DiscoveredPort) -> (f64, f64) {
    let min = port.min.unwrap_or(0.0);
    let max = port.max.unwrap_or(1.0);
    if min <= max {
        (min, max)
    } else {
        (max, min)
    }
}

/// Value used for a control port before the plugin has run.
///
/// Output control ports often declare a range but no default, so seed them at
/// the low bound. The result is clamped to the declared range so parameter
/// validation sees a valid starting value.
fn control_initial_value(port: &DiscoveredPort) -> f64 {
    let (low, high) = control_range(port);
    port.default.unwrap_or(low).clamp(low, high)
}

fn has_port_property(port: &DiscoveredPort, property: &str) -> bool {
    port.metadata
        .port_properties
        .iter()
        .any(|value| value == property)
}

fn is_enabled_designation(port: &DiscoveredPort) -> bool {
    port.metadata.designation.as_deref() == Some(uri::LV2_ENABLED)
}

fn is_integer_port(port: &DiscoveredPort) -> bool {
    has_port_property(port, uri::LV2_INTEGER)
}

fn is_toggled_port(port: &DiscoveredPort) -> bool {
    has_port_property(port, uri::LV2_TOGGLED)
}

fn is_enumeration_port(port: &DiscoveredPort) -> bool {
    has_port_property(port, uri::LV2_ENUMERATION)
}

fn is_stepped_port(port: &DiscoveredPort) -> bool {
    is_integer_port(port)
        || is_toggled_port(port)
        || is_enumeration_port(port)
        || port.metadata.range_steps.is_some()
        || (is_enabled_designation(port) && control_range(port) == (0.0, 1.0))
}

fn is_hidden_port(port: &DiscoveredPort) -> bool {
    has_port_property(port, uri::LV2_PORT_PROPS_NOT_ON_GUI)
}

fn is_automatable_port(port: &DiscoveredPort) -> bool {
    port.is_input
        && !has_port_property(port, uri::LV2_PORT_PROPS_NOT_AUTOMATIC)
        && !has_port_property(port, uri::LV2_PORT_PROPS_TRIGGER)
}

fn nearest_scale_point(port: &DiscoveredPort, value: f64) -> Option<&str> {
    const SCALE_POINT_EPSILON: f64 = 1e-6;
    let mut best: Option<(&str, f64)> = None;
    for point in &port.metadata.scale_points {
        let distance = (point.value - value).abs();
        if distance > SCALE_POINT_EPSILON {
            continue;
        }
        match best {
            Some((_, best_distance)) if distance >= best_distance => {}
            _ => best = Some((point.label.as_str(), distance)),
        }
    }
    best.map(|(label, _)| label)
}

fn render_unit_value(render: &str, value: f64, is_integer: bool) -> Option<String> {
    if render.contains("%f") {
        let rendered = if is_integer {
            format!("{value:.0}")
        } else {
            format!("{value:.3}")
        };
        return Some(render.replace("%f", &rendered).replace("%%", "%"));
    }
    if render.contains("%d") || render.contains("%i") {
        let rendered = format!("{}", value.round() as i64);
        return Some(
            render
                .replace("%d", &rendered)
                .replace("%i", &rendered)
                .replace("%%", "%"),
        );
    }
    None
}

fn format_param_value(port: &DiscoveredPort, value: f64) -> String {
    if let Some(label) = nearest_scale_point(port, value) {
        return label.to_string();
    }

    if is_toggled_port(port) || (is_enabled_designation(port) && control_range(port) == (0.0, 1.0))
    {
        return if value >= 0.5 {
            "On".to_string()
        } else {
            "Off".to_string()
        };
    }

    let integer = is_integer_port(port);
    if let Some(unit) = &port.metadata.unit {
        if let Some(render) = &unit.render {
            if let Some(rendered) = render_unit_value(render, value, integer) {
                return rendered;
            }
        }
        let number = if integer {
            format!("{value:.0}")
        } else {
            format!("{value:.3}")
        };
        if let Some(symbol) = &unit.symbol {
            if !symbol.is_empty() {
                return format!("{number} {symbol}");
            }
        }
        return number;
    }

    if integer {
        format!("{value:.0}")
    } else {
        format!("{value:.3}")
    }
}

fn parse_param_text(port: &DiscoveredPort, text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }

    for point in &port.metadata.scale_points {
        if point.label.eq_ignore_ascii_case(trimmed) {
            return Some(point.value);
        }
    }

    if is_toggled_port(port) || (is_enabled_designation(port) && control_range(port) == (0.0, 1.0))
    {
        match trimmed.to_ascii_lowercase().as_str() {
            "on" | "true" | "yes" => return Some(1.0),
            "off" | "false" | "no" => return Some(0.0),
            _ => {}
        }
    }

    if let Ok(value) = trimmed.parse::<f64>() {
        return Some(value);
    }

    let cleaned = trimmed.replace(',', ".");
    if let Ok(value) = cleaned.parse::<f64>() {
        return Some(value);
    }

    let numeric: String = cleaned
        .chars()
        .take_while(|ch| ch.is_ascii_digit() || matches!(ch, '.' | '-' | '+' | 'e' | 'E'))
        .collect();
    numeric.parse::<f64>().ok()
}

pub struct Lv2PluginInstance {
    descriptor: PluginDescriptorInfo,
    plugin: DiscoveredPlugin,
    bundle_dir: PathBuf,
    live: Option<InstantiatedPlugin>,
    activated: bool,
    /// Advertised state-interface capability, available before instantiation.
    supports_state: bool,
    sample_rate: f64,
    max_frames: usize,
    instantiated_max_frames: usize,
    audio_inputs: Vec<u32>,
    audio_outputs: Vec<u32>,
    control_ports: Vec<u32>,
    control_values: Vec<f32>,
    latency_port: Option<u32>,
    latency_value: f32,
    latency: Option<u32>,
    cv_ports: Vec<u32>,
    cv_buffers: Vec<Vec<f32>>,
    atom_inputs: Vec<AtomPortBinding>,
    atom_outputs: Vec<AtomPortBinding>,
    atom_input_buffers: Vec<AtomBuffer>,
    atom_output_buffers: Vec<AtomBuffer>,
    atom_sequence_urid: u32,
    midi_event_urid: u32,
    silence: Vec<f32>,
}

impl Lv2PluginInstance {
    pub(crate) fn new(
        descriptor: PluginDescriptorInfo,
        plugin: DiscoveredPlugin,
        bundle_dir: PathBuf,
    ) -> Self {
        let (audio_inputs, audio_outputs) = plugin.audio_port_indices();
        let latency_port = plugin.latency_port_index;
        let mut control_ports: Vec<(u32, f32)> = plugin
            .ports
            .iter()
            .filter(|port| port.is_control && !port.is_cv && Some(port.index) != latency_port)
            .map(|port| (port.index, control_initial_value(port) as f32))
            .collect();
        control_ports.sort_unstable_by_key(|(index, _)| *index);
        let mut cv_ports: Vec<u32> = plugin
            .ports
            .iter()
            .filter(|port| port.is_cv)
            .map(|port| port.index)
            .collect();
        cv_ports.sort_unstable();
        let (atom_inputs, atom_outputs) = atom_port_bindings(&plugin.ports);

        let control_values: Vec<f32> = control_ports.iter().map(|(_, value)| *value).collect();
        let supports_state = plugin.supports_state;

        Self {
            descriptor,
            plugin,
            bundle_dir,
            live: None,
            activated: false,
            supports_state,
            sample_rate: 0.0,
            max_frames: 0,
            instantiated_max_frames: 0,
            audio_inputs,
            audio_outputs,
            control_ports: control_ports.into_iter().map(|(index, _)| index).collect(),
            control_values,
            latency_port,
            latency_value: 0.0,
            latency: latency_port.map(|_| 0),
            cv_ports,
            cv_buffers: Vec::new(),
            atom_inputs,
            atom_outputs,
            atom_input_buffers: Vec::new(),
            atom_output_buffers: Vec::new(),
            atom_sequence_urid: 0,
            midi_event_urid: 0,
            silence: Vec::new(),
        }
    }

    fn control_slot(&self, id: u32) -> Option<usize> {
        self.control_ports.iter().position(|&port| port == id)
    }

    fn control_port(&self, id: u32) -> Option<&DiscoveredPort> {
        self.plugin
            .ports
            .iter()
            .find(|port| port.index == id && port.is_control && !port.is_cv)
    }

    /// Apply host parameter events to the control-port scratch values that are
    /// connected to the live LV2 instance.
    ///
    /// Used by `flush_params()`, where there is no audio block to split. All
    /// values are applied in order (last wins), matching the block-rate control
    /// semantics of LV2 control ports. Sample-accurate offsets are honored by
    /// [`PluginInstance::process`] through sub-block splitting.
    ///
    /// Note and MIDI events are delivered through atom ports during
    /// [`PluginInstance::process`], not here.
    fn apply_param_events(&mut self, events: &[ProcessEvent]) -> HostResult<()> {
        self.validate_param_events(events)?;
        for event in events {
            if let ProcessEvent::ParamValue {
                param_id, value, ..
            } = event
            {
                self.apply_param_value(*param_id, *value);
            }
        }
        Ok(())
    }

    /// Validate parameter events without mutating control values.
    ///
    /// Only input control ports are writable. Output control ports are exposed
    /// as read-only parameters so their values can be polled after `run()`, but
    /// attempts to overwrite them are rejected.
    fn validate_param_events(&self, events: &[ProcessEvent]) -> HostResult<()> {
        for event in events {
            match event {
                ProcessEvent::ParamValue { param_id, .. } => {
                    let port = self.control_port(*param_id).ok_or_else(|| {
                        HostError::Unsupported(format!(
                            "LV2 parameter ID {param_id} is not a control port"
                        ))
                    })?;
                    if !port.is_input {
                        return Err(HostError::Unsupported(format!(
                            "LV2 parameter ID {param_id} is a read-only output control port"
                        )));
                    }
                    if self.control_slot(*param_id).is_none() {
                        return Err(HostError::Unsupported(format!(
                            "LV2 parameter ID {param_id} is not a control port"
                        )));
                    }
                }
                ProcessEvent::ParamMod { .. } => {
                    return Err(HostError::Unsupported(
                        "LV2 parameter modulation is not supported until a later step".into(),
                    ));
                }
                ProcessEvent::NoteOn { .. }
                | ProcessEvent::NoteOff { .. }
                | ProcessEvent::Midi1 { .. } => {}
            }
        }
        Ok(())
    }

    /// Store a validated input-control value, clamped to the port's range.
    fn apply_param_value(&mut self, param_id: u32, value: f64) {
        let Some(slot) = self.control_slot(param_id) else {
            return;
        };
        let Some(port) = self.control_port(param_id) else {
            return;
        };
        let (low, high) = control_range(port);
        self.control_values[slot] = value.clamp(low, high) as f32;
    }

    /// Connect control, latency, CV, and atom ports to host-owned storage.
    ///
    /// These buffers keep their addresses until deactivation, so this runs once
    /// at activation.
    fn connect_static_ports(&mut self) -> HostResult<()> {
        let live = self
            .live
            .as_ref()
            .ok_or_else(|| HostError::InitError("LV2 instance was not created".into()))?;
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
        for (slot, binding) in self.atom_inputs.iter().enumerate() {
            let ptr = self.atom_input_buffers[slot].as_mut_ptr();
            unsafe { live.connect_port(binding.index, ptr)? };
        }
        for (slot, binding) in self.atom_outputs.iter().enumerate() {
            let ptr = self.atom_output_buffers[slot].as_mut_ptr();
            unsafe { live.connect_port(binding.index, ptr)? };
        }
        Ok(())
    }

    fn atom_port_index(binding: &AtomPortBinding) -> HostResult<u16> {
        u16::try_from(binding.index).map_err(|_| {
            HostError::ProcessError(format!(
                "LV2 atom port index {} cannot be represented as a note port",
                binding.index
            ))
        })
    }

    /// Encode this block's MIDI events into each `midi:MidiEvent` atom input
    /// sequence. Non-MIDI atom inputs still receive a valid buffer: an empty
    /// sequence when declared as `atom:Sequence`, otherwise zeroed bytes.
    #[cfg(test)]
    fn prepare_atom_inputs(&mut self, frames: u32, in_events: &[ProcessEvent]) -> HostResult<()> {
        self.prepare_atom_inputs_window(0, frames, frames, in_events)
    }

    /// Encode the MIDI events for one sub-block into each atom input sequence.
    ///
    /// `base_offset` is the sub-block start within the original process call;
    /// events are filtered to `[base_offset, base_offset + frames)` and their
    /// timestamps are rebased so the plugin sees block-relative offsets.
    /// `block_frames` is the original block length, used to clamp events at or
    /// beyond the end into the final sub-block.
    fn prepare_atom_inputs_window(
        &mut self,
        base_offset: u32,
        frames: u32,
        block_frames: u32,
        in_events: &[ProcessEvent],
    ) -> HostResult<()> {
        for (slot, binding) in self.atom_inputs.iter().enumerate() {
            if !binding.is_sequence {
                self.atom_input_buffers[slot].as_bytes_mut().fill(0);
                continue;
            }
            let port = Self::atom_port_index(binding)?;
            let events = if binding.accepts_midi { in_events } else { &[] };
            events::write_sequence_window(
                self.atom_input_buffers[slot].as_bytes_mut(),
                self.atom_sequence_urid,
                self.midi_event_urid,
                port,
                base_offset,
                frames,
                block_frames,
                events,
            )?;
        }
        Ok(())
    }

    /// Clear atom outputs before `run()` so plugins can append to a valid
    /// empty sequence when they do not overwrite the buffer wholesale.
    /// Non-sequence outputs are zeroed; their contents are not decoded.
    fn prepare_atom_outputs(&mut self, frames: u32) -> HostResult<()> {
        for (slot, binding) in self.atom_outputs.iter().enumerate() {
            if !binding.is_sequence {
                self.atom_output_buffers[slot].as_bytes_mut().fill(0);
                continue;
            }
            let port = Self::atom_port_index(binding)?;
            events::write_sequence(
                self.atom_output_buffers[slot].as_bytes_mut(),
                self.atom_sequence_urid,
                self.midi_event_urid,
                port,
                frames,
                &[],
            )?;
        }
        Ok(())
    }

    /// Decode MIDI events produced on MIDI-capable atom outputs.
    #[cfg(test)]
    fn read_atom_outputs(&mut self, out_events: &mut Vec<ProcessEvent>) -> HostResult<()> {
        self.read_atom_outputs_window(0, out_events)
    }

    /// Decode MIDI events produced on MIDI-capable atom outputs for one
    /// sub-block, rebasing their timestamps by `base_offset`.
    fn read_atom_outputs_window(
        &mut self,
        base_offset: u32,
        out_events: &mut Vec<ProcessEvent>,
    ) -> HostResult<()> {
        for (slot, binding) in self.atom_outputs.iter().enumerate() {
            if !binding.accepts_midi {
                continue;
            }
            let port = Self::atom_port_index(binding)?;
            let data = self.atom_output_buffers[slot].as_bytes();
            // Plugins may write a non-sequence atom (or nothing) on a port that
            // also supports MIDI. Only sequence outputs can carry MIDI events.
            if events::atom_type(data) != Some(self.atom_sequence_urid) {
                continue;
            }
            events::read_sequence_window(
                data,
                self.atom_sequence_urid,
                self.midi_event_urid,
                port,
                base_offset,
                out_events,
            )?;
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

impl PluginInstance for Lv2PluginInstance {
    fn descriptor(&self) -> &PluginDescriptorInfo {
        &self.descriptor
    }

    fn audio_ports(&self) -> Vec<AudioPortInfo> {
        let mut input_index = 0;
        let mut output_index = 0;
        self.plugin
            .audio_buses()
            .into_iter()
            .map(|bus| {
                let index = if bus.is_input {
                    let index = input_index;
                    input_index += 1;
                    index
                } else {
                    let index = output_index;
                    output_index += 1;
                    index
                };
                AudioPortInfo {
                    id: bus.port_indices.first().copied().unwrap_or(0),
                    index,
                    name: bus.name,
                    is_input: bus.is_input,
                    channel_count: bus.port_indices.len() as u32,
                    is_main: bus.is_main,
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
            .filter(|port| port.is_midi_sequence())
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
            .map(|port| {
                let (min_value, max_value) = control_range(port);
                let stepped = is_stepped_port(port);
                let hidden = is_hidden_port(port);
                let bypass = port.is_input && is_enabled_designation(port);
                let readonly = !port.is_input;
                let automatable = is_automatable_port(port) && !readonly;
                ParamInfo {
                    id: port.index,
                    index: port.index,
                    name: port.name.clone(),
                    module: port.symbol.clone(),
                    min_value,
                    max_value,
                    default_value: control_initial_value(port),
                    flags: ParamFlags {
                        is_stepped: stepped,
                        is_periodic: false,
                        is_hidden: hidden,
                        is_readonly: readonly,
                        is_bypass: bypass,
                        is_automatable: automatable,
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
                }
            })
            .collect()
    }

    fn get_param_value(&self, param_id: u32) -> Option<f64> {
        self.control_slot(param_id)
            .and_then(|slot| self.control_values.get(slot))
            .map(|value| f64::from(*value))
            .or_else(|| self.control_port(param_id).and_then(|port| port.default))
    }

    fn param_value_to_text(&self, param_id: u32, value: f64) -> Option<String> {
        self.control_port(param_id)
            .map(|port| format_param_value(port, value))
    }

    fn param_text_to_value(&self, param_id: u32, text: &str) -> Option<f64> {
        self.control_port(param_id)
            .and_then(|port| parse_param_text(port, text))
    }

    fn flush_params(
        &mut self,
        events: &[ProcessEvent],
        _out_events: &mut Vec<ProcessEvent>,
    ) -> HostResult<()> {
        self.apply_param_events(events)
    }

    fn activate(&mut self, sample_rate: f64, _min_frames: u32, max_frames: u32) -> HostResult<()> {
        let requested_max = (max_frames as usize).max(256).min(i32::MAX as usize);
        if self.activated {
            return Err(HostError::InitError(format!(
                "LV2 plugin is already active ({} Hz, max {} frames); deactivate before re-activating",
                self.sample_rate, self.max_frames
            )));
        }

        let unsupported = self.plugin.unsupported_required_features();
        if !unsupported.is_empty() {
            return Err(HostError::Unsupported(format!(
                "LV2 plugin requires unsupported feature(s): {}",
                unsupported.join(", ")
            )));
        }

        // Size atom buffers from port metadata before instantiation so the
        // `bufs:sequenceSize` option describes the buffers the plugin will
        // actually receive. Validate every request before allocating anything.
        let atom_input_lengths = self
            .atom_inputs
            .iter()
            .map(AtomPortBinding::byte_len)
            .collect::<HostResult<Vec<_>>>()?;
        let atom_output_lengths = self
            .atom_outputs
            .iter()
            .map(AtomPortBinding::byte_len)
            .collect::<HostResult<Vec<_>>>()?;
        let sequence_size = atom_input_lengths
            .iter()
            .chain(atom_output_lengths.iter())
            .copied()
            .max()
            .unwrap_or(ATOM_BUFFER_BYTES);

        // The plugin's boundedBlockLength guarantee is tied to the block size
        // advertised at instantiation, so grow the live instance when a larger
        // block is requested later.
        if self.live.is_none()
            || self.sample_rate != sample_rate
            || requested_max > self.instantiated_max_frames
        {
            // Drop first: InstantiatedPlugin::drop() deactivates if active, but
            // we only replace inactive instances here. Explicitly clear so the
            // old world/library is released before loading a new one.
            self.live = None;
            self.live = Some(crate::discovery::system_discovery().instantiate(
                &self.bundle_dir,
                &self.plugin.uri,
                sample_rate,
                requested_max as u32,
                sequence_size as u32,
            )?);
            self.sample_rate = sample_rate;
            self.instantiated_max_frames = requested_max;
        }

        let (sequence_urid, midi_event_urid) = {
            let live = self
                .live
                .as_ref()
                .ok_or_else(|| HostError::InitError("LV2 instance was not created".into()))?;
            (
                live.features().urid_map(uri::LV2_ATOM_SEQUENCE)?,
                live.features().urid_map(uri::LV2_MIDI_EVENT)?,
            )
        };

        self.max_frames = requested_max;
        // Control values are deliberately kept across activation so values
        // flushed before activate() are still connected to the live instance.
        self.latency_value = 0.0;
        self.latency = self.latency_port.map(|_| 0);
        self.cv_buffers = vec![vec![0.0f32; self.max_frames]; self.cv_ports.len()];
        self.atom_sequence_urid = sequence_urid;
        self.midi_event_urid = midi_event_urid;
        self.atom_input_buffers = atom_input_lengths
            .into_iter()
            .map(AtomBuffer::new)
            .collect();
        self.atom_output_buffers = atom_output_lengths
            .into_iter()
            .map(AtomBuffer::new)
            .collect();
        self.silence = vec![0.0f32; self.max_frames];

        // Connect all ports before activate(). Audio ports start with the
        // silence buffer; process() reconnects them to the caller's buffers
        // before each run. Control/CV/atom/latency ports point at host-owned
        // storage that remains valid until deactivation.
        {
            let live = self
                .live
                .as_ref()
                .ok_or_else(|| HostError::InitError("LV2 instance was not created".into()))?;
            let silence = self.silence.as_mut_ptr();
            for &index in &self.audio_inputs {
                unsafe { live.connect_port(index, silence as *mut c_void)? };
            }
            for &index in &self.audio_outputs {
                unsafe { live.connect_port(index, silence as *mut c_void)? };
            }
        }
        self.connect_static_ports()?;

        // Activate last: every fallible step above has succeeded, so the host
        // flag and the plugin's activation state cannot diverge on error.
        let live = self
            .live
            .as_ref()
            .ok_or_else(|| HostError::InitError("LV2 instance was not created".into()))?;
        live.activate()?;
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
        self.atom_input_buffers.clear();
        self.atom_output_buffers.clear();
        self.atom_sequence_urid = 0;
        self.midi_event_urid = 0;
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
        out_events: &mut Vec<ProcessEvent>,
    ) -> HostResult<ProcessStatus> {
        if !self.activated {
            return Err(HostError::ProcessError(
                "Cannot process a deactivated LV2 plugin".into(),
            ));
        }

        let frames = buffers.num_frames;
        if frames > self.max_frames {
            return Err(HostError::ProcessError(format!(
                "Block size {frames} exceeds activated LV2 maximum of {}",
                self.max_frames
            )));
        }

        // Reject unsupported events before any control value changes so a bad
        // event cannot leave the instance partially updated.
        self.validate_param_events(in_events)?;

        // LV2 control ports are scalar (block-rate) values, so the only way to
        // honor sample-accurate ParamValue offsets is to split the block at
        // change points and run a sub-block per segment. MIDI/atom events are
        // filtered and rebased per segment, which also keeps them ordered with
        // the parameter changes around them.
        let mut start = 0usize;
        let mut applied_through: Option<usize> = None;
        loop {
            // Apply the values that became due up to this segment's start,
            // preserving input order so the last value at an offset wins. The
            // scan avoids allocating on the audio thread.
            for event in in_events {
                if let ProcessEvent::ParamValue {
                    sample_offset,
                    param_id,
                    value,
                    ..
                } = event
                {
                    let offset = (*sample_offset as usize).min(frames);
                    let due = match applied_through {
                        Some(applied) => offset > applied && offset <= start,
                        None => offset <= start,
                    };
                    if due {
                        self.apply_param_value(*param_id, *value);
                    }
                }
            }
            applied_through = Some(start);

            // The next sub-block ends at the next parameter change, if any.
            let mut end = frames;
            for event in in_events {
                if let ProcessEvent::ParamValue { sample_offset, .. } = event {
                    let offset = (*sample_offset as usize).min(frames);
                    if offset > start {
                        end = end.min(offset);
                    }
                }
            }
            // A change clamped to the block end is applied after the final
            // segment, so never emit an empty segment in the middle.
            if end <= start && start < frames {
                end = frames;
            }
            let seg_len = end - start;

            self.prepare_atom_inputs_window(
                start as u32,
                seg_len as u32,
                frames as u32,
                in_events,
            )?;
            self.prepare_atom_outputs(seg_len as u32)?;

            {
                let live = self.live.as_ref().ok_or_else(|| {
                    HostError::ProcessError("LV2 instance was not created".into())
                })?;
                for (slot, &index) in self.audio_inputs.iter().enumerate() {
                    let ptr = buffers.inputs.get(slot).map_or_else(
                        || unsafe { self.silence.as_mut_ptr().add(start) },
                        |slice| unsafe { slice.as_ptr().add(start) as *mut f32 },
                    ) as *mut c_void;
                    unsafe { live.connect_port(index, ptr)? };
                }
                for (slot, &index) in self.audio_outputs.iter().enumerate() {
                    let ptr = buffers.outputs.get_mut(slot).map_or_else(
                        || unsafe { self.silence.as_mut_ptr().add(start) },
                        |slice| unsafe { slice.as_mut_ptr().add(start) },
                    ) as *mut c_void;
                    unsafe { live.connect_port(index, ptr)? };
                }
                live.run(seg_len as u32)?;
            }
            self.read_atom_outputs_window(start as u32, out_events)?;

            start = end;
            if start >= frames {
                break;
            }
        }

        // Changes exactly at the block end stay pending for the next block.
        for event in in_events {
            if let ProcessEvent::ParamValue {
                sample_offset,
                param_id,
                value,
                ..
            } = event
            {
                let offset = (*sample_offset as usize).min(frames);
                if applied_through.is_some_and(|applied| offset > applied) {
                    self.apply_param_value(*param_id, *value);
                }
            }
        }

        if self.latency_port.is_some() {
            self.latency = Some(self.latency_value.round().max(0.0) as u32);
        }
        Ok(ProcessStatus::Continue)
    }

    fn supports_state(&self) -> bool {
        // Before the first activation there is no live instance to query, so
        // fall back to the capability recorded during discovery. Once a live
        // instance exists, verify that the interface actually exposes both
        // save and restore callbacks.
        match &self.live {
            Some(live) => live
                .state_interface()
                .ok()
                .flatten()
                .is_some_and(|interface| interface.save.is_some() && interface.restore.is_some()),
            None => self.supports_state,
        }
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
    use crate::discovery::{
        DiscoveredParamMetadata, DiscoveredPort, DiscoveredScalePoint, DiscoveredUnit,
    };
    use hph_core::PluginDescriptorInfo;

    fn instance() -> Lv2PluginInstance {
        instance_with_latency(None)
    }

    fn instance_with_latency(latency_port_index: Option<u32>) -> Lv2PluginInstance {
        build_instance(latency_port_index, Vec::new())
    }

    fn build_instance(
        latency_port_index: Option<u32>,
        extra_ports: Vec<DiscoveredPort>,
    ) -> Lv2PluginInstance {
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
                atom_buffer_types: Vec::new(),
                atom_supports: Vec::new(),
                minimum_size: None,
                as_large_as: None,
                group: None,
                metadata: DiscoveredParamMetadata::default(),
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
                atom_buffer_types: Vec::new(),
                atom_supports: Vec::new(),
                minimum_size: None,
                as_large_as: None,
                group: None,
                metadata: DiscoveredParamMetadata::default(),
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
                atom_buffer_types: Vec::new(),
                atom_supports: Vec::new(),
                minimum_size: None,
                as_large_as: None,
                group: None,
                metadata: DiscoveredParamMetadata::default(),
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
                atom_buffer_types: Vec::new(),
                atom_supports: Vec::new(),
                minimum_size: None,
                as_large_as: None,
                group: None,
                metadata: DiscoveredParamMetadata::default(),
                default: None,
                min: None,
                max: None,
            });
        }
        ports.extend(extra_ports);
        let plugin = DiscoveredPlugin {
            uri: "http://example.org/plugin".into(),
            name: "Plugin".into(),
            vendor: String::new(),
            version: String::new(),
            description: String::new(),
            required_features: Vec::new(),
            optional_features: Vec::new(),
            main_input_group: None,
            main_output_group: None,
            latency_port_index,
            supports_state: false,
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
            atom_buffer_types: if supports_midi {
                vec![crate::uri::LV2_ATOM_SEQUENCE.into()]
            } else {
                Vec::new()
            },
            atom_supports: if supports_midi {
                vec![crate::uri::LV2_MIDI_EVENT.into()]
            } else {
                Vec::new()
            },
            minimum_size: None,
            as_large_as: None,
            group: None,
            metadata: DiscoveredParamMetadata::default(),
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

    fn note_on(sample_offset: u32, port_index: u16, key: i16) -> ProcessEvent {
        ProcessEvent::NoteOn {
            sample_offset,
            port_index,
            channel: 0,
            key,
            note_id: -1,
            velocity: 1.0,
        }
    }

    fn midi1(sample_offset: u32, port_index: u16, data: [u8; 3]) -> ProcessEvent {
        ProcessEvent::Midi1 {
            sample_offset,
            port_index,
            data,
        }
    }

    fn sized_atom_port(
        index: u32,
        is_input: bool,
        symbol: &str,
        minimum_size: Option<u64>,
        as_large_as: Option<&str>,
    ) -> DiscoveredPort {
        DiscoveredPort {
            symbol: symbol.into(),
            minimum_size,
            as_large_as: as_large_as.map(str::to_owned),
            ..atom_port(index, is_input, true)
        }
    }

    #[test]
    fn atom_buffers_honor_minimum_size_and_as_large_as() {
        let ports = vec![
            sized_atom_port(4, true, "midiIn", Some(64 * 1024), None),
            sized_atom_port(5, false, "midiOut", None, Some("midiIn")),
            sized_atom_port(6, false, "defaultOut", None, None),
            // Referencing a later port exercises the fixed-point pass order.
            sized_atom_port(7, true, "patchIn", None, Some("patchOut")),
            sized_atom_port(8, false, "patchOut", Some(96 * 1024), None),
        ];

        let (inputs, outputs) = atom_port_bindings(&ports);
        let input = inputs.iter().find(|port| port.index == 4).unwrap();
        assert_eq!(input.byte_len().unwrap(), 64 * 1024);

        let output = outputs.iter().find(|port| port.index == 5).unwrap();
        assert_eq!(output.byte_len().unwrap(), 64 * 1024);

        let default = outputs.iter().find(|port| port.index == 6).unwrap();
        assert_eq!(default.byte_len().unwrap(), ATOM_BUFFER_BYTES);

        let patch_in = inputs.iter().find(|port| port.index == 7).unwrap();
        assert_eq!(patch_in.byte_len().unwrap(), 96 * 1024);
    }

    #[test]
    fn atom_buffers_above_the_host_limit_are_rejected() {
        let ports = vec![sized_atom_port(
            4,
            true,
            "midiIn",
            Some(MAX_ATOM_BUFFER_BYTES as u64 + 1),
            None,
        )];
        let (inputs, _) = atom_port_bindings(&ports);
        let error = inputs[0].byte_len().unwrap_err();
        assert!(matches!(error, HostError::Unsupported(_)));
    }

    fn atom_instance() -> Lv2PluginInstance {
        let mut inst = instance();
        inst.plugin.ports.push(atom_port(4, true, true));
        inst.plugin.ports.push(atom_port(5, false, true));
        inst.plugin.ports.push(atom_port(6, false, false));
        inst.plugin.ports.push(atom_port(8, true, false));
        let (atom_inputs, atom_outputs) = atom_port_bindings(&inst.plugin.ports);
        inst.atom_inputs = atom_inputs;
        inst.atom_outputs = atom_outputs;
        inst.atom_input_buffers = inst
            .atom_inputs
            .iter()
            .map(|_| AtomBuffer::new(256))
            .collect();
        inst.atom_output_buffers = inst
            .atom_outputs
            .iter()
            .map(|_| AtomBuffer::new(256))
            .collect();
        inst.atom_sequence_urid = 7;
        inst.midi_event_urid = 11;
        inst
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

    fn control_port(
        index: u32,
        symbol: &str,
        is_input: bool,
        metadata: DiscoveredParamMetadata,
    ) -> DiscoveredPort {
        DiscoveredPort {
            index,
            symbol: symbol.into(),
            name: symbol.into(),
            is_input,
            is_audio: false,
            is_control: true,
            is_cv: false,
            is_atom: false,
            atom_buffer_types: Vec::new(),
            atom_supports: Vec::new(),
            minimum_size: None,
            as_large_as: None,
            group: None,
            metadata,
            default: Some(0.0),
            min: Some(0.0),
            max: Some(1.0),
        }
    }

    fn property_metadata(properties: &[&str]) -> DiscoveredParamMetadata {
        DiscoveredParamMetadata {
            port_properties: properties
                .iter()
                .map(|value| (*value).to_string())
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn params_map_lv2_metadata_to_flags() {
        let enabled = DiscoveredParamMetadata {
            designation: Some(uri::LV2_ENABLED.into()),
            port_properties: vec![uri::LV2_TOGGLED.into(), uri::LV2_INTEGER.into()],
            ..Default::default()
        };
        let inst = build_instance(
            None,
            vec![
                control_port(3, "enabled", true, enabled),
                control_port(
                    4,
                    "mode",
                    true,
                    property_metadata(&[uri::LV2_ENUMERATION, uri::LV2_INTEGER]),
                ),
                control_port(
                    5,
                    "secret",
                    true,
                    property_metadata(&[uri::LV2_PORT_PROPS_NOT_ON_GUI]),
                ),
                control_port(
                    6,
                    "momentary",
                    true,
                    property_metadata(&[
                        uri::LV2_PORT_PROPS_TRIGGER,
                        uri::LV2_PORT_PROPS_NOT_AUTOMATIC,
                    ]),
                ),
                control_port(
                    7,
                    "steps",
                    true,
                    DiscoveredParamMetadata {
                        range_steps: Some(7),
                        ..Default::default()
                    },
                ),
                control_port(8, "meter", false, DiscoveredParamMetadata::default()),
                {
                    let mut cv = control_port(9, "cv", true, DiscoveredParamMetadata::default());
                    cv.is_cv = true;
                    cv
                },
                {
                    let mut audio =
                        control_port(10, "audio_in", true, DiscoveredParamMetadata::default());
                    audio.is_control = false;
                    audio.is_audio = true;
                    audio
                },
            ],
        );
        let params = inst.params();
        let param = |id: u32| params.iter().find(|param| param.id == id).unwrap();

        let enabled = param(3);
        assert!(enabled.flags.is_bypass);
        assert!(enabled.flags.is_stepped);
        assert!(enabled.flags.is_automatable);
        assert!(!enabled.flags.is_hidden);

        let mode = param(4);
        assert!(mode.flags.is_stepped);
        assert!(!mode.flags.is_bypass);

        assert!(param(5).flags.is_hidden);
        assert!(!param(6).flags.is_automatable);
        assert!(param(7).flags.is_stepped);

        let meter = param(8);
        assert!(meter.flags.is_readonly);
        assert!(!meter.flags.is_automatable);
        assert!(!meter.flags.is_bypass);

        assert_eq!(params.len(), 7);
        assert!(!params.iter().any(|param| param.id == 9 || param.id == 10));
    }

    #[test]
    fn param_text_uses_scale_points_units_and_toggle_labels() {
        let enabled = DiscoveredParamMetadata {
            designation: Some(uri::LV2_ENABLED.into()),
            port_properties: vec![uri::LV2_TOGGLED.into(), uri::LV2_INTEGER.into()],
            ..Default::default()
        };
        let mode = DiscoveredParamMetadata {
            port_properties: vec![uri::LV2_ENUMERATION.into(), uri::LV2_INTEGER.into()],
            scale_points: vec![
                DiscoveredScalePoint {
                    label: "Low".into(),
                    value: 0.0,
                },
                DiscoveredScalePoint {
                    label: "Mid".into(),
                    value: 1.0,
                },
                DiscoveredScalePoint {
                    label: "High".into(),
                    value: 2.0,
                },
            ],
            ..Default::default()
        };
        let mut frequency = control_port(
            5,
            "frequency",
            true,
            DiscoveredParamMetadata {
                unit: Some(DiscoveredUnit {
                    uri: "urn:hph:unit:hz".into(),
                    symbol: Some("Hz".into()),
                    render: Some("%f Hz".into()),
                }),
                ..Default::default()
            },
        );
        frequency.min = Some(20.0);
        frequency.max = Some(20_000.0);
        frequency.default = Some(440.0);

        let inst = build_instance(
            None,
            vec![
                control_port(3, "enabled", true, enabled),
                control_port(4, "mode", true, mode),
                frequency,
            ],
        );

        assert_eq!(inst.param_value_to_text(3, 0.0).as_deref(), Some("Off"));
        assert_eq!(inst.param_value_to_text(3, 1.0).as_deref(), Some("On"));
        assert_eq!(inst.param_text_to_value(3, "off"), Some(0.0));
        assert_eq!(inst.param_text_to_value(3, "TRUE"), Some(1.0));

        assert_eq!(inst.param_value_to_text(4, 1.0).as_deref(), Some("Mid"));
        assert_eq!(inst.param_value_to_text(4, 2.0).as_deref(), Some("High"));
        assert_eq!(inst.param_value_to_text(4, 7.0).as_deref(), Some("7"));
        assert_eq!(inst.param_text_to_value(4, "high"), Some(2.0));

        assert_eq!(
            inst.param_value_to_text(5, 440.0).as_deref(),
            Some("440.000 Hz")
        );
        assert_eq!(inst.param_text_to_value(5, "440.000 Hz"), Some(440.0));
        assert_eq!(inst.param_value_to_text(99, 0.0), None);
    }

    fn output_control_port(index: u32, name: &str) -> DiscoveredPort {
        DiscoveredPort {
            index,
            symbol: name.to_ascii_lowercase(),
            name: name.into(),
            is_input: false,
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
            default: None,
            min: None,
            max: None,
        }
    }

    #[test]
    fn output_control_ports_are_readonly_params_and_reject_writes() {
        let mut inst = build_instance(None, vec![output_control_port(3, "Meter")]);

        let meter = inst
            .params()
            .into_iter()
            .find(|p| p.id == 3)
            .expect("output control should be exposed as a parameter");
        assert!(meter.flags.is_readonly);
        assert!(!meter.flags.is_automatable);
        assert_eq!(inst.get_param_value(3), Some(0.0));

        let mut out_events = Vec::new();
        assert!(matches!(
            inst.flush_params(&[param_event(3, 0.5)], &mut out_events),
            Err(HostError::Unsupported(_))
        ));
        assert_eq!(inst.get_param_value(3), Some(0.0));
    }

    #[test]
    fn output_control_without_default_uses_declared_minimum() {
        let mut port = output_control_port(3, "Meter");
        port.min = Some(0.5);
        port.max = Some(2.0);
        let inst = build_instance(None, vec![port]);

        let meter = inst
            .params()
            .into_iter()
            .find(|p| p.id == 3)
            .expect("output control should be exposed as a parameter");
        assert_eq!(meter.min_value, 0.5);
        assert_eq!(meter.max_value, 2.0);
        assert_eq!(meter.default_value, 0.5);
        assert_eq!(inst.get_param_value(3), Some(f64::from(0.5f32)));
    }

    #[test]
    fn control_defaults_are_clamped_into_reversed_ranges() {
        let mut port = output_control_port(3, "Meter");
        port.min = Some(2.0);
        port.max = Some(0.5);
        port.default = Some(5.0);
        let inst = build_instance(None, vec![port]);

        let meter = inst
            .params()
            .into_iter()
            .find(|p| p.id == 3)
            .expect("output control should be exposed as a parameter");
        assert_eq!(meter.min_value, 0.5);
        assert_eq!(meter.max_value, 2.0);
        assert_eq!(meter.default_value, 2.0);
        assert_eq!(inst.get_param_value(3), Some(2.0));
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
    fn unsupported_param_events_are_rejected() {
        let mut inst = instance();
        let mut out_events = Vec::new();
        let note = note_on(0, 0, 60);

        // Note events are delivered through atom ports during process(), so
        // flush_params() simply ignores them.
        assert!(inst.flush_params(&[note], &mut out_events).is_ok());
        assert!(matches!(
            inst.flush_params(&[param_event(99, 0.5)], &mut out_events),
            Err(HostError::Unsupported(_))
        ));

        let modulation = ProcessEvent::ParamMod {
            sample_offset: 0,
            param_id: 2,
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            amount: 0.5,
        };
        assert!(matches!(
            inst.flush_params(&[modulation], &mut out_events),
            Err(HostError::Unsupported(_))
        ));
    }

    #[test]
    fn atom_port_bindings_include_every_atom_port_with_type_flags() {
        let mut ports = vec![
            atom_port(5, false, true),
            atom_port(3, true, false),
            atom_port(7, true, true),
            atom_port(1, false, false),
        ];
        // A sequence that does not declare MIDI support is still bound and
        // initialized as a sequence, but MIDI events are not exchanged.
        let mut non_midi_sequence = atom_port(9, true, false);
        non_midi_sequence.atom_buffer_types = vec![uri::LV2_ATOM_SEQUENCE.into()];
        ports.push(non_midi_sequence);
        let mut audio = atom_port(0, true, true);
        audio.is_atom = false;
        ports.push(audio);

        let (inputs, outputs) = atom_port_bindings(&ports);
        assert_eq!(
            inputs,
            vec![
                AtomPortBinding {
                    index: 3,
                    is_sequence: false,
                    accepts_midi: false,
                    buffer_bytes: ATOM_BUFFER_BYTES as u64,
                },
                AtomPortBinding {
                    index: 7,
                    is_sequence: true,
                    accepts_midi: true,
                    buffer_bytes: ATOM_BUFFER_BYTES as u64,
                },
                AtomPortBinding {
                    index: 9,
                    is_sequence: true,
                    accepts_midi: false,
                    buffer_bytes: ATOM_BUFFER_BYTES as u64,
                },
            ]
        );
        assert_eq!(
            outputs,
            vec![
                AtomPortBinding {
                    index: 1,
                    is_sequence: false,
                    accepts_midi: false,
                    buffer_bytes: ATOM_BUFFER_BYTES as u64,
                },
                AtomPortBinding {
                    index: 5,
                    is_sequence: true,
                    accepts_midi: true,
                    buffer_bytes: ATOM_BUFFER_BYTES as u64,
                },
            ]
        );
    }

    fn slot_of(bindings: &[AtomPortBinding], index: u32) -> usize {
        bindings
            .iter()
            .position(|binding| binding.index == index)
            .expect("atom port binding should exist")
    }

    #[test]
    fn prepare_atom_inputs_encodes_events_only_for_midi_ports() {
        let mut inst = atom_instance();
        let events = [
            note_on(3, 4, 60),
            note_on(3, 9, 61),
            midi1(5, 4, [0xB0, 7, 100]),
        ];

        inst.prepare_atom_inputs(64, &events).unwrap();

        let midi_slot = slot_of(&inst.atom_inputs, 4);
        let mut decoded = Vec::new();
        events::read_sequence(
            inst.atom_input_buffers[midi_slot].as_bytes(),
            inst.atom_sequence_urid,
            inst.midi_event_urid,
            4,
            &mut decoded,
        )
        .unwrap();

        assert_eq!(decoded.len(), 2);
        assert!(matches!(
            decoded[0],
            ProcessEvent::NoteOn {
                sample_offset: 3,
                port_index: 4,
                key: 60,
                ..
            }
        ));
        assert!(matches!(
            decoded[1],
            ProcessEvent::Midi1 {
                sample_offset: 5,
                port_index: 4,
                data: [0xB0, 7, 100],
            }
        ));
    }

    #[test]
    fn prepare_atom_inputs_zeroes_non_sequence_ports() {
        let mut inst = atom_instance();
        let chunk_slot = slot_of(&inst.atom_inputs, 8);
        inst.atom_input_buffers[chunk_slot]
            .as_bytes_mut()
            .fill(0xAA);

        inst.prepare_atom_inputs(64, &[note_on(0, 8, 60)]).unwrap();

        assert!(inst.atom_input_buffers[chunk_slot]
            .as_bytes()
            .iter()
            .all(|&byte| byte == 0));
    }

    #[test]
    fn prepare_atom_inputs_writes_empty_sequence_for_non_midi_sequence_ports() {
        let mut port = atom_port(10, true, false);
        port.atom_buffer_types = vec![uri::LV2_ATOM_SEQUENCE.into()];
        let mut inst = build_instance(None, vec![port]);
        inst.atom_sequence_urid = 7;
        inst.midi_event_urid = 11;
        inst.atom_input_buffers = inst
            .atom_inputs
            .iter()
            .map(|_| AtomBuffer::new(256))
            .collect();

        inst.prepare_atom_inputs(64, &[note_on(0, 10, 60)]).unwrap();

        let slot = slot_of(&inst.atom_inputs, 10);
        let mut decoded = Vec::new();
        events::read_sequence(
            inst.atom_input_buffers[slot].as_bytes(),
            inst.atom_sequence_urid,
            inst.midi_event_urid,
            10,
            &mut decoded,
        )
        .unwrap();
        assert!(decoded.is_empty());
    }

    #[test]
    fn prepare_atom_outputs_writes_empty_sequences_and_zeroes_other_ports() {
        let mut inst = atom_instance();

        inst.prepare_atom_outputs(64).unwrap();

        let midi_slot = slot_of(&inst.atom_outputs, 5);
        let mut decoded = Vec::new();
        events::read_sequence(
            inst.atom_output_buffers[midi_slot].as_bytes(),
            inst.atom_sequence_urid,
            inst.midi_event_urid,
            5,
            &mut decoded,
        )
        .unwrap();
        assert!(decoded.is_empty());

        let chunk_slot = slot_of(&inst.atom_outputs, 6);
        assert!(inst.atom_output_buffers[chunk_slot]
            .as_bytes()
            .iter()
            .all(|&byte| byte == 0));
    }

    #[test]
    fn read_atom_outputs_decodes_bound_midi_sequences() {
        let mut inst = atom_instance();
        let midi_slot = slot_of(&inst.atom_outputs, 5);

        events::write_sequence(
            inst.atom_output_buffers[midi_slot].as_bytes_mut(),
            inst.atom_sequence_urid,
            inst.midi_event_urid,
            5,
            64,
            &[note_on(2, 5, 60)],
        )
        .unwrap();

        let mut decoded = Vec::new();
        inst.read_atom_outputs(&mut decoded).unwrap();

        assert_eq!(decoded.len(), 1);
        assert!(matches!(
            decoded[0],
            ProcessEvent::NoteOn {
                sample_offset: 2,
                port_index: 5,
                key: 60,
                ..
            }
        ));
    }

    #[test]
    fn read_atom_outputs_skips_non_midi_sequence_outputs() {
        let mut port = atom_port(6, false, false);
        port.atom_buffer_types = vec![uri::LV2_ATOM_SEQUENCE.into()];
        let mut inst = build_instance(None, vec![port]);
        inst.atom_sequence_urid = 7;
        inst.midi_event_urid = 11;
        inst.atom_output_buffers = inst
            .atom_outputs
            .iter()
            .map(|_| AtomBuffer::new(256))
            .collect();
        let slot = slot_of(&inst.atom_outputs, 6);

        events::write_sequence(
            inst.atom_output_buffers[slot].as_bytes_mut(),
            inst.atom_sequence_urid,
            inst.midi_event_urid,
            6,
            64,
            &[note_on(0, 6, 60)],
        )
        .unwrap();

        let mut decoded = Vec::new();
        inst.read_atom_outputs(&mut decoded).unwrap();

        assert!(decoded.is_empty());
    }

    #[test]
    fn read_atom_outputs_ignores_non_sequence_atoms() {
        let mut inst = atom_instance();
        let data = inst.atom_output_buffers[0].as_bytes_mut();
        data[0..4].copy_from_slice(&0u32.to_ne_bytes());
        data[4..8].copy_from_slice(&123u32.to_ne_bytes());

        let mut decoded = Vec::new();
        inst.read_atom_outputs(&mut decoded).unwrap();

        assert!(decoded.is_empty());
    }

    #[test]
    fn midi_atom_ports_are_reported_as_supported() {
        let inst = atom_instance();
        let probes = inst.probe_extensions();

        assert!(probes.iter().any(|probe| {
            probe.name == uri::LV2_MIDI_EVENT && probe.supported && probe.valid_vtable
        }));
    }

    #[test]
    fn non_midi_atom_ports_are_reported_as_unsupported() {
        let mut inst = instance();
        inst.plugin.ports.push(atom_port(4, true, false));

        let probes = inst.probe_extensions();
        assert!(!probes.iter().any(|probe| probe.name == uri::LV2_MIDI_EVENT));
        let atom_probe = probes
            .iter()
            .find(|probe| probe.name == "atom-port:4")
            .expect("non-MIDI atom port should have a capability probe");
        assert!(!atom_probe.supported);
        assert!(!atom_probe.valid_vtable);
        assert!(atom_probe.notes.contains("connects a zeroed buffer"));
    }

    #[test]
    fn non_midi_sequence_ports_are_reported_as_connected_but_unsupported() {
        let mut port = atom_port(4, true, false);
        port.atom_buffer_types = vec![uri::LV2_ATOM_SEQUENCE.into()];
        let mut inst = instance();
        inst.plugin.ports.push(port);

        let probes = inst.probe_extensions();
        assert!(!probes.iter().any(|probe| probe.name == uri::LV2_MIDI_EVENT));
        let atom_probe = probes
            .iter()
            .find(|probe| probe.name == "atom-port:4")
            .expect("non-MIDI sequence should have a capability probe");
        assert!(!atom_probe.supported);
        assert!(!atom_probe.valid_vtable);
        assert!(atom_probe.notes.contains("connects an empty atom:Sequence"));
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
