//! Real-`lilv` integration tests for the phase 3 LV2 instance path.
//!
//! These tests require the `system-lilv` feature and a native `lilv` library.
//! They exercise the public `Lv2Bundle`/`PluginInstance` API rather than LV2
//! internals, so the same coverage applies to `hph` CLI usage.

#![cfg(all(
    feature = "system-lilv",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

mod support;

use hph_core::{AudioProcessBuffers, HostError, PluginBundle, ProcessEvent, ProcessStatus};
use hph_lv2::Lv2Bundle;
use support::{temp_bundle, PLUGIN_URI};

fn gain_event(value: f64) -> ProcessEvent {
    param_event(2, value)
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

fn gain_event_at(sample_offset: u32, value: f64) -> ProcessEvent {
    ProcessEvent::ParamValue {
        sample_offset,
        param_id: 2,
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value,
    }
}

#[test]
fn lv2_bundle_reports_ports_params_and_latency_probe() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let descriptors = bundle.descriptors();

    assert_eq!(descriptors.len(), 1);
    assert_eq!(descriptors[0].id, PLUGIN_URI);
    assert_eq!(descriptors[0].name, "Phase 3 Live Instance Test");

    let instance = bundle.create_instance(Some(PLUGIN_URI))?;
    let audio_ports = instance.audio_ports();
    assert_eq!(audio_ports.len(), 2);
    assert_eq!(audio_ports[0].index, 0);
    assert_eq!(audio_ports[0].name, "Input");
    assert_eq!(audio_ports[0].channel_count, 2);
    assert!(audio_ports[0].is_input && audio_ports[0].is_main);
    assert_eq!(audio_ports[1].index, 0);
    assert_eq!(audio_ports[1].name, "Output");
    assert_eq!(audio_ports[1].channel_count, 2);
    assert!(!audio_ports[1].is_input && audio_ports[1].is_main);

    let params = instance.params();
    assert_eq!(params.len(), 11);
    assert_eq!(
        params.iter().map(|param| param.id).collect::<Vec<_>>(),
        vec![2, 8, 10, 12, 13, 14, 15, 16, 17, 18, 19]
    );
    assert_eq!(params[0].id, 2);
    assert_eq!(params[0].default_value, 0.5);
    assert!(params[0].flags.is_automatable);
    assert!(!params[0].flags.is_readonly);

    assert_eq!(params[1].id, 8);
    assert_eq!(params[1].name, "Meter");
    assert_eq!(params[1].min_value, 0.0);
    assert_eq!(params[1].max_value, 1.0);
    assert_eq!(params[1].default_value, 0.0);
    assert!(params[1].flags.is_readonly);
    assert!(!params[1].flags.is_automatable);

    assert_eq!(params[2].id, 10);
    assert_eq!(params[2].name, "Chunk Connected");
    assert_eq!(params[2].min_value, 0.0);
    assert_eq!(params[2].max_value, 1.0);
    assert_eq!(params[2].default_value, 0.0);
    assert!(params[2].flags.is_readonly);
    assert!(!params[2].flags.is_automatable);

    assert_eq!(params[3].id, 12);
    assert_eq!(params[3].name, "Patch Connected");
    assert_eq!(params[3].min_value, 0.0);
    assert_eq!(params[3].max_value, 1.0);
    assert_eq!(params[3].default_value, 0.0);
    assert!(params[3].flags.is_readonly);
    assert!(!params[3].flags.is_automatable);

    assert_eq!(params[4].id, 13);
    assert_eq!(params[4].name, "Ports Connected");
    assert_eq!(params[4].min_value, 0.0);
    assert_eq!(params[4].max_value, 14.0);
    assert_eq!(params[4].default_value, 0.0);
    assert!(params[4].flags.is_readonly);
    assert!(!params[4].flags.is_automatable);

    assert_eq!(instance.get_param_value(2), Some(0.5));
    assert_eq!(instance.get_param_value(8), Some(0.0));
    assert_eq!(instance.get_param_value(10), Some(0.0));
    assert_eq!(instance.get_param_value(12), Some(0.0));
    assert_eq!(instance.get_param_value(13), Some(0.0));
    assert_eq!(instance.get_param_value(3), None);
    assert_eq!(instance.latency_samples(), Some(0));

    let probes = instance.probe_extensions();
    assert!(probes.iter().any(|probe| {
        probe.name == "latency-reporting" && probe.supported && probe.valid_vtable
    }));

    Ok(())
}

