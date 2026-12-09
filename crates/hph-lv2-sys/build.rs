//! Locate the native `lilv` library when the `system-lilv` feature is enabled.
//!
//! Native builds use the platform package manager:
//! - Windows: vcpkg (`vcpkg install lilv:x64-windows`, `VCPKG_ROOT` set)
//! - Linux/macOS: pkg-config (`lilv-0.pc`)
//!
//! Cross-compiles are skipped here: `cargo check --target ...` should still
//! type-check the LV2 code without requiring the target system's libraries.

use std::env;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=VCPKG_ROOT");
    println!("cargo:rerun-if-env-changed=VCPKG_TARGET_TRIPLET");
    println!("cargo:rerun-if-env-changed=VCPKGRS_TRIPLET");
    println!("cargo:rerun-if-env-changed=VCPKGRS_DYNAMIC");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");

    if env::var_os("CARGO_FEATURE_SYSTEM_LILV").is_none() {
        return;
    }

    let host = env::var("HOST").unwrap_or_default();
    let target = env::var("TARGET").unwrap_or_default();
    if host != target {
        println!(
            "cargo:warning=skipping native lilv linkage while cross-compiling {target} on {host}"
        );
        return;
    }

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    match target_os.as_str() {
        "windows" => {
            let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
            let default_triplet = match arch.as_str() {
                "x86_64" => "x64-windows",
                "aarch64" => "arm64-windows",
                "x86" => "x86-windows",
                other => {
                    panic!("LV2 does not have a vcpkg triplet mapping for target arch {other}")
                }
            };
            let triplet = env::var("VCPKG_TARGET_TRIPLET")
                .or_else(|_| env::var("VCPKGRS_TRIPLET"))
                .unwrap_or_else(|_| default_triplet.to_string());

            // The plain `*-windows` triplets are dynamic. The vcpkg Rust helper
            // requires this opt-in before it will link against their DLLs.
            if triplet.ends_with("-windows") && !triplet.contains("-static") {
                env::set_var("VCPKGRS_DYNAMIC", "1");
            }

            if let Err(error) = vcpkg::Config::new()
                .target_triplet(&triplet)
                .find_package("lilv")
            {
                panic!(
                    "failed to locate lilv via vcpkg triplet {triplet}: {error}. \
                     Install it with `vcpkg install lilv:{triplet}` and set VCPKG_ROOT."
                );
            }
        }
        "linux" | "macos" => {
            if let Err(error) = pkg_config::Config::new()
                .atleast_version("0.24.0")
                .probe("lilv-0")
            {
                panic!(
                    "failed to locate lilv-0 via pkg-config: {error}. \
                     Install the system lilv development package and make sure pkg-config can find lilv-0.pc."
                );
            }
        }
        _ => {
            println!(
                "cargo:warning=LV2 native linking is not configured for target OS {target_os}; \
                 discovery will report unsupported"
            );
        }
    }
}
