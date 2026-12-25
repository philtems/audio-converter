//! Pure-Rust codec support backed by the OxideAV crates.
//!
//! The converter keeps its existing Symphonia / oxiaudio / bespoke
//! decoders for the formats they already cover completely. Everything
//! added here goes through OxideAV: registries for container demuxing
//! and codec factories, plus a few direct whole-file APIs (TTA,
//! Shorten, G.722, MIDI) where the crate intentionally exposes one.
//! CELT is the exception: its packets and its Ogg mapping are handled
//! by `celt-rs` instead of `oxideav-celt`.

use std::{fs, fs::File, io::BufReader, path::Path, sync::OnceLock};

use oxiaudio_core::{AudioBuffer, ChannelLayout, SampleFormat};
use oxideav_core::{
    AudioFrame, CodecId, CodecParameters, Decoder, Encoder, Frame, MediaType, Packet,
    RuntimeContext, SampleFormat as OaSampleFormat, TimeBase,
};

/// Ogg CELT mapping (the pre-Opus encapsulation).
const CELT_MAGIC: &[u8; 8] = b"CELT    ";
const CELT_SAMPLE_RATE: u32 = 48_000;
/// Frame size used by the legacy raw `.celt` files written by the converter.
const CELT_FRAME_SIZE: usize = 960;

/// Container used for CELT output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CeltContainer {
    /// Ogg encapsulation with the historical `CELT    ` mapping.
    Ogg,
    /// Length-prefixed raw CELT packets, preceded by the CELT identification
    /// header and the stream length.
    Raw,
}

/// User-selectable CELT encoder options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CeltSettings {
    /// Container written on disk.
    pub container: CeltContainer,
    /// Number of coded channels (1 or 2).
    pub channels: u16,
    /// Samples per channel in one frame.
    pub frame_size: usize,
    /// Enable variable bitrate instead of constant bitrate.
    pub vbr: bool,
}

impl Default for CeltSettings {
    fn default() -> Self {
        Self {
            container: CeltContainer::Ogg,
            channels: 2,
            frame_size: 960,
            vbr: false,
        }
    }
}

impl CeltSettings {
    /// Output extension matching the selected container.
    pub fn output_extension(&self) -> &'static str {
        match self.container {
            CeltContainer::Ogg => "ogg",
            CeltContainer::Raw => "celt",
        }
    }
}

fn context() -> &'static RuntimeContext {
    static CTX: OnceLock<RuntimeContext> = OnceLock::new();
    CTX.get_or_init(|| {
        let mut ctx = RuntimeContext::new();
        oxideav_meta::register_all(&mut ctx);
        // These crates are not part of oxideav-meta's `audio` feature.
        oxideav_cook::register(&mut ctx);
        oxideav_dts::register(&mut ctx);
        oxideav_midi::register_codecs(&mut ctx.codecs);
        ctx
    })
}

/// Extensions handled by this module rather than the legacy path.
pub fn handles(path: &Path) -> bool {
    matches!(
        extension(path).as_str(),
        "wma"
            | "asf"
            | "ra"
            | "rm"
            | "rmvb"
            | "cook"
            | "ac3"
            | "eac3"
            | "ac4"
            | "dts"
            | "dtshd"
            | "mp1"
            | "mp2"
            | "latm"
            | "loas"
            | "g711"
            | "pcmu"
            | "pcma"
            | "ulaw"
            | "alaw"
            | "g722"
            | "g723"
            | "g7231"
            | "g728"
            | "g729"
            | "gsm"
            | "ilbc"
            | "celt"
            | "spx"
            | "mid"
            | "midi"
            | "tta"
            | "shn"
    )
}

/// True when an `.ogg`/`.oga`/`.celt` file is an Ogg-encapsulated CELT
/// stream (the old pre-Opus mapping) rather than a raw CELT bitstream.
pub fn is_ogg_celt(path: &Path) -> bool {
    let is_candidate = matches!(extension(path).as_str(), "ogg" | "oga" | "celt");
    if !is_candidate {
        return false;
    }
    let mut prefix = vec![0u8; 64 * 1024];
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let Ok(count) = std::io::Read::read(&mut file, &mut prefix) else {
        return false;
    };
    prefix.truncate(count);
    prefix.starts_with(b"OggS")
        && prefix
            .windows(CELT_MAGIC.len())
            .any(|window| window == CELT_MAGIC)
}

/// True when an `.aac` file carries CRC-protected ADTS. Symphonia's ADTS
/// reader only accepts the unprotected sync word, so these files take the
/// OxideAV AAC decoder path instead.
pub fn is_crc_protected_adts(path: &Path) -> bool {
    let mut head = [0u8; 2];
    File::open(path)
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut head))
        .is_ok()
        && head[0] == 0xFF
        && head[1] & 0xF7 == 0xF0
}

/// True when an `.aac` file actually carries a LOAS/LATM stream.
pub fn is_latm_aac(path: &Path) -> bool {
    let mut head = [0u8; 2];
    File::open(path)
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut head))
        .is_ok()
        && head[0] == 0x56
        && head[1] & 0xE0 == 0xE0
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

pub fn decode(
    path: &Path,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<AudioBuffer<f32>, String> {
    let ext = extension(path);
    progress("Decoding with OxideAV", None);
    if is_ogg_celt(path) {
        return decode_celt(path);
    }
    match ext.as_str() {
        "mid" | "midi" => decode_midi(path),
        "wma" | "asf" => decode_wma(path),
        "dts" | "dtshd" => decode_dts(path),
        "ac4" => decode_ac4(path),
        "g722" => decode_g722(path),
        "tta" => decode_tta(path),
        "shn" => decode_shorten(path),
        "g711" | "pcmu" | "ulaw" => {
            decode_raw_codec(path, "pcm_mulaw", 8_000, 1, None, "G.711 µ-law")
        }
        "pcma" | "alaw" => decode_raw_codec(path, "pcm_alaw", 8_000, 1, None, "G.711 A-law"),
        "g723" | "g7231" => decode_g7231(path),
        "g728" => decode_raw_codec(path, "g728", 8_000, 1, Some(10), "G.728"),
        "g729" => decode_raw_codec(path, "g729", 8_000, 1, Some(10), "G.729"),
        "gsm" => decode_raw_codec(path, "gsm", 8_000, 1, Some(33), "GSM"),
        "ilbc" => decode_ilbc(path),
        "celt" => decode_celt(path),
        "latm" | "loas" | "aac" => decode_aac_stream(path),
        "ra" | "rm" | "rmvb" | "cook" => crate::realmedia::decode(path, progress),
        _ => decode_container(path, progress),
    }
}

fn decode_container(
    path: &Path,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<AudioBuffer<f32>, String> {
    let ext = extension(path);
    let file = File::open(path).map_err(|error| error.to_string())?;
    let mut reader = BufReader::new(file);
    let ctx = context();
    let container = ctx
        .containers
        .probe_input(&mut reader, Some(ext.as_str()))
        .map_err(|error| format!("OxideAV: {error}"))?;
    let mut demuxer = ctx
        .containers
        .open_demuxer(&container, Box::new(reader), &ctx.codecs)
        .map_err(|error| format!("OxideAV: {error}"))?;

    let streams = demuxer.streams().to_vec();
    let stream = streams
        .iter()
        .find(|stream| stream.params.media_type == MediaType::Audio)
        .ok_or_else(|| "OxideAV: no audio stream found".to_string())?;
    let stream_index = stream.index;
    let total_frames = duration_frames(stream);

    let mut decoder = ctx
        .codecs
        .first_decoder(&stream.params)
        .map_err(|error| format!("OxideAV: {error}"))?;

    let mut samples = Vec::new();
    let mut decoded_frames = 0u64;
    let mut last_reported = 0.0f32;
    loop {
        match demuxer.next_packet() {
            Ok(packet) => {
                if packet.stream_index != stream_index {
                    continue;
                }
                decoder
                    .send_packet(&packet)
                    .map_err(|error| format!("OxideAV: {error}"))?;
                drain_frames(&mut *decoder, &mut samples, &stream.params)?;
                if let Some(total) = total_frames.filter(|total| *total > 0) {
                    decoded_frames += packet_frames(&packet, stream.params.sample_rate);
                    let fraction = (decoded_frames as f32 / total as f32).clamp(0.0, 0.99);
                    if fraction - last_reported >= 0.01 {
                        progress("Decoding", Some(fraction));
                        last_reported = fraction;
                    }
                }
            }
            Err(oxideav_core::Error::Eof) => {
                let _ = decoder.flush();
                drain_frames(&mut *decoder, &mut samples, &stream.params)?;
                break;
            }
            Err(error) => return Err(format!("OxideAV: {error}")),
        }
    }

    finish(samples, decoder.as_ref(), &stream.params)
}

fn resolved_params(decoder: &dyn Decoder, fallback: &CodecParameters) -> CodecParameters {
    let mut params = decoder.output_params().unwrap_or_else(|| fallback.clone());
    if params.sample_format.is_none() {
        params.sample_format = fallback.sample_format.or(Some(OaSampleFormat::S16));
    }
    if params.channels.is_none() {
        params.channels = fallback.channels.or(Some(1));
    }
    if params.sample_rate.is_none() {
        params.sample_rate = fallback.sample_rate;
    }
    params
}

fn finish(
    samples: Vec<f32>,
    decoder: &dyn Decoder,
    fallback: &CodecParameters,
) -> Result<AudioBuffer<f32>, String> {
    if samples.is_empty() {
        return Err("No audio samples could be decoded".into());
    }
    let params = resolved_params(decoder, fallback);
    let channels = params.channels.unwrap_or(1) as usize;
    if channels == 0 {
        return Err("OxideAV: decoder reported zero channels".into());
    }
    let sample_rate = params
        .sample_rate
        .ok_or_else(|| "OxideAV: decoder did not report a sample rate".to_string())?;
    Ok(AudioBuffer {
        samples,
        sample_rate,
        channels: channel_layout(channels)?,
        format: SampleFormat::F32,
    })
}

fn drain_frames(
    decoder: &mut dyn Decoder,
    out: &mut Vec<f32>,
    fallback: &CodecParameters,
) -> Result<(), String> {
    loop {
        match decoder.receive_frame() {
            Ok(Frame::Audio(frame)) => {
                let params = resolved_params(decoder, fallback);
                append_audio_frame(&frame, &params, out);
            }
            Ok(Frame::StreamParams(_)) => {}
            Ok(_) => {}
            Err(oxideav_core::Error::NeedMore) | Err(oxideav_core::Error::Eof) => return Ok(()),
            Err(error) => return Err(format!("OxideAV: {error}")),
        }
    }
}

fn append_audio_frame(frame: &AudioFrame, params: &CodecParameters, out: &mut Vec<f32>) {
    let channels = params.channels.unwrap_or(1).max(1) as usize;
    let format = params.sample_format.unwrap_or(OaSampleFormat::S16);
    let samples = frame.samples as usize;
    if samples == 0 || frame.data.is_empty() {
        return;
    }

    if format.is_planar() {
        for index in 0..samples {
            for channel in 0..channels {
                let plane = frame.data.get(channel).or_else(|| frame.data.first());
                let value = plane
                    .and_then(|plane| read_sample(plane, format, index))
                    .unwrap_or(0.0);
                out.push(value);
            }
        }
    } else {
        let plane = &frame.data[0];
        for index in 0..samples * channels {
            out.push(read_sample(plane, format, index).unwrap_or(0.0));
        }
    }
}

fn read_sample(data: &[u8], format: OaSampleFormat, index: usize) -> Option<f32> {
    let width = format.bytes_per_sample();
    let start = index.checked_mul(width)?;
    let bytes = data.get(start..start + width)?;
    Some(match format {
        OaSampleFormat::U8 | OaSampleFormat::U8P => (bytes[0] as f32 - 128.0) / 128.0,
        OaSampleFormat::S8 => bytes[0] as i8 as f32 / 128.0,
        OaSampleFormat::S16 | OaSampleFormat::S16P => {
            i16::from_le_bytes([bytes[0], bytes[1]]) as f32 / 32_768.0
        }
        OaSampleFormat::S24 => {
            let value = i32::from_le_bytes([0, bytes[0], bytes[1], bytes[2]]) >> 8;
            value as f32 / 8_388_608.0
        }
        OaSampleFormat::S32 | OaSampleFormat::S32P => {
            i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32 / 2_147_483_648.0
        }
        OaSampleFormat::F32 | OaSampleFormat::F32P => {
            f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
        }
        OaSampleFormat::F64 | OaSampleFormat::F64P => f64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]) as f32,
        _ => 0.0,
    })
}

