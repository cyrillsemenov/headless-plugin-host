//! Real `lilv` implementation of LV2 discovery.

use super::{
    DiscoveredBundle, DiscoveredParamMetadata, DiscoveredPlugin, DiscoveredPort,
    DiscoveredPortGroup, DiscoveredScalePoint, DiscoveredUnit, InstantiatedPlugin, LilvDiscovery,
};
use crate::features::HostFeatures;
use crate::uri;
use hph_core::{HostError, HostResult};
use hph_lv2_sys::*;
use std::ffi::{CStr, CString};
use std::path::Path;

pub(crate) struct LilvSystemDiscovery;

impl LilvDiscovery for LilvSystemDiscovery {
    fn load_bundle(&self, bundle_dir: &Path) -> HostResult<DiscoveredBundle> {
        unsafe { load_bundle_impl(bundle_dir) }
    }

    fn instantiate(
        &self,
        bundle_dir: &Path,
        plugin_uri: &str,
        sample_rate: f64,
        max_block_frames: u32,
        sequence_size: u32,
    ) -> HostResult<InstantiatedPlugin> {
        unsafe {
            instantiate_impl(
                bundle_dir,
                plugin_uri,
                sample_rate,
                max_block_frames,
                sequence_size,
            )
        }
    }
}

pub(crate) struct World(*mut LilvWorld);

impl World {
    fn new() -> HostResult<Self> {
        let ptr = unsafe { lilv_world_new() };
        if ptr.is_null() {
            Err(HostError::InitError(
                "lilv_world_new() returned NULL".into(),
            ))
        } else {
            Ok(Self(ptr))
        }
    }
}

impl Drop for World {
    fn drop(&mut self) {
        unsafe {
            lilv_world_free(self.0);
        }
    }
}

struct OwnedNode(*mut LilvNode);

impl OwnedNode {
    fn from_raw(ptr: *mut LilvNode) -> Self {
        Self(ptr)
    }

    fn require(ptr: *mut LilvNode, what: &str) -> HostResult<Self> {
        if ptr.is_null() {
            Err(HostError::InitError(format!(
                "lilv failed to create {what}"
            )))
        } else {
            Ok(Self(ptr))
        }
    }

    fn as_ptr(&self) -> *const LilvNode {
        self.0
    }
}

impl Drop for OwnedNode {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                lilv_node_free(self.0);
            }
        }
    }
}

struct OwnedNodes(*mut LilvNodes);

impl OwnedNodes {
    fn from_raw(ptr: *mut LilvNodes) -> Self {
        Self(ptr)
    }
}

impl Drop for OwnedNodes {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                lilv_nodes_free(self.0);
            }
        }
    }
}

fn cstring(value: &str) -> HostResult<CString> {
    CString::new(value)
        .map_err(|e| HostError::InitError(format!("Invalid C string '{value}': {e}")))
}

unsafe fn node_string(node: *const LilvNode) -> String {
    if node.is_null() {
        String::new()
    } else {
        let ptr = lilv_node_as_string(node);
        if ptr.is_null() {
            String::new()
        } else {
            CStr::from_ptr(ptr).to_string_lossy().into_owned()
        }
    }
}

fn uri_node(world: &World, value: &str) -> HostResult<OwnedNode> {
    let value = cstring(value)?;
    OwnedNode::require(unsafe { lilv_new_uri(world.0, value.as_ptr()) }, "URI node")
}

fn collection_strings(nodes: &OwnedNodes) -> Vec<String> {
    if nodes.0.is_null() {
        return Vec::new();
    }
    let mut out = Vec::new();
    unsafe {
        let mut iter = lilv_nodes_begin(nodes.0);
        while !lilv_nodes_is_end(nodes.0, iter) {
            let node = lilv_nodes_get(nodes.0, iter);
            if !node.is_null() {
                out.push(node_string(node));
            }
            iter = lilv_nodes_next(nodes.0, iter);
        }
    }
    out
}

fn first_nodes_string(nodes: &OwnedNodes) -> Option<String> {
    if nodes.0.is_null() {
        return None;
    }
    unsafe {
        let iter = lilv_nodes_begin(nodes.0);
        if lilv_nodes_is_end(nodes.0, iter) {
            return None;
        }
        let node = lilv_nodes_get(nodes.0, iter);
        if node.is_null() {
            None
        } else {
            Some(node_string(node))
        }
    }
}

