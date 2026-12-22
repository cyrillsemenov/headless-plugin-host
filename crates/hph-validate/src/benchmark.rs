use crate::stream::infer_channel_counts;
use crate::types::{BenchConfig, BenchmarkReport, DspBenchBlockStats};
use hph_core::*;
use hph_dsp::*;
use hph_rt_check::*;
use std::time::Instant;

/// Run DSP & optional GUI benchmarks across sample rates and buffer sizes with default PinkNoise stimulus.
pub fn run_benchmarks(
    plugin: &mut dyn PluginInstance,
    sample_rates: &[f64],
    block_sizes: &[usize],
    blocks_per_config: usize,
    bench_gui: bool,
) -> HostResult<BenchmarkReport> {
    let cfg = BenchConfig {
        sample_rates: sample_rates.to_vec(),
        block_sizes: block_sizes.to_vec(),
        blocks_per_config,
        bench_gui,
        signal: SignalSpec::PinkNoise {
            amplitude: 0.5,
            seed: 42,
        },
        custom_input_channels: None,
        param_events: Vec::new(),
    };
    run_benchmarks_with_config(plugin, &cfg)
}

/// Run parameterized, signal-driven, channel-normalized DSP & optional GUI benchmarks.
pub fn run_benchmarks_with_config(
    plugin: &mut dyn PluginInstance,
    cfg: &BenchConfig,
) -> HostResult<BenchmarkReport> {
    let descriptor = plugin.descriptor().clone();
    let (in_ch, out_ch) = infer_channel_counts(plugin);
    let active_channels = out_ch.max(in_ch).max(1);
    let note_in_port = plugin.note_input_port();
    let mut dsp_configs = Vec::new();

    for &sr in &cfg.sample_rates {
        let stim_len = cfg
            .custom_input_channels
            .as_ref()
            .and_then(|chs| chs.first().map(|c| c.len()))
            .unwrap_or_else(|| (sr.round() as usize).max(4096));

        let full_in_bufs: Vec<Vec<f32>> = if let Some(ref custom) = cfg.custom_input_channels {
            (0..in_ch.max(1))
                .map(|c| {
                    custom
                        .get(c % custom.len().max(1))
                        .cloned()
                        .unwrap_or_else(|| vec![0.0; stim_len])
                })
                .collect()
        } else {
            let mono = generate_signal(&cfg.signal, sr, stim_len);
            vec![mono; in_ch.max(1)]
        };

        for &blk in &cfg.block_sizes {
            let mut out_bufs = vec![vec![0.0f32; blk]; out_ch.max(1)];
            let mut warmup_events = cfg.param_events.clone();
            if let Some(port_index) = note_in_port {
                warmup_events.push(ProcessEvent::NoteOn {
                    sample_offset: 0,
                    port_index,
                    channel: 0,
                    key: 60,
                    note_id: 1,
                    velocity: 0.8,
                });
            }

            plugin.activate(sr, 1, blk as u32)?;
            plugin.start_processing()?;
            plugin.reset();
            if !cfg.param_events.is_empty() {
                let mut flush_ev = Vec::new();
                let _ = plugin.flush_params(&cfg.param_events, &mut flush_ev);
            }

            let slice_for_iter = |iter_idx: usize| -> Vec<Vec<f32>> {
                let total = full_in_bufs[0].len().max(1);
                let start = (iter_idx * blk) % total;
                full_in_bufs
                    .iter()
                    .map(|ch| {
                        let mut v = Vec::with_capacity(blk);
                        for k in 0..blk {
                            v.push(ch[(start + k) % total]);
                        }
                        v
                    })
                    .collect()
            };

            // Warmup 8 blocks so oversamplers, parameter smoothers & Newton solvers reach steady-state
            for w in 0..8 {
                let w_in = slice_for_iter(w);
                let in_slices: Vec<&[f32]> = w_in.iter().map(|c| c.as_slice()).collect();
                let mut out_slices: Vec<&mut [f32]> =
                    out_bufs.iter_mut().map(|c| c.as_mut_slice()).collect();
                let mut out_ev = Vec::with_capacity(8);
                let evs = if w == 0 { &warmup_events[..] } else { &[] };
                let mut pb = AudioProcessBuffers {
                    inputs: &in_slices,
                    outputs: &mut out_slices,
                    num_frames: blk,
                    steady_time: (w * blk) as i64,
                };
                let _ = plugin.process(&mut pb, evs, &mut out_ev);
            }

            let n_iters = cfg.blocks_per_config.max(20);
            let mut times_us = Vec::with_capacity(n_iters);
            let mut total_rt_allocs = RtAllocStats::default();

            for i in 0..n_iters {
                let cur_in = slice_for_iter(i + 8);
                let in_slices: Vec<&[f32]> = cur_in.iter().map(|c| c.as_slice()).collect();
                let mut out_slices: Vec<&mut [f32]> =
                    out_bufs.iter_mut().map(|c| c.as_mut_slice()).collect();
                let mut out_ev = Vec::with_capacity(8);
                let mut pb = AudioProcessBuffers {
                    inputs: &in_slices,
                    outputs: &mut out_slices,
                    num_frames: blk,
                    steady_time: ((i + 8) * blk) as i64,
                };

                let t0 = Instant::now();
                let (res, rt) = with_rt_alloc_guard(|| plugin.process(&mut pb, &[], &mut out_ev));
                let elapsed_us = t0.elapsed().as_secs_f64() * 1e6;
                res?;

                times_us.push(elapsed_us);
                total_rt_allocs.alloc_calls += rt.alloc_calls;
                total_rt_allocs.free_calls += rt.free_calls;
                total_rt_allocs.bytes_allocated += rt.bytes_allocated;
            }

            plugin.stop_processing();
            plugin.deactivate();

            times_us.sort_by(f64::total_cmp);
            let mean_us = times_us.iter().sum::<f64>() / (n_iters as f64);
            let p50_us = times_us[n_iters / 2];
            let p90_us = times_us[(n_iters * 90) / 100];
            let p99_us = times_us[(n_iters * 99) / 100];
            let max_us = *times_us.last().unwrap_or(&0.0);

            let buffer_deadline_us = (blk as f64) / sr * 1e6;
            let cpu_load_percent = (mean_us / buffer_deadline_us) * 100.0;
            let realtime_speedup_x = buffer_deadline_us / mean_us.max(1e-6);
            let ns_per_sample_instance = (mean_us * 1000.0) / (blk.max(1) as f64);
            let ns_per_sample_per_channel = ns_per_sample_instance / (active_channels as f64);
            let mono_equiv_speedup_x = realtime_speedup_x * (active_channels as f64);

            dsp_configs.push(DspBenchBlockStats {
                sample_rate: sr,
                block_size: blk,
                blocks_processed: n_iters,
                active_channels,
                mean_us,
                p50_us,
                p90_us,
                p99_us,
                max_us,
                ns_per_sample_instance,
                ns_per_sample_per_channel,
                buffer_deadline_us,
                cpu_load_percent,
                realtime_speedup_x,
                mono_equiv_speedup_x,
                rt_allocs: total_rt_allocs,
            });
        }
    }

    // Measure Denormal CPU Slowdown Ratio (normal amplitude vs subnormal noise at 48kHz / 256)
    let denormal_slowdown_ratio = {
        let sr = 48000.0;
        let blk = 256;
        let normal_in = vec![
            generate_signal(
                &SignalSpec::WhiteNoise {
                    amplitude: 0.25,
                    seed: 1,
                },
                sr,
                blk,
            );
            in_ch.max(1)
        ];
        let sub_in =
            vec![generate_signal(&SignalSpec::SubnormalNoise { seed: 2 }, sr, blk); in_ch.max(1)];
        let mut out_bufs = vec![vec![0.0f32; blk]; out_ch.max(1)];

        plugin.activate(sr, 1, blk as u32)?;
        plugin.start_processing()?;
        plugin.reset();
        if !cfg.param_events.is_empty() {
            let mut flush_ev = Vec::new();
            let _ = plugin.flush_params(&cfg.param_events, &mut flush_ev);
        }

        let t_norm = Instant::now();
        for i in 0..100 {
            let in_s: Vec<&[f32]> = normal_in.iter().map(|c| c.as_slice()).collect();
            let mut out_s: Vec<&mut [f32]> =
                out_bufs.iter_mut().map(|c| c.as_mut_slice()).collect();
            let mut ev = Vec::new();
            let evs = if i == 0 { &cfg.param_events[..] } else { &[] };
            let mut pb = AudioProcessBuffers {
                inputs: &in_s,
                outputs: &mut out_s,
                num_frames: blk,
                steady_time: (i * blk) as i64,
            };
            let _ = plugin.process(&mut pb, evs, &mut ev);
        }
        let norm_us = t_norm.elapsed().as_secs_f64().max(1e-9);

        plugin.reset();
        let t_sub = Instant::now();
        for i in 0..100 {
            let in_s: Vec<&[f32]> = sub_in.iter().map(|c| c.as_slice()).collect();
            let mut out_s: Vec<&mut [f32]> =
                out_bufs.iter_mut().map(|c| c.as_mut_slice()).collect();
            let mut ev = Vec::new();
            let evs = if i == 0 { &cfg.param_events[..] } else { &[] };
            let mut pb = AudioProcessBuffers {
                inputs: &in_s,
                outputs: &mut out_s,
                num_frames: blk,
                steady_time: (i * blk) as i64,
            };
            let _ = plugin.process(&mut pb, evs, &mut ev);
        }
        let sub_us = t_sub.elapsed().as_secs_f64();

        plugin.stop_processing();
        plugin.deactivate();

        sub_us / norm_us
    };

    let gui_benchmark = if cfg.bench_gui {
        hph_gui::benchmark_plugin_gui(plugin, 30).ok()
    } else {
        None
    };

    Ok(BenchmarkReport {
        descriptor,
        active_channels,
        dsp_configs,
        denormal_slowdown_ratio,
        gui_benchmark,
    })
}
