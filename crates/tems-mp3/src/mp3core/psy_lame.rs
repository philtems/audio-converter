// SPDX-License-Identifier: LGPL-2.0-or-later
//! LAME 4.1 Layer III psychoacoustic model, ported to Rust.
//!
//! This module is a faithful port of the informative psychoacoustic model used
//! by LAME 4.1 (`libmp3lame/psymodel.c`, `fft.c`, `fft_pvt.h`, and the ATH /
//! scalefactor-band helpers in `util.c`, `quantize_pvt.c` and `tables.c`).
//! LAME is Copyright (c) 1999-2012 the LAME Project authors and is distributed
//! under the GNU Library General Public License, version 2 or later; this port
//! is distributed under the same terms (LGPL-2.0-or-later).
//!
//! The port keeps LAME's `FLOAT` arithmetic in `f32` and its transform layout
//! (a fast Hartley transform stored half real / half imaginary) so the model's
//! thresholds and perceptual entropy can be checked against a compiled LAME
//! reference.  The main entry point is [`LamePsy::analyze_granule`], which
//! mirrors `L3psycho_anal_vbr()` including its one-granule result delay.

#![allow(clippy::too_many_arguments)]

use crate::mp3core::frame::MpegVersion;
use crate::mp3core::psy::XminThresholds;
use crate::mp3core::requantize::{long_band_starts, short_band_starts};
use crate::mp3core::scalefactors::{LONG_SFB, SHORT_SFB, SHORT_WINDOWS};

/// Long-block FFT size.
pub const BLKSIZE: usize = 1024;
/// Number of non-redundant long-block power-spectrum lines.
pub const HBLKSIZE: usize = BLKSIZE / 2 + 1;
/// Short-block FFT size.
pub const BLKSIZE_S: usize = 256;
/// Number of non-redundant short-block power-spectrum lines.
pub const HBLKSIZE_S: usize = BLKSIZE_S / 2 + 1;
/// Samples per granule and channel.
pub const SAMPLES_PER_GRANULE: usize = 576;
/// Input samples of history/delay before a granule-centre FFT begins.
pub const FFTOFFSET: usize = 224 + 48;
/// Centered 1024-point FFT window pre-roll before a granule's first sample.
pub const FFT_PRE_ROLL: usize = FFTOFFSET - 48;
/// Long scalefactor bands (including the sfb21 extension band).
pub const SBMAX_L: usize = 22;
/// Short scalefactor bands (including the extra partition band).
pub const SBMAX_S: usize = 13;
/// Psychologically coded long bands used by the default 44.1/48 kHz path.
pub const SBPSY_L: usize = 21;
/// Psychologically coded short bands.
pub const SBPSY_S: usize = 12;
/// Maximum number of critical-band partitions.
pub const CBANDS: usize = 64;
/// `max(SBMAX_l, SBMAX_s)`.
const MAX_SB: usize = 22;

/// `NORM_TYPE` in LAME (`encoder.h`).
pub const NORM_TYPE: i32 = 0;
/// `START_TYPE` in LAME.
pub const START_TYPE: i32 = 1;
/// `SHORT_TYPE` in LAME.
pub const SHORT_TYPE: i32 = 2;
/// `STOP_TYPE` in LAME.
pub const STOP_TYPE: i32 = 3;

const NS_PREECHO_ATT0: f32 = 0.8;
const NS_PREECHO_ATT1: f32 = 0.6;
const NS_PREECHO_ATT2: f32 = 0.3;
const NS_MSFIX: f32 = 3.5;
const DELBARK: f32 = 0.34;
const RPELEV: f32 = 2.0;
const RPELEV2: f32 = 16.0;
const TEMPORALMASK_SUSTAIN_SEC: f64 = 0.01;
const VO_SCALE: f32 = 1.0 / (14752.0 * 14752.0) / (BLKSIZE as f32 / 2.0);
const NSATHSCALE: f32 = 100.0;

/// Empirical offset (dB) applied to the LAME `calc_xmin` threshold levels
/// before they drive this crate's outer loop. The LAME model itself is
/// untouched; this translates its quantization-noise allowance to the
/// `xfsf` operating point of the crate's outer loop and quantizer.
pub const DEFAULT_LAME_XMIN_OFFSET_DB: f64 = 20.0;

const SQRT2: f32 = std::f32::consts::SQRT_2;
const LOG10: f64 = std::f64::consts::LN_10;

/// LAME's `ma_max_i1` (precomputed `pow(10, (I1LIMIT + 1)/16)`).
const MA_MAX_I1: f32 = 3.651_741_272_548_377;
/// LAME's `ma_max_i2`.
const MA_MAX_I2: f32 = 31.622_776_601_683_793;
/// Short-block pre-echo spread constants.
const LN_TO_LOG10: f64 = LOG10 / 10.0;

/// LAME's tonality-dependent masking table.
const TAB: [f32; 9] = [
    1.0, 0.794_33, 0.630_96, 0.630_96, 0.630_96, 0.630_96, 0.630_96, 0.251_19, 0.117_49,
];
/// LAME's `tab_mask_add_delta`.
const MASK_ADD_DELTA: [i32; 9] = [2, 2, 2, 1, 1, 1, 0, 0, -1];
/// LAME's `table2` (non-linear mask addition gains).
const TABLE2: [f32; 10] = [
    1.333_52 * 1.333_52,
    1.358_79 * 1.358_79,
    1.384_54 * 1.384_54,
    1.394_97 * 1.394_97,
    1.405_48 * 1.405_48,
    1.353_7 * 1.353_7,
    1.303_82 * 1.303_82,
    1.223_21 * 1.223_21,
    1.147_58 * 1.147_58,
    1.0,
];

const FHT_COSTAB: [f32; 8] = [
    9.238_795_325_112_867e-1,
    3.826_834_323_650_898e-1,
    9.951_847_266_721_969e-1,
    9.801_714_032_956_06e-2,
    9.996_988_186_962_042e-1,
    2.454_122_852_291_229e-2,
    9.999_811_752_826_011e-1,
    6.135_884_649_154_475e-3,
];

const RV_TBL: [u8; 128] = [
    0x00, 0x80, 0x40, 0xc0, 0x20, 0xa0, 0x60, 0xe0, 0x10, 0x90, 0x50, 0xd0, 0x30, 0xb0, 0x70, 0xf0,
    0x08, 0x88, 0x48, 0xc8, 0x28, 0xa8, 0x68, 0xe8, 0x18, 0x98, 0x58, 0xd8, 0x38, 0xb8, 0x78, 0xf8,
    0x04, 0x84, 0x44, 0xc4, 0x24, 0xa4, 0x64, 0xe4, 0x14, 0x94, 0x54, 0xd4, 0x34, 0xb4, 0x74, 0xf4,
    0x0c, 0x8c, 0x4c, 0xcc, 0x2c, 0xac, 0x6c, 0xec, 0x1c, 0x9c, 0x5c, 0xdc, 0x3c, 0xbc, 0x7c, 0xfc,
    0x02, 0x82, 0x42, 0xc2, 0x22, 0xa2, 0x62, 0xe2, 0x12, 0x92, 0x52, 0xd2, 0x32, 0xb2, 0x72, 0xf2,
    0x0a, 0x8a, 0x4a, 0xca, 0x2a, 0xaa, 0x6a, 0xea, 0x1a, 0x9a, 0x5a, 0xda, 0x3a, 0xba, 0x7a, 0xfa,
    0x06, 0x86, 0x46, 0xc6, 0x26, 0xa6, 0x66, 0xe6, 0x16, 0x96, 0x56, 0xd6, 0x36, 0xb6, 0x76, 0xf6,
    0x0e, 0x8e, 0x4e, 0xce, 0x2e, 0xae, 0x6e, 0xee, 0x1e, 0x9e, 0x5e, 0xde, 0x3e, 0xbe, 0x7e, 0xfe,
];

/// Bitstream channel mode subset used by the psychoacoustic model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LameChannelMode {
    /// Single channel.
    Mono,
    /// Independent stereo (including dual-channel).
    Stereo,
    /// Joint stereo: the model additionally analyses Mid/Side channels.
    JointStereo,
}

/// LAME short-block policy (`short_blocks`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LameShortBlocks {
    /// The model may use short blocks, even different types for L/R.
    Allowed,
    /// The model may use short blocks, but both channels agree.
    Coupled,
    /// Long blocks only.
    Dispensed,
    /// Short blocks only.
    Forced,
}

/// Per-band energies and thresholds in LAME's `III_psy_xmin` layout.
#[derive(Debug, Clone, Copy)]
pub struct IiiPsyXmin {
    /// Long-block bands (0..`SBMAX_L`).
    pub l: [f32; SBMAX_L],
    /// Short-block bands per window (`[sfb][window]`).
    pub s: [[f32; 3]; SBMAX_S],
}

impl Default for IiiPsyXmin {
    fn default() -> Self {
        Self {
            l: [0.0; SBMAX_L],
            s: [[0.0; 3]; SBMAX_S],
        }
    }
}

/// LAME's `III_psy_ratio`: thresholds and energies per scalefactor band.
#[derive(Debug, Clone, Copy, Default)]
pub struct IiiPsyRatio {
    /// Masking threshold per band (LAME's `thm`).
    pub thm: IiiPsyXmin,
    /// Band energy (LAME's `en`).
    pub en: IiiPsyXmin,
}

/// Result of one `L3psycho_anal_vbr` call (one granule).
#[derive(Debug, Clone)]
pub struct L3PsyAnalResult {
    /// Per output channel (L/R) masking ratio, delayed by one granule.
    pub masking_ratio: [IiiPsyRatio; 2],
    /// Per output channel Mid/Side masking ratio (joint stereo only).
    pub masking_ms_ratio: [IiiPsyRatio; 2],
    /// Perceptual entropy for L/R channels.
    pub pe: [f32; 2],
    /// Perceptual entropy for Mid/Side channels.
    pub pe_ms: [f32; 2],
    /// Per analysed channel granule energy (`[tot_ener]`).
    pub energy: [f32; 4],
    /// Settled block type for each output channel.
    pub blocktype_d: [i32; 2],
}

impl Default for L3PsyAnalResult {
    fn default() -> Self {
        Self {
            masking_ratio: [IiiPsyRatio::default(); 2],
            masking_ms_ratio: [IiiPsyRatio::default(); 2],
            pe: [0.0; 2],
            pe_ms: [0.0; 2],
            energy: [0.0; 4],
            blocktype_d: [NORM_TYPE; 2],
        }
    }
}

/// LAME psychoacoustic model parameters.
#[derive(Debug, Clone)]
pub struct LamePsyParams {
    /// Output/sample rate in Hz.
    pub sample_rate_hz: u32,
    /// Number of output channels (1 or 2).
    pub channels_out: usize,
    /// Channel mode used by the model.
    pub mode: LameChannelMode,
    /// Granules per frame (2 for MPEG-1, 1 for LSF/MPEG-2.5).
    pub mode_gr: usize,
    /// Short-block policy.
    pub short_blocks: LameShortBlocks,
    /// ATH formula selector (`cfg->ATHtype`; LAME default 4).
    pub ath_type: i32,
    /// ATH high-frequency tail parameter (`cfg->ATHcurve`; LAME default 4).
    pub ath_curve: f32,
    /// ATH fixed point (`cfg->ATHfixpoint`; 0 for default CBR).
    pub ath_fixpoint: f32,
    /// ATH offset in dB (`cfg->ATH_offset_db`; -3 for the 128 kb/s preset).
    pub ath_offset_db: f32,
    /// Whether the automatic ATH adjustment is enabled (`athaa_type != 0`).
    pub ath_auto_adjust: bool,
    /// `athaa_sensitivity` in dB (0 by default).
    pub athaa_sensitivity_db: f32,
    /// Whether temporal masking is applied to short thresholds.
    pub use_temporal_masking_effect: bool,
    /// Mid/side threshold correction (`cfg->msfix`).
    pub msfix: f32,
    /// Long/short masking adjustment in dB (`maskingadjust`, default 0).
    pub mask_adjust: f32,
    /// Short masking adjustment (`maskingadjust_short`, default 0).
    pub mask_adjust_short: f32,
    /// Minimum masking low-frequency floor parameter (`cfg->minval`, default 2).
    pub minval: f32,
    /// VBR quality index controlling LAME's `sk` masking-lower schedule (4).
    pub vbr_q: i32,
    /// Attack threshold for L/R/M channels (default 6.4).
    pub attack_threshold_lr: f32,
    /// Attack threshold for the side channel (default 140).
    pub attack_threshold_side: f32,
    /// Band-energy adjustment factors (from LAME's `exp_nspsytune`); all 0 by default.
    pub adjust_bass_db: f32,
    /// Mid-frequency adjustment.
    pub adjust_alto_db: f32,
    /// High-frequency adjustment.
    pub adjust_treble_db: f32,
    /// Top-band adjustment.
    pub adjust_sfb21_db: f32,
    /// Whether to run the short-block analysis even for long blocks
    /// (`force_short_block_calc`, LAME's experimentalZ).
    pub force_short_block_calc: bool,
    /// `exp_nspsytune & 2` safe-joint-stereo flag.
    pub use_safe_joint_stereo: bool,
}