#[test]
fn lv2_param_metadata_drives_flags_and_text() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let instance = bundle.create_instance(Some(PLUGIN_URI))?;

    let params = instance.params();
    let param = |id: u32| params.iter().find(|param| param.id == id).unwrap();

    let enabled = param(14);
    assert!(enabled.flags.is_bypass);
    assert!(enabled.flags.is_stepped);
    assert!(enabled.flags.is_automatable);
    assert!(!enabled.flags.is_readonly);
    assert_eq!(enabled.default_value, 1.0);
    assert_eq!(
        instance.param_value_to_text(14, 0.0).as_deref(),
        Some("Off")
    );
    assert_eq!(instance.param_value_to_text(14, 1.0).as_deref(), Some("On"));
    assert_eq!(instance.param_text_to_value(14, "off"), Some(0.0));
    assert_eq!(instance.param_text_to_value(14, "true"), Some(1.0));

    let mode = param(15);
    assert!(mode.flags.is_stepped);
    assert!(!mode.flags.is_bypass);
    assert_eq!(
        instance.param_value_to_text(15, 1.0).as_deref(),
        Some("Mid")
    );
    assert_eq!(instance.param_text_to_value(15, "high"), Some(2.0));

    let frequency = param(16);
    assert!(!frequency.flags.is_stepped);
    assert_eq!(
        instance.param_value_to_text(16, 440.0).as_deref(),
        Some("440.000 Hz")
    );
    assert_eq!(instance.param_text_to_value(16, "880.000 Hz"), Some(880.0));
    assert_eq!(instance.get_param_value(16), Some(440.0));

    assert!(param(17).flags.is_hidden);

    let trigger = param(18);
    assert!(!trigger.flags.is_automatable);
    assert!(!trigger.flags.is_stepped);

    let steps = param(19);
    assert!(steps.flags.is_stepped);
    assert!(!steps.flags.is_bypass);
    assert_eq!(instance.param_text_to_value(19, "5"), Some(5.0));
    assert_eq!(instance.get_param_value(19), Some(3.0));

    Ok(())
}

#[test]
fn lv2_output_control_is_readonly_and_polls_after_run() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;
    let mut out_events = Vec::new();

    let meter = instance
        .params()
        .into_iter()
        .find(|p| p.id == 8)
        .expect("meter should be exposed as a parameter");
    assert!(meter.flags.is_readonly);
    assert!(!meter.flags.is_automatable);
    assert_eq!(instance.get_param_value(8), Some(0.0));

    match instance.flush_params(&[param_event(8, 0.75)], &mut out_events) {
        Err(HostError::Unsupported(_)) => {}
        other => {
            return Err(
                format!("expected Unsupported for output control write, got {other:?}").into(),
            )
        }
    }
    assert_eq!(instance.get_param_value(8), Some(0.0));

    instance.activate(48_000.0, 1, 512)?;
    instance.start_processing()?;

    let input = vec![1.0f32; 64];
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
    assert_eq!(instance.get_param_value(8), Some(0.5));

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
        instance.process(&mut buffers, &[gain_event(0.25)], &mut out_events)?;
    }
    assert_eq!(instance.get_param_value(8), Some(0.25));

    instance.stop_processing();
    instance.deactivate();

    Ok(())
}

#[test]
fn lv2_param_offset_is_sample_accurate() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;
    let mut out_events = Vec::new();

    instance.activate(48_000.0, 1, 512)?;
    instance.start_processing()?;

    let input = vec![1.0f32; 64];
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
        instance.process(&mut buffers, &[gain_event_at(32, 0.25)], &mut out_events)?;
    }

    // The fixture applies one control value per `run()`. If the host splits the
    // block at the parameter offset, the first half uses the previous gain and
    // the second half uses the new one.
    assert_eq!(output[..32], vec![0.5f32; 32]);
    assert_eq!(output[32..], vec![0.25f32; 32]);
    assert_eq!(instance.get_param_value(2), Some(0.25));

    instance.stop_processing();
    instance.deactivate();

    Ok(())
}

