//! Minimal native LV2 plugin used by `hph-lv2` live-instance tests.
//!
//! This crate intentionally implements only the descriptor and lifecycle
//! callbacks needed for Lilv to instantiate and free the plugin. Port routing
//! and audio processing belong to later Phase 3 steps.

use libc::{c_char, c_void};

const PLUGIN_URI: &[u8] = b"http://hph.example.org/lv2/step1#instance\0";

type Lv2Handle = *mut c_void;
type InstantiateFn = unsafe extern "C" fn(
    descriptor: *const LV2_Descriptor,
    sample_rate: f64,
    bundle_path: *const c_char,
    features: *const *const LV2_Feature,
) -> Lv2Handle;
type ConnectPortFn = unsafe extern "C" fn(handle: Lv2Handle, port: u32, data: *mut c_void);
type ActivateFn = unsafe extern "C" fn(handle: Lv2Handle);
type RunFn = unsafe extern "C" fn(handle: Lv2Handle, sample_count: u32);
type DeactivateFn = unsafe extern "C" fn(handle: Lv2Handle);
type CleanupFn = unsafe extern "C" fn(handle: Lv2Handle);
type ExtensionDataFn = unsafe extern "C" fn(uri: *const c_char) -> *const c_void;

#[repr(C)]
pub struct LV2_Feature {
    pub uri: *const c_char,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct LV2_Descriptor {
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
unsafe impl Sync for LV2_Descriptor {}

static DESCRIPTOR: LV2_Descriptor = LV2_Descriptor {
    uri: PLUGIN_URI.as_ptr() as *const c_char,
    instantiate: Some(instantiate),
    connect_port: Some(connect_port),
    activate: Some(activate),
    run: Some(run),
    deactivate: Some(deactivate),
    cleanup: Some(cleanup),
    extension_data: None,
};

/// # Safety
/// `descriptor`, `bundle_path`, and `features` must be valid for the duration
/// of the call. They are deliberately ignored by this test plugin.
unsafe extern "C" fn instantiate(
    _descriptor: *const LV2_Descriptor,
    _sample_rate: f64,
    _bundle_path: *const c_char,
    _features: *const *const LV2_Feature,
) -> Lv2Handle {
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
pub unsafe extern "C" fn lv2_descriptor(index: u32) -> *const LV2_Descriptor {
    if index == 0 {
        &DESCRIPTOR
    } else {
        std::ptr::null()
    }
}
