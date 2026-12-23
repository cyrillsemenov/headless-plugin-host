use crate::oversample::linear_to_db;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DynamicsCurvePoint {
    pub input_dbfs: f64,
    pub output_dbfs: f64,
    pub gain_db: f64,
    pub gr_db: f64,
    pub local_ratio: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RatioAtGrPoint {
    pub gr_db: f64,
    pub input_dbfs: Option<f64>,
    pub ratio: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdaReport {
    pub short_burst_ms: f64,
    pub long_burst_ms: f64,
    pub short_gr_db: f64,
    pub long_gr_db: f64,
    pub release_short_ms: f64,
    pub release_short_t90_ms: f64,
    pub release_long_ms: f64,
    pub release_long_t90_ms: f64,
    pub pda_ratio: f64,
    pub short_recovery_50ms_db: f64,
    pub short_recovery_200ms_db: f64,
    pub short_remaining_gr_50ms_db: f64,
    pub short_remaining_gr_200ms_db: f64,
    pub long_recovery_50ms_db: f64,
    pub long_recovery_200ms_db: f64,
    pub long_remaining_gr_50ms_db: f64,
    pub long_remaining_gr_200ms_db: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DynamicsReport {
    pub sample_rate: f64,
    pub detected_latency_samples: f64,
    pub linear_gain_db: f64,
    pub static_curve: Vec<DynamicsCurvePoint>,
    pub estimated_ratio: f64,
    pub estimated_threshold_dbfs: Option<f64>,
    pub knee_width_db: Option<f64>,
    pub ratio_at_gr: Vec<RatioAtGrPoint>,
    pub attack_tau63_ms: f64,
    pub attack_t10_90_ms: f64,
    pub attack_overshoot_db: f64,
    pub transient_overshoot_db: f64,
    pub release_t63_ms: f64,
    pub release_t90_ms: f64,
    pub max_gain_reduction_db: f64,
    pub pda: Option<PdaReport>,
}

#[derive(Debug, Clone, Copy)]
pub struct DynamicsConfig {
    pub step_db: f64,
    pub tail_sec: f64,
    pub reported_latency: Option<u32>,
    pub include_pda: bool,
}

impl Default for DynamicsConfig {
    fn default() -> Self {
        Self {
            step_db: 2.0,
            tail_sec: 1.65,
            reported_latency: None,
            include_pda: true,
        }
    }
}

struct LinearCalib {
    detected_latency_samples: f64,
    lat_int: usize,
    lin_gain_fc: f64,
    step_up_norm: Vec<f64>,
    step_down_norm: Vec<f64>,
    cal_pre: usize,
    cal_post: usize,
}

struct BurstBallistics {
    gr_db: f64,
    attack_tau63_ms: f64,
    attack_t10_90_ms: f64,
    attack_overshoot_db: f64,
    transient_overshoot_db: f64,
    release_t63_ms: f64,
    release_t90_ms: f64,
    recovery_50ms_db: f64,
    recovery_200ms_db: f64,
    remaining_gr_50ms_db: f64,
    remaining_gr_200ms_db: f64,
}

/// Render a 4-phase orthogonal/antipodal quadrature carrier envelope `E[n] = sqrt(0.5 * sum(y_k[n]^2))`.
/// Strictly causal, zero carrier ripple at every sample, and cancels DC/even-harmonic cross-terms.
fn render_quadrature_envelope<F>(
    sample_rate: f64,
    amp_profile: &[f64],
    phase_origin: usize,
    pad_tail: usize,
    render_mono_fn: &mut F,
) -> Vec<f64>
where
    F: FnMut(&[f32]) -> Vec<f32>,
{
    let fc = (sample_rate * 0.125).clamp(4000.0, 10000.0);
    let w = 2.0 * PI * fc / sample_rate;
    let total_len = amp_profile.len() + pad_tail;
    let mut sum_sq = vec![0.0f64; total_len];

    for k in 0..4 {
        let phi = PI * 0.125 + (k as f64) * (PI * 0.5);
        let mut stim = vec![0.0f32; total_len];
        for (n, &amp) in amp_profile.iter().enumerate() {
            let theta = w * ((n as isize - phase_origin as isize) as f64) + phi;
            stim[n] = (amp * theta.cos()) as f32;
        }
        let out = render_mono_fn(&stim);
        let copy_len = out.len().min(total_len);
        for i in 0..copy_len {
            let s = if out[i].is_finite() {
                out[i] as f64
            } else {
                0.0
            };
            sum_sq[i] += s * s;
        }
    }

    sum_sq.into_iter().map(|v| (0.5 * v).sqrt()).collect()
}

fn calibrate_linear_quadrature<F>(
    sample_rate: f64,
    reported_latency: Option<u32>,
    render_mono_fn: &mut F,
) -> LinearCalib
where
    F: FnMut(&[f32]) -> Vec<f32>,
{
    let n_pre = (0.020 * sample_rate).round() as usize;
    let n_hi = (0.030 * sample_rate).round() as usize;
    let n_post = (0.030 * sample_rate).round() as usize;
    let n_cal_up = n_pre;
    let n_cal_down = n_pre + n_hi;
    let total = n_cal_down + n_post;

    let amp_low = 10.0f64.powf(-66.0 / 20.0);
    let amp_high = 10.0f64.powf(-54.0 / 20.0);
    let mut profile = Vec::with_capacity(total);
    for i in 0..total {
        if i >= n_cal_up && i < n_cal_down {
            profile.push(amp_high);
        } else {
            profile.push(amp_low);
        }
    }

    let pad_tail = (reported_latency.unwrap_or(0) as usize).min(65536) + 1024;
    let env = render_quadrature_envelope(sample_rate, &profile, n_cal_up, pad_tail, render_mono_fn);

    let pre_end = n_cal_up.saturating_sub(8);
    let pre_start = n_cal_up / 2;
    let e_low = if pre_end > pre_start {
        env[pre_start..pre_end].iter().sum::<f64>() / ((pre_end - pre_start) as f64)
    } else {
        0.0
    };

    let rep_lat = reported_latency.unwrap_or(0) as usize;
    let hi_start = (n_cal_up + rep_lat + n_hi / 3).min(env.len().saturating_sub(16));
    let hi_end = (n_cal_up + rep_lat + (n_hi * 2) / 3)
        .max(hi_start + 1)
        .min(env.len());
    let e_high = env[hi_start..hi_end].iter().sum::<f64>() / ((hi_end - hi_start).max(1) as f64);

    let cal_pre = 16usize;
    let cal_post = 32usize;

    if e_high > amp_high * 1e-3 && e_high > e_low * 1.5 {
        let mid = 0.5 * (e_low + e_high);
        let search_start = n_cal_up;
        let search_end = (n_cal_down + pad_tail).min(env.len());
        let mut crossing = n_cal_up as f64;
        for idx in (search_start + 1)..search_end {
            if env[idx] >= mid {
                let y0 = env[idx - 1];
                let y1 = env[idx];
                let frac = if (y1 - y0).abs() > 1e-18 {
                    ((mid - y0) / (y1 - y0)).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                crossing = ((idx - 1) as f64) + frac;
                break;
            }
        }
        let detected_latency_samples = (crossing - (n_cal_up as f64)).max(0.0);
        let lat_int = detected_latency_samples.round() as usize;
        let lin_gain_fc = e_high / amp_high;

        let mut step_up_norm = Vec::with_capacity(cal_pre + cal_post + 1);
        let u0 = n_cal_up + lat_int;
        let denom_hi = (e_high - e_low).max(1e-18);
        for offset in -(cal_pre as isize)..=(cal_post as isize) {
            let idx = (u0 as isize + offset).clamp(0, (env.len() - 1) as isize) as usize;
            let norm = ((env[idx] - e_low) / denom_hi).clamp(0.0, 1.5);
            step_up_norm.push(norm);
        }

        let mut step_down_norm = Vec::with_capacity(cal_pre + cal_post + 1);
        let d0 = n_cal_down + lat_int;
        for offset in -(cal_pre as isize)..=(cal_post as isize) {
            let idx = (d0 as isize + offset).clamp(0, (env.len() - 1) as isize) as usize;
            let norm = ((env[idx] - e_low) / denom_hi).clamp(0.0, 1.5);
            step_down_norm.push(norm);
        }

        LinearCalib {
            detected_latency_samples,
            lat_int,
            lin_gain_fc,
            step_up_norm,
            step_down_norm,
            cal_pre,
            cal_post,
        }
    } else {
        LinearCalib {
            detected_latency_samples: rep_lat as f64,
            lat_int: rep_lat,
            lin_gain_fc: 1.0,
            step_up_norm: Vec::new(),
            step_down_norm: Vec::new(),
            cal_pre,
            cal_post,
        }
    }
}

fn measure_burst_ballistics<F>(
    sample_rate: f64,
    calib: &LinearCalib,
    low_dbfs: f64,
    high_dbfs: f64,
    burst_dur_sec: f64,
    tail_sec: f64,
    render_mono_fn: &mut F,
) -> BurstBallistics
where
    F: FnMut(&[f32]) -> Vec<f32>,
{
    let n1 = (0.100 * sample_rate).round() as usize;
    let n_burst = (burst_dur_sec * sample_rate).round().max(16.0) as usize;
    let n2 = n1 + n_burst;
    let tail_eff = tail_sec.max(1.65);
    let n3 = n2 + (tail_eff * sample_rate).round() as usize;

    let amp_low = 10.0f64.powf(low_dbfs / 20.0);
    let amp_high = 10.0f64.powf(high_dbfs / 20.0);
    let mut profile = Vec::with_capacity(n3);
    for i in 0..n3 {
        if i >= n1 && i < n2 {
            profile.push(amp_high);
        } else {
            profile.push(amp_low);
        }
    }

    let pad_tail = calib.lat_int + 256;
    let env = render_quadrature_envelope(sample_rate, &profile, n1, pad_tail, render_mono_fn);

    let u0 = n1 + calib.lat_int;
    let d0 = n2 + calib.lat_int;
    let end_idx = (n3 + calib.lat_int).min(env.len());

    let mut expected_env = vec![calib.lin_gain_fc * amp_low; env.len()];
    for (n, slot) in expected_env.iter_mut().enumerate().take(end_idx) {
        let src_idx = n.saturating_sub(calib.lat_int);
        let base_amp = if n >= calib.lat_int && src_idx < profile.len() {
            profile[src_idx]
        } else {
            amp_low
        };
        let mut amp_eff = base_amp;
        if !calib.step_up_norm.is_empty() {
            let up_off = (n as isize) - (u0 as isize);
            if up_off >= -(calib.cal_pre as isize) && up_off <= (calib.cal_post as isize) {
                let w = calib.step_up_norm[(up_off + calib.cal_pre as isize) as usize];
                amp_eff = amp_low + w * (amp_high - amp_low);
            } else {
                let dn_off = (n as isize) - (d0 as isize);
                if dn_off >= -(calib.cal_pre as isize) && dn_off <= (calib.cal_post as isize) {
                    let w = calib.step_down_norm[(dn_off + calib.cal_pre as isize) as usize];
                    amp_eff = amp_low + w * (amp_high - amp_low);
                }
            }
        }
        *slot = (calib.lin_gain_fc * amp_eff).max(1e-12);
    }

    let mut gain_db = vec![0.0f64; end_idx];
    for i in 0..end_idx {
        gain_db[i] = linear_to_db(env[i] / expected_env[i]);
    }

    let base_start = u0.saturating_sub((0.040 * sample_rate).round() as usize);
    let base_end = u0.saturating_sub((0.005 * sample_rate).round() as usize);
    let baseline_db = if base_end > base_start {
        gain_db[base_start..base_end].iter().sum::<f64>() / ((base_end - base_start) as f64)
    } else {
        0.0
    };

    let rel_gain_db: Vec<f64> = gain_db.iter().map(|&g| g - baseline_db).collect();

    let settle_win = if burst_dur_sec >= 0.10 {
        (0.020 * sample_rate).round() as usize
    } else {
        (0.003 * sample_rate).round() as usize
    }
    .max(4);
    let settle_end = d0.saturating_sub(4).max(u0 + 1);
    let settle_start = settle_end.saturating_sub(settle_win).max(u0);
    let settled_rel_db = if settle_end > settle_start {
        rel_gain_db[settle_start..settle_end].iter().sum::<f64>()
            / ((settle_end - settle_start) as f64)
    } else {
        rel_gain_db
            .get(d0.saturating_sub(1))
            .copied()
            .unwrap_or(0.0)
    };

    let gr_db = (-settled_rel_db).max(0.0);
    if gr_db < 0.5 || d0 <= u0 + 4 || end_idx <= d0 + 8 {
        return BurstBallistics {
            gr_db,
            attack_tau63_ms: 0.0,
            attack_t10_90_ms: 0.0,
            attack_overshoot_db: 0.0,
            transient_overshoot_db: 0.0,
            release_t63_ms: 0.0,
            release_t90_ms: 0.0,
            recovery_50ms_db: 0.0,
            recovery_200ms_db: 0.0,
            remaining_gr_50ms_db: 0.0,
            remaining_gr_200ms_db: 0.0,
        };
    }

    let min_rel_db = rel_gain_db[u0..d0]
        .iter()
        .copied()
        .fold(f64::INFINITY, f64::min);
    let attack_overshoot_db = (settled_rel_db - min_rel_db).max(0.0);

    let peak_burst_env = env[u0..d0].iter().copied().fold(0.0f64, f64::max);
    let settled_burst_env = if settle_end > settle_start {
        env[settle_start..settle_end].iter().sum::<f64>() / ((settle_end - settle_start) as f64)
    } else {
        peak_burst_env
    };
    let transient_overshoot_db =
        (linear_to_db(peak_burst_env) - linear_to_db(settled_burst_env)).max(0.0);

    let gr_trace: Vec<f64> = rel_gain_db[u0..d0].iter().map(|&r| (-r).max(0.0)).collect();

    let find_attack_samples = |alpha: f64| -> f64 {
        let tgt = alpha * gr_db;
        for (k, &val) in gr_trace.iter().enumerate() {
            if val >= tgt {
                if k == 0 {
                    let frac_f1 = (val / gr_db).clamp(1e-6, 0.999_999);
                    let tau_smp = -1.0 / (1.0 - frac_f1).ln();
                    return (-tau_smp * (1.0 - alpha).ln()).max(0.01);
                }
                let prev = gr_trace[k - 1];
                let denom = (val - prev).max(1e-12);
                return (k as f64) + ((tgt - prev) / denom).clamp(0.0, 1.0);
            }
        }
        gr_trace.len() as f64
    };

    let atk_10_smp = find_attack_samples(0.10);
    let atk_63_smp = find_attack_samples(1.0 - (-1.0f64).exp());
    let atk_90_smp = find_attack_samples(0.90);
    let attack_tau63_ms = atk_63_smp * 1000.0 / sample_rate;
    let attack_t10_90_ms = (atk_90_smp - atk_10_smp).max(0.0) * 1000.0 / sample_rate;

    // Release analysis after d0 (skip 4 samples of potential FIR step-down ring while keeping t=0 at d0)
    let tail_len = end_idx - d0;
    let fir_skip = 4usize.min(tail_len.saturating_sub(2));
    let rec_at = |m: usize| -> f64 {
        let idx = (d0 + m).min(end_idx - 1);
        (rel_gain_db[idx] - settled_rel_db).clamp(0.0, gr_db * 1.2)
    };

    let m_50 = ((0.050 * sample_rate).round() as usize).clamp(fir_skip, tail_len - 1);
    let m_200 = ((0.200 * sample_rate).round() as usize).clamp(fir_skip, tail_len - 1);
    let recovery_50ms_db = rec_at(m_50);
    let recovery_200ms_db = rec_at(m_200);
    let remaining_gr_50ms_db = (gr_db - recovery_50ms_db).max(0.0);
    let remaining_gr_200ms_db = (gr_db - recovery_200ms_db).max(0.0);

    let find_release_ms = |alpha: f64| -> Option<f64> {
        let tgt = alpha * gr_db;
        for m in fir_skip..tail_len {
            let cur = rec_at(m);
            if cur >= tgt {
                let prev = if m > fir_skip { rec_at(m - 1) } else { 0.0 };
                let denom = (cur - prev).max(1e-12);
                let frac = ((tgt - prev) / denom).clamp(0.0, 1.0);
                let smp = ((m.saturating_sub(1)) as f64) + frac;
                return Some(smp * 1000.0 / sample_rate);
            }
        }
        None
    };

    let tail_end_rec = rec_at(tail_len.saturating_sub(8));
    let f_end = (tail_end_rec / gr_db).clamp(0.02, 0.999);
    let tau_extrap_ms = (tail_eff * 1000.0) / (-(1.0 - f_end).ln()).max(1e-4);

    let release_t63_ms = find_release_ms(1.0 - (-1.0f64).exp()).unwrap_or(tau_extrap_ms);
    let release_t90_ms = find_release_ms(0.90).unwrap_or_else(|| release_t63_ms * 10.0f64.ln());

    BurstBallistics {
        gr_db,
        attack_tau63_ms,
        attack_t10_90_ms,
        attack_overshoot_db,
        transient_overshoot_db,
        release_t63_ms,
        release_t90_ms,
        recovery_50ms_db,
        recovery_200ms_db,
        remaining_gr_50ms_db,
        remaining_gr_200ms_db,
    }
}

fn interp_gr(curve: &[DynamicsCurvePoint], x: f64) -> f64 {
    if curve.is_empty() {
        return 0.0;
    }
    if x <= curve[0].input_dbfs {
        return curve[0].gr_db;
    }
    for w in curve.windows(2) {
        if x >= w[0].input_dbfs && x <= w[1].input_dbfs {
            let span = (w[1].input_dbfs - w[0].input_dbfs).max(1e-9);
            let t = (x - w[0].input_dbfs) / span;
            return w[0].gr_db + t * (w[1].gr_db - w[0].gr_db);
        }
    }
    curve.last().map(|p| p.gr_db).unwrap_or(0.0)
}

/// Measure compressor/limiter static transfer curve (`input_dbfs -> output_dbfs`), continuous soft-knee width,
/// local ratio curve (`ratio_at_gr`), sub-ms quadrature attack/release ballistics, and dual-burst PDA recovery.
pub fn analyze_dynamics_with_config<F>(
    sample_rate: f64,
    config: &DynamicsConfig,
    mut render_mono_fn: F,
) -> DynamicsReport
where
    F: FnMut(&[f32]) -> Vec<f32>,
{
    let calib =
        calibrate_linear_quadrature(sample_rate, config.reported_latency, &mut render_mono_fn);
    let step_db = config.step_db.clamp(0.5, 12.0);
    let mut step_levels_db = Vec::new();
    let mut lvl = -48.0f64;
    while lvl <= 24.0 + 1e-6 {
        step_levels_db.push((lvl * 1000.0).round() / 1000.0);
        lvl += step_db;
    }

    let settle_frames = (0.120 * sample_rate).round() as usize;
    let cycles = 50usize;
    let measure_frames = ((cycles as f64) * sample_rate / 1000.0).round() as usize;
    let total_step_frames = calib.lat_int + settle_frames + measure_frames;
    let w_1k = 2.0 * PI * 1000.0 / sample_rate;

    let mut static_curve = Vec::with_capacity(step_levels_db.len());
    for &in_db in &step_levels_db {
        let amp = 10.0f64.powf(in_db / 20.0);
        let stim: Vec<f32> = (0..total_step_frames)
            .map(|n| (amp * (w_1k * (n as f64)).sin()) as f32)
            .collect();
        let out = render_mono_fn(&stim);
        let s_start = (calib.lat_int + settle_frames).min(out.len());
        let s_end = (s_start + measure_frames).min(out.len());
        let steady = &out[s_start..s_end];
        let rms = if !steady.is_empty() {
            (steady
                .iter()
                .filter(|s| s.is_finite())
                .map(|&s| (s as f64) * (s as f64))
                .sum::<f64>()
                / (steady.len() as f64))
                .sqrt()
        } else {
            0.0
        };
        let out_db = linear_to_db(rms * std::f64::consts::SQRT_2);
        static_curve.push(DynamicsCurvePoint {
            input_dbfs: in_db,
            output_dbfs: out_db,
            gain_db: out_db - in_db,
            gr_db: 0.0,
            local_ratio: 1.0,
        });
    }

    let low_pts: Vec<f64> = static_curve
        .iter()
        .filter(|p| p.input_dbfs <= -40.0)
        .map(|p| p.gain_db)
        .collect();
    let linear_gain_db = if !low_pts.is_empty() {
        low_pts.iter().sum::<f64>() / (low_pts.len() as f64)
    } else {
        static_curve.first().map(|p| p.gain_db).unwrap_or(0.0)
    };

    for p in &mut static_curve {
        p.gr_db = (linear_gain_db - p.gain_db).max(0.0);
    }

    let n_pts = static_curve.len();
    let mut slopes_gr = vec![0.0f64; n_pts];
    for i in 0..n_pts {
        let lo = i.saturating_sub(1);
        let hi = (i + 1).min(n_pts - 1);
        let dx = (static_curve[hi].input_dbfs - static_curve[lo].input_dbfs).max(1e-6);
        let dy = static_curve[hi].output_dbfs - static_curve[lo].output_dbfs;
        let dy_dx = dy / dx;
        static_curve[i].local_ratio = if dy_dx > 0.01 {
            (1.0 / dy_dx).clamp(0.1, 100.0)
        } else {
            100.0
        };
        slopes_gr[i] = (1.0 - dy_dx).clamp(0.0, 1.5);
    }

    let max_static_gr = static_curve.iter().map(|p| p.gr_db).fold(0.0f64, f64::max);

    let s_max = static_curve
        .iter()
        .zip(slopes_gr.iter())
        .filter(|(p, _)| p.input_dbfs >= -42.0 && (p.gr_db >= 1.5 || max_static_gr < 1.5))
        .map(|(_, &s)| s)
        .fold(0.0f64, f64::max);

    let (estimated_threshold_dbfs, knee_width_db, estimated_ratio) = if max_static_gr >= 0.8
        && s_max >= 0.08
    {
        let anchor_idx = static_curve
            .iter()
            .zip(slopes_gr.iter())
            .enumerate()
            .find(|(_, (p, &s))| p.input_dbfs >= -42.0 && p.gr_db >= 1.5 && s >= 0.92 * s_max)
            .map(|(idx, _)| idx)
            .unwrap_or_else(|| {
                slopes_gr
                    .iter()
                    .enumerate()
                    .max_by(|a, b| a.1.total_cmp(b.1))
                    .map(|(i, _)| i)
                    .unwrap_or(0)
            });
        let s_anchor = slopes_gr[anchor_idx].max(0.08);
        let x_star = static_curve[anchor_idx].input_dbfs;
        let gr_star = static_curve[anchor_idx].gr_db;
        let t_est = x_star - gr_star / s_anchor;

        // Count intervals straddling the knee transition (0.08*s_max .. 0.92*s_max)
        // A true hard knee (W = 0 dB) has at most 1 straddling interval between T-step and T+step.
        let mut straddle_count = 0usize;
        for w in static_curve.windows(2) {
            let d_gr = (w[1].gr_db - w[0].gr_db) / (w[1].input_dbfs - w[0].input_dbfs).max(1e-6);
            if d_gr > 0.08 * s_anchor && d_gr < 0.92 * s_anchor {
                straddle_count += 1;
            }
        }

        let gr_at_t = interp_gr(&static_curve, t_est);
        let w_est = if straddle_count <= 1 {
            0.0
        } else {
            let raw_w = (8.0 * gr_at_t / s_anchor).max(0.0);
            if raw_w < 0.35 {
                0.0
            } else {
                raw_w
            }
        };
        let ratio_est = (1.0 / (1.0 - s_anchor).max(0.01)).clamp(1.0, 100.0);
        (Some(t_est), Some(w_est), ratio_est)
    } else {
        (None, None, 1.0)
    };

    let ratio_targets = [3.0, 6.0, 12.0, 20.0];
    let ratio_at_gr: Vec<RatioAtGrPoint> = ratio_targets
        .iter()
        .map(|&target_gr| {
            for w in static_curve.windows(2) {
                if w[0].gr_db <= target_gr && w[1].gr_db >= target_gr {
                    let span_gr = (w[1].gr_db - w[0].gr_db).max(1e-9);
                    let t = ((target_gr - w[0].gr_db) / span_gr).clamp(0.0, 1.0);
                    let in_db = w[0].input_dbfs + t * (w[1].input_dbfs - w[0].input_dbfs);
                    let dx = (w[1].input_dbfs - w[0].input_dbfs).max(1e-6);
                    let dy_dx = ((w[1].output_dbfs - w[0].output_dbfs) / dx).max(0.01);
                    let ratio = (1.0 / dy_dx).clamp(1.0, 100.0);
                    return RatioAtGrPoint {
                        gr_db: target_gr,
                        input_dbfs: Some(in_db),
                        ratio: Some(ratio),
                    };
                }
            }
            RatioAtGrPoint {
                gr_db: target_gr,
                input_dbfs: None,
                ratio: None,
            }
        })
        .collect();

    let thresh_ref = estimated_threshold_dbfs.unwrap_or(-18.0);
    let low_dbfs = (thresh_ref - 12.0).clamp(-48.0, -24.0);
    let high_dbfs = if thresh_ref > -6.0 {
        (thresh_ref + 16.0).clamp(0.0, 18.0)
    } else {
        -2.0
    };

    let long_burst = measure_burst_ballistics(
        sample_rate,
        &calib,
        low_dbfs,
        high_dbfs,
        0.250,
        config.tail_sec,
        &mut render_mono_fn,
    );

    let pda = if config.include_pda {
        let short_burst = measure_burst_ballistics(
            sample_rate,
            &calib,
            low_dbfs,
            high_dbfs,
            0.020,
            config.tail_sec,
            &mut render_mono_fn,
        );
        let pda_ratio = if short_burst.release_t63_ms > 1e-4 && long_burst.release_t63_ms > 0.0 {
            long_burst.release_t63_ms / short_burst.release_t63_ms
        } else {
            1.0
        };
        Some(PdaReport {
            short_burst_ms: 20.0,
            long_burst_ms: 250.0,
            short_gr_db: short_burst.gr_db,
            long_gr_db: long_burst.gr_db,
            release_short_ms: short_burst.release_t63_ms,
            release_short_t90_ms: short_burst.release_t90_ms,
            release_long_ms: long_burst.release_t63_ms,
            release_long_t90_ms: long_burst.release_t90_ms,
            pda_ratio,
            short_recovery_50ms_db: short_burst.recovery_50ms_db,
            short_recovery_200ms_db: short_burst.recovery_200ms_db,
            short_remaining_gr_50ms_db: short_burst.remaining_gr_50ms_db,
            short_remaining_gr_200ms_db: short_burst.remaining_gr_200ms_db,
            long_recovery_50ms_db: long_burst.recovery_50ms_db,
            long_recovery_200ms_db: long_burst.recovery_200ms_db,
            long_remaining_gr_50ms_db: long_burst.remaining_gr_50ms_db,
            long_remaining_gr_200ms_db: long_burst.remaining_gr_200ms_db,
        })
    } else {
        None
    };

    DynamicsReport {
        sample_rate,
        detected_latency_samples: calib.detected_latency_samples,
        linear_gain_db,
        static_curve,
        estimated_ratio,
        estimated_threshold_dbfs,
        knee_width_db,
        ratio_at_gr,
        attack_tau63_ms: long_burst.attack_tau63_ms,
        attack_t10_90_ms: long_burst.attack_t10_90_ms,
        attack_overshoot_db: long_burst.attack_overshoot_db,
        transient_overshoot_db: long_burst.transient_overshoot_db,
        release_t63_ms: long_burst.release_t63_ms,
        release_t90_ms: long_burst.release_t90_ms,
        max_gain_reduction_db: long_burst.gr_db.max(max_static_gr),
        pda,
    }
}

/// Measure dynamics using the default 2.0 dB step grid, >= 1.65 s recovery tail, and dual-burst PDA.
pub fn analyze_dynamics_envelope<F>(sample_rate: f64, render_mono_fn: F) -> DynamicsReport
where
    F: FnMut(&[f32]) -> Vec<f32>,
{
    analyze_dynamics_with_config(sample_rate, &DynamicsConfig::default(), render_mono_fn)
}

/// Run only the dual-burst (20 ms vs 250 ms) Program-Dependent Release (`PDA`) probe.
pub fn analyze_pda_only<F>(
    sample_rate: f64,
    tail_sec: f64,
    reported_latency: Option<u32>,
    mut render_mono_fn: F,
) -> PdaReport
where
    F: FnMut(&[f32]) -> Vec<f32>,
{
    let calib = calibrate_linear_quadrature(sample_rate, reported_latency, &mut render_mono_fn);
    let low_dbfs = -30.0;
    let high_dbfs = -2.0;
    let short_burst = measure_burst_ballistics(
        sample_rate,
        &calib,
        low_dbfs,
        high_dbfs,
        0.020,
        tail_sec,
        &mut render_mono_fn,
    );
    let long_burst = measure_burst_ballistics(
        sample_rate,
        &calib,
        low_dbfs,
        high_dbfs,
        0.250,
        tail_sec,
        &mut render_mono_fn,
    );
    let pda_ratio = if short_burst.release_t63_ms > 1e-4 && long_burst.release_t63_ms > 0.0 {
        long_burst.release_t63_ms / short_burst.release_t63_ms
    } else {
        1.0
    };
    PdaReport {
        short_burst_ms: 20.0,
        long_burst_ms: 250.0,
        short_gr_db: short_burst.gr_db,
        long_gr_db: long_burst.gr_db,
        release_short_ms: short_burst.release_t63_ms,
        release_short_t90_ms: short_burst.release_t90_ms,
        release_long_ms: long_burst.release_t63_ms,
        release_long_t90_ms: long_burst.release_t90_ms,
        pda_ratio,
        short_recovery_50ms_db: short_burst.recovery_50ms_db,
        short_recovery_200ms_db: short_burst.recovery_200ms_db,
        short_remaining_gr_50ms_db: short_burst.remaining_gr_50ms_db,
        short_remaining_gr_200ms_db: short_burst.remaining_gr_200ms_db,
        long_recovery_50ms_db: long_burst.recovery_50ms_db,
        long_recovery_200ms_db: long_burst.recovery_200ms_db,
        long_remaining_gr_50ms_db: long_burst.remaining_gr_50ms_db,
        long_remaining_gr_200ms_db: long_burst.remaining_gr_200ms_db,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StereoReport {
    pub phase_correlation: f64,
    pub lr_balance_db: f64,
    pub mid_rms_dbfs: f64,
    pub side_rms_dbfs: f64,
    pub mid_side_ratio_db: f64,
    pub stereo_width: f64,
}

/// Analyze stereo phase correlation (`-1.0 .. +1.0`), L/R balance (`dB`), Mid/Side RMS (`dBFS`),
/// and stereo width (`0.0 = mono`, `0.5 = uncorrelated`, `1.0 = pure anti-phase side`).
pub fn analyze_stereo_image(left: &[f32], right: &[f32]) -> StereoReport {
    let n = left.len().min(right.len());
    if n == 0 {
        return StereoReport {
            phase_correlation: 1.0,
            lr_balance_db: 0.0,
            mid_rms_dbfs: -400.0,
            side_rms_dbfs: -400.0,
            mid_side_ratio_db: 0.0,
            stereo_width: 0.0,
        };
    }

    let mut sum_ll = 0.0f64;
    let mut sum_rr = 0.0f64;
    let mut sum_lr = 0.0f64;
    let mut sum_mid_sq = 0.0f64;
    let mut sum_side_sq = 0.0f64;

    for i in 0..n {
        let l = if left[i].is_finite() {
            left[i] as f64
        } else {
            0.0
        };
        let r = if right[i].is_finite() {
            right[i] as f64
        } else {
            0.0
        };
        sum_ll += l * l;
        sum_rr += r * r;
        sum_lr += l * r;

        let mid = 0.5 * (l + r);
        let side = 0.5 * (l - r);
        sum_mid_sq += mid * mid;
        sum_side_sq += side * side;
    }

    let denom = (sum_ll * sum_rr).sqrt();
    let phase_correlation = if denom > 1e-24 {
        (sum_lr / denom).clamp(-1.0, 1.0)
    } else {
        1.0
    };

    let nf = n as f64;
    let l_rms = (sum_ll / nf).sqrt();
    let r_rms = (sum_rr / nf).sqrt();
    let mid_rms = (sum_mid_sq / nf).sqrt();
    let side_rms = (sum_side_sq / nf).sqrt();

    let lr_balance_db = linear_to_db(l_rms) - linear_to_db(r_rms);
    let mid_rms_dbfs = linear_to_db(mid_rms);
    let side_rms_dbfs = linear_to_db(side_rms);
    let mid_side_ratio_db = mid_rms_dbfs - side_rms_dbfs;
    let stereo_width = if mid_rms + side_rms > 1e-20 {
        (side_rms / (mid_rms + side_rms)).clamp(0.0, 1.0)
    } else {
        0.0
    };

    StereoReport {
        phase_correlation,
        lr_balance_db,
        mid_rms_dbfs,
        side_rms_dbfs,
        mid_side_ratio_db,
        stereo_width,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Simulate a digital/analog compressor with `latency_samples` of delay, `attack_ms`,
    /// `release_ms`, optional underdamped attack overshoot, optional dual-RC PDA, and
    /// Giannoulis soft-knee + high-GR ratio bend.
    #[allow(clippy::too_many_arguments)]
    fn sim_compressor(
        stim: &[f32],
        sample_rate: f64,
        thresh_db: f64,
        knee_db: f64,
        ratio: f64,
        high_gr_ratio: Option<f64>,
        attack_ms: f64,
        release_ms: f64,
        pda_slow_release_ms: Option<f64>,
        overshoot_gain: f64,
        latency_samples: usize,
    ) -> Vec<f32> {
        let atk_alpha = 1.0 - (-1.0 / ((attack_ms / 1000.0) * sample_rate).max(0.05)).exp();
        let rel_alpha = 1.0 - (-1.0 / ((release_ms / 1000.0) * sample_rate).max(1.0)).exp();
        let slow_alpha = pda_slow_release_ms
            .map(|r| 1.0 - (-1.0 / ((r / 1000.0) * sample_rate).max(1.0)).exp())
            .unwrap_or(0.0);

        let mut env_gr = 0.0f64;
        let mut slow_shelf = 0.0f64;
        let mut os_state = 0.0f64;
        let mut peak_det = 0.0f64;
        let peak_decay = 1.0 - (-1.0 / (0.004 * sample_rate)).exp();
        let mut delay_line = vec![0.0f32; latency_samples.max(1)];
        let mut d_pos = 0usize;
        let mut out = Vec::with_capacity(stim.len());

        for &x in stim {
            let x_f = x as f64;
            let abs_x = x_f.abs();
            if abs_x >= peak_det {
                peak_det = abs_x;
            } else {
                peak_det += peak_decay * (abs_x - peak_det);
            }
            let in_db = linear_to_db(peak_det.max(1e-12));

            let over = in_db - thresh_db;
            let raw_gr = if knee_db > 1e-4 {
                if 2.0 * over <= -knee_db {
                    0.0
                } else if 2.0 * over >= knee_db {
                    (1.0 - 1.0 / ratio) * over
                } else {
                    let t = over + knee_db * 0.5;
                    (1.0 - 1.0 / ratio) * (t * t) / (2.0 * knee_db)
                }
            } else if over > 0.0 {
                (1.0 - 1.0 / ratio) * over
            } else {
                0.0
            };

            // Optional feedback-loop high-GR slope bend above 14 dB GR
            let target_gr = if let Some(hi_r) = high_gr_ratio {
                if raw_gr > 14.0 {
                    14.0 + (raw_gr - 14.0) * ((1.0 - 1.0 / hi_r) / (1.0 - 1.0 / ratio))
                } else {
                    raw_gr
                }
            } else {
                raw_gr
            };

            if target_gr > env_gr {
                env_gr += atk_alpha * (target_gr - env_gr);
            } else {
                let floor = if pda_slow_release_ms.is_some() {
                    slow_shelf
                } else {
                    0.0
                };
                let eff_target = target_gr.max(floor);
                env_gr += rel_alpha * (eff_target - env_gr);
                if env_gr < floor {
                    env_gr = floor;
                }
            }

            if pda_slow_release_ms.is_some() {
                if env_gr > slow_shelf {
                    // Charges slowly (tau ~ 120 ms) so 20 ms burst barely charges C21 while 250 ms burst saturates it
                    let chg_alpha = 1.0 - (-1.0 / (0.120 * sample_rate)).exp();
                    slow_shelf += chg_alpha * (env_gr * 0.75 - slow_shelf);
                } else {
                    slow_shelf += slow_alpha * (target_gr - slow_shelf);
                }
            }

            if overshoot_gain > 0.0 {
                let d = (target_gr - env_gr).max(0.0);
                os_state = os_state * 0.996 + 0.05 * d * overshoot_gain;
            }
            let total_gr = (env_gr + os_state).max(0.0);
            let y = (x_f * 10.0f64.powf(-total_gr / 20.0)) as f32;

            if latency_samples > 0 {
                let delayed = delay_line[d_pos];
                delay_line[d_pos] = y;
                d_pos = (d_pos + 1) % latency_samples;
                out.push(delayed);
            } else {
                out.push(y);
            }
        }
        out
    }

    #[test]
    fn test_sub_ms_fet_attack_latency_compensation_and_slow_release() {
        let sr = 48000.0;
        let cfg = DynamicsConfig {
            step_db: 2.0,
            tail_sec: 1.8,
            reported_latency: Some(64),
            include_pda: false,
        };
        let rep = analyze_dynamics_with_config(sr, &cfg, |stim| {
            sim_compressor(
                stim, sr, -18.0, 0.0, 10.0, None, 0.020, // 20 us FET attack
                800.0, // 800 ms release
                None, 0.0, 64, // 64 samples PDC latency
            )
        });
        assert!(
            (rep.detected_latency_samples - 64.0).abs() < 2.0,
            "Expected ~64 samples latency, got {}",
            rep.detected_latency_samples
        );
        assert!(
            rep.attack_tau63_ms > 0.005 && rep.attack_tau63_ms < 0.08,
            "Expected sub-ms ~20 us attack_tau63_ms, got {}",
            rep.attack_tau63_ms
        );
        assert!(
            rep.release_t63_ms > 700.0 && rep.release_t63_ms < 900.0,
            "Expected ~800 ms release_t63_ms, got {}",
            rep.release_t63_ms
        );

        // Also verify attack_overshoot_db on an underdamped 0.8 ms attack
        let rep_os = analyze_dynamics_with_config(
            sr,
            &DynamicsConfig {
                step_db: 6.0,
                tail_sec: 0.5,
                reported_latency: Some(0),
                include_pda: false,
            },
            |stim| sim_compressor(stim, sr, -18.0, 0.0, 10.0, None, 0.8, 100.0, None, 0.5, 0),
        );
        assert!(
            rep_os.attack_overshoot_db > 0.5,
            "Expected measurable attack_overshoot_db, got {}",
            rep_os.attack_overshoot_db
        );
    }

    #[test]
    fn test_program_dependent_release_dual_rc() {
        let sr = 48000.0;
        let cfg = DynamicsConfig {
            step_db: 4.0,
            tail_sec: 1.65,
            reported_latency: Some(0),
            include_pda: true,
        };
        let rep = analyze_dynamics_with_config(sr, &cfg, |stim| {
            sim_compressor(
                stim,
                sr,
                -18.0,
                0.0,
                8.0,
                None,
                0.10,
                40.0,        // fast C22 release: 40 ms
                Some(550.0), // slow C21/RPDA shelf: 550 ms
                0.0,
                0,
            )
        });
        let pda = rep.pda.as_ref();
        assert!(pda.is_some());
        if let Some(p) = pda {
            assert!(
                p.release_short_ms < 90.0,
                "Expected fast short-burst release < 90 ms, got {}",
                p.release_short_ms
            );
            assert!(
                p.release_long_ms > 180.0,
                "Expected slow long-burst release > 180 ms, got {}",
                p.release_long_ms
            );
            assert!(
                p.pda_ratio > 2.0,
                "Expected pda_ratio > 2.0, got {}",
                p.pda_ratio
            );
            assert!(
                p.short_recovery_50ms_db > p.long_recovery_50ms_db + 1.5,
                "Expected short burst to recover faster at 50ms: {} vs {}",
                p.short_recovery_50ms_db,
                p.long_recovery_50ms_db
            );
        }
    }

    #[test]
    fn test_soft_knee_width_and_feedback_ratio_bend() {
        let sr = 48000.0;
        let cfg = DynamicsConfig {
            step_db: 2.0,
            tail_sec: 0.5,
            reported_latency: Some(0),
            include_pda: false,
        };
        // Soft-knee T=-17 dBFS, W=10 dB, 20:1 bending to 4:1 above 14 dB GR
        let soft = analyze_dynamics_with_config(sr, &cfg, |stim| {
            sim_compressor(
                stim,
                sr,
                -17.0,
                10.0,
                20.0,
                Some(4.0),
                0.5,
                50.0,
                None,
                0.0,
                0,
            )
        });
        let thresh = soft.estimated_threshold_dbfs.unwrap_or(0.0);
        let knee = soft.knee_width_db.unwrap_or(0.0);
        assert!(
            (thresh - (-17.0)).abs() < 0.8,
            "Expected threshold ~ -17.0 dBFS, got {thresh}"
        );
        assert!(
            (knee - 10.0).abs() < 1.5,
            "Expected knee_width_db ~ 10.0 dB, got {knee}"
        );
        let r6 = soft
            .ratio_at_gr
            .iter()
            .find(|r| (r.gr_db - 6.0).abs() < 0.1)
            .and_then(|r| r.ratio)
            .unwrap_or(1.0);
        let r20 = soft
            .ratio_at_gr
            .iter()
            .find(|r| (r.gr_db - 20.0).abs() < 0.1)
            .and_then(|r| r.ratio)
            .unwrap_or(1.0);
        assert!(r6 > 12.0, "Expected ratio at 6 dB GR > 12:1, got {r6}");
        assert!(
            r20 < 7.0,
            "Expected bent ratio at 20 dB GR < 7:1, got {r20}"
        );

        // Hard-knee W=0 dB at T=-17 dBFS (mid-bin between -18 and -16)
        let hard = analyze_dynamics_with_config(sr, &cfg, |stim| {
            sim_compressor(stim, sr, -17.0, 0.0, 10.0, None, 0.5, 50.0, None, 0.0, 0)
        });
        assert!(
            hard.knee_width_db.unwrap_or(99.0) < 0.5,
            "Expected hard knee_width_db < 0.5 dB, got {:?}",
            hard.knee_width_db
        );
    }
}
