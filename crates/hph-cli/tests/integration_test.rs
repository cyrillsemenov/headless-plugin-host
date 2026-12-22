use hph_clap::ClapBundle;
use hph_core::*;
use hph_dsp::*;
use hph_validate::*;
use std::path::PathBuf;

fn mock_plugin_path() -> PathBuf {
    #[cfg(target_os = "macos")]
    let filename = "libhph_mock_plugin.dylib";
    #[cfg(target_os = "linux")]
    let filename = "libhph_mock_plugin.so";
    #[cfg(target_os = "windows")]
    let filename = "hph_mock_plugin.dll";

    // First check alongside the current test executable (handles cross-compiled target/<triple>/debug/)
    if let Ok(exe) = std::env::current_exe() {
        if let Some(deps_dir) = exe.parent() {
            if let Some(profile_dir) = deps_dir.parent() {
                let candidate = profile_dir.join(filename);
                if candidate.exists() {
                    return candidate;
                }
            }
        }
    }

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let target_dir = manifest_dir.join("../../target/debug");
    target_dir.join(filename)
}

#[test]
fn integration_full_pipeline_on_mock_clap_plugin() {
    let dylib = mock_plugin_path();
    if !dylib.exists() {
        // Build mock plugin if not already present
        let status = std::process::Command::new("cargo")
            .args(["build", "-p", "hph-mock-plugin"])
            .status()
            .expect("Failed to invoke cargo build");
        assert!(status.success());
    }

    let bundle = load_bundle_with_loaders(&dylib, &[ClapBundle::LOADER])
        .expect("Should load mock CLAP dylib");
    assert_eq!(bundle.format(), PluginFormat::Clap);
    assert_eq!(bundle.descriptors().len(), 1);
    assert_eq!(bundle.descriptors()[0].id, "com.hph.mock-filter-saturator");

    let mut plugin = bundle
        .create_instance(None)
        .expect("Should instantiate mock plugin");

    // 1. Run full validation suite
    let val_report = run_full_validation(&mut *plugin, 48000.0);
    assert_eq!(
        val_report.failed_checks, 0,
        "Expected 0 failed validation checks, got: {:#?}",
        val_report.checks
    );
    assert_eq!(val_report.passed_checks, 9);
    assert!(
        val_report.checks[5].details.contains("Hot(+24dB) Gain=")
            && val_report.checks[5].details.contains("Recovery delta="),
        "Expected Check #6 to report +24 dBFS overload & recovery telemetry, got: {}",
        val_report.checks[5].details
    );
    assert!(
        val_report.checks[8]
            .details
            .contains("clap.state-context (3 contexts)"),
        "Expected Check #9 to verify clap.state-context, got: {}",
        val_report.checks[8].details
    );
    assert!(
        val_report.checks[8]
            .details
            .contains("clap.context-menu (1 items)"),
        "Expected Check #9 to verify clap.context-menu, got: {}",
        val_report.checks[8].details
    );

    // 2. Render saturated 1 kHz sine and check 4x True-Peak & THD+N
    let sr = 48000.0;
    let n = 48000;
    let sine = generate_signal(
        &SignalSpec::Sine {
            freq_hz: 1000.0,
            amplitude: 0.7,
            phase_rad: 0.0,
        },
        sr,
        n,
    );
    let in_bufs = vec![sine.clone(), sine];
    let drive_ev = [ProcessEvent::ParamValue {
        sample_offset: 0,
        param_id: 102, // Saturation Drive
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value: 0.75,
    }];

    plugin.activate(sr, 1, 512).unwrap();
    plugin.start_processing().unwrap();
    plugin.reset();
    let (out_bufs, _, rt_stats) =
        process_audio_stream(&mut *plugin, &in_bufs, 2, n, 256, &drive_ev).unwrap();
    plugin.stop_processing();
    plugin.deactivate();

    assert_eq!(rt_stats.alloc_calls, 0);
    let meter = analyze_buffer_4x(&out_bufs[0]);
    assert!(meter.true_peak_4x_dbtp > -6.0 && meter.true_peak_4x_dbtp < 1.0);
    assert_eq!(meter.nan_count, 0);

    let thdn = analyze_thdn(&out_bufs[0][4096..], sr, 1000.0);
    assert!(
        thdn.thd_percent > 5.0,
        "Expected saturation drive to produce >5% THD, got {}",
        thdn.thd_percent
    );

    // 3. Benchmark DSP (and Win32/X11 GUI when on Windows or Linux with DISPLAY; macOS AppKit requires main thread)
    let include_gui = cfg!(target_os = "windows")
        || (cfg!(target_os = "linux") && std::env::var_os("DISPLAY").is_some());
    let bench = run_benchmarks(&mut *plugin, &[48000.0], &[128, 256], 25, include_gui).unwrap();
    assert_eq!(bench.dsp_configs.len(), 2);
    assert!(bench.dsp_configs[0].realtime_speedup_x > 10.0);
    if include_gui {
        let gui_bench = bench.gui_benchmark.expect("Expected GUI benchmark report");
        assert!(gui_bench.supported);
        assert_eq!(gui_bench.initial_size, (480, 300));
    }

    // 4. Run seeded Fuzz Torture Suite (including corrupted state loads)
    let fuzz_rep = run_fuzz_torture(
        &mut *plugin,
        &FuzzConfig {
            seed: 0x1234_5678_9ABC_DEF0,
            iterations: 100,
            max_block_size: 512,
            corrupt_state: true,
        },
    );
    assert!(
        fuzz_rep.passed,
        "Expected fuzz torture suite to pass on mock plugin, failures: {:#?}",
        fuzz_rep.failures
    );
    assert_eq!(fuzz_rep.nan_inf_samples, 0);
    assert_eq!(fuzz_rep.runaway_samples, 0);
    assert!(fuzz_rep.state_mutations_tested > 0);
}

