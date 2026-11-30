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

use libc::{c_char, c_void};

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
    pub fn lilv_nodes_get_first(collection: *const LilvNodes) -> *mut LilvNode;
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

    pub fn lilv_instance_free(instance: *mut LilvInstance);
}
