use crate::cli::{load_plugin_bundle, ScanFormat};
use anyhow::Result;
use hph_core::{PluginDescriptorInfo, PluginFormat};
use serde::Serialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const MAX_SCAN_DEPTH: usize = 6;

#[derive(Debug, Serialize)]
pub struct ScannedBundle {
    pub format: PluginFormat,
    pub name: String,
    pub path: PathBuf,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<PluginDescriptorInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ScanOutput {
    pub search_paths: Vec<PathBuf>,
    pub total_bundles: usize,
    pub bundles: Vec<ScannedBundle>,
}

fn format_from_scan(filter: ScanFormat) -> PluginFormat {
    match filter {
        ScanFormat::Clap => PluginFormat::Clap,
        ScanFormat::Vst3 => PluginFormat::Vst3,
        ScanFormat::Au => PluginFormat::AuV2,
        ScanFormat::Lv2 => PluginFormat::Lv2,
    }
}

fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

fn env_search_paths(var: &str) -> Vec<PathBuf> {
    match std::env::var_os(var) {
        Some(val) => std::env::split_paths(&val)
            .filter(|p| !p.as_os_str().is_empty())
            .collect(),
        None => Vec::new(),
    }
}

fn default_dirs_for_format(format: PluginFormat) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let home = home_dir();

    match format {
        PluginFormat::Clap => {
            dirs.extend(env_search_paths("CLAP_PATH"));
            #[cfg(target_os = "macos")]
            {
                if let Some(h) = &home {
                    dirs.push(h.join("Library/Audio/Plug-Ins/CLAP"));
                }
                dirs.push(PathBuf::from("/Library/Audio/Plug-Ins/CLAP"));
            }
            #[cfg(target_os = "linux")]
            {
                if let Some(h) = &home {
                    dirs.push(h.join(".clap"));
                }
                dirs.push(PathBuf::from("/usr/lib/clap"));
                dirs.push(PathBuf::from("/usr/local/lib/clap"));
            }
            #[cfg(target_os = "windows")]
            {
                if let Some(local) = std::env::var_os("LOCALAPPDATA") {
                    dirs.push(PathBuf::from(local).join("Programs/Common/CLAP"));
                }
                if let Some(common) = std::env::var_os("COMMONPROGRAMFILES") {
                    dirs.push(PathBuf::from(common).join("CLAP"));
                }
            }
        }
        PluginFormat::Vst3 => {
            dirs.extend(env_search_paths("VST3_PATH"));
            #[cfg(target_os = "macos")]
            {
                if let Some(h) = &home {
                    dirs.push(h.join("Library/Audio/Plug-Ins/VST3"));
                }
                dirs.push(PathBuf::from("/Library/Audio/Plug-Ins/VST3"));
            }
            #[cfg(target_os = "linux")]
            {
                if let Some(h) = &home {
                    dirs.push(h.join(".vst3"));
                }
                dirs.push(PathBuf::from("/usr/lib/vst3"));
                dirs.push(PathBuf::from("/usr/local/lib/vst3"));
            }
            #[cfg(target_os = "windows")]
            {
                if let Some(local) = std::env::var_os("LOCALAPPDATA") {
                    dirs.push(PathBuf::from(local).join("Programs/Common/VST3"));
                }
                if let Some(common) = std::env::var_os("COMMONPROGRAMFILES") {
                    dirs.push(PathBuf::from(common).join("VST3"));
                }
            }
        }
        PluginFormat::AuV2 => {
            #[cfg(target_os = "macos")]
            {
                if let Some(h) = &home {
                    dirs.push(h.join("Library/Audio/Plug-Ins/Components"));
                }
                dirs.push(PathBuf::from("/Library/Audio/Plug-Ins/Components"));
            }
        }
        PluginFormat::Lv2 => {
            dirs.extend(env_search_paths("LV2_PATH"));
            #[cfg(target_os = "macos")]
            {
                if let Some(h) = &home {
                    dirs.push(h.join(".lv2"));
                    dirs.push(h.join("Library/Audio/Plug-Ins/LV2"));
                }
                dirs.push(PathBuf::from("/Library/Audio/Plug-Ins/LV2"));
                dirs.push(PathBuf::from("/usr/local/lib/lv2"));
                dirs.push(PathBuf::from("/usr/lib/lv2"));
            }
            #[cfg(target_os = "linux")]
            {
                if let Some(h) = &home {
                    dirs.push(h.join(".lv2"));
                }
                dirs.push(PathBuf::from("/usr/local/lib/lv2"));
                dirs.push(PathBuf::from("/usr/lib/lv2"));
            }
            #[cfg(target_os = "windows")]
            {
                if let Some(appdata) = std::env::var_os("APPDATA") {
                    dirs.push(PathBuf::from(appdata).join("LV2"));
                }
                if let Some(common) = std::env::var_os("COMMONPROGRAMFILES") {
                    dirs.push(PathBuf::from(common).join("LV2"));
                }
            }
        }
    }

    let _ = home;
    dirs
}

fn detect_bundle_format(path: &Path) -> Option<PluginFormat> {
    let ext = path.extension()?.to_str()?;
    if ext.eq_ignore_ascii_case("clap") {
        Some(PluginFormat::Clap)
    } else if ext.eq_ignore_ascii_case("vst3") {
        Some(PluginFormat::Vst3)
    } else if ext.eq_ignore_ascii_case("lv2")
        && path.is_dir()
        && path.join("manifest.ttl").is_file()
    {
        Some(PluginFormat::Lv2)
    } else {
        #[cfg(target_os = "macos")]
        if ext.eq_ignore_ascii_case("component") && path.is_dir() {
            return Some(PluginFormat::AuV2);
        }
        None
    }
}