fn duration_frames(stream: &oxideav_core::StreamInfo) -> Option<u64> {
    let duration = stream.duration.filter(|duration| *duration > 0)?;
    let rate = stream.params.sample_rate?;
    let seconds = stream.time_base.seconds_of(duration);
    let frames = seconds * f64::from(rate);
    (frames > 0.0).then_some(frames.round() as u64)
}

fn packet_frames(packet: &Packet, sample_rate: Option<u32>) -> u64 {
    let Some(rate) = sample_rate else {
        return 0;
    };
    let Some(duration) = packet.duration else {
        return 0;
    };
    (packet.time_base.seconds_of(duration) * f64::from(rate)).round() as u64
}

fn decode_midi(path: &Path) -> Result<AudioBuffer<f32>, String> {
    let data = fs::read(path).map_err(|error| error.to_string())?;
    let mut params = CodecParameters::audio(CodecId::new("midi"));
    params.sample_rate = Some(44_100);
    params.channels = Some(2);
    params.sample_format = Some(OaSampleFormat::S16);
    let mut decoder = context()
        .codecs
        .first_decoder(&params)
        .map_err(|error| format!("MIDI decoder: {error}"))?;
    let packet = Packet::new(0, TimeBase::new(1, 44_100), data);
    decoder
        .send_packet(&packet)
        .map_err(|error| format!("MIDI decoder: {error}"))?;
    let _ = decoder.flush();
    let mut samples = Vec::new();
    drain_frames(&mut *decoder, &mut samples, &params)?;
    finish(samples, decoder.as_ref(), &params)
}

fn decode_g722(path: &Path) -> Result<AudioBuffer<f32>, String> {
    let data = fs::read(path).map_err(|error| error.to_string())?;
    let mut decoder = oxideav_g722::make_decoder(oxideav_g722::Mode::Mode1);
    let pcm = decoder.decode(&data);
    if pcm.is_empty() {
        return Err("No audio samples could be decoded".into());
    }
    let samples: Vec<f32> = pcm
        .into_iter()
        .map(|sample| sample as f32 / 32_768.0)
        .collect();
    Ok(AudioBuffer {
        samples,
        sample_rate: 16_000,
        channels: channel_layout(1)?,
        format: SampleFormat::F32,
    })
}

fn decode_tta(path: &Path) -> Result<AudioBuffer<f32>, String> {
    let data = fs::read(path).map_err(|error| error.to_string())?;
    let (info, pcm) =
        oxideav_tta::decode(&data).map_err(|error| format!("TTA decoder: {error}"))?;
    let scale = 1.0 / (1u64 << (info.bits_per_sample.saturating_sub(1))) as f32;
    let samples = pcm
        .into_iter()
        .map(|sample| sample as f32 * scale)
        .collect();
    Ok(AudioBuffer {
        samples,
        sample_rate: info.sample_rate,
        channels: channel_layout(info.channels as usize)?,
        format: SampleFormat::F32,
    })
}

fn decode_shorten(path: &Path) -> Result<AudioBuffer<f32>, String> {
    let data = fs::read(path).map_err(|error| error.to_string())?;
    let decoded = oxideav_shorten::decode_stream(&data)
        .map_err(|error| format!("Shorten decoder: {error}"))?;
    let channels = decoded.header.channels as usize;
    if channels == 0 || decoded.channels.is_empty() {
        return Err("Shorten: no audio channels".into());
    }
    let bits = match decoded.header.filetype {
        2 => 8,
        _ => 16,
    };
    let scale = 1.0 / (1u64 << (bits - 1)) as f32;
    let frames = decoded
        .channels
        .iter()
        .map(Vec::len)
        .min()
        .unwrap_or_default();
    let mut samples = Vec::with_capacity(frames * channels);
    for frame in 0..frames {
        for channel in 0..channels {
            samples.push(decoded.channels[channel][frame] as f32 * scale);
        }
    }
    Ok(AudioBuffer {
        samples,
        sample_rate: shorten_sample_rate(&decoded.verbatim),
        channels: channel_layout(channels)?,
        format: SampleFormat::F32,
    })
}

/// Shorten has no sampling-rate field in its stream header; the rate is
/// carried by the verbatim host-format header (usually RIFF/WAVE). Fall
/// back to 44.1 kHz for bare streams.
fn shorten_sample_rate(verbatim: &[u8]) -> u32 {
    if verbatim.len() >= 28 && (&verbatim[0..4] == b"RIFF" && &verbatim[8..12] == b"WAVE") {
        return u32::from_le_bytes([verbatim[24], verbatim[25], verbatim[26], verbatim[27]]);
    }
    44_100
}

fn decode_raw_codec(
    path: &Path,
    codec: &str,
    sample_rate: u32,
    channels: u16,
    frame_bytes: Option<usize>,
    label: &str,
) -> Result<AudioBuffer<f32>, String> {
    let mut params = CodecParameters::audio(CodecId::new(codec));
    params.sample_rate = Some(sample_rate);
    params.channels = Some(channels);
    params.sample_format = Some(OaSampleFormat::S16);
    let mut decoder = context()
        .codecs
        .first_decoder(&params)
        .map_err(|error| format!("{label} decoder: {error}"))?;
    let data = fs::read(path).map_err(|error| error.to_string())?;
    let mut offset = 0usize;
    let mut samples = Vec::new();
    while offset < data.len() {
        let end = match frame_bytes {
            Some(size) if size > 0 => (offset + size).min(data.len()),
            _ => data.len(),
        };
        let packet = Packet::new(
            0,
            TimeBase::new(1, sample_rate as i64),
            data[offset..end].to_vec(),
        );
        decoder
            .send_packet(&packet)
            .map_err(|error| format!("{label} decoder: {error}"))?;
        drain_frames(&mut *decoder, &mut samples, &params)?;
        offset = end;
    }
    let _ = decoder.flush();
    drain_frames(&mut *decoder, &mut samples, &params)?;
    finish(samples, decoder.as_ref(), &params)
}

fn decode_celt(path: &Path) -> Result<AudioBuffer<f32>, String> {
    if is_ogg_celt(path) {
        decode_ogg_celt(path)
    } else {
        decode_raw_celt(path)
    }
}

