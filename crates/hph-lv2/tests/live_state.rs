//! Real-`lilv` integration tests for LV2 state save/restore.
//!
//! These tests require the `system-lilv` feature and a native `lilv` library.
//! They exercise the public `Lv2Bundle`/`PluginInstance` API with the native
//! test plugin, including its float property and `state#makePath` file.

#![cfg(all(
    feature = "system-lilv",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

mod support;

use hph_core::{AudioProcessBuffers, HostError, PluginBundle, ProcessEvent};
use hph_lv2::Lv2Bundle;
use support::{temp_bundle, PLUGIN_URI};

const GAIN_FILE_KEY_URI: &str = "http://hph.example.org/lv2/state#gainFile";
const ATOM_PATH_URI: &str = "http://lv2plug.in/ns/ext/atom#Path";
const GAIN_FILE_NAME: &[u8] = b"gain.txt";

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

fn render(
    instance: &mut dyn hph_core::PluginInstance,
    input: &[f32],
    events: &[ProcessEvent],
) -> Result<Vec<f32>, Box<dyn std::error::Error>> {
    let mut output = vec![0.0f32; input.len()];
    {
        let inputs: [&[f32]; 1] = [input];
        let mut outputs: [&mut [f32]; 1] = [&mut output];
        let mut buffers = AudioProcessBuffers {
            inputs: &inputs,
            outputs: &mut outputs,
            num_frames: input.len(),
            steady_time: 0,
        };
        let mut out_events = Vec::new();
        instance.process(&mut buffers, events, &mut out_events)?;
    }
    Ok(output)
}

fn blob_contains(blob: &[u8], needle: &[u8]) -> bool {
    blob.windows(needle.len()).any(|window| window == needle)
}

fn assert_gain_file_is_carried(blob: &[u8]) {
    assert!(
        blob_contains(blob, GAIN_FILE_KEY_URI.as_bytes()),
        "state blob should contain the gain-file property key"
    );
    assert!(
        blob_contains(blob, ATOM_PATH_URI.as_bytes()),
        "state blob should contain the atom:Path property type"
    );
    assert!(
        blob_contains(blob, GAIN_FILE_NAME),
        "state blob should carry the makePath file"
    );
}

/// Replace the gain payload of the carried `gain.txt` file.
///
/// The HPHL v1 container stores each file as a length-prefixed relative path
/// followed by a length-prefixed data payload. The test plugin writes a
/// four-byte f32, so the file entry ends with that value.
fn set_gain_file_data(blob: &mut [u8], gain: f32) -> Result<(), Box<dyn std::error::Error>> {
    let mut marker = Vec::new();
    marker.extend_from_slice(&(GAIN_FILE_NAME.len() as u32).to_le_bytes());
    marker.extend_from_slice(GAIN_FILE_NAME);
    marker.extend_from_slice(&4u32.to_le_bytes());

    let position = blob
        .windows(marker.len())
        .position(|window| window == marker.as_slice())
        .ok_or_else(|| "state blob should contain the gain file entry".to_string())?;
    let start = position + marker.len();
    let data = blob
        .get_mut(start..start + 4)
        .ok_or_else(|| "state blob gain file entry is truncated".to_string())?;
    data.copy_from_slice(&gain.to_le_bytes());
    Ok(())
}

#[test]
fn lv2_state_capability_is_available_before_activation() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;

    // The state interface is a static plugin capability, so it is known from
    // discovery even though save/load still need a live instance.
    assert!(instance.supports_state());
    assert!(matches!(
        instance.save_state(),
        Err(HostError::StateError(_))
    ));
    assert!(matches!(
        instance.load_state(&[]),
        Err(HostError::StateError(_))
    ));

    instance.activate(48_000.0, 1, 512)?;
    assert!(instance.supports_state());

    let state = instance.save_state()?;
    assert!(!state.is_empty());
    instance.load_state(&state)?;

    instance.deactivate();
    Ok(())
}

