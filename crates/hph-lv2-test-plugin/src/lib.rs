//! Minimal native LV2 plugin used by `hph-lv2` live-instance tests.
//!
//! It checks the URID feature ABI, then exposes one audio input, one audio
//! output, one gain control port, and one latency control port. `run()`
//! multiplies input samples by the connected control value and reports a fixed
//! latency so host parameter and latency routing can be verified with real
//! `lilv`. Events and state remain out of scope.

use hph_lv2_sys::{Lv2Descriptor, Lv2Feature, Lv2Handle, Lv2UridMap, Lv2UridUnmap};
use std::ffi::{c_char, c_void, CStr};

const PLUGIN_URI: &[u8] = b"http://hph.example.org/lv2/step1#instance\0";
const MAP_URI: &[u8] = b"http://lv2plug.in/ns/ext/urid#map\0";
const UNMAP_URI: &[u8] = b"http://lv2plug.in/ns/ext/urid#unmap\0";
const PROBE_URI: &[u8] = b"http://hph.example.org/lv2/urid#probe\0";
const DEFAULT_GAIN: f32 = 0.5;
const LATENCY_FRAMES: f32 = 64.0;

struct PluginState {
    input: *mut f32,
    output: *mut f32,
    gain: *mut f32,
    latency: *mut f32,
    activated: bool,
}

static DESCRIPTOR: Lv2Descriptor = Lv2Descriptor {
    uri: PLUGIN_URI.as_ptr() as *const c_char,
    instantiate: Some(instantiate),
    connect_port: Some(connect_port),
    activate: Some(activate),
    run: Some(run),
    deactivate: Some(deactivate),
    cleanup: Some(cleanup),
    extension_data: None,
};

/// Verify the host feature array and URID ABI before accepting instantiation.
///
/// # Safety
/// `features` must be a valid null-terminated array of `LV2_Feature` pointers.
unsafe fn features_are_valid(features: *const *const Lv2Feature) -> bool {
    if features.is_null() {
        return false;
    }

    let mut map: Option<*const Lv2UridMap> = None;
    let mut unmap: Option<*const Lv2UridUnmap> = None;
    let mut index = 0usize;
    loop {
        let feature = *features.add(index);
        if feature.is_null() {
            break;
        }
        let uri = (*feature).uri;
        if uri.is_null() {
            return false;
        }
        let uri = CStr::from_ptr(uri).to_bytes();
        if uri == &MAP_URI[..MAP_URI.len() - 1] {
            if (*feature).data.is_null() {
                return false;
            }
            map = Some((*feature).data as *const Lv2UridMap);
        } else if uri == &UNMAP_URI[..UNMAP_URI.len() - 1] {
            if (*feature).data.is_null() {
                return false;
            }
            unmap = Some((*feature).data as *const Lv2UridUnmap);
        }
        index += 1;
    }

    let map = match map {
        Some(map) => map,
        None => return false,
    };
    let unmap = match unmap {
        Some(unmap) => unmap,
        None => return false,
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
    CStr::from_ptr(mapped).to_bytes() == &PROBE_URI[..PROBE_URI.len() - 1]
}

/// # Safety
/// `descriptor`, `bundle_path`, and `features` must be valid for the duration
/// of the call. `bundle_path` is deliberately ignored by this test plugin.
unsafe extern "C" fn instantiate(
    _descriptor: *const Lv2Descriptor,
    _sample_rate: f64,
    _bundle_path: *const c_char,
    features: *const *const Lv2Feature,
) -> Lv2Handle {
    if !features_are_valid(features) {
        return std::ptr::null_mut();
    }
    Box::into_raw(Box::new(PluginState {
        input: std::ptr::null_mut(),
        output: std::ptr::null_mut(),
        gain: std::ptr::null_mut(),
        latency: std::ptr::null_mut(),
        activated: false,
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
        _ => {}
    }
}

/// # Safety
/// `handle` must be a live handle returned by `instantiate`.
unsafe extern "C" fn activate(handle: Lv2Handle) {
    if !handle.is_null() {
        (*(handle as *mut PluginState)).activated = true;
    }
}

/// # Safety
/// `handle` must be an activated handle returned by `instantiate`, with both
/// audio ports connected to buffers of at least `sample_count` frames. If no
/// gain control port is connected, `DEFAULT_GAIN` is used. When a latency
/// control port is connected, `LATENCY_FRAMES` is written to it.
unsafe extern "C" fn run(handle: Lv2Handle, sample_count: u32) {
    if handle.is_null() {
        return;
    }
    let state = &mut *(handle as *mut PluginState);
    if !state.activated || state.input.is_null() || state.output.is_null() {
        return;
    }

    let gain = if state.gain.is_null() {
        DEFAULT_GAIN
    } else {
        *state.gain
    };
    if !state.latency.is_null() {
        *state.latency = LATENCY_FRAMES;
    }
    let input = std::slice::from_raw_parts(state.input, sample_count as usize);
    let output = std::slice::from_raw_parts_mut(state.output, sample_count as usize);
    for (dst, src) in output.iter_mut().zip(input) {
        *dst = *src * gain;
    }
}

/// # Safety
/// `handle` must be a live handle returned by `instantiate`.
unsafe extern "C" fn deactivate(handle: Lv2Handle) {
    if !handle.is_null() {
        (*(handle as *mut PluginState)).activated = false;
    }
}

/// # Safety
/// `handle` must be a live handle returned by `instantiate` and must not be
/// used after this call.
unsafe extern "C" fn cleanup(handle: Lv2Handle) {
    if !handle.is_null() {
        drop(Box::from_raw(handle as *mut PluginState));
    }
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
