//! LV2 state save/restore.
//!
//! The LV2 state model is a set of key/value properties. A plugin calls the
//! host `store` callback during `save()` and the host `retrieve` callback
//! during `restore()`. hph wraps those properties in a small versioned blob so
//! URIs survive across processes and machines, and it carries files created
//! through `state#makePath` alongside the properties.
//!
//! Path properties (`atom#Path`) that point inside the per-instance state
//! directory are stored as portable relative paths and materialised under the
//! destination instance's own state directory on restore. Paths outside that
//! directory are rejected on save and restore, so a state blob can only refer
//! to files that travel with it. Aggregate property, path, and file budgets
//! bound the memory and disk consumed by an untrusted state blob.

use crate::features::HostFeatures;
use crate::uri;
use hph_core::{HostError, HostResult};
use hph_lv2_sys::{
    Lv2Handle, Lv2StateHandle, Lv2StateInterface, Lv2StateStatus, LV2_STATE_IS_POD,
    LV2_STATE_IS_PORTABLE,
};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::{Component, Path, PathBuf};

const MAGIC: &[u8; 4] = b"HPHL";
const VERSION: u32 = 1;
const STATE_FLAGS: u32 = LV2_STATE_IS_POD | LV2_STATE_IS_PORTABLE;

/// Aggregate and per-item limits applied to saved and restored state.
#[derive(Clone, Copy, Debug)]
struct StateLimits {
    /// Maximum size of one property value.
    max_value_bytes: usize,
    /// Maximum size of the encoded blob itself.
    max_blob_bytes: usize,
    /// Maximum aggregate size of property values and file data.
    max_total_bytes: usize,
    /// Maximum aggregate size of property keys/types and file paths.
    max_path_bytes: usize,
    /// Maximum size of one state file.
    max_file_bytes: usize,
    /// Maximum number of state files.
    max_files: usize,
    /// Maximum number of state properties.
    max_properties: usize,
}

const DEFAULT_STATE_LIMITS: StateLimits = StateLimits {
    max_value_bytes: 64 * 1024 * 1024,
    max_blob_bytes: 128 * 1024 * 1024,
    max_total_bytes: 128 * 1024 * 1024,
    max_path_bytes: 1024 * 1024,
    max_file_bytes: 64 * 1024 * 1024,
    max_files: 4096,
    max_properties: 4096,
};

/// Minimum encoded size of a property: four length/flags fields.
const MIN_PROPERTY_BYTES: usize = 16;
/// Minimum encoded size of a file: path length and data length.
const MIN_FILE_BYTES: usize = 8;

#[derive(Debug, Clone)]
struct StateProperty {
    key: String,
    type_uri: String,
    flags: u32,
    value: Vec<u8>,
}

#[derive(Debug, Clone)]
struct StateFile {
    relative_path: String,
    data: Vec<u8>,
}

#[derive(Debug, Clone)]
struct StateBlob {
    flags: u32,
    properties: Vec<StateProperty>,
    files: Vec<StateFile>,
}

impl StateBlob {
    fn encode(&self) -> HostResult<Vec<u8>> {
        self.encode_with_limits(&DEFAULT_STATE_LIMITS)
    }

    fn encode_with_limits(&self, limits: &StateLimits) -> HostResult<Vec<u8>> {
        self.validate(limits)?;

        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&self.flags.to_le_bytes());
        push_len(&mut out, self.properties.len())?;

        for property in &self.properties {
            push_string(&mut out, &property.key)?;
            push_string(&mut out, &property.type_uri)?;
            out.extend_from_slice(&property.flags.to_le_bytes());
            push_bytes(&mut out, &property.value)?;
        }

        push_len(&mut out, self.files.len())?;
        for file in &self.files {
            push_string(&mut out, &file.relative_path)?;
            push_bytes(&mut out, &file.data)?;
        }

