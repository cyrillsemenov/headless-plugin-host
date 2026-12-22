//! Minimal native LV2 plugin used by `hph-lv2` live-instance tests.
//!
//! It checks the URID feature ABI, then exposes stereo audio input/output,
//! a gain control port, a latency control port, an output meter control port,
//! a non-MIDI `atom:Chunk` input port, a non-MIDI `atom:Sequence` patch input
//! port, diagnostic `chunkConnected`/`patchConnected` control ports, a
//! `portsConnected` diagnostic that records how many ports were connected when
//! `activate()` ran, and MIDI input and output atom ports. The right audio
//! channels use separate port indices (`6`/`7`) so the host's port-group
//! mapping is exercised across non-contiguous indices. `run()` multiplies input
//! samples by the connected
//! control value per channel, publishes the effective gain on the output meter,
//! records whether the non-MIDI atom ports were connected, copies the input atom
//! sequence to the output sequence, and reports a fixed latency so host
//! parameter, MIDI, and latency routing can be verified with real `lilv`.
//!
//! The state extension stores the effective gain both as a POD property and as
//! a file created through `state#makePath`. Restoring the file (or, when no
//! path property exists, the POD property) overrides the gain port value so
//! host-side state transport can be observed through audio output.

use hph_lv2_sys::{
    Lv2Atom, Lv2AtomSequence, Lv2Descriptor, Lv2Feature, Lv2Handle, Lv2OptionsOption,
    Lv2StateFreePath, Lv2StateInterface, Lv2StateMakePath, Lv2StateMapPath, Lv2StateRetrieveFn,
    Lv2StateStatus, Lv2StateStoreFn, Lv2UridMap, Lv2UridUnmap, LV2_OPTIONS_INSTANCE,
    LV2_STATE_IS_POD, LV2_STATE_IS_PORTABLE,
};
use std::ffi::{c_char, c_void, CStr, CString};
use std::mem::size_of;

const PLUGIN_URI: &[u8] = b"http://hph.example.org/lv2/step1#instance\0";
const MAP_URI: &[u8] = b"http://lv2plug.in/ns/ext/urid#map\0";
const UNMAP_URI: &[u8] = b"http://lv2plug.in/ns/ext/urid#unmap\0";
const PROBE_URI: &[u8] = b"http://hph.example.org/lv2/urid#probe\0";
const STATE_URI: &[u8] = b"http://lv2plug.in/ns/ext/state#interface\0";
const MAKE_PATH_URI: &[u8] = b"http://lv2plug.in/ns/ext/state#makePath\0";
const MAP_PATH_URI: &[u8] = b"http://lv2plug.in/ns/ext/state#mapPath\0";
const FREE_PATH_URI: &[u8] = b"http://lv2plug.in/ns/ext/state#freePath\0";
const OPTIONS_URI: &[u8] = b"http://lv2plug.in/ns/ext/options#options\0";
const BOUNDED_BLOCK_LENGTH_URI: &[u8] = b"http://lv2plug.in/ns/ext/buf-size#boundedBlockLength\0";
const MAX_BLOCK_LENGTH_URI: &[u8] = b"http://lv2plug.in/ns/ext/buf-size#maxBlockLength\0";
const MIN_BLOCK_LENGTH_URI: &[u8] = b"http://lv2plug.in/ns/ext/buf-size#minBlockLength\0";
const SEQUENCE_SIZE_URI: &[u8] = b"http://lv2plug.in/ns/ext/buf-size#sequenceSize\0";
const GAIN_KEY_URI: &[u8] = b"http://hph.example.org/lv2/state#gain\0";
const GAIN_FILE_KEY_URI: &[u8] = b"http://hph.example.org/lv2/state#gainFile\0";
const ATOM_FLOAT_URI: &[u8] = b"http://lv2plug.in/ns/ext/atom#Float\0";
const ATOM_INT_URI: &[u8] = b"http://lv2plug.in/ns/ext/atom#Int\0";
const ATOM_PATH_URI: &[u8] = b"http://lv2plug.in/ns/ext/atom#Path\0";
const ATOM_CHUNK_URI: &[u8] = b"http://lv2plug.in/ns/ext/atom#Chunk\0";
const ATOM_SEQUENCE_URI: &[u8] = b"http://lv2plug.in/ns/ext/atom#Sequence\0";
const GAIN_FILE_NAME: &[u8] = b"gain.txt\0";
const STATE_FLAGS: u32 = LV2_STATE_IS_POD | LV2_STATE_IS_PORTABLE;
const DEFAULT_GAIN: f32 = 0.5;
const LATENCY_FRAMES: f32 = 64.0;
const ATOM_HEADER_BYTES: usize = size_of::<Lv2Atom>();
const SEQUENCE_HEADER_BYTES: usize = size_of::<Lv2AtomSequence>();

