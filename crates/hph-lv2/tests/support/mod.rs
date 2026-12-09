//! Shared fixtures for real-`lilv` LV2 integration tests.

use std::env;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const PLUGIN_URI: &str = "http://hph.example.org/lv2/step1#instance";

static COUNTER: AtomicU32 = AtomicU32::new(0);

pub struct TempLv2Bundle {
    pub dir: PathBuf,
}

impl Drop for TempLv2Bundle {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn library_name() -> &'static str {
    match env::consts::OS {
        "windows" => "hph_lv2_test_plugin.dll",
        "macos" => "libhph_lv2_test_plugin.dylib",
        _ => "libhph_lv2_test_plugin.so",
    }
}

fn workspace_root() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let manifest_dir = env::var_os("CARGO_MANIFEST_DIR")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "CARGO_MANIFEST_DIR is not set"))?;
    let root = PathBuf::from(manifest_dir).join("../..");
    Ok(match root.canonicalize() {
        Ok(canonical) => canonical,
        Err(_) => root,
    })
}

fn target_dir() -> Result<PathBuf, Box<dyn std::error::Error>> {
    match env::var_os("CARGO_TARGET_DIR") {
        Some(dir) => Ok(PathBuf::from(dir)),
        None => Ok(workspace_root()?.join("target")),
    }
}

fn profile_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();

    if let Ok(exe) = env::current_exe() {
        for ancestor in exe.ancestors() {
            let is_profile = ancestor
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name == "debug" || name == "release");
            if is_profile && !dirs.iter().any(|dir| dir == ancestor) {
                dirs.push(ancestor.to_path_buf());
            }
        }
    }

    if let Ok(target) = target_dir() {
        for profile in ["debug", "release"] {
            let dir = target.join(profile);
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
    }

    dirs
}

fn built_library() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let name = library_name();
    let mut searched = Vec::new();

    // Resolve one profile at a time so the profile that contains the running
    // test binary wins over a newer artifact from an unrelated profile.
    for profile in profile_dirs() {
        let mut candidates = vec![profile.join(name), profile.join("deps").join(name)];

        // A dev-dependency cdylib is emitted under the dependency's build
        // directory rather than at the profile root. A clean CI checkout has
        // no top-level artifact from an explicit `cargo build -p`, while a
        // local checkout can accumulate several hashed output directories.
        let build_root = profile.join("build").join("hph-lv2-test-plugin");
        if let Ok(entries) = fs::read_dir(&build_root) {
            candidates.extend(
                entries
                    .flatten()
                    .map(|entry| entry.path().join("out").join(name)),
            );
        }

        let mut newest: Option<(SystemTime, PathBuf)> = None;
        for candidate in candidates {
            searched.push(candidate.clone());
            let Ok(metadata) = candidate.metadata() else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            let modified = metadata.modified().unwrap_or(UNIX_EPOCH);
            if newest
                .as_ref()
                .is_none_or(|(newest_modified, _)| modified > *newest_modified)
            {
                newest = Some((modified, candidate));
            }
        }

        if let Some((_, path)) = newest {
            return Ok(path);
        }
    }

    let searched = searched
        .iter()
        .take(8)
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join("\n  ");
    Err(format!("hph-lv2-test-plugin output was not found. Searched:\n  {searched}").into())
}