        if out.len() > limits.max_blob_bytes {
            return Err(budget_error("encoded blob exceeds the host limit"));
        }
        Ok(out)
    }

    fn validate(&self, limits: &StateLimits) -> HostResult<()> {
        if self.properties.len() > limits.max_properties {
            return Err(budget_error("too many state properties"));
        }
        if self.files.len() > limits.max_files {
            return Err(budget_error("too many state files"));
        }

        let mut total_bytes = 0usize;
        let mut path_bytes = 0usize;
        for property in &self.properties {
            if property.value.len() > limits.max_value_bytes {
                return Err(budget_error("state property is too large"));
            }
            let name_bytes = property.key.len() + property.type_uri.len();
            charge(
                &mut path_bytes,
                name_bytes,
                limits.max_path_bytes,
                "property keys and types exceed the host limit",
            )?;
            charge(
                &mut total_bytes,
                property.value.len() + name_bytes,
                limits.max_total_bytes,
                "state payload exceeds the host limit",
            )?;
        }
        for file in &self.files {
            if file.data.len() > limits.max_file_bytes {
                return Err(budget_error("state file is too large"));
            }
            charge(
                &mut path_bytes,
                file.relative_path.len(),
                limits.max_path_bytes,
                "state file paths exceed the host limit",
            )?;
            charge(
                &mut total_bytes,
                file.data.len() + file.relative_path.len(),
                limits.max_total_bytes,
                "state payload exceeds the host limit",
            )?;
        }
        Ok(())
    }

    fn decode(data: &[u8]) -> HostResult<Self> {
        Self::decode_with_limits(data, &DEFAULT_STATE_LIMITS)
    }

    fn decode_with_limits(data: &[u8], limits: &StateLimits) -> HostResult<Self> {
        if data.len() > limits.max_blob_bytes {
            return Err(budget_error("encoded blob exceeds the host limit"));
        }

        let mut reader = Reader::new(data);
        let magic = reader
            .take(4)
            .ok_or_else(|| invalid_state("missing header"))?;
        if magic != MAGIC {
            return Err(invalid_state("invalid header"));
        }

        let version = reader
            .u32()
            .ok_or_else(|| invalid_state("missing version"))?;
        if version != VERSION {
            return Err(HostError::StateError(format!(
                "Unsupported LV2 state version {version}"
            )));
        }

        let flags = reader.u32().ok_or_else(|| invalid_state("missing flags"))?;

        let property_count = reader
            .u32()
            .ok_or_else(|| invalid_state("missing property count"))?
            as usize;
        if property_count > limits.max_properties {
            return Err(invalid_state("too many state properties"));
        }
        if property_count > reader.remaining() / MIN_PROPERTY_BYTES {
            return Err(invalid_state("invalid property count"));
        }

        let mut properties = Vec::with_capacity(property_count);
        let mut total_bytes = 0usize;
        let mut path_bytes = 0usize;
        for _ in 0..property_count {
            let key = reader
                .string()
                .ok_or_else(|| invalid_state("truncated property key"))?;
            let type_uri = reader
                .string()
                .ok_or_else(|| invalid_state("truncated property type"))?;
            let property_flags = reader
                .u32()
                .ok_or_else(|| invalid_state("truncated property flags"))?;
            let value = reader
                .bytes()
                .ok_or_else(|| invalid_state("truncated property value"))?;
            if value.len() > limits.max_value_bytes {
                return Err(invalid_state("state property is too large"));
            }
            let name_bytes = key.len() + type_uri.len();
            charge(
                &mut path_bytes,
                name_bytes,
                limits.max_path_bytes,
                "property keys and types exceed the host limit",
            )?;
            charge(
                &mut total_bytes,
                value.len() + name_bytes,
                limits.max_total_bytes,
                "state payload exceeds the host limit",
            )?;
            properties.push(StateProperty {
                key,
                type_uri,
                flags: property_flags,
                value,
            });
        }

        let file_count = reader
            .u32()
            .ok_or_else(|| invalid_state("missing file count"))? as usize;
        if file_count > limits.max_files {
            return Err(invalid_state("too many state files"));
        }
        if file_count > reader.remaining() / MIN_FILE_BYTES {
            return Err(invalid_state("invalid file count"));
        }

        let mut files = Vec::with_capacity(file_count);
        let mut seen = HashSet::with_capacity(file_count);
        for _ in 0..file_count {
            let relative_path = reader
                .string()
                .ok_or_else(|| invalid_state("truncated file path"))?;
            if safe_relative_path(&relative_path).is_none() {
                return Err(invalid_state("invalid file path"));
            }
            if !seen.insert(relative_path.clone()) {
                return Err(invalid_state("duplicate file path"));
            }
            let data = reader
                .bytes()
                .ok_or_else(|| invalid_state("truncated file data"))?;
            if data.len() > limits.max_file_bytes {
                return Err(invalid_state("state file is too large"));
            }
            charge(
                &mut path_bytes,
                relative_path.len(),
                limits.max_path_bytes,
                "state file paths exceed the host limit",
            )?;
            charge(
                &mut total_bytes,
                data.len() + relative_path.len(),
                limits.max_total_bytes,
                "state payload exceeds the host limit",
            )?;
            files.push(StateFile {
                relative_path,
                data,
            });
        }

        if reader.remaining() != 0 {
            return Err(invalid_state("trailing state data"));
        }

        Ok(Self {
            flags,
            properties,
            files,
        })
    }
}

fn invalid_state(message: &str) -> HostError {
    HostError::StateError(format!("Invalid LV2 state blob: {message}"))
}

fn budget_error(message: &str) -> HostError {
    HostError::StateError(format!("LV2 state exceeds the host limit: {message}"))
}

fn charge(total: &mut usize, amount: usize, limit: usize, message: &str) -> HostResult<()> {
    *total = total
        .checked_add(amount)
        .ok_or_else(|| budget_error(message))?;
    if *total > limit {
        return Err(budget_error(message));
    }
    Ok(())
}

fn push_len(out: &mut Vec<u8>, len: usize) -> HostResult<()> {
    let len = u32::try_from(len)
        .map_err(|_| HostError::StateError("LV2 state section is too large".into()))?;
    out.extend_from_slice(&len.to_le_bytes());
    Ok(())
}

fn push_string(out: &mut Vec<u8>, value: &str) -> HostResult<()> {
    push_bytes(out, value.as_bytes())
}

fn push_bytes(out: &mut Vec<u8>, value: &[u8]) -> HostResult<()> {
    push_len(out, value.len())?;
    out.extend_from_slice(value);
    Ok(())
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(len)?;
        if end > self.data.len() {
            return None;
        }
        let out = &self.data[self.pos..end];
        self.pos = end;
        Some(out)
    }

    fn u32(&mut self) -> Option<u32> {
        let bytes = self.take(4)?;
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn string(&mut self) -> Option<String> {
        let len = self.u32()? as usize;
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec()).ok()
    }

    fn bytes(&mut self) -> Option<Vec<u8>> {
        let len = self.u32()? as usize;
        Some(self.take(len)?.to_vec())
    }
}

struct SaveContext {
    features: *const HostFeatures,
    properties: Vec<StateProperty>,
    total_bytes: usize,
    path_bytes: usize,
    failed: Option<String>,
}