fn decode_ogg_celt(path: &Path) -> Result<AudioBuffer<f32>, String> {
    let file = File::open(path).map_err(|error| error.to_string())?;
    let decoded = celt::decode_ogg(BufReader::new(file))
        .map_err(|error| format!("CELT container: {error}"))?;
    if decoded.samples.is_empty() {
        return Err("No audio samples could be decoded".into());
    }
    Ok(AudioBuffer {
        samples: decoded
            .samples
            .iter()
            .map(|&sample| f32::from(sample) / 32_768.0)
            .collect(),
        sample_rate: decoded.sample_rate(),
        channels: channel_layout(decoded.channels() as usize)?,
        format: SampleFormat::F32,
    })
}

fn decode_raw_celt(path: &Path) -> Result<AudioBuffer<f32>, String> {
    let data = fs::read(path).map_err(|error| error.to_string())?;
    if data.starts_with(CELT_MAGIC) {
        return decode_framed_celt(&data);
    }
    decode_legacy_raw_celt(&data)
}

/// Raw `.celt` files written by the converter start with the CELT
/// identification header, followed by the total number of input samples
/// (per channel, little-endian `u64`), then one `u16` length-prefixed packet
/// per frame. CELT packets are not self-delimiting, so this framing is what
/// lets a raw file carry any bitrate or frame size.
fn decode_framed_celt(data: &[u8]) -> Result<AudioBuffer<f32>, String> {
    use celt::CeltHeader;

    const PREFIX: usize = celt::CELT_HEADER_SIZE + 8;
    if data.len() < PREFIX {
        return Err("CELT: truncated raw header".into());
    }
    let header = CeltHeader::from_bytes(&data[..celt::CELT_HEADER_SIZE])
        .map_err(|error| format!("CELT header: {error}"))?;
    let total_samples = u64::from_le_bytes(data[60..68].try_into().unwrap());
    let channels = header.channels as usize;
    let config = celt::DecoderConfig::new(header.sample_rate, header.channels, header.frame_size);
    let mut decoder =
        celt::Decoder::new(config).map_err(|error| format!("CELT decoder: {error}"))?;
    let mut pcm = vec![0i16; header.frame_size * channels];
    let mut samples = Vec::new();
    let mut offset = PREFIX;
    while offset + 2 <= data.len() {
        let len = usize::from(u16::from_le_bytes([data[offset], data[offset + 1]]));
        offset += 2;
        let end = offset
            .checked_add(len)
            .filter(|end| *end <= data.len())
            .ok_or_else(|| "CELT: truncated packet".to_string())?;
        if len == 0 {
            offset = end;
            continue;
        }
        let decoded = decoder
            .decode(&data[offset..end], &mut pcm)
            .map_err(|error| format!("CELT decoder: {error}"))?;
        samples.extend_from_slice(&pcm[..decoded * channels]);
        offset = end;
    }
    let lookahead = decoder.lookahead();
    if lookahead > 0 && samples.len() >= lookahead * channels {
        samples.drain(..lookahead * channels);
    }
    if total_samples > 0 {
        let wanted = (total_samples.min(usize::MAX as u64) as usize).saturating_mul(channels);
        samples.truncate(wanted);
    }
    if samples.is_empty() {
        return Err("No audio samples could be decoded".into());
    }
    Ok(AudioBuffer {
        samples: samples
            .into_iter()
            .map(|sample| f32::from(sample) / 32_768.0)
            .collect(),
        sample_rate: header.sample_rate,
        channels: channel_layout(channels)?,
        format: SampleFormat::F32,
    })
}

fn decode_legacy_raw_celt(data: &[u8]) -> Result<AudioBuffer<f32>, String> {
    // Legacy raw CELT files carry no geometry. The converter used to write
    // the standard 48 kHz / 960-sample custom mode at 128 kbps, i.e. 320
    // bytes per frame; keep decoding that layout for old files.
    let channels = 2usize;
    let config = celt::DecoderConfig::new(CELT_SAMPLE_RATE, channels as u16, CELT_FRAME_SIZE);
    let mut decoder =
        celt::Decoder::new(config).map_err(|error| format!("CELT decoder: {error}"))?;
    let mut pcm = vec![0i16; CELT_FRAME_SIZE * channels];
    let mut samples = Vec::with_capacity(data.len() * 4);
    for chunk in data.chunks(320) {
        let decoded = decoder
            .decode(chunk, &mut pcm)
            .map_err(|error| format!("CELT decoder: {error}"))?;
        samples.extend(
            pcm[..decoded * channels]
                .iter()
                .map(|&sample| f32::from(sample) / 32_768.0),
        );
    }
    if samples.is_empty() {
        return Err("No audio samples could be decoded".into());
    }
    Ok(AudioBuffer {
        samples,
        sample_rate: CELT_SAMPLE_RATE,
        channels: channel_layout(channels)?,
        format: SampleFormat::F32,
    })
}

fn decode_wma(path: &Path) -> Result<AudioBuffer<f32>, String> {
    let data = fs::read(path).map_err(|error| error.to_string())?;
    let (stream, packets) = parse_asf_wma(&data)?;

    let version = if stream.codec_tag == 0x0160 {
        "wma1"
    } else {
        "wma2"
    };
    let mut params = CodecParameters::audio(CodecId::new(version));
    params.sample_rate = Some(stream.sample_rate);
    params.channels = Some(stream.channels);
    params.bit_rate = Some(u64::from(stream.bit_rate));
    params.sample_format = Some(OaSampleFormat::F32);
    params.extradata = stream.extra;
    let mut decoder = context()
        .codecs
        .first_decoder(&params)
        .map_err(|error| format!("WMA decoder: {error}"))?;

    let mut samples = Vec::new();
    for (pts_ms, payload) in packets {
        let time_base = TimeBase::new(1, 1_000);
        let packet = Packet::new(0, time_base, payload).with_pts(pts_ms as i64);
        decoder
            .send_packet(&packet)
            .map_err(|error| format!("WMA decoder: {error}"))?;
        drain_frames(&mut *decoder, &mut samples, &params)?;
    }
    let _ = decoder.flush();
    drain_frames(&mut *decoder, &mut samples, &params)?;
    finish(samples, decoder.as_ref(), &params)
}

struct AsfWmaStream {
    number: u8,
    codec_tag: u16,
    channels: u16,
    sample_rate: u32,
    bit_rate: u32,
    extra: Vec<u8>,
}

fn parse_guid(data: &[u8], offset: usize) -> Option<[u8; 16]> {
    data.get(offset..offset + 16)
        .map(|slice| slice.try_into().unwrap())
}

