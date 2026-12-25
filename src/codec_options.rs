//! Per-codec encoder options selected in the UI and consumed by `audio.rs`.
//!
//! Every expert option defaults to the behaviour the converter had before
//! these controls existed, so enabling an advanced switch is always an
//! explicit user choice.

/// Intended use of the Opus encoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpusApplication {
    /// General audio and music.
    Audio,
    /// Interactive speech.
    Voip,
    /// Lowest possible latency (CELT only).
    LowDelay,
}

impl OpusApplication {
    pub const ALL: [Self; 3] = [Self::Audio, Self::Voip, Self::LowDelay];

    pub fn label(self) -> &'static str {
        match self {
            Self::Audio => "Audio",
            Self::Voip => "Voip",
            Self::LowDelay => "Low delay",
        }
    }
}

/// Intended use of the OAC encoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OacApplication {
    /// General audio and music.
    Audio,
    /// Interactive speech.
    Voip,
    /// Lowest possible latency (CELT only).
    LowDelay,
    /// Force the CELT coding mode.
    CeltOnly,
}

impl OacApplication {
    pub const ALL: [Self; 4] = [Self::Audio, Self::Voip, Self::LowDelay, Self::CeltOnly];

    pub fn label(self) -> &'static str {
        match self {
            Self::Audio => "Audio",
            Self::Voip => "Voip",
            Self::LowDelay => "Low delay",
            Self::CeltOnly => "CELT only",
        }
    }
}

/// Audio bandwidth cap. `Auto` lets the encoder choose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioBandwidth {
    Auto,
    Narrowband,
    Mediumband,
    Wideband,
    Superwideband,
    Fullband,
}

impl AudioBandwidth {
    pub const ALL: [Self; 6] = [
        Self::Auto,
        Self::Narrowband,
        Self::Mediumband,
        Self::Wideband,
        Self::Superwideband,
        Self::Fullband,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Narrowband => "Narrowband (4 kHz)",
            Self::Mediumband => "Mediumband (6 kHz)",
            Self::Wideband => "Wideband (8 kHz)",
            Self::Superwideband => "Superwideband (12 kHz)",
            Self::Fullband => "Fullband (20 kHz)",
        }
    }
}

/// Optional speech/music hint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignalChoice {
    Auto,
    Voice,
    Music,
}

impl SignalChoice {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Voice, Self::Music];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Voice => "Voice",
            Self::Music => "Music",
        }
    }
}

/// Opus encoder options.
#[derive(Clone, Debug, PartialEq)]
pub struct OpusOptions {
    pub application: OpusApplication,
    pub cbr: bool,
    pub complexity: u8,
    pub frame_ms: f32,
    pub bandwidth: AudioBandwidth,
    pub signal: SignalChoice,
    pub fec: bool,
    pub dtx: bool,
    pub packet_loss: u8,
}

impl Default for OpusOptions {
    fn default() -> Self {
        Self {
            application: OpusApplication::Audio,
            cbr: false,
            complexity: 10,
            frame_ms: 20.0,
            bandwidth: AudioBandwidth::Auto,
            signal: SignalChoice::Auto,
            fec: false,
            dtx: false,
            packet_loss: 0,
        }
    }
}

/// OAC encoder options.
#[derive(Clone, Debug, PartialEq)]
pub struct OacOptions {
    pub application: OacApplication,
    pub cbr: bool,
    pub complexity: u8,
    pub frame_ms: f32,
    pub bandwidth: AudioBandwidth,
    pub max_bandwidth: AudioBandwidth,
    pub signal: SignalChoice,
    pub fec: bool,
    pub packet_loss: u8,
    pub ambisonics: bool,
}

impl Default for OacOptions {
    fn default() -> Self {
        Self {
            application: OacApplication::Audio,
            cbr: false,
            complexity: 10,
            frame_ms: 20.0,
            bandwidth: AudioBandwidth::Auto,
            max_bandwidth: AudioBandwidth::Auto,
            signal: SignalChoice::Auto,
            fec: false,
            packet_loss: 0,
            ambisonics: false,
        }
    }
}