impl LamePsyParams {
    /// Default LAME 4.1 parameters for a given rate, channel count and mode.
    ///
    /// The perceptual tuning values match LAME's default CBR/ABR 128 kb/s
    /// configuration (`ATHtype=4`, `ATHcurve=4`, `ATH_offset_db=-3`,
    /// `attack threshold 6.4/140`, `msfix=1.95`, `minval=2`, `VBR_q=4`).
    #[must_use]
    pub fn new(sample_rate_hz: u32, channels_out: usize, mode: LameChannelMode) -> Self {
        let mode_gr = if sample_rate_hz >= 32_000 { 2 } else { 1 };
        let short_blocks = match mode {
            LameChannelMode::Mono => LameShortBlocks::Allowed,
            _ => LameShortBlocks::Coupled,
        };
        Self {
            sample_rate_hz,
            channels_out,
            mode,
            mode_gr,
            short_blocks,
            ath_type: 4,
            ath_curve: 4.0,
            ath_fixpoint: 0.0,
            ath_offset_db: -3.0,
            ath_auto_adjust: true,
            athaa_sensitivity_db: 0.0,
            use_temporal_masking_effect: true,
            msfix: 1.95,
            mask_adjust: 0.0,
            mask_adjust_short: 0.0,
            minval: 2.0,
            vbr_q: 4,
            attack_threshold_lr: 6.4,
            attack_threshold_side: 140.0,
            adjust_bass_db: 0.0,
            adjust_alto_db: 0.0,
            adjust_treble_db: 0.0,
            adjust_sfb21_db: 0.0,
            force_short_block_calc: false,
            use_safe_joint_stereo: false,
        }
    }
}

// ---------------------------------------------------------------------------
// Small math helpers
// ---------------------------------------------------------------------------

#[inline]
fn min_f(a: f32, b: f32) -> f32 {
    if a < b { a } else { b }
}

#[inline]
fn max_f(a: f32, b: f32) -> f32 {
    if a > b { a } else { b }
}

/// LAME's Zwicker Bark-scale approximation (`freq2bark`).
fn freq2bark(freq: f32) -> f32 {
    let mut f = freq;
    if f < 0.0 {
        f = 0.0;
    }
    f *= 0.001;
    (13.0 * (0.76 * f).atan() + 3.5 * (f * f / (7.5 * 7.5)).atan()) as f32
}

/// LAME's spreading function (`s3_func`), normalised to preserve flat energy.
fn s3_func(bark: f32) -> f32 {
    let mut tempx = bark;
    if tempx >= 0.0 {
        tempx *= 3.0;
    } else {
        tempx *= 1.5;
    }
    let x = if (0.5..=2.5).contains(&tempx) {
        let temp = tempx - 0.5;
        8.0 * (temp * temp - 2.0 * temp)
    } else {
        0.0
    };
    tempx += 0.474;
    let tempy = 15.811_389 + 7.5 * tempx - 17.5 * (1.0 + tempx * tempx).sqrt();
    if tempy <= -60.0 {
        return 0.0;
    }
    let mut v = ((x + tempy) as f64 * LN_TO_LOG10).exp();
    v /= 0.660_919_3;
    v as f32
}

/// LAME's stereo demasking weight (`stereo_demask`).
fn stereo_demask(f: f64) -> f32 {
    let mut arg = freq2bark(f as f32) as f64;
    arg = min_f(arg as f32, 15.5) as f64 / 15.5;
    (10.0_f64).powf(1.25 * (1.0 - (std::f64::consts::PI * arg).cos()) - 2.5) as f32
}

/// Painter & Spanias / Bouvigne ATH formula (LAME's `ATHformula_GB`).
fn ath_formula_gb(f_in: f32, value: f32, f_min: f32, f_max: f32) -> f32 {
    let mut f = f_in;
    if f < -0.3 {
        f = 3410.0;
    }
    f /= 1000.0;
    f = max_f(f_min, min_f(f_max, f));
    let f64v = f as f64;
    let value64 = value as f64;
    let ath = 3.640 * f64v.powf(-0.8) - 6.800 * (-0.6 * (f64v - 3.4).powi(2)).exp()
        + 6.000 * (-0.15 * (f64v - 8.7).powi(2)).exp()
        + (0.6 + 0.04 * value64) * 0.001 * f64v.powi(4);
    ath as f32
}

/// LAME's configured ATH formula (`ATHformula`).
fn ath_formula(params: &LamePsyParams, freq: f32) -> f32 {
    match params.ath_type {
        0 => ath_formula_gb(freq, 9.0, 0.1, 24.0),
        1 => ath_formula_gb(freq, -1.0, 0.1, 24.0),
        2 => ath_formula_gb(freq, 0.0, 0.1, 24.0),
        3 => ath_formula_gb(freq, 1.0, 0.1, 24.0) + 6.0,
        4 => ath_formula_gb(freq, params.ath_curve, 0.1, 24.0),
        5 => ath_formula_gb(freq, params.ath_curve, 3.41, 16.1),
        _ => ath_formula_gb(freq, 0.0, 0.1, 24.0),
    }
}

/// LAME's `snr_between` (piecewise-linear SNR normalisation in dB).
fn snr_between(bval: f32, snr_a: f32, snr_b: f32, bvl_a: f32, bvl_b: f32) -> f64 {
    let mut snr = snr_a as f64;
    if bval >= bvl_a {
        snr = snr_b as f64 * (bval - bvl_a) as f64 / (bvl_b - bvl_a) as f64
            + snr_a as f64 * (bvl_b - bval) as f64 / (bvl_b - bvl_a) as f64;
    }
    snr
}

/// LAME's `mask_add_delta`.
fn mask_add_delta(i: usize) -> i32 {
    MASK_ADD_DELTA[i.min(MASK_ADD_DELTA.len() - 1)]
}

/// LAME's non-linear simultaneous-masking addition (Shibata).
fn vbrpsy_mask_add(m1: f32, m2: f32, b: i32, delta: i32) -> f32 {
    let mut m1 = m1;
    let mut m2 = m2;
    if m1 < 0.0 {
        m1 = 0.0;
    }
    if m2 < 0.0 {
        m2 = 0.0;
    }
    if m1 <= 0.0 {
        return m2;
    }
    if m2 <= 0.0 {
        return m1;
    }
    let ratio = if m2 > m1 { m2 / m1 } else { m1 / m2 };
    if b.abs() <= delta {
        if ratio >= MA_MAX_I1 {
            return m1 + m2;
        }
        let i = ((ratio.log10() * 16.0) as i32).clamp(0, TABLE2.len() as i32 - 1) as usize;
        return (m1 + m2) * TABLE2[i];
    }
    if ratio < MA_MAX_I2 {
        return m1 + m2;
    }
    if m1 < m2 {
        m1 = m2;
    }
    m1
}

/// LAME's `NS_INTERP` geometric interpolation.
fn ns_interp(x: f32, y: f32, r: f32) -> f32 {
    if r >= 1.0 {
        return x;
    }
    if r <= 0.0 {
        return y;
    }
    if y > 0.0 {
        return (x / y).powf(r) * y;
    }
    0.0
}

// ---------------------------------------------------------------------------
// Fast Hartley transform and LAME's windowed FFT front-end
// ---------------------------------------------------------------------------

#[inline]
fn butterfly4(x: &mut [f32], base: usize, a: f32, b: f32, c: f32, d: f32) {
    let f1 = a - b;
    let f0 = a + b;
    let f3 = c - d;
    let f2 = c + d;
    x[base] = f0 + f2;
    x[base + 2] = f0 - f2;
    x[base + 1] = f1 + f3;
    x[base + 3] = f1 - f3;
}

/// LAME's `fht()`: fast Hartley transform of `2 * n_half` points in place.
fn fht(fz: &mut [f32], n_half: usize) {
    let n = n_half << 1;
    let tri = &FHT_COSTAB;
    let mut tri_off = 0usize;
    let mut k4: usize = 4;
    let mut pass = 0usize;

    loop {
        let kx = k4 >> 1;
        let k1 = k4;
        let k2 = k4 << 1;
        let k3 = k2 + k1;
        k4 = k2 << 1;

        // fht_pass_head
        {
            let mut head = 0usize;
            while head < n {
                let g = head + kx;
                let f0_0 = fz[head] + fz[head + k1];
                let f1_0 = fz[head] - fz[head + k1];
                let f2_0 = fz[head + k2] + fz[head + k3];
                let f3_0 = fz[head + k2] - fz[head + k3];
                fz[head + k2] = f0_0 - f2_0;
                fz[head] = f0_0 + f2_0;
                fz[head + k3] = f1_0 - f3_0;
                fz[head + k1] = f1_0 + f3_0;

                let f0_1 = fz[g] + fz[g + k1];
                let f1_1 = fz[g] - fz[g + k1];
                let f3_1 = SQRT2 * fz[g + k3];
                let f2_1 = SQRT2 * fz[g + k2];
                fz[g + k2] = f0_1 - f2_1;
                fz[g] = f0_1 + f2_1;
                fz[g + k3] = f1_1 - f3_1;
                fz[g + k1] = f1_1 + f3_1;

                head += k4;
            }
        }

        let mut c1 = tri[tri_off];
        let mut s1 = tri[tri_off + 1];
        for i in 1..kx {
            let c2 = 1.0 - (2.0 * s1) * s1;
            let s2 = (2.0 * s1) * c1;
            let mut fi = i;
            let mut gi = k1 - i;
            while fi < n {
                let b = s2 * fz[fi + k1] - c2 * fz[gi + k1];
                let a = c2 * fz[fi + k1] + s2 * fz[gi + k1];
                let f1 = fz[fi] - a;
                let f0 = fz[fi] + a;
                let g1 = fz[gi] - b;
                let g0 = fz[gi] + b;

                let b2 = s2 * fz[fi + k3] - c2 * fz[gi + k3];
                let a2 = c2 * fz[fi + k3] + s2 * fz[gi + k3];
                let f3 = fz[fi + k2] - a2;
                let f2 = fz[fi + k2] + a2;
                let g3 = fz[gi + k2] - b2;
                let g2 = fz[gi + k2] + b2;

                let b3 = s1 * f2 - c1 * g3;
                let a3 = c1 * f2 + s1 * g3;
                fz[fi + k2] = f0 - a3;
                fz[fi] = f0 + a3;
                fz[gi + k3] = g1 - b3;
                fz[gi + k1] = g1 + b3;

                let b4 = c1 * g2 - s1 * f3;
                let a4 = s1 * g2 + c1 * f3;
                fz[gi + k2] = g0 - a4;
                fz[gi] = g0 + a4;
                fz[fi + k3] = f1 - b4;
                fz[fi + k1] = f1 + b4;

                fi += k4;
                gi += k4;
            }
            let c2_prev = c1;
            c1 = c2_prev * tri[tri_off] - s1 * tri[tri_off + 1];
            s1 = c2_prev * tri[tri_off + 1] + s1 * tri[tri_off];
        }
        tri_off += 2;
        pass += 1;
        if k4 >= n {
            break;
        }
        debug_assert!(pass <= 8);
    }
}

