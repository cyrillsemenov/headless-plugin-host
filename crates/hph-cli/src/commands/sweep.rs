use crate::cli::{
    load_plugin_bundle, parse_instance_param_events, AnalysisMode, AnalyzeOutput,
    InputKneeAlignCli, SweepCommand,
};
use anyhow::{bail, Context, Result};
use hph_core::{PluginInstance, ProcessEvent};
use hph_dsp::{
    analyze_delay_and_latency, analyze_dynamics_with_config, analyze_freq_sweep, analyze_imd,
    analyze_multitone, analyze_pda_only, analyze_rt60, analyze_stereo_image, analyze_thd_sweep,
    analyze_thdn, calibrate_input_trim_b_db, compare_plugin_renders_with_bode, compute_spectrum,
    generate_comparison_program, generate_signal, measure_farina_bode_response, read_wav_file,
    snap_freq_to_coherent_bin, CompareReport, DynamicsConfig, InputKneeAlignMode, SignalSpec,
    WindowType,
};
use hph_validate::{infer_channel_counts, process_audio_stream};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

#[derive(Debug, Clone, Serialize)]
pub struct SweepAxisSpec {
    pub param_a: String,
    pub param_b: String,
    pub values: Vec<f64>,
}

#[derive(Debug, Serialize)]
pub struct SweepAnalyzeCell {
    pub coordinates: BTreeMap<String, f64>,
    pub result: AnalyzeOutput,
}

#[derive(Debug, Serialize)]
pub struct SweepAnalyzeMatrixOutput {
    pub plugin: String,
    pub mode: String,
    pub sample_rate: f64,
    pub axes: Vec<SweepAxisSpec>,
    pub total_cells: usize,
    pub elapsed_ms: f64,
    pub cells: Vec<SweepAnalyzeCell>,
}

#[derive(Debug, Serialize)]
pub struct SweepCompareCell {
    pub coordinates: BTreeMap<String, f64>,
    pub result: CompareReport,
}

#[derive(Debug, Serialize)]
pub struct SweepSummaryStats {
    pub min: f64,
    pub mean: f64,
    pub p95: f64,
    pub max: f64,
}

#[derive(Debug, Serialize)]
pub struct SweepCompareMatrixOutput {
    pub plugin_a: String,
    pub plugin_b: String,
    pub sample_rate: f64,
    pub axes: Vec<SweepAxisSpec>,
    pub total_cells: usize,
    pub elapsed_ms: f64,
    pub summary: BTreeMap<String, SweepSummaryStats>,
    pub cells: Vec<SweepCompareCell>,
}

pub fn parse_sweep_spec(spec: &str) -> Result<SweepAxisSpec> {
    let (lhs, rhs) = spec.split_once('=').with_context(|| {
        format!("Invalid --sweep '{spec}'; expected NAME=START:END:N or NAME=v1,v2,...")
    })?;
    let lhs = lhs.trim();
    if lhs.is_empty() {
        bail!("Empty parameter name in --sweep '{spec}'");
    }
    let (param_a, param_b) = if let Some((a, b)) = lhs.split_once('/') {
        (a.trim().to_string(), b.trim().to_string())
    } else {
        (lhs.to_string(), lhs.to_string())
    };

    let rhs = rhs.trim();
    let values = if rhs.contains(':') {
        let parts: Vec<&str> = rhs.split(':').collect();
        if parts.len() != 3 {
            bail!("Invalid range in --sweep '{spec}'; expected START:END:COUNT");
        }
        let start: f64 = parts[0].trim().parse()?;
        let end: f64 = parts[1].trim().parse()?;
        let count: usize = parts[2].trim().parse()?;
        if count == 0 {
            bail!("Sweep count must be >= 1 in '{spec}'");
        }
        if count == 1 {
            vec![start]
        } else {
            (0..count)
                .map(|i| start + (end - start) * ((i as f64) / ((count - 1) as f64)))
                .collect()
        }
    } else {
        let mut vals = Vec::new();
        for tok in rhs.split(',') {
            let v: f64 = tok
                .trim()
                .parse()
                .with_context(|| format!("Invalid numeric value '{tok}' in --sweep '{spec}'"))?;
            vals.push(v);
        }
        if vals.is_empty() {
            bail!("No sweep values in --sweep '{spec}'");
        }
        vals
    };

    Ok(SweepAxisSpec {
        param_a,
        param_b,
        values,
    })
}