/// Vorbis rate-control mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VorbisMode {
    /// Quality-driven VBR (`-q`).
    Vbr,
    /// Managed average bitrate.
    Abr,
    /// Managed average with hard minimum and maximum, i.e. libvorbis's
    /// closest to CBR.
    Cbr,
}

impl VorbisMode {
    pub const ALL: [Self; 3] = [Self::Vbr, Self::Abr, Self::Cbr];

    pub fn label(self) -> &'static str {
        match self {
            Self::Vbr => "VBR (quality)",
            Self::Abr => "ABR (managed)",
            Self::Cbr => "CBR (managed)",
        }
    }
}

/// Vorbis encoder options. The quality itself stays in the shared quality
/// preset (`Q0`..`Q10`).
#[derive(Clone, Debug, PartialEq)]
pub struct VorbisOptions {
    pub mode: VorbisMode,
    pub target_kbps: u32,
    pub lowpass_khz: Option<f32>,
    pub impulse_noisetune_db: Option<f32>,
    pub disable_coupling: bool,
}

impl Default for VorbisOptions {
    fn default() -> Self {
        Self {
            mode: VorbisMode::Vbr,
            target_kbps: 192,
            lowpass_khz: None,
            impulse_noisetune_db: None,
            disable_coupling: false,
        }
    }
}

/// FLAC output bit depth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlacDepth {
    Bits16,
    Bits24,
}

impl FlacDepth {
    pub const ALL: [Self; 2] = [Self::Bits16, Self::Bits24];

    pub fn label(self) -> &'static str {
        match self {
            Self::Bits16 => "16-bit",
            Self::Bits24 => "24-bit",
        }
    }
}

/// FLAC encoder options.
#[derive(Clone, Debug, PartialEq)]
pub struct FlacOptions {
    pub bit_depth: FlacDepth,
}

impl Default for FlacOptions {
    fn default() -> Self {
        Self {
            bit_depth: FlacDepth::Bits16,
        }
    }
}

/// FLAC options for rivet-lossless.
#[derive(Clone, Debug, PartialEq)]
pub struct RivetFlacOptions {
    pub bit_depth: FlacDepth,
    pub threads: usize,
    pub level: RivetFlacLevel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RivetFlacLevel {
    Fast,
    Default,
    Best,
}

impl RivetFlacLevel {
    pub const ALL: [Self; 3] = [Self::Fast, Self::Default, Self::Best];

    pub fn label(self) -> &'static str {
        match self {
            Self::Fast => "Fast",
            Self::Default => "Default",
            Self::Best => "Best",
        }
    }

    pub fn to_crate(self) -> lossless::flac::Level {
        match self {
            Self::Fast => lossless::flac::Level::Fast,
            Self::Default => lossless::flac::Level::Default,
            Self::Best => lossless::flac::Level::Best,
        }
    }
}

impl Default for RivetFlacOptions {
    fn default() -> Self {
        Self {
            bit_depth: FlacDepth::Bits16,
            threads: 0,
            level: RivetFlacLevel::Default,
        }
    }
}

/// ALAC bit depth accepted by the format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlacDepth {
    Bits16,
    Bits20,
    Bits24,
    Bits32,
}

impl AlacDepth {
    pub const ALL: [Self; 4] = [Self::Bits16, Self::Bits20, Self::Bits24, Self::Bits32];

    pub fn label(self) -> &'static str {
        match self {
            Self::Bits16 => "16-bit",
            Self::Bits20 => "20-bit",
            Self::Bits24 => "24-bit",
            Self::Bits32 => "32-bit",
        }
    }

    pub fn bits(self) -> u8 {
        match self {
            Self::Bits16 => 16,
            Self::Bits20 => 20,
            Self::Bits24 => 24,
            Self::Bits32 => 32,
        }
    }
}

/// ALAC encoder options supported by the crate.
#[derive(Clone, Debug, PartialEq)]
pub struct AlacOptions {
    pub bit_depth: AlacDepth,
    pub threads: usize,
}

impl Default for AlacOptions {
    fn default() -> Self {
        Self {
            bit_depth: AlacDepth::Bits16,
            threads: 0,
        }
    }
}

