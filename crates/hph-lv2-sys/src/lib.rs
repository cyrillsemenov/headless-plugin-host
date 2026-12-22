//! Raw FFI declarations for the subset of `lilv` used by `hph`.
//!
//! With the `system-lilv` feature, the build script locates a native `lilv`
//! installation for the current platform and emits the required link flags.
//! Without that feature, no native library is linked, so default workspace
//! builds remain unchanged on every platform.
//!
//! Only exported C functions are declared. Helpers that are `static inline` in
//! `lilv.h` (for example `lilv_instance_run`) are mirrored as ABI structs and
//! reimplemented locally by `hph-lv2` instead of being declared as symbols.

use libc::{c_char, c_void, size_t};

#[repr(C)]
pub struct LilvNodeImpl {
    _unused: [u8; 0],
}

#[repr(C)]
pub struct LilvWorldImpl {
    _unused: [u8; 0],
}

#[repr(C)]
pub struct LilvPluginImpl {
    _unused: [u8; 0],
}

#[repr(C)]
pub struct LilvPortImpl {
    _unused: [u8; 0],
}

/// ABI mirror of `LilvInstanceImpl` from `lilv.h`.
///
/// The layout is public because `lilv` exposes it to allow inlining of the
/// performance-critical instance helpers.
#[repr(C)]
pub struct LilvInstanceImpl {
    pub lv2_descriptor: *const Lv2Descriptor,
    pub lv2_handle: Lv2Handle,
    pub pimpl: *mut c_void,
}

#[repr(C)]
pub struct LilvStateImpl {
    _unused: [u8; 0],
}

pub type LilvNode = LilvNodeImpl;
pub type LilvWorld = LilvWorldImpl;
pub type LilvPlugin = LilvPluginImpl;
pub type LilvPort = LilvPortImpl;
pub type LilvInstance = LilvInstanceImpl;
pub type LilvState = LilvStateImpl;
pub type LilvIter = c_void;
pub type LilvNodes = c_void;
pub type LilvPlugins = c_void;
pub type LilvPluginClasses = c_void;
pub type LilvScalePoints = c_void;
pub type LilvUIs = c_void;

/// Opaque plugin instance handle from `lv2.h`.
pub type Lv2Handle = *mut c_void;

/// Numeric URI identifier from `lv2/urid/urid.h`.
pub type Lv2Urid = u32;

/// ABI mirror of `LV2_Feature` from `lv2.h`.
#[repr(C)]
pub struct Lv2Feature {
    pub uri: *const c_char,
    pub data: *mut c_void,
}

pub type Lv2InstantiateFn = unsafe extern "C" fn(
    descriptor: *const Lv2Descriptor,
    sample_rate: f64,
    bundle_path: *const c_char,
    features: *const *const Lv2Feature,
) -> Lv2Handle;
pub type Lv2ConnectPortFn = unsafe extern "C" fn(handle: Lv2Handle, port: u32, data: *mut c_void);
pub type Lv2ActivateFn = unsafe extern "C" fn(handle: Lv2Handle);
pub type Lv2RunFn = unsafe extern "C" fn(handle: Lv2Handle, sample_count: u32);
pub type Lv2DeactivateFn = unsafe extern "C" fn(handle: Lv2Handle);
pub type Lv2CleanupFn = unsafe extern "C" fn(handle: Lv2Handle);
pub type Lv2ExtensionDataFn = unsafe extern "C" fn(uri: *const c_char) -> *const c_void;

/// ABI mirror of `LV2_Descriptor` from `lv2.h`.
#[repr(C)]
pub struct Lv2Descriptor {
    pub uri: *const c_char,
    pub instantiate: Option<Lv2InstantiateFn>,
    pub connect_port: Option<Lv2ConnectPortFn>,
    pub activate: Option<Lv2ActivateFn>,
    pub run: Option<Lv2RunFn>,
    pub deactivate: Option<Lv2DeactivateFn>,
    pub cleanup: Option<Lv2CleanupFn>,
    pub extension_data: Option<Lv2ExtensionDataFn>,
}