fn build_cartesian_grid(axes: &[SweepAxisSpec]) -> Vec<Vec<f64>> {
    let mut grid = vec![Vec::new()];
    for axis in axes {
        let mut next = Vec::with_capacity(grid.len() * axis.values.len());
        for prefix in &grid {
            for &v in &axis.values {
                let mut row = prefix.clone();
                row.push(v);
                next.push(row);
            }
        }
        grid = next;
    }
    grid
}

fn settle_plugin_cell(inst: &mut dyn PluginInstance, sr: f64, evs: &[ProcessEvent]) -> Result<()> {
    let (ich, och) = infer_channel_counts(inst);
    let settle_frames = ((0.064 * sr).round() as usize).max(256);
    let silence = vec![vec![0.0f32; settle_frames]; ich.max(1)];
    inst.activate(sr, 1, 512)?;
    inst.start_processing()?;
    inst.reset();
    let mut fl = Vec::new();
    let _ = inst.flush_params(evs, &mut fl);
    let _ = process_audio_stream(inst, &silence, och.max(1), settle_frames, 256, evs);
    inst.stop_processing();
    inst.deactivate();
    Ok(())
}

fn render_mono_in_process(
    inst: &mut dyn PluginInstance,
    sr: f64,
    evs: &[ProcessEvent],
    stim: &[f32],
) -> Vec<f32> {
    let (ich, och) = infer_channel_counts(inst);
    let in_bufs = vec![stim.to_vec(); ich.max(1)];
    let _ = inst.activate(sr, 1, 512);
    let _ = inst.start_processing();
    inst.reset();
    let res = process_audio_stream(inst, &in_bufs, och.max(1), stim.len(), 256, evs);
    inst.stop_processing();
    inst.deactivate();
    res.map(|(mut chs, _, _)| chs.swap_remove(0))
        .unwrap_or_else(|_| vec![0.0; stim.len()])
}