struct PluginState {
    input: *mut f32,
    input_right: *mut f32,
    output: *mut f32,
    output_right: *mut f32,
    gain: *mut f32,
    latency: *mut f32,
    meter: *mut f32,
    chunk: *mut u8,
    chunk_connected: *mut f32,
    patch: *mut u8,
    patch_connected: *mut f32,
    ports_connected: *mut f32,
    midi_in: *mut u8,
    midi_out: *mut u8,
    max_block_frames: u32,
    /// Host-advertised `bufs:sequenceSize`; the maximum atom/event buffer size
    /// the host allocated for this instance.
    sequence_size: usize,
    atom_chunk_urid: u32,
    atom_sequence_urid: u32,
    activated: bool,
    saved_gain: Option<f32>,
    bundle_path: Option<std::path::PathBuf>,
}

/// Copy the input atom sequence buffer to the output buffer.
///
/// Per the LV2 AtomPort spec, the host initializes the output buffer header
/// with `atom.size = available_capacity` (bytes after `LV2_Atom`) and
/// `atom.type = atom:Chunk` (or `0`). Checking that capacity here verifies the
/// host contract that `lv2_atom_forge_set_buffer` relies on.
///
/// # Safety
/// `input` and `output` must each point to at least `max_bytes` readable and
/// writable bytes respectively, and the buffers must not overlap.
unsafe fn echo_atom_sequence(
    input: *const u8,
    output: *mut u8,
    max_bytes: usize,
    atom_chunk_urid: u32,
    atom_sequence_urid: u32,
) {
    if input.is_null() || output.is_null() || input == output {
        return;
    }

    let atom_size = std::ptr::read_unaligned(input as *const u32) as usize;
    let Some(total) = atom_size.checked_add(ATOM_HEADER_BYTES) else {
        return;
    };
    if !(SEQUENCE_HEADER_BYTES..=max_bytes).contains(&total) {
        return;
    }

    let input_type = std::ptr::read_unaligned(input.add(4) as *const u32);
    if input_type == 0 || input_type != atom_sequence_urid {
        return;
    }

    let output_capacity = std::ptr::read_unaligned(output as *const u32) as usize;
    let output_type = std::ptr::read_unaligned(output.add(4) as *const u32);
    if output_capacity < atom_size || (output_type != 0 && output_type != atom_chunk_urid) {
        return;
    }

    let input_start = input as usize;
    let output_start = output as usize;
    let input_end = input_start.saturating_add(total);
    let output_end = output_start.saturating_add(total);
    if input_start < output_end && output_start < input_end {
        return;
    }

    std::ptr::copy_nonoverlapping(input, output, total);
}

static STATE_INTERFACE: Lv2StateInterface = Lv2StateInterface {
    save: Some(state_save),
    restore: Some(state_restore),
};

static DESCRIPTOR: Lv2Descriptor = Lv2Descriptor {
    uri: PLUGIN_URI.as_ptr() as *const c_char,
    instantiate: Some(instantiate),
    connect_port: Some(connect_port),
    activate: Some(activate),
    run: Some(run),
    deactivate: Some(deactivate),
    cleanup: Some(cleanup),
    extension_data: Some(extension_data),
};

fn expected_uri(uri: &[u8]) -> &[u8] {
    if uri.last() == Some(&0) {
        &uri[..uri.len() - 1]
    } else {
        uri
    }
}

/// Find a host feature by URI and return its opaque data pointer.
///
/// # Safety
/// `features` must be a valid null-terminated array of `LV2_Feature` pointers.
unsafe fn feature_data(features: *const *const Lv2Feature, uri: &[u8]) -> Option<*mut c_void> {
    if features.is_null() {
        return None;
    }
    let expected = expected_uri(uri);
    let mut index = 0usize;
    loop {
        let feature = *features.add(index);
        if feature.is_null() {
            return None;
        }
        let feature_uri = (*feature).uri;
        if feature_uri.is_null() {
            return None;
        }
        if CStr::from_ptr(feature_uri).to_bytes() == expected {
            return Some((*feature).data);
        }
        index += 1;
    }
}

