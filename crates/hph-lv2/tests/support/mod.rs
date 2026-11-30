//! Shared fixtures for real-`lilv` LV2 integration tests.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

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

fn built_library() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let name = library_name();

    if let Ok(exe) = env::current_exe() {
        if let Some(profile_dir) = exe.parent().and_then(Path::parent) {
            let candidate = profile_dir.join(name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
        if let Some(deps_dir) = exe.parent() {
            let candidate = deps_dir.join(name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    let target_dir = match env::var_os("CARGO_TARGET_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => workspace_root()?.join("target"),
    };
    let candidate = target_dir.join("debug").join(name);
    if candidate.is_file() {
        return Ok(candidate);
    }

    Err(format!(
        "hph-lv2-test-plugin output was not found at {}",
        candidate.display()
    )
    .into())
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
        Some(feature) => format!("urid:map , urid:unmap , <{feature}>"),
        None => "urid:map , urid:unmap".to_string(),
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
             \n\
             <{PLUGIN_URI}>\n\
             \x20   a lv2:Plugin ;\n\
             \x20   doap:name \"Phase 3 Live Instance Test\" ;\n\
             \x20   lv2:requiredFeature {required_features} ;\n\
             \x20   lv2:minorVersion 1 ;\n\
             \x20   lv2:microVersion 0 ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:InputPort , lv2:AudioPort ;\n\
             \x20       lv2:index 0 ;\n\
             \x20       lv2:symbol \"in\" ;\n\
             \x20       lv2:name \"Input\"\n\
             \x20   ] ;\n\
             \x20   lv2:port [\n\
             \x20       a lv2:OutputPort , lv2:AudioPort ;\n\
             \x20       lv2:index 1 ;\n\
             \x20       lv2:symbol \"out\" ;\n\
             \x20       lv2:name \"Output\"\n\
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
             \x20   lv2:binary <{binary_uri}> .\n"
        ),
    )?;

    Ok(TempLv2Bundle { dir })
}
