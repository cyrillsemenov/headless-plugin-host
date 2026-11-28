//! Raw FFI declarations for the subset of `lilv` used by `hph`.
//!
//! This crate intentionally declares only the functions needed for LV2
//! discovery, description, and eventual instantiation. Linking to the native
//! `lilv-0` library is deliberately not configured yet: the default `hph`
//! build must continue to work on systems where LV2 development libraries are
//! not installed. The linking step will be added when the first LV2 backend
//! code actually calls these functions.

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

#[repr(C)]
pub struct LilvInstanceImpl {
    _unused: [u8; 0],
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
    pub fn lilv_world_load_all(world: *mut LilvWorld);
    pub fn lilv_world_load_bundle(world: *mut LilvWorld, bundle_uri: *const LilvNode);
    pub fn lilv_world_load_specifications(world: *mut LilvWorld);
    pub fn lilv_world_load_plugin_classes(world: *mut LilvWorld);
    pub fn lilv_world_get_all_plugins(world: *const LilvWorld) -> *const LilvPlugins;

    pub fn lilv_plugins_size(plugins: *const LilvPlugins) -> u32;
    pub fn lilv_plugins_begin(plugins: *const LilvPlugins) -> *mut LilvIter;
    pub fn lilv_plugins_get(plugins: *const LilvPlugins, iter: *mut LilvIter) -> *const LilvPlugin;
    pub fn lilv_plugins_next(plugins: *const LilvPlugins, iter: *mut LilvIter) -> *mut LilvIter;
    pub fn lilv_plugins_is_end(plugins: *const LilvPlugins, iter: *mut LilvIter) -> bool;
    pub fn lilv_plugins_get_by_uri(
        plugins: *const LilvPlugins,
        uri: *const LilvNode,
    ) -> *const LilvPlugin;

    pub fn lilv_nodes_begin(nodes: *const LilvNodes) -> *mut LilvIter;
    pub fn lilv_nodes_get(nodes: *const LilvNodes, iter: *mut LilvIter) -> *const LilvNode;
    pub fn lilv_nodes_next(nodes: *const LilvNodes, iter: *mut LilvIter) -> *mut LilvIter;
    pub fn lilv_nodes_is_end(nodes: *const LilvNodes, iter: *mut LilvIter) -> bool;
    pub fn lilv_nodes_free(nodes: *mut LilvNodes);

    pub fn lilv_plugin_get_uri(plugin: *const LilvPlugin) -> *const LilvNode;
    pub fn lilv_plugin_get_name(plugin: *const LilvPlugin) -> *mut LilvNode;
    pub fn lilv_plugin_get_author_name(plugin: *const LilvPlugin) -> *mut LilvNode;
    pub fn lilv_plugin_get_required_features(plugin: *const LilvPlugin) -> *mut LilvNodes;
    pub fn lilv_plugin_get_optional_features(plugin: *const LilvPlugin) -> *mut LilvNodes;
    pub fn lilv_plugin_get_num_ports(plugin: *const LilvPlugin) -> u32;
    pub fn lilv_plugin_get_port_by_index(plugin: *const LilvPlugin, index: u32) -> *const LilvPort;
    pub fn lilv_plugin_has_latency(plugin: *const LilvPlugin) -> bool;
    pub fn lilv_plugin_get_latency_port_index(plugin: *const LilvPlugin) -> u32;
    pub fn lilv_plugin_instantiate(
        plugin: *const LilvPlugin,
        sample_rate: f64,
        features: *const *mut c_void,
    ) -> *mut LilvInstance;

    pub fn lilv_port_get_symbol(port: *const LilvPort) -> *const LilvNode;
    pub fn lilv_port_get_name(port: *const LilvPort) -> *mut LilvNode;
    pub fn lilv_port_is_a(
        plugin: *const LilvPlugin,
        port: *const LilvPort,
        port_class: *const LilvNode,
    ) -> bool;
    pub fn lilv_port_get_range(
        plugin: *const LilvPlugin,
        port: *const LilvPort,
        def: *mut *mut LilvNode,
        min: *mut *mut LilvNode,
        max: *mut *mut LilvNode,
    );

    pub fn lilv_instance_activate(instance: *mut LilvInstance);
    pub fn lilv_instance_deactivate(instance: *mut LilvInstance);
    pub fn lilv_instance_connect_port(
        instance: *mut LilvInstance,
        port_index: u32,
        data: *mut c_void,
    );
    pub fn lilv_instance_run(instance: *mut LilvInstance, sample_count: u32);
    pub fn lilv_instance_free(instance: *mut LilvInstance);
}