/// Map a URI through the `urid:map` host feature.
///
/// # Safety
/// `features` must be a valid null-terminated array of `LV2_Feature` pointers.
unsafe fn map_uri(features: *const *const Lv2Feature, uri: &[u8]) -> Option<u32> {
    let data = feature_data(features, MAP_URI)?;
    if data.is_null() {
        return None;
    }
    let map = &*(data as *const Lv2UridMap);
    let map_fn = map.map?;
    if map.handle.is_null() {
        return None;
    }
    let urid = map_fn(map.handle, uri.as_ptr() as *const c_char);
    if urid == 0 {
        None
    } else {
        Some(urid)
    }
}

/// Free a path allocated by the host through `state#makePath`/`state#mapPath`.
///
/// # Safety
/// `path` must come from the host path features and must not be freed twice.
unsafe fn free_path(features: *const *const Lv2Feature, path: *mut c_char) {
    if path.is_null() {
        return;
    }
    let Some(data) = feature_data(features, FREE_PATH_URI) else {
        return;
    };
    if data.is_null() {
        return;
    }
    let free = &*(data as *const Lv2StateFreePath);
    if let Some(free_fn) = free.free_path {
        free_fn(free.handle, path);
    }
}

/// Extract a NUL-terminated path from a state property.
fn path_string(value: &[u8]) -> Option<&str> {
    let end = value
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(value.len());
    let value = std::str::from_utf8(&value[..end]).ok()?;
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

/// The gain currently exposed by the control port.
fn port_gain(state: &PluginState) -> f32 {
    if state.gain.is_null() {
        DEFAULT_GAIN
    } else {
        unsafe { *state.gain }
    }
}

/// The gain `run()` should use for the next block.
///
/// A restored value is applied to the connected control port and then
/// released, so later parameter changes take effect normally.
///
/// # Safety
/// `state` must be a live plugin state with valid port pointers.
unsafe fn effective_gain(state: &mut PluginState) -> f32 {
    if let Some(saved) = state.saved_gain {
        state.saved_gain = None;
        if !state.gain.is_null() {
            *state.gain = saved;
        }
        saved
    } else {
        port_gain(state)
    }
}

unsafe fn retrieve_value(
    retrieve: Lv2StateRetrieveFn,
    handle: *mut c_void,
    key: u32,
) -> (*const c_void, usize, u32) {
    let mut size = 0usize;
    let mut type_ = 0u32;
    let mut flags = 0u32;
    let value = retrieve(handle, key, &mut size, &mut type_, &mut flags);
    (value, size, type_)
}

/// Read a gain value from a `gain.txt` file referenced by a path property.
///
/// # Safety
/// `features` must be a valid null-terminated feature array and `path_value`
/// must be the property payload returned by `retrieve`.
unsafe fn gain_from_path_property(
    features: *const *const Lv2Feature,
    path_value: &[u8],
) -> Option<f32> {
    let abstract_path = path_string(path_value)?;
    let data = feature_data(features, MAP_PATH_URI)?;
    if data.is_null() {
        return None;
    }
    let map = &*(data as *const Lv2StateMapPath);
    let absolute_fn = map.absolute_path?;
    if map.handle.is_null() {
        return None;
    }

    let requested = CString::new(abstract_path).ok()?;
    let absolute = absolute_fn(map.handle, requested.as_ptr());
    if absolute.is_null() {
        return None;
    }
    let absolute_path = CStr::from_ptr(absolute).to_string_lossy().into_owned();
    let gain = std::fs::read(&absolute_path).ok().and_then(|bytes| {
        if bytes.len() == 4 {
            Some(f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        } else {
            None
        }
    });
    free_path(features, absolute);
    gain
}

/// Retrieve a gain stored as a file, if the host provides a usable one.
///
/// # Safety
/// `features` must be a valid feature array and `handle` must be valid for
/// `retrieve`.
unsafe fn gain_from_state_file(
    features: *const *const Lv2Feature,
    retrieve: Lv2StateRetrieveFn,
    handle: *mut c_void,
) -> Option<f32> {
    let key = map_uri(features, GAIN_FILE_KEY_URI)?;
    let atom_path = map_uri(features, ATOM_PATH_URI)?;
    let (value, size, type_) = retrieve_value(retrieve, handle, key);
    if value.is_null() || size == 0 || type_ != atom_path {
        return None;
    }

    let value = std::slice::from_raw_parts(value as *const u8, size);
    gain_from_path_property(features, value)
}

/// # Safety
/// `uri` must be a valid NUL-terminated string or null.
unsafe extern "C" fn extension_data(uri: *const c_char) -> *const c_void {
    if uri.is_null() {
        return std::ptr::null();
    }
    let requested = CStr::from_ptr(uri).to_bytes();
    if requested == expected_uri(STATE_URI) {
        &STATE_INTERFACE as *const Lv2StateInterface as *const c_void
    } else {
        std::ptr::null()
    }
}

/// Store the effective gain as a float property and, when the host provides the
/// state path features, as a `state#makePath` file.
///
/// # Safety
/// `instance` must be a live handle from `instantiate`; `store` and `features`
/// must be valid for the duration of the call.
unsafe extern "C" fn state_save(
    instance: Lv2Handle,
    store: Lv2StateStoreFn,
    handle: *mut c_void,
    _flags: u32,
    features: *const *const Lv2Feature,
) -> u32 {
    if instance.is_null() {
        return Lv2StateStatus::ErrUnknown as u32;
    }
    let state = &mut *(instance as *mut PluginState);

    let Some(gain_key) = map_uri(features, GAIN_KEY_URI) else {
        return Lv2StateStatus::ErrNoFeature as u32;
    };
    let Some(atom_float) = map_uri(features, ATOM_FLOAT_URI) else {
        return Lv2StateStatus::ErrNoFeature as u32;
    };

    let gain = match state.saved_gain {
        Some(saved) => saved,
        None => port_gain(state),
    };
    let gain_bytes = gain.to_le_bytes();
    let status = store(
        handle,
        gain_key,
        gain_bytes.as_ptr() as *const c_void,
        gain_bytes.len(),
        atom_float,
        STATE_FLAGS,
    );
    if status != Lv2StateStatus::Success as u32 {
        return status;
    }

    let path_features = match (
        feature_data(features, MAKE_PATH_URI),
        feature_data(features, MAP_PATH_URI),
        feature_data(features, FREE_PATH_URI),
    ) {
        (Some(make), Some(map), Some(free))
            if !make.is_null() && !map.is_null() && !free.is_null() =>
        {
            Some((make, map))
        }
        _ => None,
    };
    let Some((make_data, map_data)) = path_features else {
        return Lv2StateStatus::Success as u32;
    };
    let Some(file_key) = map_uri(features, GAIN_FILE_KEY_URI) else {
        return Lv2StateStatus::ErrNoFeature as u32;
    };
    let Some(atom_path) = map_uri(features, ATOM_PATH_URI) else {
        return Lv2StateStatus::ErrNoFeature as u32;
    };

    let make = &*(make_data as *const Lv2StateMakePath);
    let map = &*(map_data as *const Lv2StateMapPath);
    let (Some(make_fn), Some(abstract_fn)) = (make.path, map.abstract_path) else {
        return Lv2StateStatus::ErrNoFeature as u32;
    };
    if make.handle.is_null() || map.handle.is_null() {
        return Lv2StateStatus::ErrNoFeature as u32;
    }

    let absolute = make_fn(make.handle, GAIN_FILE_NAME.as_ptr() as *const c_char);
    if absolute.is_null() {
        return Lv2StateStatus::ErrUnknown as u32;
    }
    let absolute_path = CStr::from_ptr(absolute).to_string_lossy().into_owned();
    if std::fs::write(&absolute_path, gain_bytes).is_err() {
        free_path(features, absolute);
        return Lv2StateStatus::ErrUnknown as u32;
    }

    let abstract_path = abstract_fn(map.handle, absolute);
    if abstract_path.is_null() {
        free_path(features, absolute);
        return Lv2StateStatus::ErrUnknown as u32;
    }
    let path_value = CStr::from_ptr(abstract_path).to_bytes_with_nul();
    let status = store(
        handle,
        file_key,
        path_value.as_ptr() as *const c_void,
        path_value.len(),
        atom_path,
        STATE_FLAGS,
    );
    free_path(features, abstract_path);
    free_path(features, absolute);
    status
}

/// Restore the gain from the state file, falling back to the float property.
///
/// # Safety
/// `instance` must be a live handle from `instantiate`; `retrieve` and
/// `features` must be valid for the duration of the call.
unsafe extern "C" fn state_restore(
    instance: Lv2Handle,
    retrieve: Lv2StateRetrieveFn,
    handle: *mut c_void,
    _flags: u32,
    features: *const *const Lv2Feature,
) -> u32 {
    if instance.is_null() {
        return Lv2StateStatus::ErrUnknown as u32;
    }
    let state = &mut *(instance as *mut PluginState);

    if let Some(gain) = gain_from_state_file(features, retrieve, handle) {
        state.saved_gain = Some(gain);
        return Lv2StateStatus::Success as u32;
    }

    let Some(gain_key) = map_uri(features, GAIN_KEY_URI) else {
        return Lv2StateStatus::ErrNoFeature as u32;
    };
    let Some(atom_float) = map_uri(features, ATOM_FLOAT_URI) else {
        return Lv2StateStatus::ErrNoFeature as u32;
    };
    let (value, size, type_) = retrieve_value(retrieve, handle, gain_key);
    if value.is_null() || size != 4 || type_ != atom_float {
        return Lv2StateStatus::ErrNoProperty as u32;
    }
    let bytes = std::slice::from_raw_parts(value as *const u8, 4);
    state.saved_gain = Some(f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
    Lv2StateStatus::Success as u32
}

/// Read an `atom:Int` instance option from the host's `opts:options` feature.
///
/// The option array is zero-terminated. The host must also advertise
/// `bufs:boundedBlockLength`, since the reported limits are only meaningful
/// when the plugin can rely on them.
///
/// # Safety
/// `features` must be a valid null-terminated array of `LV2_Feature` pointers.
unsafe fn host_option_int(features: *const *const Lv2Feature, key_uri: &[u8]) -> Option<i32> {
    feature_data(features, BOUNDED_BLOCK_LENGTH_URI)?;
    let options = feature_data(features, OPTIONS_URI)?;
    if options.is_null() {
        return None;
    }
    let key = map_uri(features, key_uri)?;
    let atom_int = map_uri(features, ATOM_INT_URI)?;

    let mut cursor = options as *const Lv2OptionsOption;
    for _ in 0..64 {
        let option = &*cursor;
        if option.key == 0 && option.size == 0 && option.type_ == 0 && option.value.is_null() {
            return None;
        }
        if option.context == LV2_OPTIONS_INSTANCE
            && option.subject == 0
            && option.key == key
            && option.size == size_of::<i32>() as u32
            && option.type_ == atom_int
            && !option.value.is_null()
        {
            return Some(*(option.value as *const i32));
        }
        cursor = cursor.add(1);
    }
    None
}

/// Read `bufs:maxBlockLength` from the host's `opts:options` feature.
///
/// # Safety
/// `features` must be a valid null-terminated array of `LV2_Feature` pointers.
unsafe fn host_max_block_frames(features: *const *const Lv2Feature) -> Option<u32> {
    let frames = host_option_int(features, MAX_BLOCK_LENGTH_URI)?;
    (frames > 0).then_some(frames as u32)
}

/// Read `bufs:minBlockLength` from the host's `opts:options` feature.
///
/// # Safety
/// `features` must be a valid null-terminated array of `LV2_Feature` pointers.
unsafe fn host_min_block_frames(features: *const *const Lv2Feature) -> Option<u32> {
    let frames = host_option_int(features, MIN_BLOCK_LENGTH_URI)?;
    (frames > 0).then_some(frames as u32)
}

/// Read `bufs:sequenceSize`, the host's maximum atom/event buffer size.
///
/// # Safety
/// `features` must be a valid null-terminated array of `LV2_Feature` pointers.
unsafe fn host_sequence_size(features: *const *const Lv2Feature) -> Option<usize> {
    let size = host_option_int(features, SEQUENCE_SIZE_URI)?;
    (size > 0).then_some(size as usize)
}

/// Verify the host feature array and URID ABI before accepting instantiation.
///
/// # Safety
/// `features` must be a valid null-terminated array of `LV2_Feature` pointers.
unsafe fn features_are_valid(features: *const *const Lv2Feature) -> bool {
    let map = match feature_data(features, MAP_URI) {
        Some(map) if !map.is_null() => map as *const Lv2UridMap,
        _ => return false,
    };
    let unmap = match feature_data(features, UNMAP_URI) {
        Some(unmap) if !unmap.is_null() => unmap as *const Lv2UridUnmap,
        _ => return false,
    };

    let map_fn = match (*map).map {
        Some(map) => map,
        None => return false,
    };
    let unmap_fn = match (*unmap).unmap {
        Some(unmap) => unmap,
        None => return false,
    };
    if (*map).handle.is_null() || (*unmap).handle.is_null() {
        return false;
    }

    let urid = map_fn((*map).handle, PROBE_URI.as_ptr() as *const c_char);
    if urid == 0 {
        return false;
    }
    let mapped = unmap_fn((*unmap).handle, urid);
    if mapped.is_null() {
        return false;
    }
    CStr::from_ptr(mapped).to_bytes() == expected_uri(PROBE_URI)
        && host_max_block_frames(features).is_some()
        && host_min_block_frames(features).is_some()
        && host_sequence_size(features).is_some()
}

/// # Safety
/// `descriptor`, `bundle_path`, and `features` must be valid for the duration
/// of the call. `bundle_path` is deliberately ignored by this test plugin.
unsafe extern "C" fn instantiate(
    _descriptor: *const Lv2Descriptor,
    _sample_rate: f64,
    bundle_path: *const c_char,
    features: *const *const Lv2Feature,
) -> Lv2Handle {
    if !features_are_valid(features) {
        return std::ptr::null_mut();
    }
    let Some(max_block_frames) = host_max_block_frames(features) else {
        return std::ptr::null_mut();
    };
    let Some(sequence_size) = host_sequence_size(features) else {
        return std::ptr::null_mut();
    };
    let Some(atom_chunk_urid) = map_uri(features, ATOM_CHUNK_URI) else {
        return std::ptr::null_mut();
    };
    let Some(atom_sequence_urid) = map_uri(features, ATOM_SEQUENCE_URI) else {
        return std::ptr::null_mut();
    };
    let bundle_path = if bundle_path.is_null() {
        None
    } else {
        Some(std::path::PathBuf::from(
            CStr::from_ptr(bundle_path).to_string_lossy().into_owned(),
        ))
    };
    Box::into_raw(Box::new(PluginState {
        input: std::ptr::null_mut(),
        input_right: std::ptr::null_mut(),
        output: std::ptr::null_mut(),
        output_right: std::ptr::null_mut(),
        gain: std::ptr::null_mut(),
        latency: std::ptr::null_mut(),
        meter: std::ptr::null_mut(),
        chunk: std::ptr::null_mut(),
        chunk_connected: std::ptr::null_mut(),
        patch: std::ptr::null_mut(),
        patch_connected: std::ptr::null_mut(),
        ports_connected: std::ptr::null_mut(),
        midi_in: std::ptr::null_mut(),
        midi_out: std::ptr::null_mut(),
        max_block_frames,
        sequence_size,
        atom_chunk_urid,
        atom_sequence_urid,
        activated: false,
        saved_gain: None,
        bundle_path,
    })) as Lv2Handle
}

/// # Safety
/// `handle` must be a live handle returned by `instantiate`. `data` must remain
/// valid until this port is reconnecting or the instance is cleaned up.
unsafe extern "C" fn connect_port(handle: Lv2Handle, port: u32, data: *mut c_void) {
    if handle.is_null() || data.is_null() {
        return;
    }
    let state = &mut *(handle as *mut PluginState);
    match port {
        0 => state.input = data as *mut f32,
        1 => state.output = data as *mut f32,
        2 => state.gain = data as *mut f32,
        3 => state.latency = data as *mut f32,
        4 => state.midi_in = data as *mut u8,
        5 => state.midi_out = data as *mut u8,
        6 => state.input_right = data as *mut f32,
        7 => state.output_right = data as *mut f32,
        8 => state.meter = data as *mut f32,
        9 => state.chunk = data as *mut u8,
        10 => state.chunk_connected = data as *mut f32,
        11 => state.patch = data as *mut u8,
        12 => state.patch_connected = data as *mut f32,
        13 => state.ports_connected = data as *mut f32,
        _ => {}
    }
}

/// # Safety
/// `handle` must be a live handle returned by `instantiate`.
unsafe extern "C" fn activate(handle: Lv2Handle) {
    if handle.is_null() {
        return;
    }
    let state = &mut *(handle as *mut PluginState);
    state.activated = true;
    if !state.ports_connected.is_null() {
        let connected = [
            !state.input.is_null(),
            !state.input_right.is_null(),
            !state.output.is_null(),
            !state.output_right.is_null(),
            !state.gain.is_null(),
            !state.latency.is_null(),
            !state.meter.is_null(),
            !state.chunk.is_null(),
            !state.chunk_connected.is_null(),
            !state.patch.is_null(),
            !state.patch_connected.is_null(),
            !state.ports_connected.is_null(),
            !state.midi_in.is_null(),
            !state.midi_out.is_null(),
        ]
        .into_iter()
        .filter(|connected| *connected)
        .count();
        *state.ports_connected = connected as f32;
    }
}

/// Apply `gain` from one input buffer to one output buffer.
///
/// # Safety
/// `input` and `output` must either be null or point to at least `frames`
/// readable/writable `f32` values respectively.
unsafe fn apply_gain_channel(input: *const f32, output: *mut f32, frames: usize, gain: f32) {
    if input.is_null() || output.is_null() {
        return;
    }
    let input = std::slice::from_raw_parts(input, frames);
    let output = std::slice::from_raw_parts_mut(output, frames);
    for (dst, src) in output.iter_mut().zip(input) {
        *dst = *src * gain;
    }
}

/// # Safety
/// `handle` must be an activated handle returned by `instantiate`, with each
/// audio port either connected to a buffer of at least `sample_count` frames or
/// left null. If no gain control port is connected, `DEFAULT_GAIN` is used.
/// When a latency control port is connected, `LATENCY_FRAMES` is written to it.
/// When an output meter control port is connected, the effective gain is written
/// to it. When the `chunkConnected` control port is connected, `1.0` is written
/// if the non-sequence chunk atom port is connected and `0.0` otherwise. When
/// the `patchConnected` control port is connected, `1.0` is written if the
/// non-MIDI `atom:Sequence` patch port is connected and `0.0` otherwise.
/// Connected atom ports must use buffers of at least the host-advertised
/// `bufs:sequenceSize` bytes.
unsafe extern "C" fn run(handle: Lv2Handle, sample_count: u32) {
    if handle.is_null() {
        return;
    }
    let state = &mut *(handle as *mut PluginState);
    if !state.activated {
        return;
    }
    if sample_count > state.max_block_frames {
        return;
    }

    let gain = effective_gain(state);
    if !state.latency.is_null() {
        *state.latency = LATENCY_FRAMES;
    }
    if !state.meter.is_null() {
        *state.meter = gain;
    }
    if !state.chunk_connected.is_null() {
        *state.chunk_connected = if state.chunk.is_null() { 0.0 } else { 1.0 };
    }
    if !state.patch_connected.is_null() {
        *state.patch_connected = if state.patch.is_null() { 0.0 } else { 1.0 };
    }
    let frames = sample_count as usize;
    apply_gain_channel(state.input, state.output, frames, gain);
    apply_gain_channel(state.input_right, state.output_right, frames, gain);
    echo_atom_sequence(
        state.midi_in,
        state.midi_out,
        state.sequence_size,
        state.atom_chunk_urid,
        state.atom_sequence_urid,
    );
}

/// # Safety
/// `handle` must be a live handle returned by `instantiate`.
unsafe extern "C" fn deactivate(handle: Lv2Handle) {
    if !handle.is_null() {
        (*(handle as *mut PluginState)).activated = false;
    }
}

/// Record whether the instance was still active when LV2 cleanup ran.
///
/// The marker lets live tests prove that the host deactivates before freeing
/// the instance. It is written into the bundle directory (which is a temporary
/// directory for the integration fixtures).
///
/// # Safety
/// `handle` must be a live handle returned by `instantiate` and must not be
/// used after this call.
unsafe extern "C" fn cleanup(handle: Lv2Handle) {
    if handle.is_null() {
        return;
    }
    let state = Box::from_raw(handle as *mut PluginState);
    if let Some(dir) = state.bundle_path.as_deref() {
        let status = if state.activated {
            "active"
        } else {
            "deactivated"
        };
        let _ = std::fs::write(dir.join("cleanup-state.txt"), status);
    }
    drop(state);
}

/// Return the descriptor at `index`.
///
/// # Safety
/// The returned pointer is borrowed from this library and must not be freed by
/// the caller.
#[no_mangle]
pub unsafe extern "C" fn lv2_descriptor(index: u32) -> *const Lv2Descriptor {
    if index == 0 {
        &DESCRIPTOR
    } else {
        std::ptr::null()
    }
}
