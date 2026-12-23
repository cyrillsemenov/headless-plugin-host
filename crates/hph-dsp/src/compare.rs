use crate::dynamics_stereo::DynamicsCurvePoint;
use crate::oversample::{analyze_buffer_4x, linear_to_db};
use crate::signal_gen::{generate_signal, SignalSpec};
use crate::spectrum::{
    analyze_thdn, make_window, measure_farina_bode_response, snap_freq_to_coherent_bin, BodeReport,
    ThdNReport, WindowType,
};
use realfft::RealFftPlanner;
use rustfft::num_complex::Complex;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKneeAlignMode {
    None,
    Auto,
    Thd1Pct,
    Gr1Db,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FiveBandDeltaDb {
    pub sub_200hz_db: f64,
    pub low_mid_200_720hz_db: f64,
    pub mid_720_2khz_db: f64,
    pub presence_2k_6khz_db: f64,
    pub air_gt_6khz_db: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SplitBandEnvelopeRmseDb {
    pub clean_bass_lt_250hz_rmse_db: f64,
    pub dirty_mid_250_2500hz_rmse_db: f64,
    pub treble_fizz_gt_2500hz_rmse_db: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BodeCompareSummary {
    pub bode_mag_rmse_db: f64,
    pub bode_mag_max_err_db: f64,
    pub delta_peak_freq_cents: f64,
    pub delta_peak_prominence_db: f64,
    pub delta_notch_freq_cents: Option<f64>,
    pub delta_notch_depth_db: Option<f64>,
    pub band_delta_db: FiveBandDeltaDb,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarmonicCompareItem {
    pub order: usize,
    pub a_dbc: f64,
    pub b_dbc: f64,
    pub delta_db: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaperPairComparison {
    pub norm_pos_a: f64,
    pub param_val_a: f64,
    pub norm_pos_b: f64,
    pub param_val_b: f64,
    pub mr_stft_db: f64,
    pub bode_mag_rmse_db: f64,
    pub harmonic_profile_rmse_db: f64,
    pub log_envelope_rmse_db: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaperCalibrationReport {
    pub param_a_name: String,
    pub param_b_name: String,
    pub is_reversed_taper: bool,
    pub warp_map: Vec<(f64, f64)>,
    pub mean_raw_mr_stft_db: f64,
    pub mean_warped_mr_stft_db: f64,
    pub mean_raw_bode_rmse_db: f64,
    pub mean_warped_bode_rmse_db: f64,
    pub raw_knob_matched: Vec<TaperPairComparison>,
    pub taper_warped_matched: Vec<TaperPairComparison>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompareReport {
    pub plugin_a: String,
    pub plugin_b: String,
    pub sample_rate: f64,
    pub subsample_delay_samples: f64,
    pub subsample_delay_ms: f64,
    pub polarity_inverted: bool,
    pub gain_offset_db: f64,
    pub applied_input_trim_b_db: f64,
    pub log_envelope_rmse_db: f64,
    pub env_split_rmse_db: SplitBandEnvelopeRmseDb,
    pub log_spectral_distance_db: f64,
    pub mr_stft_db: f64,
    pub mel_spectral_distance_db: f64,
    pub program_band_delta_db: FiveBandDeltaDb,
    pub bode_diff: Option<BodeCompareSummary>,
    pub static_curve_rmse_db: f64,
    pub static_curve_shape_rmse_db: f64,
    pub crest_factor_a_db: f64,
    pub crest_factor_b_db: f64,
    pub crest_factor_delta_db: f64,
    pub h2_a_dbc: f64,
    pub h2_b_dbc: f64,
    pub delta_h2_db: f64,
    pub h3_a_dbc: f64,
    pub h3_b_dbc: f64,
    pub delta_h3_db: f64,
    pub harmonics_h2_h10: Vec<HarmonicCompareItem>,
    pub harmonic_profile_rmse_db: f64,
    pub delta_even_thd_db: f64,
    pub delta_odd_thd_db: f64,
    pub alias_floor_delta_db: f64,
    pub thd_a_percent: f64,
    pub thd_b_percent: f64,
    pub delta_thd_db: f64,
    pub waveform_esr_db: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub taper_calibration: Option<TaperCalibrationReport>,
}

/// Generate a deterministic 2.4 s broadband dynamic test program combining pink noise and
/// multi-sine harmonic beds across quiet (-30 dBFS), 20 ms transient (-2 dBFS),
/// 250 ms sustained (-2 dBFS), recovery valleys, and a dynamic crescendo ramp.
pub fn generate_comparison_program(sample_rate: f64) -> Vec<f32> {
    let n = (2.4 * sample_rate).round() as usize;
    let pink = generate_signal(
        &SignalSpec::PinkNoise {
            amplitude: 0.65,
            seed: 0x1176_2026,
        },
        sample_rate,
        n,
    );
    let freqs = [110.0, 220.0, 440.0, 1000.0, 3200.0, 8000.0];
    let amps = [0.18, 0.16, 0.16, 0.20, 0.12, 0.08];

    let t_s = |sec: f64| -> usize { (sec * sample_rate).round() as usize };
    let t1 = t_s(0.30);
    let t2 = t_s(0.32);
    let t3 = t_s(0.80);
    let t4 = t_s(1.05);
    let t5 = t_s(1.85);

    let amp_quiet = 10.0f64.powf(-30.0 / 20.0);
    let amp_hot = 10.0f64.powf(-2.0 / 20.0);

    let mut out = Vec::with_capacity(n);
    for (i, &p) in pink.iter().enumerate() {
        let mut s = p as f64;
        for (&f, &a) in freqs.iter().zip(amps.iter()) {
            s += a * (2.0 * PI * f * (i as f64) / sample_rate).sin();
        }
        let env = if i < t1 {
            amp_quiet
        } else if i < t2 {
            amp_hot
        } else if i < t3 {
            amp_quiet
        } else if i < t4 {
            amp_hot
        } else if i < t5 {
            amp_quiet
        } else {
            let frac = ((i - t5) as f64) / ((n - t5).max(1) as f64);
            let db = -36.0 + frac * 33.0;
            10.0f64.powf(db / 20.0)
        };
        out.push((s * env) as f32);
    }
    out
}

#[inline]
fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let half_x = x * 0.5;
    for k in 1..25 {
        let f = half_x / (k as f64);
        term *= f * f;
        sum += term;
        if term < sum * 1e-15 {
            break;
        }
    }
    sum
}

/// Shift `sig_b` by signed `delay_samples` (removing a positive delay of `delay_samples`)
/// using a 32-tap Kaiser-windowed sinc fractional-delay interpolator (`beta = 7.85`).
fn fractional_shift_kaiser(sig_b: &[f32], delay_samples: f64, polarity_inv: bool) -> Vec<f32> {
    let n = sig_b.len();
    let mut out = vec![0.0f32; n];
    if n < 4 {
        return out;
    }

    let lag_floor = delay_samples.floor() as isize;
    let frac = delay_samples - (lag_floor as f64); // in [0.0, 1.0)
    let half_taps = 16isize; // 32 taps: -15 ..= +16
    let beta = 7.85;
    let denom = bessel_i0(beta);
    let sign = if polarity_inv { -1.0 } else { 1.0 };

    let mut coeffs = [0.0f64; 32];
    let mut sum = 0.0;
    for (idx, slot) in coeffs.iter_mut().enumerate() {
        let m = (idx as isize) - 15;
        let x = (m as f64) - frac;
        let sinc = if x.abs() < 1e-12 {
            1.0
        } else {
            (PI * x).sin() / (PI * x)
        };
        let norm = (x / (half_taps as f64)).clamp(-1.0, 1.0);
        let win = bessel_i0(beta * (1.0 - norm * norm).max(0.0).sqrt()) / denom;
        let c = sinc * win;
        *slot = c;
        sum += c;
    }
    for c in &mut coeffs {
        *c /= sum.max(1e-12);
    }

    for (i, slot) in out.iter_mut().enumerate() {
        let base = (i as isize) + lag_floor;
        let mut acc = 0.0;
        for (idx, &c) in coeffs.iter().enumerate() {
            let m = (idx as isize) - 15;
            let src = base + m;
            if src >= 0 && (src as usize) < n {
                let v = sig_b[src as usize];
                if v.is_finite() {
                    acc += (v as f64) * c;
                }
            }
        }
        *slot = (acc * sign) as f32;
    }
    out
}

/// Align `sig_b` to `sig_a` via signed sub-sample GCC-PHAT + Kaiser-sinc fractional shift,
/// trim edge transients, and RMS gain-match `sig_b` to `sig_a`.
/// Returns `(a_trimmed, b_aligned_matched, subsample_delay_samples, polarity_inverted, gain_offset_db)`.
pub fn align_and_gain_match(sig_a: &[f32], sig_b: &[f32]) -> (Vec<f32>, Vec<f32>, f64, bool, f64) {
    let n = sig_a.len().min(sig_b.len());
    if n < 64 {
        return (sig_a[..n].to_vec(), sig_b[..n].to_vec(), 0.0, false, 0.0);
    }

    let fft_len = (n * 2).next_power_of_two().max(128);
    let mut planner = RealFftPlanner::<f64>::new();
    let r2c = planner.plan_fft_forward(fft_len);
    let c2r = planner.plan_fft_inverse(fft_len);

    let mut a_pad = vec![0.0f64; fft_len];
    let mut b_pad = vec![0.0f64; fft_len];
    for i in 0..n {
        a_pad[i] = if sig_a[i].is_finite() {
            sig_a[i] as f64
        } else {
            0.0
        };
        b_pad[i] = if sig_b[i].is_finite() {
            sig_b[i] as f64
        } else {
            0.0
        };
    }

    let mut a_spec = r2c.make_output_vec();
    let mut b_spec = r2c.make_output_vec();
    let _ = r2c.process(&mut a_pad, &mut a_spec);
    let _ = r2c.process(&mut b_pad, &mut b_spec);

    let mut cross: Vec<Complex<f64>> = a_spec
        .iter()
        .zip(b_spec.iter())
        .map(|(&a, &b)| {
            let prod = b * a.conj();
            let w = prod.norm().sqrt().max(1e-12);
            prod / w
        })
        .collect();
    if !cross.is_empty() {
        cross[0].im = 0.0;
    }
    if cross.len() > 1 && fft_len.is_multiple_of(2) {
        if let Some(last) = cross.last_mut() {
            last.im = 0.0;
        }
    }

    let mut xcorr = c2r.make_output_vec();
    let _ = c2r.process(&mut cross, &mut xcorr);

    let max_search = (n / 2).min(65536);
    let mut best_idx = 0usize;
    let mut best_abs = 0.0f64;

    for (lag, &val) in xcorr.iter().enumerate().take(max_search) {
        let a = val.abs();
        if a > best_abs {
            best_abs = a;
            best_idx = lag;
        }
    }
    for (lag, &val) in xcorr.iter().enumerate().skip(fft_len - max_search) {
        let a = val.abs();
        if a > best_abs {
            best_abs = a;
            best_idx = lag;
        }
    }

    let polarity_inverted = xcorr[best_idx] < 0.0;
    let c0 = xcorr[(best_idx + fft_len - 1) % fft_len].abs();
    let c1 = xcorr[best_idx].abs();
    let c2 = xcorr[(best_idx + 1) % fft_len].abs();
    let denom = c0 - 2.0 * c1 + c2;
    let delta = if denom.abs() > 1e-12 {
        (0.5 * (c0 - c2) / denom).clamp(-0.5, 0.5)
    } else {
        0.0
    };

    let signed_lag = if best_idx <= max_search {
        best_idx as f64
    } else {
        (best_idx as isize - fft_len as isize) as f64
    };
    let subsample_delay_samples = signed_lag + delta;

    let b_shifted =
        fractional_shift_kaiser(&sig_b[..n], subsample_delay_samples, polarity_inverted);

    let trim = (subsample_delay_samples.abs().ceil() as usize + 32).min(n / 4);
    let a_trim = sig_a[trim..(n - trim)].to_vec();
    let b_trim = &b_shifted[trim..(n - trim)];

    let rms = |xs: &[f32]| -> f64 {
        if xs.is_empty() {
            return 0.0;
        }
        (xs.iter()
            .filter(|s| s.is_finite())
            .map(|&s| (s as f64) * (s as f64))
            .sum::<f64>()
            / (xs.len() as f64))
            .sqrt()
    };

    let rms_a = rms(&a_trim);
    let rms_b = rms(b_trim);
    let gain_offset_db = if rms_a > 1e-12 && rms_b > 1e-12 {
        linear_to_db(rms_b) - linear_to_db(rms_a)
    } else {
        0.0
    };
    let scale = if rms_b > 1e-15 { rms_a / rms_b } else { 1.0 };
    let b_matched: Vec<f32> = b_trim
        .iter()
        .map(|&s| ((s as f64) * scale) as f32)
        .collect();

    (
        a_trim,
        b_matched,
        subsample_delay_samples,
        polarity_inverted,
        gain_offset_db,
    )
}

fn compute_log_envelope_rmse(a: &[f32], b: &[f32], sample_rate: f64) -> f64 {
    let n = a.len().min(b.len());
    let win = ((0.001 * sample_rate).round() as usize).max(8);
    let hop = (win / 2).max(4);
    if n < win {
        return 0.0;
    }

    let mut env_a = Vec::new();
    let mut env_b = Vec::new();
    let mut i = 0usize;
    while i + win <= n {
        let rms_a = (a[i..i + win]
            .iter()
            .map(|&s| (s as f64) * (s as f64))
            .sum::<f64>()
            / (win as f64))
            .sqrt();
        let rms_b = (b[i..i + win]
            .iter()
            .map(|&s| (s as f64) * (s as f64))
            .sum::<f64>()
            / (win as f64))
            .sqrt();
        env_a.push(linear_to_db(rms_a));
        env_b.push(linear_to_db(rms_b));
        i += hop;
    }

    let peak_db = env_a
        .iter()
        .chain(env_b.iter())
        .copied()
        .fold(-400.0f64, f64::max);
    let gate_db = peak_db - 70.0;

    let mut sq_sum = 0.0;
    let mut count = 0usize;
    for (&da, &db) in env_a.iter().zip(env_b.iter()) {
        if da.max(db) >= gate_db {
            let d = db - da;
            sq_sum += d * d;
            count += 1;
        }
    }
    if count > 0 {
        (sq_sum / (count as f64)).sqrt()
    } else {
        0.0
    }
}

fn compute_log_spectral_distance(a: &[f32], b: &[f32], sample_rate: f64) -> f64 {
    let n = a.len().min(b.len());
    let fft_len = 4096usize.min(n).max(64);
    let hop = (fft_len / 2).max(32);
    let win = make_window(WindowType::Hann, fft_len);
    let win_energy: f64 = win.iter().map(|&w| w * w).sum::<f64>().max(1e-12);

    let mut planner = RealFftPlanner::<f64>::new();
    let r2c = planner.plan_fft_forward(fft_len);
    let n_bins = fft_len / 2 + 1;
    let mut psd_a = vec![0.0f64; n_bins];
    let mut psd_b = vec![0.0f64; n_bins];
    let mut frames = 0usize;

    let mut buf_a = vec![0.0f64; fft_len];
    let mut buf_b = vec![0.0f64; fft_len];
    let mut spec_a = r2c.make_output_vec();
    let mut spec_b = r2c.make_output_vec();

    let mut start = 0usize;
    while start + fft_len <= n {
        for i in 0..fft_len {
            buf_a[i] = (a[start + i] as f64) * win[i];
            buf_b[i] = (b[start + i] as f64) * win[i];
        }
        let _ = r2c.process(&mut buf_a, &mut spec_a);
        let _ = r2c.process(&mut buf_b, &mut spec_b);
        for k in 0..n_bins {
            psd_a[k] += spec_a[k].norm_sqr() / win_energy;
            psd_b[k] += spec_b[k].norm_sqr() / win_energy;
        }
        frames += 1;
        start += hop;
    }

    if frames == 0 {
        return 0.0;
    }
    let inv_f = 1.0 / (frames as f64);
    let bin_hz = sample_rate / (fft_len as f64);
    let f_max = (sample_rate * 0.45).min(20000.0);

    let mut peak_psd = -400.0f64;
    let mut db_a = vec![-400.0f64; n_bins];
    let mut db_b = vec![-400.0f64; n_bins];
    for k in 1..n_bins {
        let f = (k as f64) * bin_hz;
        if (20.0..=f_max).contains(&f) {
            let pa = 10.0 * (psd_a[k] * inv_f).max(1e-24).log10();
            let pb = 10.0 * (psd_b[k] * inv_f).max(1e-24).log10();
            db_a[k] = pa;
            db_b[k] = pb;
            peak_psd = peak_psd.max(pa).max(pb);
        }
    }

    let floor_db = peak_psd - 85.0;
    let mut sq_sum = 0.0;
    let mut count = 0usize;
    for k in 1..n_bins {
        let f = (k as f64) * bin_hz;
        if (20.0..=f_max).contains(&f) && db_a[k].max(db_b[k]) >= floor_db {
            let d = db_b[k] - db_a[k];
            sq_sum += d * d;
            count += 1;
        }
    }
    if count > 0 {
        (sq_sum / (count as f64)).sqrt()
    } else {
        0.0
    }
}

/// Zero-phase Linkwitz-Riley 4th-order (`filtfilt` 2nd-order Butterworth) LP/HP filter.
fn zero_phase_butter2(
    samples: &[f32],
    sample_rate: f64,
    cutoff_hz: f64,
    highpass: bool,
) -> Vec<f32> {
    if samples.len() < 8 || cutoff_hz <= 5.0 || cutoff_hz >= sample_rate * 0.48 {
        return samples.to_vec();
    }
    let w0 = 2.0 * PI * cutoff_hz / sample_rate;
    let cos_w0 = w0.cos();
    let alpha = w0.sin() / std::f64::consts::SQRT_2;
    let a0 = 1.0 + alpha;
    let (b0, b1, b2) = if highpass {
        let b = (1.0 + cos_w0) * 0.5 / a0;
        (b, -(1.0 + cos_w0) / a0, b)
    } else {
        let b = (1.0 - cos_w0) * 0.5 / a0;
        (b, (1.0 - cos_w0) / a0, b)
    };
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

    let x64: Vec<f64> = samples.iter().map(|&s| s as f64).collect();
    let mut fwd = run_pass(&x64);
    fwd.reverse();
    let mut bwd = run_pass(&fwd);
    bwd.reverse();
    bwd.into_iter().map(|v| v as f32).collect()
}

fn compute_split_band_envelope_rmse(
    a: &[f32],
    b: &[f32],
    sample_rate: f64,
) -> SplitBandEnvelopeRmseDb {
    let a_bass = zero_phase_butter2(a, sample_rate, 250.0, false);
    let b_bass = zero_phase_butter2(b, sample_rate, 250.0, false);

    let a_hp250 = zero_phase_butter2(a, sample_rate, 250.0, true);
    let b_hp250 = zero_phase_butter2(b, sample_rate, 250.0, true);
    let a_mid = zero_phase_butter2(&a_hp250, sample_rate, 2500.0, false);
    let b_mid = zero_phase_butter2(&b_hp250, sample_rate, 2500.0, false);

    let a_hi = zero_phase_butter2(a, sample_rate, 2500.0, true);
    let b_hi = zero_phase_butter2(b, sample_rate, 2500.0, true);

    SplitBandEnvelopeRmseDb {
        clean_bass_lt_250hz_rmse_db: compute_log_envelope_rmse(&a_bass, &b_bass, sample_rate),
        dirty_mid_250_2500hz_rmse_db: compute_log_envelope_rmse(&a_mid, &b_mid, sample_rate),
        treble_fizz_gt_2500hz_rmse_db: compute_log_envelope_rmse(&a_hi, &b_hi, sample_rate),
    }
}

fn compute_mr_stft_and_bands(
    a: &[f32],
    b: &[f32],
    sample_rate: f64,
) -> (f64, f64, FiveBandDeltaDb) {
    let n = a.len().min(b.len());
    let mut planner = RealFftPlanner::<f64>::new();
    let fft_sizes = [512usize, 2048usize, 8192usize];
    let mut mr_losses = Vec::new();

    for &fft_len in &fft_sizes {
        if n < fft_len {
            continue;
        }
        let hop = (fft_len / 4).max(32);
        let win = make_window(WindowType::Hann, fft_len);
        let r2c = planner.plan_fft_forward(fft_len);
        let n_bins = fft_len / 2 + 1;
        let mut buf_a = vec![0.0f64; fft_len];
        let mut buf_b = vec![0.0f64; fft_len];
        let mut spec_a = r2c.make_output_vec();
        let mut spec_b = r2c.make_output_vec();

        let mut sc_num = 0.0;
        let mut sc_den = 0.0;
        let mut log_l1_sum = 0.0;
        let mut log_count = 0usize;

        let global_rms = (a[..n].iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>()
            / (n.max(1) as f64))
            .sqrt();
        let min_frame_peak = global_rms * (fft_len as f64) * 1e-3;

        let mut start = 0usize;
        while start + fft_len <= n {
            for i in 0..fft_len {
                buf_a[i] = (a[start + i] as f64) * win[i];
                buf_b[i] = (b[start + i] as f64) * win[i];
            }
            let _ = r2c.process(&mut buf_a, &mut spec_a);
            let _ = r2c.process(&mut buf_b, &mut spec_b);
            let mut frame_peak = 0.0f64;
            for k in 1..n_bins {
                frame_peak = frame_peak.max(spec_a[k].norm()).max(spec_b[k].norm());
            }
            let frame_gate = (frame_peak * 1e-3).max(1e-9);
            for k in 1..n_bins {
                let ma = spec_a[k].norm();
                let mb = spec_b[k].norm();
                let diff = mb - ma;
                sc_num += diff * diff;
                sc_den += ma * ma;
                if frame_peak >= min_frame_peak && (ma >= frame_gate || mb >= frame_gate) {
                    let da = 20.0 * ma.max(frame_gate * 0.1).log10();
                    let db = 20.0 * mb.max(frame_gate * 0.1).log10();
                    log_l1_sum += (db - da).abs();
                    log_count += 1;
                }
            }
            start += hop;
        }
        let sc_db = if sc_den > 1e-24 {
            10.0 * (sc_num / sc_den).max(1e-12).log10()
        } else {
            -120.0
        };
        let mag_l1_db = if log_count > 0 {
            log_l1_sum / (log_count as f64)
        } else {
            0.0
        };
        // Combine spectral convergence linear ratio + gated log-magnitude L1 in dB
        let sc_lin = (sc_num / sc_den.max(1e-24)).sqrt();
        let _ = sc_db;
        mr_losses.push(mag_l1_db + 6.0 * sc_lin);
    }
    let mr_stft_db = if !mr_losses.is_empty() {
        mr_losses.iter().sum::<f64>() / (mr_losses.len() as f64)
    } else {
        0.0
    };

    // 24-band Mel + 5-band pedal PSD comparison at 4096-pt FFT
    let fft_len = 4096usize.min(n).max(64);
    let hop = (fft_len / 2).max(32);
    let win = make_window(WindowType::Hann, fft_len);
    let win_energy: f64 = win.iter().map(|&w| w * w).sum::<f64>().max(1e-12);
    let r2c = planner.plan_fft_forward(fft_len);
    let n_bins = fft_len / 2 + 1;
    let mut psd_a = vec![0.0f64; n_bins];
    let mut psd_b = vec![0.0f64; n_bins];
    let mut buf_a = vec![0.0f64; fft_len];
    let mut buf_b = vec![0.0f64; fft_len];
    let mut spec_a = r2c.make_output_vec();
    let mut spec_b = r2c.make_output_vec();
    let mut frames = 0usize;
    let mut start = 0usize;
    while start + fft_len <= n {
        for i in 0..fft_len {
            buf_a[i] = (a[start + i] as f64) * win[i];
            buf_b[i] = (b[start + i] as f64) * win[i];
        }
        let _ = r2c.process(&mut buf_a, &mut spec_a);
        let _ = r2c.process(&mut buf_b, &mut spec_b);
        for k in 0..n_bins {
            psd_a[k] += spec_a[k].norm_sqr() / win_energy;
            psd_b[k] += spec_b[k].norm_sqr() / win_energy;
        }
        frames += 1;
        start += hop;
    }

    let bin_hz = sample_rate / (fft_len as f64);
    let hz_to_mel = |f: f64| -> f64 { 2595.0 * (1.0 + f / 700.0).log10() };
    let mel_to_hz = |m: f64| -> f64 { 700.0 * (10.0f64.powf(m / 2595.0) - 1.0) };
    let n_mel = 24usize;
    let mel_lo = hz_to_mel(40.0);
    let mel_hi = hz_to_mel((sample_rate * 0.45).min(18000.0));
    let mel_pts: Vec<f64> = (0..=n_mel + 1)
        .map(|i| mel_to_hz(mel_lo + (mel_hi - mel_lo) * (i as f64) / ((n_mel + 1) as f64)))
        .collect();

    let mut mel_sq_sum = 0.0;
    let mut mel_cnt = 0usize;
    let inv_f = 1.0 / (frames.max(1) as f64);
    for m in 0..n_mel {
        let f_l = mel_pts[m];
        let f_c = mel_pts[m + 1];
        let f_r = mel_pts[m + 2];
        let mut ea = 0.0;
        let mut eb = 0.0;
        for k in 1..n_bins {
            let f = (k as f64) * bin_hz;
            let w = if f >= f_l && f <= f_c {
                (f - f_l) / (f_c - f_l).max(1e-9)
            } else if f > f_c && f <= f_r {
                (f_r - f) / (f_r - f_c).max(1e-9)
            } else {
                0.0
            };
            if w > 0.0 {
                ea += w * psd_a[k] * inv_f;
                eb += w * psd_b[k] * inv_f;
            }
        }
        if ea > 1e-18 || eb > 1e-18 {
            let d = 10.0 * eb.max(1e-18).log10() - 10.0 * ea.max(1e-18).log10();
            mel_sq_sum += d * d;
            mel_cnt += 1;
        }
    }
    let mel_spectral_distance_db = if mel_cnt > 0 {
        (mel_sq_sum / (mel_cnt as f64)).sqrt()
    } else {
        0.0
    };

    let band_delta = |f_lo: f64, f_hi: f64| -> f64 {
        let mut ea = 0.0;
        let mut eb = 0.0;
        for k in 1..n_bins {
            let f = (k as f64) * bin_hz;
            if f >= f_lo && f < f_hi {
                ea += psd_a[k] * inv_f;
                eb += psd_b[k] * inv_f;
            }
        }
        10.0 * eb.max(1e-24).log10() - 10.0 * ea.max(1e-24).log10()
    };

    let band_delta_db = FiveBandDeltaDb {
        sub_200hz_db: band_delta(20.0, 200.0),
        low_mid_200_720hz_db: band_delta(200.0, 720.0),
        mid_720_2khz_db: band_delta(720.0, 2000.0),
        presence_2k_6khz_db: band_delta(2000.0, 6000.0),
        air_gt_6khz_db: band_delta(6000.0, (sample_rate * 0.45).min(20000.0)),
    };

    (mr_stft_db, mel_spectral_distance_db, band_delta_db)
}

fn compute_bode_compare_summary(a: &BodeReport, b: &BodeReport) -> BodeCompareSummary {
    let n = a.points.len().min(b.points.len());
    let mut diffs = Vec::new();
    let mut passband_diffs = Vec::new();
    for i in 0..n {
        let pa = &a.points[i];
        let pb = &b.points[i];
        let d = pb.magnitude_db - pa.magnitude_db;
        diffs.push((pa.freq_hz, d));
        if (80.0..=8000.0).contains(&pa.freq_hz) {
            passband_diffs.push(d);
        }
    }
    let gain_offset = if !passband_diffs.is_empty() {
        passband_diffs.iter().sum::<f64>() / (passband_diffs.len() as f64)
    } else {
        0.0
    };

    let mut sq_sum = 0.0;
    let mut max_err = 0.0f64;
    let mut cnt = 0usize;
    for &(f, d) in &diffs {
        if (40.0..=16000.0).contains(&f) {
            let e = d - gain_offset;
            sq_sum += e * e;
            max_err = max_err.max(e.abs());
            cnt += 1;
        }
    }
    let bode_mag_rmse_db = if cnt > 0 {
        (sq_sum / (cnt as f64)).sqrt()
    } else {
        0.0
    };

    let band_mean = |f_lo: f64, f_hi: f64| -> f64 {
        let mut s = 0.0;
        let mut c = 0usize;
        for &(f, d) in &diffs {
            if f >= f_lo && f < f_hi {
                s += d - gain_offset;
                c += 1;
            }
        }
        if c > 0 {
            s / (c as f64)
        } else {
            0.0
        }
    };

    let delta_peak_freq_cents = 1200.0 * (b.peak_freq_hz.max(1.0) / a.peak_freq_hz.max(1.0)).log2();
    let delta_peak_prominence_db = b.peak_prominence_db - a.peak_prominence_db;
    let delta_notch_freq_cents = match (a.notch_freq_hz, b.notch_freq_hz) {
        (Some(fa), Some(fb)) => Some(1200.0 * (fb.max(1.0) / fa.max(1.0)).log2()),
        _ => None,
    };
    let delta_notch_depth_db = match (a.notch_depth_db, b.notch_depth_db) {
        (Some(da), Some(db)) => Some(db - da),
        _ => None,
    };

    BodeCompareSummary {
        bode_mag_rmse_db,
        bode_mag_max_err_db: max_err,
        delta_peak_freq_cents,
        delta_peak_prominence_db,
        delta_notch_freq_cents,
        delta_notch_depth_db,
        band_delta_db: FiveBandDeltaDb {
            sub_200hz_db: band_mean(20.0, 200.0),
            low_mid_200_720hz_db: band_mean(200.0, 720.0),
            mid_720_2khz_db: band_mean(720.0, 2000.0),
            presence_2k_6khz_db: band_mean(2000.0, 6000.0),
            air_gt_6khz_db: band_mean(6000.0, 20000.0),
        },
    }
}

/// Compare two rendered outputs (`program_a` vs `program_b`), their static curves, steady-state
/// harmonic distortion reports (`thdn_a`, `thdn_b`), and optional linear Bode responses.
#[allow(clippy::too_many_arguments)]
pub fn compare_plugin_renders(
    plugin_a: String,
    plugin_b: String,
    sample_rate: f64,
    program_a: &[f32],
    program_b: &[f32],
    curve_a: &[DynamicsCurvePoint],
    curve_b: &[DynamicsCurvePoint],
    thdn_a: &ThdNReport,
    thdn_b: &ThdNReport,
) -> CompareReport {
    compare_plugin_renders_with_bode(
        plugin_a,
        plugin_b,
        sample_rate,
        program_a,
        program_b,
        curve_a,
        curve_b,
        thdn_a,
        thdn_b,
        None,
        None,
        0.0,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn compare_plugin_renders_with_bode(
    plugin_a: String,
    plugin_b: String,
    sample_rate: f64,
    program_a: &[f32],
    program_b: &[f32],
    curve_a: &[DynamicsCurvePoint],
    curve_b: &[DynamicsCurvePoint],
    thdn_a: &ThdNReport,
    thdn_b: &ThdNReport,
    bode_a: Option<&BodeReport>,
    bode_b: Option<&BodeReport>,
    applied_input_trim_b_db: f64,
) -> CompareReport {
    let (a_trim, b_matched, subsample_delay_samples, polarity_inverted, gain_offset_db) =
        align_and_gain_match(program_a, program_b);

    let log_envelope_rmse_db = compute_log_envelope_rmse(&a_trim, &b_matched, sample_rate);
    let env_split_rmse_db = compute_split_band_envelope_rmse(&a_trim, &b_matched, sample_rate);
    let log_spectral_distance_db = compute_log_spectral_distance(&a_trim, &b_matched, sample_rate);
    let (mr_stft_db, mel_spectral_distance_db, program_band_delta_db) =
        compute_mr_stft_and_bands(&a_trim, &b_matched, sample_rate);
    let bode_diff = match (bode_a, bode_b) {
        (Some(ba), Some(bb)) => Some(compute_bode_compare_summary(ba, bb)),
        _ => None,
    };

    let meter_a = analyze_buffer_4x(&a_trim);
    let meter_b = analyze_buffer_4x(&b_matched);
    let crest_factor_a_db = meter_a.crest_factor_db;
    let crest_factor_b_db = meter_b.crest_factor_db;
    let crest_factor_delta_db = crest_factor_b_db - crest_factor_a_db;

    let mut sig_sq = 0.0;
    let mut err_sq = 0.0;
    for (&x, &y) in a_trim.iter().zip(b_matched.iter()) {
        let xf = x as f64;
        let yf = y as f64;
        sig_sq += xf * xf;
        err_sq += (xf - yf) * (xf - yf);
    }
    let waveform_esr_db = 10.0 * (err_sq / sig_sq.max(1e-30)).max(1e-20).log10();

    let (static_curve_rmse_db, static_curve_shape_rmse_db) = if !curve_a.is_empty()
        && curve_a.len() == curve_b.len()
    {
        let diffs: Vec<f64> = curve_a
            .iter()
            .zip(curve_b.iter())
            .map(|(pa, pb)| pb.output_dbfs - pa.output_dbfs)
            .collect();
        let mean_diff = diffs.iter().sum::<f64>() / (diffs.len() as f64);
        let raw_rmse = (diffs.iter().map(|&d| d * d).sum::<f64>() / (diffs.len() as f64)).sqrt();
        let shape_rmse = (diffs
            .iter()
            .map(|&d| (d - mean_diff) * (d - mean_diff))
            .sum::<f64>()
            / (diffs.len() as f64))
            .sqrt();
        (raw_rmse, shape_rmse)
    } else {
        (0.0, 0.0)
    };

    let h_level = |rep: &ThdNReport, order: usize| -> f64 {
        rep.harmonics
            .iter()
            .find(|h| h.order == order)
            .map(|h| h.level_dbc.max(-110.0))
            .unwrap_or(-110.0)
    };
    let mut harmonics_h2_h10 = Vec::with_capacity(9);
    let mut harm_sq = 0.0;
    for order in 2..=10 {
        let a_dbc = h_level(thdn_a, order);
        let b_dbc = h_level(thdn_b, order);
        let delta_db = b_dbc - a_dbc;
        harm_sq += delta_db * delta_db;
        harmonics_h2_h10.push(HarmonicCompareItem {
            order,
            a_dbc,
            b_dbc,
            delta_db,
        });
    }
    let harmonic_profile_rmse_db = (harm_sq / 9.0).sqrt();

    let h2_a_dbc = h_level(thdn_a, 2);
    let h2_b_dbc = h_level(thdn_b, 2);
    let h3_a_dbc = h_level(thdn_a, 3);
    let h3_b_dbc = h_level(thdn_b, 3);
    let delta_h2_db = h2_b_dbc - h2_a_dbc;
    let delta_h3_db = h3_b_dbc - h3_a_dbc;
    let delta_even_thd_db = thdn_b.even_thd_db.max(-110.0) - thdn_a.even_thd_db.max(-110.0);
    let delta_odd_thd_db = thdn_b.odd_thd_db.max(-110.0) - thdn_a.odd_thd_db.max(-110.0);
    let alias_floor_delta_db =
        thdn_b.max_alias_spur_dbc.max(-120.0) - thdn_a.max_alias_spur_dbc.max(-120.0);
    let delta_thd_db = thdn_b.thd_db.max(-120.0) - thdn_a.thd_db.max(-120.0);

    CompareReport {
        plugin_a,
        plugin_b,
        sample_rate,
        subsample_delay_samples,
        subsample_delay_ms: subsample_delay_samples * 1000.0 / sample_rate,
        polarity_inverted,
        gain_offset_db,
        applied_input_trim_b_db,
        log_envelope_rmse_db,
        env_split_rmse_db,
        log_spectral_distance_db,
        mr_stft_db,
        mel_spectral_distance_db,
        program_band_delta_db,
        bode_diff,
        static_curve_rmse_db,
        static_curve_shape_rmse_db,
        crest_factor_a_db,
        crest_factor_b_db,
        crest_factor_delta_db,
        h2_a_dbc,
        h2_b_dbc,
        delta_h2_db,
        h3_a_dbc,
        h3_b_dbc,
        delta_h3_db,
        harmonics_h2_h10,
        harmonic_profile_rmse_db,
        delta_even_thd_db,
        delta_odd_thd_db,
        alias_floor_delta_db,
        thd_a_percent: thdn_a.thd_percent,
        thd_b_percent: thdn_b.thd_percent,
        delta_thd_db,
        waveform_esr_db,
        taper_calibration: None,
    }
}

#[derive(Clone)]
struct DriveSample {
    in_db: f64,
    out_db: f64,
    thd_pct: f64,
    h2_h10: [f64; 9],
}

fn sample_drive_grid<F>(sample_rate: f64, levels: &[f64], mut render_fn: F) -> Vec<DriveSample>
where
    F: FnMut(&[f32]) -> Vec<f32>,
{
    let fft_len = 8192usize;
    let settle = 2048usize;
    let total = settle + fft_len;
    let f_coh = snap_freq_to_coherent_bin(1000.0, sample_rate, fft_len);
    let w = 2.0 * PI * f_coh / sample_rate;

    levels
        .iter()
        .map(|&in_db| {
            let amp = 10.0f64.powf(in_db / 20.0);
            let stim: Vec<f32> = (0..total)
                .map(|n| (amp * (w * (n as f64)).sin()) as f32)
                .collect();
            let out = render_fn(&stim);
            let steady = &out[settle.min(out.len())..out.len().min(total)];
            let rms = (steady.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>()
                / (steady.len().max(1) as f64))
                .sqrt();
            let out_db = linear_to_db(rms * std::f64::consts::SQRT_2);
            let thdn = analyze_thdn(steady, sample_rate, f_coh);
            let mut h2_h10 = [-110.0f64; 9];
            for (idx, slot) in h2_h10.iter_mut().enumerate() {
                let ord = idx + 2;
                *slot = thdn
                    .harmonics
                    .iter()
                    .find(|h| h.order == ord)
                    .map(|h| h.level_dbc.max(-110.0))
                    .unwrap_or(-110.0);
            }
            DriveSample {
                in_db,
                out_db,
                thd_pct: thdn.thd_percent,
                h2_h10,
            }
        })
        .collect()
}

fn interp_drive_sample(grid: &[DriveSample], target_in_db: f64) -> DriveSample {
    if grid.is_empty() {
        return DriveSample {
            in_db: target_in_db,
            out_db: target_in_db,
            thd_pct: 0.0,
            h2_h10: [-110.0; 9],
        };
    }
    if target_in_db <= grid[0].in_db {
        return grid[0].clone();
    }
    if target_in_db >= grid[grid.len() - 1].in_db {
        return grid[grid.len() - 1].clone();
    }
    for w in grid.windows(2) {
        if target_in_db >= w[0].in_db && target_in_db <= w[1].in_db {
            let t =
                ((target_in_db - w[0].in_db) / (w[1].in_db - w[0].in_db).max(1e-9)).clamp(0.0, 1.0);
            let mut h2_h10 = [-110.0f64; 9];
            for (i, slot) in h2_h10.iter_mut().enumerate() {
                *slot = w[0].h2_h10[i] + t * (w[1].h2_h10[i] - w[0].h2_h10[i]);
            }
            return DriveSample {
                in_db: target_in_db,
                out_db: w[0].out_db + t * (w[1].out_db - w[0].out_db),
                thd_pct: w[0].thd_pct + t * (w[1].thd_pct - w[0].thd_pct),
                h2_h10,
            };
        }
    }
    grid[0].clone()
}

/// Choice 2C: Calibrate scalar `input_trim_b_db` (`[-24 .. +24 dB]`, `0.25 dB` grid) so Plugin B's
/// transfer & harmonic knee aligns with Plugin A's `0 dBFS <-> V_pk` headroom convention.
pub fn calibrate_input_trim_b_db<FA, FB>(
    sample_rate: f64,
    mode: InputKneeAlignMode,
    render_a: FA,
    render_b: FB,
) -> f64
where
    FA: FnMut(&[f32]) -> Vec<f32>,
    FB: FnMut(&[f32]) -> Vec<f32>,
{
    if mode == InputKneeAlignMode::None {
        return 0.0;
    }

    let levels_a: Vec<f64> = (0..=16).map(|i| -42.0 + (i as f64) * 3.0).collect();
    let levels_b: Vec<f64> = (0..=48).map(|i| -54.0 + (i as f64) * 1.5).collect();
    let grid_a = sample_drive_grid(sample_rate, &levels_a, render_a);
    let grid_b = sample_drive_grid(sample_rate, &levels_b, render_b);

    let find_thd_1pct = |g: &[DriveSample]| -> Option<f64> {
        for w in g.windows(2) {
            if w[0].thd_pct < 1.0 && w[1].thd_pct >= 1.0 {
                let t = ((1.0 - w[0].thd_pct) / (w[1].thd_pct - w[0].thd_pct).max(1e-9))
                    .clamp(0.0, 1.0);
                return Some(w[0].in_db + t * (w[1].in_db - w[0].in_db));
            }
        }
        None
    };

    let find_gr_1db = |g: &[DriveSample]| -> Option<f64> {
        let lin_gain = g.first().map(|p| p.out_db - p.in_db).unwrap_or(0.0);
        for w in g.windows(2) {
            let gr0 = lin_gain - (w[0].out_db - w[0].in_db);
            let gr1 = lin_gain - (w[1].out_db - w[1].in_db);
            if gr0 < 1.0 && gr1 >= 1.0 {
                let t = ((1.0 - gr0) / (gr1 - gr0).max(1e-9)).clamp(0.0, 1.0);
                return Some(w[0].in_db + t * (w[1].in_db - w[0].in_db));
            }
        }
        None
    };

    if mode == InputKneeAlignMode::Thd1Pct {
        if let (Some(ka), Some(kb)) = (find_thd_1pct(&grid_a), find_thd_1pct(&grid_b)) {
            return (kb - ka).clamp(-24.0, 24.0);
        }
    } else if mode == InputKneeAlignMode::Gr1Db {
        if let (Some(ka), Some(kb)) = (find_gr_1db(&grid_a), find_gr_1db(&grid_b)) {
            return (kb - ka).clamp(-24.0, 24.0);
        }
    }

    // Choice 2C Auto: minimize static_curve_shape_rmse_db(trim) + 0.5 * harmonic_profile_rmse_db(trim)
    let mut best_trim = 0.0f64;
    let mut best_cost = f64::INFINITY;
    for step in -96..=96 {
        let trim = (step as f64) * 0.25;
        let mut diffs = Vec::with_capacity(grid_a.len());
        let mut harm_sq_total = 0.0;
        for pa in &grid_a {
            let pb = interp_drive_sample(&grid_b, pa.in_db + trim);
            diffs.push(pb.out_db - pa.out_db);
            let mut h_sq = 0.0;
            for i in 0..9 {
                let d = pb.h2_h10[i] - pa.h2_h10[i];
                h_sq += d * d;
            }
            harm_sq_total += (h_sq / 9.0).sqrt();
        }
        let mean_d = diffs.iter().sum::<f64>() / (diffs.len().max(1) as f64);
        let shape_rmse = (diffs
            .iter()
            .map(|&d| (d - mean_d) * (d - mean_d))
            .sum::<f64>()
            / (diffs.len().max(1) as f64))
            .sqrt();
        let mean_harm_rmse = harm_sq_total / (grid_a.len().max(1) as f64);
        let cost = shape_rmse + 0.5 * mean_harm_rmse;
        if cost < best_cost {
            best_cost = cost;
            best_trim = trim;
        }
    }
    best_trim
}

/// Choice 3C: `2N` cached signature + monotonic dynamic-programming pot-taper warp between
/// Plugin A's parameter and Plugin B's parameter (auto-detecting reversed Filter/Tone direction).
#[allow(clippy::too_many_arguments)]
pub fn run_taper_calibration_dp<FA, FB>(
    sample_rate: f64,
    param_a_name: String,
    range_a: (f64, f64),
    param_b_name: String,
    range_b: (f64, f64),
    num_grid: usize,
    applied_input_trim_b_db: f64,
    mut render_a_with_val: FA,
    mut render_b_with_val: FB,
) -> TaperCalibrationReport
where
    FA: FnMut(f64, &[f32]) -> Vec<f32>,
    FB: FnMut(f64, &[f32]) -> Vec<f32>,
{
    let n = num_grid.clamp(5, 21);
    let norm_pts: Vec<f64> = (0..n).map(|i| (i as f64) / ((n - 1) as f64)).collect();
    let fft_len = 8192usize;
    let settle = 2048usize;
    let total = settle + fft_len;
    let f_coh = snap_freq_to_coherent_bin(1000.0, sample_rate, fft_len);
    let w = 2.0 * PI * f_coh / sample_rate;
    let amp_hot = 10.0f64.powf(-6.0 / 20.0);
    let stim_hot: Vec<f32> = (0..total)
        .map(|k| (amp_hot * (w * (k as f64)).sin()) as f32)
        .collect();
    let trim_scale = 10.0f64.powf(applied_input_trim_b_db / 20.0);
    let stim_hot_b: Vec<f32> = stim_hot
        .iter()
        .map(|&s| ((s as f64) * trim_scale) as f32)
        .collect();

    struct Sig {
        bode: BodeReport,
        h2_h10: [f64; 9],
    }

    let mut sigs_a = Vec::with_capacity(n);
    let mut sigs_b = Vec::with_capacity(n);
    for &t in &norm_pts {
        let va = range_a.0 + t * (range_a.1 - range_a.0);
        let bode_a =
            measure_farina_bode_response(sample_rate, -40.0, None, |s| render_a_with_val(va, s));
        let out_a = render_a_with_val(va, &stim_hot);
        let thdn_a = analyze_thdn(&out_a[settle.min(out_a.len())..], sample_rate, f_coh);
        let mut h_a = [-110.0f64; 9];
        for (idx, slot) in h_a.iter_mut().enumerate() {
            *slot = thdn_a
                .harmonics
                .iter()
                .find(|h| h.order == idx + 2)
                .map(|h| h.level_dbc.max(-110.0))
                .unwrap_or(-110.0);
        }
        sigs_a.push(Sig {
            bode: bode_a,
            h2_h10: h_a,
        });

        let vb = range_b.0 + t * (range_b.1 - range_b.0);
        let bode_b =
            measure_farina_bode_response(sample_rate, -40.0 + applied_input_trim_b_db, None, |s| {
                render_b_with_val(vb, s)
            });
        let out_b = render_b_with_val(vb, &stim_hot_b);
        let thdn_b = analyze_thdn(&out_b[settle.min(out_b.len())..], sample_rate, f_coh);
        let mut h_b = [-110.0f64; 9];
        for (idx, slot) in h_b.iter_mut().enumerate() {
            *slot = thdn_b
                .harmonics
                .iter()
                .find(|h| h.order == idx + 2)
                .map(|h| h.level_dbc.max(-110.0))
                .unwrap_or(-110.0);
        }
        sigs_b.push(Sig {
            bode: bode_b,
            h2_h10: h_b,
        });
    }

    let mean_gain_offset = sigs_a
        .iter()
        .zip(sigs_b.iter())
        .map(|(sa, sb)| sb.bode.gain_1khz_db - sa.bode.gain_1khz_db)
        .sum::<f64>()
        / (n.max(1) as f64);

    let mut cost = vec![vec![0.0f64; n]; n];
    for i in 0..n {
        for j in 0..n {
            let bode_cmp = compute_bode_compare_summary(&sigs_a[i].bode, &sigs_b[j].bode);
            let mut h_sq = 0.0;
            for k in 0..9 {
                let d = sigs_b[j].h2_h10[k] - sigs_a[i].h2_h10[k];
                h_sq += d * d;
            }
            let h_rmse = (h_sq / 9.0).sqrt();
            let gain_err = ((sigs_b[j].bode.gain_1khz_db - sigs_a[i].bode.gain_1khz_db)
                - mean_gain_offset)
                .abs();
            cost[i][j] = bode_cmp.bode_mag_rmse_db + 0.5 * h_rmse + 0.25 * gain_err;
        }
    }

    // Solve both monotonic-increasing and monotonic-decreasing DP warps
    let solve_dp = |decreasing: bool| -> (f64, Vec<usize>) {
        let mut dp = vec![vec![f64::INFINITY; n]; n];
        let mut parent = vec![vec![0usize; n]; n];
        dp[0][..n].copy_from_slice(&cost[0][..n]);
        for i in 1..n {
            for j in 0..n {
                let k_range: std::ops::RangeInclusive<usize> =
                    if decreasing { j..=(n - 1) } else { 0..=j };
                let mut best_prev = f64::INFINITY;
                let mut best_k = j;
                for k in k_range {
                    if dp[i - 1][k] < best_prev {
                        best_prev = dp[i - 1][k];
                        best_k = k;
                    }
                }
                dp[i][j] = cost[i][j] + best_prev;
                parent[i][j] = best_k;
            }
        }
        let mut best_end_j = 0usize;
        let mut best_total = f64::INFINITY;
        for (j, &v) in dp[n - 1].iter().enumerate() {
            if v < best_total {
                best_total = v;
                best_end_j = j;
            }
        }
        let mut path = vec![0usize; n];
        let mut cur = best_end_j;
        for i in (0..n).rev() {
            path[i] = cur;
            cur = parent[i][cur];
        }
        (best_total, path)
    };

    let (cost_inc, path_inc) = solve_dp(false);
    let (cost_dec, path_dec) = solve_dp(true);
    let is_reversed_taper = cost_dec + 1e-6 < cost_inc;
    let best_path = if is_reversed_taper {
        path_dec
    } else {
        path_inc
    };
    let warp_map: Vec<(f64, f64)> = norm_pts
        .iter()
        .zip(best_path.iter())
        .map(|(&pa, &jb)| (pa, norm_pts[jb]))
        .collect();

    let interp_warp = |pa: f64| -> f64 {
        for w in warp_map.windows(2) {
            if pa >= w[0].0 && pa <= w[1].0 {
                let t = ((pa - w[0].0) / (w[1].0 - w[0].0).max(1e-9)).clamp(0.0, 1.0);
                return w[0].1 + t * (w[1].1 - w[0].1);
            }
        }
        warp_map.last().map(|x| x.1).unwrap_or(pa)
    };

    let prog_a_stim = generate_comparison_program(sample_rate);
    let prog_b_stim: Vec<f32> = prog_a_stim
        .iter()
        .map(|&s| ((s as f64) * trim_scale) as f32)
        .collect();

    let mut eval_pair = |pa: f64, pb: f64| -> TaperPairComparison {
        let va = range_a.0 + pa * (range_a.1 - range_a.0);
        let vb = range_b.0 + pb * (range_b.1 - range_b.0);
        let prog_a = render_a_with_val(va, &prog_a_stim);
        let prog_b = render_b_with_val(vb, &prog_b_stim);
        let tone_a = render_a_with_val(va, &stim_hot);
        let tone_b = render_b_with_val(vb, &stim_hot_b);
        let thdn_a = analyze_thdn(&tone_a[settle.min(tone_a.len())..], sample_rate, f_coh);
        let thdn_b = analyze_thdn(&tone_b[settle.min(tone_b.len())..], sample_rate, f_coh);
        let bode_a =
            measure_farina_bode_response(sample_rate, -40.0, None, |s| render_a_with_val(va, s));
        let bode_b =
            measure_farina_bode_response(sample_rate, -40.0 + applied_input_trim_b_db, None, |s| {
                render_b_with_val(vb, s)
            });
        let cmp = compare_plugin_renders_with_bode(
            param_a_name.clone(),
            param_b_name.clone(),
            sample_rate,
            &prog_a,
            &prog_b,
            &[],
            &[],
            &thdn_a,
            &thdn_b,
            Some(&bode_a),
            Some(&bode_b),
            applied_input_trim_b_db,
        );
        TaperPairComparison {
            norm_pos_a: pa,
            param_val_a: va,
            norm_pos_b: pb,
            param_val_b: vb,
            mr_stft_db: cmp.mr_stft_db,
            bode_mag_rmse_db: cmp
                .bode_diff
                .as_ref()
                .map(|b| b.bode_mag_rmse_db)
                .unwrap_or(0.0),
            harmonic_profile_rmse_db: cmp.harmonic_profile_rmse_db,
            log_envelope_rmse_db: cmp.log_envelope_rmse_db,
        }
    };

    let anchors = [0.0, 0.25, 0.5, 0.75, 1.0];
    let raw_knob_matched: Vec<TaperPairComparison> =
        anchors.iter().map(|&pa| eval_pair(pa, pa)).collect();
    let taper_warped_matched: Vec<TaperPairComparison> = anchors
        .iter()
        .map(|&pa| eval_pair(pa, interp_warp(pa)))
        .collect();

    let mean_of = |xs: &[TaperPairComparison], f: fn(&TaperPairComparison) -> f64| -> f64 {
        xs.iter().map(f).sum::<f64>() / (xs.len().max(1) as f64)
    };

    TaperCalibrationReport {
        param_a_name,
        param_b_name,
        is_reversed_taper,
        warp_map,
        mean_raw_mr_stft_db: mean_of(&raw_knob_matched, |p| p.mr_stft_db),
        mean_warped_mr_stft_db: mean_of(&taper_warped_matched, |p| p.mr_stft_db),
        mean_raw_bode_rmse_db: mean_of(&raw_knob_matched, |p| p.bode_mag_rmse_db),
        mean_warped_bode_rmse_db: mean_of(&taper_warped_matched, |p| p.bode_mag_rmse_db),
        raw_knob_matched,
        taper_warped_matched,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_perceptual_compare_subsample_allpass_and_harmonics() {
        let sr = 48000.0;
        let prog_a = generate_comparison_program(sr);

        // 1. Pure fractional delay (+47.35 samples) & gain offset (-3.5 dB)
        let pure_delayed = fractional_shift_kaiser(&prog_a, -47.35, false);
        let gain_lin = 10.0f64.powf(-3.5 / 20.0);
        let pure_b: Vec<f32> = pure_delayed
            .iter()
            .map(|&s| ((s as f64) * gain_lin) as f32)
            .collect();

        // 2. Also pass through a 1st-order all-pass phase rotator (fc=1200 Hz) which adds ~3.7 samples of group delay
        let fc = 1200.0;
        let tan_v = (PI * fc / sr).tan();
        let a_ap = (tan_v - 1.0) / (tan_v + 1.0);
        let mut x_prev = 0.0f64;
        let mut y_prev = 0.0f64;
        let mut prog_b = Vec::with_capacity(pure_b.len());
        for &s in &pure_b {
            let x = s as f64;
            let y = a_ap * x + x_prev - a_ap * y_prev;
            x_prev = x;
            y_prev = y;
            prog_b.push(y as f32);
        }

        let thdn_a = ThdNReport {
            fundamental_freq_hz: 1000.0,
            fundamental_level_dbfs: -6.0,
            thd_percent: 0.5,
            thd_db: -46.0,
            even_thd_db: -48.0,
            odd_thd_db: -52.0,
            thdn_percent: 0.5,
            thdn_db: -46.0,
            sinad_db: 46.0,
            harmonics: vec![
                crate::spectrum::HarmonicSpur {
                    order: 2,
                    freq_hz: 2000.0,
                    level_dbc: -48.0,
                },
                crate::spectrum::HarmonicSpur {
                    order: 3,
                    freq_hz: 3000.0,
                    level_dbc: -52.0,
                },
            ],
            max_alias_spur_dbc: -120.0,
        };
        let thdn_b = thdn_a.clone();

        let pure_rep = compare_plugin_renders(
            "A".into(),
            "B_pure".into(),
            sr,
            &prog_a,
            &pure_b,
            &[],
            &[],
            &thdn_a,
            &thdn_b,
        );
        assert!(
            (pure_rep.subsample_delay_samples - 47.35).abs() < 0.15,
            "Expected ~47.35 samples delay, got {}",
            pure_rep.subsample_delay_samples
        );
        assert!(
            (pure_rep.gain_offset_db - (-3.5)).abs() < 0.15,
            "Expected ~ -3.5 dB gain offset, got {}",
            pure_rep.gain_offset_db
        );

        assert!(
            pure_rep.log_envelope_rmse_db < 0.15,
            "Expected near-zero Log-Envelope RMSE on pure fractional delay, got {}",
            pure_rep.log_envelope_rmse_db
        );
        assert!(
            pure_rep.log_spectral_distance_db < 0.15,
            "Expected near-zero LSD on pure fractional delay, got {}",
            pure_rep.log_spectral_distance_db
        );

        let rep = compare_plugin_renders(
            "A".into(),
            "B".into(),
            sr,
            &prog_a,
            &prog_b,
            &[],
            &[],
            &thdn_a,
            &thdn_b,
        );

        assert!(
            rep.subsample_delay_samples > 47.0 && rep.subsample_delay_samples < 56.0,
            "Expected 47.35 + all-pass group delay (~51 samples), got {}",
            rep.subsample_delay_samples
        );
        assert!(
            (rep.gain_offset_db - (-3.5)).abs() < 0.15,
            "Expected ~ -3.5 dB gain offset, got {}",
            rep.gain_offset_db
        );
        assert!(
            rep.log_envelope_rmse_db < 1.5,
            "Expected bounded Log-Envelope RMSE despite all-pass phase rotation, got {}",
            rep.log_envelope_rmse_db
        );
        assert!(
            rep.log_spectral_distance_db < 0.25,
            "Expected low Log-Spectral Distance despite all-pass phase rotation, got {}",
            rep.log_spectral_distance_db
        );
        assert!((rep.delta_h2_db).abs() < 1e-6);
        assert!((rep.delta_h3_db).abs() < 1e-6);
        assert!(
            pure_rep.mr_stft_db < 0.85,
            "Expected near-zero MR-STFT on pure fractional delay, got {}",
            pure_rep.mr_stft_db
        );
        assert!(
            rep.mr_stft_db < 1.2,
            "Expected low MR-STFT despite all-pass phase rotation, got {}",
            rep.mr_stft_db
        );
        assert!(
            rep.env_split_rmse_db.dirty_mid_250_2500hz_rmse_db < 2.0,
            "Expected bounded mid-band LR4 envelope RMSE, got {}",
            rep.env_split_rmse_db.dirty_mid_250_2500hz_rmse_db
        );
    }

    #[test]
    fn test_bode_mid_hump_notch_and_input_knee_and_taper_dp() {
        let sr = 48000.0;
        // 1. Mid-hump peaking biquad at 903 Hz (+9.1 dB, Q = 1.4)
        let f0 = 903.0;
        let q = 1.4;
        let a_gain = 10.0f64.powf(9.1 / 40.0);
        let w0 = 2.0 * PI * f0 / sr;
        let alpha = w0.sin() / (2.0 * q);
        let cos_w0 = w0.cos();
        let a0 = 1.0 + alpha / a_gain;
        let b0 = (1.0 + alpha * a_gain) / a0;
        let b1 = (-2.0 * cos_w0) / a0;
        let b2 = (1.0 - alpha * a_gain) / a0;
        let a1 = (-2.0 * cos_w0) / a0;
        let a2 = (1.0 - alpha / a_gain) / a0;

        let bode_hump = measure_farina_bode_response(sr, -40.0, None, |stim| {
            let mut z1 = 0.0;
            let mut z2 = 0.0;
            stim.iter()
                .map(|&xs| {
                    let x = xs as f64;
                    let y = b0 * x + z1;
                    z1 = b1 * x - a1 * y + z2;
                    z2 = b2 * x - a2 * y;
                    y as f32
                })
                .collect()
        });
        assert!(bode_hump.points.len() >= 100);
        assert!(
            (bode_hump.peak_freq_hz - 903.0).abs() < 12.0,
            "Expected ~903 Hz mid-hump, got {}",
            bode_hump.peak_freq_hz
        );
        assert!(bode_hump.peak_prominence_db > 7.0);

        // 2. Big Muff mid-scoop notch at 1000 Hz (-10 dB)
        let a_n = 10.0f64.powf(-10.0 / 40.0);
        let w_n = 2.0 * PI * 1000.0 / sr;
        let al_n = w_n.sin() / (2.0 * 1.2);
        let cw_n = w_n.cos();
        let na0 = 1.0 + al_n / a_n;
        let nb0 = (1.0 + al_n * a_n) / na0;
        let nb1 = (-2.0 * cw_n) / na0;
        let nb2 = (1.0 - al_n * a_n) / na0;
        let na1 = (-2.0 * cw_n) / na0;
        let na2 = (1.0 - al_n / a_n) / na0;
        let bode_scoop = measure_farina_bode_response(sr, -40.0, None, |stim| {
            let mut z1 = 0.0;
            let mut z2 = 0.0;
            stim.iter()
                .map(|&xs| {
                    let x = xs as f64;
                    let y = nb0 * x + z1;
                    z1 = nb1 * x - na1 * y + z2;
                    z2 = nb2 * x - na2 * y;
                    y as f32
                })
                .collect()
        });
        assert!(
            bode_scoop
                .notch_freq_hz
                .map(|f| (f - 1000.0).abs() < 25.0)
                .unwrap_or(false),
            "Expected ~1000 Hz notch, got {:?}",
            bode_scoop.notch_freq_hz
        );
        assert!(bode_scoop.notch_depth_db.unwrap_or(0.0) > 7.5);

        // 3. Auto input-knee calibration recovers +6.0 dB pre-gain mismatch on tanh clipper
        let trim = calibrate_input_trim_b_db(
            sr,
            InputKneeAlignMode::Auto,
            |stim| {
                stim.iter()
                    .map(|&x| ((x as f64) * 4.0).tanh() as f32)
                    .collect()
            },
            |stim| {
                stim.iter()
                    .map(|&x| ((x as f64) * 2.0).tanh() as f32)
                    .collect()
            },
        );
        assert!(
            (trim - 6.0).abs() <= 0.5,
            "Expected +6.0 dB input trim on B, got {}",
            trim
        );

        // 4. 2N Monotonic DP pot-taper warp detects reversed quadratic Tone/Filter knob
        let run_lp = |fc: f64, stim: &[f32]| -> Vec<f32> {
            let alpha = (2.0 * PI * fc / sr) / (1.0 + 2.0 * PI * fc / sr);
            let mut y = 0.0;
            stim.iter()
                .map(|&x| {
                    y += alpha * ((x as f64) - y);
                    y as f32
                })
                .collect()
        };
        let taper_rep = run_taper_calibration_dp(
            sr,
            "Tone".into(),
            (0.0, 1.0),
            "Filter".into(),
            (0.0, 1.0),
            7,
            0.0,
            |va, stim| {
                let fc = 500.0 + 5500.0 * va;
                run_lp(fc, stim)
            },
            |vb, stim| {
                let u = 1.0 - vb;
                let fc = 500.0 + 5500.0 * u * u;
                run_lp(fc, stim)
            },
        );
        assert!(taper_rep.is_reversed_taper);
        assert!(
            taper_rep.mean_warped_bode_rmse_db < taper_rep.mean_raw_bode_rmse_db * 0.5,
            "Expected DP warp to cut Bode RMSE by >2x: raw={} vs warped={}",
            taper_rep.mean_raw_bode_rmse_db,
            taper_rep.mean_warped_bode_rmse_db
        );
    }
}