/// VQF expert tuning. Everything defaults to the encoder's stock behaviour.
#[derive(Clone, Debug, PartialEq)]
pub struct VqfOptions {
    pub headroom_db: f32,
    pub auto_window_switching: bool,
    pub force_short_frames: bool,
    pub force_medium_frames: bool,
    pub auto_medium: bool,
    pub legacy_long_lpc: bool,
    pub window_hangover: u8,
}

impl Default for VqfOptions {
    fn default() -> Self {
        Self {
            headroom_db: 0.0,
            auto_window_switching: false,
            force_short_frames: false,
            force_medium_frames: false,
            auto_medium: false,
            legacy_long_lpc: false,
            window_hangover: 0,
        }
    }
}

/// Bonk encoder options. The lossless/lossy choice is made by the quality
/// preset; the remaining knobs map one-to-one to `bonk::EncodeOptions`.
#[derive(Clone, Debug, PartialEq)]
pub struct BonkOptions {
    /// Perceptual quantization level (higher means more loss).
    pub quality: f64,
    /// Down-sampling ratio. Forced to `1` in lossless mode.
    pub down_sampling: u8,
    /// Predictor order.
    pub predictor_taps: u16,
    /// Use middle/side stereo when possible.
    pub mid_side: bool,
    /// Samples per packet. `None` uses the encoder's automatic value.
    pub samples_per_packet: Option<u16>,
    /// Comment stored ahead of the `\0BONK` magic.
    pub comment: String,
}

impl Default for BonkOptions {
    fn default() -> Self {
        Self {
            quality: 1.0,
            down_sampling: 2,
            predictor_taps: 128,
            mid_side: true,
            samples_per_packet: None,
            comment: String::new(),
        }
    }
}

/// Transport used for the FDK AAC elementary stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AacTransport {
    /// ADTS for AAC-LC, LOAS for the low-delay profiles.
    Auto,
    Adts,
    Loas,
}

impl AacTransport {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Adts, Self::Loas];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Adts => "ADTS",
            Self::Loas => "LOAS",
        }
    }
}

/// Optional three-state switch for FDK parameters whose library default
/// should be kept unless the user explicitly overrides it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionalBool {
    Default,
    On,
    Off,
}

impl OptionalBool {
    pub const ALL: [Self; 3] = [Self::Default, Self::On, Self::Off];

    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::On => "On",
            Self::Off => "Off",
        }
    }

    pub fn value(self) -> Option<bool> {
        match self {
            Self::Default => None,
            Self::On => Some(true),
            Self::Off => Some(false),
        }
    }
}

/// AAC FDK expert options.
#[derive(Clone, Debug, PartialEq)]
pub struct AacFdkOptions {
    pub afterburner: OptionalBool,
    pub transport: AacTransport,
    pub bandwidth_khz: Option<u32>,
    pub protection: OptionalBool,
    pub peak_bitrate_kbps: Option<u32>,
}

impl Default for AacFdkOptions {
    fn default() -> Self {
        Self {
            afterburner: OptionalBool::Default,
            transport: AacTransport::Auto,
            bandwidth_khz: None,
            protection: OptionalBool::Default,
            peak_bitrate_kbps: None,
        }
    }
}

/// Output flavor of the TeMS MP3 encoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemsMp3Format {
    /// Classic MPEG Layer III.
    Mp3,
    /// mp3PRO: Layer III core plus SBR high-band extension.
    Mp3Pro,
}

impl TemsMp3Format {
    pub const ALL: [Self; 2] = [Self::Mp3, Self::Mp3Pro];

    pub fn label(self) -> &'static str {
        match self {
            Self::Mp3 => "MP3 (Layer III)",
            Self::Mp3Pro => "mp3PRO (Layer III + SBR)",
        }
    }

    pub fn to_crate(self) -> tems_mp3::OutputFormat {
        match self {
            Self::Mp3 => tems_mp3::OutputFormat::Mp3,
            Self::Mp3Pro => tems_mp3::OutputFormat::Mp3Pro,
        }
    }
}

/// Stereo coding strategy of the TeMS MP3 encoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemsMp3StereoMode {
    /// Joint stereo for two channels, mono for a single channel.
    Auto,
    /// Independent left/right stereo channels.
    Stereo,
    /// Joint stereo with automatic left/right or middle/side selection.
    JointStereo,
}

