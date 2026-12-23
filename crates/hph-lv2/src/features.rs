//! Host-provided LV2 features passed to plugin instantiation.
//!
//! Phase 3 step 2 supplies the core URID map/unmap ABI. Phase 4 adds the
//! state path features used by save/restore: `mapPath`, `makePath`, and
//! `freePath`. Phase 5 adds the options feature (with `maxBlockLength`) and
//! the bounded block length guarantee. Other required features remain
//! unsupported so plugins cannot silently assume they exist.

use crate::uri;
use hph_core::{HostError, HostResult};
use hph_lv2_sys::{
    Lv2Feature, Lv2OptionsOption, Lv2StateFreePath, Lv2StateFreePathHandle, Lv2StateMakePath,
    Lv2StateMakePathHandle, Lv2StateMapPath, Lv2StateMapPathHandle, Lv2Urid, Lv2UridMap,
    Lv2UridUnmap, LV2_OPTIONS_INSTANCE,
};
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Component, Path, PathBuf};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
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

    fn map(&self, uri: &str) -> HostResult<Lv2Urid> {
        let canonical = CString::new(uri)
            .map_err(|e| HostError::InitError(format!("Invalid URID URI '{uri}': {e}")))?;
        let mut data = self
            .data
            .lock()
            .map_err(|_| HostError::InitError("URID map lock is poisoned".into()))?;
        if let Some(urid) = data.by_uri.get(uri) {
            return Ok(*urid);
        }

        let urid = data.next;
        data.next = data.next.wrapping_add(1);
        if data.next == 0 {
            data.next = 1;
        }
        data.by_uri.insert(uri.to_owned(), urid);
        data.by_id.insert(urid, canonical);
        Ok(urid)
    }

    fn unmap(&self, urid: Lv2Urid) -> Option<String> {
        let data = self.data.lock().ok()?;
        data.by_id
            .get(&urid)
            .map(|uri| uri.to_string_lossy().into_owned())
    }
}

static NEXT_STATE_DIR: AtomicU64 = AtomicU64::new(0);

struct StatePathStore {
    root: Mutex<Option<PathBuf>>,
}

impl StatePathStore {
    fn new() -> Self {
        Self {
            root: Mutex::new(None),
        }
    }

    fn root_path(&self) -> Option<PathBuf> {
        let mut root = self.root.lock().ok()?;
        if root.is_none() {
            let sequence = NEXT_STATE_DIR.fetch_add(1, Ordering::Relaxed);
            let timestamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            *root = Some(std::env::temp_dir().join(format!(
                "hph-lv2-state-{}-{timestamp}-{sequence}",
                std::process::id()
            )));
        }
        root.clone()
    }

    fn ensure_root(&self) -> Option<PathBuf> {
        let root = self.root_path()?;
        std::fs::create_dir_all(&root).ok()?;
        Some(root)
    }

    fn reset(&self) -> Option<PathBuf> {
        let root = self.root_path()?;
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).ok()?;
        Some(root)
    }

    /// Maps a path inside the instance state directory to a portable relative
    /// path. Paths outside the directory are left absolute; `absolute_path`
    /// maps those back unchanged.
    fn abstract_path(&self, absolute_path: &Path) -> Option<String> {
        let root = self.root_path()?;
        let relative = absolute_path.strip_prefix(&root).ok()?;
        let mut segments = Vec::new();
        for component in relative.components() {
            match component {
                Component::Normal(segment) => segments.push(segment.to_str()?),
                _ => return None,
            }
        }
        if segments.is_empty() {
            return None;
        }
        Some(segments.join("/"))
    }

    fn absolute_path(&self, abstract_path: &Path) -> Option<PathBuf> {
        if abstract_path.is_absolute() {
            return Some(abstract_path.to_path_buf());
        }

        let mut relative = PathBuf::new();
        for component in abstract_path.components() {
            match component {
                Component::Normal(segment) => relative.push(segment),
                Component::CurDir => {}
                _ => return None,
            }
        }
        if relative.as_os_str().is_empty() {
            return None;
        }
        Some(self.root_path()?.join(relative))
    }
}

impl Drop for StatePathStore {
    fn drop(&mut self) {
        if let Ok(root) = self.root.get_mut() {
            if let Some(root) = root.take() {
                let _ = std::fs::remove_dir_all(root);
            }
        }
    }
}

