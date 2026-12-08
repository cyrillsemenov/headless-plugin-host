//! Stable LV2 URI constants used during discovery and port classification.

pub const LV2_CORE_NS: &str = "http://lv2plug.in/ns/lv2core#";
pub const DOAP_NS: &str = "http://usefulinc.com/ns/doap#";
pub const FOAF_NS: &str = "http://xmlns.com/foaf/0.1/";
pub const RDF_NS: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

pub const LV2_PLUGIN: &str = "http://lv2plug.in/ns/lv2core#Plugin";
pub const LV2_INPUT_PORT: &str = "http://lv2plug.in/ns/lv2core#InputPort";
pub const LV2_OUTPUT_PORT: &str = "http://lv2plug.in/ns/lv2core#OutputPort";
pub const LV2_AUDIO_PORT: &str = "http://lv2plug.in/ns/lv2core#AudioPort";
pub const LV2_CONTROL_PORT: &str = "http://lv2plug.in/ns/lv2core#ControlPort";
pub const LV2_CV_PORT: &str = "http://lv2plug.in/ns/lv2core#CVPort";
pub const LV2_ATOM_PORT: &str = "http://lv2plug.in/ns/ext/atom#AtomPort";
pub const LV2_ATOM_NS: &str = "http://lv2plug.in/ns/ext/atom#";
pub const LV2_ATOM_SEQUENCE: &str = "http://lv2plug.in/ns/ext/atom#Sequence";
pub const LV2_ATOM_BUFFER_TYPE: &str = "http://lv2plug.in/ns/ext/atom#bufferType";
pub const LV2_ATOM_SUPPORTS: &str = "http://lv2plug.in/ns/ext/atom#supports";
pub const LV2_MIDI_NS: &str = "http://lv2plug.in/ns/ext/midi#";
pub const LV2_MIDI_EVENT: &str = "http://lv2plug.in/ns/ext/midi#MidiEvent";
pub const LV2_URID_NS: &str = "http://lv2plug.in/ns/ext/urid#";
pub const LV2_URID_MAP: &str = "http://lv2plug.in/ns/ext/urid#map";
pub const LV2_URID_UNMAP: &str = "http://lv2plug.in/ns/ext/urid#unmap";
pub const LV2_STATE_NS: &str = "http://lv2plug.in/ns/ext/state#";
pub const LV2_STATE_INTERFACE: &str = "http://lv2plug.in/ns/ext/state#interface";
pub const LV2_STATE_MAP_PATH: &str = "http://lv2plug.in/ns/ext/state#mapPath";
pub const LV2_STATE_MAKE_PATH: &str = "http://lv2plug.in/ns/ext/state#makePath";
pub const LV2_STATE_FREE_PATH: &str = "http://lv2plug.in/ns/ext/state#freePath";
pub const LV2_ATOM_PATH: &str = "http://lv2plug.in/ns/ext/atom#Path";
pub const LV2_ATOM_INT: &str = "http://lv2plug.in/ns/ext/atom#Int";
pub const LV2_NAME: &str = "http://lv2plug.in/ns/lv2core#name";
pub const LV2_PORT_GROUPS_NS: &str = "http://lv2plug.in/ns/ext/port-groups#";
pub const LV2_PORT_GROUP: &str = "http://lv2plug.in/ns/ext/port-groups#group";
pub const LV2_MAIN_INPUT: &str = "http://lv2plug.in/ns/ext/port-groups#mainInput";
pub const LV2_MAIN_OUTPUT: &str = "http://lv2plug.in/ns/ext/port-groups#mainOutput";
pub const LV2_OPTIONS_NS: &str = "http://lv2plug.in/ns/ext/options#";
pub const LV2_OPTIONS_FEATURE: &str = "http://lv2plug.in/ns/ext/options#options";
pub const LV2_OPTIONS_INTERFACE: &str = "http://lv2plug.in/ns/ext/options#interface";
pub const LV2_BUF_SIZE_NS: &str = "http://lv2plug.in/ns/ext/buf-size#";
pub const LV2_BUF_SIZE_BOUNDED_BLOCK_LENGTH: &str =
    "http://lv2plug.in/ns/ext/buf-size#boundedBlockLength";
pub const LV2_BUF_SIZE_MAX_BLOCK_LENGTH: &str = "http://lv2plug.in/ns/ext/buf-size#maxBlockLength";
pub const LV2_BUF_SIZE_MIN_BLOCK_LENGTH: &str = "http://lv2plug.in/ns/ext/buf-size#minBlockLength";
pub const LV2_BUF_SIZE_SEQUENCE_SIZE: &str = "http://lv2plug.in/ns/ext/buf-size#sequenceSize";
pub const LV2_RESIZE_PORT_NS: &str = "http://lv2plug.in/ns/ext/resize-port#";
pub const LV2_RESIZE_PORT_MINIMUM_SIZE: &str = "http://lv2plug.in/ns/ext/resize-port#minimumSize";
pub const LV2_RESIZE_PORT_AS_LARGE_AS: &str = "http://lv2plug.in/ns/ext/resize-port#asLargeAs";
pub const LV2_OPTIONAL_FEATURE: &str = "http://lv2plug.in/ns/lv2core#optionalFeature";
pub const LV2_REQUIRED_FEATURE: &str = "http://lv2plug.in/ns/lv2core#requiredFeature";
pub const DOAP_NAME: &str = "http://usefulinc.com/ns/doap#name";
pub const DOAP_DESCRIPTION: &str = "http://usefulinc.com/ns/doap#description";
pub const DOAP_VERSION: &str = "http://usefulinc.com/ns/doap#Version";
pub const LV2_MINOR_VERSION: &str = "http://lv2plug.in/ns/lv2core#minorVersion";
pub const LV2_MICRO_VERSION: &str = "http://lv2plug.in/ns/lv2core#microVersion";
pub const FOAF_NAME: &str = "http://xmlns.com/foaf/0.1/name";
pub const LILV_OPTION_DYN_MANIFEST: &str = "http://drobilla.net/ns/lilv#dyn-manifest";