// Descriptors are immutable plugin metadata shared by the host and the
// dynamic library.
unsafe impl Sync for Lv2Descriptor {}

/// ABI mirror of `LV2_URID_Map` from `lv2/urid/urid.h`.
#[repr(C)]
pub struct Lv2UridMap {
    pub handle: *mut c_void,
    pub map: Option<unsafe extern "C" fn(handle: *mut c_void, uri: *const c_char) -> Lv2Urid>,
}

/// ABI mirror of `LV2_URID_Unmap` from `lv2/urid/urid.h`.
#[repr(C)]
pub struct Lv2UridUnmap {
    pub handle: *mut c_void,
    pub unmap: Option<unsafe extern "C" fn(handle: *mut c_void, urid: Lv2Urid) -> *const c_char>,
}

/// `LV2_OPTIONS_INSTANCE` from `lv2/options/options.h`.
pub const LV2_OPTIONS_INSTANCE: u32 = 0;

/// ABI mirror of `LV2_Options_Option` from `lv2/options/options.h`.
///
/// Options are delivered to `instantiate()` through the `options#options`
/// feature as a zero-terminated array of these values.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Lv2OptionsOption {
    pub context: u32,
    pub subject: u32,
    pub key: Lv2Urid,
    pub size: u32,
    pub type_: Lv2Urid,
    pub value: *const c_void,
}

/// ABI mirror of `LV2_Options_Interface.get` from `lv2/options/options.h`.
pub type Lv2OptionsGetFn =
    unsafe extern "C" fn(instance: Lv2Handle, options: *mut Lv2OptionsOption) -> u32;

/// ABI mirror of `LV2_Options_Interface.set` from `lv2/options/options.h`.
pub type Lv2OptionsSetFn =
    unsafe extern "C" fn(instance: Lv2Handle, options: *const Lv2OptionsOption) -> u32;

/// ABI mirror of `LV2_Options_Interface` from `lv2/options/options.h`.
#[repr(C)]
pub struct Lv2OptionsInterface {
    pub get: Option<Lv2OptionsGetFn>,
    pub set: Option<Lv2OptionsSetFn>,
}

/// `LV2_MIDI_MSG_NOTE_OFF` from `lv2/midi/midi.h`.
pub const LV2_MIDI_MSG_NOTE_OFF: u8 = 0x80;
/// `LV2_MIDI_MSG_NOTE_ON` from `lv2/midi/midi.h`.
pub const LV2_MIDI_MSG_NOTE_ON: u8 = 0x90;
/// `LV2_MIDI_MSG_CONTROLLER` from `lv2/midi/midi.h`.
pub const LV2_MIDI_MSG_CONTROLLER: u8 = 0xB0;
/// `LV2_MIDI_MSG_SYSTEM_EXCLUSIVE` from `lv2/midi/midi.h`.
pub const LV2_MIDI_MSG_SYSTEM_EXCLUSIVE: u8 = 0xF0;

/// ABI mirror of `LV2_Atom` from `lv2/atom/atom.h`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Lv2Atom {
    pub size: u32,
    pub type_: u32,
}

/// ABI mirror of `LV2_Atom_Sequence_Body` from `lv2/atom/atom.h`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Lv2AtomSequenceBody {
    pub unit: u32,
    pub pad: u32,
}

/// ABI mirror of the `LV2_Atom_Event.time` union from `lv2/atom/atom.h`.
#[repr(C)]
#[derive(Clone, Copy)]
pub union Lv2AtomEventTime {
    pub frames: i64,
    pub beats: f64,
}

/// ABI mirror of `LV2_Atom_Event` from `lv2/atom/atom.h`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Lv2AtomEvent {
    pub time: Lv2AtomEventTime,
    pub body: Lv2Atom,
}