fn walk_dir(
    dir: &Path,
    depth: usize,
    format_filter: Option<PluginFormat>,
    visited_dirs: &mut HashSet<PathBuf>,
    seen_bundles: &mut HashSet<PathBuf>,
    out: &mut Vec<ScannedBundle>,
    probe: bool,
) {
    if depth > MAX_SCAN_DEPTH || !dir.is_dir() {
        return;
    }

    let canon_dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if !visited_dirs.insert(canon_dir) {
        return;
    }

    // If the root itself is a plugin bundle, record it and don't descend.
    if let Some(fmt) = detect_bundle_format(dir) {
        record_bundle(dir, fmt, format_filter, seen_bundles, out, probe);
        return;
    }

    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(fmt) = detect_bundle_format(&path) {
            record_bundle(&path, fmt, format_filter, seen_bundles, out, probe);
        } else if path.is_dir() {
            walk_dir(
                &path,
                depth + 1,
                format_filter,
                visited_dirs,
                seen_bundles,
                out,
                probe,
            );
        }
    }
}

fn record_bundle(
    path: &Path,
    format: PluginFormat,
    format_filter: Option<PluginFormat>,
    seen_bundles: &mut HashSet<PathBuf>,
    out: &mut Vec<ScannedBundle>,
    probe: bool,
) {
    if format_filter.is_some_and(|want| want != format) {
        return;
    }
    let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if !seen_bundles.insert(key) {
        return;
    }

    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();

    let (plugins, load_error) = if probe {
        match load_plugin_bundle(path) {
            Ok(bundle) => (bundle.descriptors(), None),
            Err(err) => (Vec::new(), Some(err.to_string())),
        }
    } else {
        (Vec::new(), None)
    };

    out.push(ScannedBundle {
        format,
        name,
        path: path.to_path_buf(),
        plugins,
        load_error,
    });
}

fn format_rank(format: PluginFormat) -> u8 {
    match format {
        PluginFormat::Clap => 0,
        PluginFormat::Vst3 => 1,
        PluginFormat::AuV2 => 2,
        PluginFormat::Lv2 => 3,
    }
}

fn format_tag(format: PluginFormat) -> &'static str {
    match format {
        PluginFormat::Clap => "CLAP",
        PluginFormat::Vst3 => "VST3",
        PluginFormat::AuV2 => "AUv2",
        PluginFormat::Lv2 => "LV2",
    }
}

pub fn scan_plugins(
    format: Option<ScanFormat>,
    custom_paths: &[PathBuf],
    probe: bool,
) -> ScanOutput {
    let format_filter = format.map(format_from_scan);
    let formats: Vec<PluginFormat> = match format_filter {
        Some(f) => vec![f],
        None => {
            #[cfg(target_os = "macos")]
            {
                vec![
                    PluginFormat::Clap,
                    PluginFormat::Vst3,
                    PluginFormat::AuV2,
                    PluginFormat::Lv2,
                ]
            }
            #[cfg(not(target_os = "macos"))]
            {
                vec![PluginFormat::Clap, PluginFormat::Vst3, PluginFormat::Lv2]
            }
        }
    };

    let mut search_paths = Vec::new();
    let mut seen_search = HashSet::new();
    if custom_paths.is_empty() {
        for fmt in formats {
            for dir in default_dirs_for_format(fmt) {
                if seen_search.insert(dir.clone()) {
                    search_paths.push(dir);
                }
            }
        }
    } else {
        for dir in custom_paths {
            if seen_search.insert(dir.clone()) {
                search_paths.push(dir.clone());
            }
        }
    }

    let mut visited_dirs = HashSet::new();
    let mut seen_bundles = HashSet::new();
    let mut bundles = Vec::new();

    for dir in &search_paths {
        if let Some(fmt) = detect_bundle_format(dir) {
            record_bundle(
                dir,
                fmt,
                format_filter,
                &mut seen_bundles,
                &mut bundles,
                probe,
            );
        } else {
            walk_dir(
                dir,
                0,
                format_filter,
                &mut visited_dirs,
                &mut seen_bundles,
                &mut bundles,
                probe,
            );
        }
    }

    bundles.sort_by(|a, b| {
        format_rank(a.format)
            .cmp(&format_rank(b.format))
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
            .then_with(|| a.path.cmp(&b.path))
    });

    let total_bundles = bundles.len();
    ScanOutput {
        search_paths,
        total_bundles,
        bundles,
    }
}

pub fn run_scan(
    format: Option<ScanFormat>,
    custom_paths: &[PathBuf],
    probe: bool,
    json_output: bool,
) -> Result<()> {
    let out = scan_plugins(format, custom_paths, probe);

    if json_output {
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        println!("=== Discovered Audio Plugins ({}) ===", out.total_bundles);
        if out.bundles.is_empty() {
            println!("  (no plugins found)");
        } else {
            for b in &out.bundles {
                println!(
                    "  [{:<4}] {}  ({})",
                    format_tag(b.format),
                    b.name,
                    b.path.display()
                );
                if let Some(err) = &b.load_error {
                    println!("         [LOAD ERROR] {err}");
                }
                for p in &b.plugins {
                    println!(
                        "         - {} [id: {}] (vendor: {}, v{})",
                        p.name, p.id, p.vendor, p.version
                    );
                }
            }
        }
    }

    Ok(())
}