pub fn run_sweep_command(action: &SweepCommand, json_output: bool) -> Result<()> {
    match action {
        SweepCommand::Analyze {
            plugin,
            id,
            mode,
            sweeps,
            sample_rate,
            freq,
            amp_dbfs,
            step_db,
            tail_sec,
            params,
        } => run_sweep_analyze(
            plugin,
            id.as_deref(),
            *mode,
            sweeps,
            *sample_rate,
            *freq,
            *amp_dbfs,
            *step_db,
            *tail_sec,
            params,
            json_output,
        ),
        SweepCommand::Compare {
            plugin_a,
            plugin_b,
            id_a,
            id_b,
            sweeps,
            params_a,
            params_b,
            sample_rate,
            freq,
            amp_dbfs,
            step_db,
            align_input_knee,
            input_trim_b_db,
            input_wav,
        } => run_sweep_compare(
            plugin_a,
            plugin_b,
            id_a.as_deref(),
            id_b.as_deref(),
            sweeps,
            params_a,
            params_b,
            *sample_rate,
            *freq,
            *amp_dbfs,
            *step_db,
            *align_input_knee,
            *input_trim_b_db,
            input_wav.as_deref(),
            json_output,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run_sweep_analyze(
    plugin: &Path,
    id: Option<&str>,
    mode: AnalysisMode,
    sweeps: &[String],
    sample_rate: f64,
    freq: f64,
    amp_dbfs: Option<f64>,
    step_db: f64,
    tail_sec: f64,
    base_params: &[String],
    json_output: bool,
) -> Result<()> {
    let t0 = Instant::now();
    let axes: Vec<SweepAxisSpec> = sweeps
        .iter()
        .map(|s| parse_sweep_spec(s))
        .collect::<Result<Vec<_>>>()?;
    let grid = build_cartesian_grid(&axes);

    let bundle = load_plugin_bundle(plugin)?;
    let mut inst = bundle.create_instance(id)?;
    let (in_ch, out_ch) = infer_channel_counts(&*inst);
    let _ = inst.activate(sample_rate, 1, 512);
    let rep_lat = inst.latency_samples();
    inst.deactivate();

    let mut cells = Vec::with_capacity(grid.len());
    for row in &grid {
        let mut merged = base_params.to_vec();
        let mut coords = BTreeMap::new();
        for (ax, &val) in axes.iter().zip(row.iter()) {
            merged.push(format!("{}={val}", ax.param_a));
            coords.insert(ax.param_a.clone(), val);
        }
        let evs = parse_instance_param_events(&*inst, &merged)?;
        settle_plugin_cell(&mut *inst, sample_rate, &evs)?;

        let do_spec = matches!(mode, AnalysisMode::Spectrum | AnalysisMode::All);
        let do_thdn = matches!(mode, AnalysisMode::Thdn | AnalysisMode::All);
        let do_bode = matches!(mode, AnalysisMode::Bode | AnalysisMode::All);
        let do_thd_sweep = matches!(mode, AnalysisMode::ThdSweep);
        let do_freq_sweep = matches!(mode, AnalysisMode::FreqSweep);
        let do_imd = matches!(mode, AnalysisMode::Imd);
        let do_multitone = matches!(mode, AnalysisMode::Multitone);
        let do_rt60 = matches!(mode, AnalysisMode::Rt60);
        let do_delay = matches!(mode, AnalysisMode::Delay);
        let do_dynamics = matches!(mode, AnalysisMode::Dynamics);
        let do_pda = matches!(mode, AnalysisMode::Pda);
        let do_stereo = matches!(mode, AnalysisMode::Stereo);

        let tone_amp = amp_dbfs.map(|db| 10.0f64.powf(db / 20.0)).unwrap_or(0.5);
        let mut spectrum = None;
        let mut thdn = None;
        let mut stereo = None;

        if do_spec || do_thdn || do_stereo {
            let n = sample_rate.round() as usize;
            let sine = generate_signal(
                &SignalSpec::Sine {
                    freq_hz: freq,
                    amplitude: tone_amp,
                    phase_rad: 0.0,
                },
                sample_rate,
                n,
            );
            let out_ch0 = render_mono_in_process(&mut *inst, sample_rate, &evs, &sine);
            let steady = if out_ch0.len() > 8192 {
                &out_ch0[4096..]
            } else {
                &out_ch0[..]
            };
            if do_spec {
                spectrum = Some(compute_spectrum(
                    steady,
                    sample_rate,
                    WindowType::BlackmanHarris,
                ));
            }
            if do_thdn {
                thdn = Some(analyze_thdn(steady, sample_rate, freq));
            }
            if do_stereo {
                let in_bufs = vec![sine; in_ch.max(1)];
                let _ = inst.activate(sample_rate, 1, 512);
                let _ = inst.start_processing();
                inst.reset();
                let res = process_audio_stream(&mut *inst, &in_bufs, out_ch.max(1), n, 256, &evs);
                inst.stop_processing();
                inst.deactivate();
                if let Ok((chs, _, _)) = res {
                    let l = if chs[0].len() > 8192 {
                        &chs[0][4096..]
                    } else {
                        &chs[0][..]
                    };
                    let r = if chs.len() >= 2 {
                        if chs[1].len() > 8192 {
                            &chs[1][4096..]
                        } else {
                            &chs[1][..]
                        }
                    } else {
                        l
                    };
                    stereo = Some(analyze_stereo_image(l, r));
                }
            }
        }

        let bode = if do_bode {
            let bode_db = amp_dbfs.unwrap_or(-40.0);
            Some(measure_farina_bode_response(
                sample_rate,
                bode_db,
                rep_lat,
                |s| render_mono_in_process(&mut *inst, sample_rate, &evs, s),
            ))
        } else {
            None
        };

        let thd_sweep = if do_thd_sweep {
            Some(analyze_thd_sweep(
                sample_rate,
                freq,
                step_db,
                rep_lat,
                |s| render_mono_in_process(&mut *inst, sample_rate, &evs, s),
            ))
        } else {
            None
        };

        let freq_sweep = if do_freq_sweep {
            Some(analyze_freq_sweep(
                sample_rate,
                amp_dbfs.unwrap_or(-6.0),
                rep_lat,
                |s| render_mono_in_process(&mut *inst, sample_rate, &evs, s),
            ))
        } else {
            None
        };

        let imd = if do_imd {
            let n = sample_rate.round() as usize;
            let f1 = 19000.0f64.min(sample_rate * 0.38);
            let f2 = 20000.0f64.min(sample_rate * 0.42);
            let a = amp_dbfs
                .map(|db| 10.0f64.powf(db / 20.0) * std::f64::consts::FRAC_1_SQRT_2)
                .unwrap_or(0.35);
            let sig = generate_signal(
                &SignalSpec::TwoTone {
                    freq1_hz: f1,
                    amp1: a,
                    freq2_hz: f2,
                    amp2: a,
                },
                sample_rate,
                n,
            );
            let out = render_mono_in_process(&mut *inst, sample_rate, &evs, &sig);
            let steady = if out.len() > 8192 {
                &out[4096..]
            } else {
                &out[..]
            };
            Some(analyze_imd(steady, sample_rate, f1, f2))
        } else {
            None
        };

        let multitone = if do_multitone {
            Some(analyze_multitone(
                sample_rate,
                amp_dbfs.unwrap_or(-12.0),
                rep_lat,
                |s| render_mono_in_process(&mut *inst, sample_rate, &evs, s),
            ))
        } else {
            None
        };

        let (rt60, delay) = if do_rt60 || do_delay {
            let n = if do_rt60 {
                ((tail_sec.max(0.5) * sample_rate).round() as usize).max(16384)
            } else {
                16384
            };
            let imp = generate_signal(
                &SignalSpec::Impulse {
                    offset_samples: 0,
                    amplitude: 0.8,
                },
                sample_rate,
                n,
            );
            let out = render_mono_in_process(&mut *inst, sample_rate, &evs, &imp);
            (
                if do_rt60 {
                    Some(analyze_rt60(&out, sample_rate))
                } else {
                    None
                },
                if do_delay {
                    Some(analyze_delay_and_latency(&imp, &out, sample_rate, rep_lat))
                } else {
                    None
                },
            )
        } else {
            (None, None)
        };

        let dynamics = if do_dynamics {
            Some(analyze_dynamics_with_config(
                sample_rate,
                &DynamicsConfig {
                    step_db,
                    tail_sec: tail_sec.max(1.65),
                    reported_latency: rep_lat,
                    include_pda: true,
                },
                |s| render_mono_in_process(&mut *inst, sample_rate, &evs, s),
            ))
        } else {
            None
        };

        let pda = if do_pda {
            Some(analyze_pda_only(
                sample_rate,
                tail_sec.max(1.65),
                rep_lat,
                |s| render_mono_in_process(&mut *inst, sample_rate, &evs, s),
            ))
        } else {
            None
        };

        cells.push(SweepAnalyzeCell {
            coordinates: coords,
            result: AnalyzeOutput {
                plugin: inst.descriptor().name.clone(),
                sample_rate,
                spectrum,
                bode,
                thdn,
                thd_sweep,
                freq_sweep,
                imd,
                multitone,
                rt60,
                delay,
                dynamics,
                pda,
                pot_taper: None,
                hysteresis: None,
                stereo,
            },
        });
    }

    let out = SweepAnalyzeMatrixOutput {
        plugin: inst.descriptor().name.clone(),
        mode: format!("{mode:?}"),
        sample_rate,
        axes,
        total_cells: cells.len(),
        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
        cells,
    };

    if json_output {
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        println!(
            "=== In-Process Sweep Analyze: {} ({} cells in {:.1} ms) ===",
            out.plugin, out.total_cells, out.elapsed_ms
        );
        for c in &out.cells {
            let coord_str: Vec<String> = c
                .coordinates
                .iter()
                .map(|(k, v)| format!("{k}={v:.3}"))
                .collect();
            let summary = if let Some(ref b) = c.result.bode {
                format!(
                    "Peak={:.1}Hz (+{:.1}dB) 1k={:+.2}dB",
                    b.peak_freq_hz, b.peak_prominence_db, b.gain_1khz_db
                )
            } else if let Some(ref t) = c.result.thdn {
                format!("THD={:.3}%", t.thd_percent)
            } else {
                "done".into()
            };
            println!("  [{}] -> {}", coord_str.join(", "), summary);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn run_sweep_compare(
    plugin_a: &Path,
    plugin_b: &Path,
    id_a: Option<&str>,
    id_b: Option<&str>,
    sweeps: &[String],
    base_params_a: &[String],
    base_params_b: &[String],
    sample_rate: f64,
    freq: f64,
    amp_dbfs: f64,
    step_db: f64,
    align_input_knee: InputKneeAlignCli,
    input_trim_b_db: f64,
    input_wav: Option<&Path>,
    json_output: bool,
) -> Result<()> {
    let t0 = Instant::now();
    let axes: Vec<SweepAxisSpec> = sweeps
        .iter()
        .map(|s| parse_sweep_spec(s))
        .collect::<Result<Vec<_>>>()?;
    let grid = build_cartesian_grid(&axes);

    let bundle_a = load_plugin_bundle(plugin_a)?;
    let mut inst_a = bundle_a.create_instance(id_a)?;
    let bundle_b = load_plugin_bundle(plugin_b)?;
    let mut inst_b = bundle_b.create_instance(id_b)?;

    let (sr, prog_stim) = if let Some(wav_path) = input_wav {
        let wav = read_wav_file(wav_path)?;
        let mono = wav
            .channels
            .into_iter()
            .next()
            .unwrap_or_else(|| vec![0.0; wav.num_frames]);
        (wav.sample_rate as f64, mono)
    } else {
        (sample_rate, generate_comparison_program(sample_rate))
    };

    let _ = inst_a.activate(sr, 1, 512);
    let lat_a = inst_a.latency_samples();
    inst_a.deactivate();
    let _ = inst_b.activate(sr, 1, 512);
    let lat_b = inst_b.latency_samples();
    inst_b.deactivate();

    let n_tone = (sr.round() as usize).max(16384);
    let f_coh = snap_freq_to_coherent_bin(freq, sr, n_tone);
    let amp_tone = 10.0f64.powf(amp_dbfs / 20.0);
    let sine_a = generate_signal(
        &SignalSpec::Sine {
            freq_hz: f_coh,
            amplitude: amp_tone,
            phase_rad: 0.0,
        },
        sr,
        n_tone,
    );

    let knee_mode = match align_input_knee {
        InputKneeAlignCli::None => InputKneeAlignMode::None,
        InputKneeAlignCli::Auto => InputKneeAlignMode::Auto,
        InputKneeAlignCli::Thd1Pct => InputKneeAlignMode::Thd1Pct,
        InputKneeAlignCli::Gr1Db => InputKneeAlignMode::Gr1Db,
    };

    let mut cells = Vec::with_capacity(grid.len());
    for row in &grid {
        let mut ma = base_params_a.to_vec();
        let mut mb = base_params_b.to_vec();
        let mut coords = BTreeMap::new();
        for (ax, &val) in axes.iter().zip(row.iter()) {
            ma.push(format!("{}={val}", ax.param_a));
            mb.push(format!("{}={val}", ax.param_b));
            coords.insert(ax.param_a.clone(), val);
        }
        let evs_a = parse_instance_param_events(&*inst_a, &ma)?;
        let evs_b = parse_instance_param_events(&*inst_b, &mb)?;
        settle_plugin_cell(&mut *inst_a, sr, &evs_a)?;
        settle_plugin_cell(&mut *inst_b, sr, &evs_b)?;

        let cal_trim = if knee_mode != InputKneeAlignMode::None {
            calibrate_input_trim_b_db(
                sr,
                knee_mode,
                |s| render_mono_in_process(&mut *inst_a, sr, &evs_a, s),
                |s| render_mono_in_process(&mut *inst_b, sr, &evs_b, s),
            )
        } else {
            0.0
        };
        let total_trim_b_db = input_trim_b_db + cal_trim;
        let trim_scale = 10.0f64.powf(total_trim_b_db / 20.0);
        let prog_b_stim: Vec<f32> = prog_stim
            .iter()
            .map(|&s| ((s as f64) * trim_scale) as f32)
            .collect();
        let sine_b: Vec<f32> = sine_a
            .iter()
            .map(|&s| ((s as f64) * trim_scale) as f32)
            .collect();

        let prog_a = render_mono_in_process(&mut *inst_a, sr, &evs_a, &prog_stim);
        let prog_b = render_mono_in_process(&mut *inst_b, sr, &evs_b, &prog_b_stim);
        let tone_a = render_mono_in_process(&mut *inst_a, sr, &evs_a, &sine_a);
        let tone_b = render_mono_in_process(&mut *inst_b, sr, &evs_b, &sine_b);
        let steady_a = if tone_a.len() > 8192 {
            &tone_a[4096..]
        } else {
            &tone_a[..]
        };
        let steady_b = if tone_b.len() > 8192 {
            &tone_b[4096..]
        } else {
            &tone_b[..]
        };
        let thdn_a = analyze_thdn(steady_a, sr, f_coh);
        let thdn_b = analyze_thdn(steady_b, sr, f_coh);

        let bode_a = measure_farina_bode_response(sr, -40.0, lat_a, |s| {
            render_mono_in_process(&mut *inst_a, sr, &evs_a, s)
        });
        let bode_b = measure_farina_bode_response(sr, -40.0 + total_trim_b_db, lat_b, |s| {
            render_mono_in_process(&mut *inst_b, sr, &evs_b, s)
        });

        let dyn_a = analyze_dynamics_with_config(
            sr,
            &DynamicsConfig {
                step_db,
                tail_sec: 1.65,
                reported_latency: lat_a,
                include_pda: false,
            },
            |s| render_mono_in_process(&mut *inst_a, sr, &evs_a, s),
        );
        let dyn_b = analyze_dynamics_with_config(
            sr,
            &DynamicsConfig {
                step_db,
                tail_sec: 1.65,
                reported_latency: lat_b,
                include_pda: false,
            },
            |s| render_mono_in_process(&mut *inst_b, sr, &evs_b, s),
        );

        let report = compare_plugin_renders_with_bode(
            inst_a.descriptor().name.clone(),
            inst_b.descriptor().name.clone(),
            sr,
            &prog_a,
            &prog_b,
            &dyn_a.static_curve,
            &dyn_b.static_curve,
            &thdn_a,
            &thdn_b,
            Some(&bode_a),
            Some(&bode_b),
            total_trim_b_db,
        );
        cells.push(SweepCompareCell {
            coordinates: coords,
            result: report,
        });
    }

    let summarize = |mut vals: Vec<f64>| -> SweepSummaryStats {
        if vals.is_empty() {
            return SweepSummaryStats {
                min: 0.0,
                mean: 0.0,
                p95: 0.0,
                max: 0.0,
            };
        }
        vals.sort_by(f64::total_cmp);
        let mean = vals.iter().sum::<f64>() / (vals.len() as f64);
        let p95_idx = ((vals.len() - 1) * 95) / 100;
        SweepSummaryStats {
            min: vals[0],
            mean,
            p95: vals[p95_idx],
            max: vals[vals.len() - 1],
        }
    };

    let mut summary = BTreeMap::new();
    summary.insert(
        "mr_stft_db".into(),
        summarize(cells.iter().map(|c| c.result.mr_stft_db).collect()),
    );
    summary.insert(
        "bode_mag_rmse_db".into(),
        summarize(
            cells
                .iter()
                .map(|c| {
                    c.result
                        .bode_diff
                        .as_ref()
                        .map(|b| b.bode_mag_rmse_db)
                        .unwrap_or(0.0)
                })
                .collect(),
        ),
    );
    summary.insert(
        "harmonic_profile_rmse_db".into(),
        summarize(
            cells
                .iter()
                .map(|c| c.result.harmonic_profile_rmse_db)
                .collect(),
        ),
    );
    summary.insert(
        "log_envelope_rmse_db".into(),
        summarize(
            cells
                .iter()
                .map(|c| c.result.log_envelope_rmse_db)
                .collect(),
        ),
    );

    let out = SweepCompareMatrixOutput {
        plugin_a: inst_a.descriptor().name.clone(),
        plugin_b: inst_b.descriptor().name.clone(),
        sample_rate: sr,
        axes,
        total_cells: cells.len(),
        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
        summary,
        cells,
    };

    if json_output {
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        println!(
            "=== In-Process Sweep Compare: {} vs {} ({} cells in {:.1} ms) ===",
            out.plugin_a, out.plugin_b, out.total_cells, out.elapsed_ms
        );
        for c in &out.cells {
            let coord_str: Vec<String> = c
                .coordinates
                .iter()
                .map(|(k, v)| format!("{k}={v:.3}"))
                .collect();
            let bode_rmse = c
                .result
                .bode_diff
                .as_ref()
                .map(|b| b.bode_mag_rmse_db)
                .unwrap_or(0.0);
            println!(
                "  [{}] -> MR-STFT={:.2}dB | BodeRMSE={:.2}dB | H2..10_RMSE={:.2}dB | EnvRMSE={:.2}dB",
                coord_str.join(", "),
                c.result.mr_stft_db,
                bode_rmse,
                c.result.harmonic_profile_rmse_db,
                c.result.log_envelope_rmse_db
            );
        }
    }
    Ok(())
}