impl TemsMp3StereoMode {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Stereo, Self::JointStereo];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Stereo => "Stereo (L/R)",
            Self::JointStereo => "Joint stereo",
        }
    }

    pub fn to_crate(self) -> tems_mp3::StereoMode {
        match self {
            Self::Auto => tems_mp3::StereoMode::Auto,
            Self::Stereo => tems_mp3::StereoMode::Stereo,
            Self::JointStereo => tems_mp3::StereoMode::JointStereo,
        }
    }
}

/// Psychoacoustic quality preset for classic MP3 encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemsMp3Quality {
    /// Do not apply a named preset; use the crate's default encoder path.
    EncoderDefault,
    /// Tightest threshold, prioritizing transparency.
    Transparent,
    /// Recommended high-quality preset.
    High,
    /// Standard-quality low-bitrate preset.
    Standard,
    /// Cheapest/fastest perceptual shaping.
    Fast,
    /// LAME 4.1 psychoacoustic model (mono or independent stereo).
    Lame,
}

impl TemsMp3Quality {
    pub const ALL: [Self; 6] = [
        Self::EncoderDefault,
        Self::Transparent,
        Self::High,
        Self::Standard,
        Self::Fast,
        Self::Lame,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::EncoderDefault => "Encoder default",
            Self::Transparent => "Transparent",
            Self::High => "High (recommended)",
            Self::Standard => "Standard",
            Self::Fast => "Fast",
            Self::Lame => "LAME 4.1 psychoacoustic",
        }
    }

    pub fn to_crate(self) -> Option<tems_mp3::mp3core::QualityPreset> {
        match self {
            Self::EncoderDefault => None,
            Self::Transparent => Some(tems_mp3::mp3core::QualityPreset::Transparent),
            Self::High => Some(tems_mp3::mp3core::QualityPreset::High),
            Self::Standard => Some(tems_mp3::mp3core::QualityPreset::Standard),
            Self::Fast => Some(tems_mp3::mp3core::QualityPreset::Fast),
            Self::Lame => Some(tems_mp3::mp3core::QualityPreset::Lame),
        }
    }
}

/// TeMS MP3 / mp3PRO encoder options, mirroring `tems_mp3::EncoderOptions`.
/// The bitrate remains selected by the shared quality preset / custom
/// bitrate control.
#[derive(Clone, Debug, PartialEq)]
pub struct TemsMp3Options {
    pub format: TemsMp3Format,
    pub stereo_mode: TemsMp3StereoMode,
    /// Classic MP3 psychoacoustic preset. mp3PRO rejects named presets, so
    /// this is ignored and `None` is passed to the crate for mp3PRO.
    pub quality: TemsMp3Quality,
    /// Emit a leading Xing/Info metadata frame.
    pub enable_info_frame: bool,
    /// Emit an SBR header in every mp3PRO packet instead of only the first.
    pub mp3pro_header_every_frame: bool,
    /// Enable the mp3PRO SBR CRC-7 field.
    pub mp3pro_crc_enabled: bool,
    /// Retry with another compatible core bitrate if the SBR extension does
    /// not fit in the frame ancillary area.
    pub auto_adjust_bitrate: bool,
}

impl Default for TemsMp3Options {
    fn default() -> Self {
        Self {
            format: TemsMp3Format::Mp3,
            stereo_mode: TemsMp3StereoMode::Auto,
            quality: TemsMp3Quality::EncoderDefault,
            enable_info_frame: false,
            mp3pro_header_every_frame: false,
            mp3pro_crc_enabled: true,
            auto_adjust_bitrate: true,
        }
    }
}

/// Scalefactor-shape smoothing used by the TAA encoder. `Auto` keeps the
/// encoder's bitrate-dependent recommendation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaaShapeSmoothing {
    Auto,
    None,
    Median7,
    Median7Round2,
}