unsafe extern "C" fn store_cb(
    handle: Lv2StateHandle,
    key: u32,
    value: *const c_void,
    size: usize,
    type_: u32,
    flags: u32,
) -> u32 {
    if handle.is_null() {
        return Lv2StateStatus::ErrUnknown as u32;
    }
    let context = unsafe { &mut *(handle as *mut SaveContext) };
    let features = unsafe { &*context.features };
    let limits = &DEFAULT_STATE_LIMITS;

    if size > limits.max_value_bytes {
        context.failed = Some("LV2 state property exceeds the host size limit".into());
        return Lv2StateStatus::ErrNoSpace as u32;
    }
    if size != 0 && value.is_null() {
        context.failed = Some("LV2 state property has a null value pointer".into());
        return Lv2StateStatus::ErrUnknown as u32;
    }

    let Some(key) = features.urid_unmap(key) else {
        context.failed = Some(format!("LV2 state key URID {key} is not mapped"));
        return Lv2StateStatus::ErrUnknown as u32;
    };
    let Some(type_uri) = features.urid_unmap(type_) else {
        context.failed = Some(format!("LV2 state type URID {type_} is not mapped"));
        return Lv2StateStatus::ErrUnknown as u32;
    };

    let existing_idx = context
        .properties
        .iter()
        .position(|property| property.key == key);
    if existing_idx.is_none() && context.properties.len() >= limits.max_properties {
        context.failed = Some("LV2 state has too many properties".into());
        return Lv2StateStatus::ErrNoSpace as u32;
    }

    let (old_name_bytes, old_total_bytes) = existing_idx
        .map(|idx| {
            let old = &context.properties[idx];
            let old_name = old.key.len() + old.type_uri.len();
            (old_name, old.value.len() + old_name)
        })
        .unwrap_or((0, 0));

    let name_bytes = key.len() + type_uri.len();
    let Some(path_bytes) = context
        .path_bytes
        .saturating_sub(old_name_bytes)
        .checked_add(name_bytes)
    else {
        context.failed = Some("LV2 state property paths exceed the host limit".into());
        return Lv2StateStatus::ErrNoSpace as u32;
    };
    if path_bytes > limits.max_path_bytes {
        context.failed = Some("LV2 state property paths exceed the host limit".into());
        return Lv2StateStatus::ErrNoSpace as u32;
    }
    let Some(total_bytes) = context
        .total_bytes
        .saturating_sub(old_total_bytes)
        .checked_add(size)
        .and_then(|total| total.checked_add(name_bytes))
    else {
        context.failed = Some("LV2 state properties exceed the host limit".into());
        return Lv2StateStatus::ErrNoSpace as u32;
    };
    if total_bytes > limits.max_total_bytes {
        context.failed = Some("LV2 state properties exceed the host limit".into());
        return Lv2StateStatus::ErrNoSpace as u32;
    }
    context.path_bytes = path_bytes;
    context.total_bytes = total_bytes;

    let value = if size == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(value as *const u8, size) }.to_vec()
    };

    let property = StateProperty {
        key,
        type_uri,
        flags,
        value,
    };
    if let Some(idx) = existing_idx {
        context.properties[idx] = property;
    } else {
        context.properties.push(property);
    }
    Lv2StateStatus::Success as u32
}

struct RetrieveEntry {
    value: Vec<u8>,
    type_urid: u32,
    flags: u32,
}

struct RestoreContext {
    entries: HashMap<u32, RetrieveEntry>,
    failed: Option<String>,
}

unsafe extern "C" fn retrieve_cb(
    handle: Lv2StateHandle,
    key: u32,
    size: *mut usize,
    type_: *mut u32,
    flags: *mut u32,
) -> *const c_void {
    if handle.is_null() {
        return std::ptr::null();
    }
    let context = unsafe { &mut *(handle as *mut RestoreContext) };

    // Per `lv2/state/state.h`, `type` and `flags` (and defensively `size`)
    // are optional output pointers and may be NULL.
    match context.entries.get(&key) {
        Some(entry) => {
            unsafe {
                if !size.is_null() {
                    *size = entry.value.len();
                }
                if !type_.is_null() {
                    *type_ = entry.type_urid;
                }
                if !flags.is_null() {
                    *flags = entry.flags;
                }
            }
            entry.value.as_ptr() as *const c_void
        }
        None => {
            unsafe {
                if !size.is_null() {
                    *size = 0;
                }
                if !type_.is_null() {
                    *type_ = 0;
                }
                if !flags.is_null() {
                    *flags = 0;
                }
            }
            std::ptr::null()
        }
    }
}

/// Save the plugin's LV2 state into a portable hph blob.
pub(crate) fn save(
    interface: &Lv2StateInterface,
    handle: Lv2Handle,
    features: &HostFeatures,
) -> HostResult<Vec<u8>> {
    let save = interface
        .save
        .ok_or_else(|| HostError::StateError("LV2 state save callback is missing".into()))?;

    let mut context = SaveContext {
        features,
        properties: Vec::new(),
        total_bytes: 0,
        path_bytes: 0,
        failed: None,
    };
    let feature_array = features.as_feature_array();
    let status = unsafe {
        save(
            handle,
            store_cb,
            (&mut context as *mut SaveContext).cast(),
            STATE_FLAGS,
            feature_array.as_ptr(),
        )
    };

    if let Some(error) = context.failed {
        return Err(HostError::StateError(error));
    }
    if status != Lv2StateStatus::Success as u32 {
        return Err(status_error(status));
    }

    let files = match features.state_root() {
        Some(root) => collect_files(&root)?,
        None => Vec::new(),
    };

    for property in &mut context.properties {
        if property.type_uri == uri::LV2_ATOM_PATH {
            property.value = portable_path_value(features, &property.value)?;
        }
    }

    StateBlob {
        flags: STATE_FLAGS,
        properties: context.properties,
        files,
    }
    .encode()
}

/// Restore a state blob previously produced by [`save`].
pub(crate) fn restore(
    interface: &Lv2StateInterface,
    handle: Lv2Handle,
    features: &HostFeatures,
    data: &[u8],
) -> HostResult<()> {
    let restore = interface
        .restore
        .ok_or_else(|| HostError::StateError("LV2 state restore callback is missing".into()))?;
    let blob = StateBlob::decode(data)?;

    let root = features.reset_state_root().ok_or_else(|| {
        HostError::StateError("Cannot prepare the LV2 state directory for restore".into())
    })?;
    let written = materialize_files(&root, &blob.files)?;

    let mut entries = HashMap::with_capacity(blob.properties.len());
    for property in blob.properties {
        let key = features.urid_map(&property.key)?;
        let type_urid = features.urid_map(&property.type_uri)?;
        let value = if property.type_uri == uri::LV2_ATOM_PATH {
            restore_path_value(features, &property.value, &written)?
        } else {
            property.value
        };
        if entries
            .insert(
                key,
                RetrieveEntry {
                    value,
                    type_urid,
                    flags: property.flags,
                },
            )
            .is_some()
        {
            return Err(invalid_state("duplicate property key"));
        }
    }

    let mut context = RestoreContext {
        entries,
        failed: None,
    };
    let feature_array = features.as_feature_array();
    let status = unsafe {
        restore(
            handle,
            retrieve_cb,
            (&mut context as *mut RestoreContext).cast(),
            STATE_FLAGS,
            feature_array.as_ptr(),
        )
    };

    if let Some(error) = context.failed {
        return Err(HostError::StateError(error));
    }
    if status != Lv2StateStatus::Success as u32 {
        return Err(status_error(status));
    }
    Ok(())
}