fn duplicate_c_string(value: &str) -> *mut c_char {
    let value = match CString::new(value) {
        Ok(value) => value,
        Err(_) => return std::ptr::null_mut(),
    };
    let bytes = value.as_bytes_with_nul();
    let ptr = unsafe { libc::malloc(bytes.len()) } as *mut c_char;
    if ptr.is_null() {
        return std::ptr::null_mut();
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
    }
    ptr
}

unsafe fn callback_string(value: *const c_char) -> Option<String> {
    if value.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(value) }
        .to_str()
        .ok()
        .map(str::to_owned)
}

unsafe extern "C" fn state_map_abstract_path_cb(
    handle: Lv2StateMapPathHandle,
    absolute_path: *const c_char,
) -> *mut c_char {
    if handle.is_null() {
        return std::ptr::null_mut();
    }
    let Some(absolute_path) = callback_string(absolute_path) else {
        return std::ptr::null_mut();
    };

    let store = &*(handle as *const StatePathStore);
    let abstract_path = store
        .abstract_path(Path::new(&absolute_path))
        .unwrap_or(absolute_path);
    duplicate_c_string(&abstract_path)
}

unsafe extern "C" fn state_map_absolute_path_cb(
    handle: Lv2StateMapPathHandle,
    abstract_path: *const c_char,
) -> *mut c_char {
    if handle.is_null() {
        return std::ptr::null_mut();
    }
    let Some(abstract_path) = callback_string(abstract_path) else {
        return std::ptr::null_mut();
    };

    let store = &*(handle as *const StatePathStore);
    match store.absolute_path(Path::new(&abstract_path)) {
        Some(absolute_path) => absolute_path
            .to_str()
            .map_or(std::ptr::null_mut(), duplicate_c_string),
        None => std::ptr::null_mut(),
    }
}

unsafe extern "C" fn state_make_path_cb(
    handle: Lv2StateMakePathHandle,
    path: *const c_char,
) -> *mut c_char {
    if handle.is_null() {
        return std::ptr::null_mut();
    }

    let Some(requested) = callback_string(path) else {
        return std::ptr::null_mut();
    };
    let requested = Path::new(&requested);
    if requested.as_os_str().is_empty() || requested.is_absolute() {
        return std::ptr::null_mut();
    }

    let mut relative = PathBuf::new();
    for component in requested.components() {
        match component {
            Component::Normal(segment) => relative.push(segment),
            _ => return std::ptr::null_mut(),
        }
    }
    if relative.as_os_str().is_empty() {
        return std::ptr::null_mut();
    }

    let store = &*(handle as *const StatePathStore);
    let Some(root) = store.ensure_root() else {
        return std::ptr::null_mut();
    };
    let full_path = root.join(relative);
    let Some(parent) = full_path.parent() else {
        return std::ptr::null_mut();
    };
    if std::fs::create_dir_all(parent).is_err() {
        return std::ptr::null_mut();
    }

    full_path
        .to_str()
        .map_or_else(std::ptr::null_mut, duplicate_c_string)
}

unsafe extern "C" fn state_free_path_cb(_handle: Lv2StateFreePathHandle, path: *mut c_char) {
    if !path.is_null() {
        unsafe { libc::free(path as *mut c_void) };
    }
}

unsafe extern "C" fn map_uri_cb(handle: *mut c_void, uri: *const c_char) -> Lv2Urid {
    if handle.is_null() || uri.is_null() {
        return 0;
    }

    let store = &*(handle as *const UridStore);
    match CStr::from_ptr(uri).to_str() {
        Ok(uri) => store.map(uri).unwrap_or(0),
        Err(_) => 0,
    }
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
    state_map_path_uri: CString,
    state_make_path_uri: CString,
    state_free_path_uri: CString,
    bounded_block_length_uri: CString,
    options_uri: CString,
    max_block_value: i32,
    min_block_value: i32,
    sequence_size_value: i32,
    options: [Lv2OptionsOption; 4],
    map: Lv2UridMap,
    unmap: Lv2UridUnmap,
    state_map_path: Lv2StateMapPath,
    state_make_path: Lv2StateMakePath,
    state_free_path: Lv2StateFreePath,
    map_feature: Lv2Feature,
    unmap_feature: Lv2Feature,
    state_map_path_feature: Lv2Feature,
    state_make_path_feature: Lv2Feature,
    state_free_path_feature: Lv2Feature,
    bounded_block_length_feature: Lv2Feature,
    options_feature: Lv2Feature,
    store: UridStore,
    state_paths: StatePathStore,
}