impl TaaShapeSmoothing {
    pub const ALL: [Self; 4] = [Self::Auto, Self::None, Self::Median7, Self::Median7Round2];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (encoder default)",
            Self::None => "None",
            Self::Median7 => "Median 7",
            Self::Median7Round2 => "Median 7, round to 2",
        }
    }

    /// `None` keeps the bitrate-dependent default of `taa::EncodeConfig`.
    pub fn to_crate(self) -> Option<taa::ShapeSmoothing> {
        match self {
            Self::Auto => None,
            Self::None => Some(taa::ShapeSmoothing::None),
            Self::Median7 => Some(taa::ShapeSmoothing::Median7),
            Self::Median7Round2 => Some(taa::ShapeSmoothing::Median7Round2),
        }
    }
}

/// Decoder post-processing mode for TAA: keep the encoder's bitrate-dependent
/// default (enabled at 64 and 96 kb/s), disable the stage, or use an explicit
/// parameter set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaaPostMode {
    Auto,
    Off,
    Custom,
}

impl TaaPostMode {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Off, Self::Custom];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (on at 64/96 kbps)",
            Self::Off => "Off",
            Self::Custom => "Custom",
        }
    }
}

/// Three-state switch for short-block TAA post-processing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaaAutoBool {
    Auto,
    On,
    Off,
}

impl TaaAutoBool {
    pub const ALL: [Self; 3] = [Self::Auto, Self::On, Self::Off];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (on at 64/96 kbps)",
            Self::On => "On",
            Self::Off => "Off",
        }
    }
}

/// TAA decoder post-processing options for `.taa` inputs. They mirror the
/// crate's `DecodeConfig`: fine hole filling, spreading, folding,
/// anti-collapse and the short-block extension.
#[derive(Clone, Debug, PartialEq)]
pub struct TaaDecodeOptions {
    pub hole_fill: bool,
    pub hole_fill_alpha: f32,
    pub hole_fill_cutoff_band: u32,
    pub hole_fill_max_run: u32,
    pub hole_fill_delta_cap: f32,
    pub spread_mode: TaaPostMode,
    pub spread_level: u8,
    pub spread_cutoff_hz: f32,
    pub spread_max_density: f32,
    pub spread_min_width: u32,
    pub spread_max_abs: i32,
    pub fold_mode: TaaPostMode,
    pub fold_alpha: f32,
    pub fold_cutoff_hz: f32,
    pub fold_max_search: u32,
    pub fold_min_width: u32,
    pub anti_collapse_mode: TaaPostMode,
    pub anti_collapse_alpha: f32,
    pub anti_collapse_cutoff_hz: f32,
    pub anti_collapse_min_width: u32,
    pub short_post: TaaAutoBool,
}

impl Default for TaaDecodeOptions {
    fn default() -> Self {
        Self {
            hole_fill: false,
            hole_fill_alpha: 0.10,
            hole_fill_cutoff_band: 24,
            hole_fill_max_run: 8,
            hole_fill_delta_cap: 0.15,
            spread_mode: TaaPostMode::Auto,
            spread_level: 3,
            spread_cutoff_hz: 8_000.0,
            spread_max_density: 0.05,
            spread_min_width: 8,
            spread_max_abs: 2,
            fold_mode: TaaPostMode::Auto,
            fold_alpha: 0.1,
            fold_cutoff_hz: 8_000.0,
            fold_max_search: 4,
            fold_min_width: 8,
            anti_collapse_mode: TaaPostMode::Auto,
            anti_collapse_alpha: 0.3,
            anti_collapse_cutoff_hz: 4_000.0,
            anti_collapse_min_width: 4,
            short_post: TaaAutoBool::Auto,
        }
    }
}

