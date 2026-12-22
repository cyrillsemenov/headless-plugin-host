//! Statically compiles the vendored LV2 C stack (`lilv`, `sratom`, `sord`,
//! `serd`, `zix`) against the vendored `lv2` headers using `cc`.
//!
//! This gives `hph` zero-runtime-dependency LV2 support out of the box on
//! macOS (including Universal builds), Linux, and Windows without requiring
//! `pkg-config`, `vcpkg`, `meson`, or a system `lilv` installation.

use std::env;
use std::path::{Path, PathBuf};

fn require_submodule(lib_root: &Path, name: &str, sentinel: &str) -> PathBuf {
    let dir = lib_root.join(name);
    let check = dir.join(sentinel);
    assert!(
        check.exists(),
        "Expected vendored LV2 submodule at {} (run: `git submodule update --init --recursive`)",
        check.display()
    );
    dir
}

fn base_build(target_os: &str) -> cc::Build {
    let mut build = cc::Build::new();
    build.warnings(false);

    if build.get_compiler().is_like_msvc() {
        build.flag("/std:c11");
        build.define("_CRT_SECURE_NO_WARNINGS", None);
        build.define("WIN32_LEAN_AND_MEAN", None);
        build.define("NOMINMAX", None);
    } else {
        build.flag("-std=c99");
        match target_os {
            "macos" => {
                build.define("_DARWIN_C_SOURCE", None);
                build.define("HAVE_POSIX_FADVISE", "0");
            }
            "linux" => {
                build.define("_GNU_SOURCE", None);
                build.define("_POSIX_C_SOURCE", "200809L");
                build.define("_XOPEN_SOURCE", "600");
            }
            _ => {}
        }
    }

    build
        .define("ZIX_STATIC", None)
        .define("SERD_STATIC", None)
        .define("SORD_STATIC", None)
        .define("SRATOM_STATIC", None)
        .define("LILV_STATIC", None);

    build
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let manifest_dir = match env::var("CARGO_MANIFEST_DIR") {
        Ok(dir) => PathBuf::from(dir),
        Err(err) => panic!("CARGO_MANIFEST_DIR must be set by Cargo: {err}"),
    };
    let lib_root = manifest_dir.join("../../lib");

    let zix = require_submodule(&lib_root, "zix", "include/zix/zix.h");
    let serd = require_submodule(&lib_root, "serd", "include/serd/serd.h");
    let sord = require_submodule(&lib_root, "sord", "include/sord/sord.h");
    let sratom = require_submodule(&lib_root, "sratom", "include/sratom/sratom.h");
    let lv2 = require_submodule(&lib_root, "lv2", "include/lv2/core/lv2.h");
    let lilv = require_submodule(&lib_root, "lilv", "include/lilv/lilv.h");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();

    // Compile in dependency order (dependents first) so GNU ld on Linux
    // resolves static archive symbols in a single pass:
    //   hph_lilv -> hph_sratom -> hph_sord -> hph_serd -> hph_zix

    // 1. lilv
    {
        let mut b = base_build(&target_os);
        b.define("LILV_INTERNAL", None)
            .include(lilv.join("include"))
            .include(lilv.join("src"))
            .include(lv2.join("include"))
            .include(sratom.join("include"))
            .include(sord.join("include"))
            .include(serd.join("include"))
            .include(zix.join("include"));

        for file in [
            "src/collections.c",
            "src/dylib.c",
            "src/instance.c",
            "src/lib.c",
            "src/load_skimmer.c",
            "src/node.c",
            "src/node_hash.c",
            "src/node_skimmer.c",
            "src/plugin.c",
            "src/pluginclass.c",
            "src/port.c",
            "src/query.c",
            "src/scalepoint.c",
            "src/state.c",
            "src/string_util.c",
            "src/syntax_skimmer.c",
            "src/sys_util.c",
            "src/type_skimmer.c",
            "src/ui.c",
            "src/uris.c",
            "src/world.c",
        ] {
            b.file(lilv.join(file));
        }
        b.compile("hph_lilv");
    }

    // 2. sratom
    {
        let mut b = base_build(&target_os);
        b.define("SRATOM_INTERNAL", None)
            .include(sratom.join("include"))
            .include(lv2.join("include"))
            .include(sord.join("include"))
            .include(serd.join("include"))
            .include(zix.join("include"))
            .file(sratom.join("src/sratom.c"));
        b.compile("hph_sratom");
    }

    // 3. sord
    {
        let mut b = base_build(&target_os);
        b.define("SORD_INTERNAL", None)
            .define("SORD_NO_DEFAULT_CONFIG", None)
            .include(sord.join("include"))
            .include(sord.join("src"))
            .include(serd.join("include"))
            .include(zix.join("include"))
            .file(sord.join("src/sord.c"))
            .file(sord.join("src/syntax.c"));
        b.compile("hph_sord");
    }

    // 4. serd
    {
        let mut b = base_build(&target_os);
        b.define("SERD_INTERNAL", None)
            .include(serd.join("include"))
            .include(serd.join("src"));
        for file in [
            "src/base64.c",
            "src/byte_source.c",
            "src/env.c",
            "src/n3.c",
            "src/node.c",
            "src/read_utf8.c",
            "src/reader.c",
            "src/string.c",
            "src/system.c",
            "src/uri.c",
            "src/writer.c",
        ] {
            b.file(serd.join(file));
        }
        b.compile("hph_serd");
    }

    // 5. zix
    {
        let mut b = base_build(&target_os);
        b.define("ZIX_INTERNAL", None)
            .include(zix.join("include"))
            .include(zix.join("src"));
        for file in [
            "src/allocator.c",
            "src/btree.c",
            "src/bump_allocator.c",
            "src/digest.c",
            "src/errno_status.c",
            "src/filesystem.c",
            "src/hash.c",
            "src/path.c",
            "src/ring.c",
            "src/status.c",
            "src/string_view.c",
            "src/system.c",
            "src/tree.c",
        ] {
            b.file(zix.join(file));
        }

        match target_os.as_str() {
            "windows" => {
                for file in [
                    "src/win32/environment_win32.c",
                    "src/win32/filesystem_win32.c",
                    "src/win32/system_win32.c",
                    "src/win32/win32_util.c",
                    "src/win32/sem_win32.c",
                    "src/win32/thread_win32.c",
                ] {
                    b.file(zix.join(file));
                }
            }
            "macos" => {
                for file in [
                    "src/posix/environment_posix.c",
                    "src/posix/filesystem_posix.c",
                    "src/posix/system_posix.c",
                    "src/darwin/sem_darwin.c",
                    "src/posix/thread_posix.c",
                ] {
                    b.file(zix.join(file));
                }
            }
            _ => {
                for file in [
                    "src/posix/environment_posix.c",
                    "src/posix/filesystem_posix.c",
                    "src/posix/system_posix.c",
                    "src/posix/sem_posix.c",
                    "src/posix/thread_posix.c",
                ] {
                    b.file(zix.join(file));
                }
            }
        }
        b.compile("hph_zix");
    }

    if target_os == "linux" {
        println!("cargo:rustc-link-lib=dl");
        println!("cargo:rustc-link-lib=m");
        println!("cargo:rustc-link-lib=pthread");
    }
}