/// LAME's long-block windowed FFT (`fft_long`).
fn fft_long(w: &[f32; BLKSIZE], x: &mut [f32; BLKSIZE], s: &[f32]) {
    let mut x_off = BLKSIZE / 2;
    for jj in (0..(BLKSIZE / 8)).rev() {
        let i = RV_TBL[jj] as usize;
        x_off -= 4;
        butterfly4(
            x,
            x_off,
            w[i] * s[i],
            w[i + 0x200] * s[i + 0x200],
            w[i + 0x100] * s[i + 0x100],
            w[i + 0x300] * s[i + 0x300],
        );
        butterfly4(
            x,
            x_off + BLKSIZE / 2,
            w[i + 0x001] * s[i + 0x001],
            w[i + 0x201] * s[i + 0x201],
            w[i + 0x101] * s[i + 0x101],
            w[i + 0x301] * s[i + 0x301],
        );
    }
    fht(x, BLKSIZE / 2);
}

/// LAME's short-block windowed FFT (`fft_short`), three 256-point transforms.
fn fft_short(w: &[f32; BLKSIZE_S / 2], x_real: &mut [[f32; BLKSIZE_S]; 3], s: &[f32]) {
    for b in 0..3 {
        let k = (SAMPLES_PER_GRANULE / 3) * (b + 1);
        let sb = &s[k..];
        let mut x_off = BLKSIZE_S / 2;
        for j in (0..(BLKSIZE_S / 8)).rev() {
            let i = RV_TBL[j << 2] as usize;
            x_off -= 4;
            butterfly4(
                &mut x_real[b],
                x_off,
                w[i] * sb[i],
                w[0x7f - i] * sb[i + 0x80],
                w[i + 0x40] * sb[i + 0x40],
                w[0x3f - i] * sb[i + 0xc0],
            );
            butterfly4(
                &mut x_real[b],
                x_off + BLKSIZE_S / 2,
                w[i + 0x01] * sb[i + 0x01],
                w[0x7e - i] * sb[i + 0x81],
                w[i + 0x41] * sb[i + 0x41],
                w[0x3e - i] * sb[i + 0xc1],
            );
        }
        fht(&mut x_real[b], BLKSIZE_S / 2);
    }
}

/// LAME's `power_spectrum()` over the FHT layout.
fn power_spectrum(w: &[f32], e: &mut [f32], n: usize) {
    e[0] = w[0] * w[0];
    for j in (0..=n / 2 - 1).rev() {
        let re = w[n / 2 - j];
        let im = w[n / 2 + j];
        e[n / 2 - j] = (re * re + im * im) * 0.5;
    }
}

// ---------------------------------------------------------------------------
// Constant tables (scalefactor bands, partition layout, ATH, history)
// ---------------------------------------------------------------------------

fn scalefac_band_for_rate(sample_rate_hz: u32) -> ([usize; SBMAX_L + 1], [usize; SBMAX_S + 1]) {
    let version = match sample_rate_hz {
        32_000 | 44_100 | 48_000 => MpegVersion::Mpeg1,
        16_000 | 22_050 | 24_000 => MpegVersion::Mpeg2,
        _ => MpegVersion::Mpeg25,
    };
    let long = long_band_starts(sample_rate_hz, version);
    let short = short_band_starts(sample_rate_hz, version);
    let mut l = [0usize; SBMAX_L + 1];
    let mut s = [0usize; SBMAX_S + 1];
    l[..SBMAX_L].copy_from_slice(long);
    l[SBMAX_L] = 576;
    s[..SBMAX_S].copy_from_slice(short);
    s[SBMAX_S] = 192;
    (l, s)
}

#[derive(Debug, Clone)]
struct PsyConstCb2Sb {
    masking_lower: [f32; CBANDS],
    minval: [f32; CBANDS],
    rnumlines: [f32; CBANDS],
    mld_cb: [f32; CBANDS],
    mld: [f32; MAX_SB],
    bo_weight: [f32; MAX_SB],
    numlines: [usize; CBANDS],
    /// Row-major spreading matrix `s3[maskee_partition][masker_partition]`.
    s3: Vec<Vec<f32>>,
    s3ind: [(usize, usize); CBANDS],
    bm: [usize; MAX_SB],
    bo: [usize; MAX_SB],
    npart: usize,
    n_sb: usize,
}

impl Default for PsyConstCb2Sb {
    fn default() -> Self {
        Self {
            masking_lower: [0.0; CBANDS],
            minval: [0.0; CBANDS],
            rnumlines: [0.0; CBANDS],
            mld_cb: [0.0; CBANDS],
            mld: [0.0; MAX_SB],
            bo_weight: [0.0; MAX_SB],
            numlines: [0; CBANDS],
            s3: Vec::new(),
            s3ind: [(0, 0); CBANDS],
            bm: [0; MAX_SB],
            bo: [0; MAX_SB],
            npart: 0,
            n_sb: 0,
        }
    }
}

#[derive(Debug, Clone)]
struct PsyConst {
    window: [f32; BLKSIZE],
    window_s: [f32; BLKSIZE_S / 2],
    l: PsyConstCb2Sb,
    s: PsyConstCb2Sb,
    l_to_s: PsyConstCb2Sb,
    attack_threshold: [f32; 4],
    decay: f32,
    force_short_block_calc: bool,
    scalefac_band_l: [usize; SBMAX_L + 1],
    scalefac_band_s: [usize; SBMAX_S + 1],
}

#[derive(Debug, Clone)]
struct PsyStateVar {
    nb_l1: [[f32; CBANDS]; 4],
    nb_l2: [[f32; CBANDS]; 4],
    nb_s1: [[f32; CBANDS]; 4],
    nb_s2: [[f32; CBANDS]; 4],
    thm: [IiiPsyXmin; 4],
    en: [IiiPsyXmin; 4],
    loudness_sq_save: [f32; 2],
    tot_ener: [f32; 4],
    last_en_subshort: [[f32; 9]; 4],
    last_attacks: [i32; 4],
    blocktype_old: [i32; 2],
}

#[derive(Debug, Clone)]
struct AthState {
    adjust_factor: f32,
    adjust_limit: f32,
    floor: f32,
    l: [f32; SBMAX_L],
    s: [f32; SBMAX_S],
    psfb21: [f32; 6],
    psfb12: [f32; 6],
    cb_l: [f32; CBANDS],
    cb_s: [f32; CBANDS],
    eql_w: [f32; BLKSIZE / 2],
    use_adjust: bool,
    aa_sensitivity_p: f32,
}

/// Partition layout / initialisation helpers.
fn init_numline(
    gd: &mut PsyConstCb2Sb,
    sfreq: f32,
    fft_size: usize,
    mdct_size: usize,
    sbmax: usize,
    scalepos: &[usize],
) {
    let mut b_frq = [0.0f32; CBANDS + 1];
    let mdct_freq_frac = sfreq as f64 / (2.0 * mdct_size as f64);
    let deltafreq = fft_size as f64 / (2.0 * mdct_size as f64);
    let mut partition = [0usize; HBLKSIZE];
    let sfreq_bin = sfreq / fft_size as f32;
    let mut j = 0usize;
    let mut ni = 0usize;
    let mut i = 0usize;
    while i < CBANDS {
        let bark1 = freq2bark(sfreq_bin * j as f32);
        b_frq[i] = sfreq_bin * j as f32;
        let mut j2 = j;
        while j2 <= fft_size / 2 && freq2bark(sfreq_bin * j2 as f32) - bark1 < DELBARK {
            j2 += 1;
        }
        let nl = j2 - j;
        gd.numlines[i] = nl;
        gd.rnumlines[i] = if nl > 0 { 1.0 / nl as f32 } else { 0.0 };
        ni = i + 1;
        while j < j2 {
            if j < HBLKSIZE {
                partition[j] = i;
            }
            j += 1;
        }
        if j > fft_size / 2 {
            j = fft_size / 2;
            i += 1;
            break;
        }
        i += 1;
    }
    let _ = i;
    b_frq[ni] = sfreq_bin * j as f32;
    gd.n_sb = sbmax;
    gd.npart = ni;

    // Stereo demasking weights per partition.
    {
        let mut jj = 0usize;
        for (i, &nl) in gd.numlines.iter().take(gd.npart).enumerate() {
            let freq = sfreq_bin * (jj as f32 + nl as f32 / 2.0);
            gd.mld_cb[i] = stereo_demask(freq as f64);
            jj += nl;
        }
        for i in gd.npart..CBANDS {
            gd.mld_cb[i] = 1.0;
        }
    }

    for sfb in 0..sbmax {
        let start = scalepos[sfb];
        let end = scalepos[sfb + 1];
        let i1 = (0.5 + deltafreq * (start as f64 - 0.5)).floor().max(0.0) as usize;
        let mut i2 = (0.5 + deltafreq * (end as f64 - 0.5)).floor();
        if i2 < 0.0 {
            i2 = 0.0;
        }
        let mut i2 = i2 as usize;
        if i2 > fft_size / 2 {
            i2 = fft_size / 2;
        }
        let i1 = i1.min(HBLKSIZE - 1);
        let i2 = i2.min(HBLKSIZE - 1);
        let bo = partition[i2];
        gd.bm[sfb] = (partition[i1] + partition[i2]) / 2;
        gd.bo[sfb] = bo;

        let f_tmp = mdct_freq_frac * end as f64;
        let lo = b_frq[bo] as f64;
        let hi = b_frq[(bo + 1).min(CBANDS)] as f64;
        let mut bo_w = if hi > lo {
            (f_tmp - lo) / (hi - lo)
        } else {
            0.0
        };
        if bo_w < 0.0 {
            bo_w = 0.0;
        } else if bo_w > 1.0 {
            bo_w = 1.0;
        }
        gd.bo_weight[sfb] = bo_w as f32;
        gd.mld[sfb] = stereo_demask(mdct_freq_frac * start as f64);
    }
}

fn compute_bark_values(
    gd: &PsyConstCb2Sb,
    sfreq: f32,
    fft_size: usize,
    bval: &mut [f32; CBANDS],
    bval_width: &mut [f32; CBANDS],
) {
    let sfreq_bin = sfreq / fft_size as f32;
    let mut j = 0usize;
    for k in 0..gd.npart {
        let w = gd.numlines[k];
        let bark1 = freq2bark(sfreq_bin * j as f32);
        let bark2 = freq2bark(sfreq_bin * (j + w - 1) as f32);
        bval[k] = 0.5 * (bark1 + bark2);
        let bark1 = freq2bark(sfreq_bin * (j as f32 - 0.5));
        let bark2 = freq2bark(sfreq_bin * ((j + w) as f32 - 0.5));
        bval_width[k] = bark2 - bark1;
        j += w;
    }
    for k in gd.npart..CBANDS {
        bval[k] = 0.0;
        bval_width[k] = 0.0;
    }
}

fn init_s3_values(
    gd: &mut PsyConstCb2Sb,
    bval: &[f32; CBANDS],
    bval_width: &[f32; CBANDS],
    norm: &[f32; CBANDS],
) {
    let npart = gd.npart;
    let mut s3 = vec![vec![0.0f32; CBANDS]; CBANDS];
    for i in 0..npart {
        for j in 0..npart {
            s3[i][j] = s3_func(bval[i] - bval[j]) * bval_width[j] * norm[i];
        }
    }
    for i in 0..npart {
        let mut j0 = 0usize;
        while j0 < npart && !(s3[i][j0] > 0.0) {
            j0 += 1;
        }
        let mut j1 = npart - 1;
        while j1 > 0 && !(s3[i][j1] > 0.0) {
            j1 -= 1;
        }
        gd.s3ind[i] = (j0, j1);
    }
    gd.s3 = s3;
}