impl TaaDecodeOptions {
    pub fn to_crate(&self) -> taa::DecodeConfig {
        let mut config = taa::DecodeConfig::default();
        if self.hole_fill {
            config.hole_fill = Some(taa::HoleFill {
                alpha: f64::from(self.hole_fill_alpha),
                cutoff_band: self.hole_fill_cutoff_band as usize,
                max_run: self.hole_fill_max_run.max(1) as usize,
                delta_cap: f64::from(self.hole_fill_delta_cap),
            });
        }
        config.spread = match self.spread_mode {
            TaaPostMode::Auto => taa::DecodeOption::Default,
            TaaPostMode::Off => taa::DecodeOption::Disabled,
            TaaPostMode::Custom => taa::DecodeOption::Custom(taa::spread::Spread {
                level: self.spread_level.clamp(1, 3),
                cutoff_hz: f64::from(self.spread_cutoff_hz.max(1.0)),
                max_density: f64::from(self.spread_max_density.clamp(0.0, 1.0)),
                min_width: self.spread_min_width.max(1) as usize,
                max_abs: self.spread_max_abs.max(1),
            }),
        };
        config.fold = match self.fold_mode {
            TaaPostMode::Auto => taa::DecodeOption::Default,
            TaaPostMode::Off => taa::DecodeOption::Disabled,
            TaaPostMode::Custom => taa::DecodeOption::Custom(taa::fold::Fold {
                alpha: f64::from(self.fold_alpha.clamp(0.001, 1.0)),
                cutoff_hz: f64::from(self.fold_cutoff_hz.max(1.0)),
                max_search: self.fold_max_search.max(1) as usize,
                min_width: self.fold_min_width.max(1) as usize,
            }),
        };
        config.anti_collapse = match self.anti_collapse_mode {
            TaaPostMode::Auto => taa::DecodeOption::Default,
            TaaPostMode::Off => taa::DecodeOption::Disabled,
            TaaPostMode::Custom => taa::DecodeOption::Custom(taa::anticollapse::AntiCollapse {
                alpha: f64::from(self.anti_collapse_alpha.clamp(0.001, 1.0)),
                cutoff_hz: f64::from(self.anti_collapse_cutoff_hz.max(1.0)),
                min_width: self.anti_collapse_min_width.max(1) as usize,
            }),
        };
        config.short_post = match self.short_post {
            TaaAutoBool::Auto => None,
            TaaAutoBool::On => Some(true),
            TaaAutoBool::Off => Some(false),
        };
        config
    }
}

/// TeMS Advanced Audio (`.taa`) encoder options. The bitrate is selected by
/// the quality preset; these switches mirror the remaining
/// `taa::EncodeConfig` fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaaOptions {
    /// Detect transients and encode short blocks around attacks.
    pub block_switching: bool,
    /// Also try M/S stereo (full band) in addition to L/R.
    pub stereo_ms: bool,
    /// Use perceptual noise substitution at low bitrates.
    pub pns: bool,
    /// Use intensity stereo at low bitrates.
    pub intensity_stereo: bool,
    /// Spectral tilt in quarter-step units. `None` keeps the encoder's
    /// bitrate-dependent default.
    pub spectral_tilt: Option<i32>,
    /// Scalefactor-shape smoothing. `Auto` keeps the encoder's
    /// bitrate-dependent default.
    pub shape_smoothing: TaaShapeSmoothing,
    /// Per-band donor/recipient reallocation after the global offset search.
    pub per_band: bool,
    /// Temporal noise shaping on long blocks.
    pub tns: bool,
    /// Hybrid PVQ coefficient coding (profile 1).
    pub pvq: bool,
    /// Cross-frame bit reservoir (profile 2, scalar coding).
    pub reservoir: bool,
    /// Lightweight profile 3: long blocks only, full-band M/S, scalar coding,
    /// optional TNS, no PNS/intensity/PVQ/reservoir or decoder post-processing.
    /// Requires at least 128 kb/s.
    pub lightweight: bool,
    /// Parametric-stereo profile 4: 64 kb/s stereo only, PS cues above 3 kHz on
    /// long blocks and scalar stereo fallback on short blocks.
    pub parametric_stereo: bool,
    /// SBR profile 5: 64/96/128 kb/s mono or stereo, half-rate core plus QMF
    /// SBR high-band extension.
    pub sbr: bool,
}

impl Default for TaaOptions {
    fn default() -> Self {
        // Match the crate's recommended encoder defaults.
        Self {
            block_switching: true,
            stereo_ms: true,
            pns: false,
            intensity_stereo: true,
            spectral_tilt: None,
            shape_smoothing: TaaShapeSmoothing::Auto,
            per_band: true,
            tns: true,
            pvq: false,
            reservoir: false,
            lightweight: false,
            parametric_stereo: false,
            sbr: false,
        }
    }
}