/// ABI mirror of `LV2_Atom_Sequence` from `lv2/atom/atom.h`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Lv2AtomSequence {
    pub atom: Lv2Atom,
    pub body: Lv2AtomSequenceBody,
}

/// Opaque state handle from `lv2/state/state.h`.
pub type Lv2StateHandle = *mut c_void;
pub type Lv2StateFreePathHandle = *mut c_void;
pub type Lv2StateMapPathHandle = *mut c_void;
pub type Lv2StateMakePathHandle = *mut c_void;

/// `LV2_STATE_IS_POD` from `lv2/state/state.h`.
pub const LV2_STATE_IS_POD: u32 = 1 << 0;
/// `LV2_STATE_IS_PORTABLE` from `lv2/state/state.h`.
pub const LV2_STATE_IS_PORTABLE: u32 = 1 << 1;
/// `LV2_STATE_IS_NATIVE` from `lv2/state/state.h`.
pub const LV2_STATE_IS_NATIVE: u32 = 1 << 2;

/// ABI mirror of `LV2_State_Status` from `lv2/state/state.h`.
///
/// FFI callbacks pass and return raw `u32` values rather than this Rust enum
/// directly so an out-of-range status code from a third-party plugin cannot
/// trigger undefined behavior.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Lv2StateStatus {
    Success = 0,
    ErrUnknown = 1,
    ErrBadType = 2,
    ErrBadFlags = 3,
    ErrNoFeature = 4,
    ErrNoProperty = 5,
    ErrNoSpace = 6,
}

impl Lv2StateStatus {
    pub const fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            0 => Some(Self::Success),
            1 => Some(Self::ErrUnknown),
            2 => Some(Self::ErrBadType),
            3 => Some(Self::ErrBadFlags),
            4 => Some(Self::ErrNoFeature),
            5 => Some(Self::ErrNoProperty),
            6 => Some(Self::ErrNoSpace),
            _ => None,
        }
    }
}

/// ABI mirror of `LV2_State_Store_Function` from `lv2/state/state.h`.
pub type Lv2StateStoreFn = unsafe extern "C" fn(
    handle: Lv2StateHandle,
    key: u32,
    value: *const c_void,
    size: size_t,
    type_: u32,
    flags: u32,
) -> u32;

/// ABI mirror of `LV2_State_Retrieve_Function` from `lv2/state/state.h`.
pub type Lv2StateRetrieveFn = unsafe extern "C" fn(
    handle: Lv2StateHandle,
    key: u32,
    size: *mut size_t,
    type_: *mut u32,
    flags: *mut u32,
) -> *const c_void;

/// ABI mirror of `LV2_State_Interface.save` from `lv2/state/state.h`.
pub type Lv2StateSaveFn = unsafe extern "C" fn(
    instance: Lv2Handle,
    store: Lv2StateStoreFn,
    handle: Lv2StateHandle,
    flags: u32,
    features: *const *const Lv2Feature,
) -> u32;

/// ABI mirror of `LV2_State_Interface.restore` from `lv2/state/state.h`.
pub type Lv2StateRestoreFn = unsafe extern "C" fn(
    instance: Lv2Handle,
    retrieve: Lv2StateRetrieveFn,
    handle: Lv2StateHandle,
    flags: u32,
    features: *const *const Lv2Feature,
) -> u32;

/// ABI mirror of `LV2_State_Interface` from `lv2/state/state.h`.
#[repr(C)]
pub struct Lv2StateInterface {
    pub save: Option<Lv2StateSaveFn>,
    pub restore: Option<Lv2StateRestoreFn>,
}