fn partition_ath(
    params: &LamePsyParams,
    sfreq: f32,
    blksize: usize,
    first: usize,
    numlines: usize,
) -> f32 {
    let mut x = f32::MAX;
    for k in 0..numlines {
        let freq = sfreq * (first + k) as f32 / (1000.0 * blksize as f32);
        let level_db = ath_formula(params, freq * 1000.0) - 20.0;
        let mut level = (10.0f64.powf(0.1 * level_db as f64)) as f32;
        level *= numlines as f32;
        if x > level {
            x = level;
        }
    }
    x
}

fn init_psy_history(psv: &mut PsyStateVar) {
    psv.blocktype_old[0] = NORM_TYPE;
    psv.blocktype_old[1] = NORM_TYPE;
    for i in 0..4 {
        for j in 0..CBANDS {
            psv.nb_l1[i][j] = 1e20;
            psv.nb_l2[i][j] = 1e20;
            psv.nb_s1[i][j] = 1.0;
            psv.nb_s2[i][j] = 1.0;
        }
        for sb in 0..SBMAX_L {
            psv.en[i].l[sb] = 1e20;
            psv.thm[i].l[sb] = 1e20;
        }
        for j in 0..3 {
            for sb in 0..SBMAX_S {
                psv.en[i].s[sb][j] = 1e20;
                psv.thm[i].s[sb][j] = 1e20;
            }
        }
        psv.last_attacks[i] = 0;
        for j in 0..9 {
            psv.last_en_subshort[i][j] = 10.0;
        }
    }
    psv.loudness_sq_save[0] = 0.0;
    psv.loudness_sq_save[1] = 0.0;
}

fn ath_adjust(a: f32, x: f32, ath_floor: f32, ath_fixpoint: f32) -> f32 {
    // LAME quantize_pvt.c athAdjust()
    const O: f32 = 90.308_733_62;
    let p = if ath_fixpoint < 1.0 {
        94.824_448_63
    } else {
        ath_fixpoint
    };
    let mut u = (x as f64).log10() as f32 * 10.0;
    let v = a * a;
    let mut w = 0.0f32;
    u -= ath_floor;
    if v > 1e-20 {
        w = 1.0 + (v as f64).log10() as f32 * (10.0 / O);
    }
    if w < 0.0 {
        w = 0.0;
    }
    u *= w;
    u += ath_floor + O - p;
    10.0f32.powf(0.1 * u)
}

fn ath_mdct(params: &LamePsyParams, f: f32) -> f32 {
    let mut ath = ath_formula(params, f);
    if params.ath_fixpoint > 0.0 {
        ath -= params.ath_fixpoint;
    } else {
        ath -= NSATHSCALE;
    }
    ath += params.ath_offset_db;
    (10.0f64.powf(ath as f64 * 0.1)) as f32
}

fn ath_band_min(
    params: &LamePsyParams,
    start: usize,
    end: usize,
    samp_freq: f32,
    half_block: usize,
) -> f32 {
    let mut ath = f32::MAX;
    for i in start..end {
        let freq = i as f32 * samp_freq / (2.0 * half_block as f32);
        let a = ath_mdct(params, freq);
        if a < ath {
            ath = a;
        }
    }
    ath
}

fn compute_ath(ath: &mut AthState, cfg: &PsyConst, params: &LamePsyParams) {
    let samp_freq = params.sample_rate_hz as f32;
    // Long scalefactor bands.
    for sfb in 0..SBMAX_L {
        let start = cfg.scalefac_band_l[sfb];
        let end = cfg.scalefac_band_l[sfb + 1];
        ath.l[sfb] = ath_band_min(params, start, end, samp_freq, SAMPLES_PER_GRANULE);
    }
    // Short scalefactor bands (the final unit multiplies by band width).
    for sfb in 0..SBMAX_S {
        let start = cfg.scalefac_band_s[sfb];
        let end = cfg.scalefac_band_s[sfb + 1];
        ath.s[sfb] = ath_band_min(params, start, end, samp_freq, 192);
        ath.s[sfb] *= (cfg.scalefac_band_s[sfb + 1] - cfg.scalefac_band_s[sfb]) as f32;
    }
    // Partitioned bands above the normal long/short bands.
    // LAME builds psfb21/psfb12 from the scalefactor band edges; keep the
    // values for completeness (not used by Layer III's calc_xmin path).
    ath.psfb21 = [0.0; 6];
    ath.psfb12 = [0.0; 6];
    ath.floor = 10.0 * ath_mdct(params, -1.0).log10();
}

fn long_fact_table(params: &LamePsyParams) -> [f32; SBMAX_L] {
    const PAYLOAD_LONG: [f32; 4] = [-0.5, -0.25, -0.025, 0.5];
    let mut out = [1.0f32; SBMAX_L];
    let groups: [(usize, usize, f32); 4] = [
        (0, 6, params.adjust_bass_db + PAYLOAD_LONG[0]),
        (7, 13, params.adjust_alto_db + PAYLOAD_LONG[1]),
        (14, 20, params.adjust_treble_db + PAYLOAD_LONG[2]),
        (21, 21, params.adjust_sfb21_db + PAYLOAD_LONG[3]),
    ];
    for (lo, hi, db) in groups {
        let adjust = (10.0f64.powf(db as f64 * 0.1)) as f32;
        for x in lo..=hi {
            out[x] = adjust;
        }
    }
    out
}