/// PCM sample format written into an OptimFROG stream. The application
/// decodes inputs to normalized f32 and quantizes them to the selected format
/// before lossless OptimFROG encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptimFrogSampleFormat {
    /// 8-bit unsigned PCM (standard WAV 8-bit layout).
    Uint8,
    /// 16-bit signed little-endian PCM.
    Sint16,
    /// 24-bit signed little-endian PCM.
    Sint24,
    /// 32-bit signed little-endian PCM.
    Sint32,
}

impl OptimFrogSampleFormat {
    pub const ALL: [Self; 4] = [Self::Uint8, Self::Sint16, Self::Sint24, Self::Sint32];

    pub fn label(self) -> &'static str {
        match self {
            Self::Uint8 => "8-bit unsigned",
            Self::Sint16 => "16-bit signed",
            Self::Sint24 => "24-bit signed",
            Self::Sint32 => "32-bit signed",
        }
    }

    pub fn to_crate(self) -> openfrog::SampleType {
        match self {
            Self::Uint8 => openfrog::SampleType::Uint8,
            Self::Sint16 => openfrog::SampleType::Sint16,
            Self::Sint24 => openfrog::SampleType::Sint24,
            Self::Sint32 => openfrog::SampleType::Sint32,
        }
    }
}

/// OptimFROG (OFR) encoder options. These map one-to-one to
/// `openfrog::EncoderConfig` plus the output PCM sample type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OptimFrogOptions {
    /// Compression preset (all 15 reference modes are available).
    pub preset: openfrog::CompressionPreset,
    /// Sample type stored in the OFR stream.
    pub sample_format: OptimFrogSampleFormat,
    /// Number of sample points between progress callbacks.
    pub report_interval: u64,
    /// Encoder identifier stored in the OFR headers.
    pub encoder_id: u16,
    /// Minimum decoder version field (`4500 + offset`).
    pub min_decoder_version_offset: u16,
}

impl Default for OptimFrogOptions {
    fn default() -> Self {
        Self {
            preset: openfrog::CompressionPreset::Normal,
            sample_format: OptimFrogSampleFormat::Sint16,
            report_interval: 1024,
            encoder_id: 0x2582,
            min_decoder_version_offset: 100,
        }
    }
}

impl OptimFrogOptions {
    pub fn to_crate_config(&self) -> openfrog::EncoderConfig {
        openfrog::EncoderConfig {
            report_interval: self.report_interval.max(1),
            encoder_id: self.encoder_id,
            min_decoder_version_offset: self.min_decoder_version_offset,
            preset: self.preset,
        }
    }
}

/// Options for every codec that has user-facing tuning knobs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CodecOptions {
    pub balrogg_mp3: bool,
    pub balrogg_opus: bool,
    pub balrogg_vorbis: bool,
    pub opus: OpusOptions,
    pub oac: OacOptions,
    pub vorbis: VorbisOptions,
    pub flac: FlacOptions,
    pub rivet_flac: RivetFlacOptions,
    pub alac: AlacOptions,
    pub vqf: VqfOptions,
    pub aac_fdk: AacFdkOptions,
    pub tems_mp3: TemsMp3Options,
    pub bonk: BonkOptions,
    pub taa: TaaOptions,
    pub taa_decode: TaaDecodeOptions,
    pub optimfrog: OptimFrogOptions,
}