fn read_u16(data: &[u8], offset: usize) -> Option<u16> {
    data.get(offset..offset + 2)
        .map(|slice| u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    data.get(offset..offset + 4)
        .map(|slice| u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64(data: &[u8], offset: usize) -> Option<u64> {
    data.get(offset..offset + 8).map(|slice| {
        u64::from_le_bytes([
            slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
        ])
    })
}

fn parse_asf_wma(data: &[u8]) -> Result<(AsfWmaStream, Vec<(u64, Vec<u8>)>), String> {
    const HEADER_GUID: [u8; 16] = [
        0x30, 0x26, 0xb2, 0x75, 0x8e, 0x66, 0xcf, 0x11, 0xa6, 0xd9, 0x00, 0xaa, 0x00, 0x62, 0xce,
        0x6c,
    ];
    const FILE_GUID: [u8; 16] = [
        0xa1, 0xdc, 0xab, 0x8c, 0x47, 0xa9, 0xcf, 0x11, 0x8e, 0xe4, 0x00, 0xc0, 0x0c, 0x20, 0x53,
        0x65,
    ];
    const STREAM_GUID: [u8; 16] = [
        0x91, 0x07, 0xdc, 0xb7, 0xb7, 0xa9, 0xcf, 0x11, 0x8e, 0xe6, 0x00, 0xc0, 0x0c, 0x20, 0x53,
        0x65,
    ];
    const AUDIO_STREAM_GUID: [u8; 16] = [
        0x40, 0x9e, 0x69, 0xf8, 0x4d, 0x5b, 0xcf, 0x11, 0xa8, 0xfd, 0x00, 0x80, 0x5f, 0x5c, 0x44,
        0x2b,
    ];
    const DATA_GUID: [u8; 16] = [
        0x36, 0x26, 0xb2, 0x75, 0x8e, 0x66, 0xcf, 0x11, 0xa6, 0xd9, 0x00, 0xaa, 0x00, 0x62, 0xce,
        0x6c,
    ];

    if parse_guid(data, 0) != Some(HEADER_GUID) {
        return Err("ASF: missing header object".into());
    }
    let header_size = read_u64(data, 16).ok_or("ASF: truncated header")? as usize;
    if header_size > data.len() || header_size < 30 {
        return Err("ASF: invalid header size".into());
    }

    let mut packet_size = 0usize;
    let mut preroll_ms = 0u64;
    let mut stream = None;
    let mut data_end = data.len();
    let mut position = 30usize;
    while position + 24 <= header_size {
        let guid = parse_guid(data, position).ok_or("ASF: truncated object")?;
        let size = read_u64(data, position + 16).ok_or("ASF: truncated object")? as usize;
        if size < 24 || position + size > header_size {
            return Err("ASF: invalid object size".into());
        }
        if guid == FILE_GUID {
            packet_size = read_u32(data, position + 96).unwrap_or(0) as usize;
            preroll_ms = u64::from(read_u32(data, position + 80).unwrap_or(0));
        } else if guid == STREAM_GUID {
            let stream_type = parse_guid(data, position + 24).ok_or("ASF: truncated stream")?;
            if stream_type == AUDIO_STREAM_GUID {
                let type_len = read_u32(data, position + 64).unwrap_or(0) as usize;
                let flags = read_u16(data, position + 72).unwrap_or(0);
                let type_data = position + 78;
                if type_data + type_len <= data.len() && type_len >= 18 {
                    let codec_tag = read_u16(data, type_data).unwrap_or(0);
                    let channels = read_u16(data, type_data + 2).unwrap_or(2);
                    let sample_rate = read_u32(data, type_data + 4).unwrap_or(44_100);
                    let bit_rate = read_u32(data, type_data + 8).unwrap_or(0) * 8;
                    let extra_size = read_u16(data, type_data + 16).unwrap_or(0) as usize;
                    let extra_start = type_data + 18;
                    let extra_len = extra_size.min(type_len.saturating_sub(18));
                    let extra = data
                        .get(extra_start..extra_start + extra_len)
                        .unwrap_or_default()
                        .to_vec();
                    if !matches!(codec_tag, 0x0160 | 0x0161) {
                        position += size;
                        continue;
                    }
                    stream = Some(AsfWmaStream {
                        number: (flags & 0x7f) as u8,
                        codec_tag,
                        channels,
                        sample_rate,
                        bit_rate,
                        extra,
                    });
                }
            }
        }
        position += size;
    }

    // Data object follows the header object.
    let data_object = header_size;
    if parse_guid(data, data_object) != Some(DATA_GUID) {
        return Err("ASF: missing data object".into());
    }
    let data_object_size = read_u64(data, data_object + 16).unwrap_or(0) as usize;
    let data_offset = data_object + 50;
    if data_object_size >= 50 {
        data_end = (data_object + data_object_size).min(data.len());
    }

    let stream = stream.ok_or("ASF: no audio stream found")?;
    if packet_size == 0 || packet_size > data.len() {
        return Err("ASF: invalid packet size".into());
    }

    let mut packets = Vec::new();
    let mut object_number: Option<u32> = None;
    let mut object_size = 0usize;
    let mut object_pts = 0u64;
    let mut object_buffer = Vec::new();
    let mut object_received = 0usize;

    let mut offset = data_offset;
    while offset + packet_size <= data_end {
        let packet = &data[offset..offset + packet_size];
        offset += packet_size;

        let mut cursor = 0usize;
        let mut length_flags = packet[0];
        if length_flags & 0x80 != 0 {
            // Standard ASF ECC prefix is 0x82 00 00.
            let ec_length = (length_flags & 0x0f) as usize;
            cursor = 1 + ec_length;
            if cursor >= packet.len() {
                continue;
            }
            length_flags = packet[cursor];
            cursor += 1;
        }
        if cursor >= packet.len() {
            continue;
        }
        let property_flags = packet[cursor];
        cursor += 1;

        let packet_length = read_variable(
            packet,
            &mut cursor,
            (length_flags >> 5) & 3,
            packet_size as u32,
        )?;
        let _sequence = read_variable(packet, &mut cursor, (length_flags >> 1) & 3, 0)?;
        let padding = read_variable(packet, &mut cursor, (length_flags >> 3) & 3, 0)? as usize;
        let _send_time = read_u32(packet, cursor).unwrap_or(0);
        cursor += 4;
        let _duration = read_u16(packet, cursor).unwrap_or(0);
        cursor += 2;

        let mut segments = 1usize;
        let mut segment_flags = 0u8;
        if length_flags & 0x01 != 0 {
            segment_flags = *packet.get(cursor).unwrap_or(&0);
            cursor += 1;
            segments = (segment_flags & 0x3f) as usize;
            if segments == 0 {
                segments = 1;
            }
        }

        let payload_limit = packet_length.min(packet.len() as u32) as usize;
        let payload_end = payload_limit.saturating_sub(padding);
        for _ in 0..segments {
            if cursor >= payload_end {
                break;
            }
            let stream_byte = packet[cursor];
            cursor += 1;
            let media_object = read_variable(packet, &mut cursor, (property_flags >> 4) & 3, 0)?;
            let offset_in_object =
                read_variable(packet, &mut cursor, (property_flags >> 2) & 3, 0)? as usize;
            let replicated = read_variable(packet, &mut cursor, property_flags & 3, 0)? as usize;
            if replicated < 8 {
                return Err("ASF: replicated-data sub-payload mode is not supported".into());
            }
            let object_bytes = read_u32(packet, cursor).unwrap_or(0) as usize;
            let timestamp = read_u32(packet, cursor + 4).unwrap_or(0);
            cursor = cursor.saturating_add(replicated);

            let fragment_size = if length_flags & 0x01 != 0 {
                read_variable(packet, &mut cursor, (segment_flags >> 6) & 3, 0)? as usize
            } else {
                payload_end.saturating_sub(cursor)
            };
            let fragment_end = cursor.saturating_add(fragment_size).min(payload_end);
            let fragment = &packet[cursor..fragment_end];
            cursor = fragment_end;

            if stream_byte & 0x7f != stream.number {
                continue;
            }

            if object_number != Some(media_object) {
                object_number = Some(media_object);
                object_size = object_bytes;
                object_pts = u64::from(timestamp).saturating_sub(preroll_ms);
                object_received = 0;
                object_buffer.clear();
                object_buffer.resize(object_size, 0);
            }
            if object_size == 0 || offset_in_object >= object_size {
                continue;
            }
            let copy = fragment
                .len()
                .min(object_size.saturating_sub(offset_in_object));
            object_buffer[offset_in_object..offset_in_object + copy]
                .copy_from_slice(&fragment[..copy]);
            object_received = object_received.saturating_add(copy);
            if object_received >= object_size {
                packets.push((object_pts, object_buffer.clone()));
                object_number = None;
                object_received = 0;
            }
        }
    }

    Ok((stream, packets))
}

fn read_variable(
    data: &[u8],
    cursor: &mut usize,
    width_code: u8,
    default: u32,
) -> Result<u32, String> {
    let value = match width_code {
        1 => {
            let value = *data.get(*cursor).ok_or("ASF: truncated field")? as u32;
            *cursor += 1;
            value
        }
        2 => {
            let value = read_u16(data, *cursor).ok_or("ASF: truncated field")? as u32;
            *cursor += 2;
            value
        }
        3 => {
            let value = read_u32(data, *cursor).ok_or("ASF: truncated field")?;
            *cursor += 4;
            value
        }
        _ => default,
    };
    Ok(value)
}

fn decode_dts(path: &Path) -> Result<AudioBuffer<f32>, String> {
    let data = fs::read(path).map_err(|error| error.to_string())?;
    let mut offset = 0usize;
    let mut decoder: Option<Box<dyn Decoder>> = None;
    let mut params = CodecParameters::audio(CodecId::new("dts"));
    params.sample_format = Some(OaSampleFormat::F32);
    let mut samples = Vec::new();
    while offset + 12 <= data.len() {
        let header = match oxideav_dts::parse_frame_header(&data[offset..]) {
            Ok(header) => header,
            Err(_) => {
                offset += 1;
                continue;
            }
        };
        let size = header.frame_size_container_bytes(header.sync_word_encoding) as usize;
        if size < 12 || offset + size > data.len() {
            offset += 1;
            continue;
        }
        if decoder.is_none() {
            params.sample_rate = header.sample_rate_hz();
            params.channels = header.channel_count().map(u16::from);
            decoder = Some(
                context()
                    .codecs
                    .first_decoder(&params)
                    .map_err(|error| format!("DTS decoder: {error}"))?,
            );
        }
        let packet = Packet::new(
            0,
            TimeBase::new(1, i64::from(params.sample_rate.unwrap_or(48_000))),
            data[offset..offset + size].to_vec(),
        );
        let decoder = decoder.as_mut().unwrap();
        decoder
            .send_packet(&packet)
            .map_err(|error| format!("DTS decoder: {error}"))?;
        drain_frames(&mut **decoder, &mut samples, &params)?;
        offset += size;
    }
    let mut decoder = decoder.ok_or("DTS: no sync frame found")?;
    let _ = decoder.flush();
    drain_frames(&mut *decoder, &mut samples, &params)?;
    finish(samples, decoder.as_ref(), &params)
}

fn decode_aac_stream(path: &Path) -> Result<AudioBuffer<f32>, String> {
    let data = fs::read(path).map_err(|error| error.to_string())?;
    let mut params = CodecParameters::audio(CodecId::new("aac"));
    params.sample_rate = Some(44_100);
    params.channels = Some(2);
    params.sample_format = Some(OaSampleFormat::F32);
    let mut decoder = context()
        .codecs
        .first_decoder(&params)
        .map_err(|error| format!("AAC decoder: {error}"))?;
    let mut samples = Vec::new();

    // ADTS frames are self-contained; a LOAS packet must carry the
    // StreamMuxConfig frame that opens a group, because the OxideAV LOAS
    // driver does not currently thread `useSameStreamMux` across packets.
    let mut group = Vec::new();
    let mut offset = 0usize;
    while offset + 3 <= data.len() {
        if data[offset] == 0xFF && data[offset + 1] & 0xF0 == 0xF0 {
            if offset + 7 > data.len() {
                break;
            }
            let len = ((usize::from(data[offset + 3]) & 0x03) << 11)
                | (usize::from(data[offset + 4]) << 3)
                | (usize::from(data[offset + 5]) >> 5);
            if len < 7 || offset + len > data.len() {
                offset += 1;
                continue;
            }
            let packet = Packet::new(
                0,
                TimeBase::new(1, 44_100),
                data[offset..offset + len].to_vec(),
            );
            decoder
                .send_packet(&packet)
                .map_err(|error| format!("AAC decoder: {error}"))?;
            drain_frames(&mut *decoder, &mut samples, &params)?;
            offset += len;
        } else if data[offset] == 0x56 && data[offset + 1] & 0xE0 == 0xE0 {
            let len = ((usize::from(data[offset + 1]) & 0x1F) << 8) | usize::from(data[offset + 2]);
            let total = len + 3;
            if offset + total > data.len() {
                offset += 1;
                continue;
            }
            let starts_config = data.get(offset + 3).is_some_and(|byte| byte & 0x80 == 0);
            if starts_config && !group.is_empty() {
                let packet = Packet::new(0, TimeBase::new(1, 44_100), std::mem::take(&mut group));
                decoder
                    .send_packet(&packet)
                    .map_err(|error| format!("AAC decoder: {error}"))?;
                drain_frames(&mut *decoder, &mut samples, &params)?;
            }
            group.extend_from_slice(&data[offset..offset + total]);
            offset += total;
        } else {
            offset += 1;
        }
    }
    if !group.is_empty() {
        let packet = Packet::new(0, TimeBase::new(1, 44_100), group);
        decoder
            .send_packet(&packet)
            .map_err(|error| format!("AAC decoder: {error}"))?;
        drain_frames(&mut *decoder, &mut samples, &params)?;
    }
    let _ = decoder.flush();
    drain_frames(&mut *decoder, &mut samples, &params)?;
    finish(samples, decoder.as_ref(), &params)
}

fn decode_ac4(path: &Path) -> Result<AudioBuffer<f32>, String> {
    let data = fs::read(path).map_err(|error| error.to_string())?;
    let mut params = CodecParameters::audio(CodecId::new("ac4"));
    params.sample_rate = Some(48_000);
    params.channels = Some(2);
    params.sample_format = Some(OaSampleFormat::F32);
    let mut decoder = context()
        .codecs
        .first_decoder(&params)
        .map_err(|error| format!("AC-4 decoder: {error}"))?;
    let mut samples = Vec::new();
    let mut offset = 0usize;
    while let Some(frame) = oxideav_ac4::sync::find_sync_frame(&data[offset..]) {
        let start = offset + frame.sync_offset;
        let end = start + frame.total_len;
        let packet = Packet::new(0, TimeBase::new(1, 48_000), data[start..end].to_vec());
        decoder
            .send_packet(&packet)
            .map_err(|error| format!("AC-4 decoder: {error}"))?;
        drain_frames(&mut *decoder, &mut samples, &params)?;
        offset = end;
    }
    let _ = decoder.flush();
    drain_frames(&mut *decoder, &mut samples, &params)?;
    finish(samples, decoder.as_ref(), &params)
}

fn decode_g7231(path: &Path) -> Result<AudioBuffer<f32>, String> {
    // The first two bits of every frame are the rate discriminator.
    // 6.3 kbit/s frames are 24 bytes, 5.3 kbit/s frames are 20.
    let data = fs::read(path).map_err(|error| error.to_string())?;
    let frame_bytes = match data.first() {
        Some(byte) if byte >> 6 == 0b01 => 20,
        _ => 24,
    };
    decode_raw_codec(path, "g723_1", 8_000, 1, Some(frame_bytes), "G.723.1")
}

fn decode_ilbc(path: &Path) -> Result<AudioBuffer<f32>, String> {
    let size = fs::metadata(path)
        .map(|meta| meta.len() as usize)
        .unwrap_or(0);
    let frame_bytes = if size % 38 == 0 { 38 } else { 50 };
    decode_raw_codec(path, "ilbc", 8_000, 1, Some(frame_bytes), "iLBC")
}

pub(crate) fn channel_layout(channels: usize) -> Result<ChannelLayout, String> {
    match channels {
        1 => Ok(ChannelLayout::Mono),
        2 => Ok(ChannelLayout::Stereo),
        4 => Ok(ChannelLayout::Quad),
        6 => Ok(ChannelLayout::Surround51),
        8 => Ok(ChannelLayout::Surround71),
        12 => Ok(ChannelLayout::Atmos714),
        other => Err(format!("Unsupported channel count: {other}")),
    }
}

// ─────────────────────────── encoding ───────────────────────────

/// Interleaved f32 samples converted for an oxideav encoder.
pub(crate) fn encode_packets(
    audio: &AudioBuffer<f32>,
    output: &Path,
    codec: &str,
    sample_rate: u32,
    channels: u16,
    bit_rate: Option<u32>,
    input_format: OaSampleFormat,
    frame_samples: usize,
    options: &[(&str, &str)],
) -> Result<(), String> {
    let audio = match channels {
        1 => downmix_to_mono(audio),
        2 => downmix_to_stereo(audio),
        _ => audio.clone(),
    };
    let audio = if audio.sample_rate != sample_rate {
        resample_linear(&audio, sample_rate)
    } else {
        audio
    };

    let mut params = CodecParameters::audio(CodecId::new(codec));
    params.sample_rate = Some(audio.sample_rate);
    params.channels = Some(audio.channels.channel_count() as u16);
    params.sample_format = Some(input_format);
    params.bit_rate = bit_rate.map(|rate| u64::from(rate) * 1_000);
    for (key, value) in options {
        params.options.insert(*key, (*value).to_string());
    }

    let mut encoder = context()
        .codecs
        .first_encoder(&params)
        .map_err(|error| format!("{codec} encoder: {error}"))?;

    let encoded = interleave_as(
        audio.samples.as_slice(),
        audio.channels.channel_count(),
        input_format,
    );
    let frame_bytes = input_format.bytes_per_sample() * usize::from(params.channels.unwrap_or(1));
    let chunk_bytes = frame_samples.max(1) * frame_bytes;
    let mut out = Vec::new();
    let mut pts = 0i64;
    let mut offset = 0usize;
    while offset < encoded.len() {
        let end = (offset + chunk_bytes).min(encoded.len());
        let mut chunk = encoded[offset..end].to_vec();
        // Most OxideAV encoders require a complete fixed-size frame.
        chunk.resize(chunk_bytes, 0);
        let data = frame_planes(
            &chunk,
            input_format,
            frame_samples,
            usize::from(params.channels.unwrap_or(1)),
        );
        let frame = Frame::Audio(AudioFrame {
            samples: frame_samples as u32,
            pts: Some(pts),
            data,
        });
        encoder
            .send_frame(&frame)
            .map_err(|error| format!("{codec} encoder: {error}"))?;
        pts += frame_samples as i64;
        drain_packets(&mut *encoder, &mut out)?;
        offset = end;
    }
    encoder
        .flush()
        .map_err(|error| format!("{codec} encoder: {error}"))?;
    drain_packets(&mut *encoder, &mut out)?;
    fs::write(output, out).map_err(|error| error.to_string())
}

fn frame_planes(
    interleaved: &[u8],
    format: OaSampleFormat,
    frames: usize,
    channels: usize,
) -> Vec<Vec<u8>> {
    let width = format.bytes_per_sample();
    if !format.is_planar() {
        return vec![interleaved.to_vec()];
    }
    let mut planes = Vec::with_capacity(channels);
    for channel in 0..channels {
        let mut plane = Vec::with_capacity(frames * width);
        for frame in 0..frames {
            let start = (frame * channels + channel) * width;
            if let Some(bytes) = interleaved.get(start..start + width) {
                plane.extend_from_slice(bytes);
            } else {
                plane.resize(plane.len() + width, 0);
            }
        }
        planes.push(plane);
    }
    planes
}

fn encode_celt(
    audio: &AudioBuffer<f32>,
    output: &Path,
    bitrate: u32,
    settings: &CeltSettings,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<(), String> {
    match settings.container {
        CeltContainer::Ogg => encode_celt_ogg(audio, output, bitrate, settings, progress),
        CeltContainer::Raw => encode_celt_raw(audio, output, bitrate, settings, progress),
    }
}

fn celt_config(bitrate: u32, settings: &CeltSettings) -> celt::EncoderConfig {
    celt::EncoderConfig {
        sample_rate: CELT_SAMPLE_RATE,
        channels: settings.channels,
        frame_size: settings.frame_size,
        bitrate: bitrate.clamp(8, 512) * 1_000,
        vbr: settings.vbr,
        // Standard CELT 0.11 decoders are built without the experimental
        // pitch postfilter (`--enable-experimental-postfilter`). The
        // `LongTerm` mode writes its extra signalling bits, which those
        // decoders misparse into noise or a "corrupted stream" error.
        // `ShortTerm` keeps normal inter-frame prediction but tells the
        // encoder not to emit the experimental postfilter fields.
        prediction: celt::Prediction::ShortTerm,
        ..celt::EncoderConfig::default()
    }
}

fn prepare_celt_audio(audio: &AudioBuffer<f32>, settings: &CeltSettings) -> AudioBuffer<f32> {
    let audio = match settings.channels {
        1 => downmix_to_mono(audio),
        _ => to_stereo(audio),
    };
    if audio.sample_rate != CELT_SAMPLE_RATE {
        resample_linear(&audio, CELT_SAMPLE_RATE)
    } else {
        audio
    }
}

fn celt_pcm(audio: &AudioBuffer<f32>) -> Vec<i16> {
    audio
        .samples
        .iter()
        .map(|&sample| (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16)
        .collect()
}

/// Encode CELT into an Ogg container using the historical (pre-Opus)
/// `CELT    ` mapping. `celt-rs` writes the identification and
/// Vorbis-comment headers, the pages and the final granule.
fn encode_celt_ogg(
    audio: &AudioBuffer<f32>,
    output: &Path,
    bitrate: u32,
    settings: &CeltSettings,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<(), String> {
    progress("Preparing CELT", None);
    let audio = prepare_celt_audio(audio, settings);
    let channels = audio.channels.channel_count();
    let total_frames = audio.samples.len() / channels;
    if total_frames == 0 {
        return Err("CELT encoder produced no frames".into());
    }

    let config = celt_config(bitrate, settings);
    let comments = celt::VorbisComments::new("TeMS Audio Converter");
    let file = File::create(output).map_err(|error| error.to_string())?;
    let mut encoder = celt::OggEncoder::with_comments(
        file,
        config,
        0x4365_6c74, // "Celt"
        comments,
    )
    .map_err(|error| format!("CELT encoder: {error}"))?;
    encoder.set_total_samples(Some(total_frames as u64));

    let pcm = celt_pcm(&audio);
    let frame_samples = settings.frame_size * channels;
    let mut offset = 0usize;
    while offset < pcm.len() {
        let end = (offset + frame_samples).min(pcm.len());
        encoder
            .write_pcm(&pcm[offset..end])
            .map_err(|error| format!("CELT encoder: {error}"))?;
        offset = end;
        let fraction = offset as f32 / pcm.len() as f32;
        progress("Encoding CELT", Some(fraction));
    }
    let (_, status) = encoder
        .finish_with_status()
        .map_err(|error| format!("CELT encoder: {error}"))?;
    if status.packets_encoded == 0 {
        return Err("CELT encoder produced no frames".into());
    }
    progress("Finalizing CELT", Some(1.0));
    Ok(())
}

/// Encode raw CELT packets with a small framing header so the stream can be
/// decoded without an Ogg container. The header is the standard CELT
/// identification packet, then the input length, then length-prefixed frames.
fn encode_celt_raw(
    audio: &AudioBuffer<f32>,
    output: &Path,
    bitrate: u32,
    settings: &CeltSettings,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<(), String> {
    use std::io::Write;

    progress("Preparing CELT", None);
    let audio = prepare_celt_audio(audio, settings);
    let channels = audio.channels.channel_count();
    let total_frames = audio.samples.len() / channels;
    if total_frames == 0 {
        return Err("CELT encoder produced no frames".into());
    }

    let config = celt_config(bitrate, settings);
    let mut encoder =
        celt::Encoder::new(config).map_err(|error| format!("CELT encoder: {error}"))?;
    encoder.set_total_samples(Some(total_frames as u64));

    let header = celt::CeltHeader::new(
        CELT_SAMPLE_RATE,
        settings.channels,
        settings.frame_size,
        encoder.mode_info().overlap,
    );
    let pcm = celt_pcm(&audio);
    let frame_samples = settings.frame_size * channels;
    let file = File::create(output).map_err(|error| error.to_string())?;
    let mut writer = std::io::BufWriter::new(file);
    writer
        .write_all(&header.to_bytes())
        .and_then(|()| writer.write_all(&(total_frames as u64).to_le_bytes()))
        .map_err(|error| error.to_string())?;

    let mut offset = 0usize;
    let mut packets = 0usize;
    let mut frame = vec![0i16; frame_samples];
    while offset < pcm.len() {
        let end = (offset + frame_samples).min(pcm.len());
        let valid = (end - offset) / channels;
        frame[..end - offset].copy_from_slice(&pcm[offset..end]);
        frame[end - offset..].fill(0);
        let packet = encoder
            .encode_frame_partial(&frame, valid)
            .map_err(|error| format!("CELT encoder: {error}"))?;
        let len = u16::try_from(packet.len())
            .map_err(|_| "CELT encoder: packet is too large".to_string())?;
        writer
            .write_all(&len.to_le_bytes())
            .and_then(|()| writer.write_all(packet))
            .map_err(|error| error.to_string())?;
        packets += 1;
        offset = end;
        let fraction = offset as f32 / pcm.len() as f32;
        progress("Encoding CELT", Some(fraction));
    }
    writer.flush().map_err(|error| error.to_string())?;
    if packets == 0 {
        return Err("CELT encoder produced no frames".into());
    }
    progress("Finalizing CELT", Some(1.0));
    Ok(())
}

fn encode_speex(audio: &AudioBuffer<f32>, output: &Path, bitrate: u32) -> Result<(), String> {
    let audio = downmix_to_stereo(audio);
    let audio = if audio.sample_rate != 16_000 {
        resample_linear(&audio, 16_000)
    } else {
        audio
    };
    let mut params = CodecParameters::audio(CodecId::new("speex"));
    params.sample_rate = Some(16_000);
    params.channels = Some(2);
    params.sample_format = Some(OaSampleFormat::S16);
    params.bit_rate = Some(u64::from(bitrate) * 1_000);
    params
        .options
        .insert("quality", (bitrate / 4).clamp(0, 10).to_string());
    let mut encoder = context()
        .codecs
        .first_encoder(&params)
        .map_err(|error| format!("Speex encoder: {error}"))?;

    let encoded = interleave_as(
        audio.samples.as_slice(),
        audio.channels.channel_count(),
        OaSampleFormat::S16,
    );
    let frame_samples = 320usize;
    let frame_bytes = 2 * 2 * frame_samples;
    let mut packets = Vec::new();
    let mut pts = 0i64;
    let mut offset = 0usize;
    while offset < encoded.len() {
        let end = (offset + frame_bytes).min(encoded.len());
        let mut chunk = encoded[offset..end].to_vec();
        chunk.resize(frame_bytes, 0);
        encoder
            .send_frame(&Frame::Audio(AudioFrame {
                samples: frame_samples as u32,
                pts: Some(pts),
                data: vec![chunk],
            }))
            .map_err(|error| format!("Speex encoder: {error}"))?;
        pts += frame_samples as i64;
        drain_packet_objects(&mut *encoder, &mut packets)?;
        offset = end;
    }
    encoder
        .flush()
        .map_err(|error| format!("Speex encoder: {error}"))?;
    drain_packet_objects(&mut *encoder, &mut packets)?;

    let stream = oxideav_core::StreamInfo {
        index: 0,
        time_base: TimeBase::new(1, 16_000),
        duration: None,
        start_time: None,
        params: encoder.output_params().clone(),
    };
    let file = File::create(output).map_err(|error| error.to_string())?;
    let mut muxer = context()
        .containers
        .open_muxer("ogg", Box::new(file), std::slice::from_ref(&stream))
        .map_err(|error| format!("Ogg muxer: {error}"))?;
    muxer
        .write_header()
        .map_err(|error| format!("Ogg muxer: {error}"))?;
    for packet in &packets {
        muxer
            .write_packet(packet)
            .map_err(|error| format!("Ogg muxer: {error}"))?;
    }
    muxer
        .write_trailer()
        .map_err(|error| format!("Ogg muxer: {error}"))
}

fn drain_packets(encoder: &mut dyn Encoder, out: &mut Vec<u8>) -> Result<(), String> {
    loop {
        match encoder.receive_packet() {
            Ok(packet) => out.extend_from_slice(&packet.data),
            Err(oxideav_core::Error::NeedMore) | Err(oxideav_core::Error::Eof) => return Ok(()),
            Err(error) => return Err(format!("encoder: {error}")),
        }
    }
}

pub(crate) fn encode_tta(audio: &AudioBuffer<f32>, output: &Path) -> Result<(), String> {
    let pcm = to_i32(audio);
    let encoded = oxideav_tta::encode(
        &pcm,
        audio.channels.channel_count() as u16,
        16,
        audio.sample_rate,
    )
    .map_err(|error| format!("TTA encoder: {error}"))?;
    fs::write(output, encoded).map_err(|error| error.to_string())
}

pub(crate) fn encode_shorten(audio: &AudioBuffer<f32>, output: &Path) -> Result<(), String> {
    let channels = audio.channels.channel_count();
    let channels_u16 = u16::try_from(channels).map_err(|error| error.to_string())?;
    let block_align = channels_u16
        .checked_mul(2)
        .ok_or_else(|| "Shorten: channel count is too large".to_string())?;
    let pcm = to_i32(audio);
    let data_size = u32::try_from(
        pcm.len()
            .checked_mul(2)
            .ok_or_else(|| "Shorten: audio data is too large for a WAV header".to_string())?,
    )
    .map_err(|error| error.to_string())?;
    let riff_size = data_size
        .checked_add(36)
        .ok_or_else(|| "Shorten: audio data is too large for a WAV header".to_string())?;
    let byte_rate = audio
        .sample_rate
        .checked_mul(u32::from(block_align))
        .ok_or_else(|| "Shorten: sample rate is too large for a WAV header".to_string())?;
    let mut verbatim = Vec::with_capacity(44);
    verbatim.extend_from_slice(b"RIFF");
    verbatim.extend_from_slice(&riff_size.to_le_bytes());
    verbatim.extend_from_slice(b"WAVEfmt ");
    verbatim.extend_from_slice(&16u32.to_le_bytes());
    verbatim.extend_from_slice(&1u16.to_le_bytes());
    verbatim.extend_from_slice(&channels_u16.to_le_bytes());
    verbatim.extend_from_slice(&audio.sample_rate.to_le_bytes());
    verbatim.extend_from_slice(&byte_rate.to_le_bytes());
    verbatim.extend_from_slice(&block_align.to_le_bytes());
    verbatim.extend_from_slice(&16u16.to_le_bytes());
    verbatim.extend_from_slice(b"data");
    verbatim.extend_from_slice(&data_size.to_le_bytes());
    let header = oxideav_shorten::ShortenStreamHeader {
        version: 2,
        filetype: 5,
        channels: channels as u32,
        blocksize: 256,
        maxlpcorder: 8,
        meanblocks: 4,
        skipbytes: verbatim.len() as u32,
    };
    let encoded = oxideav_shorten::encode_stream(&header, &pcm, &verbatim)
        .map_err(|error| format!("Shorten encoder: {error}"))?;
    fs::write(output, encoded).map_err(|error| error.to_string())
}

pub(crate) fn encode_wav_compressed(
    audio: &AudioBuffer<f32>,
    output: &Path,
    codec: &str,
) -> Result<(), String> {
    let audio = downmix_to_mono(audio);
    let audio = if audio.sample_rate != 8_000 {
        resample_linear(&audio, 8_000)
    } else {
        audio
    };
    let mut params = CodecParameters::audio(CodecId::new(codec));
    params.sample_rate = Some(audio.sample_rate);
    params.channels = Some(audio.channels.channel_count() as u16);
    params.sample_format = Some(OaSampleFormat::S16);
    let mut encoder = context()
        .codecs
        .first_encoder(&params)
        .map_err(|error| format!("{codec} encoder: {error}"))?;

    let encoded = interleave_as(
        audio.samples.as_slice(),
        audio.channels.channel_count(),
        OaSampleFormat::S16,
    );
    let frame_bytes = 2 * usize::from(params.channels.unwrap_or(1));
    let mut packets = Vec::new();
    let mut pts = 0i64;
    for chunk in encoded.chunks(1_024 * frame_bytes) {
        let frames = chunk.len() / frame_bytes;
        if frames == 0 {
            continue;
        }
        encoder
            .send_frame(&Frame::Audio(AudioFrame {
                samples: frames as u32,
                pts: Some(pts),
                data: vec![chunk.to_vec()],
            }))
            .map_err(|error| format!("{codec} encoder: {error}"))?;
        pts += frames as i64;
        drain_packet_objects(&mut *encoder, &mut packets)?;
    }
    encoder
        .flush()
        .map_err(|error| format!("{codec} encoder: {error}"))?;
    drain_packet_objects(&mut *encoder, &mut packets)?;

    let output_params = encoder.output_params();
    let stream = oxideav_core::StreamInfo {
        index: 0,
        time_base: TimeBase::new(1, i64::from(audio.sample_rate)),
        duration: None,
        start_time: None,
        params: output_params.clone(),
    };
    let file = File::create(output).map_err(|error| error.to_string())?;
    let mut muxer = context()
        .containers
        .open_muxer("wav", Box::new(file), std::slice::from_ref(&stream))
        .map_err(|error| format!("WAV muxer: {error}"))?;
    muxer
        .write_header()
        .map_err(|error| format!("WAV muxer: {error}"))?;
    for packet in &packets {
        muxer
            .write_packet(packet)
            .map_err(|error| format!("WAV muxer: {error}"))?;
    }
    muxer
        .write_trailer()
        .map_err(|error| format!("WAV muxer: {error}"))
}

fn drain_packet_objects(encoder: &mut dyn Encoder, out: &mut Vec<Packet>) -> Result<(), String> {
    loop {
        match encoder.receive_packet() {
            Ok(packet) => out.push(packet),
            Err(oxideav_core::Error::NeedMore) | Err(oxideav_core::Error::Eof) => return Ok(()),
            Err(error) => return Err(format!("encoder: {error}")),
        }
    }
}

fn interleave_as(samples: &[f32], channels: usize, format: OaSampleFormat) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * format.bytes_per_sample());
    for &sample in samples {
        match format {
            OaSampleFormat::S16 => {
                let value = (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
                out.extend_from_slice(&value.to_le_bytes());
            }
            OaSampleFormat::S32 => {
                let value = (sample.clamp(-1.0, 1.0) * 2_147_483_647.0).round() as i32;
                out.extend_from_slice(&value.to_le_bytes());
            }
            OaSampleFormat::F32 => out.extend_from_slice(&sample.to_le_bytes()),
            _ => {
                let value = (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
    }
    let _ = channels;
    out
}

fn to_i32(audio: &AudioBuffer<f32>) -> Vec<i32> {
    audio
        .samples
        .iter()
        .map(|sample| (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i32)
        .collect()
}

fn downmix_to_mono(audio: &AudioBuffer<f32>) -> AudioBuffer<f32> {
    let channels = audio.channels.channel_count();
    if channels == 1 {
        return audio.clone();
    }
    let samples = audio
        .samples
        .chunks(channels)
        .map(|frame| frame.iter().copied().sum::<f32>() / channels as f32)
        .collect();
    AudioBuffer {
        samples,
        sample_rate: audio.sample_rate,
        channels: ChannelLayout::Mono,
        format: SampleFormat::F32,
    }
}

fn to_stereo(audio: &AudioBuffer<f32>) -> AudioBuffer<f32> {
    if audio.channels.channel_count() == 1 {
        let mut samples = Vec::with_capacity(audio.samples.len() * 2);
        for &sample in &audio.samples {
            samples.push(sample);
            samples.push(sample);
        }
        return AudioBuffer {
            samples,
            sample_rate: audio.sample_rate,
            channels: ChannelLayout::Stereo,
            format: SampleFormat::F32,
        };
    }
    downmix_to_stereo(audio)
}

fn downmix_to_stereo(audio: &AudioBuffer<f32>) -> AudioBuffer<f32> {
    let channels = audio.channels.channel_count();
    if channels <= 2 {
        return audio.clone();
    }
    let mut samples = Vec::with_capacity(audio.samples.len() / channels * 2);
    for frame in audio.samples.chunks(channels) {
        let left = frame.first().copied().unwrap_or(0.0);
        let right = frame.get(1).copied().unwrap_or(left);
        let center = frame.get(2).copied().unwrap_or(0.0);
        samples.push((left + center * 0.707).clamp(-1.0, 1.0));
        samples.push((right + center * 0.707).clamp(-1.0, 1.0));
    }
    AudioBuffer {
        samples,
        sample_rate: audio.sample_rate,
        channels: ChannelLayout::Stereo,
        format: SampleFormat::F32,
    }
}

fn resample_linear(audio: &AudioBuffer<f32>, target_rate: u32) -> AudioBuffer<f32> {
    let channels = audio.channels.channel_count();
    let source_frames = audio.samples.len() / channels;
    let target_frames = ((source_frames as f64) * f64::from(target_rate)
        / f64::from(audio.sample_rate))
    .round() as usize;
    let mut samples = Vec::with_capacity(target_frames * channels);
    for index in 0..target_frames {
        let position = index as f64 * f64::from(audio.sample_rate) / f64::from(target_rate);
        let left = position.floor() as usize;
        let frac = (position - left as f64) as f32;
        let right = (left + 1).min(source_frames.saturating_sub(1));
        for channel in 0..channels {
            let a = audio.samples[left * channels + channel];
            let b = audio.samples[right * channels + channel];
            samples.push(a + (b - a) * frac);
        }
    }
    AudioBuffer {
        samples,
        sample_rate: target_rate,
        channels: audio.channels,
        format: SampleFormat::F32,
    }
}

/// Output extension for a format handled by this module.
pub fn output_extension(format: &str) -> Option<&'static str> {
    Some(match format {
        "AC-3" => "ac3",
        "E-AC-3" => "eac3",
        "DTS" => "dts",
        "MP1" => "mp1",
        "MP2" => "mp2",
        "TTA" => "tta",
        "Shorten" => "shn",
        "G.711 µ-law" | "G.711 A-law" => "wav",
        "G.722" => "g722",
        "G.723.1" => "g723",
        "G.728" => "g728",
        "G.729" => "g729",
        "GSM" => "gsm",
        "iLBC" => "ilbc",
        "CELT" => "celt",
        "Speex" => "spx",
        _ => return None,
    })
}

pub fn is_output_format(format: &str) -> bool {
    output_extension(format).is_some()
}

pub fn encode(
    audio: &AudioBuffer<f32>,
    output: &Path,
    format: &str,
    bitrate: u32,
    celt: &CeltSettings,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<(), String> {
    match format {
        "AC-3" => encode_packets(
            audio,
            output,
            "ac3",
            48_000,
            2,
            Some(bitrate.clamp(64, 640)),
            OaSampleFormat::S16,
            1_536,
            &[],
        ),
        "E-AC-3" => encode_packets(
            audio,
            output,
            "eac3",
            48_000,
            2,
            Some(bitrate.clamp(64, 640)),
            OaSampleFormat::S16,
            1_536,
            &[],
        ),
        "DTS" => encode_dts(audio, output, bitrate.clamp(192, 1_536)),
        "MP1" => encode_packets(
            audio,
            output,
            "mp1",
            44_100,
            2,
            Some(bitrate.clamp(32, 448)),
            OaSampleFormat::S16,
            384,
            &[],
        ),
        "MP2" => encode_packets(
            audio,
            output,
            "mp2",
            44_100,
            2,
            Some(bitrate.clamp(32, 384)),
            OaSampleFormat::S16P,
            1_152,
            &[],
        ),
        "TTA" => encode_tta(audio, output),
        "Shorten" => encode_shorten(audio, output),
        "G.711 µ-law" => encode_wav_compressed(audio, output, "pcm_mulaw"),
        "G.711 A-law" => encode_wav_compressed(audio, output, "pcm_alaw"),
        "G.722" => encode_g722(audio, output),
        "G.723.1" => encode_packets(
            audio,
            output,
            "g723_1",
            8_000,
            1,
            None,
            OaSampleFormat::S16,
            240,
            &[],
        ),
        "G.728" => encode_packets(
            audio,
            output,
            "g728",
            8_000,
            1,
            None,
            OaSampleFormat::S16,
            20,
            &[],
        ),
        "G.729" => encode_packets(
            audio,
            output,
            "g729",
            8_000,
            1,
            None,
            OaSampleFormat::S16,
            80,
            &[],
        ),
        "GSM" => encode_packets(
            audio,
            output,
            "gsm",
            8_000,
            1,
            None,
            OaSampleFormat::S16,
            160,
            &[],
        ),
        "iLBC" => encode_packets(
            audio,
            output,
            "ilbc",
            8_000,
            1,
            None,
            OaSampleFormat::S16,
            160,
            &[],
        ),
        "CELT" => encode_celt(audio, output, bitrate, celt, progress),
        "Speex" => encode_speex(audio, output, bitrate.clamp(8, 42)),
        other => Err(format!("Unsupported OxideAV output format: {other}")),
    }
}

fn encode_dts(audio: &AudioBuffer<f32>, output: &Path, bitrate: u32) -> Result<(), String> {
    let audio = downmix_to_stereo(audio);
    let audio = if audio.sample_rate != 48_000 {
        resample_linear(&audio, 48_000)
    } else {
        audio
    };
    let mut params = CodecParameters::audio(CodecId::new("dts"));
    params.sample_rate = Some(48_000);
    params.channels = Some(2);
    params.channel_layout = Some(oxideav_core::ChannelLayout::Stereo);
    params.sample_format = Some(OaSampleFormat::S16);
    params.bit_rate = Some(u64::from(bitrate) * 1_000);
    let mut encoder =
        oxideav_dts::make_encoder(&params).map_err(|error| format!("DTS encoder: {error}"))?;
    let encoded = interleave_as(&audio.samples, 2, OaSampleFormat::S16);
    let frame_samples = 512usize;
    let frame_bytes = frame_samples * 2 * 2;
    let mut out = Vec::new();
    let mut pts = 0i64;
    let mut offset = 0usize;
    while offset < encoded.len() {
        let end = (offset + frame_bytes).min(encoded.len());
        let mut chunk = encoded[offset..end].to_vec();
        chunk.resize(frame_bytes, 0);
        encoder
            .send_frame(&Frame::Audio(AudioFrame {
                samples: frame_samples as u32,
                pts: Some(pts),
                data: vec![chunk],
            }))
            .map_err(|error| format!("DTS encoder: {error}"))?;
        pts += frame_samples as i64;
        drain_packets(&mut *encoder, &mut out)?;
        offset = end;
    }
    encoder
        .flush()
        .map_err(|error| format!("DTS encoder: {error}"))?;
    drain_packets(&mut *encoder, &mut out)?;
    fs::write(output, out).map_err(|error| error.to_string())
}

fn encode_g722(audio: &AudioBuffer<f32>, output: &Path) -> Result<(), String> {
    let audio = downmix_to_mono(audio);
    let audio = if audio.sample_rate != 16_000 {
        resample_linear(&audio, 16_000)
    } else {
        audio
    };
    let mut encoder = oxideav_g722::make_encoder();
    let mut out = Vec::with_capacity(audio.samples.len() / 2 + 1);
    let samples: Vec<i32> = audio
        .samples
        .iter()
        .map(|sample| (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i32)
        .collect();
    for pair in samples.chunks(2) {
        let first = pair[0];
        let second = pair.get(1).copied().unwrap_or(first);
        out.push(encoder.encode_pair(first, second));
    }
    fs::write(output, out).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone() -> AudioBuffer<f32> {
        let rate = 44_100u32;
        let frames = rate as usize / 2;
        let mut samples = Vec::with_capacity(frames * 2);
        for frame in 0..frames {
            let value =
                (2.0 * std::f32::consts::PI * 440.0 * frame as f32 / rate as f32).sin() * 0.4;
            samples.push(value);
            samples.push(value);
        }
        AudioBuffer {
            samples,
            sample_rate: rate,
            channels: ChannelLayout::Stereo,
            format: SampleFormat::F32,
        }
    }

    #[test]
    fn celt_encoder_writes_an_ogg_container() {
        let audio = tone();
        let root = std::env::temp_dir().join(format!("tems-celt-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("tone.celt");
        let mut updates = Vec::new();
        encode(
            &audio,
            &path,
            "CELT",
            192,
            &CeltSettings::default(),
            &mut |stage, fraction| {
                updates.push((stage.to_string(), fraction));
            },
        )
        .unwrap();
        assert!(
            updates.iter().any(|(stage, _)| stage == "Encoding CELT"),
            "CELT encoding reported no encoding stage: {updates:?}"
        );
        let fractions: Vec<f32> = updates
            .iter()
            .filter_map(|(_, fraction)| *fraction)
            .collect();
        assert!(fractions.len() > 1, "no incremental CELT progress");
        assert!(
            fractions.windows(2).all(|pair| pair[1] >= pair[0]),
            "CELT progress went backwards: {fractions:?}"
        );
        assert_eq!(fractions.last().copied(), Some(1.0));
        let data = fs::read(&path).unwrap();
        assert_eq!(&data[..4], b"OggS");
        assert!(data.windows(8).any(|window| window == CELT_MAGIC));
        let header = celt::CeltHeader::from_bytes(
            &data[data
                .windows(8)
                .position(|window| window == CELT_MAGIC)
                .unwrap()..],
        )
        .unwrap();
        assert_eq!(header.sample_rate, CELT_SAMPLE_RATE);
        assert_eq!(header.frame_size, CELT_FRAME_SIZE);
        assert!(matches!(header.channels, 1 | 2));
        let decoded = decode(&path, &mut |_, _| {}).unwrap();
        assert!(decoded.samples.iter().any(|sample| sample.abs() > 0.001));
        if let Ok(copy) = std::env::var("CELT_TEST_OUTPUT") {
            fs::copy(&path, copy).unwrap();
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn celt_encoder_writes_raw_files_with_their_geometry() {
        let audio = tone();
        let root = std::env::temp_dir().join(format!("tems-celt-raw-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("tone.celt");
        let settings = CeltSettings {
            container: CeltContainer::Raw,
            channels: 1,
            frame_size: 480,
            vbr: true,
        };
        encode(&audio, &path, "CELT", 64, &settings, &mut |_, _| {}).unwrap();

        let data = fs::read(&path).unwrap();
        assert_eq!(&data[..8], CELT_MAGIC);
        let header = celt::CeltHeader::from_bytes(&data[..celt::CELT_HEADER_SIZE]).unwrap();
        assert_eq!(header.sample_rate, CELT_SAMPLE_RATE);
        assert_eq!(header.channels, 1);
        assert_eq!(header.frame_size, 480);

        let decoded = decode(&path, &mut |_, _| {}).unwrap();
        assert_eq!(decoded.sample_rate, CELT_SAMPLE_RATE);
        assert_eq!(decoded.channels, ChannelLayout::Mono);
        assert!(decoded.samples.iter().any(|sample| sample.abs() > 0.001));
        // 0.5 s at 48 kHz, after dropping the codec lookahead.
        assert!(
            (decoded.samples.len() as i64 - 24_000).abs() < 480,
            "unexpected raw CELT length: {}",
            decoded.samples.len()
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn oxideav_roundtrips_new_formats() {
        let audio = tone();
        let root = std::env::temp_dir().join(format!("tems-oxideav-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();

        for format in [
            "AC-3",
            "E-AC-3",
            "MP1",
            "MP2",
            "TTA",
            "Shorten",
            "G.711 µ-law",
            "G.711 A-law",
            "G.722",
            "G.723.1",
            "G.728",
            "G.729",
            "GSM",
            "iLBC",
            "CELT",
            "Speex",
        ] {
            let extension = output_extension(format).unwrap();
            let path = root.join(format!("tone.{extension}"));
            encode(
                &audio,
                &path,
                format,
                192,
                &CeltSettings::default(),
                &mut |_, _| {},
            )
            .unwrap_or_else(|error| panic!("{format} encode failed: {error}"));
            if format == "Shorten" {
                let bytes = fs::read(&path).unwrap();
                let decoded = oxideav_shorten::decode_stream(&bytes).unwrap();
                assert!(decoded.verbatim.starts_with(b"RIFF"));
                assert_eq!(&decoded.verbatim[8..12], b"WAVE");
                assert_eq!(shorten_sample_rate(&decoded.verbatim), audio.sample_rate);
            }
            assert!(
                fs::metadata(&path).unwrap().len() > 0,
                "{format} produced an empty file"
            );
            let decoded = decode(&path, &mut |_, _| {})
                .unwrap_or_else(|error| panic!("{format} decode failed: {error}"));
            assert!(
                decoded.samples.iter().any(|sample| sample.abs() > 0.001),
                "{format} decoded to silence"
            );
        }

        let _ = fs::remove_dir_all(root);
    }
}
