use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};
#[cfg(target_os = "macos")]
use hph_au::AuBundle;
use hph_clap::ClapBundle;
use hph_core::*;
use hph_dsp::*;
use hph_lv2::Lv2Bundle;
use hph_vst3::Vst3Bundle;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub fn load_plugin_bundle(path: &Path) -> HostResult<Arc<dyn PluginBundle>> {
    #[cfg(not(target_os = "macos"))]
    {
        let path_str = path.to_string_lossy().to_ascii_lowercase();
        if path_str.ends_with(".component")
            || path_str.contains(".component/")
            || path_str.contains(".component\\")
        {
            return Err(HostError::Unsupported(
                "Audio Unit (.component) plugins are only supported on macOS".into(),
            ));
        }
    }
    let loaders: &[FormatLoader] = &[
        ClapBundle::LOADER,
        Vst3Bundle::LOADER,
        Lv2Bundle::LOADER,
        #[cfg(target_os = "macos")]
        AuBundle::LOADER,
    ];
    load_bundle_with_loaders(path, loaders)
}

#[derive(Parser, Debug)]
#[command(
    name = "hph",
    version,
    about = "Fast headless plugin validation, profiling, screenshot & DSP analysis host"
)]
pub struct Cli {
    /// Emit structured JSON output instead of human-readable tables
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Inspect plugin descriptors, audio/note ports, parameters, and extensions
    Inspect {
        /// Path to `.clap`, `.vst3`, `.component` (AUv2), or `.lv2` plugin bundle or binary (or `manifest.ttl`)
        plugin: PathBuf,
        /// Optional plugin ID if the bundle contains multiple plugins
        #[arg(long)]
        id: Option<String>,
        /// Include non-automatable / hidden / readonly MIDI CC proxy parameters
        #[arg(long)]
        include_midi_cc: bool,
    },
    /// Run automated validation suite (ABI, extensions, params, state roundtrip, block invariance, RT-allocs, denormals)
    Validate {
        /// Path to `.clap`, `.vst3`, `.component` (AUv2), or `.lv2` plugin bundle or binary
        plugin: PathBuf,
        #[arg(long)]
        id: Option<String>,
        #[arg(long, default_value_t = 48000.0)]
        sample_rate: f64,
    },
    /// Benchmark DSP processing across buffer sizes & sample rates, plus optional GUI profiling
    Bench {
        /// Path to `.clap`, `.vst3`, `.component` (AUv2), or `.lv2` plugin bundle or binary
        plugin: PathBuf,
        #[arg(long)]
        id: Option<String>,
        /// Number of blocks to process per configuration
        #[arg(long, default_value_t = 250)]
        blocks: usize,
        /// Also benchmark GUI creation, frame pumping, resize, and capture
        #[arg(long)]
        gui: bool,
        /// Parameter overrides in `ID=VALUE` or `NAME=VALUE` format
        #[arg(short = 'p', long = "param")]
        params: Vec<String>,
        /// Stimulus signal type (default: pink-noise)
        #[arg(long, value_enum, default_value_t = CliSignalType::PinkNoise)]
        signal: CliSignalType,
        /// Stimulus drive level in dBFS (default: -6.0)
        #[arg(long, allow_hyphen_values = true)]
        amp_dbfs: Option<f64>,
        /// Stimulus frequency in Hz for sine/guitar/waveform signals (default: 1000.0)
        #[arg(long, default_value_t = 1000.0)]
        freq: f64,
        /// Optional input WAV file to stream during benchmark
        #[arg(short = 'i', long)]
        input_wav: Option<PathBuf>,
    },
    /// Generate test signals or play an input WAV file through the plugin, measure 4x True-Peak/RMS, and render to WAV
    Render {
        /// Path to `.clap`, `.vst3`, `.component` (AUv2), or `.lv2` plugin bundle or binary
        plugin: PathBuf,
        #[arg(long)]
        id: Option<String>,
        /// Signal generator type (ignored if --input-wav is given)
        #[arg(long, value_enum, default_value_t = CliSignalType::Sine)]
        signal: CliSignalType,
        /// Signal frequency in Hz (for sine/saw/square/triangle/triggers)
        #[arg(long, default_value_t = 1000.0)]
        freq: f64,
        /// Signal amplitude (0.0 .. 1.0)
        #[arg(long, default_value_t = 0.5)]
        amp: f64,
        /// Duration in seconds (when generating signal)
        #[arg(long, default_value_t = 1.0)]
        duration: f64,
        /// Sample rate in Hz
        #[arg(long, default_value_t = 48000)]
        sample_rate: u32,
        /// Processing block size in frames
        #[arg(long, default_value_t = 256)]
        block_size: usize,
        /// Optional input WAV file to process through the plugin
        #[arg(short = 'i', long)]
        input_wav: Option<PathBuf>,
        /// Optional output WAV file path to write rendered audio
        #[arg(short = 'o', long)]
        output_wav: Option<PathBuf>,
        /// Parameter overrides in `ID=VALUE` format (can be specified multiple times)
        #[arg(short = 'p', long = "param")]
        params: Vec<String>,
        /// Trigger a MIDI/CLAP note key (0..127) at sample 0
        #[arg(long)]
        note: Option<i16>,
    },
    /// Run precision DSP analysis: Spectrum, Bode/Group-Delay, THD+N, THD Sweep, Two-Tone IMD, RT60 Reverb, Delay/Latency, Dynamics, PDA, or Stereo
    Analyze {
        /// Path to `.clap`, `.vst3`, `.component` (AUv2), or `.lv2` plugin bundle or binary
        plugin: PathBuf,
        #[arg(long)]
        id: Option<String>,
        #[arg(value_enum, default_value_t = AnalysisMode::All)]
        mode: AnalysisMode,
        #[arg(long, default_value_t = 48000.0)]
        sample_rate: f64,
        /// Fundamental test frequency in Hz for Spectrum, THD+N, and THD Sweep
        #[arg(long, default_value_t = 1000.0)]
        freq: f64,
        /// Stimulus drive level in dBFS for Bode (-40 default), Spectrum, THD+N, IMD, and Stereo
        #[arg(long, allow_hyphen_values = true)]
        amp_dbfs: Option<f64>,
        /// Step size in dB for Dynamics static curve and THD Sweep (default: 2.0 dB)
        #[arg(long, default_value_t = 2.0)]
        step_db: f64,
        /// Tail capture duration in seconds for RT60, Delay, Dynamics, and PDA analysis
        #[arg(long, default_value_t = 3.0)]
        tail_sec: f64,
        /// Parameter overrides in `ID=VALUE` or `NAME=VALUE` format
        #[arg(short = 'p', long = "param")]
        params: Vec<String>,
        /// IMD lower tone frequency in Hz (overrides preset)
        #[arg(long)]
        f1: Option<f64>,
        /// IMD upper tone frequency in Hz (overrides preset)
        #[arg(long)]
        f2: Option<f64>,
        /// IMD f1:f2 amplitude ratio (e.g. 4.0 for SMPTE 60 Hz + 7 kHz 4:1)
        #[arg(long)]
        imd_ratio: Option<f64>,
        /// IMD stimulus preset (`ccif`, `smpte`, `guitar-fifth`, `guitar-power`, `alias`)
        #[arg(long, value_enum)]
        imd_preset: Option<ImdPreset>,
        /// Parameter ID or name to sweep for `pot-taper` mode
        #[arg(long)]
        sweep_param: Option<String>,
        /// Number of sweep points for `pot-taper` mode (default: 11)
        #[arg(long, default_value_t = 11)]
        points: usize,
        /// Parameter grid axes (`NAME=START:END:N` or `NAME=v1,v2,...`) to run in-process
        #[arg(long = "sweep")]
        sweeps: Vec<String>,
    },
    /// Perceptual A/B plugin comparison (sub-sample GCC-PHAT align, gain-match, MR-STFT, LR4 3-band Env, Bode Δ, H2..H10, Input-Knee & Pot-Taper)
    Compare {
        /// Path to Plugin A bundle or binary
        plugin_a: PathBuf,
        /// Path to Plugin B bundle or binary
        plugin_b: PathBuf,
        /// Optional plugin ID for Plugin A
        #[arg(long, visible_alias = "id")]
        id_a: Option<String>,
        /// Optional plugin ID for Plugin B
        #[arg(long, visible_alias = "ref-id")]
        id_b: Option<String>,
        /// Parameter overrides for Plugin A in `ID=VALUE` or `NAME=VALUE` format
        #[arg(short = 'p', long = "param-a", visible_alias = "param")]
        params_a: Vec<String>,
        /// Parameter overrides for Plugin B in `ID=VALUE` or `NAME=VALUE` format
        #[arg(short = 'q', long = "param-b", visible_alias = "ref-param")]
        params_b: Vec<String>,
        #[arg(long, default_value_t = 48000.0)]
        sample_rate: f64,
        /// Steady-state sine frequency in Hz for H2..H10 harmonic comparison
        #[arg(long, default_value_t = 1000.0)]
        freq: f64,
        /// Steady-state sine drive level in dBFS for H2..H10 harmonic comparison
        #[arg(long, default_value_t = -6.0, allow_hyphen_values = true)]
        amp_dbfs: f64,
        /// Step size in dB for Static-Curve RMSE comparison
        #[arg(long, default_value_t = 2.0)]
        step_db: f64,
        /// Input-drive knee calibration mode (`none`, `auto`, `thd-1pct`, `gr-1db`)
        #[arg(long, value_enum, default_value_t = InputKneeAlignCli::None)]
        align_input_knee: InputKneeAlignCli,
        /// Explicit input drive trim applied to Plugin B in dB (added to any calibrated trim)
        #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
        input_trim_b_db: f64,
        /// Parameter ID or name on Plugin A for 2N monotonic DP pot-taper calibration
        #[arg(long)]
        taper_param_a: Option<String>,
        /// Parameter ID or name on Plugin B for 2N monotonic DP pot-taper calibration
        #[arg(long)]
        taper_param_b: Option<String>,
        /// Number of grid points per plugin for DP pot-taper calibration (default: 11)
        #[arg(long, default_value_t = 11)]
        taper_points: usize,
        /// Optional input WAV file to compare instead of the composite dynamic test program
        #[arg(short = 'i', long)]
        input_wav: Option<PathBuf>,
        /// Parameter grid axes (`NAME=START:END:N` or `NAME_A/NAME_B=START:END:N`) to sweep in-process
        #[arg(long = "sweep")]
        sweeps: Vec<String>,
    },
    /// Run fast in-process 1D/2D/3D parameter grid sweeps for `analyze` or `compare`
    Sweep {
        #[command(subcommand)]
        action: SweepCommand,
    },
    /// Run deterministic, seeded chaos / fuzz torture test (prime block sizes, SR hopping, zipper storms, subnormals, overdrive, state corruption)
    Fuzz {
        /// Path to `.clap`, `.vst3`, `.component` (AUv2), or `.lv2` plugin bundle or binary
        plugin: PathBuf,
        #[arg(long)]
        id: Option<String>,
        /// Number of fuzz blocks/iterations to run
        #[arg(long, default_value_t = 300)]
        iterations: usize,
        /// 64-bit PRNG seed for deterministic reproduction
        #[arg(long, default_value_t = 0xDEAD_BEEF_CAFE_BABE)]
        seed: u64,
        /// Maximum block size during fuzzing
        #[arg(long, default_value_t = 1024)]
        max_block_size: usize,
        /// Also fuzz `load_state()` with truncated and bit-flipped state buffers
        #[arg(long)]
        corrupt_state: bool,
    },
    /// Open the plugin's GUI offscreen, pump runloop & timers, and save a PNG screenshot
    Screenshot {
        /// Path to `.clap`/`.vst3`/`.component` bundle or binary (LV2 GUI is unsupported)
        plugin: PathBuf,
        #[arg(long)]
        id: Option<String>,
        /// Output PNG file path
        #[arg(short = 'o', long)]
        output: PathBuf,
        /// Warmup time in milliseconds to pump main runloop and plugin timers before capture
        #[arg(long, default_value_t = 200)]
        warmup_ms: u64,
        /// Optional custom width
        #[arg(long)]
        width: Option<u32>,
        /// Optional custom height
        #[arg(long)]
        height: Option<u32>,
    },
    /// Scaffold, edit in-place, inspect, or run a declarative TOML test suite (`suite.toml`)
    Suite {
        #[command(subcommand)]
        action: SuiteCommand,
    },
    /// Generate a print-ready white HTML + vector SVG engineering datasheet for a plugin
    Datasheet {
        /// Path to `.clap`, `.vst3`, `.component`, or `.lv2` plugin bundle or binary
        plugin: PathBuf,
        #[arg(long)]
        id: Option<String>,
        /// Output HTML file path
        #[arg(short = 'o', long, default_value = "datasheet.html")]
        output: PathBuf,
        #[arg(long, default_value_t = 48000.0)]
        sample_rate: f64,
        /// Optional parameter ID to sweep across 5 values on Bode & Dynamics plots
        #[arg(long)]
        sweep_param: Option<u32>,
        /// Optional reference plugin bundle for A/B overlay comparison
        #[arg(long)]
        reference: Option<PathBuf>,
        /// Optional plugin ID for the reference plugin bundle
        #[arg(long)]
        ref_id: Option<String>,
        /// Parameter overrides for the reference plugin in `ID=VALUE` or `NAME=VALUE` format
        #[arg(long = "ref-param")]
        ref_params: Vec<String>,
        /// Parameter overrides in `ID=VALUE` or `NAME=VALUE` format
        #[arg(short = 'p', long = "param")]
        params: Vec<String>,
    },
    /// Start the Model Context Protocol (MCP) JSON-RPC 2.0 server over stdio
    Mcp,
    /// Scan standard OS plugin directories (or custom paths) to list installed CLAP, VST3, AUv2, and LV2 plugins
    #[command(visible_alias = "list")]
    Scan {
        /// Filter results to a single plugin format
        #[arg(long, value_enum)]
        format: Option<ScanFormat>,
        /// Scan one or more custom directories instead of standard OS plugin paths
        #[arg(long = "path")]
        paths: Vec<PathBuf>,
        /// Load each discovered bundle to list individual plugin IDs, names, vendors, and versions
        #[arg(long)]
        probe: bool,
    },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub enum ScanFormat {
    Clap,
    Vst3,
    Au,
    Lv2,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub enum CliSignalType {
    Silence,
    Sine,
    Saw,
    Square,
    Triangle,
    Impulse,
    Triggers,
    WhiteNoise,
    PinkNoise,
    Subnormals,
    Sweep,
    #[value(alias = "guitar-pluck")]
    Guitar,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub enum ImdPreset {
    Ccif,
    Smpte,
    GuitarFifth,
    GuitarPower,
    Alias,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub enum InputKneeAlignCli {
    None,
    Auto,
    Thd1Pct,
    Gr1Db,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub enum AnalysisMode {
    Spectrum,
    Bode,
    Thdn,
    #[value(alias = "thd_sweep")]
    ThdSweep,
    #[value(alias = "freq_sweep", alias = "slew-sweep", alias = "slew_sweep")]
    FreqSweep,
    Imd,
    Multitone,
    Rt60,
    Delay,
    Dynamics,
    Pda,
    #[value(alias = "pot_taper", alias = "knob-law")]
    PotTaper,
    #[value(alias = "bias-shift")]
    Hysteresis,
    Stereo,
    All,
}

#[derive(Subcommand, Debug, Clone)]
pub enum SweepCommand {
    /// Sweep 1D/2D/3D parameter grid on a single plugin in-process
    Analyze {
        plugin: PathBuf,
        #[arg(long)]
        id: Option<String>,
        #[arg(value_enum, default_value_t = AnalysisMode::Bode)]
        mode: AnalysisMode,
        /// Parameter grid axis (`NAME=START:END:COUNT` or `NAME=v1,v2,...`)
        #[arg(long = "sweep", required = true)]
        sweeps: Vec<String>,
        #[arg(long, default_value_t = 48000.0)]
        sample_rate: f64,
        #[arg(long, default_value_t = 1000.0)]
        freq: f64,
        #[arg(long, allow_hyphen_values = true)]
        amp_dbfs: Option<f64>,
        #[arg(long, default_value_t = 2.0)]
        step_db: f64,
        #[arg(long, default_value_t = 3.0)]
        tail_sec: f64,
        #[arg(short = 'p', long = "param")]
        params: Vec<String>,
    },
    /// Sweep 1D/2D/3D parameter grid comparing Plugin A vs Plugin B in-process
    Compare {
        plugin_a: PathBuf,
        plugin_b: PathBuf,
        #[arg(long, visible_alias = "id")]
        id_a: Option<String>,
        #[arg(long, visible_alias = "ref-id")]
        id_b: Option<String>,
        /// Parameter grid axis (`NAME=START:END:COUNT` or `NAME_A/NAME_B=START:END:COUNT`)
        #[arg(long = "sweep", required = true)]
        sweeps: Vec<String>,
        #[arg(short = 'p', long = "param-a", visible_alias = "param")]
        params_a: Vec<String>,
        #[arg(short = 'q', long = "param-b", visible_alias = "ref-param")]
        params_b: Vec<String>,
        #[arg(long, default_value_t = 48000.0)]
        sample_rate: f64,
        #[arg(long, default_value_t = 1000.0)]
        freq: f64,
        #[arg(long, default_value_t = -6.0, allow_hyphen_values = true)]
        amp_dbfs: f64,
        #[arg(long, default_value_t = 2.0)]
        step_db: f64,
        #[arg(long, value_enum, default_value_t = InputKneeAlignCli::None)]
        align_input_knee: InputKneeAlignCli,
        #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
        input_trim_b_db: f64,
        #[arg(short = 'i', long)]
        input_wav: Option<PathBuf>,
    },
}

#[derive(Debug, Serialize)]
pub struct InspectOutput {
    pub bundle_descriptors: Vec<PluginDescriptorInfo>,
    pub active_plugin: PluginDescriptorInfo,
    pub extensions: Vec<ExtensionProbeResult>,
    pub audio_ports: Vec<AudioPortInfo>,
    pub note_ports: Vec<NotePortInfo>,
    pub parameters: Vec<ParamInfo>,
    pub skipped_midi_cc_params: usize,
    pub latency_samples: Option<u32>,
    pub tail_samples: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activation_error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct RenderOutput {
    pub plugin: String,
    pub sample_rate: u32,
    pub num_frames: usize,
    pub output_wav: Option<String>,
    pub rt_allocs: hph_rt_check::RtAllocStats,
    pub channels: Vec<ChannelMeterReport>,
}

#[derive(Debug, Serialize)]
pub struct AnalyzeOutput {
    pub plugin: String,
    pub sample_rate: f64,
    pub spectrum: Option<SpectrumReport>,
    pub bode: Option<BodeReport>,
    pub thdn: Option<ThdNReport>,
    pub thd_sweep: Option<ThdSweepReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub freq_sweep: Option<FreqSweepReport>,
    pub imd: Option<ImdReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub multitone: Option<MultitoneReport>,
    pub rt60: Option<Rt60Report>,
    pub delay: Option<DelayReport>,
    pub dynamics: Option<DynamicsReport>,
    pub pda: Option<PdaReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pot_taper: Option<PotTaperReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hysteresis: Option<HysteresisReport>,
    pub stereo: Option<StereoReport>,
}

#[derive(Subcommand, Debug, Clone)]
pub enum SuiteCommand {
    /// Scaffold a new commented `suite.toml` manifest for a plugin
    Init {
        /// Path to `.clap`, `.vst3`, `.component`, or `.lv2` plugin bundle or binary
        plugin: PathBuf,
        #[arg(long)]
        id: Option<String>,
        /// Output `.toml` manifest path
        #[arg(short = 'o', long, default_value = "suite.toml")]
        output: PathBuf,
        #[arg(long, default_value_t = 48000.0)]
        sample_rate: f64,
        /// Optional datasheet HTML output path to configure in the manifest
        #[arg(long)]
        datasheet: Option<String>,
        /// Run the plugin now and auto-populate baseline assertion thresholds
        #[arg(long)]
        capture: bool,
    },
    /// Add or update a `[[tests]]` step in-place (preserving all comments)
    Add {
        /// Path to `.toml` suite manifest
        #[arg(short = 'f', long = "file", default_value = "suite.toml")]
        suite_file: PathBuf,
        /// Name of the test step
        #[arg(short = 'n', long)]
        name: String,
        /// Parameter overrides in `NAME=VALUE` or `ID=VALUE` format
        #[arg(short = 'p', long = "param")]
        params: Vec<String>,
        /// Stimulus signal type
        #[arg(long, value_enum, default_value_t = CliSignalType::Sine)]
        signal: CliSignalType,
        #[arg(long, default_value_t = 1000.0)]
        freq: f64,
        #[arg(long, default_value_t = 0.5)]
        amp: f64,
        #[arg(long, default_value_t = 48000)]
        frames: usize,
        /// Explicit assertion overrides in `KEY=VALUE` format (e.g. `max_thd_percent=1.0`)
        #[arg(short = 'a', long = "assert")]
        assertions: Vec<String>,
        #[arg(long)]
        output_wav: Option<String>,
        #[arg(long)]
        screenshot_png: Option<String>,
        /// Run the plugin now and auto-populate baseline assertion thresholds
        #[arg(long)]
        capture: bool,
    },
    /// Remove a `[[tests]]` step by name in-place
    Remove {
        /// Path to `.toml` suite manifest
        #[arg(short = 'f', long = "file", default_value = "suite.toml")]
        suite_file: PathBuf,
        /// Name of the test step to remove
        #[arg(short = 'n', long)]
        name: String,
    },
    /// Modify top-level or step-level manifest keys in-place
    Set {
        /// Path to `.toml` suite manifest
        #[arg(short = 'f', long = "file", default_value = "suite.toml")]
        suite_file: PathBuf,
        /// Target a specific `[[tests]]` step by name (omit to edit top-level keys)
        #[arg(short = 's', long)]
        step: Option<String>,
        /// Assignments in `KEY=VALUE` format (e.g. `sample_rate=96000` or `param.Cutoff=8000`)
        sets: Vec<String>,
        /// Keys to remove (`--unset max_imd_percent` or `--unset param.Cutoff`)
        #[arg(long = "unset")]
        unsets: Vec<String>,
    },
    /// Inspect the steps, parameters, and assertions configured in a suite manifest
    Show {
        /// Path to `.toml` suite manifest
        #[arg(default_value = "suite.toml")]
        suite_file: PathBuf,
    },
    /// Execute a declarative TOML test suite and verify all assertions
    Run {
        /// Path to `.toml` suite manifest
        #[arg(default_value = "suite.toml")]
        suite_file: PathBuf,
        /// Re-capture and update assertion bounds in-place from live measurements
        #[arg(long)]
        update_baselines: bool,
        /// Optional step name filter when updating baselines
        #[arg(long)]
        step: Option<String>,
    },
}

pub fn parse_instance_param_events(
    instance: &dyn PluginInstance,
    param_args: &[String],
) -> Result<Vec<ProcessEvent>> {
    if param_args.is_empty() {
        return Ok(Vec::new());
    }
    let resolved = hph_manifest::resolve_param_overrides(instance, param_args)?;
    Ok(resolved
        .into_iter()
        .map(|p| ProcessEvent::ParamValue {
            sample_offset: 0,
            param_id: p.id,
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value: p.value,
        })
        .collect())
}
