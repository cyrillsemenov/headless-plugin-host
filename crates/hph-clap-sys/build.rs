use std::path::PathBuf;

fn main() {
    let manifest_dir = match std::env::var("CARGO_MANIFEST_DIR") {
        Ok(dir) => PathBuf::from(dir),
        Err(err) => panic!("CARGO_MANIFEST_DIR must be set: {err}"),
    };
    let clap_include = match manifest_dir.join("../../lib/clap/include").canonicalize() {
        Ok(p) => p,
        Err(err) => panic!(
            "lib/clap submodule must be initialized at ../../lib/clap (run: `git submodule update --init --recursive`): {err}"
        ),
    };

    let clap_header = clap_include.join("clap/clap.h");
    assert!(
        clap_header.exists(),
        "Expected CLAP header at {} (run: `git submodule update --init --recursive`)",
        clap_header.display()
    );

    println!("cargo:include={}", clap_include.display());
    println!("cargo:rerun-if-changed={}", clap_header.display());
}
