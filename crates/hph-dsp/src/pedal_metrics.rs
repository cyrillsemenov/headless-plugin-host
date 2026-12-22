use crate::oversample::linear_to_db;
use crate::spectrum::{
    analyze_thdn, measure_farina_bode_response, snap_freq_to_coherent_bin, BodeReport,
};
use realfft::RealFftPlanner;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FiveBandIntermodDb {
    pub sub_200hz_dbc: f64,
    pub low_mid_200_720hz_dbc: f64,
    pub mid_720_2khz_dbc: f64,
    pub presence_2k_6khz_dbc: f64,
    pub air_gt_6khz_dbc: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MultitoneReport {
    pub sample_rate: f64,
    pub num_tones: usize,
    pub stimulus_rms_dbfs: f64,
    pub crest_factor_db: f64,
    pub tdn_db: f64,
    pub tdn_percent: f64,
    pub band_intermod_dbc: FiveBandIntermodDb,
}

/// Run a 31-tone Newman-phase coherent multitone TD+N measurement (`25 Hz .. 18 kHz`).
pub fn analyze_multitone<F>(
    sample_rate: f64,
    amp_dbfs: f64,
    reported_latency: Option<u32>,
    mut render_mono_fn: F,
) -> MultitoneReport
where
    F: FnMut(&[f32]) -> Vec<f32>,
{
    let fft_len = 65536usize;
    let lat = (reported_latency.unwrap_or(0) as usize).min(65536);
    let settle = 16384usize;
    let total_frames = lat + settle + fft_len;
    let bin_hz = sample_rate / (fft_len as f64);

    let m_tones = 31usize;
    let mut tone_bins = Vec::with_capacity(m_tones);
    let f_min = 25.0f64;
    let f_max = 18000.0f64.min(sample_rate * 0.42);
    for m in 0..m_tones {
        let f = f_min * (f_max / f_min).powf((m as f64) / ((m_tones - 1) as f64));
        let mut bin = (f / bin_hz).round().max(3.0) as usize;
        if let Some(&prev) = tone_bins.last() {
            if bin <= prev {
                bin = prev + 1;
            }
        }
        if bin < fft_len / 2 - 2 {
            tone_bins.push(bin);
        }
    }

    let num_tones = tone_bins.len().max(1);
    let mut stim_raw = vec![0.0f64; total_frames];
    for (m, &bin) in tone_bins.iter().enumerate() {
        let phi = PI * ((m as f64).powi(2)) / (num_tones as f64);
        let w = 2.0 * PI * (bin as f64) / (fft_len as f64);
        for (n, dst) in stim_raw.iter_mut().enumerate() {
            *dst += (w * (n as f64) + phi).sin();
        }
    }

    let rms_raw = (stim_raw.iter().map(|&x| x * x).sum::<f64>() / (total_frames as f64))
        .sqrt()
        .max(1e-12);
    let target_rms = 10.0f64.powf(amp_dbfs / 20.0) * std::f64::consts::FRAC_1_SQRT_2;
    let scale = target_rms / rms_raw;
    let stim: Vec<f32> = stim_raw.iter().map(|&x| (x * scale) as f32).collect();

    let out = render_mono_fn(&stim);
    let start = (lat + settle).min(out.len());
    let end = (start + fft_len).min(out.len());
    let mut steady: Vec<f64> = out[start..end].iter().map(|&s| s as f64).collect();
    if steady.len() < fft_len {
        steady.resize(fft_len, 0.0);
    }

    let out_rms = (steady.iter().map(|&x| x * x).sum::<f64>() / (fft_len as f64)).sqrt();
    let out_peak = steady
        .iter()
        .map(|&x| x.abs())
        .fold(0.0f64, f64::max)
        .max(1e-12);
    let crest_factor_db = linear_to_db(out_peak / out_rms.max(1e-12));

    let mut planner = RealFftPlanner::<f64>::new();
    let r2c = planner.plan_fft_forward(fft_len);
    let mut spec = r2c.make_output_vec();
    let _ = r2c.process(&mut steady, &mut spec);

    let mut is_tone_bin = vec![false; spec.len()];
    let mut tone_power = 0.0;
    for &b in &tone_bins {
        if b < spec.len() {
            is_tone_bin[b] = true;
            tone_power += spec[b].norm_sqr();
        }
    }
    let total_tone_power = tone_power.max(1e-30);

    let mut im_total = 0.0;
    let mut b_sub = 0.0;
    let mut b_low = 0.0;
    let mut b_mid = 0.0;
    let mut b_pres = 0.0;
    let mut b_air = 0.0;

    for (b, c) in spec.iter().enumerate().skip(3) {
        let f = (b as f64) * bin_hz;
        if f > 20000.0 || f >= sample_rate * 0.48 {
            break;
        }
        if is_tone_bin[b] {
            continue;
        }
        let p = c.norm_sqr();
        im_total += p;
        if f < 200.0 {
            b_sub += p;
        } else if f < 720.0 {
            b_low += p;
        } else if f < 2000.0 {
            b_mid += p;
        } else if f < 6000.0 {
            b_pres += p;
        } else {
            b_air += p;
        }
    }

    let tdn_ratio = (im_total / total_tone_power).sqrt();
    let to_dbc = |p: f64| -> f64 { 10.0 * (p / total_tone_power).max(1e-30).log10() };

    MultitoneReport {
        sample_rate,
        num_tones,
        stimulus_rms_dbfs: linear_to_db(target_rms * std::f64::consts::SQRT_2),
        crest_factor_db,
        tdn_db: linear_to_db(tdn_ratio),
        tdn_percent: tdn_ratio * 100.0,
        band_intermod_dbc: FiveBandIntermodDb {
            sub_200hz_dbc: to_dbc(b_sub),
            low_mid_200_720hz_dbc: to_dbc(b_low),
            mid_720_2khz_dbc: to_dbc(b_mid),
            presence_2k_6khz_dbc: to_dbc(b_pres),
            air_gt_6khz_dbc: to_dbc(b_air),
        },
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FreqSweepPoint {
    pub freq_hz: f64,
    pub output_dbfs: f64,
    pub thd_percent: f64,
    pub thd_db: f64,
    pub even_thd_db: f64,
    pub odd_thd_db: f64,
    pub waveform_rms_over_peak_db: f64,
    pub max_slew_per_sample: f64,
    pub max_slew_norm_v_per_us: f64,
    pub inharmonic_alias_floor_dbc: f64,
    pub max_alias_spur_dbc: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FreqSweepReport {
    pub sample_rate: f64,
    pub drive_dbfs: f64,
    pub slew_limiting_corner_hz: Option<f64>,
    pub lf_rms_over_peak_db: f64,
    pub hf_rms_over_peak_db: f64,
    pub worst_alias_floor_dbc: f64,
    pub points: Vec<FreqSweepPoint>,
}

/// Coherent Frequency x THD / Slew-Rate / Aliasing sweep (`82.4 Hz .. 7.04 kHz`) at fixed hot drive.
pub fn analyze_freq_sweep<F>(
    sample_rate: f64,
    drive_dbfs: f64,
    reported_latency: Option<u32>,
    mut render_mono_fn: F,
) -> FreqSweepReport
where
    F: FnMut(&[f32]) -> Vec<f32>,
{
    let nominal_freqs = [
        82.41, 110.0, 220.0, 440.0, 880.0, 1760.0, 3520.0, 5000.0, 7040.0,
    ];
    let fft_len = 32768usize;
    let lat = (reported_latency.unwrap_or(0) as usize).min(65536);
    let settle = 8192usize;
    let total_frames = lat + settle + fft_len;
    let amp = 10.0f64.powf(drive_dbfs / 20.0);
    let bin_hz = sample_rate / (fft_len as f64);

    let mut planner = RealFftPlanner::<f64>::new();
    let r2c = planner.plan_fft_forward(fft_len);

    let mut points = Vec::new();
    let mut worst_alias_floor_dbc = -200.0f64;

    for &nom_f in &nominal_freqs {
        if nom_f >= sample_rate * 0.42 {
            continue;
        }
        // Snap to odd integer bin so harmonics and folded aliases remain separated
        let mut k0 = (nom_f / bin_hz).round().max(3.0) as usize;
        if k0.is_multiple_of(2) {
            k0 += 1;
        }
        let f_coh = (k0 as f64) * bin_hz;
        let w = 2.0 * PI * f_coh / sample_rate;
        let stim: Vec<f32> = (0..total_frames)
            .map(|n| (amp * (w * (n as f64)).sin()) as f32)
            .collect();

        let out = render_mono_fn(&stim);
        let start = (lat + settle).min(out.len());
        let end = (start + fft_len).min(out.len());
        let steady = &out[start..end];

        let mut rms_sq = 0.0;
        let mut peak = 0.0f64;
        let mut max_slew = 0.0f64;
        for (i, &s) in steady.iter().enumerate() {
            let v = if s.is_finite() { s as f64 } else { 0.0 };
            rms_sq += v * v;
            peak = peak.max(v.abs());
            if i > 0 {
                let prev = if steady[i - 1].is_finite() {
                    steady[i - 1] as f64
                } else {
                    0.0
                };
                max_slew = max_slew.max((v - prev).abs());
            }
        }
        let rms = (rms_sq / (steady.len().max(1) as f64)).sqrt();
        let output_dbfs = linear_to_db(rms * std::f64::consts::SQRT_2);
        let waveform_rms_over_peak_db = linear_to_db(rms / peak.max(1e-12));
        let max_slew_norm_v_per_us = max_slew * sample_rate / 1e6;

        let thdn = analyze_thdn(steady, sample_rate, f_coh);

        // Coherent rectangular FFT for exact inharmonic alias floor
        let mut rect_buf: Vec<f64> = steady.iter().map(|&s| s as f64).collect();
        if rect_buf.len() < fft_len {
            rect_buf.resize(fft_len, 0.0);
        }
        let mut spec = r2c.make_output_vec();
        let _ = r2c.process(&mut rect_buf, &mut spec);
        let p_fund = spec
            .get(k0)
            .map(|c| c.norm_sqr())
            .unwrap_or(1e-30)
            .max(1e-30);
        let max_harm_order = (spec.len().saturating_sub(1)) / k0.max(1);
        let mut is_harm = vec![false; spec.len()];
        for m in 1..=max_harm_order {
            let hb = m * k0;
            if hb < is_harm.len() {
                is_harm[hb] = true;
            }
        }
        let mut alias_sum = 0.0;
        let mut alias_max = 0.0f64;
        for (b, c) in spec.iter().enumerate().skip(3) {
            if !is_harm[b] {
                let p = c.norm_sqr();
                alias_sum += p;
                alias_max = alias_max.max(p);
            }
        }
        let inharmonic_alias_floor_dbc = 10.0 * (alias_sum / p_fund).max(1e-30).log10();
        let max_alias_spur_dbc = 10.0 * (alias_max / p_fund).max(1e-30).log10();
        worst_alias_floor_dbc = worst_alias_floor_dbc.max(inharmonic_alias_floor_dbc);

        points.push(FreqSweepPoint {
            freq_hz: f_coh,
            output_dbfs,
            thd_percent: thdn.thd_percent,
            thd_db: thdn.thd_db,
            even_thd_db: thdn.even_thd_db,
            odd_thd_db: thdn.odd_thd_db,
            waveform_rms_over_peak_db,
            max_slew_per_sample: max_slew,
            max_slew_norm_v_per_us,
            inharmonic_alias_floor_dbc,
            max_alias_spur_dbc,
        });
    }

    let lf_rms_over_peak_db = points
        .iter()
        .find(|p| p.freq_hz >= 100.0)
        .or_else(|| points.first())
        .map(|p| p.waveform_rms_over_peak_db)
        .unwrap_or(-3.01);
    let hf_rms_over_peak_db = points
        .last()
        .map(|p| p.waveform_rms_over_peak_db)
        .unwrap_or(-3.01);

    let mut slew_limiting_corner_hz = None;
    let drop_target = lf_rms_over_peak_db - 1.2;
    for w in points.windows(2) {
        if w[0].freq_hz >= 150.0
            && w[0].waveform_rms_over_peak_db > drop_target
            && w[1].waveform_rms_over_peak_db <= drop_target
        {
            let span = (w[0].waveform_rms_over_peak_db - w[1].waveform_rms_over_peak_db).max(1e-6);
            let frac = ((w[0].waveform_rms_over_peak_db - drop_target) / span).clamp(0.0, 1.0);
            slew_limiting_corner_hz = Some(w[0].freq_hz + frac * (w[1].freq_hz - w[0].freq_hz));
            break;
        }
    }

    FreqSweepReport {
        sample_rate,
        drive_dbfs,
        slew_limiting_corner_hz,
        lf_rms_over_peak_db,
        hf_rms_over_peak_db,
        worst_alias_floor_dbc,
        points,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PotTaperPoint {
    pub norm_pos: f64,
    pub param_value: f64,
    pub linear_gain_db: f64,
    pub thd_percent: f64,
    pub thd_db: f64,
    pub peak_freq_hz: f64,
    pub cutoff_minus_3db_hz: Option<f64>,
    pub high_shelf_4khz_db: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PotTaperReport {
    pub param_name: String,
    pub param_id: u32,
    pub sample_rate: f64,
    pub dominant_metric: String,
    pub detected_law: String,
    pub direction: String,
    pub midpoint_norm_value: f64,
    pub law_fit_r2: f64,
    pub points: Vec<PotTaperPoint>,
}

/// Sweep a single parameter across `[min..max]` and classify its effective pot taper law.
#[allow(clippy::too_many_arguments)]
pub fn analyze_pot_taper<F>(
    param_name: String,
    param_id: u32,
    min_value: f64,
    max_value: f64,
    sample_rate: f64,
    num_points: usize,
    reported_latency: Option<u32>,
    mut render_with_val_fn: F,
) -> PotTaperReport
where
    F: FnMut(f64, &[f32]) -> Vec<f32>,
{
    let n_pts = num_points.clamp(5, 41);
    let lat = (reported_latency.unwrap_or(0) as usize).min(65536);
    let fft_len = 16384usize;
    let settle = 4096usize;
    let total_frames = lat + settle + fft_len;
    let f_coh = snap_freq_to_coherent_bin(1000.0, sample_rate, fft_len);
    let w = 2.0 * PI * f_coh / sample_rate;

    let amp_lin = 10.0f64.powf(-40.0 / 20.0);
    let amp_hot = 10.0f64.powf(-6.0 / 20.0);
    let stim_lin: Vec<f32> = (0..total_frames)
        .map(|n| (amp_lin * (w * (n as f64)).sin()) as f32)
        .collect();
    let stim_hot: Vec<f32> = (0..total_frames)
        .map(|n| (amp_hot * (w * (n as f64)).sin()) as f32)
        .collect();

    let mut points = Vec::with_capacity(n_pts);
    for i in 0..n_pts {
        let t = (i as f64) / ((n_pts - 1) as f64);
        let val = min_value + t * (max_value - min_value);

        let out_lin = render_with_val_fn(val, &stim_lin);
        let start = (lat + settle).min(out_lin.len());
        let end = (start + fft_len).min(out_lin.len());
        let steady_lin = &out_lin[start..end];
        let rms_lin = (steady_lin
            .iter()
            .map(|&s| (s as f64) * (s as f64))
            .sum::<f64>()
            / (steady_lin.len().max(1) as f64))
            .sqrt();
        let linear_gain_db = linear_to_db(rms_lin * std::f64::consts::SQRT_2) - (-40.0);

        let out_hot = render_with_val_fn(val, &stim_hot);
        let steady_hot = &out_hot[start.min(out_hot.len())..end.min(out_hot.len())];
        let thdn = analyze_thdn(steady_hot, sample_rate, f_coh);

        let bode: BodeReport =
            measure_farina_bode_response(sample_rate, -40.0, reported_latency, |s| {
                render_with_val_fn(val, s)
            });

        points.push(PotTaperPoint {
            norm_pos: t,
            param_value: val,
            linear_gain_db,
            thd_percent: thdn.thd_percent,
            thd_db: thdn.thd_db,
            peak_freq_hz: bode.peak_freq_hz,
            cutoff_minus_3db_hz: bode.cutoff_minus_3db_hz,
            high_shelf_4khz_db: bode.high_shelf_4khz_db,
        });
    }

    let span = |vals: &[f64]| -> f64 {
        let mn = vals.iter().copied().fold(f64::INFINITY, f64::min);
        let mx = vals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        (mx - mn).max(0.0)
    };
    let gain_vals: Vec<f64> = points.iter().map(|p| p.linear_gain_db).collect();
    let thd_vals: Vec<f64> = points.iter().map(|p| p.thd_db.max(-100.0)).collect();
    let fc_vals: Vec<f64> = points
        .iter()
        .map(|p| {
            p.cutoff_minus_3db_hz
                .unwrap_or(p.peak_freq_hz)
                .max(20.0)
                .log2()
                * 6.0
        })
        .collect();

    let (dominant_metric, raw_curve) =
        if span(&thd_vals) > span(&gain_vals) * 1.25 && span(&thd_vals) > span(&fc_vals) {
            ("thd_db".to_string(), thd_vals)
        } else if span(&fc_vals) > span(&gain_vals) {
            ("tone_cutoff_log".to_string(), fc_vals)
        } else {
            ("linear_gain_db".to_string(), gain_vals)
        };

    let y0 = raw_curve.first().copied().unwrap_or(0.0);
    let y1 = raw_curve.last().copied().unwrap_or(0.0);
    let diff = y1 - y0;
    let direction = if diff.abs() < 1e-4 {
        "flat"
    } else if diff > 0.0 {
        "clockwise_increasing"
    } else {
        "clockwise_decreasing"
    };

    let norm_curve: Vec<f64> = if diff.abs() > 1e-6 {
        raw_curve
            .iter()
            .map(|&y| ((y - y0) / diff).clamp(0.0, 1.0))
            .collect()
    } else {
        vec![0.0; points.len()]
    };
    let midpoint_norm_value = norm_curve[n_pts / 2];

    type TaperTemplateFn = fn(f64) -> f64;
    let templates: [(&str, TaperTemplateFn); 4] = [
        ("Linear (B)", |t| t),
        ("LogAudio (15A)", |t| {
            (10.0f64.powf(1.75 * t) - 1.0) / (10.0f64.powf(1.75) - 1.0)
        }),
        ("RevLog (15C)", |t| {
            let u = 1.0 - t;
            1.0 - (10.0f64.powf(1.75 * u) - 1.0) / (10.0f64.powf(1.75) - 1.0)
        }),
        ("S-Curve (W)", |t| 3.0 * t * t - 2.0 * t * t * t),
    ];

    let mean_y = norm_curve.iter().sum::<f64>() / (n_pts as f64);
    let ss_tot = norm_curve
        .iter()
        .map(|&y| (y - mean_y) * (y - mean_y))
        .sum::<f64>()
        .max(1e-12);

    let mut best_law = "Linear (B)";
    let mut best_r2 = -1.0f64;
    for &(name, f_tpl) in &templates {
        let ss_res: f64 = points
            .iter()
            .zip(norm_curve.iter())
            .map(|(p, &y)| {
                let err = y - f_tpl(p.norm_pos);
                err * err
            })
            .sum();
        let r2 = (1.0 - ss_res / ss_tot).clamp(-1.0, 1.0);
        if r2 > best_r2 {
            best_r2 = r2;
            best_law = name;
        }
    }

    PotTaperReport {
        param_name,
        param_id,
        sample_rate,
        dominant_metric,
        detected_law: best_law.to_string(),
        direction: direction.to_string(),
        midpoint_norm_value,
        law_fit_r2: best_r2,
        points,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HysteresisFreqProbe {
    pub freq_hz: f64,
    pub linear_phase_deg: f64,
    pub normalized_loop_area: f64,
    pub shoelace_area: f64,
    pub rising_falling_split_db: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HysteresisReport {
    pub sample_rate: f64,
    pub drive_dbfs: f64,
    pub peak_dc_shift_linear: f64,
    pub peak_dc_shift_dbfs: f64,
    pub bias_recovery_t63_ms: Option<f64>,
    pub bias_recovery_t90_ms: Option<f64>,
    pub sag_gain_delta_db: f64,
    pub mean_deconvolved_loop_area: f64,
    pub is_reactive_nonlinear: bool,
    pub probes: Vec<HysteresisFreqProbe>,
}

/// Apply a zero-phase 2nd-order Butterworth lowpass (`filtfilt` forward+backward) to isolate DC/bias envelope.
fn zero_phase_lowpass_2nd(samples: &[f64], sample_rate: f64, cutoff_hz: f64) -> Vec<f64> {
    if samples.len() < 8 || cutoff_hz >= sample_rate * 0.45 {
        return samples.to_vec();
    }
    let w0 = 2.0 * PI * cutoff_hz / sample_rate;
    let cos_w0 = w0.cos();
    let alpha = w0.sin() / std::f64::consts::SQRT_2;
    let a0 = 1.0 + alpha;
    let b0 = ((1.0 - cos_w0) * 0.5) / a0;
    let b1 = (1.0 - cos_w0) / a0;
    let b2 = b0;
    let a1 = (-2.0 * cos_w0) / a0;
    let a2 = (1.0 - alpha) / a0;

    let run_pass = |input: &[f64]| -> Vec<f64> {
        let mut out = Vec::with_capacity(input.len());
        let mut z1 = 0.0f64;
        let mut z2 = 0.0f64;
        for &x in input {
            let y = b0 * x + z1;
            z1 = b1 * x - a1 * y + z2;
            z2 = b2 * x - a2 * y;
            out.push(y);
        }
        out
    };

    let mut fwd = run_pass(samples);
    fwd.reverse();
    let mut bwd = run_pass(&fwd);
    bwd.reverse();
    bwd
}

/// Measure asymmetric burst DC-bias / sag recovery (`C3/C4` time constants) and linear-phase-deconvolved Lissajous hysteresis.
pub fn analyze_hysteresis_and_sag<F>(
    sample_rate: f64,
    drive_dbfs: f64,
    reported_latency: Option<u32>,
    mut render_mono_fn: F,
) -> HysteresisReport
where
    F: FnMut(&[f32]) -> Vec<f32>,
{
    let lat = (reported_latency.unwrap_or(0) as usize).min(65536);

    // 1. Asymmetric burst bias-shift & sag probe (200ms quiet -> 200ms asymmetric burst -> 1400ms quiet)
    let n_pre = (0.20 * sample_rate).round() as usize;
    let n_burst = (0.20 * sample_rate).round() as usize;
    let n_post = (1.40 * sample_rate).round() as usize;
    let total_sag = lat + n_pre + n_burst + n_post;

    let amp_probe = 10.0f64.powf(-40.0 / 20.0);
    let amp_burst = 10.0f64.powf(drive_dbfs / 20.0);
    let w_probe = 2.0 * PI * 1250.0 / sample_rate;
    let w_b = 2.0 * PI * 180.0 / sample_rate;

    let mut stim_sag = Vec::with_capacity(total_sag);
    for i in 0..total_sag {
        let t_idx = i.saturating_sub(lat);
        let probe = amp_probe * (w_probe * (i as f64)).sin();
        let s = if i >= lat && t_idx >= n_pre && t_idx < n_pre + n_burst {
            let tb = (t_idx - n_pre) as f64;
            // Zero-mean asymmetric burst (positive peak ~ 1.0, negative peak ~ -0.45)
            amp_burst * (0.7 * (w_b * tb).sin() + 0.3 * (2.0 * w_b * tb).sin())
        } else {
            probe
        };
        stim_sag.push(s as f32);
    }

    let out_sag = render_mono_fn(&stim_sag);
    let pre_start = (lat + (0.05 * sample_rate).round() as usize).min(out_sag.len());
    let pre_end = (lat + n_pre).min(out_sag.len());
    let pre_rms = if pre_end > pre_start {
        (out_sag[pre_start..pre_end]
            .iter()
            .map(|&s| (s as f64) * (s as f64))
            .sum::<f64>()
            / ((pre_end - pre_start) as f64))
            .sqrt()
    } else {
        1e-9
    };

    let burst_end_idx = (lat + n_pre + n_burst).min(out_sag.len());
    let post_slice: Vec<f64> = out_sag[burst_end_idx..]
        .iter()
        .map(|&s| if s.is_finite() { s as f64 } else { 0.0 })
        .collect();
    let bias_env = zero_phase_lowpass_2nd(&post_slice, sample_rate, 35.0);

    // Skip 12 ms right at burst cutoff for filter step settling
    let skip_settle = ((0.012 * sample_rate).round() as usize).min(bias_env.len());
    let mut peak_idx = skip_settle;
    let mut peak_dc_abs = 0.0f64;
    let mut peak_dc_signed = 0.0f64;
    for (i, &b) in bias_env.iter().enumerate().skip(skip_settle) {
        if b.abs() > peak_dc_abs {
            peak_dc_abs = b.abs();
            peak_dc_signed = b;
            peak_idx = i;
        }
    }

    let (bias_recovery_t63_ms, bias_recovery_t90_ms) = if peak_dc_abs >= 1e-4 {
        let th63 = peak_dc_abs * 0.367_879_44;
        let th90 = peak_dc_abs * 0.10;
        let t63 = bias_env
            .iter()
            .enumerate()
            .skip(peak_idx)
            .find(|(_, &v)| v.abs() <= th63)
            .map(|(idx, _)| ((idx - peak_idx) as f64) * 1000.0 / sample_rate);
        let t90 = bias_env
            .iter()
            .enumerate()
            .skip(peak_idx)
            .find(|(_, &v)| v.abs() <= th90)
            .map(|(idx, _)| ((idx - peak_idx) as f64) * 1000.0 / sample_rate);
        (t63, t90)
    } else {
        (None, None)
    };

    // Measure 1250 Hz probe gain sag in [15 ms .. 35 ms] after burst end (AC-coupled against bias_env)
    let sag_w0 = ((0.015 * sample_rate).round() as usize).min(post_slice.len());
    let sag_w1 = ((0.035 * sample_rate).round() as usize).min(post_slice.len());
    let sag_gain_delta_db = if sag_w1 > sag_w0 + 8 {
        let post_rms = (post_slice[sag_w0..sag_w1]
            .iter()
            .zip(bias_env[sag_w0..sag_w1].iter())
            .map(|(&y, &b)| (y - b) * (y - b))
            .sum::<f64>()
            / ((sag_w1 - sag_w0) as f64))
            .sqrt();
        linear_to_db(post_rms.max(1e-12)) - linear_to_db(pre_rms.max(1e-12))
    } else {
        0.0
    };

    // 2. Linear-phase-deconvolved Lissajous hysteresis probes
    let probe_freqs = [80.0, 1000.0, 5000.0];
    let mut probes = Vec::new();
    let amp_small = 10.0f64.powf(-48.0 / 20.0);
    let amp_hot = 10.0f64.powf(drive_dbfs / 20.0);

    for &f0 in &probe_freqs {
        if f0 >= sample_rate * 0.42 {
            continue;
        }
        let fft_len = 8192usize;
        let k0 = (f0 * (fft_len as f64) / sample_rate).round().max(2.0) as usize;
        let f_coh = (k0 as f64) * sample_rate / (fft_len as f64);
        let w = 2.0 * PI * f_coh / sample_rate;
        let settle = 4096usize;
        let total = lat + settle + fft_len;

        let stim_small: Vec<f32> = (0..total)
            .map(|n| (amp_small * (w * (n as f64)).sin()) as f32)
            .collect();
        let stim_hot: Vec<f32> = (0..total)
            .map(|n| (amp_hot * (w * (n as f64)).sin()) as f32)
            .collect();

        let out_small = render_mono_fn(&stim_small);
        let out_hot = render_mono_fn(&stim_hot);
        let s_idx = (lat + settle).min(out_small.len());
        let e_idx = (s_idx + fft_len).min(out_small.len()).min(out_hot.len());
        if e_idx <= s_idx + 64 {
            continue;
        }

        // Goertzel-style single-bin DFT at f_coh to measure linear phase shift phi_lin = arg(Y_small) - arg(X_small)
        let mut x_re = 0.0;
        let mut x_im = 0.0;
        let mut y_re = 0.0;
        let mut y_im = 0.0;
        for (idx, (&xs, &ys)) in stim_small[s_idx..e_idx]
            .iter()
            .zip(out_small[s_idx..e_idx].iter())
            .enumerate()
        {
            let ang = w * (idx as f64);
            let c = ang.cos();
            let s = ang.sin();
            x_re += (xs as f64) * c;
            x_im -= (xs as f64) * s;
            y_re += (ys as f64) * c;
            y_im -= (ys as f64) * s;
        }
        let phi_lin = (y_im.atan2(y_re)) - (x_im.atan2(x_re));
        let phi_x0 = w * (s_idx as f64);

        let y_hot_slice = &out_hot[s_idx..e_idx];
        let y_peak = y_hot_slice
            .iter()
            .map(|&s| (s as f64).abs())
            .fold(0.0f64, f64::max)
            .max(1e-12);

        let n_bins = 64usize;
        let mut rise_sum = vec![0.0f64; n_bins];
        let mut rise_cnt = vec![0usize; n_bins];
        let mut fall_sum = vec![0.0f64; n_bins];
        let mut fall_cnt = vec![0usize; n_bins];

        let mut shoelace = 0.0f64;
        let mut prev_x = 0.0f64;
        let mut prev_y = 0.0f64;
        for (idx, &ys) in y_hot_slice.iter().enumerate() {
            let phase = w * (idx as f64) + phi_x0 + phi_lin;
            let x_al = phase.sin();
            let dx = phase.cos(); // derivative sign (+ rising, - falling)
            let y_norm = (ys as f64) / y_peak;
            if idx > 0 {
                shoelace += prev_x * y_norm - x_al * prev_y;
            }
            prev_x = x_al;
            prev_y = y_norm;

            if x_al.abs() <= 0.92 {
                let bin = (((x_al + 0.92) / 1.84) * (n_bins as f64))
                    .floor()
                    .clamp(0.0, (n_bins - 1) as f64) as usize;
                if dx >= 0.0 {
                    rise_sum[bin] += y_norm;
                    rise_cnt[bin] += 1;
                } else {
                    fall_sum[bin] += y_norm;
                    fall_cnt[bin] += 1;
                }
            }
        }

        let mut diff_sum = 0.0;
        let mut valid_bins = 0usize;
        for b in 0..n_bins {
            if rise_cnt[b] > 0 && fall_cnt[b] > 0 {
                let yr = rise_sum[b] / (rise_cnt[b] as f64);
                let yf = fall_sum[b] / (fall_cnt[b] as f64);
                diff_sum += (yr - yf).abs();
                valid_bins += 1;
            }
        }
        let normalized_loop_area = if valid_bins > 0 {
            0.5 * (diff_sum / (valid_bins as f64))
        } else {
            0.0
        };
        let num_cycles = ((e_idx - s_idx) as f64) * f_coh / sample_rate;
        let shoelace_area = (0.5 * shoelace.abs()) / (num_cycles.max(1.0) * PI);
        let rising_falling_split_db = linear_to_db(normalized_loop_area.max(1e-6));

        probes.push(HysteresisFreqProbe {
            freq_hz: f_coh,
            linear_phase_deg: phi_lin * (180.0 / PI),
            normalized_loop_area,
            shoelace_area,
            rising_falling_split_db,
        });
    }

    let mean_deconvolved_loop_area = if !probes.is_empty() {
        probes.iter().map(|p| p.normalized_loop_area).sum::<f64>() / (probes.len() as f64)
    } else {
        0.0
    };
    let is_reactive_nonlinear = mean_deconvolved_loop_area > 0.015 || peak_dc_abs > 1e-3;

    HysteresisReport {
        sample_rate,
        drive_dbfs,
        peak_dc_shift_linear: peak_dc_signed,
        peak_dc_shift_dbfs: linear_to_db(peak_dc_abs),
        bias_recovery_t63_ms,
        bias_recovery_t90_ms,
        sag_gain_delta_db,
        mean_deconvolved_loop_area,
        is_reactive_nonlinear,
        probes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_freq_sweep_slew_limiter_and_hysteresis_rc_invariance() {
        let sr = 48000.0;
        // 1. Pure slew-rate limiter (LM308 model): dy/dt capped at S per sample
        let max_slew = 0.08f64;
        let fs_rep = analyze_freq_sweep(sr, -3.0, None, |stim| {
            let mut out = Vec::with_capacity(stim.len());
            let mut y = 0.0f64;
            for &x in stim {
                let target = (x as f64 * 4.0).clamp(-0.7, 0.7);
                let dy = (target - y).clamp(-max_slew, max_slew);
                y += dy;
                out.push(y as f32);
            }
            out
        });
        assert!(
            fs_rep.lf_rms_over_peak_db > -1.5,
            "Expected LF square-like rms/peak > -1.5 dB, got {}",
            fs_rep.lf_rms_over_peak_db
        );
        assert!(
            fs_rep.hf_rms_over_peak_db < -2.5,
            "Expected HF slew-limited triangle rms/peak < -2.5 dB, got {}",
            fs_rep.hf_rms_over_peak_db
        );
        assert!(fs_rep.slew_limiting_corner_hz.is_some());

        // 2. Pure linear 1-pole RC lowpass must have near-zero deconvolved hysteresis loop area
        let alpha = 0.25f64;
        let hyst_lin = analyze_hysteresis_and_sag(sr, -3.0, None, |stim| {
            let mut out = Vec::with_capacity(stim.len());
            let mut y = 0.0f64;
            for &x in stim {
                y += alpha * ((x as f64) - y);
                out.push(y as f32);
            }
            out
        });
        assert!(
            hyst_lin.mean_deconvolved_loop_area < 0.02,
            "Linear RC filter should deconvolve to near-zero loop area, got {}",
            hyst_lin.mean_deconvolved_loop_area
        );
    }
}