#[test]
fn lv2_non_midi_atom_port_is_connected_but_reported_unsupported(
) -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;
    let mut out_events = Vec::new();

    let note_ports = instance.note_ports();
    assert_eq!(note_ports.len(), 2);
    assert!(note_ports.iter().all(|port| port.id != 9 && port.id != 11));
    assert!(note_ports.iter().any(|port| port.id == 4));
    assert!(note_ports.iter().any(|port| port.id == 5));

    let probes = instance.probe_extensions();
    let chunk_probe = probes
        .iter()
        .find(|probe| probe.name == "atom-port:9")
        .expect("non-sequence atom port should be reported as unsupported");
    assert!(!chunk_probe.supported);
    assert!(!chunk_probe.valid_vtable);
    assert!(chunk_probe.notes.contains("#Chunk"));
    assert!(chunk_probe.notes.contains("connects a zeroed buffer"));

    let patch_probe = probes
        .iter()
        .find(|probe| probe.name == "atom-port:11")
        .expect("non-MIDI sequence atom port should be reported as unsupported");
    assert!(!patch_probe.supported);
    assert!(!patch_probe.valid_vtable);
    assert!(patch_probe.notes.contains("#Sequence"));
    assert!(patch_probe
        .notes
        .contains("connects an empty atom:Sequence"));

    // The plugin writes 1.0 only if the non-MIDI atom ports were connected.
    assert_eq!(instance.get_param_value(10), Some(0.0));
    assert_eq!(instance.get_param_value(12), Some(0.0));

    instance.activate(48_000.0, 1, 512)?;
    instance.start_processing()?;

    let input = vec![1.0f32; 64];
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
    assert_eq!(instance.get_param_value(10), Some(1.0));
    assert_eq!(instance.get_param_value(12), Some(1.0));
    assert_eq!(output, vec![0.5f32; input.len()]);

    instance.stop_processing();
    instance.deactivate();

    Ok(())
}

#[test]
fn lv2_instance_processes_audio_and_reports_latency() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;

    assert_eq!(instance.latency_samples(), Some(0));

    let input: Vec<f32> = (0..64).map(|value| value as f32 * 0.25).collect();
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

        instance.activate(48_000.0, 1, 512)?;
        instance.start_processing()?;
        instance.process(&mut buffers, &[], &mut out_events)?
    };

    assert_eq!(status, ProcessStatus::Continue);
    let expected: Vec<f32> = input.iter().map(|value| value * 0.5).collect();
    assert_eq!(output, expected);
    assert_eq!(instance.latency_samples(), Some(64));

    instance.stop_processing();
    instance.deactivate();

    Ok(())
}

#[test]
fn lv2_instance_accepts_advertised_max_block_length() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;

    let frames = 1024;
    let input = vec![1.0f32; frames];
    let mut output = vec![0.0f32; frames];
    instance.activate(48_000.0, 1, frames as u32)?;
    instance.start_processing()?;
    {
        let inputs: [&[f32]; 1] = [&input];
        let mut outputs: [&mut [f32]; 1] = [&mut output];
        let mut buffers = AudioProcessBuffers {
            inputs: &inputs,
            outputs: &mut outputs,
            num_frames: frames,
            steady_time: 0,
        };
        let mut out_events = Vec::new();
        instance.process(&mut buffers, &[], &mut out_events)?;
    }
    assert_eq!(output, vec![0.5f32; frames]);
    instance.stop_processing();
    instance.deactivate();

    // Re-activating with a larger block must re-instantiate with a matching
    // `bufs:maxBlockLength`; the test plugin refuses to run oversized blocks.
    let frames = 2048;
    let input = vec![1.0f32; frames];
    let mut output = vec![0.0f32; frames];
    instance.activate(48_000.0, 1, frames as u32)?;
    instance.start_processing()?;
    {
        let inputs: [&[f32]; 1] = [&input];
        let mut outputs: [&mut [f32]; 1] = [&mut output];
        let mut buffers = AudioProcessBuffers {
            inputs: &inputs,
            outputs: &mut outputs,
            num_frames: frames,
            steady_time: 0,
        };
        let mut out_events = Vec::new();
        instance.process(&mut buffers, &[], &mut out_events)?;
    }
    assert_eq!(output, vec![0.5f32; frames]);
    instance.stop_processing();
    instance.deactivate();

    Ok(())
}

#[test]
fn lv2_flush_and_process_param_events_change_output() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;
    let mut out_events = Vec::new();

    assert_eq!(instance.get_param_value(2), Some(0.5));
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

    Ok(())
}

