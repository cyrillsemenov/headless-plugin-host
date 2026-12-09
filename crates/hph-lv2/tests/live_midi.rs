//! Real-`lilv` integration tests for LV2 MIDI atom ports.
//!
//! These tests require the `system-lilv` feature and a native `lilv` library.
//! They exercise the public `Lv2Bundle`/`PluginInstance` API with the native
//! test plugin, whose MIDI input port echoes its atom sequence to the output.

#![cfg(all(
    feature = "system-lilv",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

mod support;

use hph_core::{AudioProcessBuffers, PluginBundle, PluginInstance, ProcessEvent, ProcessStatus};
use hph_lv2::Lv2Bundle;
use support::{temp_bundle, PLUGIN_URI};

const MIDI_IN_PORT: u32 = 4;
const MIDI_OUT_PORT: u32 = 5;
const MIDI_EVENT_URI: &str = "http://lv2plug.in/ns/ext/midi#MidiEvent";

fn note_on(sample_offset: u32, channel: i16, key: i16, velocity: f64) -> ProcessEvent {
    ProcessEvent::NoteOn {
        sample_offset,
        port_index: MIDI_IN_PORT as u16,
        channel,
        key,
        note_id: -1,
        velocity,
    }
}

fn note_off(sample_offset: u32, channel: i16, key: i16, velocity: f64) -> ProcessEvent {
    ProcessEvent::NoteOff {
        sample_offset,
        port_index: MIDI_IN_PORT as u16,
        channel,
        key,
        note_id: -1,
        velocity,
    }
}

fn midi1(sample_offset: u32, data: [u8; 3]) -> ProcessEvent {
    ProcessEvent::Midi1 {
        sample_offset,
        port_index: MIDI_IN_PORT as u16,
        data,
    }
}

fn render(
    instance: &mut dyn PluginInstance,
    frames: usize,
    events: &[ProcessEvent],
) -> Result<Vec<ProcessEvent>, Box<dyn std::error::Error>> {
    let input = vec![0.0f32; frames];
    let mut output = vec![0.0f32; frames];
    let mut out_events = Vec::new();

    {
        let inputs: [&[f32]; 1] = [&input];
        let mut outputs: [&mut [f32]; 1] = [&mut output];
        let mut buffers = AudioProcessBuffers {
            inputs: &inputs,
            outputs: &mut outputs,
            num_frames: frames,
            steady_time: 0,
        };
        let status = instance.process(&mut buffers, events, &mut out_events)?;
        assert_eq!(status, ProcessStatus::Continue);
    }

    Ok(out_events)
}

#[test]
fn lv2_reports_midi_note_ports_and_midi_probe() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let instance = bundle.create_instance(Some(PLUGIN_URI))?;

    let note_ports = instance.note_ports();
    assert_eq!(note_ports.len(), 2);

    let midi_in = note_ports
        .iter()
        .find(|port| port.is_input)
        .ok_or("MIDI input note port was not reported")?;
    assert_eq!(midi_in.id, MIDI_IN_PORT);
    assert_eq!(midi_in.index, MIDI_IN_PORT);
    assert_eq!(midi_in.name, "MIDI In");
    assert_eq!(midi_in.supported_dialects, 1);
    assert_eq!(midi_in.preferred_dialect, 1);

    let midi_out = note_ports
        .iter()
        .find(|port| !port.is_input)
        .ok_or("MIDI output note port was not reported")?;
    assert_eq!(midi_out.id, MIDI_OUT_PORT);
    assert_eq!(midi_out.index, MIDI_OUT_PORT);
    assert_eq!(midi_out.name, "MIDI Out");
    assert_eq!(midi_out.supported_dialects, 1);
    assert_eq!(midi_out.preferred_dialect, 1);

    assert_eq!(instance.note_input_port(), Some(MIDI_IN_PORT as u16));

    let probes = instance.probe_extensions();
    assert!(probes
        .iter()
        .any(|probe| { probe.name == MIDI_EVENT_URI && probe.supported && probe.valid_vtable }));

    Ok(())
}