/// Stable set of features handed to every LV2 plugin instance.
///
/// Owned via a raw `NonNull` (allocated from `Box::into_raw` and freed in
/// `Drop`) rather than `Box<FeatureData>` directly so self-referential raw
/// pointers stored inside `FeatureData` are never invalidated by `Box`
/// `noalias` retagging when `HostFeatures` is moved.
pub(crate) struct HostFeatures {
    data: NonNull<FeatureData>,
}

impl Drop for HostFeatures {
    fn drop(&mut self) {
        // SAFETY: `self.data` was allocated by `Box::into_raw` in `new()` and
        // is uniquely owned by `self` until `drop`.
        unsafe {
            drop(Box::from_raw(self.data.as_ptr()));
        }
    }
}

impl HostFeatures {
    fn data(&self) -> &FeatureData {
        // SAFETY: `self.data` is valid for the lifetime of `&self` and no
        // `&mut FeatureData` is ever created after `new()` finishes.
        unsafe { self.data.as_ref() }
    }
    pub(crate) fn new(max_block_frames: u32, sequence_size: u32) -> HostResult<Self> {
        let map_uri = CString::new(uri::LV2_URID_MAP)
            .map_err(|e| HostError::InitError(format!("Invalid URID map URI: {e}")))?;
        let unmap_uri = CString::new(uri::LV2_URID_UNMAP)
            .map_err(|e| HostError::InitError(format!("Invalid URID unmap URI: {e}")))?;
        let state_map_path_uri = CString::new(uri::LV2_STATE_MAP_PATH)
            .map_err(|e| HostError::InitError(format!("Invalid state mapPath URI: {e}")))?;
        let state_make_path_uri = CString::new(uri::LV2_STATE_MAKE_PATH)
            .map_err(|e| HostError::InitError(format!("Invalid state makePath URI: {e}")))?;
        let state_free_path_uri = CString::new(uri::LV2_STATE_FREE_PATH)
            .map_err(|e| HostError::InitError(format!("Invalid state freePath URI: {e}")))?;
        let bounded_block_length_uri = CString::new(uri::LV2_BUF_SIZE_BOUNDED_BLOCK_LENGTH)
            .map_err(|e| HostError::InitError(format!("Invalid bounded block length URI: {e}")))?;
        let options_uri = CString::new(uri::LV2_OPTIONS_FEATURE)
            .map_err(|e| HostError::InitError(format!("Invalid options URI: {e}")))?;

        let raw = Box::into_raw(Box::new(FeatureData {
            map_uri,
            unmap_uri,
            state_map_path_uri,
            state_make_path_uri,
            state_free_path_uri,
            bounded_block_length_uri,
            options_uri,
            max_block_value: 0,
            min_block_value: 0,
            sequence_size_value: 0,
            options: [Lv2OptionsOption::default(); 4],
            map: Lv2UridMap {
                handle: std::ptr::null_mut(),
                map: Some(map_uri_cb),
            },
            unmap: Lv2UridUnmap {
                handle: std::ptr::null_mut(),
                unmap: Some(unmap_uri_cb),
            },
            state_map_path: Lv2StateMapPath {
                handle: std::ptr::null_mut(),
                abstract_path: Some(state_map_abstract_path_cb),
                absolute_path: Some(state_map_absolute_path_cb),
            },
            state_make_path: Lv2StateMakePath {
                handle: std::ptr::null_mut(),
                path: Some(state_make_path_cb),
            },
            state_free_path: Lv2StateFreePath {
                handle: std::ptr::null_mut(),
                free_path: Some(state_free_path_cb),
            },
            map_feature: Lv2Feature {
                uri: std::ptr::null(),
                data: std::ptr::null_mut(),
            },
            unmap_feature: Lv2Feature {
                uri: std::ptr::null(),
                data: std::ptr::null_mut(),
            },
            state_map_path_feature: Lv2Feature {
                uri: std::ptr::null(),
                data: std::ptr::null_mut(),
            },
            state_make_path_feature: Lv2Feature {
                uri: std::ptr::null(),
                data: std::ptr::null_mut(),
            },
            state_free_path_feature: Lv2Feature {
                uri: std::ptr::null(),
                data: std::ptr::null_mut(),
            },
            bounded_block_length_feature: Lv2Feature {
                uri: std::ptr::null(),
                data: std::ptr::null_mut(),
            },
            options_feature: Lv2Feature {
                uri: std::ptr::null(),
                data: std::ptr::null_mut(),
            },
            store: UridStore::new(),
            state_paths: StatePathStore::new(),
        }));
        // Wrap immediately so any early `?` error below still frees `raw`.
        let features = Self {
            data: NonNull::new(raw)
                .ok_or_else(|| HostError::InitError("Box::into_raw returned NULL".into()))?,
        };

        // SAFETY: `raw` is uniquely owned and not yet exposed to any plugin.
        // We derive all self-referential pointers from `raw` via `addr_of!`
        // without ever moving a `Box<FeatureData>` afterwards.
        unsafe {
            let store_handle = std::ptr::addr_of!((*raw).store) as *mut c_void;
            (*raw).map.handle = store_handle;
            (*raw).unmap.handle = store_handle;

            let state_path_handle = std::ptr::addr_of!((*raw).state_paths) as *mut c_void;
            (*raw).state_map_path.handle = state_path_handle;
            (*raw).state_make_path.handle = state_path_handle;
            (*raw).state_free_path.handle = state_path_handle;

            (*raw).map_feature = Lv2Feature {
                uri: (*raw).map_uri.as_ptr(),
                data: std::ptr::addr_of!((*raw).map) as *mut c_void,
            };
            (*raw).unmap_feature = Lv2Feature {
                uri: (*raw).unmap_uri.as_ptr(),
                data: std::ptr::addr_of!((*raw).unmap) as *mut c_void,
            };
            (*raw).state_map_path_feature = Lv2Feature {
                uri: (*raw).state_map_path_uri.as_ptr(),
                data: std::ptr::addr_of!((*raw).state_map_path) as *mut c_void,
            };
            (*raw).state_make_path_feature = Lv2Feature {
                uri: (*raw).state_make_path_uri.as_ptr(),
                data: std::ptr::addr_of!((*raw).state_make_path) as *mut c_void,
            };
            (*raw).state_free_path_feature = Lv2Feature {
                uri: (*raw).state_free_path_uri.as_ptr(),
                data: std::ptr::addr_of!((*raw).state_free_path) as *mut c_void,
            };

            let atom_int = (*raw).store.map(uri::LV2_ATOM_INT)?;
            let max_block_length = (*raw).store.map(uri::LV2_BUF_SIZE_MAX_BLOCK_LENGTH)?;
            let min_block_length = (*raw).store.map(uri::LV2_BUF_SIZE_MIN_BLOCK_LENGTH)?;
            let sequence_size_key = (*raw).store.map(uri::LV2_BUF_SIZE_SEQUENCE_SIZE)?;
            (*raw).max_block_value = max_block_frames.min(i32::MAX as u32) as i32;
            // The host accepts any positive block length up to the advertised
            // maximum, so the lower bound is one frame.
            (*raw).min_block_value = 1;
            (*raw).sequence_size_value = sequence_size.min(i32::MAX as u32) as i32;
            (*raw).options[0] = Lv2OptionsOption {
                context: LV2_OPTIONS_INSTANCE,
                subject: 0,
                key: min_block_length,
                size: std::mem::size_of::<i32>() as u32,
                type_: atom_int,
                value: std::ptr::addr_of!((*raw).min_block_value).cast::<c_void>(),
            };
            (*raw).options[1] = Lv2OptionsOption {
                context: LV2_OPTIONS_INSTANCE,
                subject: 0,
                key: max_block_length,
                size: std::mem::size_of::<i32>() as u32,
                type_: atom_int,
                value: std::ptr::addr_of!((*raw).max_block_value).cast::<c_void>(),
            };
            (*raw).options[2] = Lv2OptionsOption {
                context: LV2_OPTIONS_INSTANCE,
                subject: 0,
                key: sequence_size_key,
                size: std::mem::size_of::<i32>() as u32,
                type_: atom_int,
                value: std::ptr::addr_of!((*raw).sequence_size_value).cast::<c_void>(),
            };
            (*raw).options_feature = Lv2Feature {
                uri: (*raw).options_uri.as_ptr(),
                data: std::ptr::addr_of!((*raw).options) as *mut c_void,
            };
            (*raw).bounded_block_length_feature = Lv2Feature {
                uri: (*raw).bounded_block_length_uri.as_ptr(),
                data: std::ptr::null_mut(),
            };
        }

        Ok(features)
    }

