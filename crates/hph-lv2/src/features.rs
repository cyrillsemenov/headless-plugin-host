//! Host-provided LV2 features passed to plugin instantiation.
//!
//! Phase 3 step 2 supplies the core URID map/unmap ABI. Other required
//! features remain unsupported so plugins cannot silently assume they exist.

use crate::uri;
use hph_core::{HostError, HostResult};
use hph_lv2_sys::{Lv2Feature, Lv2Urid, Lv2UridMap, Lv2UridUnmap};
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::Mutex;

#[derive(Default)]
struct UridData {
    by_uri: HashMap<String, Lv2Urid>,
    by_id: HashMap<Lv2Urid, CString>,
    next: Lv2Urid,
}

struct UridStore {
    data: Mutex<UridData>,
}

impl UridStore {
    fn new() -> Self {
        Self {
            data: Mutex::new(UridData {
                by_uri: HashMap::new(),
                by_id: HashMap::new(),
                next: 1,
            }),
        }
    }
}

unsafe extern "C" fn map_uri_cb(handle: *mut c_void, uri: *const c_char) -> Lv2Urid {
    if handle.is_null() || uri.is_null() {
        return 0;
    }

    let store = &*(handle as *const UridStore);
    let uri = match CStr::from_ptr(uri).to_str() {
        Ok(uri) => uri.to_owned(),
        Err(_) => return 0,
    };
    let canonical = match CString::new(uri.as_str()) {
        Ok(canonical) => canonical,
        Err(_) => return 0,
    };

    let mut data = match store.data.lock() {
        Ok(data) => data,
        Err(_) => return 0,
    };
    if let Some(urid) = data.by_uri.get(&uri) {
        return *urid;
    }

    let urid = data.next;
    data.next = data.next.wrapping_add(1);
    if data.next == 0 {
        data.next = 1;
    }
    data.by_uri.insert(uri, urid);
    data.by_id.insert(urid, canonical);
    urid
}

unsafe extern "C" fn unmap_uri_cb(handle: *mut c_void, urid: Lv2Urid) -> *const c_char {
    if handle.is_null() {
        return std::ptr::null();
    }

    let store = &*(handle as *const UridStore);
    match store.data.lock() {
        Ok(data) => data
            .by_id
            .get(&urid)
            .map_or_else(std::ptr::null, |uri| uri.as_ptr()),
        Err(_) => std::ptr::null(),
    }
}

/// All feature state lives on the heap so pointers handed to plugins stay
/// stable even when the owning `HostFeatures` value is moved.
struct FeatureData {
    map_uri: CString,
    unmap_uri: CString,
    map: Lv2UridMap,
    unmap: Lv2UridUnmap,
    map_feature: Lv2Feature,
    unmap_feature: Lv2Feature,
    store: UridStore,
}

/// Stable set of features handed to every LV2 plugin instance.
pub(crate) struct HostFeatures {
    data: Box<FeatureData>,
}

impl HostFeatures {
    pub(crate) fn new() -> HostResult<Self> {
        let map_uri = CString::new(uri::LV2_URID_MAP)
            .map_err(|e| HostError::InitError(format!("Invalid URID map URI: {e}")))?;
        let unmap_uri = CString::new(uri::LV2_URID_UNMAP)
            .map_err(|e| HostError::InitError(format!("Invalid URID unmap URI: {e}")))?;

        let mut data = Box::new(FeatureData {
            map_uri,
            unmap_uri,
            map: Lv2UridMap {
                handle: std::ptr::null_mut(),
                map: Some(map_uri_cb),
            },
            unmap: Lv2UridUnmap {
                handle: std::ptr::null_mut(),
                unmap: Some(unmap_uri_cb),
            },
            map_feature: Lv2Feature {
                uri: std::ptr::null(),
                data: std::ptr::null_mut(),
            },
            unmap_feature: Lv2Feature {
                uri: std::ptr::null(),
                data: std::ptr::null_mut(),
            },
            store: UridStore::new(),
        });

        let store_handle = (&data.store as *const UridStore) as *const c_void as *mut c_void;
        data.map.handle = store_handle;
        data.unmap.handle = store_handle;

        let map_uri_ptr = data.map_uri.as_ptr();
        let unmap_uri_ptr = data.unmap_uri.as_ptr();
        let map_ptr = (&data.map as *const Lv2UridMap) as *const c_void as *mut c_void;
        let unmap_ptr = (&data.unmap as *const Lv2UridUnmap) as *const c_void as *mut c_void;
        data.map_feature = Lv2Feature {
            uri: map_uri_ptr,
            data: map_ptr,
        };
        data.unmap_feature = Lv2Feature {
            uri: unmap_uri_ptr,
            data: unmap_ptr,
        };

        Ok(Self { data })
    }

    /// Null-terminated `LV2_Feature` array for `lilv_plugin_instantiate`.
    pub(crate) fn as_feature_array(&self) -> [*const Lv2Feature; 3] {
        [
            &self.data.map_feature as *const Lv2Feature,
            &self.data.unmap_feature as *const Lv2Feature,
            std::ptr::null(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urid_map_and_unmap_round_trip() -> HostResult<()> {
        let features = HostFeatures::new()?;
        let map = features
            .data
            .map
            .map
            .ok_or_else(|| HostError::InitError("missing URID map callback".into()))?;
        let unmap = features
            .data
            .unmap
            .unmap
            .ok_or_else(|| HostError::InitError("missing URID unmap callback".into()))?;

        let uri = CString::new("http://hph.example.org/lv2/urid#test")
            .map_err(|e| HostError::InitError(format!("Invalid test URI: {e}")))?;
        let urid = unsafe { map(features.data.map.handle, uri.as_ptr()) };
        assert_ne!(0, urid);
        assert_eq!(urid, unsafe { map(features.data.map.handle, uri.as_ptr()) });

        let mapped = unsafe { unmap(features.data.unmap.handle, urid) };
        assert!(!mapped.is_null());
        assert_eq!(unsafe { CStr::from_ptr(mapped) }, uri.as_c_str());
        assert!(unsafe { unmap(features.data.unmap.handle, urid.wrapping_add(1000)) }.is_null());

        Ok(())
    }

    #[test]
    fn feature_array_is_null_terminated() -> HostResult<()> {
        let features = HostFeatures::new()?;
        let array = features.as_feature_array();
        assert!(!array[0].is_null());
        assert!(!array[1].is_null());
        assert!(array[2].is_null());
        Ok(())
    }
}