#[test]
fn lv2_feature_uses_lv2_format_identifier() {
    assert_eq!(hph_lv2::FORMAT, PluginFormat::Lv2);
    assert_eq!(hph_lv2::Lv2Bundle::LOADER.format, PluginFormat::Lv2);
    assert!(hph_lv2::Lv2Bundle::LOADER
        .matches_path(std::path::Path::new("/plugins/Test.lv2/manifest.ttl")));
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[test]
fn hph_inspect_discovers_lv2_bundle_by_uri() {
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../hph-lv2/tests/fixtures/phase2.lv2");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hph"))
        .arg("--json")
        .arg("inspect")
        .arg(&fixture)
        .arg("--id")
        .arg("http://hph.example.org/lv2/phase2#gain")
        .output()
        .expect("Failed to run hph inspect");

    assert!(
        output.status.success(),
        "hph inspect failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("http://hph.example.org/lv2/phase2#gain"),
        "Missing LV2 URI in output: {stdout}"
    );
    assert!(
        stdout.contains("Phase 2 Test Gain"),
        "Missing LV2 name in output: {stdout}"
    );
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
#[test]
fn hph_inspect_reports_lv2_as_unsupported_without_system_lilv() {
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../hph-lv2/tests/fixtures/phase2.lv2");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hph"))
        .arg("inspect")
        .arg(&fixture)
        .output()
        .expect("Failed to run hph inspect");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("LV2 discovery is not supported"),
        "Expected explicit unsupported error, got: {stderr}"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[path = "../../hph-lv2/tests/support/mod.rs"]