    /// Null-terminated `LV2_Feature` array for `lilv_plugin_instantiate`.
    pub(crate) fn as_feature_array(&self) -> [*const Lv2Feature; 8] {
        let data = self.data();
        [
            &data.map_feature as *const Lv2Feature,
            &data.unmap_feature as *const Lv2Feature,
            &data.state_map_path_feature as *const Lv2Feature,
            &data.state_make_path_feature as *const Lv2Feature,
            &data.state_free_path_feature as *const Lv2Feature,
            &data.bounded_block_length_feature as *const Lv2Feature,
            &data.options_feature as *const Lv2Feature,
            std::ptr::null(),
        ]
    }

    /// Map a URI to the URID used for this instance's state properties.
    pub(crate) fn urid_map(&self, uri: &str) -> HostResult<Lv2Urid> {
        self.data().store.map(uri)
    }

    /// Resolve a URID stored by the plugin back to its URI.
    pub(crate) fn urid_unmap(&self, urid: Lv2Urid) -> Option<String> {
        self.data().store.unmap(urid)
    }

    /// Root of the private directory used for state files created by
    /// `state#makePath`. The directory is created lazily by `makePath`.
    pub(crate) fn state_root(&self) -> Option<PathBuf> {
        self.data().state_paths.root_path()
    }