fn status_error(status: u32) -> HostError {
    match Lv2StateStatus::from_raw(status) {
        Some(known) => HostError::StateError(format!("LV2 state callback failed: {known:?}")),
        None => HostError::StateError(format!(
            "LV2 state callback failed with unknown status code {status}"
        )),
    }
}

fn collect_files(root: &Path) -> HostResult<Vec<StateFile>> {
    let limits = &DEFAULT_STATE_LIMITS;
    let mut total_bytes = 0usize;
    let mut path_bytes = 0usize;
    let mut files = Vec::new();
    if !root.exists() {
        return Ok(files);
    }

    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|error| {
            HostError::StateError(format!(
                "Cannot read LV2 state directory '{}': {error}",
                dir.display()
            ))
        })?;

        for entry in entries {
            let entry = entry.map_err(|error| {
                HostError::StateError(format!("Cannot read LV2 state directory entry: {error}"))
            })?;
            let path = entry.path();
            let file_type = entry.file_type().map_err(|error| {
                HostError::StateError(format!(
                    "Cannot inspect LV2 state file '{}': {error}",
                    path.display()
                ))
            })?;

            if file_type.is_dir() {
                stack.push(path);
                continue;
            }
            if !file_type.is_file() {
                continue;
            }

            let relative_path = relative_string(root, &path).ok_or_else(|| {
                HostError::StateError(format!(
                    "Cannot map LV2 state file '{}' to a portable path",
                    path.display()
                ))
            })?;
            if files.len() >= limits.max_files {
                return Err(HostError::StateError(
                    "LV2 state contains too many files".into(),
                ));
            }
            charge(
                &mut path_bytes,
                relative_path.len(),
                limits.max_path_bytes,
                "state file paths exceed the host limit",
            )?;
            let metadata = entry.metadata().map_err(|error| {
                HostError::StateError(format!(
                    "Cannot inspect LV2 state file '{}': {error}",
                    path.display()
                ))
            })?;
            if metadata.len() > limits.max_file_bytes as u64 {
                return Err(HostError::StateError(format!(
                    "LV2 state file '{}' exceeds the host size limit",
                    path.display()
                )));
            }
            let data = std::fs::read(&path).map_err(|error| {
                HostError::StateError(format!(
                    "Cannot read LV2 state file '{}': {error}",
                    path.display()
                ))
            })?;
            if data.len() > limits.max_file_bytes {
                return Err(HostError::StateError(format!(
                    "LV2 state file '{}' exceeds the host size limit",
                    path.display()
                )));
            }
            charge(
                &mut total_bytes,
                data.len() + relative_path.len(),
                limits.max_total_bytes,
                "state payload exceeds the host limit",
            )?;
            files.push(StateFile {
                relative_path,
                data,
            });
        }
    }

    files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    Ok(files)
}

fn relative_string(root: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?;
    let mut segments = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(segment) => segments.push(segment.to_str()?),
            _ => return None,
        }
    }
    if segments.is_empty() {
        None
    } else {
        Some(segments.join("/"))
    }
}

fn materialize_files(root: &Path, files: &[StateFile]) -> HostResult<HashSet<PathBuf>> {
    let mut written = HashSet::with_capacity(files.len());
    for file in files {
        let relative = safe_relative_path(&file.relative_path)
            .ok_or_else(|| invalid_state("invalid file path"))?;
        if !written.insert(relative.clone()) {
            return Err(invalid_state("duplicate file path"));
        }

        let path = root.join(&relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                HostError::StateError(format!(
                    "Cannot create LV2 state directory '{}': {error}",
                    parent.display()
                ))
            })?;
        }
        std::fs::write(&path, &file.data).map_err(|error| {
            HostError::StateError(format!(
                "Cannot restore LV2 state file '{}': {error}",
                path.display()
            ))
        })?;
    }
    Ok(written)
}

fn safe_relative_path(value: &str) -> Option<PathBuf> {
    if value.is_empty() {
        return None;
    }
    let path = Path::new(value);
    if path.is_absolute() {
        return None;
    }

    let mut relative = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(segment) => relative.push(segment),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if relative.as_os_str().is_empty() {
        None
    } else {
        Some(relative)
    }
}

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

fn nul_terminated(value: &str) -> Vec<u8> {
    let mut out = value.as_bytes().to_vec();
    out.push(0);
    out
}

fn portable_path_value(features: &HostFeatures, value: &[u8]) -> HostResult<Vec<u8>> {
    let value = path_string(value).ok_or_else(|| {
        HostError::StateError("LV2 state path property is empty or not valid UTF-8".into())
    })?;
    let path = Path::new(value);
    if !path.is_absolute() {
        safe_relative_path(value).ok_or_else(|| {
            HostError::StateError("LV2 state path property escapes the state directory".into())
        })?;
        return Ok(nul_terminated(value));
    }

    let abstract_path = features.abstract_state_path(path).ok_or_else(|| {
        HostError::StateError(
            "LV2 state path property points outside the instance state directory".into(),
        )
    })?;
    Ok(nul_terminated(&abstract_path))
}