#[test]
fn lv2_stereo_bus_groups_keep_channels_separate() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;

    let left: Vec<f32> = vec![1.0; 64];
    let right: Vec<f32> = vec![2.0; 64];
    let mut out_left = vec![0.0f32; 64];
    let mut out_right = vec![0.0f32; 64];

    let status = {
        let inputs: [&[f32]; 2] = [&left, &right];
        let mut outputs: [&mut [f32]; 2] = [&mut out_left, &mut out_right];
        let mut buffers = AudioProcessBuffers {
            inputs: &inputs,
            outputs: &mut outputs,
            num_frames: left.len(),
            steady_time: 0,
        };
        let mut out_events = Vec::new();

        instance.activate(48_000.0, 1, 512)?;
        instance.start_processing()?;
        instance.process(&mut buffers, &[], &mut out_events)?
    };

    assert_eq!(status, ProcessStatus::Continue);
    assert_eq!(out_left, vec![0.5f32; 64]);
    assert_eq!(out_right, vec![1.0f32; 64]);

    instance.stop_processing();
    instance.deactivate();

    Ok(())
}

#[test]
fn lv2_unsupported_required_feature_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(Some("http://hph.example.org/lv2/features#unsupported"))?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;

    match instance.activate(48_000.0, 1, 512) {
        Err(HostError::Unsupported(_)) => {}
        other => {
            return Err(format!("expected Unsupported activation error, got {other:?}").into());
        }
    }

    Ok(())
}

#[test]
fn lv2_drop_deactivates_active_instance() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;

    instance.activate(48_000.0, 1, 512)?;
    instance.start_processing()?;

    // The test plugin records whether it was still active when LV2 `cleanup`
    // ran. Dropping without an explicit deactivate must still call
    // `deactivate()` before the instance is freed.
    drop(instance);

    let cleanup_state = std::fs::read_to_string(bundle_dir.dir.join("cleanup-state.txt"))?;
    assert_eq!(cleanup_state, "deactivated");

    Ok(())
}

#[test]
fn lv2_deactivate_is_idempotent() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;

    instance.activate(48_000.0, 1, 512)?;
    instance.start_processing()?;
    instance.stop_processing();
    instance.deactivate();
    instance.deactivate();
    drop(instance);

    let cleanup_state = std::fs::read_to_string(bundle_dir.dir.join("cleanup-state.txt"))?;
    assert_eq!(cleanup_state, "deactivated");

    Ok(())
}

#[test]
fn lv2_ports_are_connected_before_activate() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;

    instance.activate(48_000.0, 1, 512)?;

    // The fixture tracks 14 recognized ports; `activate()` records how many had
    // a connected buffer at activation time. The metadata-only control ports at
    // indices 14-19 are intentionally ignored by the test plugin.
    assert_eq!(instance.get_param_value(13), Some(14.0));

    instance.start_processing()?;
    let input = vec![1.0f32; 64];
    let mut output = vec![0.0f32; 64];
    {
        let inputs: [&[f32]; 1] = [&input];
        let mut outputs: [&mut [f32]; 1] = [&mut output];
        let mut buffers = AudioProcessBuffers {
            inputs: &inputs,
            outputs: &mut outputs,
            num_frames: input.len(),
            steady_time: 0,
        };
        let mut out_events = Vec::new();
        instance.process(&mut buffers, &[], &mut out_events)?;
    }
    assert_eq!(output, vec![0.5f32; 64]);

    instance.stop_processing();
    instance.deactivate();

    Ok(())
}

#[test]
fn lv2_activate_while_active_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;

    instance.activate(48_000.0, 1, 512)?;
    match instance.activate(96_000.0, 1, 1024) {
        Err(HostError::InitError(message)) => {
            assert!(
                message.contains("already active"),
                "unexpected activation error: {message}"
            );
        }
        other => {
            return Err(format!("expected InitError while active, got {other:?}").into());
        }
    }

    instance.deactivate();
    match instance.start_processing() {
        Err(HostError::ProcessError(_)) => {}
        other => {
            return Err(format!("expected ProcessError after deactivate, got {other:?}").into());
        }
    }

    // Deactivate/activate is the supported way to change sample rate and block
    // size; the live instance is re-instantiated with the new limits.
    instance.activate(96_000.0, 1, 1024)?;
    instance.start_processing()?;
    instance.stop_processing();
    instance.deactivate();

    Ok(())
}
