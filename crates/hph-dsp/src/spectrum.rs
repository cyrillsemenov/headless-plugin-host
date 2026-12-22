use crate::oversample::linear_to_db;
use realfft::RealFftPlanner;
use rustfft::num_complex::Complex;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowType {
    Rectangular,
    Hann,
    BlackmanHarris,
    FlatTop,
}

pub fn make_window(window: WindowType, len: usize) -> Vec<f64> {
    if len <= 1 {
        return vec![1.0; len];
    }
    let n_minus_1 = (len - 1) as f64;
    (0..len)
        .map(|i| {
            let x = (i as f64) / n_minus_1;
            match window {
                WindowType::Rectangular => 1.0,
                WindowType::Hann => 0.5 * (1.0 - (2.0 * PI * x).cos()),
                WindowType::BlackmanHarris => {
                    0.35875 - 0.48829 * (2.0 * PI * x).cos() + 0.14128 * (4.0 * PI * x).cos()
                        - 0.01168 * (6.0 * PI * x).cos()
                }
                WindowType::FlatTop => {
                    0.21557895 - 0.41663158 * (2.0 * PI * x).cos()
                        + 0.277263158 * (4.0 * PI * x).cos()
                        - 0.083578947 * (6.0 * PI * x).cos()
                        + 0.006947368 * (8.0 * PI * x).cos()
                }
            }
        })
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpectralPeak {
    pub freq_hz: f64,
    pub magnitude_db: f64,
    pub bin: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpectrumReport {
    pub fft_size: usize,
    pub sample_rate: f64,
    pub bin_resolution_hz: f64,
    pub peak_freq_hz: f64,
    pub peak_magnitude_db: f64,
    pub spectral_centroid_hz: f64,
    pub spectral_flatness: f64,
    pub top_peaks: Vec<SpectralPeak>,
}

pub fn compute_spectrum(
    samples: &[f32],
    sample_rate: f64,
    window_type: WindowType,
) -> SpectrumReport {
    let n = samples.len().max(2);
    let win = make_window(window_type, n);
    let coherent_gain: f64 = win.iter().sum::<f64>() / (n as f64);

    let mut planner = RealFftPlanner::<f64>::new();
    let r2c = planner.plan_fft_forward(n);
    let mut input: Vec<f64> = samples
        .iter()
        .zip(win.iter())
        .map(|(&s, &w)| (s as f64) * w)
        .collect();
    input.resize(n, 0.0);

    let mut spectrum = r2c.make_output_vec();
    let _ = r2c.process(&mut input, &mut spectrum);

    let norm = 2.0 / ((n as f64) * coherent_gain.max(1e-12));
    let bin_hz = sample_rate / (n as f64);

    let mut mags_lin = Vec::with_capacity(spectrum.len());
    let mut mags_db = Vec::with_capacity(spectrum.len());

    let mut num_centroid = 0.0;
    let mut den_centroid = 0.0;
    let mut log_sum = 0.0;
    let mut arith_sum = 0.0;

    let mut best_bin = 0;
    let mut best_mag_db = -400.0;

    for (bin, c) in spectrum.iter().enumerate() {
        let scale = if bin == 0 || bin == n / 2 {
            norm * 0.5
        } else {
            norm
        };
        let mag = c.norm() * scale;
        let db = linear_to_db(mag);
        let freq = (bin as f64) * bin_hz;

        mags_lin.push(mag);
        mags_db.push(db);

        if bin > 0 {
            num_centroid += freq * mag;
            den_centroid += mag;
            let p = (mag * mag).max(1e-30);
            log_sum += p.ln();
            arith_sum += p;
            if db > best_mag_db {
                best_mag_db = db;
                best_bin = bin;
            }
        }
    }

    // Parabolic interpolation around best_bin for sub-bin frequency accuracy
    let peak_freq_hz = if best_bin > 0 && best_bin + 1 < mags_db.len() {
        let a = mags_db[best_bin - 1];
        let b = mags_db[best_bin];
        let g = mags_db[best_bin + 1];
        let denom = a - 2.0 * b + g;
        let delta = if denom.abs() > 1e-12 {
            0.5 * (a - g) / denom
        } else {
            0.0
        };
        ((best_bin as f64) + delta.clamp(-0.5, 0.5)) * bin_hz
    } else {
        (best_bin as f64) * bin_hz
    };

    // Collect local maxima for top_peaks with parabolic sub-bin interpolation
    let mut peaks = Vec::new();
    for bin in 1..mags_db.len().saturating_sub(1) {
        if mags_db[bin] > mags_db[bin - 1]
            && mags_db[bin] >= mags_db[bin + 1]
            && mags_db[bin] > -140.0
        {
            let a = mags_db[bin - 1];
            let b = mags_db[bin];
            let g = mags_db[bin + 1];
            let denom = a - 2.0 * b + g;
            let delta = if denom.abs() > 1e-12 {
                0.5 * (a - g) / denom
            } else {
                0.0
            };
            peaks.push(SpectralPeak {
                freq_hz: ((bin as f64) + delta.clamp(-0.5, 0.5)) * bin_hz,
                magnitude_db: mags_db[bin],
                bin,
            });
        }
    }
    peaks.sort_by(|a, b| b.magnitude_db.total_cmp(&a.magnitude_db));
    peaks.truncate(10);

    let count_bins = (spectrum.len().saturating_sub(1)).max(1) as f64;
    let geom_mean = (log_sum / count_bins).exp();
    let arith_mean = (arith_sum / count_bins).max(1e-30);

    SpectrumReport {
        fft_size: n,
        sample_rate,
        bin_resolution_hz: bin_hz,
        peak_freq_hz,
        peak_magnitude_db: best_mag_db,
        spectral_centroid_hz: if den_centroid > 1e-20 {
            num_centroid / den_centroid
        } else {
            0.0
        },
        spectral_flatness: (geom_mean / arith_mean).clamp(0.0, 1.0),
        top_peaks: peaks,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarmonicSpur {
    pub order: usize,
    pub freq_hz: f64,
    pub level_dbc: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThdNReport {
    pub fundamental_freq_hz: f64,
    pub fundamental_level_dbfs: f64,
    pub thd_percent: f64,
    pub thd_db: f64,
    pub even_thd_db: f64,
    pub odd_thd_db: f64,
    pub thdn_percent: f64,
    pub thdn_db: f64,
    pub sinad_db: f64,
    pub harmonics: Vec<HarmonicSpur>,
    pub max_alias_spur_dbc: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImdSpur {
    pub label: String,
    pub freq_hz: f64,
    pub level_dbc: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImdReport {
    pub f1_hz: f64,
    pub f2_hz: f64,
    pub f1_amp_ratio: f64,
    pub f1_level_dbfs: f64,
    pub f2_level_dbfs: f64,
    pub imd_percent: f64,
    pub imd_db: f64,
    pub smpte_imd_percent: Option<f64>,
    pub diff_tone_dbc: f64,
    pub third_order_lower_dbc: f64,
    pub third_order_upper_dbc: f64,
    pub sidebands: Vec<ImdSpur>,
}

/// Snap `freq_hz` to the nearest exact FFT bin center for `fft_len` at `sample_rate`.
pub fn snap_freq_to_coherent_bin(freq_hz: f64, sample_rate: f64, fft_len: usize) -> f64 {
    let bin_hz = sample_rate / (fft_len.max(2) as f64);
    let max_bin = (fft_len / 2).saturating_sub(2).max(1) as f64;
    let bin = (freq_hz / bin_hz).round().clamp(1.0, max_bin);
    bin * bin_hz
}

/// Measure Total Harmonic Distortion + Noise (THD+N), Even/Odd harmonic balance, harmonic profile (H2..H10), and non-harmonic alias spurs.
pub fn analyze_thdn(samples: &[f32], sample_rate: f64, fundamental_hz: f64) -> ThdNReport {
    let n = samples.len().max(64);
    let win = make_window(WindowType::BlackmanHarris, n);
    let coherent_gain: f64 = win.iter().sum::<f64>() / (n as f64);

    let mut planner = RealFftPlanner::<f64>::new();
    let r2c = planner.plan_fft_forward(n);
    let mut input: Vec<f64> = samples
        .iter()
        .zip(win.iter())
        .map(|(&s, &w)| (s as f64) * w)
        .collect();
    let mut spec = r2c.make_output_vec();
    let _ = r2c.process(&mut input, &mut spec);

    let norm = 2.0 / ((n as f64) * coherent_gain.max(1e-12));
    let bin_hz = sample_rate / (n as f64);
    let min_bin = ((20.0 / bin_hz).ceil() as usize).max(1);
    let nominal_fund_bin = ((fundamental_hz / bin_hz).round() as usize).clamp(1, spec.len() - 1);

    // Blackman-Harris mainlobe half-width is 4 bins
    let lobe_radius = 4usize;

    let bin_power = |center_bin: usize| -> f64 {
        let start = center_bin.saturating_sub(lobe_radius).max(1);
        let end = (center_bin + lobe_radius).min(spec.len() - 1);
        let mut p = 0.0;
        for c in &spec[start..=end] {
            let m = c.norm() * norm;
            p += m * m;
        }
        p
    };

    // Auto-track fundamental if plugin pitch-shifts, quantizes pitch (e.g. Auto-Tune), or runs an internal oscillator
    let nominal_power = bin_power(nominal_fund_bin);
    let mut best_bin = nominal_fund_bin;
    let mut best_bin_mag_sq = 0.0f64;
    for (b, c) in spec.iter().enumerate().skip(min_bin) {
        let m = c.norm() * norm;
        let p = m * m;
        if p > best_bin_mag_sq {
            best_bin_mag_sq = p;
            best_bin = b;
        }
    }
    let best_lobe_power = bin_power(best_bin);
    let (fund_bin, actual_fundamental_hz) =
        if best_lobe_power > 1e-8 && nominal_power < best_lobe_power * 0.1 {
            (best_bin, (best_bin as f64) * bin_hz)
        } else {
            (nominal_fund_bin, fundamental_hz)
        };

    let fund_power = bin_power(fund_bin).max(1e-30);
    let fund_amp = fund_power.sqrt();

    let mut harmonics = Vec::new();
    let mut harmonic_power_sum = 0.0;
    let mut even_harmonic_power_sum = 0.0;
    let mut odd_harmonic_power_sum = 0.0;
    let mut harmonic_bins_mask = vec![false; spec.len()];

    // Mask DC and Fundamental bins
    let dc_end = lobe_radius.min(spec.len() - 1);
    harmonic_bins_mask[..=dc_end].fill(true);
    let fund_start = fund_bin.saturating_sub(lobe_radius);
    let fund_end = (fund_bin + lobe_radius).min(spec.len() - 1);
    harmonic_bins_mask[fund_start..=fund_end].fill(true);

    for order in 2..=10 {
        let h_freq = actual_fundamental_hz * (order as f64);
        if h_freq >= sample_rate * 0.5 {
            break;
        }
        let h_bin = (h_freq / bin_hz).round() as usize;
        if h_bin < spec.len() {
            let hp = bin_power(h_bin);
            harmonic_power_sum += hp;
            if order % 2 == 0 {
                even_harmonic_power_sum += hp;
            } else {
                odd_harmonic_power_sum += hp;
            }
            let level_dbc = 10.0 * (hp / fund_power).max(1e-30).log10();
            harmonics.push(HarmonicSpur {
                order,
                freq_hz: h_freq,
                level_dbc,
            });
            let h_start = h_bin.saturating_sub(lobe_radius);
            let h_end = (h_bin + lobe_radius).min(spec.len() - 1);
            harmonic_bins_mask[h_start..=h_end].fill(true);
        }
    }

    // Total non-fundamental power (20 Hz .. Nyquist) and max non-harmonic alias spur
    let mut thdn_power = 0.0;
    let mut max_alias_power: f64 = 1e-30;

    for (b, c) in spec.iter().enumerate().skip(min_bin) {
        if b >= fund_bin.saturating_sub(lobe_radius) && b <= fund_bin + lobe_radius {
            continue;
        }
        let m = c.norm() * norm;
        let p = m * m;
        thdn_power += p;
        if !harmonic_bins_mask[b] && p > max_alias_power {
            max_alias_power = p;
        }
    }

    let total_power = fund_power + thdn_power;
    let (thd_ratio, even_thd_ratio, odd_thd_ratio, thdn_ratio) = if total_power < 1e-12 {
        (0.0, 0.0, 0.0, 0.0)
    } else {
        let thd_denom = if harmonic_power_sum <= fund_power {
            fund_power
        } else {
            fund_power + harmonic_power_sum
        };
        let thdn_denom = if thdn_power <= fund_power {
            fund_power
        } else {
            total_power
        };
        (
            (harmonic_power_sum / thd_denom).sqrt(),
            (even_harmonic_power_sum / thd_denom).sqrt(),
            (odd_harmonic_power_sum / thd_denom).sqrt(),
            (thdn_power / thdn_denom).sqrt(),
        )
    };
    let thd_db = linear_to_db(thd_ratio);
    let even_thd_db = linear_to_db(even_thd_ratio);
    let odd_thd_db = linear_to_db(odd_thd_ratio);
    let thdn_db = linear_to_db(thdn_ratio);

    ThdNReport {
        fundamental_freq_hz: actual_fundamental_hz,
        fundamental_level_dbfs: linear_to_db(fund_amp),
        thd_percent: thd_ratio * 100.0,
        thd_db,
        even_thd_db,
        odd_thd_db,
        thdn_percent: thdn_ratio * 100.0,
        thdn_db,
        sinad_db: -thdn_db,
        harmonics,
        max_alias_spur_dbc: 10.0 * (max_alias_power / fund_power.max(total_power)).log10(),
    }
}

/// Measure Two-Tone Intermodulation Distortion (`IMD` — both CCIF difference-frequency & SMPTE sidebands).
/// Evaluates `|f2 - f1|`, `f1 + f2`, `2*f1 - f2`, `2*f2 - f1`, and `f2 ± k*f1` products.
pub fn analyze_imd(samples: &[f32], sample_rate: f64, f1_hz: f64, f2_hz: f64) -> ImdReport {
    analyze_imd_with_ratio(samples, sample_rate, f1_hz, f2_hz, 1.0)
}

/// Measure Two-Tone Intermodulation Distortion with explicit `f1_amp_ratio` (e.g. `4.0` for SMPTE 60 Hz + 7 kHz 4:1).
pub fn analyze_imd_with_ratio(
    samples: &[f32],
    sample_rate: f64,
    f1_hz: f64,
    f2_hz: f64,
    f1_amp_ratio: f64,
) -> ImdReport {
    let n = samples.len().max(64);
    let win = make_window(WindowType::BlackmanHarris, n);
    let coherent_gain: f64 = win.iter().sum::<f64>() / (n as f64);

    let mut planner = RealFftPlanner::<f64>::new();
    let r2c = planner.plan_fft_forward(n);
    let mut input: Vec<f64> = samples
        .iter()
        .zip(win.iter())
        .map(|(&s, &w)| (s as f64) * w)
        .collect();
    let mut spec = r2c.make_output_vec();
    let _ = r2c.process(&mut input, &mut spec);

    let norm = 2.0 / ((n as f64) * coherent_gain.max(1e-12));
    let bin_hz = sample_rate / (n as f64);
    let lobe_radius = 4usize;

    let power_at_freq = |f_hz: f64| -> f64 {
        if f_hz <= 5.0 || f_hz >= sample_rate * 0.495 {
            return 0.0;
        }
        let center_bin = ((f_hz / bin_hz).round() as usize).clamp(1, spec.len() - 1);
        let start = center_bin.saturating_sub(lobe_radius).max(1);
        let end = (center_bin + lobe_radius).min(spec.len() - 1);
        let mut p = 0.0;
        for c in &spec[start..=end] {
            let m = c.norm() * norm;
            p += m * m;
        }
        p
    };

    let f_low = f1_hz.min(f2_hz);
    let f_high = f1_hz.max(f2_hz);
    let p1 = power_at_freq(f_low).max(1e-30);
    let p2 = power_at_freq(f_high).max(1e-30);
    let ref_power = (p1 + p2).max(1e-30);

    let mut sidebands = Vec::new();
    let mut imd_power_sum = 0.0;

    // 2nd-order difference (f2 - f1) & sum (f2 + f1)
    let f_diff = (f_high - f_low).abs();
    let p_diff = power_at_freq(f_diff);
    imd_power_sum += p_diff;
    let diff_tone_dbc = 10.0 * (p_diff / ref_power).max(1e-30).log10();
    sidebands.push(ImdSpur {
        label: "f2 - f1 (IMD2-)".into(),
        freq_hz: f_diff,
        level_dbc: diff_tone_dbc,
    });

    let f_sum = f_high + f_low;
    if f_sum < sample_rate * 0.49 {
        let p_sum = power_at_freq(f_sum);
        imd_power_sum += p_sum;
        sidebands.push(ImdSpur {
            label: "f2 + f1 (IMD2+)".into(),
            freq_hz: f_sum,
            level_dbc: 10.0 * (p_sum / ref_power).max(1e-30).log10(),
        });
    }

    // 3rd-order intermodulation: 2*f1 - f2 and 2*f2 - f1
    let f_im3_lo = (2.0 * f_low - f_high).abs();
    let p_im3_lo =
        if (f_im3_lo - f_low).abs() > bin_hz * 10.0 && (f_im3_lo - f_high).abs() > bin_hz * 10.0 {
            power_at_freq(f_im3_lo)
        } else {
            0.0
        };
    imd_power_sum += p_im3_lo;
    let third_order_lower_dbc = 10.0 * (p_im3_lo / ref_power).max(1e-30).log10();
    sidebands.push(ImdSpur {
        label: "2*f1 - f2 (IMD3-)".into(),
        freq_hz: f_im3_lo,
        level_dbc: third_order_lower_dbc,
    });

    let f_im3_hi = 2.0 * f_high - f_low;
    let p_im3_hi = if f_im3_hi < sample_rate * 0.49 {
        power_at_freq(f_im3_hi)
    } else {
        0.0
    };
    imd_power_sum += p_im3_hi;
    let third_order_upper_dbc = 10.0 * (p_im3_hi / ref_power).max(1e-30).log10();
    if f_im3_hi < sample_rate * 0.49 {
        sidebands.push(ImdSpur {
            label: "2*f2 - f1 (IMD3+)".into(),
            freq_hz: f_im3_hi,
            level_dbc: third_order_upper_dbc,
        });
    }

    // SMPTE-style sidebands around f_high: f_high +/- k*f_low (k=1..=5)
    let mut smpte_imd_percent = None;
    if f_high > 3.5 * f_low {
        let mut smpte_sb_power = 0.0;
        for k in 1..=5 {
            for sign in [-1.0f64, 1.0f64] {
                let f_sb = f_high + sign * (k as f64) * f_low;
                if f_sb > 20.0 && f_sb < sample_rate * 0.49 {
                    let p_sb = power_at_freq(f_sb);
                    smpte_sb_power += p_sb;
                    if k >= 2 {
                        imd_power_sum += p_sb;
                    }
                    let sign_ch = if sign < 0.0 { '-' } else { '+' };
                    if k >= 2 || (f_sb - f_im3_lo).abs() > 1.0 && (f_sb - f_im3_hi).abs() > 1.0 {
                        sidebands.push(ImdSpur {
                            label: format!("f2 {sign_ch} {k}*f1"),
                            freq_hz: f_sb,
                            level_dbc: 10.0 * (p_sb / p2).max(1e-30).log10(),
                        });
                    }
                }
            }
        }
        smpte_imd_percent = Some((smpte_sb_power / p2).sqrt() * 100.0);
    }

    let imd_ratio = (imd_power_sum / ref_power).sqrt();
    let imd_db = linear_to_db(imd_ratio);

    ImdReport {
        f1_hz: f_low,
        f2_hz: f_high,
        f1_amp_ratio,
        f1_level_dbfs: linear_to_db(p1.sqrt()),
        f2_level_dbfs: linear_to_db(p2.sqrt()),
        imd_percent: imd_ratio * 100.0,
        imd_db,
        smpte_imd_percent,
        diff_tone_dbc,
        third_order_lower_dbc,
        third_order_upper_dbc,
        sidebands,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BodePoint {
    pub freq_hz: f64,
    pub magnitude_db: f64,
    pub phase_deg: f64,
    pub group_delay_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BodeReport {
    pub stimulus_dbfs: f64,
    pub points: Vec<BodePoint>,
    pub dc_gain_db: f64,
    pub gain_1khz_db: f64,
    pub cutoff_minus_3db_hz: Option<f64>,
    pub highpass_minus_3db_hz: Option<f64>,
    pub lowpass_minus_3db_hz: Option<f64>,
    pub peak_freq_hz: f64,
    pub peak_gain_db: f64,
    pub peak_prominence_db: f64,
    pub bandwidth_oct: Option<f64>,
    pub estimated_q: Option<f64>,
    pub notch_freq_hz: Option<f64>,
    pub notch_depth_db: Option<f64>,
    pub low_shelf_100hz_db: f64,
    pub high_shelf_4khz_db: f64,
    pub max_gain_db: f64,
    pub min_gain_db: f64,
}

fn build_bode_report_from_spectra(
    x_spec: &[Complex<f64>],
    y_spec: &[Complex<f64>],
    n: usize,
    sample_rate: f64,
    stimulus_dbfs: f64,
) -> BodeReport {
    let bin_hz = sample_rate / (n as f64);

    // 120 log-spaced 1/12-octave frequencies (20 Hz .. 20 kHz, ~100 cents spacing)
    let mut probe_freqs = Vec::with_capacity(120);
    for i in 0..120 {
        let f = 20.0 * (1000.0_f64).powf((i as f64) / 119.0);
        if f < sample_rate * 0.48 {
            probe_freqs.push(f);
        }
    }

    let max_x_sq = x_spec
        .iter()
        .map(|c| c.norm_sqr())
        .fold(1e-30_f64, f64::max);
    let reg_eps = max_x_sq * 1e-10;

    let complex_transfer_at_bin = |bin: usize| -> Complex<f64> {
        let x: Complex<f64> = x_spec[bin];
        let y: Complex<f64> = y_spec[bin];
        let denom = (x.norm_sqr() + reg_eps).max(1e-24);
        (y * x.conj()) / denom
    };

    let peak_norm = (1..x_spec.len())
        .map(|b| complex_transfer_at_bin(b).norm())
        .fold(1e-12_f64, f64::max);
    let coherent_floor = peak_norm * 1e-3; // -60 dB relative to passband peak

    // Unwrap phase continuously across FFT bins where transfer magnitude is above stopband noise floor
    let mut unwrapped_phase_deg = vec![0.0f64; x_spec.len()];
    if x_spec.len() > 1 {
        let mut h_prev = complex_transfer_at_bin(1);
        let mut acc_rad = if h_prev.norm() >= coherent_floor {
            h_prev.arg()
        } else {
            0.0
        };
        unwrapped_phase_deg[1] = acc_rad * (180.0 / PI);
        for (bin, slot) in unwrapped_phase_deg.iter_mut().enumerate().skip(2) {
            let h_cur = complex_transfer_at_bin(bin);
            if h_cur.norm() >= coherent_floor && h_prev.norm() >= coherent_floor {
                let d_phi = (h_cur * h_prev.conj()).arg();
                acc_rad += d_phi;
            }
            *slot = acc_rad * (180.0 / PI);
            if h_cur.norm() >= coherent_floor {
                h_prev = h_cur;
            }
        }
    }

    let transfer_at_bin = |bin: usize| -> (f64, f64, f64) {
        let h = complex_transfer_at_bin(bin);
        let mag_db = linear_to_db(h.norm());
        let phase_deg = if bin > 0 && bin < unwrapped_phase_deg.len() {
            unwrapped_phase_deg[bin]
        } else {
            h.arg() * (180.0 / PI)
        };

        let b_lo = bin.saturating_sub(1);
        let b_hi = (bin + 1).min(x_spec.len() - 1);
        let group_delay_ms = if b_hi > b_lo && h.norm() >= coherent_floor {
            let h_lo = complex_transfer_at_bin(b_lo);
            let h_hi = complex_transfer_at_bin(b_hi);
            let d_phi = (h_hi * h_lo.conj()).arg();
            let d_omega = 2.0 * PI * ((b_hi - b_lo) as f64) * bin_hz;
            ((-d_phi / d_omega) * 1000.0).clamp(-50.0, 50.0)
        } else {
            0.0
        };

        (mag_db, phase_deg, group_delay_ms)
    };

    let transfer_at_freq = |f_hz: f64| -> (f64, f64, f64) {
        let f_bin = (f_hz / bin_hz).clamp(1.0, (x_spec.len() - 1) as f64);
        let b0 = (f_bin.floor() as usize).clamp(1, x_spec.len() - 1);
        let b1 = (b0 + 1).min(x_spec.len() - 1);
        let t = (f_bin - (b0 as f64)).clamp(0.0, 1.0);
        let (m0, p0, g0) = transfer_at_bin(b0);
        let (m1, p1, g1) = transfer_at_bin(b1);
        (m0 + t * (m1 - m0), p0 + t * (p1 - p0), g0 + t * (g1 - g0))
    };

    let first_active_bin = (1..x_spec.len())
        .find(|&b| x_spec[b].norm_sqr() >= max_x_sq * 1e-4)
        .unwrap_or(1);

    let mut points = Vec::with_capacity(probe_freqs.len());
    let mut max_gain_db = -400.0f64;
    let mut min_gain_db = 400.0f64;

    for &f in &probe_freqs {
        let (mag_db, phase_deg, group_delay_ms) = transfer_at_freq(f);
        max_gain_db = max_gain_db.max(mag_db);
        min_gain_db = min_gain_db.min(mag_db);
        points.push(BodePoint {
            freq_hz: f,
            magnitude_db: mag_db,
            phase_deg,
            group_delay_ms,
        });
    }

    let gain_1khz_db = transfer_at_freq(1000.0).0;
    let gain_100hz_db = transfer_at_freq(100.0).0;
    let gain_4khz_db = transfer_at_freq(4000.0_f64.min(sample_rate * 0.45)).0;
    let low_shelf_100hz_db = gain_100hz_db - gain_1khz_db;
    let high_shelf_4khz_db = gain_4khz_db - gain_1khz_db;

    let dc_gain_db = if !x_spec.is_empty() && x_spec[0].norm_sqr() >= max_x_sq * 1e-4 {
        transfer_at_bin(0).0
    } else {
        points
            .first()
            .map(|p| p.magnitude_db)
            .unwrap_or_else(|| transfer_at_bin(first_active_bin).0)
    };

    // Parabolic sub-bin peak detection in [80 Hz .. min(8000 Hz, sr*0.45)]
    let bin_lo_search = ((80.0 / bin_hz).ceil() as usize).max(first_active_bin);
    let bin_hi_search = (((8000.0_f64.min(sample_rate * 0.45)) / bin_hz).floor() as usize)
        .min(x_spec.len().saturating_sub(2))
        .max(bin_lo_search);

    let mut peak_bin = bin_lo_search;
    let mut peak_gain_db = transfer_at_bin(peak_bin).0;
    for (b, c) in x_spec
        .iter()
        .enumerate()
        .take(bin_hi_search + 1)
        .skip(bin_lo_search)
    {
        if c.norm_sqr() < max_x_sq * 1e-6 {
            continue;
        }
        let m = transfer_at_bin(b).0;
        if m > peak_gain_db {
            peak_gain_db = m;
            peak_bin = b;
        }
    }
    let peak_freq_hz = if peak_bin > 1 && peak_bin + 1 < x_spec.len() {
        let ym1 = transfer_at_bin(peak_bin - 1).0;
        let y0 = peak_gain_db;
        let yp1 = transfer_at_bin(peak_bin + 1).0;
        let denom = ym1 - 2.0 * y0 + yp1;
        let delta = if denom.abs() > 1e-9 {
            (0.5 * (ym1 - yp1) / denom).clamp(-0.5, 0.5)
        } else {
            0.0
        };
        peak_gain_db = y0 - 0.25 * (ym1 - yp1) * delta;
        ((peak_bin as f64) + delta) * bin_hz
    } else {
        (peak_bin as f64) * bin_hz
    };

    let peak_prominence_db = (peak_gain_db - gain_100hz_db.max(gain_4khz_db)).max(0.0);

    // Search for -3.0103 dB crossings below & above peak_freq_hz (relative to peak_gain_db)
    let target_peak_m3 = peak_gain_db - 3.0103;
    let mut highpass_minus_3db_hz = None;
    for b in (first_active_bin + 1..=peak_bin).rev() {
        let m_hi = transfer_at_bin(b).0;
        let m_lo = transfer_at_bin(b - 1).0;
        if m_hi >= target_peak_m3 && m_lo <= target_peak_m3 {
            let frac = ((target_peak_m3 - m_lo) / (m_hi - m_lo).max(1e-9)).clamp(0.0, 1.0);
            highpass_minus_3db_hz = Some(((b - 1) as f64 + frac) * bin_hz);
            break;
        }
    }
    let mut lowpass_minus_3db_hz = None;
    for (b, c) in x_spec
        .iter()
        .enumerate()
        .take(x_spec.len().saturating_sub(1))
        .skip(peak_bin + 1)
    {
        if c.norm_sqr() < max_x_sq * 1e-6 {
            continue;
        }
        let m_lo = transfer_at_bin(b - 1).0;
        let m_hi = transfer_at_bin(b).0;
        if m_lo >= target_peak_m3 && m_hi <= target_peak_m3 {
            let frac = ((m_lo - target_peak_m3) / (m_lo - m_hi).max(1e-9)).clamp(0.0, 1.0);
            lowpass_minus_3db_hz = Some(((b - 1) as f64 + frac) * bin_hz);
            break;
        }
    }

    let (bandwidth_oct, estimated_q) = if peak_prominence_db >= 2.5 {
        if let (Some(f_lo), Some(f_hi)) = (highpass_minus_3db_hz, lowpass_minus_3db_hz) {
            if f_hi > f_lo && f_lo > 1.0 {
                let bw_oct = (f_hi / f_lo).log2();
                let q = peak_freq_hz / (f_hi - f_lo);
                (Some(bw_oct), Some(q))
            } else {
                (None, None)
            }
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    // Mid-scoop / notch detector in [200 Hz .. 4000 Hz] (e.g., Big Muff / FMV tone stack)
    let notch_lo_bin = ((200.0 / bin_hz).ceil() as usize).max(first_active_bin);
    let notch_hi_bin = (((4000.0_f64.min(sample_rate * 0.45)) / bin_hz).floor() as usize)
        .min(x_spec.len().saturating_sub(2))
        .max(notch_lo_bin);
    let mut notch_bin = notch_lo_bin;
    let mut notch_min_db = transfer_at_bin(notch_bin).0;
    for (b, c) in x_spec
        .iter()
        .enumerate()
        .take(notch_hi_bin + 1)
        .skip(notch_lo_bin)
    {
        if c.norm_sqr() < max_x_sq * 1e-6 {
            continue;
        }
        let m = transfer_at_bin(b).0;
        if m < notch_min_db {
            notch_min_db = m;
            notch_bin = b;
        }
    }
    let notch_freq_interp = if notch_bin > 1 && notch_bin + 1 < x_spec.len() {
        let ym1 = transfer_at_bin(notch_bin - 1).0;
        let y0 = notch_min_db;
        let yp1 = transfer_at_bin(notch_bin + 1).0;
        let denom = ym1 - 2.0 * y0 + yp1;
        let delta = if denom.abs() > 1e-9 {
            (0.5 * (ym1 - yp1) / denom).clamp(-0.5, 0.5)
        } else {
            0.0
        };
        notch_min_db = y0 - 0.25 * (ym1 - yp1) * delta;
        ((notch_bin as f64) + delta) * bin_hz
    } else {
        (notch_bin as f64) * bin_hz
    };
    let max_in_range = |f_a: f64, f_b: f64| -> f64 {
        let ba = ((f_a / bin_hz).ceil() as usize).max(first_active_bin);
        let bb = ((f_b.min(sample_rate * 0.45) / bin_hz).floor() as usize)
            .min(x_spec.len().saturating_sub(1))
            .max(ba);
        (ba..=bb)
            .map(|b| transfer_at_bin(b).0)
            .fold(-400.0_f64, f64::max)
    };
    let flank_ref = 0.5 * (max_in_range(80.0, 250.0) + max_in_range(3000.0, 8000.0));
    let notch_depth = flank_ref - notch_min_db;
    let (notch_freq_hz, notch_depth_db) = if notch_depth >= 1.5 {
        (Some(notch_freq_interp), Some(notch_depth))
    } else {
        (None, None)
    };

    let cutoff_minus_3db_hz = lowpass_minus_3db_hz.or(highpass_minus_3db_hz);

    BodeReport {
        stimulus_dbfs,
        points,
        dc_gain_db,
        gain_1khz_db,
        cutoff_minus_3db_hz,
        highpass_minus_3db_hz,
        lowpass_minus_3db_hz,
        peak_freq_hz,
        peak_gain_db,
        peak_prominence_db,
        bandwidth_oct,
        estimated_q,
        notch_freq_hz,
        notch_depth_db,
        low_shelf_100hz_db,
        high_shelf_4khz_db,
        max_gain_db,
        min_gain_db,
    }
}

/// Extract transfer function H(f) = Y(f) / X(f) from input & output signals (e.g. Impulse or Sweep).
pub fn compute_bode_response(
    input_signal: &[f32],
    output_signal: &[f32],
    sample_rate: f64,
) -> BodeReport {
    let n = input_signal.len().min(output_signal.len()).max(64);
    let peak_in = input_signal[..n]
        .iter()
        .map(|&s| (s as f64).abs())
        .fold(0.0f64, f64::max);
    let stimulus_dbfs = linear_to_db(peak_in);

    let mut planner = RealFftPlanner::<f64>::new();
    let r2c = planner.plan_fft_forward(n);

    let mut x_buf: Vec<f64> = input_signal[..n].iter().map(|&v| v as f64).collect();
    let mut y_buf: Vec<f64> = output_signal[..n].iter().map(|&v| v as f64).collect();
    let mut x_spec = r2c.make_output_vec();
    let mut y_spec = r2c.make_output_vec();

    let _ = r2c.process(&mut x_buf, &mut x_spec);
    let _ = r2c.process(&mut y_buf, &mut y_spec);

    build_bode_report_from_spectra(&x_spec, &y_spec, n, sample_rate, stimulus_dbfs)
}

/// Measure transfer function using a Lead-In `LogSweep` + Farina Causal Deconvolution at `amp_dbfs`.
/// At `-40 dBFS`, resolves true linear frequency response above analog noise floors without triggering compression.
/// At `-6 dBFS`, holds compressors in steady-state GR while Farina causal windowing strips H2/H3 distortion.
pub fn measure_farina_bode_response<F>(
    sample_rate: f64,
    amp_dbfs: f64,
    reported_latency: Option<u32>,
    mut render_mono_fn: F,
) -> BodeReport
where
    F: FnMut(&[f32]) -> Vec<f32>,
{
    let amp = 10.0f64.powf(amp_dbfs / 20.0);
    let f1 = 15.0f64;
    let f2 = (sample_rate * 0.48).clamp(1000.0, 22000.0);

    let n_lead = 8192usize;
    let n_sweep = 65536usize;
    let n_tail = 57344usize;
    let n_fft = n_lead + n_sweep + n_tail; // 131072
    let lat = (reported_latency.unwrap_or(0) as usize).min(65536);

    let mut x_full = vec![0.0f32; n_fft];
    let lead_w = 2.0 * PI * f1 / sample_rate;
    let fade_in = 512usize;
    let phi_lead_end = lead_w * (n_lead as f64);

    for (i, slot) in x_full.iter_mut().enumerate().take(n_lead) {
        let win = if i < fade_in {
            0.5 * (1.0 - (PI * (i as f64) / (fade_in as f64)).cos())
        } else {
            1.0
        };
        *slot = (amp * win * (lead_w * (i as f64)).sin()) as f32;
    }

    let duration_sec = (n_sweep as f64) / sample_rate;
    let ratio = (f2 / f1).ln();
    let k = 2.0 * PI * f1 * duration_sec / ratio;
    let fade_out = 256usize;
    for i in 0..n_sweep {
        let t = (i as f64) / sample_rate;
        let phase = phi_lead_end + k * ((t / duration_sec * ratio).exp() - 1.0);
        let win = if i + fade_out >= n_sweep {
            let rem = n_sweep - 1 - i;
            0.5 * (1.0 - (PI * (rem as f64) / (fade_out as f64)).cos())
        } else {
            1.0
        };
        x_full[n_lead + i] = (amp * win * phase.sin()) as f32;
    }

    let mut stim_padded = x_full.clone();
    stim_padded.resize(n_fft + lat, 0.0);
    let y_raw = render_mono_fn(&stim_padded);

    // Subtract any steady-state DC offset observed in the quiet tail
    let tail_slice_start = (lat + n_lead + n_sweep + n_tail / 2).min(y_raw.len());
    let tail_slice_end = (lat + n_fft).min(y_raw.len());
    let dc_offset = if tail_slice_end > tail_slice_start + 64 {
        y_raw[tail_slice_start..tail_slice_end]
            .iter()
            .filter(|s| s.is_finite())
            .map(|&s| s as f64)
            .sum::<f64>()
            / ((tail_slice_end - tail_slice_start) as f64)
    } else {
        0.0
    };

    let mut x_buf: Vec<f64> = x_full.iter().map(|&s| s as f64).collect();
    let mut y_buf = vec![0.0f64; n_fft];
    for (i, slot) in y_buf.iter_mut().enumerate() {
        let idx = lat + i;
        if idx < y_raw.len() && y_raw[idx].is_finite() {
            *slot = (y_raw[idx] as f64) - dc_offset;
        }
    }

    let mut planner = RealFftPlanner::<f64>::new();
    let r2c = planner.plan_fft_forward(n_fft);
    let c2r = planner.plan_fft_inverse(n_fft);

    let mut x_spec = r2c.make_output_vec();
    let mut y_spec = r2c.make_output_vec();
    let _ = r2c.process(&mut x_buf, &mut x_spec);
    let _ = r2c.process(&mut y_buf, &mut y_spec);

    let max_x_sq = x_spec
        .iter()
        .map(|c| c.norm_sqr())
        .fold(1e-30_f64, f64::max);
    let reg_eps = max_x_sq * 1e-10;
    let bin_hz = sample_rate / (n_fft as f64);

    let mut h_spec = vec![Complex::new(0.0, 0.0); x_spec.len()];
    for (bin, (&x, &y)) in x_spec.iter().zip(y_spec.iter()).enumerate() {
        let f = (bin as f64) * bin_hz;
        if f >= 10.0 && f <= f2 * 1.03 {
            h_spec[bin] = (y * x.conj()) / (x.norm_sqr() + reg_eps);
        }
    }
    if !h_spec.is_empty() {
        h_spec[0].im = 0.0;
    }
    if h_spec.len() > 1 && n_fft.is_multiple_of(2) {
        if let Some(last) = h_spec.last_mut() {
            last.im = 0.0;
        }
    }

    let mut h_ir = c2r.make_output_vec();
    let _ = c2r.process(&mut h_spec, &mut h_ir);
    let inv_n = 1.0 / (n_fft as f64);
    for s in &mut h_ir {
        *s *= inv_n;
    }

    // Apply Farina causal trunk window: keep [0..32768] + up to 512 samples of pre-ringing at [n_fft-768..n_fft]
    // while zeroing negative-lag H2/H3 harmonic impulses.
    let causal_keep = 32768usize.min(n_fft / 2);
    let causal_fade = 1024usize;
    let pre_keep = 512usize;
    let pre_fade = 256usize;
    let pre_start = n_fft.saturating_sub(pre_keep + pre_fade);

    for (i, s) in h_ir.iter_mut().enumerate() {
        if i < causal_keep {
            if i + causal_fade >= causal_keep {
                let rem = causal_keep - 1 - i;
                let w = 0.5 * (1.0 - (PI * (rem as f64) / (causal_fade as f64)).cos());
                *s *= w;
            }
        } else if i >= pre_start {
            let off = i - pre_start;
            if off < pre_fade {
                let w = 0.5 * (1.0 - (PI * (off as f64) / (pre_fade as f64)).cos());
                *s *= w;
            }
        } else {
            *s = 0.0;
        }
    }

    let mut h_clean_spec = r2c.make_output_vec();
    let _ = r2c.process(&mut h_ir, &mut h_clean_spec);

    // Build synthetic unit-passband reference spectrum so transfer_at_bin reads h_clean_spec directly
    let unit_ref_spec: Vec<Complex<f64>> = (0..h_clean_spec.len())
        .map(|bin| {
            let f = (bin as f64) * bin_hz;
            if f >= 10.0 && f <= f2 * 1.03 {
                Complex::new(1.0, 0.0)
            } else {
                Complex::new(0.0, 0.0)
            }
        })
        .collect();

    build_bode_report_from_spectra(&unit_ref_spec, &h_clean_spec, n_fft, sample_rate, amp_dbfs)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThdSweepPoint {
    pub input_dbfs: f64,
    pub output_dbfs: f64,
    pub gain_db: f64,
    pub gr_db: f64,
    pub thd_percent: f64,
    pub thd_db: f64,
    pub even_thd_db: f64,
    pub odd_thd_db: f64,
    pub thdn_percent: f64,
    pub h2_dbc: f64,
    pub h3_dbc: f64,
    pub dc_offset_linear: f64,
    pub dc_offset_dbfs: f64,
    pub max_alias_spur_dbc: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThdSweepReport {
    pub sample_rate: f64,
    pub fundamental_freq_hz: f64,
    pub linear_gain_db: f64,
    pub thd_1pct_input_dbfs: Option<f64>,
    pub max_thd_percent: f64,
    pub points: Vec<ThdSweepPoint>,
}

/// Sweep sine drive level from `-48 dBFS` to `+18 dBFS` and measure `THD%`, `H2`, `H3`, `output_dbfs`, and `gr_db`.
pub fn analyze_thd_sweep<F>(
    sample_rate: f64,
    fundamental_hz: f64,
    step_db: f64,
    reported_latency: Option<u32>,
    mut render_mono_fn: F,
) -> ThdSweepReport
where
    F: FnMut(&[f32]) -> Vec<f32>,
{
    let step = step_db.clamp(1.0, 12.0);
    let mut levels = Vec::new();
    let mut lvl = -48.0f64;
    while lvl <= 18.0 + 1e-6 {
        levels.push((lvl * 1000.0).round() / 1000.0);
        lvl += step;
    }

    let lat = (reported_latency.unwrap_or(0) as usize).min(65536);
    let settle = 4096usize;
    let fft_len = 16384usize;
    let total_frames = lat + settle + fft_len;
    let w = 2.0 * PI * fundamental_hz / sample_rate;

    let mut raw_points = Vec::with_capacity(levels.len());
    for &in_db in &levels {
        let amp = 10.0f64.powf(in_db / 20.0);
        let stim: Vec<f32> = (0..total_frames)
            .map(|n| (amp * (w * (n as f64)).sin()) as f32)
            .collect();
        let out = render_mono_fn(&stim);
        let start = (lat + settle).min(out.len());
        let end = (start + fft_len).min(out.len());
        let steady = &out[start..end];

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
        let output_dbfs = linear_to_db(rms * std::f64::consts::SQRT_2);
        let gain_db = output_dbfs - in_db;
        let thdn = analyze_thdn(steady, sample_rate, fundamental_hz);
        let h2_dbc = thdn
            .harmonics
            .iter()
            .find(|h| h.order == 2)
            .map(|h| h.level_dbc)
            .unwrap_or(-140.0);
        let h3_dbc = thdn
            .harmonics
            .iter()
            .find(|h| h.order == 3)
            .map(|h| h.level_dbc)
            .unwrap_or(-140.0);

        let mean_dc = if !steady.is_empty() {
            steady
                .iter()
                .filter(|s| s.is_finite())
                .map(|&s| s as f64)
                .sum::<f64>()
                / (steady.len() as f64)
        } else {
            0.0
        };

        raw_points.push(ThdSweepPoint {
            input_dbfs: in_db,
            output_dbfs,
            gain_db,
            gr_db: 0.0,
            thd_percent: thdn.thd_percent,
            thd_db: thdn.thd_db,
            even_thd_db: thdn.even_thd_db,
            odd_thd_db: thdn.odd_thd_db,
            thdn_percent: thdn.thdn_percent,
            h2_dbc,
            h3_dbc,
            dc_offset_linear: mean_dc,
            dc_offset_dbfs: linear_to_db(mean_dc.abs()),
            max_alias_spur_dbc: thdn.max_alias_spur_dbc,
        });
    }

    let linear_gain_db = raw_points.first().map(|p| p.gain_db).unwrap_or(0.0);
    let mut max_thd_percent = 0.0f64;
    for pt in &mut raw_points {
        pt.gr_db = (linear_gain_db - pt.gain_db).max(0.0);
        max_thd_percent = max_thd_percent.max(pt.thd_percent);
    }

    let mut thd_1pct_input_dbfs = None;
    for w_pts in raw_points.windows(2) {
        if w_pts[0].thd_percent < 1.0 && w_pts[1].thd_percent >= 1.0 {
            let span = (w_pts[1].thd_percent - w_pts[0].thd_percent).max(1e-9);
            let t = ((1.0 - w_pts[0].thd_percent) / span).clamp(0.0, 1.0);
            thd_1pct_input_dbfs =
                Some(w_pts[0].input_dbfs + t * (w_pts[1].input_dbfs - w_pts[0].input_dbfs));
            break;
        }
    }

    ThdSweepReport {
        sample_rate,
        fundamental_freq_hz: fundamental_hz,
        linear_gain_db,
        thd_1pct_input_dbfs,
        max_thd_percent,
        points: raw_points,
    }
}

/// Compute a 31-band ISO 1/3-octave spectral envelope (`(freq_hz, magnitude_dbfs)`) from a steady-state
/// audio buffer (e.g. an instrument note sustain) by integrating band energy within `[f * 2^(-1/6), f * 2^(+1/6)]`.
pub fn compute_third_octave_envelope(samples: &[f32], sample_rate: f64) -> Vec<(f64, f64)> {
    let n = samples.len().max(64);
    let win = make_window(WindowType::BlackmanHarris, n);
    let coherent_gain: f64 = win.iter().sum::<f64>() / (n as f64);

    let mut planner = RealFftPlanner::<f64>::new();
    let r2c = planner.plan_fft_forward(n);
    let mut input: Vec<f64> = samples
        .iter()
        .zip(win.iter())
        .map(|(&s, &w)| (s as f64) * w)
        .collect();
    let mut spec = r2c.make_output_vec();
    let _ = r2c.process(&mut input, &mut spec);

    let norm = 2.0 / ((n as f64) * coherent_gain.max(1e-12));
    let bin_hz = sample_rate / (n as f64);
    let half_band_ratio = 2.0f64.powf(1.0 / 6.0);

    let probe_freqs: &[f64] = &[
        20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0,
        500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0,
        6300.0, 8000.0, 10000.0, 12500.0, 16000.0, 20000.0,
    ];

    let mut out = Vec::with_capacity(probe_freqs.len());
    for &f in probe_freqs {
        if f >= sample_rate * 0.48 {
            continue;
        }
        let f_lo = f / half_band_ratio;
        let f_hi = f * half_band_ratio;
        let b_lo = ((f_lo / bin_hz).floor() as usize).clamp(1, spec.len() - 1);
        let b_hi = ((f_hi / bin_hz).ceil() as usize).clamp(b_lo, spec.len() - 1);
        let mut peak_mag = 0.0f64;
        for c in &spec[b_lo..=b_hi] {
            let m = c.norm() * norm;
            if m > peak_mag {
                peak_mag = m;
            }
        }
        out.push((f, linear_to_db(peak_mag).clamp(-140.0, 40.0)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_farina_bode_amp_dbfs_and_thd_sweep() {
        let sr = 48000.0;
        let process_nl = |stim: &[f32]| -> Vec<f32> {
            let mut env = 0.0f64;
            stim.iter()
                .map(|&x| {
                    let xf = x as f64;
                    env = 0.999 * env + 0.001 * xf.abs();
                    let db = linear_to_db(env * std::f64::consts::SQRT_2);
                    let gr = if db > -20.0 { 0.5 * (db + 20.0) } else { 0.0 };
                    let g = 10.0f64.powf(-gr / 20.0);
                    let sat = xf * g + 0.06 * (xf * xf) - 0.08 * (xf * xf * xf);
                    sat as f32
                })
                .collect()
        };

        let bode_lin = measure_farina_bode_response(sr, -40.0, Some(0), process_nl);
        assert!(
            bode_lin.gain_1khz_db.abs() < 0.2,
            "Expected linear Bode ~ 0.0 dB at -40 dBFS, got {}",
            bode_lin.gain_1khz_db
        );

        let bode_hot = measure_farina_bode_response(sr, -6.0, Some(0), process_nl);
        assert!(
            bode_hot.gain_1khz_db < -2.0,
            "Expected compressed Bode < -2 dB at -6 dBFS, got {}",
            bode_hot.gain_1khz_db
        );

        let sweep = analyze_thd_sweep(sr, 1000.0, 6.0, Some(0), process_nl);
        assert!(sweep.points.len() >= 10);
        let first_thd = sweep.points.first().map(|p| p.thd_percent).unwrap_or(100.0);
        let last_thd = sweep.points.last().map(|p| p.thd_percent).unwrap_or(0.0);
        assert!(
            first_thd < 0.2,
            "Expected clean THD at -48 dBFS, got {first_thd}"
        );
        assert!(
            last_thd > 5.0,
            "Expected high THD at +18 dBFS, got {last_thd}"
        );
    }
}