pub fn temp_bundle(
    extra_required_feature: Option<&str>,
) -> Result<TempLv2Bundle, Box<dyn std::error::Error>> {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = env::temp_dir().join(format!("hph-lv2-integration-{}-{id}", std::process::id()));
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    fs::create_dir_all(&dir)?;

    let binary = dir.join(library_name());
    fs::copy(built_library()?, &binary)?;
    let binary_uri = format!("file:///{}", binary.to_string_lossy().replace('\\', "/"));
    let required_features = match extra_required_feature {
        Some(feature) => {
            format!("urid:map , urid:unmap , opts:options , bufs:boundedBlockLength , <{feature}>")
        }
        None => "urid:map , urid:unmap , opts:options , bufs:boundedBlockLength".to_string(),
    };

    fs::write(
        dir.join("manifest.ttl"),
        format!(
            "@prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n\
             @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n\
             \n\
             <{PLUGIN_URI}>\n\
             \x20   a lv2:Plugin ;\n\
             \x20   rdfs:seeAlso <live.ttl> .\n"
        ),
    )?;

    fs::write(
        dir.join("live.ttl"),
        format!(
            "@prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n\
             @prefix doap: <http://usefulinc.com/ns/doap#> .\n\
             @prefix urid: <http://lv2plug.in/ns/ext/urid#> .\n\
             @prefix state: <http://lv2plug.in/ns/ext/state#> .\n\
             @prefix atom: <http://lv2plug.in/ns/ext/atom#> .\n\
             @prefix midi: <http://lv2plug.in/ns/ext/midi#> .\n\
             @prefix patch: <http://lv2plug.in/ns/ext/patch#> .\n\
             @prefix opts: <http://lv2plug.in/ns/ext/options#> .\n\
             @prefix bufs: <http://lv2plug.in/ns/ext/buf-size#> .\n\
             @prefix rsz: <http://lv2plug.in/ns/ext/resize-port#> .\n\
             @prefix pg: <http://lv2plug.in/ns/ext/port-groups#> .\n\
             @prefix units: <http://lv2plug.in/ns/extensions/units#> .\n\
             @prefix port-props: <http://lv2plug.in/ns/ext/port-props#> .\n\
             @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n\
             @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n\
             \n\
             <http://hph.example.org/lv2/step1#inputGroup>\n\
             \x20   a pg:InputGroup ;\n\
             \x20   lv2:name \"Input\" .\n\
             \n\
             <http://hph.example.org/lv2/step1#outputGroup>\n\
             \x20   a pg:OutputGroup ;\n\
             \x20   lv2:name \"Output\" .\n\
             \n\
             <{PLUGIN_URI}>\n\
             \x20   a lv2:Plugin ;\n\
             \x20   doap:name \"Phase 3 Live Instance Test\" ;\n\
             \x20   lv2:requiredFeature {required_features} ;\n\
             \x20   opts:supportedOption bufs:maxBlockLength ;\n\
             \x20   opts:supportedOption bufs:minBlockLength ;\n\
             \x20   opts:supportedOption bufs:sequenceSize ;\n\
             \x20   lv2:extensionData state:interface ;\n\
             \x20   pg:mainInput <http://hph.example.org/lv2/step1#inputGroup> ;\n\
             \x20   pg:mainOutput <http://hph.example.org/lv2/step1#outputGroup> ;\n\
             \x20   lv2:minorVersion 1 ;\n\
             \x20   lv2:microVersion 0 ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:InputPort , lv2:AudioPort ;\n\
             \x20       lv2:index 0 ;\n\
             \x20       lv2:symbol \"in\" ;\n\
             \x20       lv2:name \"Input\" ;\n\
             \x20       pg:group <http://hph.example.org/lv2/step1#inputGroup> ;\n\
             \x20       lv2:designation pg:left\n\
             \x20   ] ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:OutputPort , lv2:AudioPort ;\n\
             \x20       lv2:index 1 ;\n\
             \x20       lv2:symbol \"out\" ;\n\
             \x20       lv2:name \"Output\" ;\n\
             \x20       pg:group <http://hph.example.org/lv2/step1#outputGroup> ;\n\
             \x20       lv2:designation pg:left\n\
             \x20   ] ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:InputPort , lv2:ControlPort ;\n\
             \x20       lv2:index 2 ;\n\
             \x20       lv2:symbol \"gain\" ;\n\
             \x20       lv2:name \"Gain\" ;\n\
             \x20       lv2:default 0.5 ;\n\
             \x20       lv2:minimum 0.0 ;\n\
             \x20       lv2:maximum 1.0\n\
             \x20   ] ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:OutputPort , lv2:ControlPort ;\n\
             \x20       lv2:index 3 ;\n\
             \x20       lv2:symbol \"latency\" ;\n\
             \x20       lv2:name \"Latency\" ;\n\
             \x20       lv2:designation lv2:latency\n\
             \x20   ] ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:InputPort , atom:AtomPort ;\n\
             \x20       lv2:index 4 ;\n\
             \x20       lv2:symbol \"midiIn\" ;\n\
             \x20       lv2:name \"MIDI In\" ;\n\
             \x20       atom:bufferType atom:Sequence ;\n\
             \x20       atom:supports midi:MidiEvent ;\n\
             \x20       rsz:minimumSize 65536\n\
             \x20   ] ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:OutputPort , atom:AtomPort ;\n\
             \x20       lv2:index 5 ;\n\
             \x20       lv2:symbol \"midiOut\" ;\n\
             \x20       lv2:name \"MIDI Out\" ;\n\
             \x20       atom:bufferType atom:Sequence ;\n\
             \x20       atom:supports midi:MidiEvent ;\n\
             \x20       rsz:asLargeAs \"midiIn\"\n\
             \x20   ] ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:InputPort , lv2:AudioPort ;\n\
             \x20       lv2:index 6 ;\n\
             \x20       lv2:symbol \"inRight\" ;\n\
             \x20       lv2:name \"Input Right\" ;\n\
             \x20       pg:group <http://hph.example.org/lv2/step1#inputGroup> ;\n\
             \x20       lv2:designation pg:right\n\
             \x20   ] ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:OutputPort , lv2:AudioPort ;\n\
             \x20       lv2:index 7 ;\n\
             \x20       lv2:symbol \"outRight\" ;\n\
             \x20       lv2:name \"Output Right\" ;\n\
             \x20       pg:group <http://hph.example.org/lv2/step1#outputGroup> ;\n\
             \x20       lv2:designation pg:right\n\
             \x20   ] ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:OutputPort , lv2:ControlPort ;\n\
             \x20       lv2:index 8 ;\n\
             \x20       lv2:symbol \"meter\" ;\n\
             \x20       lv2:name \"Meter\" ;\n\
             \x20       lv2:minimum 0.0 ;\n\
             \x20       lv2:maximum 1.0\n\
             \x20   ] ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:InputPort , atom:AtomPort ;\n\
             \x20       lv2:index 9 ;\n\
             \x20       lv2:symbol \"chunkIn\" ;\n\
             \x20       lv2:name \"Chunk In\" ;\n\
             \x20       atom:bufferType atom:Chunk\n\
             \x20   ] ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:OutputPort , lv2:ControlPort ;\n\
             \x20       lv2:index 10 ;\n\
             \x20       lv2:symbol \"chunkConnected\" ;\n\
             \x20       lv2:name \"Chunk Connected\" ;\n\
             \x20       lv2:minimum 0.0 ;\n\
             \x20       lv2:maximum 1.0\n\
             \x20   ] ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:InputPort , atom:AtomPort ;\n\
             \x20       lv2:index 11 ;\n\
             \x20       lv2:symbol \"patchIn\" ;\n\
             \x20       lv2:name \"Patch In\" ;\n\
             \x20       atom:bufferType atom:Sequence ;\n\
             \x20       atom:supports patch:Message\n\
             \x20   ] ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:OutputPort , lv2:ControlPort ;\n\
             \x20       lv2:index 12 ;\n\
             \x20       lv2:symbol \"patchConnected\" ;\n\
             \x20       lv2:name \"Patch Connected\" ;\n\
             \x20       lv2:minimum 0.0 ;\n\
             \x20       lv2:maximum 1.0\n\
             \x20   ] ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:OutputPort , lv2:ControlPort ;\n\
             \x20       lv2:index 13 ;\n\
             \x20       lv2:symbol \"portsConnected\" ;\n\
             \x20       lv2:name \"Ports Connected\" ;\n\
             \x20       lv2:minimum 0.0 ;\n\
             \x20       lv2:maximum 14.0\n\
             \x20   ] ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:InputPort , lv2:ControlPort ;\n\
             \x20       lv2:index 14 ;\n\
             \x20       lv2:symbol \"enabled\" ;\n\
             \x20       lv2:name \"Enabled\" ;\n\
             \x20       lv2:default 1.0 ;\n\
             \x20       lv2:minimum 0.0 ;\n\
             \x20       lv2:maximum 1.0 ;\n\
             \x20       lv2:designation lv2:enabled ;\n\
             \x20       lv2:portProperty lv2:toggled , lv2:integer\n\
             \x20   ] ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:InputPort , lv2:ControlPort ;\n\
             \x20       lv2:index 15 ;\n\
             \x20       lv2:symbol \"mode\" ;\n\
             \x20       lv2:name \"Mode\" ;\n\
             \x20       lv2:default 1.0 ;\n\
             \x20       lv2:minimum 0.0 ;\n\
             \x20       lv2:maximum 2.0 ;\n\
             \x20       lv2:portProperty lv2:enumeration , lv2:integer ;\n\
             \x20       lv2:scalePoint [ rdfs:label \"Low\" ; rdf:value 0.0 ] ,\n\
             \x20           [ rdfs:label \"Mid\" ; rdf:value 1.0 ] ,\n\
             \x20           [ rdfs:label \"High\" ; rdf:value 2.0 ]\n\
             \x20   ] ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:InputPort , lv2:ControlPort ;\n\
             \x20       lv2:index 16 ;\n\
             \x20       lv2:symbol \"frequency\" ;\n\
             \x20       lv2:name \"Frequency\" ;\n\
             \x20       lv2:default 440.0 ;\n\
             \x20       lv2:minimum 20.0 ;\n\
             \x20       lv2:maximum 20000.0 ;\n\
             \x20       units:unit [ a units:Hz ;\n\
             \x20           units:symbol \"Hz\" ;\n\
             \x20           units:render \"%f Hz\" ]\n\
             \x20   ] ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:InputPort , lv2:ControlPort ;\n\
             \x20       lv2:index 17 ;\n\
             \x20       lv2:symbol \"hidden\" ;\n\
             \x20       lv2:name \"Hidden\" ;\n\
             \x20       lv2:default 0.5 ;\n\
             \x20       lv2:minimum 0.0 ;\n\
             \x20       lv2:maximum 1.0 ;\n\
             \x20       lv2:portProperty port-props:notOnGUI\n\
             \x20   ] ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:InputPort , lv2:ControlPort ;\n\
             \x20       lv2:index 18 ;\n\
             \x20       lv2:symbol \"trigger\" ;\n\
             \x20       lv2:name \"Trigger\" ;\n\
             \x20       lv2:default 0.0 ;\n\
             \x20       lv2:minimum 0.0 ;\n\
             \x20       lv2:maximum 1.0 ;\n\
             \x20       lv2:portProperty port-props:trigger , port-props:notAutomatic\n\
             \x20   ] ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:InputPort , lv2:ControlPort ;\n\
             \x20       lv2:index 19 ;\n\
             \x20       lv2:symbol \"steps\" ;\n\
             \x20       lv2:name \"Steps\" ;\n\
             \x20       lv2:default 3.0 ;\n\
             \x20       lv2:minimum 0.0 ;\n\
             \x20       lv2:maximum 7.0 ;\n\
             \x20       port-props:rangeSteps 7\n\
             \x20   ] ;\n\
             \x20   lv2:binary <{binary_uri}> .\n"
        ),
    )?;

    Ok(TempLv2Bundle { dir })
}