#[test]
fn lv2_round_trips_midi_events_through_atom_ports() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;

    instance.activate(48_000.0, 1, 512)?;
    instance.start_processing()?;

    let events = [
        note_on(3, 2, 60, 1.0),
        note_off(7, 2, 60, 0.5),
        midi1(11, [0xB3, 7, 100]),
        note_on(13, 0, 62, 0.0),
    ];
    let out_events = render(instance.as_mut(), 64, &events)?;

    assert_eq!(out_events.len(), 4);
    assert!(matches!(
        out_events[0],
        ProcessEvent::NoteOn {
            sample_offset: 3,
            port_index: 5,
            channel: 2,
            key: 60,
            velocity,
            ..
        } if (velocity - 1.0).abs() < f64::EPSILON
    ));
    assert!(matches!(
        out_events[1],
        ProcessEvent::NoteOff {
            sample_offset: 7,
            port_index: 5,
            channel: 2,
            key: 60,
            velocity,
            ..
        } if (velocity - 64.0 / 127.0).abs() < f64::EPSILON
    ));
    assert!(matches!(
        out_events[2],
        ProcessEvent::Midi1 {
            sample_offset: 11,
            port_index: 5,
            data: [0xB3, 7, 100],
        }
    ));
    assert!(matches!(
        out_events[3],
        ProcessEvent::NoteOff {
            sample_offset: 13,
            port_index: 5,
            channel: 0,
            key: 62,
            velocity: 0.0,
            ..
        }
    ));

    instance.stop_processing();
    instance.deactivate();
    Ok(())
}

#[test]
fn lv2_midi_offsets_survive_parameter_splits() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;

    instance.activate(48_000.0, 1, 512)?;
    instance.start_processing()?;

    // A gain change at frame 20 splits the block. The MIDI events on either
    // side must still be delivered once and keep their original timestamps.
    let events = [
        note_on(3, 2, 60, 1.0),
        ProcessEvent::ParamValue {
            sample_offset: 20,
            param_id: 2,
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value: 0.25,
        },
        note_on(40, 2, 64, 1.0),
    ];
    let out_events = render(instance.as_mut(), 64, &events)?;

    assert_eq!(out_events.len(), 2);
    assert!(matches!(
        out_events[0],
        ProcessEvent::NoteOn {
            sample_offset: 3,
            key: 60,
            ..
        }
    ));
    assert!(matches!(
        out_events[1],
        ProcessEvent::NoteOn {
            sample_offset: 40,
            key: 64,
            ..
        }
    ));

    instance.stop_processing();
    instance.deactivate();
    Ok(())
}

#[test]
fn lv2_clamps_past_end_midi_offsets_across_splits() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;

    instance.activate(48_000.0, 1, 512)?;
    instance.start_processing()?;

    // Offsets at or beyond the block length must be clamped to the last frame
    // and still delivered, even when a parameter change splits the block.
    let events = [
        ProcessEvent::ParamValue {
            sample_offset: 20,
            param_id: 2,
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value: 0.25,
        },
        note_on(64, 2, 60, 1.0),
        note_on(200, 2, 64, 1.0),
    ];
    let out_events = render(instance.as_mut(), 64, &events)?;

    assert_eq!(out_events.len(), 2);
    assert!(matches!(
        out_events[0],
        ProcessEvent::NoteOn {
            sample_offset: 63,
            key: 60,
            ..
        }
    ));
    assert!(matches!(
        out_events[1],
        ProcessEvent::NoteOn {
            sample_offset: 63,
            key: 64,
            ..
        }
    ));

    instance.stop_processing();
    instance.deactivate();
    Ok(())
}

#[test]
fn lv2_atom_buffers_grow_for_declared_minimum_size() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;

    instance.activate(48_000.0, 1, 512)?;
    instance.start_processing()?;

    // The fixture declares `rsz:minimumSize 65536` on the MIDI input port and
    // `rsz:asLargeAs "midiIn"` on the output port. 2000 three-byte MIDI events
    // need roughly 48 KiB of sequence space, so they cannot fit in the default
    // 32 KiB atom buffers.
    const EVENT_COUNT: usize = 2000;
    let events: Vec<ProcessEvent> = (0..EVENT_COUNT)
        .map(|index| note_on((index % 64) as u32, 0, (index % 128) as i16, 1.0))
        .collect();

    let out_events = render(instance.as_mut(), 64, &events)?;
    assert_eq!(out_events.len(), EVENT_COUNT);
    for (index, event) in out_events.iter().enumerate() {
        assert!(matches!(
            event,
            ProcessEvent::NoteOn {
                sample_offset,
                port_index: 5,
                channel: 0,
                key,
                ..
            } if *sample_offset == (index % 64) as u32 && *key == (index % 128) as i16
        ));
    }

    instance.stop_processing();
    instance.deactivate();
    Ok(())
}

#[test]
fn lv2_ignores_midi_events_for_unknown_input_ports() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;

    instance.activate(48_000.0, 1, 512)?;
    instance.start_processing()?;

    let events = [ProcessEvent::NoteOn {
        sample_offset: 0,
        port_index: MIDI_IN_PORT as u16 + 1,
        channel: 0,
        key: 60,
        note_id: -1,
        velocity: 1.0,
    }];
    let out_events = render(instance.as_mut(), 64, &events)?;
    assert!(out_events.is_empty());

    instance.stop_processing();
    instance.deactivate();
    Ok(())
}