/// LV2 features hph currently passes to plugin instantiation.
///
/// Phase 3 supplies URID map/unmap; phase 4 adds the state path features.
/// Phase 5 adds options and the bounded block length guarantee.
/// Required features not listed here are reported as unsupported rather than
/// silently treated as available.
pub const SUPPORTED_FEATURES: &[&str] = &[
    LV2_URID_MAP,
    LV2_URID_UNMAP,
    LV2_STATE_MAP_PATH,
    LV2_STATE_MAKE_PATH,
    LV2_STATE_FREE_PATH,
    LV2_OPTIONS_FEATURE,
    LV2_BUF_SIZE_BOUNDED_BLOCK_LENGTH,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lv2_uri_constants_are_namespaced() {
        assert!(LV2_PLUGIN.starts_with(LV2_CORE_NS));
        assert!(LV2_AUDIO_PORT.starts_with(LV2_CORE_NS));
        assert!(LV2_CONTROL_PORT.starts_with(LV2_CORE_NS));
        assert!(LV2_MINOR_VERSION.starts_with(LV2_CORE_NS));
        assert!(LV2_MICRO_VERSION.starts_with(LV2_CORE_NS));
        assert!(LV2_ATOM_PORT.starts_with("http://lv2plug.in/ns/ext/atom#"));
        assert!(LV2_ATOM_SEQUENCE.starts_with(LV2_ATOM_NS));
        assert!(LV2_ATOM_BUFFER_TYPE.starts_with(LV2_ATOM_NS));
        assert!(LV2_ATOM_SUPPORTS.starts_with(LV2_ATOM_NS));
        assert!(LV2_MIDI_EVENT.starts_with(LV2_MIDI_NS));
        assert!(LV2_URID_MAP.starts_with(LV2_URID_NS));
        assert!(LV2_URID_UNMAP.starts_with(LV2_URID_NS));
        assert!(LV2_STATE_INTERFACE.starts_with(LV2_STATE_NS));
        assert!(LV2_STATE_MAP_PATH.starts_with(LV2_STATE_NS));
        assert!(LV2_STATE_MAKE_PATH.starts_with(LV2_STATE_NS));
        assert!(LV2_STATE_FREE_PATH.starts_with(LV2_STATE_NS));
        assert!(LV2_ATOM_PATH.starts_with("http://lv2plug.in/ns/ext/atom#"));
        assert!(LV2_ATOM_INT.starts_with(LV2_ATOM_NS));
        assert!(LV2_NAME.starts_with(LV2_CORE_NS));
        assert!(LV2_PORT_GROUP.starts_with(LV2_PORT_GROUPS_NS));
        assert!(LV2_MAIN_INPUT.starts_with(LV2_PORT_GROUPS_NS));
        assert!(LV2_MAIN_OUTPUT.starts_with(LV2_PORT_GROUPS_NS));
        assert!(LV2_OPTIONS_FEATURE.starts_with(LV2_OPTIONS_NS));
        assert!(LV2_OPTIONS_INTERFACE.starts_with(LV2_OPTIONS_NS));
        assert!(LV2_BUF_SIZE_BOUNDED_BLOCK_LENGTH.starts_with(LV2_BUF_SIZE_NS));
        assert!(LV2_BUF_SIZE_MAX_BLOCK_LENGTH.starts_with(LV2_BUF_SIZE_NS));
        assert!(LV2_BUF_SIZE_MIN_BLOCK_LENGTH.starts_with(LV2_BUF_SIZE_NS));
        assert!(LV2_BUF_SIZE_SEQUENCE_SIZE.starts_with(LV2_BUF_SIZE_NS));
        assert!(LV2_RESIZE_PORT_MINIMUM_SIZE.starts_with(LV2_RESIZE_PORT_NS));
        assert!(LV2_RESIZE_PORT_AS_LARGE_AS.starts_with(LV2_RESIZE_PORT_NS));
        assert!(SUPPORTED_FEATURES.contains(&LV2_URID_MAP));
        assert!(SUPPORTED_FEATURES.contains(&LV2_URID_UNMAP));
        assert!(SUPPORTED_FEATURES.contains(&LV2_OPTIONS_FEATURE));
        assert!(SUPPORTED_FEATURES.contains(&LV2_BUF_SIZE_BOUNDED_BLOCK_LENGTH));
        assert!(SUPPORTED_FEATURES.contains(&LV2_STATE_MAP_PATH));
        assert!(SUPPORTED_FEATURES.contains(&LV2_STATE_MAKE_PATH));
        assert!(SUPPORTED_FEATURES.contains(&LV2_STATE_FREE_PATH));
        assert!(DOAP_NAME.starts_with(DOAP_NS));
        assert!(FOAF_NAME.starts_with(FOAF_NS));
    }
}