/// Frame durations shared by the Opus and OAC controls.
pub const OPUS_FRAME_MS: [(f32, &str); 6] = [
    (2.5, "2.5 ms"),
    (5.0, "5 ms"),
    (10.0, "10 ms"),
    (20.0, "20 ms"),
    (40.0, "40 ms"),
    (60.0, "60 ms"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tems_mp3_defaults_match_crate_encoder_defaults() {
        let settings = CodecOptions::default();
        let options = &settings.tems_mp3;

        assert_eq!(options.format, TemsMp3Format::Mp3);
        assert_eq!(options.stereo_mode, TemsMp3StereoMode::Auto);
        assert_eq!(options.quality, TemsMp3Quality::EncoderDefault);
        assert!(!options.enable_info_frame);
        assert!(!options.mp3pro_header_every_frame);
        assert!(options.mp3pro_crc_enabled);
        assert!(options.auto_adjust_bitrate);

        assert_eq!(
            TemsMp3Format::Mp3Pro.to_crate(),
            tems_mp3::OutputFormat::Mp3Pro
        );
        assert_eq!(
            TemsMp3StereoMode::JointStereo.to_crate(),
            tems_mp3::StereoMode::JointStereo
        );
        assert_eq!(TemsMp3Quality::EncoderDefault.to_crate(), None);
        assert_eq!(
            TemsMp3Quality::High.to_crate(),
            Some(tems_mp3::mp3core::QualityPreset::High)
        );
        assert_eq!(
            TemsMp3Quality::Lame.to_crate(),
            Some(tems_mp3::mp3core::QualityPreset::Lame)
        );
    }

    #[test]
    fn taa_decode_options_map_to_crate_config() {
        let options = TaaDecodeOptions {
            hole_fill: true,
            spread_mode: TaaPostMode::Custom,
            spread_level: 2,
            spread_cutoff_hz: 4_000.0,
            spread_max_density: 0.25,
            spread_min_width: 16,
            spread_max_abs: 4,
            fold_mode: TaaPostMode::Off,
            anti_collapse_mode: TaaPostMode::Custom,
            anti_collapse_alpha: 0.5,
            anti_collapse_cutoff_hz: 5_000.0,
            anti_collapse_min_width: 6,
            short_post: TaaAutoBool::On,
            ..TaaDecodeOptions::default()
        };
        let config = options.to_crate();
        let hole = config.hole_fill.expect("hole fill");
        assert!((hole.alpha - 0.10).abs() < 1e-6);
        assert_eq!(hole.cutoff_band, 24);
        assert_eq!(hole.max_run, 8);
        match config.spread {
            taa::DecodeOption::Custom(spread) => {
                assert_eq!(spread.level, 2);
                assert_eq!(spread.cutoff_hz, 4_000.0);
                assert_eq!(spread.max_density, 0.25);
                assert_eq!(spread.min_width, 16);
                assert_eq!(spread.max_abs, 4);
            }
            other => panic!("unexpected spread config: {other:?}"),
        }
        assert_eq!(config.fold, taa::DecodeOption::Disabled);
        match config.anti_collapse {
            taa::DecodeOption::Custom(anti) => {
                assert_eq!(anti.alpha, 0.5);
                assert_eq!(anti.cutoff_hz, 5_000.0);
                assert_eq!(anti.min_width, 6);
            }
            other => panic!("unexpected anti-collapse config: {other:?}"),
        }
        assert_eq!(config.short_post, Some(true));

        let defaults = TaaDecodeOptions::default().to_crate();
        assert_eq!(defaults.hole_fill, None);
        assert_eq!(defaults.spread, taa::DecodeOption::Default);
        assert_eq!(defaults.fold, taa::DecodeOption::Default);
        assert_eq!(defaults.anti_collapse, taa::DecodeOption::Default);
        assert_eq!(defaults.short_post, None);
    }
    #[test]
    fn optimfrog_options_map_to_crate_config() {
        let options = OptimFrogOptions {
            preset: openfrog::CompressionPreset::BestNew,
            sample_format: OptimFrogSampleFormat::Sint24,
            report_interval: 512,
            encoder_id: 0x1234,
            min_decoder_version_offset: 102,
        };
        let config = options.to_crate_config();
        assert_eq!(config.preset, openfrog::CompressionPreset::BestNew);
        assert_eq!(config.report_interval, 512);
        assert_eq!(config.encoder_id, 0x1234);
        assert_eq!(config.min_decoder_version_offset, 102);
        assert_eq!(
            options.sample_format.to_crate(),
            openfrog::SampleType::Sint24
        );

        let defaults = OptimFrogOptions::default();
        assert_eq!(defaults.preset, openfrog::CompressionPreset::Normal);
        assert_eq!(defaults.sample_format, OptimFrogSampleFormat::Sint16);
        assert_eq!(defaults.report_interval, 1024);
        assert_eq!(defaults.encoder_id, 0x2582);
        assert_eq!(defaults.min_decoder_version_offset, 100);
    }
}