fn port_value_strings(
    plugin: *const LilvPlugin,
    port: *const LilvPort,
    predicate: &OwnedNode,
) -> Vec<String> {
    let values =
        OwnedNodes::from_raw(unsafe { lilv_port_get_value(plugin, port, predicate.as_ptr()) });
    collection_strings(&values)
}

fn first_port_value_string(
    plugin: *const LilvPlugin,
    port: *const LilvPort,
    predicate: &OwnedNode,
) -> Option<String> {
    let values =
        OwnedNodes::from_raw(unsafe { lilv_port_get_value(plugin, port, predicate.as_ptr()) });
    first_nodes_string(&values)
}

fn first_port_value_trimmed(
    plugin: *const LilvPlugin,
    port: *const LilvPort,
    predicate: &OwnedNode,
) -> Option<String> {
    first_port_value_string(plugin, port, predicate)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn world_get_string(
    world: &World,
    subject: *const LilvNode,
    predicate: &OwnedNode,
) -> Option<String> {
    let node = OwnedNode::from_raw(unsafe {
        lilv_world_get(world.0, subject, predicate.as_ptr(), std::ptr::null())
    });
    let value = unsafe { node_string(node.as_ptr()) };
    (!value.is_empty()).then_some(value)
}

fn port_unit(
    world: &World,
    plugin: *const LilvPlugin,
    port: *const LilvPort,
    predicate: &OwnedNode,
) -> Option<DiscoveredUnit> {
    let values =
        OwnedNodes::from_raw(unsafe { lilv_port_get_value(plugin, port, predicate.as_ptr()) });
    if values.0.is_null() {
        return None;
    }
    unsafe {
        let iter = lilv_nodes_begin(values.0);
        if lilv_nodes_is_end(values.0, iter) {
            return None;
        }
        let unit_node = lilv_nodes_get(values.0, iter);
        if unit_node.is_null() {
            return None;
        }
        // Units are commonly named resources (`units:hz`), but the LV2 data
        // model also permits inline blank nodes. Resolve symbol/render from the
        // node itself so both forms work; blank nodes simply have no URI.
        let uri = node_string(unit_node);
        let symbol = uri_node(world, uri::LV2_UNITS_SYMBOL)
            .ok()
            .and_then(|predicate| world_get_string(world, unit_node, &predicate));
        let render = uri_node(world, uri::LV2_UNITS_RENDER)
            .ok()
            .and_then(|predicate| world_get_string(world, unit_node, &predicate));
        Some(DiscoveredUnit {
            uri,
            symbol,
            render,
        })
    }
}

fn port_scale_points(
    world: &World,
    plugin: *const LilvPlugin,
    port: *const LilvPort,
    predicate: &OwnedNode,
) -> Vec<DiscoveredScalePoint> {
    let nodes =
        OwnedNodes::from_raw(unsafe { lilv_port_get_value(plugin, port, predicate.as_ptr()) });
    if nodes.0.is_null() {
        return Vec::new();
    }
    let Ok(label_predicate) = uri_node(world, uri::RDFS_LABEL) else {
        return Vec::new();
    };
    let Ok(value_predicate) = uri_node(world, uri::RDF_VALUE) else {
        return Vec::new();
    };

    let mut points = Vec::new();
    unsafe {
        let mut iter = lilv_nodes_begin(nodes.0);
        while !lilv_nodes_is_end(nodes.0, iter) {
            let point = lilv_nodes_get(nodes.0, iter);
            if !point.is_null() {
                let label = world_get_string(world, point, &label_predicate);
                let value = world_get_string(world, point, &value_predicate)
                    .and_then(|value| value.trim().parse::<f64>().ok());
                if let (Some(label), Some(value)) = (label, value) {
                    points.push(DiscoveredScalePoint { label, value });
                }
            }
            iter = lilv_nodes_next(nodes.0, iter);
        }
    }
    points.sort_by(|a, b| {
        a.value
            .total_cmp(&b.value)
            .then_with(|| a.label.cmp(&b.label))
    });
    points
}

fn port_metadata(
    world: &World,
    plugin: *const LilvPlugin,
    port: *const LilvPort,
) -> HostResult<DiscoveredParamMetadata> {
    let designation_predicate = uri_node(world, uri::LV2_DESIGNATION)?;
    let port_property_predicate = uri_node(world, uri::LV2_PORT_PROPERTY)?;
    let range_steps_predicate = uri_node(world, uri::LV2_PORT_PROPS_RANGE_STEPS)?;
    let unit_predicate = uri_node(world, uri::LV2_UNITS_UNIT)?;
    let scale_point_predicate = uri_node(world, uri::LV2_SCALE_POINT)?;

    Ok(DiscoveredParamMetadata {
        designation: first_port_value_trimmed(plugin, port, &designation_predicate),
        port_properties: port_value_strings(plugin, port, &port_property_predicate),
        unit: port_unit(world, plugin, port, &unit_predicate),
        scale_points: port_scale_points(world, plugin, port, &scale_point_predicate),
        range_steps: first_port_value_trimmed(plugin, port, &range_steps_predicate)
            .and_then(|value| value.parse::<u32>().ok()),
    })
}

fn port_group(
    world: &World,
    plugin: *const LilvPlugin,
    port: *const LilvPort,
    predicate: &OwnedNode,
) -> Option<DiscoveredPortGroup> {
    let uri = first_port_value_string(plugin, port, predicate)?;
    if uri.is_empty() {
        return None;
    }
    let group_node = uri_node(world, &uri).ok()?;
    let name_predicate = uri_node(world, uri::LV2_NAME).ok()?;
    let name_node = OwnedNode::from_raw(unsafe {
        lilv_world_get(
            world.0,
            group_node.as_ptr(),
            name_predicate.as_ptr(),
            std::ptr::null(),
        )
    });
    let name = unsafe { node_string(name_node.as_ptr()) };
    Some(DiscoveredPortGroup { uri, name })
}

fn first_value_string(plugin: *const LilvPlugin, predicate: &OwnedNode) -> Option<String> {
    let values = OwnedNodes::from_raw(unsafe { lilv_plugin_get_value(plugin, predicate.as_ptr()) });
    first_nodes_string(&values)
}

fn range_value(node: OwnedNode) -> Option<f64> {
    if node.0.is_null() {
        None
    } else {
        unsafe { node_string(node.as_ptr()) }.parse::<f64>().ok()
    }
}

fn plugin_version(world: &World, plugin: *const LilvPlugin) -> String {
    let minor = uri_node(world, uri::LV2_MINOR_VERSION)
        .ok()
        .and_then(|predicate| first_value_string(plugin, &predicate))
        .and_then(|value| value.parse::<u64>().ok());
    let micro = uri_node(world, uri::LV2_MICRO_VERSION)
        .ok()
        .and_then(|predicate| first_value_string(plugin, &predicate))
        .and_then(|value| value.parse::<u64>().ok());

    match (minor, micro) {
        (Some(minor), Some(micro)) => format!("{minor}.{micro}"),
        (Some(minor), None) => format!("{minor}.0"),
        (None, Some(micro)) => format!("0.{micro}"),
        (None, None) => uri_node(world, uri::DOAP_VERSION)
            .ok()
            .and_then(|predicate| first_value_string(plugin, &predicate))
            .unwrap_or_default(),
    }
}

unsafe fn open_bundle(bundle_dir: &Path) -> HostResult<(World, OwnedNode, String)> {
    let world = World::new()?;

    let dyn_manifest = cstring(uri::LILV_OPTION_DYN_MANIFEST)?;
    lilv_world_set_option(world.0, dyn_manifest.as_ptr(), std::ptr::null());

    let trimmed = bundle_dir.to_string_lossy();
    let trimmed = trimmed.trim_end_matches(['/', '\\']);
    let path_with_slash = format!("{trimmed}{}", std::path::MAIN_SEPARATOR);
    let path_cstr = cstring(&path_with_slash)?;
    let bundle_uri_node = OwnedNode::require(
        lilv_new_file_uri(world.0, std::ptr::null(), path_cstr.as_ptr()),
        "bundle file URI",
    )?;
    let bundle_uri = node_string(bundle_uri_node.as_ptr());

    lilv_world_load_bundle(world.0, bundle_uri_node.as_ptr());
    lilv_world_load_specifications(world.0);
    lilv_world_load_plugin_classes(world.0);

    Ok((world, bundle_uri_node, bundle_uri))
}

unsafe fn load_bundle_impl(bundle_dir: &Path) -> HostResult<DiscoveredBundle> {
    let (world, _bundle_uri_node, bundle_uri) = open_bundle(bundle_dir)?;

    let plugins = lilv_world_get_all_plugins(world.0);
    let mut out = Vec::new();
    let mut iter = lilv_plugins_begin(plugins);
    while !lilv_plugins_is_end(plugins, iter) {
        let plugin = lilv_plugins_get(plugins, iter);
        iter = lilv_plugins_next(plugins, iter);
        if plugin.is_null() || !lilv_plugin_verify(plugin) {
            continue;
        }

        let plugin_bundle = node_string(lilv_plugin_get_bundle_uri(plugin));
        if !same_bundle_uri(&plugin_bundle, &bundle_uri) {
            continue;
        }

        out.push(describe_plugin(&world, plugin)?);
    }

    Ok(DiscoveredBundle {
        uri: bundle_uri,
        plugins: out,
    })
}

unsafe fn instantiate_impl(
    bundle_dir: &Path,
    plugin_uri: &str,
    sample_rate: f64,
    max_block_frames: u32,
    sequence_size: u32,
) -> HostResult<InstantiatedPlugin> {
    let (world, _bundle_uri_node, bundle_uri) = open_bundle(bundle_dir)?;
    let plugins = lilv_world_get_all_plugins(world.0);
    let plugin_uri_node = uri_node(&world, plugin_uri)?;
    let plugin = lilv_plugins_get_by_uri(plugins, plugin_uri_node.as_ptr());

    if plugin.is_null() || !lilv_plugin_verify(plugin) {
        return Err(HostError::LoadError(format!(
            "LV2 plugin URI '{plugin_uri}' was not found in bundle '{bundle_uri}'"
        )));
    }

    let required = OwnedNodes::from_raw(lilv_plugin_get_required_features(plugin));
    let unsupported: Vec<String> = collection_strings(&required)
        .into_iter()
        .filter(|feature| !uri::SUPPORTED_FEATURES.contains(&feature.as_str()))
        .collect();
    if !unsupported.is_empty() {
        return Err(HostError::Unsupported(format!(
            "LV2 plugin '{plugin_uri}' requires unsupported feature(s): {}",
            unsupported.join(", ")
        )));
    }

    let features = HostFeatures::new(max_block_frames, sequence_size)?;
    let feature_array = features.as_feature_array();
    let instance = lilv_plugin_instantiate(plugin, sample_rate, feature_array.as_ptr());
    if instance.is_null() {
        return Err(HostError::InitError(format!(
            "lilv_plugin_instantiate() returned NULL for '{plugin_uri}'"
        )));
    }

    Ok(InstantiatedPlugin::new(instance, world, features))
}

fn trim_bundle_uri(uri: &str) -> &str {
    uri.trim_end_matches('/').trim_end_matches('\\')
}

fn same_bundle_uri(a: &str, b: &str) -> bool {
    trim_bundle_uri(a) == trim_bundle_uri(b)
}

unsafe fn describe_plugin(
    world: &World,
    plugin: *const LilvPlugin,
) -> HostResult<DiscoveredPlugin> {
    let name_node = OwnedNode::from_raw(lilv_plugin_get_name(plugin));
    let vendor_node = OwnedNode::from_raw(lilv_plugin_get_author_name(plugin));
    let description_pred = uri_node(world, uri::DOAP_DESCRIPTION)?;

    let required = OwnedNodes::from_raw(lilv_plugin_get_required_features(plugin));
    let optional = OwnedNodes::from_raw(lilv_plugin_get_optional_features(plugin));
    let extension_data = OwnedNodes::from_raw(lilv_plugin_get_extension_data(plugin));

    let num_ports = lilv_plugin_get_num_ports(plugin);
    let mut ports = Vec::with_capacity(num_ports as usize);
    for index in 0..num_ports {
        let port = lilv_plugin_get_port_by_index(plugin, index);
        if !port.is_null() {
            ports.push(describe_port(world, plugin, port, index)?);
        }
    }

    let latency_port_index = if lilv_plugin_has_latency(plugin) {
        Some(lilv_plugin_get_latency_port_index(plugin))
    } else {
        None
    };

    let main_input_group = uri_node(world, uri::LV2_MAIN_INPUT)
        .ok()
        .and_then(|predicate| first_value_string(plugin, &predicate));
    let main_output_group = uri_node(world, uri::LV2_MAIN_OUTPUT)
        .ok()
        .and_then(|predicate| first_value_string(plugin, &predicate));

    Ok(DiscoveredPlugin {
        uri: node_string(lilv_plugin_get_uri(plugin)),
        name: node_string(name_node.as_ptr()),
        vendor: node_string(vendor_node.as_ptr()),
        version: plugin_version(world, plugin),
        description: first_value_string(plugin, &description_pred).unwrap_or_default(),
        required_features: collection_strings(&required),
        optional_features: collection_strings(&optional),
        main_input_group,
        main_output_group,
        latency_port_index,
        supports_state: collection_strings(&extension_data)
            .iter()
            .any(|uri| uri == uri::LV2_STATE_INTERFACE),
        ports,
    })
}

unsafe fn describe_port(
    world: &World,
    plugin: *const LilvPlugin,
    port: *const LilvPort,
    index: u32,
) -> HostResult<DiscoveredPort> {
    let input = uri_node(world, uri::LV2_INPUT_PORT)?;
    let audio = uri_node(world, uri::LV2_AUDIO_PORT)?;
    let control = uri_node(world, uri::LV2_CONTROL_PORT)?;
    let cv = uri_node(world, uri::LV2_CV_PORT)?;
    let atom = uri_node(world, uri::LV2_ATOM_PORT)?;
    let buffer_type = uri_node(world, uri::LV2_ATOM_BUFFER_TYPE)?;
    let supports = uri_node(world, uri::LV2_ATOM_SUPPORTS)?;
    let group_predicate = uri_node(world, uri::LV2_PORT_GROUP)?;
    let minimum_size_predicate = uri_node(world, uri::LV2_RESIZE_PORT_MINIMUM_SIZE)?;
    let as_large_as_predicate = uri_node(world, uri::LV2_RESIZE_PORT_AS_LARGE_AS)?;

    let is_atom = lilv_port_is_a(plugin, port, atom.as_ptr());
    let atom_buffer_types = if is_atom {
        port_value_strings(plugin, port, &buffer_type)
    } else {
        Vec::new()
    };
    let atom_supports = if is_atom {
        port_value_strings(plugin, port, &supports)
    } else {
        Vec::new()
    };

    let name_node = OwnedNode::from_raw(lilv_port_get_name(plugin, port));

    let mut def_ptr = std::ptr::null_mut();
    let mut min_ptr = std::ptr::null_mut();
    let mut max_ptr = std::ptr::null_mut();
    lilv_port_get_range(plugin, port, &mut def_ptr, &mut min_ptr, &mut max_ptr);

    Ok(DiscoveredPort {
        index,
        symbol: node_string(lilv_port_get_symbol(plugin, port)),
        name: node_string(name_node.as_ptr()),
        is_input: lilv_port_is_a(plugin, port, input.as_ptr()),
        is_audio: lilv_port_is_a(plugin, port, audio.as_ptr()),
        is_control: lilv_port_is_a(plugin, port, control.as_ptr()),
        is_cv: lilv_port_is_a(plugin, port, cv.as_ptr()),
        is_atom,
        atom_buffer_types,
        atom_supports,
        minimum_size: first_port_value_string(plugin, port, &minimum_size_predicate)
            .and_then(|value| value.trim().parse::<u64>().ok()),
        as_large_as: first_port_value_string(plugin, port, &as_large_as_predicate)
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty()),
        group: port_group(world, plugin, port, &group_predicate),
        metadata: port_metadata(world, plugin, port)?,
        default: range_value(OwnedNode::from_raw(def_ptr)),
        min: range_value(OwnedNode::from_raw(min_ptr)),
        max: range_value(OwnedNode::from_raw(max_ptr)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_bundle_dir(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "hph-lv2-discovery-{name}-{}.lv2",
            std::process::id()
        ))
    }

    #[test]
    fn discovery_reads_resize_port_constraints() -> Result<(), Box<dyn std::error::Error>> {
        let dir = temp_bundle_dir("resize");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir)?;

        fs::write(
            dir.join("manifest.ttl"),
            "@prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n\
             @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n\
             \n\
             <http://hph.example.org/lv2/resize#plugin>\n\
             \x20   a lv2:Plugin ;\n\
             \x20   rdfs:seeAlso <resize.ttl> .\n",
        )?;
        fs::write(
            dir.join("resize.ttl"),
            "@prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n\
             @prefix doap: <http://usefulinc.com/ns/doap#> .\n\
             @prefix atom: <http://lv2plug.in/ns/ext/atom#> .\n\
             @prefix midi: <http://lv2plug.in/ns/ext/midi#> .\n\
             @prefix rsz: <http://lv2plug.in/ns/ext/resize-port#> .\n\
             \n\
             <http://hph.example.org/lv2/resize#plugin>\n\
             \x20   a lv2:Plugin ;\n\
             \x20   doap:name \"Resize Discovery Test\" ;\n\
             \x20   lv2:minorVersion 1 ;\n\
             \x20   lv2:microVersion 0 ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:InputPort , atom:AtomPort ;\n\
             \x20       lv2:index 0 ;\n\
             \x20       lv2:symbol \"midiIn\" ;\n\
             \x20       lv2:name \"MIDI In\" ;\n\
             \x20       atom:bufferType atom:Sequence ;\n\
             \x20       atom:supports midi:MidiEvent ;\n\
             \x20       rsz:minimumSize 65536\n\
             \x20   ] , [\n\
             \x20       a lv2:OutputPort , atom:AtomPort ;\n\
             \x20       lv2:index 1 ;\n\
             \x20       lv2:symbol \"midiOut\" ;\n\
             \x20       lv2:name \"MIDI Out\" ;\n\
             \x20       atom:bufferType atom:Sequence ;\n\
             \x20       atom:supports midi:MidiEvent ;\n\
             \x20       rsz:asLargeAs \"midiIn\"\n\
             \x20   ] .\n",
        )?;

        let bundle = unsafe { load_bundle_impl(&dir) };
        let _ = fs::remove_dir_all(&dir);
        let bundle = bundle?;
        assert_eq!(bundle.plugins.len(), 1);
        let ports = &bundle.plugins[0].ports;
        let input = ports
            .iter()
            .find(|port| port.symbol == "midiIn")
            .ok_or("midiIn port missing")?;
        assert_eq!(input.minimum_size, Some(65536));
        assert_eq!(input.as_large_as, None);

        let output = ports
            .iter()
            .find(|port| port.symbol == "midiOut")
            .ok_or("midiOut port missing")?;
        assert_eq!(output.minimum_size, None);
        assert_eq!(output.as_large_as.as_deref(), Some("midiIn"));
        Ok(())
    }

    #[test]
    fn discovery_reads_parameter_metadata() -> Result<(), Box<dyn std::error::Error>> {
        let dir = temp_bundle_dir("params");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir)?;

        fs::write(
            dir.join("manifest.ttl"),
            "@prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n\
             @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n\
             \n\
             <http://hph.example.org/lv2/params#plugin>\n\
             \x20   a lv2:Plugin ;\n\
             \x20   rdfs:seeAlso <params.ttl> .\n",
        )?;
        fs::write(
            dir.join("params.ttl"),
            "@prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n\
             @prefix doap: <http://usefulinc.com/ns/doap#> .\n\
             @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n\
             @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n\
             @prefix units: <http://lv2plug.in/ns/extensions/units#> .\n\
             @prefix props: <http://lv2plug.in/ns/ext/port-props#> .\n\
             \n\
             <http://hph.example.org/lv2/params#plugin>\n\
             \x20   a lv2:Plugin ;\n\
             \x20   doap:name \"Parameter Discovery Test\" ;\n\
             \x20   lv2:minorVersion 1 ;\n\
             \x20   lv2:microVersion 0 ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:InputPort , lv2:ControlPort ;\n\
             \x20       lv2:index 0 ;\n\
             \x20       lv2:symbol \"enabled\" ;\n\
             \x20       lv2:name \"Enabled\" ;\n\
             \x20       lv2:designation lv2:enabled ;\n\
             \x20       lv2:portProperty lv2:integer , lv2:toggled ;\n\
             \x20       props:rangeSteps 1 ;\n\
             \x20       lv2:default 1 ;\n\
             \x20       lv2:minimum 0 ;\n\
             \x20       lv2:maximum 1\n\
             \x20   ] , [\n\
             \x20       a lv2:InputPort , lv2:ControlPort ;\n\
             \x20       lv2:index 1 ;\n\
             \x20       lv2:symbol \"mode\" ;\n\
             \x20       lv2:name \"Mode\" ;\n\
             \x20       lv2:portProperty lv2:integer , lv2:enumeration ;\n\
             \x20       lv2:scalePoint [ rdfs:label \"Low\" ; rdf:value 0 ] ,\n\
             \x20           [ rdfs:label \"Mid\" ; rdf:value 1 ] ,\n\
             \x20           [ rdfs:label \"High\" ; rdf:value 2 ] ;\n\
             \x20       lv2:default 0 ;\n\
             \x20       lv2:minimum 0 ;\n\
             \x20       lv2:maximum 2\n\
             \x20   ] , [\n\
             \x20       a lv2:InputPort , lv2:ControlPort ;\n\
             \x20       lv2:index 2 ;\n\
             \x20       lv2:symbol \"frequency\" ;\n\
             \x20       lv2:name \"Frequency\" ;\n\
             \x20       units:unit <urn:hph:unit:hz> ;\n\
             \x20       lv2:portProperty props:logarithmic , props:notOnGUI ,\n\
             \x20           props:notAutomatic , props:trigger ;\n\
             \x20       lv2:default 440 ;\n\
             \x20       lv2:minimum 20 ;\n\
             \x20       lv2:maximum 20000\n\
             \x20   ] , [\n\
             \x20       a lv2:InputPort , lv2:ControlPort ;\n\
             \x20       lv2:index 3 ;\n\
             \x20       lv2:symbol \"plain\" ;\n\
             \x20       lv2:name \"Plain\" ;\n\
             \x20       lv2:default 0 ;\n\
             \x20       lv2:minimum 0 ;\n\
             \x20       lv2:maximum 1\n\
             \x20   ] .\n\
             \n\
             <urn:hph:unit:hz>\n\
             \x20   a units:Unit ;\n\
             \x20   units:symbol \"Hz\" ;\n\
             \x20   units:render \"%f Hz\" .\n",
        )?;

        let bundle = unsafe { load_bundle_impl(&dir) };
        let _ = fs::remove_dir_all(&dir);
        let bundle = bundle?;
        let ports = &bundle.plugins[0].ports;

        let enabled = ports
            .iter()
            .find(|port| port.symbol == "enabled")
            .ok_or("enabled port missing")?;
        assert_eq!(
            enabled.metadata.designation.as_deref(),
            Some(uri::LV2_ENABLED)
        );
        assert_eq!(enabled.metadata.range_steps, Some(1));
        assert!(enabled
            .metadata
            .port_properties
            .contains(&uri::LV2_INTEGER.to_string()));
        assert!(enabled
            .metadata
            .port_properties
            .contains(&uri::LV2_TOGGLED.to_string()));
        assert!(enabled.metadata.unit.is_none());
        assert!(enabled.metadata.scale_points.is_empty());

        let mode = ports
            .iter()
            .find(|port| port.symbol == "mode")
            .ok_or("mode port missing")?;
        assert_eq!(
            mode.metadata.scale_points,
            vec![
                DiscoveredScalePoint {
                    label: "Low".into(),
                    value: 0.0,
                },
                DiscoveredScalePoint {
                    label: "Mid".into(),
                    value: 1.0,
                },
                DiscoveredScalePoint {
                    label: "High".into(),
                    value: 2.0,
                },
            ]
        );

        let frequency = ports
            .iter()
            .find(|port| port.symbol == "frequency")
            .ok_or("frequency port missing")?;
        let unit = frequency.metadata.unit.as_ref().ok_or("unit missing")?;
        assert_eq!(unit.uri, "urn:hph:unit:hz");
        assert_eq!(unit.symbol.as_deref(), Some("Hz"));
        assert_eq!(unit.render.as_deref(), Some("%f Hz"));
        assert!(frequency
            .metadata
            .port_properties
            .contains(&uri::LV2_PORT_PROPS_LOGARITHMIC.to_string()));
        assert!(frequency
            .metadata
            .port_properties
            .contains(&uri::LV2_PORT_PROPS_NOT_ON_GUI.to_string()));
        assert!(frequency
            .metadata
            .port_properties
            .contains(&uri::LV2_PORT_PROPS_NOT_AUTOMATIC.to_string()));
        assert!(frequency
            .metadata
            .port_properties
            .contains(&uri::LV2_PORT_PROPS_TRIGGER.to_string()));

        let plain = ports
            .iter()
            .find(|port| port.symbol == "plain")
            .ok_or("plain port missing")?;
        assert_eq!(plain.metadata, DiscoveredParamMetadata::default());
        Ok(())
    }
}
