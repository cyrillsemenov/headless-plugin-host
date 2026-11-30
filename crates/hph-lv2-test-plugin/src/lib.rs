//! Minimal native LV2 plugin used by `hph-lv2` live-instance tests.
//!
//! This crate intentionally implements only the descriptor, lifecycle, and
//! URID feature checks needed to prove the host ABI. Port routing, audio
//! processing, and parameters belong to later Phase 3 steps.

use hph_lv2_sys::{Lv2Feature, Lv2UridMap, Lv2UridUnmap};
use std::ffi::{c_char, c_void, CStr};

const PLUGIN_URI: &[u8] = b"http://hph.example.org/lv2/step1#instance\0";
const MAP_URI: &[u8] = b"http://lv2plug.in/ns/ext/urid#map\0";
const UNMAP_URI: &[u8] = b"http://lv2plug.in/ns/ext/urid#unmap\0";
const PROBE_URI: &[u8] = b"http://hph.example.org/lv2/urid#probe\0";

type Lv2Handle = *mut c_void;
type InstantiateFn = unsafe extern "C" fn(
    descriptor: *const Lv2Descriptor,
    sample_rate: f64,
    bundle_path: *const c_char,
    features: *const *const Lv2Feature,
) -> Lv2Handle;
type ConnectPortFn = unsafe extern "C" fn(handle: Lv2Handle, port: u32, data: *mut c_void);
type ActivateFn = unsafe extern "C" fn(handle: Lv2Handle);
type RunFn = unsafe extern "C" fn(handle: Lv2Handle, sample_count: u32);
type DeactivateFn = unsafe extern "C" fn(handle: Lv2Handle);
type CleanupFn = unsafe extern "C" fn(handle: Lv2Handle);
type ExtensionDataFn = unsafe extern "C" fn(uri: *const c_char) -> *const c_void;

#[repr(C)]
pub struct Lv2Descriptor {
    pub uri: *const c_char,
    pub instantiate: Option<InstantiateFn>,
    pub connect_port: Option<ConnectPortFn>,
    pub activate: Option<ActivateFn>,
    pub run: Option<RunFn>,
    pub deactivate: Option<DeactivateFn>,
    pub cleanup: Option<CleanupFn>,
    pub extension_data: Option<ExtensionDataFn>,
}

// The descriptor is immutable and shared across threads by the LV2 host.
unsafe impl Sync for Lv2Descriptor {}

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
    Box::into_raw(Box::new(0u8)) as Lv2Handle
}

/// # Safety
/// `handle` must be a live handle returned by `instantiate`.
unsafe extern "C" fn connect_port(_handle: Lv2Handle, _port: u32, _data: *mut c_void) {}

/// # Safety
/// `handle` must be a live handle returned by `instantiate`.
unsafe extern "C" fn activate(_handle: Lv2Handle) {}

/// # Safety
/// `handle` must be a live handle returned by `instantiate`.
unsafe extern "C" fn run(_handle: Lv2Handle, _sample_count: u32) {}

/// # Safety
/// `handle` must be a live handle returned by `instantiate`.
unsafe extern "C" fn deactivate(_handle: Lv2Handle) {}

/// # Safety
/// `handle` must be a live handle returned by `instantiate` and must not be
/// used after this call.
unsafe extern "C" fn cleanup(handle: Lv2Handle) {
    if !handle.is_null() {
        drop(Box::from_raw(handle as *mut u8));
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