fn short_fact_table(params: &LamePsyParams) -> [f32; SBMAX_S] {
    const PAYLOAD_SHORT: [f32; 4] = [-2.0, -1.0, -0.05, 0.5];
    let mut out = [1.0f32; SBMAX_S];
    let groups: [(usize, usize, f32); 4] = [
        (0, 2, params.adjust_bass_db + PAYLOAD_SHORT[0]),
        (3, 6, params.adjust_alto_db + PAYLOAD_SHORT[1]),
        (7, 11, params.adjust_treble_db + PAYLOAD_SHORT[2]),
        (12, 12, params.adjust_sfb21_db + PAYLOAD_SHORT[3]),
    ];
    for (lo, hi, db) in groups {
        let adjust = (10.0f64.powf(db as f64 * 0.1)) as f32;
        for x in lo..=hi {
            out[x] = adjust;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Model state
// ---------------------------------------------------------------------------

/// LAME-compatible Layer III psychoacoustic model state.
#[derive(Debug, Clone)]
pub struct LamePsy {
    params: LamePsyParams,
    cfg: PsyConst,
    psv: PsyStateVar,
    ath: AthState,
    loudness_sq: [[f32; 2]; 2],
    longfact: [f32; SBMAX_L],
    shortfact: [f32; SBMAX_S],
    /// Masking-lower adjustment used by `bound_threshold`/PE; LAME default 1.
    masking_lower: f32,
}

impl LamePsy {
    /// Build a model for the given parameters.
    #[must_use]
    pub fn new(mut params: LamePsyParams) -> Self {
        let (scalefac_band_l, scalefac_band_s) = scalefac_band_for_rate(params.sample_rate_hz);
        let sfreq = params.sample_rate_hz as f32;

        let mut window = [0.0f32; BLKSIZE];
        for (i, slot) in window.iter_mut().enumerate() {
            let arg = (i as f64 + 0.5) / BLKSIZE as f64;
            *slot = (0.42 - 0.5 * (2.0 * std::f64::consts::PI * arg).cos()
                + 0.08 * (4.0 * std::f64::consts::PI * arg).cos()) as f32;
        }
        let mut window_s = [0.0f32; BLKSIZE_S / 2];
        for (i, slot) in window_s.iter_mut().enumerate() {
            let arg = (i as f64 + 0.5) / BLKSIZE_S as f64;
            *slot = (0.5 * (1.0 - (2.0 * std::f64::consts::PI * arg).cos())) as f32;
        }

        let mut l = PsyConstCb2Sb::default();
        let mut s = PsyConstCb2Sb::default();
        let mut bval = [0.0f32; CBANDS];
        let mut bval_width = [0.0f32; CBANDS];
        let mut norm = [0.0f32; CBANDS];

        init_numline(
            &mut l,
            sfreq,
            BLKSIZE,
            SAMPLES_PER_GRANULE,
            SBMAX_L,
            &scalefac_band_l,
        );
        compute_bark_values(&l, sfreq, BLKSIZE, &mut bval, &mut bval_width);
        // Long-block spreading normalisation: flat SNR from 13 to 24 Bark.
        for i in 0..l.npart {
            let snr = snr_between(bval[i], 0.0, 0.0, 13.0, 24.0);
            norm[i] = (10.0f64.powf(snr / 10.0)) as f32;
        }
        init_s3_values(&mut l, &bval, &bval_width, &norm);

        let minval_low = -params.minval;
        for i in 0..l.npart {
            let mut x = 20.0 * (bval[i] / 10.0 - 1.0);
            if x > 6.0 {
                x = 30.0;
            }
            if x < minval_low {
                x = minval_low;
            }
            if params.sample_rate_hz < 44_000 {
                x = 30.0;
            }
            x -= 8.0;
            l.minval[i] = (10.0f64.powf(x as f64 / 10.0) as f32) * l.numlines[i] as f32;
        }
        let mut cb_l = [0.0f32; CBANDS];
        {
            let mut j = 0usize;
            for i in 0..l.npart {
                cb_l[i] = partition_ath(&params, sfreq, BLKSIZE, j, l.numlines[i]);
                j += l.numlines[i];
            }
        }

        init_numline(&mut s, sfreq, BLKSIZE_S, 192, SBMAX_S, &scalefac_band_s);
        compute_bark_values(&s, sfreq, BLKSIZE_S, &mut bval, &mut bval_width);
        let mut cb_s = [0.0f32; CBANDS];
        let mut j = 0usize;
        for i in 0..s.npart {
            let snr = snr_between(bval[i], -8.25, -4.5, 13.0, 24.0);
            norm[i] = (10.0f64.powf(snr / 10.0)) as f32;
            cb_s[i] = partition_ath(&params, sfreq, BLKSIZE_S, j, s.numlines[i]);
            j += s.numlines[i];
            // Short-block minval.
            let xbv = 12.0f32;
            let mut x = 7.0 * (bval[i] / xbv - 1.0);
            if bval[i] > xbv {
                x *= 1.0 + (1.0 + x).ln() * 3.1;
            }
            if bval[i] < xbv {
                x *= 1.0 + (1.0 - x).ln() * 2.3;
            }
            if x > 6.0 {
                x = 30.0;
            }
            if x < minval_low {
                x = minval_low;
            }
            if params.sample_rate_hz < 44_000 {
                x = 30.0;
            }
            x -= 8.0;
            s.minval[i] = (10.0f64.powf(x as f64 / 10.0) as f32) * s.numlines[i] as f32;
        }
        init_s3_values(&mut s, &bval, &bval_width, &norm);

        // Temporal masking decay and msfix resolution.
        let decay = (-1.0 * LOG10
            / (TEMPORALMASK_SUSTAIN_SEC * params.sample_rate_hz as f64 / 192.0))
            .exp() as f32;

        let mut msfix = NS_MSFIX;
        if params.use_safe_joint_stereo {
            msfix = 1.0;
        }
        if params.msfix.abs() > 0.0 {
            msfix = params.msfix;
        }
        params.msfix = msfix;
        for b in 0..l.npart {
            if l.s3ind[b].1 > l.npart - 1 {
                l.s3ind[b].1 = l.npart - 1;
            }
        }
        for b in 0..s.npart {
            if s.s3ind[b].1 > s.npart - 1 {
                s.s3ind[b].1 = s.npart - 1;
            }
        }

        // l_to_s layout: same as long FFT layout but mapped onto short bands.
        let mut l_to_s = l.clone();
        init_numline(&mut l_to_s, sfreq, BLKSIZE, 192, SBMAX_S, &scalefac_band_s);
        l_to_s.s3 = Vec::new();

        let mut ath = AthState {
            adjust_factor: 0.01,
            adjust_limit: 1.0,
            floor: 0.0,
            l: [0.0; SBMAX_L],
            s: [0.0; SBMAX_S],
            psfb21: [0.0; 6],
            psfb12: [0.0; 6],
            cb_l,
            cb_s,
            eql_w: [0.0; BLKSIZE / 2],
            use_adjust: params.ath_auto_adjust,
            aa_sensitivity_p: (10.0f64.powf(-params.athaa_sensitivity_db as f64 / 10.0)) as f32,
        };

        // Equal-loudness weights (only when ATHtype != -1).
        if params.ath_type != -1 {
            let freq_inc = params.sample_rate_hz as f32 / BLKSIZE as f32;
            let mut freq = 0.0f32;
            let mut balance = 0.0f32;
            for slot in ath.eql_w.iter_mut() {
                freq += freq_inc;
                *slot = 1.0 / (10.0f64.powf(ath_formula(&params, freq) as f64 / 10.0) as f32);
                balance += *slot;
            }
            let inv = 1.0 / balance;
            for slot in ath.eql_w.iter_mut() {
                *slot *= inv;
            }
        }

        // Attack thresholds.
        let mut attack_threshold = [0.0f32; 4];
        let x = params.attack_threshold_lr;
        attack_threshold[0] = x;
        attack_threshold[1] = x;
        attack_threshold[2] = x;
        attack_threshold[3] = params.attack_threshold_side;

        // VBR_q masking-lower schedule.
        const SK: [f32; 11] = [
            -7.4, -7.4, -7.4, -9.5, -7.4, -6.1, -5.5, -4.7, -4.7, -4.7, -4.7,
        ];
        let q = params.vbr_q.clamp(0, 9) as usize;
        let sk_l = SK[q];
        let sk_s = SK[q];
        for b in 0..s.npart {
            let m = (s.npart - b) as f32 / s.npart as f32;
            s.masking_lower[b] = 10.0f32.powf(sk_s * m * 0.1);
        }
        for b in 0..l.npart {
            let m = (l.npart - b) as f32 / l.npart as f32;
            l.masking_lower[b] = 10.0f32.powf(sk_l * m * 0.1);
        }

        let cfg = PsyConst {
            window,
            window_s,
            l,
            s,
            l_to_s,
            attack_threshold,
            decay,
            force_short_block_calc: params.force_short_block_calc,
            scalefac_band_l,
            scalefac_band_s,
        };

        let mut psv = PsyStateVar {
            nb_l1: [[0.0; CBANDS]; 4],
            nb_l2: [[0.0; CBANDS]; 4],
            nb_s1: [[0.0; CBANDS]; 4],
            nb_s2: [[0.0; CBANDS]; 4],
            thm: [IiiPsyXmin::default(); 4],
            en: [IiiPsyXmin::default(); 4],
            loudness_sq_save: [0.0; 2],
            tot_ener: [0.0; 4],
            last_en_subshort: [[0.0; 9]; 4],
            last_attacks: [0; 4],
            blocktype_old: [0; 2],
        };
        init_psy_history(&mut psv);

        compute_ath(&mut ath, &cfg, &params);
        let longfact = long_fact_table(&params);
        let shortfact = short_fact_table(&params);

        Self {
            params,
            cfg,
            psv,
            ath,
            loudness_sq: [[0.0; 2]; 2],
            longfact,
            shortfact,
            masking_lower: 1.0,
        }
    }

    /// Access the active parameters.
    #[must_use]
    pub fn params(&self) -> &LamePsyParams {
        &self.params
    }

    /// LAME's `ATH->adjust_factor` (used by the ATH-adaptive quantizer step).
    #[must_use]
    pub fn ath_adjust_factor(&self) -> f32 {
        self.ath.adjust_factor
    }

    /// LAME's long-band absolute threshold values (`ATH->l`), in the model's
    /// energy units.
    #[must_use]
    pub fn ath_long(&self) -> &[f32; SBMAX_L] {
        &self.ath.l
    }

    /// LAME's short-band absolute threshold values (`ATH->s`).
    #[must_use]
    pub fn ath_short(&self) -> &[f32; SBMAX_S] {
        &self.ath.s
    }

    /// LAME's `adjust_ATH()`: update the adaptive ATH factor for the loudest
    /// granule of the frame just analysed.
    pub fn adjust_ath(&mut self) {
        if !self.ath.use_adjust {
            self.ath.adjust_factor = 1.0;
            return;
        }
        let mut max_pow = self.loudness_sq[0][0];
        let mut gr2_max = self.loudness_sq[1][0];
        if self.params.channels_out == 2 {
            max_pow += self.loudness_sq[0][1];
            gr2_max += self.loudness_sq[1][1];
        } else {
            max_pow += max_pow;
            gr2_max += gr2_max;
        }
        if self.params.mode_gr == 2 {
            max_pow = max_f(max_pow, gr2_max);
        }
        max_pow *= 0.5;
        max_pow *= self.ath.aa_sensitivity_p;
        if max_pow > 0.03125 {
            if self.ath.adjust_factor >= 1.0 {
                self.ath.adjust_factor = 1.0;
            } else if self.ath.adjust_factor < self.ath.adjust_limit {
                self.ath.adjust_factor = self.ath.adjust_limit;
            }
            self.ath.adjust_limit = 1.0;
        } else {
            let adj_lim_new = 31.98 * max_pow + 0.000625;
            if self.ath.adjust_factor >= adj_lim_new {
                self.ath.adjust_factor *= adj_lim_new * 0.075 + 0.925;
                if self.ath.adjust_factor < adj_lim_new {
                    self.ath.adjust_factor = adj_lim_new;
                }
            } else if self.ath.adjust_limit >= adj_lim_new {
                self.ath.adjust_factor = adj_lim_new;
            } else if self.ath.adjust_factor < self.ath.adjust_limit {
                self.ath.adjust_factor = self.ath.adjust_limit;
            }
            self.ath.adjust_limit = adj_lim_new;
        }
    }
}

// ---------------------------------------------------------------------------
// Partition-band math
// ---------------------------------------------------------------------------

fn convert_partition2scalefac(
    gd: &PsyConstCb2Sb,
    eb: &[f32],
    thr: &[f32],
    enn_out: &mut [f32],
    thm_out: &mut [f32],
) {
    let n = gd.n_sb;
    let npart = gd.npart;
    let mut enn = 0.0f32;
    let mut thmm = 0.0f32;
    let mut b = 0usize;
    let mut sb = 0usize;
    while sb < n {
        let bo_sb = gd.bo[sb];
        let b_lim = if bo_sb < npart { bo_sb } else { npart };
        while b < b_lim {
            enn += eb[b];
            thmm += thr[b];
            b += 1;
        }
        if b >= npart {
            enn_out[sb] = enn;
            thm_out[sb] = thmm;
            sb += 1;
            break;
        }
        let w_curr = gd.bo_weight[sb];
        let w_next = 1.0 - w_curr;
        enn += w_curr * eb[b];
        thmm += w_curr * thr[b];
        enn_out[sb] = enn;
        thm_out[sb] = thmm;
        enn = w_next * eb[b];
        thmm = w_next * thr[b];
        b += 1;
        sb += 1;
    }
    while sb < n {
        enn_out[sb] = 0.0;
        thm_out[sb] = 0.0;
        sb += 1;
    }
}

fn convert_partition2scalefac_s(
    gd: &PsyConstCb2Sb,
    eb: &[f32],
    thr: &[f32],
    chn: usize,
    sblock: usize,
    psv: &mut PsyStateVar,
) {
    let mut enn = [0.0f32; SBMAX_S];
    let mut thm = [0.0f32; SBMAX_S];
    convert_partition2scalefac(gd, eb, thr, &mut enn, &mut thm);
    for sb in 0..SBMAX_S {
        psv.en[chn].s[sb][sblock] = enn[sb];
        psv.thm[chn].s[sb][sblock] = thm[sb];
    }
}

fn convert_partition2scalefac_l(
    gd: &PsyConstCb2Sb,
    eb: &[f32],
    thr: &[f32],
    chn: usize,
    psv: &mut PsyStateVar,
) {
    let mut enn = [0.0f32; SBMAX_L];
    let mut thm = [0.0f32; SBMAX_L];
    convert_partition2scalefac(gd, eb, thr, &mut enn, &mut thm);
    for sb in 0..SBMAX_L {
        psv.en[chn].l[sb] = enn[sb];
        psv.thm[chn].l[sb] = thm[sb];
    }
}

fn convert_partition2scalefac_l_to_s(
    gd: &PsyConstCb2Sb,
    eb: &[f32],
    thr: &[f32],
    chn: usize,
    psv: &mut PsyStateVar,
) {
    let mut enn = [0.0f32; SBMAX_S];
    let mut thm = [0.0f32; SBMAX_S];
    convert_partition2scalefac(gd, eb, thr, &mut enn, &mut thm);
    for sb in 0..SBMAX_S {
        let tmp_enn = enn[sb];
        let tmp_thm = thm[sb] * (1.0 / 64.0);
        for sblock in 0..3 {
            psv.en[chn].s[sb][sblock] = tmp_enn;
            psv.thm[chn].s[sb][sblock] = tmp_thm;
        }
    }
}

fn calc_energy(
    gd: &PsyConstCb2Sb,
    fftenergy: &[f32],
    eb: &mut [f32; CBANDS],
    max: &mut [f32; CBANDS],
    avg: &mut [f32; CBANDS],
) {
    let mut j = 0usize;
    for b in 0..gd.npart {
        let mut ebb = 0.0f32;
        let mut m = 0.0f32;
        for _ in 0..gd.numlines[b] {
            let el = fftenergy[j];
            ebb += el;
            if m < el {
                m = el;
            }
            j += 1;
        }
        eb[b] = ebb;
        max[b] = m;
        avg[b] = ebb * gd.rnumlines[b];
    }
}

fn calc_mask_index(
    gd: &PsyConstCb2Sb,
    max: &[f32; CBANDS],
    avg: &[f32; CBANDS],
    mask_idx: &mut [u8; CBANDS],
) {
    let last_tab_entry = TAB.len() as i32 - 1;
    let npart = gd.npart;
    if npart == 0 {
        return;
    }
    // First partition.
    let mut a = avg[0] + avg[1];
    if a > 0.0 {
        let mut m = max[0];
        if m < max[1] {
            m = max[1];
        }
        let denom = (gd.numlines[0] + gd.numlines[1] - 1) as f32;
        a = 20.0 * (m * 2.0 - a) / (a * denom);
        let k = (a as i32).clamp(0, last_tab_entry) as u8;
        mask_idx[0] = k;
    } else {
        mask_idx[0] = 0;
    }
    // Middle partitions.
    for b in 1..npart - 1 {
        a = avg[b - 1] + avg[b] + avg[b + 1];
        if a > 0.0 {
            let mut m = max[b - 1];
            if m < max[b] {
                m = max[b];
            }
            if m < max[b + 1] {
                m = max[b + 1];
            }
            let denom = (gd.numlines[b - 1] + gd.numlines[b] + gd.numlines[b + 1] - 1) as f32;
            a = 20.0 * (m * 3.0 - a) / (a * denom);
            let k = (a as i32).clamp(0, last_tab_entry) as u8;
            mask_idx[b] = k;
        } else {
            mask_idx[b] = 0;
        }
    }
    // Last partition.
    let b = npart - 1;
    a = avg[b - 1] + avg[b];
    if a > 0.0 {
        let mut m = max[b - 1];
        if m < max[b] {
            m = max[b];
        }
        let denom = (gd.numlines[b - 1] + gd.numlines[b] - 1) as f32;
        a = 20.0 * (m * 2.0 - a) / (a * denom);
        let k = (a as i32).clamp(0, last_tab_entry) as u8;
        mask_idx[b] = k;
    } else {
        mask_idx[b] = 0;
    }
}

fn bound_threshold(
    mut thr: f32,
    max: f32,
    minval: f32,
    avg_mask: f32,
    masking_lower: f32,
    eb: f32,
) -> f32 {
    let mut x = max;
    x *= minval;
    x *= avg_mask;
    if thr > x {
        thr = x;
    }
    if masking_lower > 1.0 {
        thr *= masking_lower;
    }
    if thr > eb {
        thr = eb;
    }
    if masking_lower < 1.0 {
        thr *= masking_lower;
    }
    thr
}

fn compute_masking_s(
    gd: &PsyConstCb2Sb,
    fftenergy_s: &[f32],
    eb: &mut [f32; CBANDS],
    thr: &mut [f32; CBANDS],
    chn: usize,
    _sblock: usize,
    psv: &mut PsyStateVar,
    qnt_masking_lower: f32,
) {
    let mut max = [0.0f32; CBANDS];
    let mut avg = [0.0f32; CBANDS];
    let mut mask_idx_s = [0u8; CBANDS];
    calc_energy(gd, fftenergy_s, eb, &mut max, &mut avg);
    calc_mask_index(gd, &max, &avg, &mut mask_idx_s);
    for b in 0..gd.npart {
        let (kk0, last) = gd.s3ind[b];
        let mut kk = kk0;
        let delta = mask_add_delta(mask_idx_s[b] as usize);
        let mut dd = mask_idx_s[kk] as i32;
        let mut dd_n = 1i32;
        let mut ecb = gd.s3[b][kk] * eb[kk] * TAB[mask_idx_s[kk] as usize];
        kk += 1;
        while kk <= last {
            dd += mask_idx_s[kk] as i32;
            dd_n += 1;
            let x = gd.s3[b][kk] * eb[kk] * TAB[mask_idx_s[kk] as usize];
            ecb = vbrpsy_mask_add(ecb, x, kk as i32 - b as i32, delta);
            kk += 1;
        }
        dd = (1 + 2 * dd) / (2 * dd_n);
        let avg_mask = TAB[dd.clamp(0, TAB.len() as i32 - 1) as usize] * 0.5;
        ecb *= avg_mask;
        thr[b] = ecb;
        psv.nb_s2[chn][b] = psv.nb_s1[chn][b];
        psv.nb_s1[chn][b] = ecb;
        let masking_lower = gd.masking_lower[b] * qnt_masking_lower;
        thr[b] = bound_threshold(thr[b], max[b], gd.minval[b], avg_mask, masking_lower, eb[b]);
    }
    for b in gd.npart..CBANDS {
        eb[b] = 0.0;
        thr[b] = 0.0;
    }
}

fn compute_masking_l(
    gd: &PsyConstCb2Sb,
    fftenergy: &[f32],
    eb_l: &mut [f32; CBANDS],
    thr: &mut [f32; CBANDS],
    chn: usize,
    psv: &mut PsyStateVar,
    qnt_masking_lower: f32,
) {
    let mut max = [0.0f32; CBANDS];
    let mut avg = [0.0f32; CBANDS];
    let mut mask_idx_l = [0u8; CBANDS];
    calc_energy(gd, fftenergy, eb_l, &mut max, &mut avg);
    calc_mask_index(gd, &max, &avg, &mut mask_idx_l);
    for b in 0..gd.npart {
        let (kk0, last) = gd.s3ind[b];
        let mut kk = kk0;
        let delta = mask_add_delta(mask_idx_l[b] as usize);
        let mut dd = mask_idx_l[kk] as i32;
        let mut dd_n = 1i32;
        let mut ecb = gd.s3[b][kk] * eb_l[kk] * TAB[mask_idx_l[kk] as usize];
        kk += 1;
        while kk <= last {
            dd += mask_idx_l[kk] as i32;
            dd_n += 1;
            let x = gd.s3[b][kk] * eb_l[kk] * TAB[mask_idx_l[kk] as usize];
            ecb = vbrpsy_mask_add(ecb, x, kk as i32 - b as i32, delta);
            kk += 1;
        }
        dd = (1 + 2 * dd) / (2 * dd_n);
        let avg_mask = TAB[dd.clamp(0, TAB.len() as i32 - 1) as usize] * 0.5;
        ecb *= avg_mask;

        // Long-block pre-echo control.
        let old_bt = psv.blocktype_old[chn & 1];
        if old_bt == SHORT_TYPE {
            let ecb_limit = RPELEV * psv.nb_l1[chn][b];
            if ecb_limit > 0.0 {
                thr[b] = min_f(ecb, ecb_limit);
            } else {
                thr[b] = min_f(ecb, eb_l[b] * NS_PREECHO_ATT2);
            }
        } else {
            let mut ecb_limit_2 = RPELEV2 * psv.nb_l2[chn][b];
            let mut ecb_limit_1 = RPELEV * psv.nb_l1[chn][b];
            if ecb_limit_2 <= 0.0 {
                ecb_limit_2 = ecb;
            }
            if ecb_limit_1 <= 0.0 {
                ecb_limit_1 = ecb;
            }
            let ecb_limit = if old_bt == NORM_TYPE {
                min_f(ecb_limit_1, ecb_limit_2)
            } else {
                ecb_limit_1
            };
            thr[b] = min_f(ecb, ecb_limit);
        }
        psv.nb_l2[chn][b] = psv.nb_l1[chn][b];
        psv.nb_l1[chn][b] = ecb;
        let masking_lower = gd.masking_lower[b] * qnt_masking_lower;
        thr[b] = bound_threshold(
            thr[b],
            max[b],
            gd.minval[b],
            avg_mask,
            masking_lower,
            eb_l[b],
        );
    }
    for b in gd.npart..CBANDS {
        eb_l[b] = 0.0;
        thr[b] = 0.0;
    }
}

fn compute_ms_thresholds(
    eb: &[[f32; CBANDS]; 4],
    thr: &mut [[f32; CBANDS]; 4],
    cb_mld: &[f32; CBANDS],
    ath_cb: &[f32; CBANDS],
    athlower: f32,
    mut msfix: f32,
    n: usize,
) {
    let msfix2 = msfix * 2.0;
    for b in 0..n {
        let eb_m = eb[2][b];
        let eb_s = eb[3][b];
        let thm_l = thr[0][b];
        let thm_r = thr[1][b];
        let mut thm_m = thr[2][b];
        let mut thm_s = thr[3][b];
        let mut rmid;
        let mut rside;
        if thm_l <= 1.58 * thm_r && thm_r <= 1.58 * thm_l {
            let mld_m = cb_mld[b] * eb_s;
            let mld_s = cb_mld[b] * eb_m;
            let tmp_m = min_f(thm_s, mld_m);
            let tmp_s = min_f(thm_m, mld_s);
            rmid = max_f(thm_m, tmp_m);
            rside = max_f(thm_s, tmp_s);
        } else {
            rmid = thm_m;
            rside = thm_s;
        }
        if msfix > 0.0 {
            let ath = ath_cb[b] * athlower;
            let tmp_l = max_f(thm_l, ath);
            let tmp_r = max_f(thm_r, ath);
            let thm_lr = min_f(tmp_l, tmp_r);
            thm_m = max_f(rmid, ath);
            thm_s = max_f(rside, ath);
            let thm_ms = thm_m + thm_s;
            if thm_ms > 0.0 && thm_lr * msfix2 < thm_ms {
                let f = thm_lr * msfix2 / thm_ms;
                thm_m *= f;
                thm_s *= f;
            }
            rmid = min_f(thm_m, rmid);
            rside = min_f(thm_s, rside);
        }
        if rmid > eb_m {
            rmid = eb_m;
        }
        if rside > eb_s {
            rside = eb_s;
        }
        thr[2][b] = rmid;
        thr[3][b] = rside;
    }
    let _ = &mut msfix;
}

fn pecalc_s(mr: &IiiPsyRatio, masking_lower: f32) -> f32 {
    const REGCOEF_S: [f32; 12] = [
        11.8, 13.6, 17.2, 32.0, 46.5, 51.3, 57.5, 67.1, 71.5, 84.6, 97.6, 130.0,
    ];
    let mut pe_s = 1236.28f32 / 4.0;
    for sb in 0..SBMAX_S - 1 {
        for sblock in 0..3 {
            let thm = mr.thm.s[sb][sblock];
            if thm > 0.0 {
                let x = thm * masking_lower;
                let en = mr.en.s[sb][sblock];
                if en > x {
                    if en > x * 1e10 {
                        pe_s += REGCOEF_S[sb] * (10.0 * LOG10) as f32;
                    } else {
                        pe_s += REGCOEF_S[sb] * ((en / x) as f64).log10() as f32;
                    }
                }
            }
        }
    }
    pe_s
}

fn pecalc_l(mr: &IiiPsyRatio, masking_lower: f32) -> f32 {
    const REGCOEF_L: [f32; 21] = [
        6.8, 5.8, 5.8, 6.4, 6.5, 9.9, 12.1, 14.4, 15.0, 18.9, 21.6, 26.9, 34.2, 40.2, 46.8, 56.5,
        60.7, 73.9, 85.7, 93.4, 126.1,
    ];
    let mut pe_l = 1124.23f32 / 4.0;
    for sb in 0..SBMAX_L - 1 {
        let thm = mr.thm.l[sb];
        if thm > 0.0 {
            let x = thm * masking_lower;
            let en = mr.en.l[sb];
            if en > x {
                if en > x * 1e10 {
                    pe_l += REGCOEF_L[sb] * (10.0 * LOG10) as f32;
                } else {
                    pe_l += REGCOEF_L[sb] * ((en / x) as f64).log10() as f32;
                }
            }
        }
    }
    pe_l
}

fn vbrpsy_return_previous(
    psv: &PsyStateVar,
    n_chn_out: usize,
    n_chn_psy: usize,
    res: &mut L3PsyAnalResult,
) {
    for chn in 0..n_chn_out {
        res.masking_ratio[chn].en = psv.en[chn];
        res.masking_ratio[chn].thm = psv.thm[chn];
        if n_chn_psy > 2 {
            res.masking_ms_ratio[chn].en = psv.en[chn + 2];
            res.masking_ms_ratio[chn].thm = psv.thm[chn + 2];
        }
    }
    for chn in 0..n_chn_psy {
        res.energy[chn] = psv.tot_ener[chn];
    }
}

fn vbrpsy_attack_detection(
    params: &LamePsyParams,
    cfg: &PsyConst,
    psv: &mut PsyStateVar,
    buffer: [&[f32]; 2],
    res: &mut L3PsyAnalResult,
    sub_short_factor: &mut [[f32; 3]; 4],
    ns_attacks: &mut [[i32; 4]; 4],
    uselongblock: &mut [i32; 2],
) {
    let n_chn_out = params.channels_out;
    let n_chn_psy = if params.mode == LameChannelMode::JointStereo {
        4
    } else {
        n_chn_out
    };
    vbrpsy_return_previous(psv, n_chn_out, n_chn_psy, res);

    let mut ns_hpfsmpl = [[0.0f32; SAMPLES_PER_GRANULE]; 2];
    const FIRCOEF: [f32; 10] = [
        -8.651_63e-18 * 2.0,
        -0.008_515_86 * 2.0,
        -6.747_64e-18 * 2.0,
        0.020_903_6 * 2.0,
        -3.366_39e-17 * 2.0,
        -0.043_816_2 * 2.0,
        -1.541_75e-17 * 2.0,
        0.093_173_8 * 2.0,
        -5.522_12e-17 * 2.0,
        -0.313_819 * 2.0,
    ];
    for chn in 0..n_chn_out {
        let base = SAMPLES_PER_GRANULE - 350 - 21 + 192;
        let firbuf = &buffer[chn][base..];
        for i in 0..SAMPLES_PER_GRANULE {
            let mut sum1 = firbuf[i + 10];
            let mut sum2 = 0.0f32;
            let mut j = 0usize;
            while j < 9 {
                sum1 += FIRCOEF[j] * (firbuf[i + j] + firbuf[i + 21 - j]);
                sum2 += FIRCOEF[j + 1] * (firbuf[i + j + 1] + firbuf[i + 20 - j]);
                j += 2;
            }
            ns_hpfsmpl[chn][i] = sum1 + sum2;
        }
    }

    for chn in 0..n_chn_psy {
        if chn == 2 {
            for i in 0..SAMPLES_PER_GRANULE {
                let l = ns_hpfsmpl[0][i];
                let r = ns_hpfsmpl[1][i];
                ns_hpfsmpl[0][i] = l + r;
                ns_hpfsmpl[1][i] = l - r;
            }
        }
        let ch01 = chn & 1;
        let mut attack_intensity = [0.0f32; 12];
        let mut en_subshort = [0.0f32; 12];
        let mut en_short = [0.0f32; 4];
        let mut ns_uselongblock = 1i32;

        for i in 0..3 {
            en_subshort[i] = psv.last_en_subshort[chn][i + 6];
            attack_intensity[i] = en_subshort[i] / psv.last_en_subshort[chn][i + 4];
            en_short[0] += en_subshort[i];
        }
        let pf = &ns_hpfsmpl[ch01];
        let mut pos = 0usize;
        for i in 0..9 {
            let mut p = 1.0f32;
            let end = pos + SAMPLES_PER_GRANULE / 9;
            while pos < end {
                let v = pf[pos].abs();
                if p < v {
                    p = v;
                }
                pos += 1;
            }
            psv.last_en_subshort[chn][i] = p;
            en_subshort[i + 3] = p;
            en_short[1 + i / 3] += p;
            if p > en_subshort[i + 3 - 2] {
                p /= en_subshort[i + 3 - 2];
            } else if en_subshort[i + 3 - 2] > p * 10.0 {
                p = en_subshort[i + 3 - 2] / (p * 10.0);
            } else {
                p = 0.0;
            }
            attack_intensity[i + 3] = p;
        }

        for i in 0..3 {
            let enn = en_subshort[i * 3 + 3] + en_subshort[i * 3 + 4] + en_subshort[i * 3 + 5];
            let mut factor = 1.0f32;
            if en_subshort[i * 3 + 5] * 6.0 < enn {
                factor *= 0.5;
                if en_subshort[i * 3 + 4] * 6.0 < enn {
                    factor *= 0.5;
                }
            }
            sub_short_factor[chn][i] = factor;
        }

        let x = cfg.attack_threshold[chn];
        for i in 0..12 {
            if ns_attacks[chn][i / 3] == 0 && attack_intensity[i] > x {
                ns_attacks[chn][i / 3] = (i % 3) as i32 + 1;
            }
        }

        for i in 1..4 {
            let u = en_short[i - 1];
            let v = en_short[i];
            let m = max_f(u, v);
            if m < 40000.0 && u < 1.7 * v && v < 1.7 * u {
                if i == 1 && ns_attacks[chn][0] <= ns_attacks[chn][i] {
                    ns_attacks[chn][0] = 0;
                }
                ns_attacks[chn][i] = 0;
            }
        }

        if ns_attacks[chn][0] <= psv.last_attacks[chn] {
            ns_attacks[chn][0] = 0;
        }

        if psv.last_attacks[chn] == 3
            || ns_attacks[chn][0] + ns_attacks[chn][1] + ns_attacks[chn][2] + ns_attacks[chn][3]
                != 0
        {
            ns_uselongblock = 0;
            if ns_attacks[chn][1] != 0 && ns_attacks[chn][0] != 0 {
                ns_attacks[chn][1] = 0;
            }
            if ns_attacks[chn][2] != 0 && ns_attacks[chn][1] != 0 {
                ns_attacks[chn][2] = 0;
            }
            if ns_attacks[chn][3] != 0 && ns_attacks[chn][2] != 0 {
                ns_attacks[chn][3] = 0;
            }
        }

        if chn < 2 {
            uselongblock[chn] = ns_uselongblock;
        } else if ns_uselongblock == 0 {
            uselongblock[0] = 0;
            uselongblock[1] = 0;
        }
    }
}

fn skip_masking_s(gd: &PsyConstCb2Sb, psv: &mut PsyStateVar, chn: usize, sblock: usize) {
    if sblock == 0 {
        for b in 0..gd.npart {
            psv.nb_s2[chn][b] = psv.nb_s1[chn][b];
        }
    }
}

fn compute_block_type(params: &LamePsyParams, uselongblock: &mut [i32; 2]) {
    if params.short_blocks == LameShortBlocks::Coupled
        && !(uselongblock[0] != 0 && uselongblock[1] != 0)
    {
        uselongblock[0] = 0;
        uselongblock[1] = 0;
    }
    for chn in 0..params.channels_out {
        if params.short_blocks == LameShortBlocks::Dispensed {
            uselongblock[chn] = 1;
        }
        if params.short_blocks == LameShortBlocks::Forced {
            uselongblock[chn] = 0;
        }
    }
}

fn apply_block_type(
    psv: &mut PsyStateVar,
    nch: usize,
    uselongblock: &[i32; 2],
    blocktype_d: &mut [i32; 2],
) {
    for chn in 0..nch {
        let mut blocktype = NORM_TYPE;
        if uselongblock[chn] != 0 {
            if psv.blocktype_old[chn] == SHORT_TYPE {
                blocktype = STOP_TYPE;
            }
        } else {
            blocktype = SHORT_TYPE;
            if psv.blocktype_old[chn] == NORM_TYPE {
                psv.blocktype_old[chn] = START_TYPE;
            }
            if psv.blocktype_old[chn] == STOP_TYPE {
                psv.blocktype_old[chn] = SHORT_TYPE;
            }
        }
        blocktype_d[chn] = psv.blocktype_old[chn];
        psv.blocktype_old[chn] = blocktype;
    }
}

fn short_preecho(
    psv: &mut PsyStateVar,
    last_thm: &[IiiPsyXmin; 4],
    ns_attacks: &[[i32; 4]; 4],
    sub_short_factor: &[[f32; 3]; 4],
    n_chn_psy: usize,
) {
    let pcfact = 0.6f32;
    for chn in 0..n_chn_psy {
        for sb in 0..SBMAX_S {
            let mut new_thmm = [0.0f32; 3];
            for sblock in 0..3 {
                let mut thmm = psv.thm[chn].s[sb][sblock] * NS_PREECHO_ATT0;
                let mut t1 = thmm;
                let mut t2 = thmm;
                let mut prev_thm = if sblock > 0 {
                    new_thmm[sblock - 1]
                } else {
                    last_thm[chn].s[sb][2]
                };
                if ns_attacks[chn][sblock] >= 2 || ns_attacks[chn][sblock + 1] == 1 {
                    t1 = ns_interp(prev_thm, thmm, NS_PREECHO_ATT1 * pcfact);
                }
                thmm = min_f(t1, thmm);
                if ns_attacks[chn][sblock] == 1 {
                    t2 = ns_interp(prev_thm, thmm, NS_PREECHO_ATT2 * pcfact);
                } else if (sblock == 0 && psv.last_attacks[chn] == 3)
                    || (sblock > 0 && ns_attacks[chn][sblock - 1] == 3)
                {
                    prev_thm = match sblock {
                        0 => last_thm[chn].s[sb][1],
                        1 => last_thm[chn].s[sb][2],
                        _ => new_thmm[0],
                    };
                    t2 = ns_interp(prev_thm, thmm, NS_PREECHO_ATT2 * pcfact);
                }
                thmm = min_f(t2, thmm);
                thmm *= sub_short_factor[chn][sblock];
                new_thmm[sblock] = thmm;
            }
            for sblock in 0..3 {
                psv.thm[chn].s[sb][sblock] = new_thmm[sblock];
            }
        }
    }
}

fn psycho_loudness_approx(energy: &[f32], eql_w: &[f32; BLKSIZE / 2]) -> f32 {
    let mut loudness_power = 0.0f32;
    for i in 0..BLKSIZE / 2 {
        loudness_power += energy[i] * eql_w[i];
    }
    loudness_power * VO_SCALE
}

impl LamePsy {
    /// Run one `L3psycho_anal_vbr()` call for one granule.
    ///
    /// `buffer[chn]` must start at LAME's granule analysis pointer: the
    /// windowed FFT reads `buffer[chn][0..1024]`, i.e. the input is offset by
    /// [`FFTOFFSET`] before the granule-centre view (see the module docs).
    /// The result contains the previous granule's masking ratios (LAME's
    /// one-granule delay) and this call's block-type/PE outputs.
    ///
    /// For joint stereo the caller supplies the L/R frame buffers; channels
    /// 2 and 3 are the Mid and Side analyses derived internally.
    pub fn analyze_granule(&mut self, buffer: [&[f32]; 2], _gr_out: usize) -> L3PsyAnalResult {
        let n_chn_psy = if self.params.mode == LameChannelMode::JointStereo {
            4
        } else {
            self.params.channels_out
        };
        let mut res = L3PsyAnalResult::default();
        let last_thm = self.psv.thm;

        let mut sub_short_factor = [[0.0f32; 3]; 4];
        let mut ns_attacks = [[0i32; 4]; 4];
        let mut uselongblock = [1i32; 2];

        vbrpsy_attack_detection(
            &self.params,
            &self.cfg,
            &mut self.psv,
            buffer,
            &mut res,
            &mut sub_short_factor,
            &mut ns_attacks,
            &mut uselongblock,
        );
        compute_block_type(&self.params, &mut uselongblock);

        let mut eb = [[0.0f32; CBANDS]; 4];
        let mut thr = [[0.0f32; CBANDS]; 4];
        let mut wsamp_l = [[0.0f32; BLKSIZE]; 2];
        let mut wsamp_s = [[[0.0f32; BLKSIZE_S]; 3]; 2];

        let ath_factor = if self.params.msfix > 0.0 {
            (10.0f64.powf(self.params.ath_offset_db as f64 * 0.1)) as f32 * self.ath.adjust_factor
        } else {
            1.0
        };

        // Long block analysis (all channels).
        for chn in 0..n_chn_psy {
            let ch01 = chn & 1;
            let mut fftenergy = [0.0f32; HBLKSIZE];
            self.compute_fft_l(buffer, chn, &mut wsamp_l, &mut fftenergy);
            if chn < 2 {
                self.loudness_sq[_gr_out.min(1)][chn] = self.psv.loudness_sq_save[chn];
                self.psv.loudness_sq_save[chn] =
                    psycho_loudness_approx(&fftenergy, &self.ath.eql_w);
            }
            compute_masking_l(
                &self.cfg.l,
                &fftenergy,
                &mut eb[chn],
                &mut thr[chn],
                chn,
                &mut self.psv,
                self.masking_lower,
            );
            let _ = ch01;
        }
        if self.params.mode == LameChannelMode::JointStereo
            && uselongblock[0] + uselongblock[1] == 2
        {
            compute_ms_thresholds(
                &eb,
                &mut thr,
                &self.cfg.l.mld_cb,
                &self.ath.cb_l,
                ath_factor,
                self.params.msfix,
                self.cfg.l.npart,
            );
        }
        for chn in 0..n_chn_psy {
            convert_partition2scalefac_l(&self.cfg.l, &eb[chn], &thr[chn], chn, &mut self.psv);
            convert_partition2scalefac_l_to_s(
                &self.cfg.l_to_s,
                &eb[chn],
                &thr[chn],
                chn,
                &mut self.psv,
            );
        }

        // Short block analysis.
        let force_short_block_calc = self.cfg.force_short_block_calc;
        let mut fftenergy_s = [[0.0f32; HBLKSIZE_S]; 3];
        for sblock in 0..3 {
            for chn in 0..n_chn_psy {
                let ch01 = chn & 1;
                if uselongblock[ch01] != 0 && !force_short_block_calc {
                    skip_masking_s(&self.cfg.s, &mut self.psv, chn, sblock);
                } else {
                    self.compute_fft_s(buffer, chn, sblock, &mut wsamp_s, &mut fftenergy_s);
                    compute_masking_s(
                        &self.cfg.s,
                        &fftenergy_s[sblock],
                        &mut eb[chn],
                        &mut thr[chn],
                        chn,
                        sblock,
                        &mut self.psv,
                        self.masking_lower,
                    );
                }
            }
            if self.params.mode == LameChannelMode::JointStereo
                && uselongblock[0] + uselongblock[1] == 0
            {
                compute_ms_thresholds(
                    &eb,
                    &mut thr,
                    &self.cfg.s.mld_cb,
                    &self.ath.cb_s,
                    ath_factor,
                    self.params.msfix,
                    self.cfg.s.npart,
                );
            }
            for chn in 0..n_chn_psy {
                let ch01 = chn & 1;
                if uselongblock[ch01] == 0 || force_short_block_calc {
                    convert_partition2scalefac_s(
                        &self.cfg.s,
                        &eb[chn],
                        &thr[chn],
                        chn,
                        sblock,
                        &mut self.psv,
                    );
                }
            }
        }
        short_preecho(
            &mut self.psv,
            &last_thm,
            &ns_attacks,
            &sub_short_factor,
            n_chn_psy,
        );
        for chn in 0..n_chn_psy {
            self.psv.last_attacks[chn] = ns_attacks[chn][2];
        }

        apply_block_type(
            &mut self.psv,
            self.params.channels_out,
            &uselongblock,
            &mut res.blocktype_d,
        );

        // Perceptual entropy for this call's returned (delayed) masking.
        for chn in 0..n_chn_psy {
            if chn > 1 {
                let mut ty = NORM_TYPE;
                if res.blocktype_d[0] == SHORT_TYPE || res.blocktype_d[1] == SHORT_TYPE {
                    ty = SHORT_TYPE;
                }
                let mr = res.masking_ms_ratio[chn - 2];
                res.pe_ms[chn - 2] = if ty == SHORT_TYPE {
                    pecalc_s(&mr, self.masking_lower)
                } else {
                    pecalc_l(&mr, self.masking_lower)
                };
            } else {
                let ty = res.blocktype_d[chn];
                let mr = res.masking_ratio[chn];
                res.pe[chn] = if ty == SHORT_TYPE {
                    pecalc_s(&mr, self.masking_lower)
                } else {
                    pecalc_l(&mr, self.masking_lower)
                };
            }
        }
        res
    }

    /// Convenience: analyse one MPEG-1 two-granule frame the way LAME's
    /// `run_psymodel()` does.
    ///
    /// Each `inbuf` slice must start at LAME's frame input pointer (`mfbuf`
    /// with its encoder delay) and hold at least `1152 + 752 = 1904` samples;
    /// the two returned results are for granules 0 and 1.
    pub fn analyze_frame(&mut self, inbuf: [&[f32]; 2]) -> [L3PsyAnalResult; 2] {
        let mut out = [L3PsyAnalResult::default(), L3PsyAnalResult::default()];
        let gr_count = self.params.mode_gr.max(1).min(2);
        for gr in 0..gr_count {
            let base = SAMPLES_PER_GRANULE + gr * SAMPLES_PER_GRANULE - FFTOFFSET;
            let l = &inbuf[0][base..];
            let r_slice = inbuf[1];
            let r = &r_slice[base..];
            out[gr] = self.analyze_granule([l, r], gr);
        }
        out
    }

    fn compute_fft_l(
        &mut self,
        buffer: [&[f32]; 2],
        chn: usize,
        wsamp_l: &mut [[f32; BLKSIZE]; 2],
        fftenergy: &mut [f32; HBLKSIZE],
    ) {
        let ch01 = chn & 1;
        if chn < 2 {
            let _ = ch01;
            fft_long(&self.cfg.window, &mut wsamp_l[chn], buffer[chn]);
        } else if chn == 2 {
            let sqrt2_half = SQRT2 * 0.5;
            for j in (0..BLKSIZE).rev() {
                let lj = wsamp_l[0][j];
                let rj = wsamp_l[1][j];
                wsamp_l[0][j] = (lj + rj) * sqrt2_half;
                wsamp_l[1][j] = (lj - rj) * sqrt2_half;
            }
        }
        power_spectrum(&wsamp_l[ch01], fftenergy, BLKSIZE);
        let mut totalenergy = 0.0f32;
        for &e in fftenergy.iter().skip(11) {
            totalenergy += e;
        }
        self.psv.tot_ener[chn] = totalenergy;
    }

    fn compute_fft_s(
        &mut self,
        buffer: [&[f32]; 2],
        chn: usize,
        sblock: usize,
        wsamp_s: &mut [[[f32; BLKSIZE_S]; 3]; 2],
        fftenergy_s: &mut [[f32; HBLKSIZE_S]; 3],
    ) {
        let ch01 = chn & 1;
        if sblock == 0 && chn < 2 {
            fft_short(&self.cfg.window_s, &mut wsamp_s[chn], buffer[chn]);
        }
        if chn == 2 {
            let sqrt2_half = SQRT2 * 0.5;
            for j in (0..BLKSIZE_S).rev() {
                let lj = wsamp_s[0][sblock][j];
                let rj = wsamp_s[1][sblock][j];
                wsamp_s[0][sblock][j] = (lj + rj) * sqrt2_half;
                wsamp_s[1][sblock][j] = (lj - rj) * sqrt2_half;
            }
        }
        power_spectrum(&wsamp_s[ch01][sblock], &mut fftenergy_s[sblock], BLKSIZE_S);
    }
}

impl LamePsy {
    /// Convert the model's masking thresholds into `XminThresholds` in the
    /// encoder's outer-loop `xfsf` units using the actual MDCT spectrum.
    ///
    /// This mirrors LAME's `calc_xmin()` in `quantize_pvt.c`: each band's
    /// allowed per-line mean-squared distortion is derived from
    ///   * the absolute threshold of hearing (ATH), adapted by the model's
    ///     loudness-driven `adjust_factor` and LAME's `longfact`/`shortfact`,
    ///   * the energy truncation / peak-energy constraint (`rh2`/`rh3`), and
    ///   * the signal-dependent masking threshold `en0 * thm / en`.
    /// `xr` is in the encoder's native bitstream line order (reordered for
    /// short blocks). The resulting values are in the same squared-MDCT-line
    /// domain as the outer loop's `xfsf` metric.
    #[must_use]
    pub fn xmin_thresholds_for_spectrum(
        &self,
        ratio: &IiiPsyRatio,
        xr: &[f32; SAMPLES_PER_GRANULE],
        sample_rate_hz: u32,
        version: MpegVersion,
        offset_db: f64,
    ) -> XminThresholds {
        let offset_scale = 10.0_f64.powf(offset_db / 10.0);
        let ath_floor = self.ath.floor;
        let ath_fixpoint = self.params.ath_fixpoint;
        let adjust_factor = self.ath.adjust_factor;

        let long_starts = long_band_starts(sample_rate_hz, version);
        let mut long = [0.0f64; LONG_SFB];
        for (sfb, slot) in long.iter_mut().enumerate() {
            let lo = long_starts[sfb];
            let hi = long_starts[sfb + 1].min(SAMPLES_PER_GRANULE);
            if hi <= lo {
                continue;
            }
            let width = (hi - lo) as f64;
            let fact = self.longfact[sfb] as f64;
            // Absolute threshold of hearing in the model's energy domain,
            // translated to a per-line bound.
            let ath_total = f64::from(ath_adjust(
                adjust_factor,
                self.ath.l[sfb],
                ath_floor,
                ath_fixpoint,
            )) * fact;
            let rh1 = ath_total / width;
            let mut en0 = 0.0f64;
            let mut rh2 = f64::EPSILON;
            for &v in &xr[lo..hi] {
                let x = f64::from(v);
                let x2 = x * x;
                en0 += x2;
                rh2 += if x2 < rh1 { x2 } else { rh1 };
            }
            let mut xmin = if en0 < ath_total {
                en0
            } else if rh2 < ath_total {
                ath_total
            } else {
                rh2
            };
            let e = f64::from(ratio.en.l[sfb]);
            if e > 1e-12 {
                let x = en0 * f64::from(ratio.thm.l[sfb]) / e * fact;
                if xmin < x {
                    xmin = x;
                }
            }
            *slot = xmin.max(f64::EPSILON) / width * offset_scale;
        }

        let short_starts = short_band_starts(sample_rate_hz, version);
        let mut short = [[0.0f64; SHORT_WINDOWS]; SHORT_SFB];
        for sfb in 0..SHORT_SFB {
            let win_start = short_starts[sfb];
            let win_width = short_starts[sfb + 1] - short_starts[sfb];
            if win_width == 0 {
                continue;
            }
            let width = win_width as f64;
            let fact = self.shortfact[sfb] as f64;
            let ath_total = f64::from(ath_adjust(
                adjust_factor,
                self.ath.s[sfb],
                ath_floor,
                ath_fixpoint,
            )) * fact;
            let rh1 = ath_total / width;
            for win in 0..SHORT_WINDOWS {
                let base = 3 * win_start + win * win_width;
                if base >= SAMPLES_PER_GRANULE {
                    continue;
                }
                let end = (base + win_width).min(SAMPLES_PER_GRANULE);
                let mut en0 = 0.0f64;
                let mut rh2 = f64::EPSILON;
                for &v in &xr[base..end] {
                    let x = f64::from(v);
                    let x2 = x * x;
                    en0 += x2;
                    rh2 += if x2 < rh1 { x2 } else { rh1 };
                }
                let mut xmin = if en0 < ath_total {
                    en0
                } else if rh2 < ath_total {
                    ath_total
                } else {
                    rh2
                };
                let e = f64::from(ratio.en.s[sfb][win]);
                if e > 1e-12 {
                    let x = en0 * f64::from(ratio.thm.s[sfb][win]) / e * fact;
                    if xmin < x {
                        xmin = x;
                    }
                }
                short[sfb][win] = xmin.max(f64::EPSILON) / width * offset_scale;
            }
            // LAME's calc_xmin temporal-masking sustain: a threshold in a
            // later sub-block may not fall abruptly below the previous one.
            if self.params.use_temporal_masking_effect {
                let decay = f64::from(self.cfg.decay);
                if short[sfb][0] > short[sfb][1] {
                    short[sfb][1] += (short[sfb][0] - short[sfb][1]) * decay;
                }
                if short[sfb][1] > short[sfb][2] {
                    short[sfb][2] += (short[sfb][1] - short[sfb][2]) * decay;
                }
            }
        }

        XminThresholds {
            long,
            short,
            mixed_long: long,
            mixed_short: short,
        }
    }

    /// Return the model's current per-band masking ratio for one analysed
    /// channel (`chn`: 0 = L/M, 1 = R/S, 2 = M, 3 = S).
    ///
    /// Unlike [`Self::analyze_granule`]'s `masking_ratio` field (which carries
    /// LAME's one-granule-delayed copy of the previous state), this reads the
    /// state just computed by the last `analyze_granule` call.
    #[must_use]
    pub fn current_ratio(&self, chn: usize) -> IiiPsyRatio {
        IiiPsyRatio {
            thm: self.psv.thm[chn],
            en: self.psv.en[chn],
        }
    }
}