    /// Clear and recreate the state directory before restoring a state blob.
    pub(crate) fn reset_state_root(&self) -> Option<PathBuf> {
        self.data().state_paths.reset()
    }

    /// Convert an absolute path inside the state directory to a portable
    /// relative path. Paths outside the directory are left unchanged.
    pub(crate) fn abstract_state_path(&self, path: &Path) -> Option<String> {
        self.data().state_paths.abstract_path(path)
    }

    /// Resolve an abstract state path against this instance's state directory.
    pub(crate) fn absolute_state_path(&self, path: &Path) -> Option<PathBuf> {
        self.data().state_paths.absolute_path(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urid_map_and_unmap_round_trip() -> HostResult<()> {
        let features = HostFeatures::new(512, 32 * 1024)?;
        let map = features
            .data()
            .map
            .map
            .ok_or_else(|| HostError::InitError("missing URID map callback".into()))?;
        let unmap = features
            .data()
            .unmap
            .unmap
            .ok_or_else(|| HostError::InitError("missing URID unmap callback".into()))?;

        let uri = CString::new("http://hph.example.org/lv2/urid#test")
            .map_err(|e| HostError::InitError(format!("Invalid test URI: {e}")))?;
        let urid = unsafe { map(features.data().map.handle, uri.as_ptr()) };
        assert_ne!(0, urid);
        assert_eq!(urid, unsafe {
            map(features.data().map.handle, uri.as_ptr())
        });

        let mapped = unsafe { unmap(features.data().unmap.handle, urid) };
        assert!(!mapped.is_null());
        assert_eq!(unsafe { CStr::from_ptr(mapped) }, uri.as_c_str());
        assert!(unsafe { unmap(features.data().unmap.handle, urid.wrapping_add(1000)) }.is_null());

        Ok(())
    }

    #[test]
    fn feature_array_is_null_terminated() -> HostResult<()> {
        let features = HostFeatures::new(512, 32 * 1024)?;
        let array = features.as_feature_array();
        assert_eq!(array.len(), 8);
        for feature in &array[..7] {
            assert!(!feature.is_null());
        }
        assert!(array[7].is_null());
        Ok(())
    }

    #[test]
    fn options_feature_reports_min_block_length() -> HostResult<()> {
        let features = HostFeatures::new(1024, 64 * 1024)?;
        let option = &features.data().options[0];
        assert_eq!(option.context, LV2_OPTIONS_INSTANCE);
        assert_eq!(option.subject, 0);
        assert_eq!(option.size, std::mem::size_of::<i32>() as u32);
        assert_eq!(
            option.key,
            features
                .data()
                .store
                .map(uri::LV2_BUF_SIZE_MIN_BLOCK_LENGTH)?
        );
        assert_eq!(option.type_, features.data().store.map(uri::LV2_ATOM_INT)?);
        assert_eq!(unsafe { *(option.value as *const i32) }, 1);
        Ok(())
    }

    #[test]
    fn options_feature_reports_max_block_length() -> HostResult<()> {
        let features = HostFeatures::new(1024, 64 * 1024)?;
        let option = &features.data().options[1];
        assert_eq!(option.context, LV2_OPTIONS_INSTANCE);
        assert_eq!(option.subject, 0);
        assert_eq!(option.size, std::mem::size_of::<i32>() as u32);
        assert_eq!(
            option.key,
            features
                .data()
                .store
                .map(uri::LV2_BUF_SIZE_MAX_BLOCK_LENGTH)?
        );
        assert_eq!(option.type_, features.data().store.map(uri::LV2_ATOM_INT)?);
        assert_eq!(unsafe { *(option.value as *const i32) }, 1024);
        Ok(())
    }

    #[test]
    fn options_feature_reports_sequence_size() -> HostResult<()> {
        let features = HostFeatures::new(1024, 64 * 1024)?;
        let option = &features.data().options[2];
        assert_eq!(option.context, LV2_OPTIONS_INSTANCE);
        assert_eq!(option.subject, 0);
        assert_eq!(option.size, std::mem::size_of::<i32>() as u32);
        assert_eq!(
            option.key,
            features.data().store.map(uri::LV2_BUF_SIZE_SEQUENCE_SIZE)?
        );
        assert_eq!(option.type_, features.data().store.map(uri::LV2_ATOM_INT)?);
        assert_eq!(unsafe { *(option.value as *const i32) }, 64 * 1024);

        // The fourth entry continues to terminate the option array.
        let terminator = &features.data().options[3];
        assert_eq!(terminator.key, 0);
        assert!(terminator.value.is_null());
        Ok(())
    }

    #[test]
    fn feature_array_includes_options_and_bounded_block_length() -> HostResult<()> {
        let features = HostFeatures::new(512, 32 * 1024)?;
        let array = features.as_feature_array();
        let uris: Vec<&str> = array[..7]
            .iter()
            .map(|feature| unsafe { CStr::from_ptr((**feature).uri).to_str().unwrap_or_default() })
            .collect();
        assert!(uris.contains(&uri::LV2_OPTIONS_FEATURE));
        assert!(uris.contains(&uri::LV2_BUF_SIZE_BOUNDED_BLOCK_LENGTH));
        Ok(())
    }

    #[test]
    fn state_map_path_round_trips_absolute_paths_outside_namespace() -> HostResult<()> {
        let features = HostFeatures::new(512, 32 * 1024)?;
        let map_handle = features.data().state_map_path.handle;
        let abstract_path = features
            .data()
            .state_map_path
            .abstract_path
            .ok_or_else(|| HostError::InitError("missing state mapPath callback".into()))?;
        let absolute_path = features
            .data()
            .state_map_path
            .absolute_path
            .ok_or_else(|| HostError::InitError("missing state mapPath callback".into()))?;
        let free_handle = features.data().state_free_path.handle;
        let free_path = features
            .data()
            .state_free_path
            .free_path
            .ok_or_else(|| HostError::InitError("missing state freePath callback".into()))?;

        let original = std::env::temp_dir().join("hph-state-sample.wav");
        let original = CString::new(original.to_string_lossy().into_owned())
            .map_err(|e| HostError::InitError(format!("Invalid test path: {e}")))?;
        let mapped = unsafe { abstract_path(map_handle, original.as_ptr()) };
        assert!(!mapped.is_null());
        assert_eq!(unsafe { CStr::from_ptr(mapped) }, original.as_c_str());

        let restored = unsafe { absolute_path(map_handle, mapped) };
        assert!(!restored.is_null());
        assert_eq!(unsafe { CStr::from_ptr(restored) }, original.as_c_str());

        unsafe {
            free_path(free_handle, mapped);
            free_path(free_handle, restored);
        }
        Ok(())
    }

    #[test]
    fn state_map_path_makes_namespace_paths_relative() -> HostResult<()> {
        let features = HostFeatures::new(512, 32 * 1024)?;
        let map_handle = features.data().state_map_path.handle;
        let abstract_path = features
            .data()
            .state_map_path
            .abstract_path
            .ok_or_else(|| HostError::InitError("missing state mapPath callback".into()))?;
        let absolute_path = features
            .data()
            .state_map_path
            .absolute_path
            .ok_or_else(|| HostError::InitError("missing state mapPath callback".into()))?;
        let make_handle = features.data().state_make_path.handle;
        let make_path = features
            .data()
            .state_make_path
            .path
            .ok_or_else(|| HostError::InitError("missing state makePath callback".into()))?;
        let free_handle = features.data().state_free_path.handle;
        let free_path = features
            .data()
            .state_free_path
            .free_path
            .ok_or_else(|| HostError::InitError("missing state freePath callback".into()))?;

        let requested = CString::new("nested/file.bin")
            .map_err(|e| HostError::InitError(format!("Invalid test path: {e}")))?;
        let created_ptr = unsafe { make_path(make_handle, requested.as_ptr()) };
        assert!(!created_ptr.is_null());
        let created = unsafe { CStr::from_ptr(created_ptr) }
            .to_str()
            .map_err(|e| HostError::InitError(format!("Invalid created path: {e}")))?
            .to_owned();

        let mapped = unsafe { abstract_path(map_handle, created_ptr) };
        assert!(!mapped.is_null());
        assert_eq!(
            unsafe { CStr::from_ptr(mapped) }
                .to_str()
                .unwrap_or_default(),
            "nested/file.bin"
        );

        let restored = unsafe { absolute_path(map_handle, mapped) };
        assert!(!restored.is_null());
        assert_eq!(
            unsafe { CStr::from_ptr(restored) }
                .to_str()
                .unwrap_or_default(),
            created
        );

        unsafe {
            free_path(free_handle, created_ptr);
            free_path(free_handle, mapped);
            free_path(free_handle, restored);
        }
        Ok(())
    }

    #[test]
    fn state_map_absolute_path_rejects_escaping_relative_paths() -> HostResult<()> {
        let features = HostFeatures::new(512, 32 * 1024)?;
        let map_handle = features.data().state_map_path.handle;
        let absolute_path = features
            .data()
            .state_map_path
            .absolute_path
            .ok_or_else(|| HostError::InitError("missing state mapPath callback".into()))?;

        for requested in ["../escape", "nested/../../escape"] {
            let requested = CString::new(requested)
                .map_err(|e| HostError::InitError(format!("Invalid test path: {e}")))?;
            assert!(unsafe { absolute_path(map_handle, requested.as_ptr()) }.is_null());
        }
        Ok(())
    }

    #[test]
    fn state_make_path_creates_namespace_and_cleans_up() -> HostResult<()> {
        let features = HostFeatures::new(512, 32 * 1024)?;
        let make_handle = features.data().state_make_path.handle;
        let make_path = features
            .data()
            .state_make_path
            .path
            .ok_or_else(|| HostError::InitError("missing state makePath callback".into()))?;
        let free_handle = features.data().state_free_path.handle;
        let free_path = features
            .data()
            .state_free_path
            .free_path
            .ok_or_else(|| HostError::InitError("missing state freePath callback".into()))?;

        let requested = CString::new("file.bin")
            .map_err(|e| HostError::InitError(format!("Invalid test path: {e}")))?;
        let created_ptr = unsafe { make_path(make_handle, requested.as_ptr()) };
        assert!(!created_ptr.is_null());

        let created = unsafe { CStr::from_ptr(created_ptr) }
            .to_string_lossy()
            .into_owned();
        let created = PathBuf::from(created);
        assert!(created.is_absolute());
        assert!(created.ends_with("file.bin"));

        let root = created
            .parent()
            .ok_or_else(|| HostError::InitError("created path has no parent".into()))?
            .to_path_buf();
        assert!(root.is_dir());
        assert!(root.starts_with(std::env::temp_dir()));

        unsafe { free_path(free_handle, created_ptr) };
        drop(features);
        assert!(!root.exists());
        Ok(())
    }

    #[test]
    fn state_make_path_rejects_paths_outside_namespace() -> HostResult<()> {
        let features = HostFeatures::new(512, 32 * 1024)?;
        let make_handle = features.data().state_make_path.handle;
        let make_path = features
            .data()
            .state_make_path
            .path
            .ok_or_else(|| HostError::InitError("missing state makePath callback".into()))?;

        for requested in ["../escape", "/escape", "nested/../../escape"] {
            let requested = CString::new(requested)
                .map_err(|e| HostError::InitError(format!("Invalid test path: {e}")))?;
            assert!(unsafe { make_path(make_handle, requested.as_ptr()) }.is_null());
        }
        Ok(())
    }
}