#[test]
fn lv2_state_round_trips_gain() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;
    let mut out_events = Vec::new();

    instance.flush_params(&[gain_event(0.25)], &mut out_events)?;
    instance.activate(48_000.0, 1, 512)?;
    instance.start_processing()?;

    let input = vec![2.0f32; 64];
    let saved_output = render(instance.as_mut(), &input, &[])?;
    assert_eq!(saved_output, vec![0.5f32; input.len()]);

    let state = instance.save_state()?;
    assert_gain_file_is_carried(&state);

    let changed_output = render(instance.as_mut(), &input, &[gain_event(0.75)])?;
    assert_eq!(changed_output, vec![1.5f32; input.len()]);

    instance.load_state(&state)?;
    let restored_output = render(instance.as_mut(), &input, &[])?;
    assert_eq!(restored_output, vec![0.5f32; input.len()]);

    // The restored value is applied once, after which the control port is live.
    let post_restore_output = render(instance.as_mut(), &input, &[gain_event(0.75)])?;
    assert_eq!(post_restore_output, vec![1.5f32; input.len()]);

    instance.stop_processing();
    instance.deactivate();
    Ok(())
}

#[test]
fn lv2_state_restores_gain_from_make_path_file() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;
    let mut out_events = Vec::new();

    instance.flush_params(&[gain_event(0.25)], &mut out_events)?;
    instance.activate(48_000.0, 1, 512)?;
    instance.start_processing()?;

    let input = vec![2.0f32; 64];
    assert_eq!(
        render(instance.as_mut(), &input, &[])?,
        vec![0.5f32; input.len()]
    );

    // Change only the file payload; the float property still says 0.25. A
    // restore that reads the file must therefore produce 0.9 instead.
    let mut state = instance.save_state()?;
    set_gain_file_data(&mut state, 0.9)?;

    instance.load_state(&state)?;
    let restored_output = render(instance.as_mut(), &input, &[])?;
    let expected: Vec<f32> = input.iter().map(|value| value * 0.9).collect();
    assert_eq!(restored_output, expected);

    instance.stop_processing();
    instance.deactivate();
    Ok(())
}

#[test]
fn lv2_state_round_trips_between_instances() -> Result<(), Box<dyn std::error::Error>> {
    let source_bundle_dir = temp_bundle(None)?;
    let source_bundle = Lv2Bundle::load(&source_bundle_dir.dir)?;
    let mut source = source_bundle.create_instance(Some(PLUGIN_URI))?;
    let mut out_events = Vec::new();

    source.flush_params(&[gain_event(0.25)], &mut out_events)?;
    source.activate(48_000.0, 1, 512)?;
    source.start_processing()?;

    let input = vec![2.0f32; 64];
    assert_eq!(
        render(source.as_mut(), &input, &[])?,
        vec![0.5f32; input.len()]
    );
    let state = source.save_state()?;
    assert_gain_file_is_carried(&state);

    source.stop_processing();
    source.deactivate();
    drop(source);
    drop(source_bundle);

    let destination_bundle_dir = temp_bundle(None)?;
    let destination_bundle = Lv2Bundle::load(&destination_bundle_dir.dir)?;
    let mut destination = destination_bundle.create_instance(Some(PLUGIN_URI))?;

    destination.flush_params(&[gain_event(0.75)], &mut out_events)?;
    destination.activate(48_000.0, 1, 512)?;
    destination.start_processing()?;
    assert_eq!(
        render(destination.as_mut(), &input, &[])?,
        vec![1.5f32; input.len()]
    );

    destination.load_state(&state)?;
    assert_eq!(
        render(destination.as_mut(), &input, &[])?,
        vec![0.5f32; input.len()]
    );

    destination.stop_processing();
    destination.deactivate();
    Ok(())
}

#[test]
fn lv2_state_rejects_corrupt_blobs() -> Result<(), Box<dyn std::error::Error>> {
    let bundle_dir = temp_bundle(None)?;
    let bundle = Lv2Bundle::load(&bundle_dir.dir)?;
    let mut instance = bundle.create_instance(Some(PLUGIN_URI))?;

    instance.activate(48_000.0, 1, 512)?;
    let state = instance.save_state()?;

    assert!(matches!(
        instance.load_state(&[]),
        Err(HostError::StateError(_))
    ));
    assert!(matches!(
        instance.load_state(b"NOT!"),
        Err(HostError::StateError(_))
    ));
    assert!(matches!(
        instance.load_state(&state[..state.len() / 2]),
        Err(HostError::StateError(_))
    ));

    instance.deactivate();
    Ok(())
}