/// ABI mirror of `LV2_State_Map_Path` from `lv2/state/state.h`.
#[repr(C)]
pub struct Lv2StateMapPath {
    pub handle: Lv2StateMapPathHandle,
    pub abstract_path: Option<
        unsafe extern "C" fn(
            handle: Lv2StateMapPathHandle,
            absolute_path: *const c_char,
        ) -> *mut c_char,
    >,
    pub absolute_path: Option<
        unsafe extern "C" fn(
            handle: Lv2StateMapPathHandle,
            abstract_path: *const c_char,
        ) -> *mut c_char,
    >,
}

/// ABI mirror of `LV2_State_Make_Path` from `lv2/state/state.h`.
#[repr(C)]
pub struct Lv2StateMakePath {
    pub handle: Lv2StateMakePathHandle,
    pub path: Option<
        unsafe extern "C" fn(handle: Lv2StateMakePathHandle, path: *const c_char) -> *mut c_char,
    >,
}

/// ABI mirror of `LV2_State_Free_Path` from `lv2/state/state.h`.
#[repr(C)]
pub struct Lv2StateFreePath {
    pub handle: Lv2StateFreePathHandle,
    pub free_path: Option<unsafe extern "C" fn(handle: Lv2StateFreePathHandle, path: *mut c_char)>,
}