fn restore_path_value(
    features: &HostFeatures,
    value: &[u8],
    written: &HashSet<PathBuf>,
) -> HostResult<Vec<u8>> {
    let value = path_string(value)
        .ok_or_else(|| invalid_state("state path property is empty or not valid UTF-8"))?;
    if Path::new(value).is_absolute() {
        return Err(invalid_state(
            "state path property is absolute; only paths inside the state directory are portable",
        ));
    }

    let relative = safe_relative_path(value)
        .ok_or_else(|| invalid_state("state path property escapes the state directory"))?;
    if !written.contains(&relative) {
        return Err(invalid_state(
            "state path property references a file that is not part of the state",
        ));
    }
    let absolute = features
        .absolute_state_path(&relative)
        .ok_or_else(|| invalid_state("cannot resolve the state path property"))?;
    let absolute = absolute
        .to_str()
        .ok_or_else(|| invalid_state("state path property is not valid UTF-8"))?;
    Ok(nul_terminated(absolute))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hph_lv2_sys::{
        Lv2Feature, Lv2StateFreePath, Lv2StateMakePath, Lv2StateMapPath, Lv2StateRetrieveFn,
        Lv2StateStoreFn, Lv2UridMap,
    };
    use std::ffi::{c_char, CStr, CString};

    const KEY_URI: &str = "http://hph.example.org/lv2/state#key";
    const TYPE_URI: &str = "http://hph.example.org/lv2/state#type";
    const FILE_KEY_URI: &str = "http://hph.example.org/lv2/state#file";

    unsafe fn feature_data(features: *const *const Lv2Feature, uri: &str) -> Option<*mut c_void> {
        if features.is_null() {
            return None;
        }
        let mut index = 0usize;
        loop {
            let feature = unsafe { *features.add(index) };
            if feature.is_null() {
                return None;
            }
            let feature_uri = unsafe { (*feature).uri };
            if feature_uri.is_null() {
                return None;
            }
            let feature_uri = unsafe { CStr::from_ptr(feature_uri) }.to_str().ok()?;
            if feature_uri == uri {
                return Some(unsafe { (*feature).data });
            }
            index += 1;
        }
    }

    unsafe fn map_uri(features: *const *const Lv2Feature, uri: &str) -> Option<u32> {
        let data = unsafe { feature_data(features, uri::LV2_URID_MAP) }?;
        let map = unsafe { &*(data as *const Lv2UridMap) };
        let map_fn = map.map?;
        let uri = CString::new(uri).ok()?;
        Some(unsafe { map_fn(map.handle, uri.as_ptr()) })
    }

    unsafe extern "C" fn save_value(
        _instance: Lv2Handle,
        store: Lv2StateStoreFn,
        handle: Lv2StateHandle,
        _flags: u32,
        features: *const *const Lv2Feature,
    ) -> u32 {
        let Some(key) = (unsafe { map_uri(features, KEY_URI) }) else {
            return Lv2StateStatus::ErrNoFeature as u32;
        };
        let Some(type_) = (unsafe { map_uri(features, TYPE_URI) }) else {
            return Lv2StateStatus::ErrNoFeature as u32;
        };
        let value = b"hello\0";
        unsafe {
            store(
                handle,
                key,
                value.as_ptr() as *const c_void,
                value.len(),
                type_,
                0,
            )
        }
    }

    unsafe extern "C" fn save_file(
        _instance: Lv2Handle,
        store: Lv2StateStoreFn,
        handle: Lv2StateHandle,
        _flags: u32,
        features: *const *const Lv2Feature,
    ) -> u32 {
        let Some(key) = (unsafe { map_uri(features, FILE_KEY_URI) }) else {
            return Lv2StateStatus::ErrNoFeature as u32;
        };
        let Some(path_type) = (unsafe { map_uri(features, uri::LV2_ATOM_PATH) }) else {
            return Lv2StateStatus::ErrNoFeature as u32;
        };
        let Some(make_data) = (unsafe { feature_data(features, uri::LV2_STATE_MAKE_PATH) }) else {
            return Lv2StateStatus::ErrNoFeature as u32;
        };
        let Some(map_data) = (unsafe { feature_data(features, uri::LV2_STATE_MAP_PATH) }) else {
            return Lv2StateStatus::ErrNoFeature as u32;
        };

        let make = unsafe { &*(make_data as *const Lv2StateMakePath) };
        let Some(make_fn) = make.path else {
            return Lv2StateStatus::ErrNoFeature as u32;
        };
        let map = unsafe { &*(map_data as *const Lv2StateMapPath) };
        let Some(abstract_fn) = map.abstract_path else {
            return Lv2StateStatus::ErrNoFeature as u32;
        };

        let Ok(requested) = CString::new("note.txt") else {
            return Lv2StateStatus::ErrUnknown as u32;
        };
        let absolute = unsafe { make_fn(make.handle, requested.as_ptr()) };
        if absolute.is_null() {
            return Lv2StateStatus::ErrUnknown as u32;
        }
        let absolute_path = unsafe { CStr::from_ptr(absolute) }
            .to_string_lossy()
            .into_owned();
        if std::fs::write(&absolute_path, b"file-data").is_err() {
            unsafe { free_path(features, absolute) };
            return Lv2StateStatus::ErrUnknown as u32;
        }

        let abstract_ptr = unsafe { abstract_fn(map.handle, absolute) };
        if abstract_ptr.is_null() {
            unsafe { free_path(features, absolute) };
            return Lv2StateStatus::ErrUnknown as u32;
        }
        let abstract_value = unsafe { CStr::from_ptr(abstract_ptr) }.to_bytes_with_nul();
        let status = unsafe {
            store(
                handle,
                key,
                abstract_value.as_ptr() as *const c_void,
                abstract_value.len(),
                path_type,
                0,
            )
        };

        unsafe {
            free_path(features, abstract_ptr);
            free_path(features, absolute);
        }
        status
    }

    unsafe fn free_path(features: *const *const Lv2Feature, path: *mut c_char) {
        let Some(data) = (unsafe { feature_data(features, uri::LV2_STATE_FREE_PATH) }) else {
            return;
        };
        let free = unsafe { &*(data as *const Lv2StateFreePath) };
        if let Some(free_fn) = free.free_path {
            unsafe { free_fn(free.handle, path) };
        }
    }

    unsafe extern "C" fn save_absolute_path(
        _instance: Lv2Handle,
        store: Lv2StateStoreFn,
        handle: Lv2StateHandle,
        _flags: u32,
        features: *const *const Lv2Feature,
    ) -> u32 {
        let Some(key) = (unsafe { map_uri(features, FILE_KEY_URI) }) else {
            return Lv2StateStatus::ErrNoFeature as u32;
        };
        let Some(path_type) = (unsafe { map_uri(features, uri::LV2_ATOM_PATH) }) else {
            return Lv2StateStatus::ErrNoFeature as u32;
        };

        let outside = std::env::temp_dir().join("hph-outside-state-file");
        let value = nul_terminated(&outside.to_string_lossy());
        unsafe {
            store(
                handle,
                key,
                value.as_ptr() as *const c_void,
                value.len(),
                path_type,
                0,
            )
        }
    }

    #[derive(Default)]
    struct RestoreProbe {
        value: Vec<u8>,
        path: Option<PathBuf>,
        file: Option<Vec<u8>>,
    }

    unsafe extern "C" fn restore_probe(
        instance: Lv2Handle,
        retrieve: Lv2StateRetrieveFn,
        handle: Lv2StateHandle,
        _flags: u32,
        features: *const *const Lv2Feature,
    ) -> u32 {
        if instance.is_null() {
            return Lv2StateStatus::ErrUnknown as u32;
        }
        let probe = unsafe { &mut *(instance as *mut RestoreProbe) };

        let Some(key) = (unsafe { map_uri(features, KEY_URI) }) else {
            return Lv2StateStatus::ErrNoFeature as u32;
        };
        let mut size = 0usize;
        let mut type_ = 0u32;
        let mut flags = 0u32;
        let value = unsafe { retrieve(handle, key, &mut size, &mut type_, &mut flags) };
        if !value.is_null() && size > 0 {
            probe.value = unsafe { std::slice::from_raw_parts(value as *const u8, size) }.to_vec();
        }

        let Some(file_key) = (unsafe { map_uri(features, FILE_KEY_URI) }) else {
            return Lv2StateStatus::ErrNoFeature as u32;
        };
        let mut file_size = 0usize;
        let mut file_type = 0u32;
        let mut file_flags = 0u32;
        let file = unsafe {
            retrieve(
                handle,
                file_key,
                &mut file_size,
                &mut file_type,
                &mut file_flags,
            )
        };
        if !file.is_null() && file_size > 0 {
            let bytes = unsafe { std::slice::from_raw_parts(file as *const u8, file_size) };
            if let Some(value) = path_string(bytes) {
                let path = PathBuf::from(value);
                probe.file = std::fs::read(&path).ok();
                probe.path = Some(path);
            }
        }

        Lv2StateStatus::Success as u32
    }

    unsafe extern "C" fn restore_with_null_out_ptrs(
        instance: Lv2Handle,
        retrieve: Lv2StateRetrieveFn,
        handle: Lv2StateHandle,
        _flags: u32,
        features: *const *const Lv2Feature,
    ) -> u32 {
        if instance.is_null() {
            return Lv2StateStatus::ErrUnknown as u32;
        }
        let probe = unsafe { &mut *(instance as *mut RestoreProbe) };
        let Some(key) = (unsafe { map_uri(features, KEY_URI) }) else {
            return Lv2StateStatus::ErrNoFeature as u32;
        };
        let mut size = 0usize;
        let value = unsafe {
            retrieve(
                handle,
                key,
                &mut size,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if !value.is_null() && size > 0 {
            probe.value = unsafe { std::slice::from_raw_parts(value as *const u8, size) }.to_vec();
        }
        Lv2StateStatus::Success as u32
    }

    unsafe extern "C" fn restore_unknown_status(
        _instance: Lv2Handle,
        _retrieve: Lv2StateRetrieveFn,
        _handle: Lv2StateHandle,
        _flags: u32,
        _features: *const *const Lv2Feature,
    ) -> u32 {
        0xDEAD_BEEF
    }

    #[test]
    fn restore_allows_null_type_and_flags_in_retrieve() -> HostResult<()> {
        let save_features = HostFeatures::new(512, 32 * 1024)?;
        let save_iface = Lv2StateInterface {
            save: Some(save_value),
            restore: None,
        };
        let blob = save(&save_iface, std::ptr::null_mut(), &save_features)?;

        let restore_features = HostFeatures::new(512, 32 * 1024)?;
        let restore_iface = Lv2StateInterface {
            save: None,
            restore: Some(restore_with_null_out_ptrs),
        };
        let mut probe = RestoreProbe::default();
        restore(
            &restore_iface,
            (&mut probe as *mut RestoreProbe).cast(),
            &restore_features,
            &blob,
        )?;
        assert_eq!(probe.value, b"hello\0");
        Ok(())
    }

    #[test]
    fn restore_handles_unknown_status_code_without_ub() -> HostResult<()> {
        let save_features = HostFeatures::new(512, 32 * 1024)?;
        let save_iface = Lv2StateInterface {
            save: Some(save_value),
            restore: None,
        };
        let blob = save(&save_iface, std::ptr::null_mut(), &save_features)?;

        let restore_features = HostFeatures::new(512, 32 * 1024)?;
        let restore_iface = Lv2StateInterface {
            save: None,
            restore: Some(restore_unknown_status),
        };
        let err = restore(
            &restore_iface,
            std::ptr::null_mut(),
            &restore_features,
            &blob,
        )
        .unwrap_err();
        assert!(matches!(err, HostError::StateError(msg) if msg.contains("unknown status code")));
        Ok(())
    }

    unsafe extern "C" fn save_duplicate_key(
        _instance: Lv2Handle,
        store: Lv2StateStoreFn,
        handle: Lv2StateHandle,
        _flags: u32,
        features: *const *const Lv2Feature,
    ) -> u32 {
        let Some(key) = (unsafe { map_uri(features, KEY_URI) }) else {
            return Lv2StateStatus::ErrNoFeature as u32;
        };
        let Some(type_) = (unsafe { map_uri(features, TYPE_URI) }) else {
            return Lv2StateStatus::ErrNoFeature as u32;
        };
        let first = b"first\0";
        let status = unsafe {
            store(
                handle,
                key,
                first.as_ptr() as *const c_void,
                first.len(),
                type_,
                0,
            )
        };
        if status != Lv2StateStatus::Success as u32 {
            return status;
        }
        let second = b"second\0";
        unsafe {
            store(
                handle,
                key,
                second.as_ptr() as *const c_void,
                second.len(),
                type_,
                0,
            )
        }
    }

    #[test]
    fn save_deduplicates_overwritten_property_keys() -> HostResult<()> {
        let save_features = HostFeatures::new(512, 32 * 1024)?;
        let save_iface = Lv2StateInterface {
            save: Some(save_duplicate_key),
            restore: None,
        };
        let blob = save(&save_iface, std::ptr::null_mut(), &save_features)?;

        let restore_features = HostFeatures::new(512, 32 * 1024)?;
        let restore_iface = Lv2StateInterface {
            save: None,
            restore: Some(restore_probe),
        };
        let mut probe = RestoreProbe::default();
        restore(
            &restore_iface,
            (&mut probe as *mut RestoreProbe).cast(),
            &restore_features,
            &blob,
        )?;
        assert_eq!(probe.value, b"second\0");
        Ok(())
    }

    #[test]
    fn state_blob_round_trips() -> HostResult<()> {
        let blob = StateBlob {
            flags: STATE_FLAGS,
            properties: vec![StateProperty {
                key: KEY_URI.into(),
                type_uri: TYPE_URI.into(),
                flags: 0,
                value: b"hello\0".to_vec(),
            }],
            files: vec![StateFile {
                relative_path: "nested/file.bin".into(),
                data: vec![1, 2, 3],
            }],
        };

        let encoded = blob.encode()?;
        let decoded = StateBlob::decode(&encoded)?;
        assert_eq!(decoded.flags, STATE_FLAGS);
        assert_eq!(decoded.properties.len(), 1);
        assert_eq!(decoded.properties[0].key, KEY_URI);
        assert_eq!(decoded.properties[0].type_uri, TYPE_URI);
        assert_eq!(decoded.properties[0].value, b"hello\0");
        assert_eq!(decoded.files.len(), 1);
        assert_eq!(decoded.files[0].relative_path, "nested/file.bin");
        assert_eq!(decoded.files[0].data, vec![1, 2, 3]);
        Ok(())
    }

    #[test]
    fn state_blob_rejects_truncated_input() -> HostResult<()> {
        let blob = StateBlob {
            flags: STATE_FLAGS,
            properties: vec![StateProperty {
                key: KEY_URI.into(),
                type_uri: TYPE_URI.into(),
                flags: 0,
                value: b"hello\0".to_vec(),
            }],
            files: vec![StateFile {
                relative_path: "file.bin".into(),
                data: vec![1, 2, 3],
            }],
        };
        let encoded = blob.encode()?;

        for len in 0..encoded.len() {
            assert!(
                StateBlob::decode(&encoded[..len]).is_err(),
                "truncated blob of length {len} should be rejected"
            );
        }
        Ok(())
    }

    #[test]
    fn state_blob_rejects_bad_headers_and_paths() -> HostResult<()> {
        assert!(StateBlob::decode(b"").is_err());
        assert!(StateBlob::decode(b"NOT!").is_err());

        let mut encoded = StateBlob {
            flags: STATE_FLAGS,
            properties: Vec::new(),
            files: Vec::new(),
        }
        .encode()?;
        encoded[4] = 2;
        assert!(StateBlob::decode(&encoded).is_err());

        let encoded = StateBlob {
            flags: STATE_FLAGS,
            properties: Vec::new(),
            files: vec![StateFile {
                relative_path: "../escape".into(),
                data: vec![0],
            }],
        }
        .encode()?;
        assert!(StateBlob::decode(&encoded).is_err());
        Ok(())
    }

    #[test]
    fn save_and_restore_state_through_callbacks() -> HostResult<()> {
        let save_features = HostFeatures::new(512, 32 * 1024)?;
        let save_interface = Lv2StateInterface {
            save: Some(save_value),
            restore: None,
        };
        let bytes = save(&save_interface, std::ptr::null_mut(), &save_features)?;

        let blob = StateBlob::decode(&bytes)?;
        assert_eq!(blob.properties.len(), 1);
        assert_eq!(blob.properties[0].key, KEY_URI);
        assert_eq!(blob.properties[0].type_uri, TYPE_URI);
        assert_eq!(blob.properties[0].value, b"hello\0");

        let restore_features = HostFeatures::new(512, 32 * 1024)?;
        let restore_interface = Lv2StateInterface {
            save: None,
            restore: Some(restore_probe),
        };
        let mut probe = RestoreProbe::default();
        restore(
            &restore_interface,
            &mut probe as *mut RestoreProbe as Lv2Handle,
            &restore_features,
            &bytes,
        )?;
        assert_eq!(probe.value, b"hello\0");
        Ok(())
    }

    #[test]
    fn state_files_are_materialized_on_restore() -> HostResult<()> {
        let save_features = HostFeatures::new(512, 32 * 1024)?;
        let save_interface = Lv2StateInterface {
            save: Some(save_file),
            restore: None,
        };
        let bytes = save(&save_interface, std::ptr::null_mut(), &save_features)?;

        let blob = StateBlob::decode(&bytes)?;
        assert!(blob
            .files
            .iter()
            .any(|file| file.relative_path == "note.txt" && file.data == b"file-data"));
        let path_property = blob
            .properties
            .iter()
            .find(|property| property.key == FILE_KEY_URI)
            .ok_or_else(|| invalid_state("missing path property"))?;
        assert_eq!(path_property.type_uri, uri::LV2_ATOM_PATH);
        assert_eq!(path_property.value, b"note.txt\0");

        let restore_features = HostFeatures::new(512, 32 * 1024)?;
        let restore_interface = Lv2StateInterface {
            save: None,
            restore: Some(restore_probe),
        };
        let mut probe = RestoreProbe::default();
        restore(
            &restore_interface,
            &mut probe as *mut RestoreProbe as Lv2Handle,
            &restore_features,
            &bytes,
        )?;

        let path = probe
            .path
            .ok_or_else(|| invalid_state("restore did not retrieve a path property"))?;
        assert!(path.is_absolute());
        assert!(path.ends_with("note.txt"));
        assert_eq!(probe.file.as_deref(), Some(&b"file-data"[..]));
        Ok(())
    }

    fn test_limits() -> StateLimits {
        StateLimits {
            max_value_bytes: 1024,
            max_blob_bytes: 1024 * 1024,
            max_total_bytes: 1024 * 1024,
            max_path_bytes: 1024,
            max_file_bytes: 1024,
            max_files: 16,
            max_properties: 16,
        }
    }

    /// A blob whose budget usage is easy to reason about:
    /// path bytes = "k" + "t" + "f" = 3, total bytes = 3 + 1 + 1 + 2 + 1 = 8.
    fn budget_blob() -> StateBlob {
        StateBlob {
            flags: STATE_FLAGS,
            properties: vec![StateProperty {
                key: "k".into(),
                type_uri: "t".into(),
                flags: 0,
                value: vec![1, 2, 3],
            }],
            files: vec![StateFile {
                relative_path: "f".into(),
                data: vec![4, 5],
            }],
        }
    }

    fn path_property(value: &[u8]) -> StateBlob {
        StateBlob {
            flags: STATE_FLAGS,
            properties: vec![StateProperty {
                key: FILE_KEY_URI.into(),
                type_uri: uri::LV2_ATOM_PATH.into(),
                flags: 0,
                value: value.to_vec(),
            }],
            files: Vec::new(),
        }
    }

    fn assert_restore_rejects(blob: &StateBlob) -> HostResult<()> {
        let features = HostFeatures::new(512, 32 * 1024)?;
        let bytes = blob.encode()?;
        let interface = Lv2StateInterface {
            save: None,
            restore: Some(restore_probe),
        };
        let mut probe = RestoreProbe::default();
        let result = restore(
            &interface,
            &mut probe as *mut RestoreProbe as Lv2Handle,
            &features,
            &bytes,
        );
        assert!(result.is_err());
        assert!(probe.value.is_empty());
        assert!(probe.path.is_none());
        Ok(())
    }

    #[test]
    fn restore_rejects_absolute_path_property() -> HostResult<()> {
        let outside = std::env::temp_dir().join("hph-outside-state-file");
        assert_restore_rejects(&path_property(&nul_terminated(&outside.to_string_lossy())))
    }

    #[test]
    fn restore_rejects_escaping_path_property() -> HostResult<()> {
        assert_restore_rejects(&path_property(b"../escape\0"))
    }

    #[test]
    fn restore_rejects_missing_state_file_property() -> HostResult<()> {
        assert_restore_rejects(&path_property(b"missing.bin\0"))
    }

    #[test]
    fn save_rejects_paths_outside_the_state_directory() -> HostResult<()> {
        let features = HostFeatures::new(512, 32 * 1024)?;
        let interface = Lv2StateInterface {
            save: Some(save_absolute_path),
            restore: None,
        };
        assert!(save(&interface, std::ptr::null_mut(), &features).is_err());
        Ok(())
    }

    #[test]
    fn decode_enforces_per_item_limits() -> HostResult<()> {
        let encoded = budget_blob().encode()?;

        let mut limits = test_limits();
        limits.max_value_bytes = 2;
        assert!(StateBlob::decode_with_limits(&encoded, &limits).is_err());
        limits.max_value_bytes = 3;
        assert!(StateBlob::decode_with_limits(&encoded, &limits).is_ok());

        let mut limits = test_limits();
        limits.max_file_bytes = 1;
        assert!(StateBlob::decode_with_limits(&encoded, &limits).is_err());
        limits.max_file_bytes = 2;
        assert!(StateBlob::decode_with_limits(&encoded, &limits).is_ok());

        let mut limits = test_limits();
        limits.max_properties = 0;
        assert!(StateBlob::decode_with_limits(&encoded, &limits).is_err());
        limits.max_properties = 1;
        assert!(StateBlob::decode_with_limits(&encoded, &limits).is_ok());

        let mut limits = test_limits();
        limits.max_files = 0;
        assert!(StateBlob::decode_with_limits(&encoded, &limits).is_err());
        limits.max_files = 1;
        assert!(StateBlob::decode_with_limits(&encoded, &limits).is_ok());
        Ok(())
    }

    #[test]
    fn decode_enforces_path_budget_boundary() -> HostResult<()> {
        let encoded = budget_blob().encode()?;
        let mut limits = test_limits();
        limits.max_path_bytes = 2;
        assert!(StateBlob::decode_with_limits(&encoded, &limits).is_err());
        limits.max_path_bytes = 3;
        assert!(StateBlob::decode_with_limits(&encoded, &limits).is_ok());
        Ok(())
    }

    #[test]
    fn decode_enforces_total_budget_boundary() -> HostResult<()> {
        let encoded = budget_blob().encode()?;
        let mut limits = test_limits();
        limits.max_total_bytes = 7;
        assert!(StateBlob::decode_with_limits(&encoded, &limits).is_err());
        limits.max_total_bytes = 8;
        assert!(StateBlob::decode_with_limits(&encoded, &limits).is_ok());
        Ok(())
    }

    #[test]
    fn encode_enforces_total_budget_boundary() {
        let blob = budget_blob();
        let mut limits = test_limits();
        limits.max_total_bytes = 7;
        assert!(blob.encode_with_limits(&limits).is_err());
        limits.max_total_bytes = 8;
        assert!(blob.encode_with_limits(&limits).is_ok());
    }

    #[test]
    fn decode_enforces_blob_budget_boundary() -> HostResult<()> {
        let encoded = budget_blob().encode()?;
        let mut limits = test_limits();
        limits.max_blob_bytes = encoded.len() - 1;
        assert!(StateBlob::decode_with_limits(&encoded, &limits).is_err());
        limits.max_blob_bytes = encoded.len();
        assert!(StateBlob::decode_with_limits(&encoded, &limits).is_ok());
        Ok(())
    }

    #[test]
    fn encode_enforces_blob_budget_boundary() -> HostResult<()> {
        let blob = budget_blob();
        let encoded = blob.encode()?;
        let mut limits = test_limits();
        limits.max_blob_bytes = encoded.len() - 1;
        assert!(blob.encode_with_limits(&limits).is_err());
        limits.max_blob_bytes = encoded.len();
        assert!(blob.encode_with_limits(&limits).is_ok());
        Ok(())
    }
}