mod lv2_support;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[test]
fn hph_render_applies_lv2_param_event() {
    let bundle = match lv2_support::temp_bundle(None) {
        Ok(bundle) => bundle,
        Err(err) => panic!("failed to create LV2 test bundle: {err}"),
    };

    let output = match std::process::Command::new(env!("CARGO_BIN_EXE_hph"))
        .arg("render")
        .arg(&bundle.dir)
        .arg("--id")
        .arg(lv2_support::PLUGIN_URI)
        .arg("--param")
        .arg("2=0.75")
        .arg("--amp")
        .arg("1.0")
        .arg("--duration")
        .arg("0.05")
        .arg("--json")
        .output()
    {
        Ok(output) => output,
        Err(err) => panic!("failed to run hph render: {err}"),
    };

    assert!(
        output.status.success(),
        "hph render failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    let report: serde_json::Value = match serde_json::from_str(&stdout) {
        Ok(report) => report,
        Err(err) => panic!("hph render emitted invalid JSON: {err}\n{stdout}"),
    };
    let peak = report
        .get("channels")
        .and_then(|channels| channels.get(0))
        .and_then(|channel| channel.get("sample_peak_linear"))
        .and_then(serde_json::Value::as_f64)
        .unwrap_or_else(|| panic!("missing sample_peak_linear in render JSON: {stdout}"));
    assert!(
        (peak - 0.75).abs() < 1e-6,
        "unexpected render peak {peak}: {stdout}"
    );

    let alloc_calls = report
        .get("rt_allocs")
        .and_then(|stats| stats.get("alloc_calls"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_else(|| panic!("missing rt_allocs.alloc_calls in render JSON: {stdout}"));
    assert_eq!(alloc_calls, 0, "unexpected RT allocations: {stdout}");
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[test]
fn hph_inspect_reports_lv2_midi_note_ports() {
    let bundle = match lv2_support::temp_bundle(None) {
        Ok(bundle) => bundle,
        Err(err) => panic!("failed to create LV2 test bundle: {err}"),
    };

    let output = match std::process::Command::new(env!("CARGO_BIN_EXE_hph"))
        .arg("--json")
        .arg("inspect")
        .arg(&bundle.dir)
        .arg("--id")
        .arg(lv2_support::PLUGIN_URI)
        .output()
    {
        Ok(output) => output,
        Err(err) => panic!("failed to run hph inspect: {err}"),
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "hph inspect failed: {}\n{stdout}",
        String::from_utf8_lossy(&output.stderr)
    );

    let report: serde_json::Value = match serde_json::from_str(&stdout) {
        Ok(report) => report,
        Err(err) => panic!("hph inspect emitted invalid JSON: {err}\n{stdout}"),
    };
    let note_ports = report
        .get("note_ports")
        .and_then(serde_json::Value::as_array)
        .unwrap_or_else(|| panic!("missing note_ports in inspect JSON: {stdout}"));

    let midi_in = note_ports
        .iter()
        .find(|port| port.get("is_input").and_then(serde_json::Value::as_bool) == Some(true))
        .unwrap_or_else(|| panic!("missing MIDI input note port: {stdout}"));
    assert_eq!(
        midi_in.get("id").and_then(serde_json::Value::as_u64),
        Some(4),
        "unexpected MIDI input port id: {stdout}"
    );
    assert_eq!(
        midi_in.get("index").and_then(serde_json::Value::as_u64),
        Some(4),
        "unexpected MIDI input port index: {stdout}"
    );
    assert_eq!(
        midi_in
            .get("supported_dialects")
            .and_then(serde_json::Value::as_u64),
        Some(1),
        "unexpected MIDI input dialects: {stdout}"
    );
    assert_eq!(
        midi_in
            .get("preferred_dialect")
            .and_then(serde_json::Value::as_u64),
        Some(1),
        "unexpected MIDI input preferred dialect: {stdout}"
    );

    let midi_out = note_ports
        .iter()
        .find(|port| port.get("is_input").and_then(serde_json::Value::as_bool) == Some(false))
        .unwrap_or_else(|| panic!("missing MIDI output note port: {stdout}"));
    assert_eq!(
        midi_out.get("id").and_then(serde_json::Value::as_u64),
        Some(5),
        "unexpected MIDI output port id: {stdout}"
    );
    assert_eq!(
        midi_out.get("index").and_then(serde_json::Value::as_u64),
        Some(5),
        "unexpected MIDI output port index: {stdout}"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[test]
fn hph_render_dispatches_lv2_note_event() {
    let bundle = match lv2_support::temp_bundle(None) {
        Ok(bundle) => bundle,
        Err(err) => panic!("failed to create LV2 test bundle: {err}"),
    };

    let output = match std::process::Command::new(env!("CARGO_BIN_EXE_hph"))
        .arg("render")
        .arg(&bundle.dir)
        .arg("--id")
        .arg(lv2_support::PLUGIN_URI)
        .arg("--note")
        .arg("60")
        .arg("--duration")
        .arg("0.05")
        .arg("--json")
        .output()
    {
        Ok(output) => output,
        Err(err) => panic!("failed to run hph render: {err}"),
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "hph render --note failed: {}\n{stdout}",
        String::from_utf8_lossy(&output.stderr)
    );

    let report: serde_json::Value = match serde_json::from_str(&stdout) {
        Ok(report) => report,
        Err(err) => panic!("hph render emitted invalid JSON: {err}\n{stdout}"),
    };
    assert!(
        report
            .get("channels")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|channels| !channels.is_empty()),
        "render --note produced no channels: {stdout}"
    );
    assert_eq!(
        report
            .get("rt_allocs")
            .and_then(|stats| stats.get("alloc_calls"))
            .and_then(serde_json::Value::as_u64),
        Some(0),
        "unexpected RT allocations: {stdout}"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[test]
fn hph_validate_exercises_lv2_state() {
    let bundle = match lv2_support::temp_bundle(None) {
        Ok(bundle) => bundle,
        Err(err) => panic!("failed to create LV2 test bundle: {err}"),
    };

    let output = match std::process::Command::new(env!("CARGO_BIN_EXE_hph"))
        .arg("--json")
        .arg("validate")
        .arg(&bundle.dir)
        .arg("--id")
        .arg(lv2_support::PLUGIN_URI)
        .output()
    {
        Ok(output) => output,
        Err(err) => panic!("failed to run hph validate: {err}"),
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "hph validate failed: {}\n{stdout}",
        String::from_utf8_lossy(&output.stderr)
    );

    let report: serde_json::Value = match serde_json::from_str(&stdout) {
        Ok(report) => report,
        Err(err) => panic!("hph validate emitted invalid JSON: {err}\n{stdout}"),
    };
    let state_check = report
        .get("checks")
        .and_then(serde_json::Value::as_array)
        .and_then(|checks| {
            checks.iter().find(|check| {
                check.get("category").and_then(serde_json::Value::as_str)
                    == Some("State & Determinism")
            })
        })
        .unwrap_or_else(|| panic!("missing state check in validate JSON: {stdout}"));
    assert_eq!(
        state_check
            .get("passed")
            .and_then(serde_json::Value::as_bool),
        Some(true),
        "LV2 state validation did not pass: {stdout}"
    );
    let details = state_check
        .get("details")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_else(|| panic!("missing state check details: {stdout}"));
    assert!(
        details.contains("State bytes:") && !details.contains("State bytes: 0"),
        "LV2 state validation did not exercise saved state: {details}"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[test]
fn hph_fuzz_exercises_lv2_state_corruption() {
    let bundle = match lv2_support::temp_bundle(None) {
        Ok(bundle) => bundle,
        Err(err) => panic!("failed to create LV2 test bundle: {err}"),
    };

    let output = match std::process::Command::new(env!("CARGO_BIN_EXE_hph"))
        .arg("--json")
        .arg("fuzz")
        .arg(&bundle.dir)
        .arg("--id")
        .arg(lv2_support::PLUGIN_URI)
        .arg("--iterations")
        .arg("120")
        .arg("--corrupt-state")
        .output()
    {
        Ok(output) => output,
        Err(err) => panic!("failed to run hph fuzz: {err}"),
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "hph fuzz failed: {}\n{stdout}",
        String::from_utf8_lossy(&output.stderr)
    );

    let report: serde_json::Value = match serde_json::from_str(&stdout) {
        Ok(report) => report,
        Err(err) => panic!("hph fuzz emitted invalid JSON: {err}\n{stdout}"),
    };
    assert_eq!(
        report.get("passed").and_then(serde_json::Value::as_bool),
        Some(true),
        "LV2 fuzz report did not pass: {stdout}"
    );
    let mutations = report
        .get("state_mutations_tested")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_else(|| panic!("missing state mutations in fuzz JSON: {stdout}"));
    assert!(
        mutations > 0,
        "LV2 fuzz did not exercise corrupt state loads: {stdout}"
    );
}

#[test]
fn hph_scan_and_list_discover_lv2_fixture_with_probe() {
    let fixtures_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../hph-lv2/tests/fixtures");

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hph"))
        .arg("--json")
        .arg("list")
        .arg("--format")
        .arg("lv2")
        .arg("--path")
        .arg(&fixtures_dir)
        .arg("--probe")
        .output()
        .expect("Failed to run hph list");

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "hph list failed: {}\n{stdout}",
        String::from_utf8_lossy(&output.stderr)
    );

    let report: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|err| panic!("hph list emitted invalid JSON: {err}\n{stdout}"));
    assert_eq!(
        report
            .get("total_bundles")
            .and_then(serde_json::Value::as_u64),
        Some(1),
        "expected exactly 1 LV2 bundle in fixtures dir: {stdout}"
    );
    let bundles = report
        .get("bundles")
        .and_then(serde_json::Value::as_array)
        .unwrap_or_else(|| panic!("missing bundles array: {stdout}"));
    assert_eq!(
        bundles[0].get("name").and_then(|v| v.as_str()),
        Some("phase2")
    );
    let plugins = bundles[0]
        .get("plugins")
        .and_then(serde_json::Value::as_array)
        .unwrap_or_else(|| panic!("missing probed plugins array: {stdout}"));
    assert!(
        plugins.iter().any(|p| {
            p.get("id").and_then(|v| v.as_str()) == Some("http://hph.example.org/lv2/phase2#gain")
        }),
        "missing phase2#gain descriptor in probed scan output: {stdout}"
    );

    // Filtering to a different format should find zero bundles in the LV2 fixtures dir.
    let filtered = std::process::Command::new(env!("CARGO_BIN_EXE_hph"))
        .arg("--json")
        .arg("scan")
        .arg("--format")
        .arg("clap")
        .arg("--path")
        .arg(&fixtures_dir)
        .output()
        .expect("Failed to run hph scan --format clap");
    assert!(filtered.status.success());
    let filtered_report: serde_json::Value =
        serde_json::from_slice(&filtered.stdout).expect("valid JSON");
    assert_eq!(
        filtered_report
            .get("total_bundles")
            .and_then(serde_json::Value::as_u64),
        Some(0)
    );
}

#[test]
fn integration_compare_and_new_analyze_modes() {
    let dylib = mock_plugin_path();
    if !dylib.exists() {
        let status = std::process::Command::new("cargo")
            .args(["build", "-p", "hph-mock-plugin"])
            .status()
            .expect("Failed to invoke cargo build");
        assert!(status.success());
    }

    let hph_bin = env!("CARGO_BIN_EXE_hph");
    let plug_str = dylib.to_string_lossy().to_string();

    // 1. hph analyze bode --amp-dbfs -40
    let bode_out = std::process::Command::new(hph_bin)
        .args(["--json", "analyze", &plug_str, "bode", "--amp-dbfs", "-40"])
        .output()
        .expect("Failed to run hph analyze bode");
    assert!(
        bode_out.status.success(),
        "bode failed: {}",
        String::from_utf8_lossy(&bode_out.stderr)
    );
    let bode_json: serde_json::Value =
        serde_json::from_slice(&bode_out.stdout).expect("Valid bode JSON");
    assert!((bode_json["bode"]["stimulus_dbfs"].as_f64().unwrap_or(0.0) - (-40.0)).abs() < 0.1);

    // 2. hph analyze thd_sweep
    let sweep_out = std::process::Command::new(hph_bin)
        .args([
            "--json",
            "analyze",
            &plug_str,
            "thd_sweep",
            "--step-db",
            "6",
        ])
        .output()
        .expect("Failed to run hph analyze thd_sweep");
    assert!(
        sweep_out.status.success(),
        "thd_sweep failed: {}",
        String::from_utf8_lossy(&sweep_out.stderr)
    );
    let sweep_json: serde_json::Value =
        serde_json::from_slice(&sweep_out.stdout).expect("Valid thd_sweep JSON");
    assert!(sweep_json["thd_sweep"]["points"].as_array().is_some());

    // 3. hph compare <PLUG_A> <PLUG_B> with different param overrides
    let cmp_out = std::process::Command::new(hph_bin)
        .args([
            "--json",
            "compare",
            &plug_str,
            &plug_str,
            "-p",
            "102=0.1",
            "-q",
            "102=0.8",
            "--step-db",
            "6",
        ])
        .output()
        .expect("Failed to run hph compare");
    assert!(
        cmp_out.status.success(),
        "compare failed: {}",
        String::from_utf8_lossy(&cmp_out.stderr)
    );
    let cmp_json: serde_json::Value =
        serde_json::from_slice(&cmp_out.stdout).expect("Valid compare JSON");
    assert!(cmp_json["log_envelope_rmse_db"].is_f64());
    assert!(cmp_json["log_spectral_distance_db"].is_f64());
    assert!(cmp_json["static_curve_rmse_db"].is_f64());
    assert!(cmp_json["crest_factor_delta_db"].is_f64());
    assert!(cmp_json["delta_h2_db"].is_f64());
    assert!(cmp_json["delta_h3_db"].is_f64());
}