extern "C" {
    pub fn lilv_free(ptr: *mut c_void);
    pub fn lilv_file_uri_parse(uri: *const c_char, hostname: *mut *mut c_char) -> *mut c_char;

    pub fn lilv_new_uri(world: *mut LilvWorld, uri: *const c_char) -> *mut LilvNode;
    pub fn lilv_new_file_uri(
        world: *mut LilvWorld,
        host: *const c_char,
        path: *const c_char,
    ) -> *mut LilvNode;
    pub fn lilv_node_free(node: *mut LilvNode);
    pub fn lilv_node_as_string(node: *const LilvNode) -> *const c_char;

    pub fn lilv_world_new() -> *mut LilvWorld;
    pub fn lilv_world_free(world: *mut LilvWorld);
    pub fn lilv_world_set_option(world: *mut LilvWorld, uri: *const c_char, value: *const LilvNode);
    pub fn lilv_world_load_bundle(world: *mut LilvWorld, bundle_uri: *const LilvNode);
    pub fn lilv_world_load_specifications(world: *mut LilvWorld);
    pub fn lilv_world_load_plugin_classes(world: *mut LilvWorld);
    pub fn lilv_world_get_all_plugins(world: *const LilvWorld) -> *const LilvPlugins;
    pub fn lilv_world_get(
        world: *const LilvWorld,
        subject: *const LilvNode,
        predicate: *const LilvNode,
        object: *const LilvNode,
    ) -> *mut LilvNode;

    pub fn lilv_plugins_size(collection: *const LilvPlugins) -> u32;
    pub fn lilv_plugins_begin(collection: *const LilvPlugins) -> *mut LilvIter;
    pub fn lilv_plugins_get(
        collection: *const LilvPlugins,
        iter: *mut LilvIter,
    ) -> *const LilvPlugin;
    pub fn lilv_plugins_next(collection: *const LilvPlugins, iter: *mut LilvIter) -> *mut LilvIter;
    pub fn lilv_plugins_is_end(collection: *const LilvPlugins, iter: *const LilvIter) -> bool;
    pub fn lilv_plugins_get_by_uri(
        collection: *const LilvPlugins,
        uri: *const LilvNode,
    ) -> *const LilvPlugin;

    pub fn lilv_nodes_begin(collection: *const LilvNodes) -> *mut LilvIter;
    pub fn lilv_nodes_get(collection: *const LilvNodes, iter: *mut LilvIter) -> *const LilvNode;
    pub fn lilv_nodes_get_first(collection: *const LilvNodes) -> *const LilvNode;
    pub fn lilv_nodes_next(collection: *const LilvNodes, iter: *mut LilvIter) -> *mut LilvIter;
    pub fn lilv_nodes_is_end(collection: *const LilvNodes, iter: *const LilvIter) -> bool;
    pub fn lilv_nodes_free(collection: *mut LilvNodes);

    pub fn lilv_plugin_verify(plugin: *const LilvPlugin) -> bool;
    pub fn lilv_plugin_get_uri(plugin: *const LilvPlugin) -> *const LilvNode;
    pub fn lilv_plugin_get_bundle_uri(plugin: *const LilvPlugin) -> *const LilvNode;
    pub fn lilv_plugin_get_name(plugin: *const LilvPlugin) -> *mut LilvNode;
    pub fn lilv_plugin_get_author_name(plugin: *const LilvPlugin) -> *mut LilvNode;
    pub fn lilv_plugin_get_value(
        plugin: *const LilvPlugin,
        predicate: *const LilvNode,
    ) -> *mut LilvNodes;
    pub fn lilv_plugin_get_required_features(plugin: *const LilvPlugin) -> *mut LilvNodes;
    pub fn lilv_plugin_get_optional_features(plugin: *const LilvPlugin) -> *mut LilvNodes;
    /// Extension data URIs the plugin declares through `lv2:extensionData`.
    ///
    /// This reads the plugin metadata without instantiating it, which lets the
    /// host record capabilities such as the state interface at discovery time.
    pub fn lilv_plugin_get_extension_data(plugin: *const LilvPlugin) -> *mut LilvNodes;
    pub fn lilv_plugin_get_num_ports(plugin: *const LilvPlugin) -> u32;
    pub fn lilv_plugin_get_port_by_index(plugin: *const LilvPlugin, index: u32) -> *const LilvPort;
    pub fn lilv_plugin_has_latency(plugin: *const LilvPlugin) -> bool;
    pub fn lilv_plugin_get_latency_port_index(plugin: *const LilvPlugin) -> u32;
    pub fn lilv_plugin_instantiate(
        plugin: *const LilvPlugin,
        sample_rate: f64,
        features: *const *const Lv2Feature,
    ) -> *mut LilvInstance;

    pub fn lilv_port_get_symbol(
        plugin: *const LilvPlugin,
        port: *const LilvPort,
    ) -> *const LilvNode;
    pub fn lilv_port_get_name(plugin: *const LilvPlugin, port: *const LilvPort) -> *mut LilvNode;
    pub fn lilv_port_is_a(
        plugin: *const LilvPlugin,
        port: *const LilvPort,
        port_class: *const LilvNode,
    ) -> bool;
    pub fn lilv_port_supports_event(
        plugin: *const LilvPlugin,
        port: *const LilvPort,
        event_type: *const LilvNode,
    ) -> bool;
    pub fn lilv_port_get_range(
        plugin: *const LilvPlugin,
        port: *const LilvPort,
        def: *mut *mut LilvNode,
        min: *mut *mut LilvNode,
        max: *mut *mut LilvNode,
    );
    pub fn lilv_port_get_value(
        plugin: *const LilvPlugin,
        port: *const LilvPort,
        predicate: *const LilvNode,
    ) -> *mut LilvNodes;

    pub fn lilv_instance_free(instance: *mut LilvInstance);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, offset_of, size_of};

    #[test]
    fn atom_abi_layouts() {
        assert_eq!(size_of::<Lv2Atom>(), 8);
        assert_eq!(offset_of!(Lv2Atom, type_), 4);
        assert_eq!(size_of::<Lv2AtomSequenceBody>(), 8);
        assert_eq!(size_of::<Lv2AtomEventTime>(), 8);
        assert_eq!(size_of::<Lv2AtomEvent>(), 16);
        assert_eq!(offset_of!(Lv2AtomEvent, body), 8);
        assert_eq!(size_of::<Lv2AtomSequence>(), 16);
        assert_eq!(offset_of!(Lv2AtomSequence, body), 8);
    }

    #[test]
    fn options_abi_layouts() {
        assert_eq!(LV2_OPTIONS_INSTANCE, 0);
        assert_eq!(offset_of!(Lv2OptionsOption, context), 0);
        assert_eq!(offset_of!(Lv2OptionsOption, subject), 4);
        assert_eq!(offset_of!(Lv2OptionsOption, key), 8);
        assert_eq!(offset_of!(Lv2OptionsOption, size), 12);
        assert_eq!(offset_of!(Lv2OptionsOption, type_), 16);

        let value_offset = offset_of!(Lv2OptionsOption, value);
        assert!(value_offset >= 20);
        assert_eq!(value_offset % align_of::<*const c_void>(), 0);
        assert_eq!(
            size_of::<Lv2OptionsOption>(),
            value_offset + size_of::<*const c_void>()
        );
    }

    #[test]
    fn options_interface_abi_layouts() {
        assert_eq!(
            offset_of!(Lv2OptionsInterface, set),
            size_of::<Option<Lv2OptionsGetFn>>()
        );
        assert_eq!(
            size_of::<Lv2OptionsInterface>(),
            size_of::<Option<Lv2OptionsGetFn>>() + size_of::<Option<Lv2OptionsSetFn>>()
        );
    }

    #[test]
    fn midi_message_values_match_header() {
        assert_eq!(LV2_MIDI_MSG_NOTE_OFF, 0x80);
        assert_eq!(LV2_MIDI_MSG_NOTE_ON, 0x90);
        assert_eq!(LV2_MIDI_MSG_CONTROLLER, 0xB0);
        assert_eq!(LV2_MIDI_MSG_SYSTEM_EXCLUSIVE, 0xF0);
    }

    #[test]
    fn state_flag_values_match_header() {
        assert_eq!(LV2_STATE_IS_POD, 1);
        assert_eq!(LV2_STATE_IS_PORTABLE, 2);
        assert_eq!(LV2_STATE_IS_NATIVE, 4);
    }

    #[test]
    fn state_status_values_match_header() {
        assert_eq!(Lv2StateStatus::Success as u32, 0);
        assert_eq!(Lv2StateStatus::ErrUnknown as u32, 1);
        assert_eq!(Lv2StateStatus::ErrBadType as u32, 2);
        assert_eq!(Lv2StateStatus::ErrBadFlags as u32, 3);
        assert_eq!(Lv2StateStatus::ErrNoFeature as u32, 4);
        assert_eq!(Lv2StateStatus::ErrNoProperty as u32, 5);
        assert_eq!(Lv2StateStatus::ErrNoSpace as u32, 6);
        assert_eq!(Lv2StateStatus::from_raw(0), Some(Lv2StateStatus::Success));
        assert_eq!(
            Lv2StateStatus::from_raw(6),
            Some(Lv2StateStatus::ErrNoSpace)
        );
        assert_eq!(Lv2StateStatus::from_raw(7), None);
        assert_eq!(Lv2StateStatus::from_raw(u32::MAX), None);
    }

    #[test]
    fn state_interface_abi_layouts() {
        assert_eq!(
            offset_of!(Lv2StateInterface, restore),
            size_of::<Option<Lv2StateSaveFn>>()
        );
        assert_eq!(
            size_of::<Lv2StateInterface>(),
            size_of::<Option<Lv2StateSaveFn>>() + size_of::<Option<Lv2StateRestoreFn>>()
        );
    }

    #[test]
    fn state_path_feature_abi_layouts() {
        assert_eq!(
            offset_of!(Lv2StateMapPath, abstract_path),
            size_of::<Lv2StateMapPathHandle>()
        );
        assert_eq!(
            offset_of!(Lv2StateMapPath, absolute_path),
            size_of::<Lv2StateMapPathHandle>() + size_of::<usize>()
        );
        assert_eq!(
            offset_of!(Lv2StateMakePath, path),
            size_of::<Lv2StateMakePathHandle>()
        );
        assert_eq!(
            offset_of!(Lv2StateFreePath, free_path),
            size_of::<Lv2StateFreePathHandle>()
        );
    }
}
