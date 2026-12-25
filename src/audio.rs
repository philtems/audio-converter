use std::{
    fs,
    io::{BufReader, Cursor, Read},
    path::{Path, PathBuf},
};

use crate::codec_options::{
    AacFdkOptions, AacTransport, AlacOptions, AudioBandwidth, BonkOptions, CodecOptions, FlacDepth,
    FlacOptions, OacApplication, OacOptions, OptimFrogOptions, OpusApplication, OpusOptions,
    RivetFlacOptions, SignalChoice, TaaDecodeOptions, TaaOptions, TemsMp3Format, TemsMp3Options,
    VorbisMode, VorbisOptions, VqfOptions,
};
use ape_decoder::{ApeDecoder, ApeInfo};
use fdk_aac_rs::encoder::{
    Aot, Bitrate, BitrateMode, ChannelMode, Encoder, EncoderError, Transport,
};
use oxiaudio_core::{AudioBuffer, ChannelLayout, SampleFormat};
use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
use symphonia::core::{
    audio::SampleBuffer,
    codecs::{CodecParameters, DecoderOptions, CODEC_TYPE_OPUS},
    formats::{FormatOptions, FormatReader, Track},
    io::MediaSourceStream,
    meta::MetadataOptions,
    probe::Hint,
};

pub fn convert_audio(
    input: &Path,
    output_dir: &str,
    relative_dir: Option<&Path>,
    format: &str,
    quality: &str,
    celt: &crate::codec_support::CeltSettings,
    options: &CodecOptions,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<(), String> {
    let balrogg_codec = match format {
        "MP3" | "MP3 (TeMS)" if options.balrogg_mp3 => Some(blr::Codec::Mp3),
        "OGG Vorbis" if options.balrogg_vorbis => Some(blr::Codec::Vorbis),
        "OPUS" if options.balrogg_opus => Some(blr::Codec::Opus),
        _ => None,
    };

    let decoded = decode_audio_with_options(input, &options.taa_decode, progress)?;
    let output = output_path(input, output_dir, relative_dir, format, celt)?;
    let bitrate = bitrate_from_quality(quality);

    match format {
        "OAC" => encode_oac(
            &decoded,
            &output,
            opus_bitrate_from_quality(quality),
            &options.oac,
            progress,
        )?,
        "MP3" => encode_mp3(&decoded, &output, bitrate, progress)?,
        "MP3 (TeMS)" => encode_mp3_tems(&decoded, &output, bitrate, &options.tems_mp3, progress)?,
        "FLAC" => {
            progress("Encoding FLAC", None);
            encode_flac(&decoded, &output, quality, &options.flac)?;
        }
        "FLAC (rivet-lossless)" => {
            progress("Encoding FLAC (rivet-lossless)", None);
            encode_flac_rivet(&decoded, &output, &options.rivet_flac)?;
        }
        "ALAC (rivet-lossless)" => {
            progress("Encoding ALAC (rivet-lossless)", None);
            encode_alac_rivet(&decoded, &output, &options.alac)?;
        }
        "AAC" => {
            progress("Encoding AAC", None);
            encode_aac(&decoded, &output, bitrate)?;
        }
        "AAC FDK" => encode_aac_fdk(&decoded, &output, quality, &options.aac_fdk, progress)?,
        "M4A" => {
            progress("Encoding M4A", None);
            encode_m4a(&decoded, &output)?;
        }
        "OGG Vorbis" => encode_vorbis(&decoded, &output, quality, &options.vorbis, progress)?,
        "OPUS" => encode_opus(
            &decoded,
            &output,
            opus_bitrate_from_quality(quality),
            &options.opus,
            progress,
        )?,
        "Cook" => crate::nihav::encode(&decoded, &output, "Cook", quality, progress)?,
        "MS ADPCM" => crate::nihav::encode(&decoded, &output, "MS ADPCM", quality, progress)?,
        "IMA ADPCM" => crate::nihav::encode(&decoded, &output, "IMA ADPCM", quality, progress)?,
        "FLV ADPCM" => crate::nihav::encode(&decoded, &output, "FLV ADPCM", quality, progress)?,
        "Bink Audio" => crate::nihav::encode(&decoded, &output, "Bink Audio", quality, progress)?,
        "WAV" => {
            progress("Encoding WAV", None);
            encode_wav(&decoded, &output)?;
        }
        "AIFF" => {
            progress("Encoding AIFF", None);
            encode_aiff(&decoded, &output)?;
        }
        "VQF" => encode_vqf(&decoded, &output, quality, &options.vqf, progress)?,
        "BONK" => encode_bonk(&decoded, &output, quality, &options.bonk, progress)?,
        "TAA" => encode_taa(&decoded, &output, quality, &options.taa, progress)?,
        "OptimFROG" => encode_optimfrog(&decoded, &output, &options.optimfrog, progress)?,
        other if crate::codec_support::is_output_format(other) => {
            progress(&format!("Encoding {other}"), None);
            let bitrate = oxideav_bitrate_from_quality(quality);
            crate::codec_support::encode(&decoded, &output, other, bitrate, celt, progress)?;
        }
        other => return Err(format!("Unsupported output format: {other}")),
    }

    if let Some(codec) = balrogg_codec {
        progress("Compressing with Balrogg", None);
        let encoded = fs::read(&output).map_err(|error| error.to_string())?;
        let archive = blr::pack(&encoded, codec).map_err(|error| format!("Balrogg: {error}"))?;
        let archive_output = output.with_extension("blr");
        fs::write(&archive_output, archive).map_err(|error| error.to_string())?;
        fs::remove_file(&output).map_err(|error| error.to_string())?;
    }

    Ok(())
}

#[cfg(test)]
fn decode_audio(
    path: &Path,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<AudioBuffer<f32>, String> {
    decode_audio_with_options(path, &TaaDecodeOptions::default(), progress)
}

fn decode_audio_with_options(
    path: &Path,
    taa_decode: &TaaDecodeOptions,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<AudioBuffer<f32>, String> {
    progress("Decoding", None);
    if path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("oac"))
    {
        return decode_oac(path, progress);
    }
    if path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("vqf"))
    {
        return decode_vqf(path, progress);
    }
    if path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("bonk"))
    {
        return decode_bonk(path, progress);
    }
    if path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("taa"))
    {
        return decode_taa(path, taa_decode, progress);
    }
    if path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("ofr") || value.eq_ignore_ascii_case("ofs"))
    {
        return decode_optimfrog(path, progress);
    }
    if crate::codec_support::is_ogg_celt(path) {
        return crate::codec_support::decode(path, progress);
    }
    if is_ogg_opus(path)? {
        return decode_opus(path, progress);
    }
    if path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("aac"))
        && (crate::codec_support::is_latm_aac(path)
            || crate::codec_support::is_crc_protected_adts(path))
    {
        return crate::codec_support::decode(path, progress);
    }
    if crate::codec_support::handles(path) {
        return crate::codec_support::decode(path, progress);
    }
    if path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("dsf") || value.eq_ignore_ascii_case("dff"))
    {
        return crate::dsd::decode(path, progress);
    }
    if path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("dsf") || value.eq_ignore_ascii_case("dff"))
    {
        return crate::dsd::decode(path, progress);
    }
    if path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            value.eq_ignore_ascii_case("mp3") || value.eq_ignore_ascii_case("mpga")
        })
    {
        if let Some(decoded) = decode_tems_mp3(path, progress)? {
            return Ok(decoded);
        }
    }
    if let Some(decoded) = decode_special_format(path, progress)? {
        return Ok(decoded);
    }
    if crate::nihav::handles(path) {
        if let Some(decoded) = crate::nihav::decode(path, progress)? {
            return Ok(decoded);
        }
    }

    let is_webm = path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("webm"));

    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|value| value.to_str()) {
        hint.with_extension(extension);
    }

    // Trim encoder delay/padding where the container exposes it. This keeps
    // the decoded length exact for Vorbis, MP3 and other gapless formats.
    let format_options = FormatOptions {
        enable_gapless: true,
        ..Default::default()
    };
    let probed = symphonia::default::get_probe()
        .format(&hint, stream, &format_options, &MetadataOptions::default())
        .map_err(|error| format!("Could not read audio: {error}"))?;
    let mut reader = probed.format;

    // WebM files commonly store the video track first. Always pick the first
    // track that carries audio instead of blindly using the default one.
    let track = if is_webm {
        first_audio_track(reader.as_ref())
    } else {
        reader.default_track().cloned()
    }
    .ok_or("No audio track found")?;

    if track.codec_params.codec == CODEC_TYPE_OPUS {
        let end_limit = if is_webm {
            webm_total_frames(&track.codec_params, 48_000)
        } else {
            None
        };
        return decode_opus_packets(&mut *reader, &track, end_limit, progress);
    }

    let total_frames = if is_webm {
        webm_total_frames(
            &track.codec_params,
            track.codec_params.sample_rate.unwrap_or(48_000),
        )
    } else {
        track.codec_params.n_frames.filter(|total| *total > 0)
    };
    decode_symphonia_track(&mut *reader, &track, total_frames, progress)
}

fn first_audio_track(reader: &dyn FormatReader) -> Option<Track> {
    reader
        .tracks()
        .iter()
        .find(|track| {
            let params = &track.codec_params;
            params.sample_rate.is_some()
                || params.channels.is_some()
                || params.channel_layout.is_some()
        })
        .cloned()
}

/// Matroska stores the segment duration in timestamp units. For WebM, the
/// demuxer reports it in `n_frames`, so convert it to real audio frames.
fn webm_total_frames(params: &CodecParameters, sample_rate: u32) -> Option<u64> {
    let duration = params.n_frames.filter(|duration| *duration > 0)?;
    let time_base = params.time_base?;
    let time = time_base.calc_time(duration);
    let frames = (time.seconds as f64 + time.frac) * f64::from(sample_rate);
    (frames > 0.0).then_some(frames.round() as u64)
}

fn decode_symphonia_track(
    reader: &mut dyn FormatReader,
    track: &Track,
    total_frames: Option<u64>,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<AudioBuffer<f32>, String> {
    let track_id = track.id;
    let sample_rate = track
        .codec_params
        .sample_rate
        .ok_or("The audio sample rate is unavailable")?;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|error| error.to_string())?;

    let mut channels = 0usize;
    let mut samples = Vec::new();
    let mut decoded_frames = 0u64;
    let mut last_reported = 0.0f32;
    loop {
        let packet = match reader.next_packet() {
            Ok(packet) => packet,
            Err(symphonia::core::errors::Error::IoError(_)) => break,
            Err(error) => return Err(error.to_string()),
        };
        if packet.track_id() != track_id {
            continue;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
            Err(error) => return Err(error.to_string()),
        };
        channels = decoded.spec().channels.count();
        let mut buffer = SampleBuffer::<f32>::new(decoded.capacity() as u64, *decoded.spec());
        buffer.copy_interleaved_ref(decoded);
        samples.extend_from_slice(buffer.samples());
        decoded_frames += (buffer.samples().len() / channels) as u64;
        if let Some(total_frames) = total_frames.filter(|total| *total > 0) {
            let fraction = (decoded_frames as f32 / total_frames as f32).clamp(0.0, 0.99);
            if fraction - last_reported >= 0.005 {
                progress("Decoding", Some(fraction));
                last_reported = fraction;
            }
        }
    }
    if total_frames.is_some_and(|total| total > 0) {
        progress("Decoding", Some(1.0));
    }

    if samples.is_empty() || channels == 0 {
        return Err("No audio samples could be decoded".into());
    }

    progress("Preparing audio", None);
    Ok(AudioBuffer {
        samples,
        sample_rate,
        channels: channel_layout(channels)?,
        format: SampleFormat::F32,
    })
}

/// Symphonia demuxes Opus from WebM/Matroska but does not provide an Opus
/// decoder. Decode the packets ourselves with `rusty-opus`.
fn decode_opus_packets(
    reader: &mut dyn FormatReader,
    track: &Track,
    end_limit: Option<u64>,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<AudioBuffer<f32>, String> {
    progress("Decoding Opus", None);
    let head = opus_head_for_track(track)?;
    let (channels, pre_skip, output_gain) = parse_opus_head(&head)?;
    let layout = rusty_opus::multistream::ChannelLayout::from_opus_head(&head)
        .map_err(|error| format!("Opus decoder: {error}"))?;
    let mut decoder = rusty_opus::multistream::OpusMSDecoder::with_layout(48_000, layout)
        .map_err(|error| format!("Opus decoder: {error}"))?;

    let track_id = track.id;
    let max_frame_size = 5_760usize; // 120 ms at 48 kHz
    let mut packet_buffer = vec![0.0f32; max_frame_size * channels];
    let pre_skip = u64::from(pre_skip);
    let mut samples = Vec::new();
    let mut decoded_samples = 0u64;

    loop {
        let packet = match reader.next_packet() {
            Ok(packet) => packet,
            Err(symphonia::core::errors::Error::IoError(_)) => break,
            Err(error) => return Err(error.to_string()),
        };
        if packet.track_id() != track_id {
            continue;
        }

        let frames = decoder
            .decode(&packet.data, max_frame_size, &mut packet_buffer)
            .map_err(|error| format!("Opus decoder: {error}"))?;
        if frames == 0 {
            continue;
        }

        let packet_start = decoded_samples;
        decoded_samples += frames as u64;
        // The first `pre_skip` decoded samples are encoder warm-up.
        let skip = pre_skip.saturating_sub(packet_start).min(frames as u64) as usize;
        samples.extend_from_slice(&packet_buffer[skip * channels..frames * channels]);
    }

    if let Some(limit) = end_limit {
        let limit = limit.saturating_sub(pre_skip) as usize * channels;
        if samples.len() > limit {
            samples.truncate(limit);
        }
    }

    if output_gain != 0 {
        let gain = 10.0f32.powf(f32::from(output_gain) / (20.0 * 256.0));
        for sample in &mut samples {
            *sample *= gain;
        }
    }

    if samples.is_empty() {
        return Err("No audio samples could be decoded".into());
    }

    progress("Preparing audio", None);
    Ok(AudioBuffer {
        samples,
        sample_rate: 48_000,
        channels: channel_layout(channels)?,
        format: SampleFormat::F32,
    })
}

/// Matroska stores the `OpusHead` packet in the track's codec private data,
/// normally with its magic. Rebuild it when a muxer omitted the header.
fn opus_head_for_track(track: &Track) -> Result<Vec<u8>, String> {
    let params = &track.codec_params;
    if let Some(data) = params.extra_data.as_deref() {
        if data.starts_with(b"OpusHead") {
            return Ok(data.to_vec());
        }
        if data.len() >= 19 {
            let mut head = Vec::with_capacity(8 + data.len());
            head.extend_from_slice(b"OpusHead");
            head.extend_from_slice(data);
            return Ok(head);
        }
    }

    let channels = params
        .channels
        .map(|channels| channels.count())
        .or_else(|| {
            params
                .channel_layout
                .map(|layout| layout.into_channels().count())
        })
        .unwrap_or(2);
    if channels == 0 {
        return Err("Opus decoder: the stream declares no channels".into());
    }

    let mut head = Vec::with_capacity(19);
    head.extend_from_slice(b"OpusHead");
    head.push(1); // version
    head.push(channels as u8);
    head.extend_from_slice(&0u16.to_le_bytes()); // pre-skip
    head.extend_from_slice(&48_000u32.to_le_bytes());
    head.extend_from_slice(&0i16.to_le_bytes()); // output gain
    head.push(0); // channel mapping family 0
    Ok(head)
}

fn decode_vqf(
    path: &Path,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<AudioBuffer<f32>, String> {
    progress("Decoding VQF", None);
    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let decoded = twinvq::decode_vqf(BufReader::new(file))
        .map_err(|error| format!("VQF decoder: {error}"))?;
    let channels = channel_layout(decoded.channels)?;
    let samples = decoded.interleaved();
    if samples.is_empty() {
        return Err("No audio samples could be decoded".into());
    }
    progress("Preparing audio", None);
    Ok(AudioBuffer {
        samples,
        sample_rate: decoded.sample_rate,
        channels,
        format: SampleFormat::F32,
    })
}

fn decode_bonk(
    path: &Path,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<AudioBuffer<f32>, String> {
    progress("Decoding BONK", None);
    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut decoder = bonk::Decoder::new(BufReader::new(file))
        .map_err(|error| format!("BONK decoder: {error}"))?;
    let info = decoder.info().clone();
    let channels = channel_layout(usize::from(info.channels))?;

    let mut samples = Vec::with_capacity(usize::try_from(info.total_samples).unwrap_or(0));
    let mut buffer = [0i16; 8_192];
    let mut last_reported = 0.0f32;
    loop {
        let count = decoder
            .read_samples(&mut buffer)
            .map_err(|error| format!("BONK decoder: {error}"))?;
        if count == 0 {
            break;
        }
        samples.extend(
            buffer[..count]
                .iter()
                .map(|&sample| f32::from(sample) / 32_768.0),
        );
        if info.total_samples > 0 {
            let fraction = (decoder.status().samples_decoded as f32 / info.total_samples as f32)
                .clamp(0.0, 0.99);
            if fraction - last_reported >= 0.01 {
                progress("Decoding BONK", Some(fraction));
                last_reported = fraction;
            }
        }
    }

    if samples.is_empty() {
        return Err("No audio samples could be decoded".into());
    }
    progress("Preparing audio", None);
    Ok(AudioBuffer {
        samples,
        sample_rate: info.sample_rate,
        channels,
        format: SampleFormat::F32,
    })
}

fn decode_taa(
    path: &Path,
    options: &TaaDecodeOptions,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<AudioBuffer<f32>, String> {
    progress("Decoding TAA", Some(0.0));
    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut pcm = Vec::new();
    let config = options.to_crate();
    let info = taa::decode_pcm_with_config_and_progress(
        BufReader::new(file),
        &mut pcm,
        config,
        |status| {
            progress("Decoding TAA", Some(status.progress() as f32));
        },
    )
    .map_err(|error| format!("TAA decoder: {error}"))?;

    let samples: Vec<f32> = pcm
        .chunks_exact(2)
        .map(|bytes| i16::from_le_bytes([bytes[0], bytes[1]]) as f32 / 32_768.0)
        .collect();
    if samples.is_empty() {
        return Err("No audio samples could be decoded".into());
    }

    progress("Preparing audio", None);
    Ok(AudioBuffer {
        samples,
        sample_rate: info.sample_rate,
        channels: channel_layout(usize::from(info.channels))?,
        format: SampleFormat::F32,
    })
}

fn decode_optimfrog(
    path: &Path,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<AudioBuffer<f32>, String> {
    progress("Decoding OptimFROG", Some(0.0));
    let mut decoder =
        openfrog::Decoder::open(path).map_err(|error| format!("OptimFROG decoder: {error}"))?;
    let info = decoder.info().clone();
    let sample_type = info.sample_type_enum().ok_or_else(|| {
        format!(
            "OptimFROG decoder: unsupported sample type {}",
            info.sample_type
        )
    })?;
    let channels = info.channels as usize;
    if channels == 0 {
        return Err("OptimFROG decoder: stream declares no channels".into());
    }
    let frame_bytes = sample_type.bytes_per_sample() * channels;
    if frame_bytes == 0 {
        return Err("OptimFROG decoder: invalid frame size".into());
    }
    let total_points = info.no_points;
    let mut samples = Vec::new();
    if let Ok(capacity) = usize::try_from(total_points) {
        if let Some(capacity) = capacity.checked_mul(channels) {
            // Avoid pathological pre-allocations from corrupt headers.
            if capacity < 512_000_000 {
                samples.reserve(capacity);
            }
        }
    }
    let chunk_points = (65_536 / frame_bytes).clamp(1, 65_536) as u32;
    let mut last_reported = -1.0f32;
    loop {
        let data = decoder
            .read_points(chunk_points, false)
            .map_err(|error| format!("OptimFROG decoder: {error}"))?;
        if data.is_empty() {
            break;
        }
        if data.len() % frame_bytes != 0 {
            return Err("OptimFROG decoder: truncated PCM frame".into());
        }
        append_optimfrog_pcm(&data, sample_type, &mut samples);
        if total_points > 0 {
            let fraction =
                (decoder.position() as f32 / total_points as f64 as f32).clamp(0.0, 0.99);
            if fraction - last_reported >= 0.01 {
                progress("Decoding OptimFROG", Some(fraction));
                last_reported = fraction;
            }
        }
    }
    if samples.is_empty() {
        return Err("No audio samples could be decoded".into());
    }
    progress("Preparing audio", None);
    Ok(AudioBuffer {
        samples,
        sample_rate: info.sample_rate,
        channels: channel_layout(channels)?,
        format: SampleFormat::F32,
    })
}

/// Convert packed OptimFROG PCM bytes into normalized interleaved `f32`.
fn append_optimfrog_pcm(data: &[u8], sample_type: openfrog::SampleType, out: &mut Vec<f32>) {
    use openfrog::SampleType;
    match sample_type {
        SampleType::Uint8 => {
            out.extend(data.iter().map(|&byte| (f32::from(byte) - 128.0) / 128.0));
        }
        SampleType::Sint8 => {
            out.extend(data.iter().map(|&byte| f32::from(byte as i8) / 128.0));
        }
        SampleType::Uint16 => {
            for chunk in data.chunks_exact(2) {
                let value = u16::from_le_bytes([chunk[0], chunk[1]]);
                out.push((f32::from(value) - 32_768.0) / 32_768.0);
            }
        }
        SampleType::Sint16 => {
            for chunk in data.chunks_exact(2) {
                let value = i16::from_le_bytes([chunk[0], chunk[1]]);
                out.push(f32::from(value) / 32_768.0);
            }
        }
        SampleType::Uint24 => {
            for chunk in data.chunks_exact(3) {
                let raw =
                    u32::from(chunk[0]) | (u32::from(chunk[1]) << 8) | (u32::from(chunk[2]) << 16);
                out.push(((raw as f64 - 8_388_608.0) / 8_388_608.0) as f32);
            }
        }
        SampleType::Sint24 => {
            for chunk in data.chunks_exact(3) {
                let raw =
                    u32::from(chunk[0]) | (u32::from(chunk[1]) << 8) | (u32::from(chunk[2]) << 16);
                let value = ((raw << 8) as i32) >> 8;
                out.push(value as f32 / 8_388_608.0);
            }
        }
        SampleType::Uint32 => {
            for chunk in data.chunks_exact(4) {
                let raw = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                out.push(((raw as f64 - 2_147_483_648.0) / 2_147_483_648.0) as f32);
            }
        }
        SampleType::Sint32 => {
            for chunk in data.chunks_exact(4) {
                let value = i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                out.push(value as f32 / 2_147_483_648.0);
            }
        }
        SampleType::Float32_1 | SampleType::Float32_16 | SampleType::Float32_24 => {
            for chunk in data.chunks_exact(4) {
                out.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
            }
        }
    }
}

/// Decode a direct MP3/mp3PRO file with the `tems-mp3` decoder. Returns
/// `Ok(None)` when the file is not an MPEG Layer III stream or must fall
/// back to the legacy container decoder.
fn decode_tems_mp3(
    path: &Path,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<Option<AudioBuffer<f32>>, String> {
    let bytes = fs::read(path).map_err(|error| error.to_string())?;
    let report = tems_mp3::detect(&bytes);
    let is_mp3pro = report.kind == tems_mp3::FileKind::Mp3Pro;
    if report.kind != tems_mp3::FileKind::ClassicMp3 && !is_mp3pro {
        return Ok(None);
    }

    progress(
        if is_mp3pro {
            "Decoding mp3PRO (TeMS)"
        } else {
            "Decoding MP3 (TeMS)"
        },
        Some(0.0),
    );
    let decoded = match tems_mp3::decode(&bytes, &tems_mp3::DecoderOptions::default()) {
        Ok(decoded) => decoded,
        // Keep the legacy Symphonia path as a fallback for classic streams
        // outside the crate's supported Layer III subset.
        Err(_) if !is_mp3pro => return Ok(None),
        Err(error) => return Err(format!("mp3PRO decoder: {error}")),
    };
    if decoded.pcm.is_empty() {
        return Err("No audio samples could be decoded".into());
    }
    let channels = channel_layout(usize::from(decoded.channels))?;
    let samples = decoded
        .pcm
        .into_iter()
        .map(|sample| f32::from(sample) / 32_768.0)
        .collect();
    progress("Preparing audio", None);
    Ok(Some(AudioBuffer {
        samples,
        sample_rate: decoded.sample_rate,
        channels,
        format: SampleFormat::F32,
    }))
}

fn decode_special_format(
    path: &Path,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<Option<AudioBuffer<f32>>, String> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let decoded = match extension.as_str() {
        "ape" => Some(decode_ape(path, progress)?),
        "wv" => Some(decode_wavpack(path, progress)?),
        "mpc" => Some(
            oxiaudio_decode::decode_musepack_file(path)
                .map_err(|error| format!("Musepack decoder: {error}"))?,
        ),
        _ => None,
    };
    decoded.map(normalize_layout).transpose()
}

fn decode_wavpack(
    path: &Path,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<AudioBuffer<f32>, String> {
    progress("Decoding WavPack", None);
    let data = fs::read(path).map_err(|error| error.to_string())?;
    let stream = wavpack_audio_stream(&data)?;
    let decoded =
        wavicle::decode_stream(stream).map_err(|error| format!("WavPack decoder: {error}"))?;

    let channels = decoded.channels as usize;
    let samples: Vec<f32> = if decoded.is_float {
        decoded
            .samples
            .iter()
            .map(|&bits| f32::from_bits(bits as u32))
            .collect()
    } else {
        let scale = if decoded.bits_per_sample == 0 {
            1.0
        } else {
            (1u64 << (decoded.bits_per_sample - 1)) as f32
        };
        decoded
            .samples
            .iter()
            .map(|&sample| sample as f32 / scale)
            .collect()
    };
    if samples.is_empty() || channels == 0 {
        return Err("No audio samples could be decoded".into());
    }

    progress("Preparing audio", None);
    Ok(AudioBuffer {
        samples,
        sample_rate: decoded.sample_rate,
        channels: channel_layout(channels)?,
        format: SampleFormat::F32,
    })
}

/// WavPack files commonly start (and/or end) with an APEv2 tag. `wavicle`
/// expects a bare `wvpk` block stream, so locate the audio blocks and trim any
/// surrounding metadata before decoding.
fn wavpack_audio_stream(data: &[u8]) -> Result<&[u8], String> {
    let mut start = 0usize;
    loop {
        if data[start..].starts_with(b"wvpk") {
            break;
        }
        if data[start..].starts_with(b"APETAGEX") {
            if data.len() < start + 32 {
                return Err("WavPack: truncated APEv2 tag".into());
            }
            let size =
                u32::from_le_bytes(data[start + 12..start + 16].try_into().unwrap()) as usize;
            let flags = u32::from_le_bytes(data[start + 20..start + 24].try_into().unwrap());
            let header = if flags & 0x8000_0000 != 0 { 32 } else { 0 };
            let advance = header + size;
            if advance == 0 {
                return Err("WavPack: empty APEv2 tag".into());
            }
            start = start
                .checked_add(advance)
                .filter(|offset| *offset <= data.len())
                .ok_or("WavPack: invalid APEv2 tag size")?;
            continue;
        }
        return Err("WavPack: no audio stream found".into());
    }

    let mut position = start;
    let mut end = start;
    while position + 8 <= data.len() && &data[position..position + 4] == b"wvpk" {
        let block_size =
            u32::from_le_bytes(data[position + 4..position + 8].try_into().unwrap()) as usize;
        let total = block_size
            .checked_add(8)
            .filter(|total| *total >= 32)
            .ok_or("WavPack: invalid block size")?;
        if position + total > data.len() {
            return Err("WavPack: truncated audio block".into());
        }
        position += total;
        end = position;
    }
    if end == start {
        return Err("WavPack: no audio samples found".into());
    }
    Ok(&data[start..end])
}

fn decode_ape(
    path: &Path,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<AudioBuffer<f32>, String> {
    progress("Decoding APE", None);
    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut decoder =
        ApeDecoder::new(BufReader::new(file)).map_err(|error| format!("APE decoder: {error}"))?;
    let info = decoder.info().clone();
    let pcm = decoder
        .decode_all_with(|fraction| {
            progress("Decoding APE", Some(fraction as f32));
            true
        })
        .map_err(|error| format!("APE decoder: {error}"))?;

    let channels = info.channels as usize;
    let mut samples = ape_pcm_to_f32(&pcm, &info);
    let expected = info.total_samples as usize * channels;
    if expected > 0 && samples.len() > expected {
        samples.truncate(expected);
    }
    if samples.is_empty() || channels == 0 {
        return Err("No audio samples could be decoded".into());
    }

    progress("Preparing audio", None);
    Ok(AudioBuffer {
        samples,
        sample_rate: info.sample_rate,
        channels: channel_layout(channels)?,
        format: SampleFormat::F32,
    })
}

/// Convert the interleaved PCM bytes returned by `ape-decoder` into `f32`
/// samples. `ape-decoder` always emits little-endian bytes; the header's
/// endianness flag describes the original source container, not this output.
fn ape_pcm_to_f32(bytes: &[u8], info: &ApeInfo) -> Vec<f32> {
    let bytes_per_sample = info.bytes_per_sample.max(1) as usize;

    bytes
        .chunks_exact(bytes_per_sample)
        .map(|chunk| {
            if info.is_floating_point {
                return match bytes_per_sample {
                    4 => {
                        let bits = u32::from_le_bytes(chunk.try_into().unwrap());
                        f32::from_bits(ape_float_transform(bits))
                    }
                    8 => f64::from_le_bytes(chunk.try_into().unwrap()) as f32,
                    _ => 0.0,
                };
            }

            match info.bits_per_sample {
                // `ape-decoder` writes 8-bit samples with a +128 bias, so they
                // are always unsigned here.
                8 => (chunk[0] as f32 - 128.0) / 128.0,
                16 => i16::from_le_bytes([chunk[0], chunk[1]]) as f32 / 32_768.0,
                24 => {
                    let raw =
                        (chunk[0] as i32) | ((chunk[1] as i32) << 8) | ((chunk[2] as i32) << 16);
                    let value = (raw << 8) >> 8;
                    value as f32 / 8_388_608.0
                }
                32 => i32::from_le_bytes(chunk.try_into().unwrap()) as f32 / 2_147_483_648.0,
                _ => 0.0,
            }
        })
        .collect()
}

/// Monkey's Audio stores floating-point samples in a transformed bit layout;
/// this is the inverse transform from the reference `CPrepare::Unprepare`
/// (and is its own inverse).
fn ape_float_transform(sample: u32) -> u32 {
    let mut out = sample & 0xC3FF_FFFF;
    out |= !(sample & 0x3C00_0000) ^ 0xC3FF_FFFF;
    if out & 0x8000_0000 != 0 {
        out = !out | 0x8000_0000;
    }
    out
}

fn decode_opus(
    path: &Path,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<AudioBuffer<f32>, String> {
    progress("Decoding Opus", None);
    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut reader = ogg::PacketReader::new(file);

    let head = reader
        .read_packet_expected()
        .map_err(|error| format!("Opus container: {error}"))?;
    let (channels, pre_skip, output_gain) = parse_opus_head(&head.data)?;
    let layout = rusty_opus::multistream::ChannelLayout::from_opus_head(&head.data)
        .map_err(|error| format!("Opus decoder: {error}"))?;
    let mut decoder = rusty_opus::multistream::OpusMSDecoder::with_layout(48_000, layout)
        .map_err(|error| format!("Opus decoder: {error}"))?;
    // The comment header carries metadata only; it must be consumed before the
    // audio packets start.
    let _tags = reader
        .read_packet_expected()
        .map_err(|error| format!("Opus container: {error}"))?;

    let max_frame_size = 5_760usize; // 120 ms at 48 kHz
    let mut packet_buffer = vec![0.0f32; max_frame_size * channels];
    let pre_skip = u64::from(pre_skip);
    let mut samples = Vec::new();
    let mut decoded_samples = 0u64;
    let mut final_limit = None;

    loop {
        let packet = match reader.read_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(error) => return Err(format!("Opus container: {error}")),
        };
        if packet.stream_serial() != head.stream_serial() {
            continue;
        }

        let frames = decoder
            .decode(&packet.data, max_frame_size, &mut packet_buffer)
            .map_err(|error| format!("Opus decoder: {error}"))?;
        if frames == 0 {
            continue;
        }

        let packet_start = decoded_samples;
        decoded_samples += frames as u64;
        // The first `pre_skip` decoded samples are encoder warm-up and belong to
        // no packet boundary in particular.
        let skip = pre_skip.saturating_sub(packet_start).min(frames as u64) as usize;
        samples.extend_from_slice(&packet_buffer[skip * channels..frames * channels]);

        if packet.last_in_stream() {
            // The final granule position is in 48 kHz samples and includes the
            // pre-skip. It also trims the encoder's padding at the end.
            final_limit = Some(packet.absgp_page().saturating_sub(pre_skip));
        }
    }

    if let Some(limit) = final_limit {
        let limit = limit as usize * channels;
        if samples.len() > limit {
            samples.truncate(limit);
        }
    }

    if output_gain != 0 {
        let gain = 10.0f32.powf(f32::from(output_gain) / (20.0 * 256.0));
        for sample in &mut samples {
            *sample *= gain;
        }
    }

    if samples.is_empty() {
        return Err("No audio samples could be decoded".into());
    }

    progress("Preparing audio", None);
    Ok(AudioBuffer {
        samples,
        sample_rate: 48_000,
        channels: channel_layout(channels)?,
        format: SampleFormat::F32,
    })
}

fn parse_opus_head(data: &[u8]) -> Result<(usize, u16, i16), String> {
    if data.len() < 19 || &data[..8] != b"OpusHead" {
        return Err("Opus container: missing OpusHead packet".into());
    }
    if data[8] >> 4 != 0 {
        return Err("Opus container: unsupported OpusHead version".into());
    }
    let channels = data[9] as usize;
    if channels == 0 {
        return Err("Opus container: the stream declares no channels".into());
    }
    let pre_skip = u16::from_le_bytes([data[10], data[11]]);
    let output_gain = i16::from_le_bytes([data[16], data[17]]);
    Ok((channels, pre_skip, output_gain))
}

fn normalize_layout(mut audio: AudioBuffer<f32>) -> Result<AudioBuffer<f32>, String> {
    audio.channels = channel_layout(audio.channels.channel_count())?;
    Ok(audio)
}

fn decode_oac(
    path: &Path,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<AudioBuffer<f32>, String> {
    use oac::ogg::OggReader;
    use std::io::BufReader;

    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut reader =
        OggReader::new(BufReader::new(file)).map_err(|error| format!("OAC container: {error}"))?;
    let head = reader.head().clone();
    let channels = usize::from(head.channels);
    let mut decoder = oac::Decoder::new(
        oac::DecoderConfig::new(head.input_sample_rate, head.channels).with_format(head.format),
    )
    .map_err(|error| format!("OAC decoder: {error}"))?;
    let total_frames = (reader.duration_samples() as f64 * f64::from(head.input_sample_rate)
        / 48_000.0)
        .round() as usize;
    let mut samples = Vec::with_capacity(total_frames.saturating_mul(channels));
    let mut decoded = vec![0.0f32; (head.input_sample_rate as usize / 1000 * 120) * channels];
    let mut decoded_frames = 0usize;
    let mut last_reported = 0.0f32;

    while let Some(frame_count) = reader
        .read_audio_packet(&mut decoder, &mut decoded)
        .map_err(|error| format!("OAC decode: {error}"))?
    {
        let count = frame_count.min(total_frames.saturating_sub(decoded_frames));
        samples.extend_from_slice(&decoded[..count * channels]);
        decoded_frames = decoded_frames.saturating_add(frame_count);
        if total_frames > 0 {
            let fraction = (decoded_frames as f32 / total_frames as f32).clamp(0.0, 1.0);
            if fraction - last_reported >= 0.005 || fraction >= 1.0 {
                progress("Decoding OAC", Some(fraction));
                last_reported = fraction;
            }
        }
    }
    if samples.is_empty() {
        return Err("OAC stream contains no decodable audio".into());
    }
    let audio_channels = channel_layout(channels)?;
    Ok(AudioBuffer {
        samples,
        sample_rate: head.input_sample_rate,
        channels: audio_channels,
        format: SampleFormat::F32,
    })
}

fn is_ogg_opus(path: &Path) -> Result<bool, String> {
    let is_ogg_extension = path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            value.eq_ignore_ascii_case("opus") || value.eq_ignore_ascii_case("ogg")
        });
    if !is_ogg_extension {
        return Ok(false);
    }

    let mut file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut prefix = vec![0; 64 * 1024];
    let count = file.read(&mut prefix).map_err(|error| error.to_string())?;
    prefix.truncate(count);
    Ok(prefix.starts_with(b"OggS") && prefix.windows(8).any(|window| window == b"OpusHead"))
}

fn output_path(
    input: &Path,
    output_dir: &str,
    relative_dir: Option<&Path>,
    format: &str,
    celt: &crate::codec_support::CeltSettings,
) -> Result<PathBuf, String> {
    let extension = match format {
        "OAC" => "oac",
        "MP3" => "mp3",
        "MP3 (TeMS)" => "mp3",
        "FLAC" | "FLAC (rivet-lossless)" => "flac",
        "ALAC (rivet-lossless)" => "caf",
        "AAC" => "aac",
        "AAC FDK" => "aac",
        "M4A" => "m4a",
        "OGG Vorbis" => "ogg",
        "OPUS" => "opus",
        "Cook" => "ra",
        "MS ADPCM" | "IMA ADPCM" => "wav",
        "FLV ADPCM" => "flv",
        "Bink Audio" => "bik",
        "WAV" => "wav",
        "AIFF" => "aiff",
        "VQF" => "vqf",
        "BONK" => "bonk",
        "TAA" => "taa",
        "OptimFROG" => "ofr",
        "CELT" => celt.output_extension(),
        other => crate::codec_support::output_extension(other)
            .ok_or_else(|| format!("Unsupported output format: {other}"))?,
    };
    let parent = if output_dir.is_empty() {
        input
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    } else {
        match relative_dir {
            Some(relative_dir) => Path::new(output_dir).join(relative_dir),
            None => PathBuf::from(output_dir),
        }
    };
    fs::create_dir_all(&parent).map_err(|error| error.to_string())?;

    let stem = input.file_stem().unwrap_or_default().to_string_lossy();
    let is_same_format = input
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case(extension));
    let filename = if is_same_format {
        format!("{stem}_converted.{extension}")
    } else {
        format!("{stem}.{extension}")
    };
    Ok(parent.join(filename))
}

fn bitrate_from_quality(quality: &str) -> u32 {
    quality
        .split_whitespace()
        .find_map(|part| part.parse::<u32>().ok())
        .unwrap_or(192)
        .clamp(32, 320)
}

fn opus_bitrate_from_quality(quality: &str) -> u32 {
    quality
        .split_whitespace()
        .find_map(|part| part.parse::<u32>().ok())
        .unwrap_or(128)
        .clamp(32, 510)
}

/// TAA exposes six CBR rates; snap a preset label (e.g. `"Standard · 128
/// kbps"`) to the closest supported one and default to 128 kb/s.
pub(crate) fn taa_bitrate_from_quality(quality: &str) -> u32 {
    const BITRATES_KBPS: [u32; 6] = [64, 96, 128, 192, 256, 384];
    let kbps = quality
        .split_whitespace()
        .find_map(|part| part.parse::<u32>().ok())
        .unwrap_or(128);
    BITRATES_KBPS
        .into_iter()
        .min_by_key(|supported| supported.abs_diff(kbps))
        .unwrap_or(128)
        * 1_000
}

/// Bitrate presets for the OxideAV-backed outputs are not clamped to the
/// MP3/AAC range: AC-3, for example, accepts up to 640 kbps.
fn oxideav_bitrate_from_quality(quality: &str) -> u32 {
    quality
        .split_whitespace()
        .find_map(|part| part.parse::<u32>().ok())
        .unwrap_or(192)
}

fn encode_mp3(
    audio: &AudioBuffer<f32>,
    output: &Path,
    bitrate: u32,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<(), String> {
    let mut audio = lossy_channel_layout(audio)?;
    if !matches!(
        audio.sample_rate,
        8_000 | 11_025 | 12_000 | 16_000 | 22_050 | 24_000 | 32_000 | 44_100 | 48_000
    ) {
        let target_rate = [
            8_000u32, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000,
        ]
        .into_iter()
        .min_by_key(|rate| rate.abs_diff(audio.sample_rate))
        .unwrap();
        audio = resample(&audio, target_rate, progress)?;
    }
    let channels = audio.channels.channel_count() as u16;
    let mut encoder = rusty_mp3::Mp3Encoder::new(rusty_mp3::Mp3EncoderConfig {
        bitrate_kbps: bitrate,
        vbr_quality: None,
    });
    let total_frames = audio.samples.len() / channels as usize;
    let chunk_samples = 16_384 * channels as usize;
    let mut processed_frames = 0usize;
    let mut last_reported = 0.0f32;
    for chunk in audio.samples.chunks(chunk_samples) {
        encoder
            .push_pcm_f32(chunk, channels, audio.sample_rate)
            .map_err(|error| format!("MP3 encoder: {error}"))?;
        processed_frames += chunk.len() / channels as usize;
        let fraction = (processed_frames as f32 / total_frames as f32).min(0.99);
        if fraction >= 0.99 || fraction - last_reported >= 0.005 {
            progress("Encoding MP3", Some(fraction));
            last_reported = fraction;
        }
    }
    progress("Finalizing MP3", None);
    encoder.finish();

    let mut encoded = Vec::new();
    loop {
        match encoder.next_packet() {
            Ok(packet) => encoded.extend_from_slice(&packet),
            Err(rusty_mp3::Error::Eof) => break,
            Err(error) => return Err(format!("MP3 encoder: {error}")),
        }
    }
    fs::write(output, encoded).map_err(|error| error.to_string())
}

/// Sample rates accepted by the `tems-mp3` encoder.
const TEMS_MP3_SAMPLE_RATES: [u32; 9] = [
    8_000, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000,
];
/// Sample rates accepted by the `tems-mp3` mp3PRO encoder.
const TEMS_MP3PRO_SAMPLE_RATES: [u32; 6] = [16_000, 22_050, 24_000, 32_000, 44_100, 48_000];

/// Encode using the pure-Rust `tems-mp3` crate (the "MP3 (TeMS)" format),
/// covering classic MP3 and mp3PRO (SBR extension).
fn encode_mp3_tems(
    audio: &AudioBuffer<f32>,
    output: &Path,
    bitrate: u32,
    options: &TemsMp3Options,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<(), String> {
    let mut audio = lossy_channel_layout(audio)?;
    let supported_rates: &[u32] = match options.format {
        TemsMp3Format::Mp3 => &TEMS_MP3_SAMPLE_RATES,
        TemsMp3Format::Mp3Pro => &TEMS_MP3PRO_SAMPLE_RATES,
    };
    if !supported_rates.contains(&audio.sample_rate) {
        let target_rate = supported_rates
            .iter()
            .copied()
            .min_by_key(|rate| rate.abs_diff(audio.sample_rate))
            .unwrap();
        audio = resample(&audio, target_rate, progress)?;
    }

    let channels = audio.channels.channel_count() as u16;
    let format = options.format.to_crate();
    let bitrate_kbps = tems_mp3_bitrate(audio.sample_rate, bitrate, options.format);
    let encoder_options = tems_mp3::EncoderOptions {
        format,
        bitrate_kbps,
        stereo_mode: options.stereo_mode.to_crate(),
        quality: if options.format == TemsMp3Format::Mp3 {
            options.quality.to_crate()
        } else {
            None
        },
        enable_info_frame: options.enable_info_frame,
        mp3pro_header_every_frame: options.mp3pro_header_every_frame,
        mp3pro_crc_enabled: options.mp3pro_crc_enabled,
        auto_adjust_bitrate: options.auto_adjust_bitrate,
    };
    let samples: Vec<i16> = audio
        .samples
        .iter()
        .map(|sample| (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16)
        .collect();

    let (encode_stage, finalize_stage) = match options.format {
        TemsMp3Format::Mp3 => ("Encoding MP3 (TeMS)", "Finalizing MP3 (TeMS)"),
        TemsMp3Format::Mp3Pro => ("Encoding mp3PRO (TeMS)", "Finalizing mp3PRO (TeMS)"),
    };
    let mut last_reported = -1.0f32;
    let mut on_progress = |update: &tems_mp3::EncodeProgress| {
        let Some(percent) = update.percent() else {
            return;
        };
        let fraction = (percent / 100.0).clamp(0.0, 1.0);
        if fraction >= 0.99 || fraction - last_reported >= 0.005 || last_reported < 0.0 {
            progress(encode_stage, Some(fraction));
            last_reported = fraction;
        }
    };
    let encoded = tems_mp3::encode_pcm(
        &samples,
        audio.sample_rate,
        channels,
        &encoder_options,
        Some(&mut on_progress as &mut dyn tems_mp3::ProgressReporter),
    )
    .map_err(|error| format!("MP3 (TeMS) encoder: {error}"))?;
    progress(finalize_stage, Some(1.0));
    fs::write(output, encoded.bytes).map_err(|error| error.to_string())
}

/// The `tems-mp3` encoder selects its Layer III bitrate ladder from the
/// (core) sample rate, so snap requested values to the closest supported
/// entry. For mp3PRO the core runs at half rate above 32 kHz, which always
/// places the core on the LSF ladder (8–160 kbit/s).
fn tems_mp3_bitrate(sample_rate: u32, bitrate: u32, format: TemsMp3Format) -> u32 {
    if bitrate == 0 {
        return 0;
    }
    let core_rate = match format {
        TemsMp3Format::Mp3 => sample_rate,
        TemsMp3Format::Mp3Pro if sample_rate >= 32_000 => sample_rate / 2,
        TemsMp3Format::Mp3Pro => sample_rate,
    };
    let ladder: &[u32] = if core_rate < 32_000 {
        &tems_mp3::mp3core::LSF_L3_BITRATE_LADDER_KBPS
    } else {
        &tems_mp3::mp3core::MPEG1_L3_BITRATE_LADDER_KBPS
    };
    ladder
        .iter()
        .copied()
        .min_by_key(|supported| supported.abs_diff(bitrate))
        .unwrap_or(bitrate)
}

fn encode_flac(
    audio: &AudioBuffer<f32>,
    output: &Path,
    quality: &str,
    options: &FlacOptions,
) -> Result<(), String> {
    let config = oxiaudio_encode::FlacConfig {
        compression: flac_compression_level(quality),
        bit_depth: match options.bit_depth {
            FlacDepth::Bits16 => oxiaudio_encode::FlacBitDepth::I16,
            FlacDepth::Bits24 => oxiaudio_encode::FlacBitDepth::I24,
        },
    };
    let mut encoded = Cursor::new(Vec::new());
    oxiaudio_encode::encode_flac_with_config(audio, &mut encoded, &config)
        .map_err(|error| error.to_string())?;
    fs::write(output, encoded.into_inner()).map_err(|error| error.to_string())
}

/// FLAC quality presets map onto the encoder's 0 (fastest) to 8 (smallest)
/// compression levels.
fn flac_compression_level(quality: &str) -> u8 {
    quality
        .split(|character: char| !character.is_ascii_digit())
        .find_map(|part| part.parse::<u8>().ok())
        .unwrap_or(5)
        .min(8)
}

fn encode_flac_rivet(
    audio: &AudioBuffer<f32>,
    output: &Path,
    options: &RivetFlacOptions,
) -> Result<(), String> {
    let channels = u8::try_from(audio.channels.channel_count())
        .map_err(|_| "FLAC supports at most 8 channels".to_string())?;
    let bits_per_sample = match options.bit_depth {
        FlacDepth::Bits16 => 16,
        FlacDepth::Bits24 => 24,
    };
    let samples: Vec<i32> = audio
        .samples
        .iter()
        .map(|&sample| lossless::pcm::f32_to_int(sample, u32::from(bits_per_sample)))
        .collect();
    let mut encoder = lossless::flac::Encoder::new(lossless::flac::EncoderConfig {
        sample_rate: audio.sample_rate,
        channels,
        bits_per_sample,
        level: options.level.to_crate(),
    })
    .map_err(|error| format!("rivet-lossless FLAC: {error}"))?;
    encoder.set_threads(options.threads);
    let mut frames = encoder.encode_int(&samples);
    frames.extend(encoder.finish());
    let mut encoded = b"fLaC".to_vec();
    encoded.extend_from_slice(&encoder.metadata_blocks());
    for (frame, _) in frames {
        encoded.extend_from_slice(&frame);
    }
    fs::write(output, encoded).map_err(|error| error.to_string())
}

fn encode_alac_rivet(
    audio: &AudioBuffer<f32>,
    output: &Path,
    options: &AlacOptions,
) -> Result<(), String> {
    let channels = u8::try_from(audio.channels.channel_count())
        .map_err(|_| "ALAC supports at most 8 channels".to_string())?;
    let bits_per_sample = options.bit_depth.bits();
    let samples: Vec<i32> = audio
        .samples
        .iter()
        .map(|&sample| lossless::pcm::f32_to_int(sample, u32::from(bits_per_sample)))
        .collect();
    let mut encoder = lossless::alac::Encoder::new(audio.sample_rate, channels, bits_per_sample)
        .map_err(|error| format!("rivet-lossless ALAC: {error}"))?;
    encoder.set_threads(options.threads);
    let mut frames = encoder.encode_int(&samples);
    frames.extend(encoder.finish());
    let cookie = encoder.cookie();
    write_alac_caf(output, &cookie.to_bytes(), &frames)
}

fn write_alac_caf(
    output: &Path,
    cookie: &[u8; lossless::alac::Config::LEN],
    frames: &[(Vec<u8>, u32)],
) -> Result<(), String> {
    let mut encoded = Vec::new();
    encoded.extend_from_slice(b"caff");
    encoded.extend_from_slice(&[0, 1, 0, 0]);

    let mut description = Vec::with_capacity(40);
    let cookie_config = lossless::alac::Config::parse(cookie)
        .map_err(|error| format!("rivet-lossless ALAC cookie: {error}"))?;
    description.extend_from_slice(&f64::from(cookie_config.sample_rate).to_bits().to_be_bytes());
    description.extend_from_slice(b"alac");
    description.extend_from_slice(&0u32.to_be_bytes());
    description.extend_from_slice(&0u32.to_be_bytes());
    description.extend_from_slice(&cookie_config.frame_length.to_be_bytes());
    description.extend_from_slice(&u32::from(cookie_config.num_channels).to_be_bytes());
    description.extend_from_slice(&0u32.to_be_bytes());
    append_caf_chunk(&mut encoded, b"desc", &description);

    append_caf_chunk(&mut encoded, b"kuki", cookie);

    let data_size = frames.iter().map(|(frame, _)| frame.len()).sum::<usize>();
    let total_frames = frames
        .iter()
        .map(|(_, count)| u64::from(*count))
        .sum::<u64>();
    let mut packet_table = Vec::with_capacity(24 + frames.len() * 4);
    packet_table.extend_from_slice(&(frames.len() as u64).to_be_bytes());
    packet_table.extend_from_slice(&total_frames.to_be_bytes());
    packet_table.extend_from_slice(&0i32.to_be_bytes());
    packet_table.extend_from_slice(&0i32.to_be_bytes());
    for (frame, _) in frames {
        let mut size = frame.len() as u32;
        let mut encoded_size = [0u8; 5];
        let mut index = encoded_size.len();
        encoded_size[index - 1] = (size & 0x7f) as u8;
        index -= 1;
        size >>= 7;
        while size > 0 {
            index -= 1;
            encoded_size[index] = ((size & 0x7f) as u8) | 0x80;
            size >>= 7;
        }
        packet_table.extend_from_slice(&encoded_size[index..]);
    }
    append_caf_chunk(&mut encoded, b"pakt", &packet_table);

    let mut data = Vec::with_capacity(data_size + 4);
    data.extend_from_slice(&0u32.to_be_bytes());
    for (frame, _) in frames {
        data.extend_from_slice(frame);
    }
    append_caf_chunk(&mut encoded, b"data", &data);
    fs::write(output, encoded).map_err(|error| error.to_string())
}

fn append_caf_chunk(output: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    output.extend_from_slice(kind);
    output.extend_from_slice(&(data.len() as u64).to_be_bytes());
    output.extend_from_slice(data);
}

fn encode_aac(audio: &AudioBuffer<f32>, output: &Path, bitrate: u32) -> Result<(), String> {
    let audio = lossy_channel_layout(audio)?;
    let mut encoded = Vec::new();
    oxiaudio_encode::encode_aac_mode(
        &audio,
        &mut encoded,
        oxiaudio_encode::AacBitrateMode::Cbr {
            target_kbps: bitrate,
        },
    )
    .map_err(|error| format!("AAC encoder: {error}"))?;
    fs::write(output, encoded).map_err(|error| error.to_string())
}

/// Profiles exposed by the FDK-backed encoder, in UI order.
pub const AAC_FDK_PROFILES: [&str; 7] = [
    "AAC-LC",
    "HE-AAC",
    "HE-AAC v2",
    "AAC-LD",
    "AAC-ELD",
    "MPEG-2 AAC-LC",
    "MPEG-2 HE-AAC",
];

/// Bitrate modes exposed by the FDK-backed encoder, in UI order.
pub const AAC_FDK_MODES: [&str; 6] = [
    "CBR",
    "VBR Very low",
    "VBR Low",
    "VBR Medium",
    "VBR High",
    "VBR Very high",
];

/// Build the compact quality description understood by [`encode_aac_fdk`].
///
/// CBR presets keep their bitrate text, while VBR modes carry no bitrate at
/// all because the FDK encoder derives it from the chosen mode.
pub fn aac_fdk_quality(profile: &str, mode: &str, bitrate_quality: &str) -> String {
    if mode == "CBR" {
        format!("{profile} · CBR · {bitrate_quality}")
    } else {
        format!("{profile} · {mode}")
    }
}

fn encode_aac_fdk(
    audio: &AudioBuffer<f32>,
    output: &Path,
    quality: &str,
    options: &AacFdkOptions,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<(), String> {
    let (profile, aot, bitrate) = aac_fdk_settings(quality)?;
    let mut audio = lossy_channel_layout(audio)?;
    let target_rate = aac_fdk_sample_rate(profile, audio.sample_rate);
    if target_rate != audio.sample_rate {
        audio = resample(&audio, target_rate, progress)?;
    }

    // HE-AAC v2 (parametric stereo) expects a stereo input, so duplicate mono
    // instead of letting the encoder reject the channel mode.
    if aot == Aot::HeAacV2 && audio.channels.channel_count() == 1 {
        let samples = audio
            .samples
            .iter()
            .flat_map(|&sample| [sample, sample])
            .collect();
        audio = AudioBuffer {
            samples,
            sample_rate: audio.sample_rate,
            channels: ChannelLayout::Stereo,
            format: SampleFormat::F32,
        };
    }

    let channel_mode = match audio.channels.channel_count() {
        0 => return Err("AAC FDK encoder: no audio channels".into()),
        1 => ChannelMode::Mono,
        _ => ChannelMode::Stereo,
    };

    progress("Encoding AAC FDK", None);
    // The low-delay profiles cannot be carried in ADTS, so the automatic
    // choice uses LOAS for them and ADTS for everything else.
    if matches!(aot, Aot::AacLd | Aot::AacEld) && options.transport == AacTransport::Adts {
        return Err(
            "AAC FDK encoder: AAC-LD/AAC-ELD cannot be carried in ADTS; use Auto or LOAS".into(),
        );
    }
    let transport = match options.transport {
        AacTransport::Adts => Transport::Adts,
        AacTransport::Loas => Transport::Loas,
        AacTransport::Auto => match aot {
            Aot::AacLd | Aot::AacEld => Transport::Loas,
            _ => Transport::Adts,
        },
    };
    let mut builder = Encoder::builder()
        .aot(aot)
        .sample_rate(audio.sample_rate)
        .channel_mode(channel_mode)
        .bitrate(bitrate)
        .transport(transport);
    if let Some(on) = options.afterburner.value() {
        builder = builder.afterburner(on);
    }
    if let Some(khz) = options.bandwidth_khz {
        let bandwidth = khz
            .saturating_mul(1_000)
            .min(audio.sample_rate.saturating_div(2));
        if bandwidth > 0 {
            builder = builder.bandwidth(bandwidth);
        }
    }
    if let Some(on) = options.protection.value() {
        builder = builder.protection(on);
    }
    if matches!(bitrate, Bitrate::Vbr(_)) {
        if let Some(kbps) = options.peak_bitrate_kbps {
            builder = builder.peak_bitrate(kbps.saturating_mul(1_000));
        }
    }
    let mut encoder = builder
        .build()
        .map_err(|error| format!("AAC FDK encoder: {error}"))?;
    let info = encoder
        .info()
        .map_err(|error| format!("AAC FDK encoder: {error}"))?;
    let mut out = vec![0u8; (info.max_out_buf_bytes() as usize).max(8_192)];

    let channels = audio.channels.channel_count().max(1);
    let pcm: Vec<i16> = audio
        .samples
        .iter()
        .map(|sample| (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16)
        .collect();
    let total_frames = pcm.len() / channels;
    let mut consumed_frames = 0usize;
    let mut encoded = Vec::new();
    let mut last_reported = 0.0f32;
    let mut input = &pcm[..];
    while !input.is_empty() {
        let result = encoder
            .encode(input, &mut out)
            .map_err(|error| format!("AAC FDK encoder: {error}"))?;
        encoded.extend_from_slice(&out[..result.out_bytes()]);
        let consumed = result.in_samples().min(input.len());
        if consumed == 0 {
            return Err("AAC FDK encoder made no progress".into());
        }
        input = &input[consumed..];
        consumed_frames += consumed / channels;
        let fraction = (consumed_frames as f32 / total_frames.max(1) as f32).min(0.99);
        if fraction >= 0.99 || fraction - last_reported >= 0.005 {
            progress("Encoding AAC FDK", Some(fraction));
            last_reported = fraction;
        }
    }

    progress("Finalizing AAC FDK", None);
    loop {
        match encoder.flush(&mut out) {
            Ok(result) => encoded.extend_from_slice(&out[..result.out_bytes()]),
            Err(EncoderError::EncodeEof) => break,
            Err(error) => return Err(format!("AAC FDK encoder: {error}")),
        }
    }
    fs::write(output, encoded).map_err(|error| error.to_string())
}

/// Parse `"AAC-LC · CBR · High · 192 kbps"` or `"HE-AAC · VBR High"` into the
/// encoder's profile, object type and bitrate configuration.
fn aac_fdk_settings(quality: &str) -> Result<(&'static str, Aot, Bitrate), String> {
    let parts: Vec<&str> = quality
        .split('·')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    let mode_index = parts
        .iter()
        .position(|part| *part == "CBR" || part.starts_with("VBR"))
        .ok_or_else(|| format!("AAC FDK encoder: missing bitrate mode in {quality:?}"))?;

    let profile_label = parts[..mode_index].join(" · ");
    let profile = AAC_FDK_PROFILES
        .into_iter()
        .find(|candidate| candidate.eq_ignore_ascii_case(&profile_label))
        .ok_or_else(|| format!("AAC FDK encoder: unknown profile {profile_label:?}"))?;
    let aot = match profile {
        "AAC-LC" => Aot::AacLc,
        "HE-AAC" => Aot::HeAac,
        "HE-AAC v2" => Aot::HeAacV2,
        "AAC-LD" => Aot::AacLd,
        "AAC-ELD" => Aot::AacEld,
        "MPEG-2 AAC-LC" => Aot::Mpeg2AacLc,
        "MPEG-2 HE-AAC" => Aot::Mpeg2HeAac,
        _ => unreachable!("profile matched AAC_FDK_PROFILES"),
    };

    let mode_label = parts[mode_index];
    let bitrate = match mode_label {
        "CBR" => Bitrate::Cbr(
            parts[mode_index + 1..]
                .iter()
                .find_map(|part| {
                    part.split_whitespace()
                        .find_map(|word| word.parse::<u32>().ok())
                })
                .unwrap_or(192)
                .clamp(8, 512)
                * 1_000,
        ),
        "VBR Very low" => Bitrate::Vbr(BitrateMode::VbrVeryLow),
        "VBR Low" => Bitrate::Vbr(BitrateMode::VbrLow),
        "VBR Medium" => Bitrate::Vbr(BitrateMode::VbrMedium),
        "VBR High" => Bitrate::Vbr(BitrateMode::VbrHigh),
        "VBR Very high" => Bitrate::Vbr(BitrateMode::VbrVeryHigh),
        other => return Err(format!("AAC FDK encoder: unknown bitrate mode {other:?}")),
    };

    Ok((profile, aot, bitrate))
}

/// Resample to a rate accepted by the selected FDK profile. HE-AAC and the
/// low-delay profiles top out at 48 kHz, while AAC-LC also accepts 64/88.2/96 kHz.
fn aac_fdk_sample_rate(profile: &str, rate: u32) -> u32 {
    let supported: &[u32] = match profile {
        "HE-AAC" | "HE-AAC v2" | "MPEG-2 HE-AAC" | "AAC-ELD" => {
            &[16_000, 22_050, 24_000, 32_000, 44_100, 48_000]
        }
        "AAC-LD" => &[
            8_000, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000,
        ],
        _ => &[
            8_000, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 64_000, 88_200,
            96_000,
        ],
    };
    if supported.contains(&rate) {
        rate
    } else {
        supported
            .iter()
            .copied()
            .min_by_key(|candidate| candidate.abs_diff(rate))
            .unwrap_or(48_000)
    }
}

fn encode_m4a(audio: &AudioBuffer<f32>, output: &Path) -> Result<(), String> {
    let audio = lossy_channel_layout(audio)?;
    let mut encoded = Vec::new();
    oxiaudio_encode::encode_m4a(&audio, &mut encoded)
        .map_err(|error| format!("M4A encoder: {error}"))?;
    fs::write(output, encoded).map_err(|error| error.to_string())
}

fn encode_vorbis(
    audio: &AudioBuffer<f32>,
    output: &Path,
    quality: &str,
    options: &VorbisOptions,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<(), String> {
    let mut audio = lossy_channel_layout(audio)?;
    // libvorbis has an encoder setup for every rate in 1..=200 kHz. Resample
    // anything above that rather than failing the whole conversion.
    if audio.sample_rate > 200_000 {
        audio = resample(&audio, 48_000, progress)?;
    }

    progress("Encoding Vorbis", Some(0.0));
    let channel_count = audio.channels.channel_count();
    let channels = u16::try_from(channel_count)
        .ok()
        .and_then(oxivorbis::Channels::new)
        .ok_or_else(|| format!("Vorbis encoder: unsupported channel count {channel_count}"))?;
    let rate = oxivorbis::SampleRate::new(audio.sample_rate).ok_or_else(|| {
        format!(
            "Vorbis encoder: unsupported sample rate {} Hz",
            audio.sample_rate
        )
    })?;
    let quality = vorbis_quality_from_label(quality);
    let mut tuning = oxivorbis::EncoderTuning::default();
    if let Some(khz) = options.lowpass_khz {
        tuning = tuning.with_lowpass_khz(f64::from(khz));
    }
    if let Some(db) = options.impulse_noisetune_db {
        tuning = tuning.with_impulse_noisetune(f64::from(db));
    }
    if options.disable_coupling {
        tuning = tuning.with_coupling_disabled();
    }
    let vorbis_options = oxivorbis::Options::default()
        .with_quality(
            oxivorbis::Quality::new(quality)
                .ok_or_else(|| format!("Vorbis encoder: invalid quality {quality}"))?,
        )
        .with_encoder_tuning(tuning);

    let total_frames = audio.samples.len() / channel_count;
    if total_frames == 0 {
        return Err("Vorbis encoder: no audio samples".into());
    }

    let file = fs::File::create(output).map_err(|error| error.to_string())?;
    let sink = std::io::BufWriter::new(file);
    let mut writer = match options.mode {
        VorbisMode::Vbr => oxivorbis::OggWriter::new(sink, rate, channels, &vorbis_options)
            .map_err(|error| format!("Vorbis encoder: {error}"))?,
        VorbisMode::Abr | VorbisMode::Cbr => {
            let range =
                oxivorbis::BitrateMode::supported_kbps(rate, channels).ok_or_else(|| {
                    format!(
                        "Vorbis encoder: managed bitrate is not available at {} Hz / {} channels",
                        audio.sample_rate, channel_count
                    )
                })?;
            let kbps = options.target_kbps.clamp(*range.start(), *range.end());
            let mode = match options.mode {
                VorbisMode::Abr => oxivorbis::BitrateMode::average(kbps),
                VorbisMode::Cbr => oxivorbis::BitrateMode::Average {
                    kbps,
                    min_kbps: Some(kbps),
                    max_kbps: Some(kbps),
                },
                VorbisMode::Vbr => unreachable!(),
            };
            oxivorbis::OggWriter::with_bitrate(
                sink,
                rate,
                channels,
                &vorbis_options,
                &oxivorbis::Bitrate::new(mode),
            )
            .map_err(|error| format!("Vorbis encoder: {error}"))?
        }
    };

    // Feed roughly one second at a time so the UI gets a real progress
    // fraction instead of a single 0 -> 1 jump. oxivorbis streams pages out
    // as it goes, and the output is identical to a one-shot encode.
    let chunk_samples = (audio.sample_rate as usize).max(1) * channel_count;
    let mut fed_frames = 0usize;
    for chunk in audio.samples.chunks(chunk_samples) {
        writer
            .write_f32(chunk)
            .map_err(|error| format!("Vorbis encoder: {error}"))?;
        fed_frames += chunk.len() / channel_count;
        let fraction = (fed_frames as f32 / total_frames as f32).clamp(0.0, 0.99);
        progress("Encoding Vorbis", Some(fraction));
    }
    writer
        .finish()
        .map_err(|error| format!("Vorbis encoder: {error}"))?;
    progress("Encoding Vorbis", Some(1.0));
    Ok(())
}

/// Parse a Vorbis quality label (`Q6`, `6`, `Q6.5`). The default matches the
/// historical "High · 192 kbps" preset (q6).
fn vorbis_quality_from_label(label: &str) -> f32 {
    label
        .split(|character: char| !(character.is_ascii_digit() || character == '.'))
        .find_map(|part| part.parse::<f32>().ok())
        .map(|quality| quality.clamp(0.0, 10.0))
        .unwrap_or(6.0)
}

fn opus_bandwidth(value: AudioBandwidth) -> Option<rusty_opus::Bandwidth> {
    match value {
        AudioBandwidth::Auto => None,
        AudioBandwidth::Narrowband => Some(rusty_opus::Bandwidth::Narrowband),
        AudioBandwidth::Mediumband => Some(rusty_opus::Bandwidth::Mediumband),
        AudioBandwidth::Wideband => Some(rusty_opus::Bandwidth::Wideband),
        AudioBandwidth::Superwideband => Some(rusty_opus::Bandwidth::Superwideband),
        AudioBandwidth::Fullband => Some(rusty_opus::Bandwidth::Fullband),
    }
}

fn oac_bandwidth(value: AudioBandwidth) -> Option<oac::Bandwidth> {
    match value {
        AudioBandwidth::Auto => None,
        AudioBandwidth::Narrowband => Some(oac::Bandwidth::Narrowband),
        AudioBandwidth::Mediumband => Some(oac::Bandwidth::Mediumband),
        AudioBandwidth::Wideband => Some(oac::Bandwidth::Wideband),
        AudioBandwidth::Superwideband => Some(oac::Bandwidth::Superwideband),
        AudioBandwidth::Fullband => Some(oac::Bandwidth::Fullband),
    }
}

fn encode_opus(
    audio: &AudioBuffer<f32>,
    output: &Path,
    bitrate: u32,
    options: &OpusOptions,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<(), String> {
    let mut audio = lossy_channel_layout(audio)?;
    if audio.sample_rate != 48_000 {
        audio = resample(&audio, 48_000, progress)?;
    }
    let channels = audio.channels.channel_count();
    let frame_samples = ((options.frame_ms * 48.0).round() as usize).clamp(120, 2_880);
    let application = match options.application {
        OpusApplication::Audio => rusty_opus::Application::Audio,
        OpusApplication::Voip => rusty_opus::Application::Voip,
        OpusApplication::LowDelay => rusty_opus::Application::RestrictedLowDelay,
    };
    let mut encoder = rusty_opus::OpusEncoder::new(48_000, channels, application)
        .map_err(|error| format!("Opus encoder: {error}"))?;
    encoder.bitrate_bps = (bitrate * 1_000) as i32;
    encoder.complexity = i32::from(options.complexity);
    encoder.use_cbr = options.cbr;
    encoder.use_inband_fec = options.fec;
    encoder.use_dtx = options.dtx;
    encoder.packet_loss_perc = i32::from(options.packet_loss);
    encoder.force_bandwidth = opus_bandwidth(options.bandwidth);
    encoder.signal_type = match options.signal {
        SignalChoice::Auto => None,
        SignalChoice::Voice => Some(rusty_opus::SignalType::Voice),
        SignalChoice::Music => Some(rusty_opus::SignalType::Music),
    };

    // Opus always codes at 48 kHz. The pre-skip is the encoder's look-ahead
    // (2.5 ms for the CELT/hybrid path at 48 kHz) that the decoder discards.
    const PRE_SKIP: usize = 120;
    let pre_skip = PRE_SKIP as u16;
    let mut head = Vec::with_capacity(19);
    head.extend_from_slice(b"OpusHead");
    head.push(1);
    head.push(channels as u8);
    head.extend_from_slice(&pre_skip.to_le_bytes());
    head.extend_from_slice(&48_000u32.to_le_bytes());
    head.extend_from_slice(&0i16.to_le_bytes());
    head.push(0); // channel mapping family 0 (mono/stereo)

    let mut tags = Vec::new();
    tags.extend_from_slice(b"OpusTags");
    let vendor = b"TeMS Audio Converter";
    tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    tags.extend_from_slice(vendor);
    tags.extend_from_slice(&0u32.to_le_bytes()); // no user comments

    let serial = 0x5465_4d53;
    let mut writer = ogg::PacketWriter::new(Vec::new());
    writer
        .write_packet(head, serial, ogg::PacketWriteEndInfo::EndPage, 0)
        .map_err(|error| format!("Opus container: {error}"))?;
    writer
        .write_packet(tags, serial, ogg::PacketWriteEndInfo::EndPage, 0)
        .map_err(|error| format!("Opus container: {error}"))?;

    let frame_len = frame_samples * channels;
    let total_frames = audio.samples.len() / channels;
    // Pad with the encoder look-ahead so the final input samples are not lost;
    // the decoder trims that padding using the final granule position.
    let padded_frames = total_frames + PRE_SKIP;
    let frame_count = padded_frames.div_ceil(frame_samples).max(1);
    let mut packet = vec![0u8; 8_192];
    let mut padded = vec![0.0f32; frame_len];
    progress("Encoding Opus", Some(0.0));

    for index in 0..frame_count {
        let start = index * frame_len;
        let end = (start + frame_len).min(audio.samples.len());
        padded.fill(0.0);
        if start < end {
            padded[..end - start].copy_from_slice(&audio.samples[start..end]);
        }
        let size = encoder
            .encode(&padded, frame_samples, &mut packet)
            .map_err(|error| format!("Opus encoder: {error}"))?;

        let last = index + 1 == frame_count;
        // Granule positions count decoded samples; the last one keeps the
        // look-ahead padding and the decoder subtracts the pre-skip itself.
        let granule = if last {
            (total_frames + PRE_SKIP) as u64
        } else {
            ((index + 1) * frame_samples) as u64
        };
        writer
            .write_packet(
                packet[..size].to_vec(),
                serial,
                if last {
                    ogg::PacketWriteEndInfo::EndStream
                } else {
                    ogg::PacketWriteEndInfo::NormalPacket
                },
                granule,
            )
            .map_err(|error| format!("Opus container: {error}"))?;

        let fraction = (index + 1) as f32 / frame_count as f32;
        if last || index % 32 == 31 {
            progress("Encoding Opus", Some(fraction));
        }
    }

    let encoded = writer.into_inner();
    fs::write(output, encoded).map_err(|error| error.to_string())
}

fn encode_oac(
    audio: &AudioBuffer<f32>,
    output: &Path,
    bitrate: u32,
    options: &OacOptions,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<(), String> {
    use oac::ogg::{OacHead, OacTags, OggWriter};

    let mut audio = audio.clone();
    if !matches!(audio.sample_rate, 8_000 | 12_000 | 16_000 | 24_000 | 48_000) {
        let target_rate = [8_000u32, 12_000, 16_000, 24_000, 48_000]
            .into_iter()
            .min_by_key(|rate| rate.abs_diff(audio.sample_rate))
            .unwrap();
        audio = resample(&audio, target_rate, progress)?;
    }
    let channels = audio.channels.channel_count();
    let application = match options.application {
        OacApplication::Audio => oac::Application::Audio,
        OacApplication::Voip => oac::Application::Voip,
        OacApplication::LowDelay => oac::Application::RestrictedLowDelay,
        OacApplication::CeltOnly => oac::Application::RestrictedCelt,
    };
    let mut config = oac::EncoderConfig::new(audio.sample_rate, channels as u16, application);
    config.bitrate_bps = bitrate.saturating_mul(1_000);
    config.complexity = options.complexity;
    config.use_cbr = options.cbr;
    config.use_inband_fec = options.fec;
    config.packet_loss_percent = options.packet_loss;
    config.signal = match options.signal {
        SignalChoice::Auto => None,
        SignalChoice::Voice => Some(oac::Signal::Voice),
        SignalChoice::Music => Some(oac::Signal::Music),
    };
    config.bandwidth = oac_bandwidth(options.bandwidth);
    config.max_bandwidth = oac_bandwidth(options.max_bandwidth);
    config.format = if options.ambisonics {
        oac::Format::Ambisonics
    } else {
        oac::Format::Standard
    };
    let mut encoder =
        oac::Encoder::new(config.clone()).map_err(|error| format!("OAC encoder: {error}"))?;
    let total_frames = audio.samples.len() / channels;
    let mut writer = OggWriter::new(
        fs::File::create(output).map_err(|error| error.to_string())?,
        OacHead::from_config(&config, 0),
        OacTags::new("TeMS Audio Converter"),
    )
    .map_err(|error| format!("OAC container: {error}"))?;
    writer
        .set_total_samples(total_frames as u64)
        .map_err(|error| format!("OAC container: {error}"))?;
    encoder.set_total_samples(total_frames as u64);

    let frame_units = ((options.frame_ms / 2.5).round() as usize).max(1);
    let frame_capacity = (audio.sample_rate as usize * frame_units / 400).max(1);
    let frame_samples = frame_capacity * channels;
    let mut input = vec![0.0f32; frame_samples];
    let mut packet = vec![0u8; 65_536];
    let frame_count = total_frames.div_ceil(frame_capacity);
    let mut offset = 0usize;
    for _ in 0..frame_count {
        input.fill(0.0);
        let count = (total_frames - offset).min(frame_capacity);
        input[..count * channels]
            .copy_from_slice(&audio.samples[offset * channels..(offset + count) * channels]);
        let written = encoder
            .encode(&input, frame_capacity, &mut packet)
            .map_err(|error| format!("OAC encoder: {error}"))?;
        writer
            .write_packet(&packet[..written])
            .map_err(|error| format!("OAC container: {error}"))?;
        offset += count;
        progress(
            "Encoding OAC",
            Some((offset as f32 / total_frames.max(1) as f32).clamp(0.0, 1.0)),
        );
    }
    encoder.finish();
    writer
        .finish()
        .map_err(|error| format!("OAC container: {error}"))?;
    let _ = writer.into_inner();
    Ok(())
}

fn encode_wav(audio: &AudioBuffer<f32>, output: &Path) -> Result<(), String> {
    let mut encoded = Cursor::new(Vec::new());
    oxiaudio_encode::encode_wav_with_config(
        audio,
        &mut encoded,
        &oxiaudio_encode::WavEncodeConfig::default(),
    )
    .map_err(|error| error.to_string())?;
    fs::write(output, encoded.into_inner()).map_err(|error| error.to_string())
}

fn encode_aiff(audio: &AudioBuffer<f32>, output: &Path) -> Result<(), String> {
    oxiaudio_encode::write_aiff_file(audio, output).map_err(|error| error.to_string())
}

fn encode_vqf(
    audio: &AudioBuffer<f32>,
    output: &Path,
    quality: &str,
    options: &VqfOptions,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<(), String> {
    // VQF only accepts mono or stereo and a fixed set of sample-rate/bitrate
    // modes, so always resample to the mode selected by the quality preset.
    let mut audio = lossy_channel_layout(audio)?;
    let (sample_rate, bit_rate_per_channel) = vqf_mode_from_quality(quality);
    if audio.sample_rate != sample_rate {
        audio = resample(&audio, sample_rate, progress)?;
    }

    let channels = audio.channels.channel_count() as u8;
    let config = twinvq::VqfEncoderConfig::new(sample_rate, channels, bit_rate_per_channel);
    progress("Encoding VQF", None);
    let mut encoder =
        twinvq::VqfEncoder::new(config).map_err(|error| format!("VQF encoder: {error}"))?;
    if options.headroom_db > 0.0 {
        encoder.set_headroom_db(options.headroom_db);
    }
    if options.force_short_frames {
        encoder.set_force_short_frames(true);
    } else if options.force_medium_frames {
        encoder.set_force_medium_frames(true);
    }
    if options.auto_medium {
        encoder.set_auto_medium(true);
    }
    if options.legacy_long_lpc {
        encoder.set_legacy_long_lpc(true);
    }
    if options.auto_window_switching {
        encoder.set_auto_window_switching(true);
    }
    if options.window_hangover > 0 {
        encoder.set_window_hangover(options.window_hangover);
    }
    let mut last_reported = 0.0f32;
    let encoded = encoder
        .encode_interleaved_with_progress(&audio.samples, |status| {
            let fraction = status.fraction() as f32;
            // The final callback also fires for the header/final assembly step,
            // so always forward it even when the fraction has not moved.
            let finalizing = matches!(status.phase, twinvq::EncodePhase::Finalizing);
            if finalizing || fraction >= 1.0 || fraction - last_reported >= 0.005 {
                progress("Encoding VQF", Some(fraction));
                last_reported = fraction;
            }
        })
        .map_err(|error| format!("VQF encoder: {error}"))?;
    fs::write(output, encoded).map_err(|error| error.to_string())
}

fn encode_bonk(
    audio: &AudioBuffer<f32>,
    output: &Path,
    quality: &str,
    options: &BonkOptions,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<(), String> {
    use std::io::Write;

    let lossless = quality.eq_ignore_ascii_case("Lossless");
    let channels = audio.channels.channel_count();
    let channels = u8::try_from(channels)
        .map_err(|_| "BONK encoder: too many channels for the stream header".to_string())?;
    let total_samples = audio.samples.len() as u64;
    if total_samples == 0 {
        return Err("BONK encoder: no audio samples to encode".into());
    }
    if total_samples % u64::from(channels) != 0 {
        return Err("BONK encoder: sample count is not a multiple of the channel count".into());
    }

    let info = bonk::AudioInfo {
        sample_rate: audio.sample_rate,
        channels,
        total_samples,
    };
    let options = bonk::EncodeOptions {
        lossless,
        // Lossless mode ignores these two values, but keep the header intent
        // explicit and let the crate apply its usual lossless defaults.
        quality: if lossless { 0.0 } else { options.quality },
        down_sampling: if lossless { 1 } else { options.down_sampling },
        predictor_taps: options.predictor_taps,
        mid_side: options.mid_side,
        samples_per_packet: options.samples_per_packet,
        comment: options.comment.replace('\0', ""),
    };

    progress("Preparing BONK", None);
    let file = fs::File::create(output).map_err(|error| error.to_string())?;
    let writer = std::io::BufWriter::new(file);
    let mut encoder = bonk::Encoder::new(writer, info, options)
        .map_err(|error| format!("BONK encoder: {error}"))?;

    let samples: Vec<i16> = audio
        .samples
        .iter()
        .map(|&sample| (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16)
        .collect();
    let mut written = 0usize;
    let mut last_reported = 0.0f32;
    for chunk in samples.chunks(8_192) {
        encoder
            .write_samples(chunk)
            .map_err(|error| format!("BONK encoder: {error}"))?;
        written += chunk.len();
        let fraction = written as f32 / samples.len() as f32;
        if fraction - last_reported >= 0.01 {
            progress("Encoding BONK", Some(fraction));
            last_reported = fraction;
        }
    }

    let mut writer = encoder
        .finish()
        .map_err(|error| format!("BONK encoder: {error}"))?;
    writer
        .flush()
        .map_err(|error| format!("BONK encoder: {error}"))?;
    progress("Finalizing BONK", Some(1.0));
    Ok(())
}

fn encode_taa(
    audio: &AudioBuffer<f32>,
    output: &Path,
    quality: &str,
    options: &TaaOptions,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<(), String> {
    let mut audio = lossy_channel_layout(audio)?;
    // TAA only defines 44.1 and 48 kHz streams. Pick the closer rate so
    // ordinary 32/96 kHz sources convert without user intervention.
    if !matches!(audio.sample_rate, 44_100 | 48_000) {
        let target_rate = [44_100u32, 48_000]
            .into_iter()
            .min_by_key(|rate| rate.abs_diff(audio.sample_rate))
            .unwrap();
        audio = resample(&audio, target_rate, progress)?;
    }
    let channels = u8::try_from(audio.channels.channel_count())
        .map_err(|_| "TAA encoder: unsupported channel count".to_string())?;
    let samples: Vec<i16> = audio
        .samples
        .iter()
        .map(|sample| (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16)
        .collect();
    let mut config = taa::EncodeConfig::new(taa_bitrate_from_quality(quality))
        .with_block_switching(options.block_switching)
        .with_stereo_ms(options.stereo_ms)
        .with_pns(options.pns)
        .with_intensity_stereo(options.intensity_stereo)
        .with_per_band(options.per_band)
        .with_tns(options.tns)
        .with_pvq(options.pvq)
        .with_reservoir(options.reservoir)
        .with_lightweight(options.lightweight)
        .with_parametric_stereo(options.parametric_stereo)
        .with_sbr(options.sbr);
    if let Some(tilt) = options.spectral_tilt {
        config = config.with_spectral_tilt(tilt);
    }
    if let Some(smoothing) = options.shape_smoothing.to_crate() {
        config = config.with_shape_smoothing(smoothing);
    }

    progress("Encoding TAA", Some(0.0));
    let file = fs::File::create(output).map_err(|error| error.to_string())?;
    let mut writer = std::io::BufWriter::new(file);
    taa::encode_pcm_with_progress(
        &samples,
        taa::PcmFormat::new(audio.sample_rate, channels),
        config,
        &mut writer,
        |status| {
            progress("Encoding TAA", Some(status.progress() as f32));
        },
    )
    .map_err(|error| format!("TAA encoder: {error}"))?;
    progress("Encoding TAA", Some(1.0));
    Ok(())
}

fn encode_optimfrog(
    audio: &AudioBuffer<f32>,
    output: &Path,
    options: &OptimFrogOptions,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<(), String> {
    let channels = audio.channels.channel_count();
    if channels != 1 && channels != 2 {
        return Err(format!(
            "OptimFROG encoder: only mono and stereo audio is supported (got {channels} channels)"
        ));
    }
    if audio.samples.is_empty() {
        return Err("OptimFROG encoder: no audio samples to encode".into());
    }
    if audio.samples.len() % channels != 0 {
        return Err(
            "OptimFROG encoder: sample count is not a multiple of the channel count".into(),
        );
    }
    let sample_type = options.sample_format.to_crate();
    let format = openfrog::AudioFormat::new(channels as u32, audio.sample_rate, sample_type)
        .map_err(|error| format!("OptimFROG encoder: {error}"))?;
    let pcm = optimfrog_pcm_from_f32(&audio.samples, sample_type)?;
    let header = match u32::try_from(pcm.len()) {
        Ok(len) => openfrog::make_wav_header(&format, len),
        Err(_) => Vec::new(),
    };
    let config = options.to_crate_config();

    progress("Preparing OptimFROG", Some(0.0));
    let mut last_stage = "";
    let mut last_fraction = -1.0f32;
    let encoded =
        openfrog::encode_pcm_with_progress(format, &header, &pcm, &[], config, |status| {
            let stage = match status.stage {
                openfrog::EncodeStage::Pending | openfrog::EncodeStage::Preparing => {
                    "Preparing OptimFROG"
                }
                openfrog::EncodeStage::Encoding => "Encoding OptimFROG",
                openfrog::EncodeStage::Finalizing | openfrog::EncodeStage::Completed => {
                    "Finalizing OptimFROG"
                }
                openfrog::EncodeStage::Failed => "OptimFROG encoding failed",
            };
            let fraction = (status.fraction as f32).clamp(0.0, 1.0);
            if stage != last_stage || fraction >= 1.0 || fraction - last_fraction >= 0.005 {
                progress(stage, Some(fraction));
                last_stage = stage;
                last_fraction = fraction;
            }
        })
        .map_err(|error| format!("OptimFROG encoder: {error}"))?;
    progress("Finalizing OptimFROG", Some(1.0));
    fs::write(output, encoded).map_err(|error| error.to_string())
}

/// Quantize normalized interleaved `f32` samples into the packed PCM layout
/// expected by the OptimFROG encoder.
fn optimfrog_pcm_from_f32(
    samples: &[f32],
    sample_type: openfrog::SampleType,
) -> Result<Vec<u8>, String> {
    use openfrog::SampleType;
    let bytes_per_sample = sample_type.bytes_per_sample();
    let mut pcm = Vec::with_capacity(samples.len() * bytes_per_sample);
    match sample_type {
        SampleType::Uint8 => {
            for &sample in samples {
                let value = (f64::from(sample.clamp(-1.0, 1.0)) * 128.0).round() as i32 + 128;
                pcm.push(value.clamp(0, 255) as u8);
            }
        }
        SampleType::Sint16 => {
            for &sample in samples {
                let value = (f64::from(sample.clamp(-1.0, 1.0)) * 32_768.0).round() as i32;
                let value = value.clamp(-32_768, 32_767) as i16;
                pcm.extend_from_slice(&value.to_le_bytes());
            }
        }
        SampleType::Sint24 => {
            for &sample in samples {
                let value = (f64::from(sample.clamp(-1.0, 1.0)) * 8_388_608.0).round();
                let value = value.clamp(-8_388_608.0, 8_388_607.0) as i32;
                let raw = value as u32;
                pcm.extend_from_slice(&[
                    (raw & 0xFF) as u8,
                    ((raw >> 8) & 0xFF) as u8,
                    ((raw >> 16) & 0xFF) as u8,
                ]);
            }
        }
        SampleType::Sint32 => {
            for &sample in samples {
                let value = (f64::from(sample.clamp(-1.0, 1.0)) * 2_147_483_648.0).round();
                let value = value.clamp(-2_147_483_648.0, 2_147_483_647.0) as i32;
                pcm.extend_from_slice(&value.to_le_bytes());
            }
        }
        other => {
            return Err(format!(
                "OptimFROG encoder: unsupported output sample type {}",
                other.name()
            ));
        }
    }
    Ok(pcm)
}

/// Parse a VQF quality preset such as `"High · 44.1 kHz · 40 kbps/ch"` into
/// the encoder's sample rate and per-channel bitrate.
///
/// The extended presets append the stereo total, for example
/// `"Extended · 44.1 kHz · 64 kbps/ch (128 kbps stereo)"`, so the units are
/// matched inside a segment rather than only at its end.
fn vqf_mode_from_quality(quality: &str) -> (u32, u32) {
    let mut sample_rate = 44_100;
    let mut bit_rate_per_channel = 48;
    for part in quality.split('·') {
        let part = part.trim();
        if let Some(index) = part.find("kbps/ch") {
            if let Ok(bitrate) = part[..index].trim().parse::<u32>() {
                bit_rate_per_channel = bitrate;
            }
        } else if let Some(index) = part.find("kHz") {
            if let Ok(khz) = part[..index].trim().parse::<f32>() {
                sample_rate = (khz * 1_000.0).round() as u32;
            }
        }
    }
    (sample_rate, bit_rate_per_channel)
}

pub(crate) fn lossy_channel_layout(audio: &AudioBuffer<f32>) -> Result<AudioBuffer<f32>, String> {
    let channels = audio.channels.channel_count();
    if channels <= 2 {
        return Ok(audio.clone());
    }

    let mut samples = Vec::with_capacity(audio.samples.len() / channels * 2);
    for frame in audio.samples.chunks_exact(channels) {
        let (mut left, mut right) = (0.0, 0.0);
        for (index, &sample) in frame.iter().enumerate() {
            match index {
                0 => left += sample,
                1 => right += sample,
                2 => {
                    left += sample * std::f32::consts::FRAC_1_SQRT_2;
                    right += sample * std::f32::consts::FRAC_1_SQRT_2;
                }
                3 => {}
                index if index % 2 == 0 => left += sample * std::f32::consts::FRAC_1_SQRT_2,
                _ => right += sample * std::f32::consts::FRAC_1_SQRT_2,
            }
        }
        samples.extend([left.clamp(-1.0, 1.0), right.clamp(-1.0, 1.0)]);
    }

    Ok(AudioBuffer {
        samples,
        sample_rate: audio.sample_rate,
        channels: ChannelLayout::Stereo,
        format: SampleFormat::F32,
    })
}

pub(crate) fn resample(
    audio: &AudioBuffer<f32>,
    target_rate: u32,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<AudioBuffer<f32>, String> {
    if audio.sample_rate == 0 || target_rate == 0 {
        return Err("Cannot resample audio with an invalid sample rate".into());
    }
    if audio.sample_rate == target_rate {
        return Ok(audio.clone());
    }

    let channels = audio.channels.channel_count();
    let input_frames = audio.samples.len() / channels;
    if input_frames == 0 {
        return Err("Cannot resample empty audio".into());
    }
    let ratio = f64::from(target_rate) / f64::from(audio.sample_rate);
    let chunk_frames = input_frames.clamp(32, 16_384);
    let parameters = SincInterpolationParameters {
        sinc_len: 128,
        f_cutoff: 0.95,
        interpolation: SincInterpolationType::Cubic,
        oversampling_factor: 256,
        window: WindowFunction::BlackmanHarris2,
    };
    let mut resampler = SincFixedIn::<f32>::new(ratio, 1.0, parameters, chunk_frames, channels)
        .map_err(|error| format!("Resampler setup: {error}"))?;

    let input: Vec<Vec<f32>> = (0..channels)
        .map(|channel| {
            audio
                .samples
                .iter()
                .skip(channel)
                .step_by(channels)
                .copied()
                .collect()
        })
        .collect();
    let mut output: Vec<Vec<f32>> = (0..channels)
        .map(|_| Vec::with_capacity((input_frames as f64 * ratio).ceil() as usize))
        .collect();

    let mut offset = 0;
    let mut last_reported = 0.0f32;
    progress("Resampling", Some(0.0));
    while offset < input_frames {
        let frames = resampler.input_frames_next();
        let available = (input_frames - offset).min(frames);
        if available < frames {
            break;
        }
        let chunk: Vec<Vec<f32>> = input
            .iter()
            .map(|channel| channel[offset..offset + frames].to_vec())
            .collect();
        let resampled = resampler
            .process(&chunk, None)
            .map_err(|error| format!("Resampling audio: {error}"))?;
        for (target, channel) in output.iter_mut().zip(resampled) {
            target.extend(channel);
        }
        offset += frames;
        let fraction = offset as f32 / input_frames as f32;
        if fraction - last_reported >= 0.01 {
            progress("Resampling", Some(fraction));
            last_reported = fraction;
        }
    }
    if offset < input_frames {
        let tail = input
            .iter()
            .map(|channel| channel[offset..].to_vec())
            .collect::<Vec<_>>();
        let resampled = resampler
            .process_partial(Some(&tail), None)
            .map_err(|error| format!("Flushing resampler: {error}"))?;
        for (target, channel) in output.iter_mut().zip(resampled) {
            target.extend(channel);
        }
    }
    progress("Resampling", Some(1.0));

    let silence = vec![vec![0.0; chunk_frames]; channels];
    let flushed = resampler
        .process(&silence, None)
        .map_err(|error| format!("Flushing resampler: {error}"))?;
    for (target, channel) in output.iter_mut().zip(flushed) {
        target.extend(channel);
    }

    let expected_frames = (input_frames as f64 * ratio).round() as usize;
    for channel in &mut output {
        channel.truncate(expected_frames);
    }
    let output_frames = output.iter().map(Vec::len).min().unwrap_or_default();
    let mut interleaved = Vec::with_capacity(output_frames * channels);
    for frame in 0..output_frames {
        for channel in &output {
            interleaved.push(channel[frame]);
        }
    }
    Ok(AudioBuffer {
        samples: interleaved,
        sample_rate: target_rate,
        channels: audio.channels,
        format: SampleFormat::F32,
    })
}

fn channel_layout(channels: usize) -> Result<ChannelLayout, String> {
    match channels {
        1 => Ok(ChannelLayout::Mono),
        2 => Ok(ChannelLayout::Stereo),
        4 => Ok(ChannelLayout::Quad),
        6 => Ok(ChannelLayout::Surround51),
        8 => Ok(ChannelLayout::Surround71),
        12 => Ok(ChannelLayout::Atmos714),
        _ => Err(format!("Unsupported channel count: {channels}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_audio() -> AudioBuffer<f32> {
        let sample_rate = 48_000;
        let frames = sample_rate / 10;
        let samples = (0..frames)
            .flat_map(|frame| {
                let sample =
                    (std::f32::consts::TAU * 440.0 * frame as f32 / sample_rate as f32).sin() * 0.2;
                [sample, sample]
            })
            .collect();
        AudioBuffer {
            samples,
            sample_rate,
            channels: ChannelLayout::Stereo,
            format: SampleFormat::F32,
        }
    }

    #[test]
    fn ape_pcm_conversion_handles_bit_depths() {
        use ape_decoder::SourceFormat;

        fn info(bits: u16, bytes_per_sample: u16) -> ApeInfo {
            ApeInfo {
                version: 3990,
                compression_level: 2000,
                sample_rate: 48_000,
                channels: 2,
                bits_per_sample: bits,
                total_samples: 0,
                total_frames: 0,
                blocks_per_frame: 0,
                final_frame_blocks: 0,
                duration_ms: 0,
                block_align: 0,
                format_flags: 0,
                bytes_per_sample,
                average_bitrate_kbps: 0,
                decompressed_bitrate_kbps: 0,
                file_size_bytes: 0,
                is_big_endian: false,
                is_floating_point: false,
                is_signed_8bit: false,
                source_format: SourceFormat::Wav,
            }
        }

        assert_eq!(ape_pcm_to_f32(&[0x00], &info(8, 1)), vec![-1.0]);
        assert_eq!(ape_pcm_to_f32(&[0x80], &info(8, 1)), vec![0.0]);
        assert_eq!(
            ape_pcm_to_f32(&[0x00, 0x80, 0xFF, 0x7F], &info(16, 2)),
            vec![-1.0, 32_767.0 / 32_768.0]
        );
        assert_eq!(
            ape_pcm_to_f32(&[0x00, 0x00, 0x80, 0xFF, 0xFF, 0x7F], &info(24, 3)),
            vec![-1.0, 8_388_607.0 / 8_388_608.0]
        );
        assert_eq!(
            ape_pcm_to_f32(&[0x00, 0x00, 0x00, 0x80], &info(32, 4)),
            vec![-1.0]
        );
    }

    #[test]
    fn wavpack_stream_skips_surrounding_apev2_tags() {
        let mut file = Vec::new();
        let mut tag = vec![0u8; 32];
        tag[..8].copy_from_slice(b"APETAGEX");
        tag[12..16].copy_from_slice(&64u32.to_le_bytes()); // tag size
        tag[20..24].copy_from_slice(&0x8000_0000u32.to_le_bytes()); // header present
        file.extend_from_slice(&tag);
        file.extend_from_slice(&[0; 32]); // tag items
        file.extend_from_slice(&[0; 32]); // tag footer

        let block_start = file.len();
        file.extend_from_slice(b"wvpk");
        file.extend_from_slice(&24u32.to_le_bytes()); // total block = 8 + 24
        file.extend_from_slice(&[0; 24]);
        file.extend_from_slice(b"APETAGEX");
        file.extend_from_slice(&[0; 24]);

        let stream = wavpack_audio_stream(&file).unwrap();
        assert_eq!(stream.len(), 32);
        assert_eq!(&stream[..4], b"wvpk");
        assert_eq!(stream.as_ptr(), file[block_start..].as_ptr());
    }

    #[test]
    fn output_path_recreates_relative_folders() {
        let root = std::env::temp_dir().join(format!(
            "tems-output-path-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let input = root.join("Album").join("CD1").join("track.flac");
        let output_dir = root.join("converted");
        let output_dir = output_dir.to_str().unwrap();

        let celt = crate::codec_support::CeltSettings::default();
        let nested = output_path(&input, output_dir, Some(Path::new("CD1")), "MP3", &celt).unwrap();
        assert_eq!(nested, root.join("converted").join("CD1").join("track.mp3"));
        assert!(nested.parent().unwrap().is_dir());

        let flat = output_path(&input, output_dir, None, "MP3", &celt).unwrap();
        assert_eq!(flat, root.join("converted").join("track.mp3"));

        let celt_ogg = output_path(&input, output_dir, None, "CELT", &celt).unwrap();
        assert_eq!(celt_ogg, root.join("converted").join("track.ogg"));
        let celt_raw = output_path(
            &input,
            output_dir,
            None,
            "CELT",
            &crate::codec_support::CeltSettings {
                container: crate::codec_support::CeltContainer::Raw,
                ..celt
            },
        )
        .unwrap();
        assert_eq!(celt_raw, root.join("converted").join("track.celt"));

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn aac_fdk_quality_maps_to_every_profile_and_mode() {
        for (label, expected) in [
            ("AAC-LC", Aot::AacLc),
            ("HE-AAC", Aot::HeAac),
            ("HE-AAC v2", Aot::HeAacV2),
            ("AAC-LD", Aot::AacLd),
            ("AAC-ELD", Aot::AacEld),
            ("MPEG-2 AAC-LC", Aot::Mpeg2AacLc),
            ("MPEG-2 HE-AAC", Aot::Mpeg2HeAac),
        ] {
            let quality = aac_fdk_quality(label, "CBR", "High · 192 kbps");
            let (parsed_label, aot, bitrate) = aac_fdk_settings(&quality).unwrap();
            assert_eq!(parsed_label, label);
            assert_eq!(aot, expected);
            assert_eq!(bitrate, Bitrate::Cbr(192_000));

            let quality = aac_fdk_quality(label, "VBR Very high", "");
            let (_, _, bitrate) = aac_fdk_settings(&quality).unwrap();
            assert_eq!(bitrate, Bitrate::Vbr(BitrateMode::VbrVeryHigh));
        }
    }

    #[test]
    fn aac_fdk_encodes_every_profile() {
        let audio = test_audio();
        let root = std::env::temp_dir().join(format!(
            "tems-aac-fdk-profiles-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();

        for profile in AAC_FDK_PROFILES {
            let output = root.join(format!("{profile}.aac"));
            let quality = aac_fdk_quality(profile, "CBR", "Standard · 128 kbps");
            encode_aac_fdk(
                &audio,
                &output,
                &quality,
                &AacFdkOptions::default(),
                &mut |_, _| {},
            )
            .unwrap_or_else(|error| panic!("{profile} encoding failed: {error}"));
            let bytes = fs::read(&output).unwrap();
            assert!(!bytes.is_empty(), "{profile} output is empty");
            if matches!(profile, "AAC-LD" | "AAC-ELD") {
                assert_eq!(&bytes[..2], &[0x56, 0xE0], "{profile} is not LOAS");
            } else {
                assert!(
                    bytes[0] == 0xFF && bytes[1] & 0xF0 == 0xF0,
                    "{profile} is not ADTS"
                );
            }
        }

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn aac_fdk_encodes_every_profile_and_bitrate_mode() {
        let audio = test_audio();
        let root = std::env::temp_dir().join(format!(
            "tems-aac-fdk-modes-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();

        for profile in AAC_FDK_PROFILES {
            for mode in AAC_FDK_MODES {
                let output = root.join(format!("{profile}-{mode}.aac"));
                let quality = aac_fdk_quality(profile, mode, "Standard · 128 kbps");
                encode_aac_fdk(
                    &audio,
                    &output,
                    &quality,
                    &AacFdkOptions::default(),
                    &mut |_, _| {},
                )
                .unwrap_or_else(|error| panic!("{profile} / {mode} encoding failed: {error}"));
                assert!(!fs::read(&output).unwrap().is_empty());
            }
        }

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn aac_fdk_sample_rates_stay_within_profile_limits() {
        assert_eq!(aac_fdk_sample_rate("AAC-LC", 96_000), 96_000);
        assert_eq!(aac_fdk_sample_rate("AAC-LC", 192_000), 96_000);
        assert_eq!(aac_fdk_sample_rate("HE-AAC", 96_000), 48_000);
        assert_eq!(aac_fdk_sample_rate("AAC-ELD", 8_000), 16_000);
        assert_eq!(aac_fdk_sample_rate("AAC-LD", 44_100), 44_100);
    }

    #[test]
    fn flac_quality_maps_to_compression_levels() {
        assert_eq!(flac_compression_level("Level 0 · Fastest"), 0);
        assert_eq!(flac_compression_level("Level 5 · Balanced"), 5);
        assert_eq!(flac_compression_level("Level 8 · Best"), 8);
        // Unknown/legacy lossless labels fall back to the balanced default.
        assert_eq!(flac_compression_level("Lossless"), 5);
    }

    #[test]
    fn vqf_quality_maps_to_supported_modes() {
        assert_eq!(
            vqf_mode_from_quality("High · 44.1 kHz · 40 kbps/ch"),
            (44_100, 40)
        );
        assert_eq!(
            vqf_mode_from_quality("Standard · 22.05 kHz · 24 kbps/ch"),
            (22_050, 24)
        );
        assert_eq!(
            vqf_mode_from_quality("Voice · 11.025 kHz · 8 kbps/ch"),
            (11_025, 8)
        );
        assert_eq!(
            vqf_mode_from_quality("Extended · 44.1 kHz · 64 kbps/ch"),
            (44_100, 64)
        );
        assert_eq!(
            vqf_mode_from_quality("Extended · 44.1 kHz · 80 kbps/ch"),
            (44_100, 80)
        );
        // Labels used by the UI include the stereo total in parentheses.
        assert_eq!(
            vqf_mode_from_quality("Extended · 44.1 kHz · 64 kbps/ch (128 kbps stereo)"),
            (44_100, 64)
        );
        assert_eq!(
            vqf_mode_from_quality("Extended · 44.1 kHz · 80 kbps/ch (160 kbps stereo)"),
            (44_100, 80)
        );
        assert_eq!(vqf_mode_from_quality("Lossless"), (44_100, 48));
    }

    #[test]
    fn opus_quality_supports_extended_bitrates() {
        for bitrate in [192, 256, 384, 510] {
            assert_eq!(
                opus_bitrate_from_quality(&format!("{bitrate} kbps")),
                bitrate
            );
        }
        assert_eq!(opus_bitrate_from_quality("Custom · 600 kbps"), 510);
    }

    #[test]
    fn resampler_preserves_duration_and_channel_interleaving() {
        let input = AudioBuffer {
            samples: (0..4_800).flat_map(|_| [0.25, -0.25]).collect(),
            sample_rate: 48_000,
            channels: ChannelLayout::Stereo,
            format: SampleFormat::F32,
        };
        let converted = resample(&input, 44_100, &mut |_, _| {}).unwrap();
        assert_eq!(converted.sample_rate, 44_100);
        assert_eq!(converted.samples.len(), 4_410 * 2);
        assert!(converted
            .samples
            .chunks(2)
            .all(|frame| { (frame[0] - 0.25).abs() < 0.03 && (frame[1] + 0.25).abs() < 0.03 }));
    }

    #[test]
    fn webm_duration_converts_timestamp_units_to_frames() {
        let mut params = CodecParameters::new();
        params.with_time_base(symphonia::core::units::TimeBase::new(
            1_000_000,
            1_000_000_000,
        ));
        params.with_n_frames(3_008);
        assert_eq!(webm_total_frames(&params, 48_000), Some(144_384));
        assert_eq!(webm_total_frames(&params, 44_100), Some(132_653));
        assert_eq!(webm_total_frames(&CodecParameters::new(), 48_000), None);
    }

    #[test]
    fn opus_head_falls_back_to_track_layout() {
        let mut params = CodecParameters::new();
        params.with_channel_layout(symphonia::core::audio::Layout::Stereo);
        let track = Track::new(1, params);
        let head = opus_head_for_track(&track).unwrap();
        assert!(head.starts_with(b"OpusHead"));
        assert_eq!(parse_opus_head(&head).unwrap().0, 2);
    }

    #[test]
    fn vorbis_quality_labels_map_to_oggenc_q() {
        assert_eq!(vorbis_quality_from_label("Q0"), 0.0);
        assert_eq!(vorbis_quality_from_label("Q6"), 6.0);
        assert_eq!(vorbis_quality_from_label("Q10"), 10.0);
        assert_eq!(vorbis_quality_from_label("7.5"), 7.5);
        assert_eq!(vorbis_quality_from_label("Lossless"), 6.0);
    }

    #[test]
    fn vorbis_round_trip_handles_mono_and_stereo() {
        let root = std::env::temp_dir().join(format!(
            "tems-vorbis-roundtrip-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();

        for (layout, channel_count) in [(ChannelLayout::Mono, 1usize), (ChannelLayout::Stereo, 2)] {
            let sample_rate = 44_100u32;
            let frames = sample_rate as usize / 5;
            let samples = (0..frames)
                .flat_map(|frame| {
                    let sample =
                        (std::f32::consts::TAU * 440.0 * frame as f32 / sample_rate as f32).sin()
                            * 0.2;
                    std::iter::repeat(sample).take(channel_count)
                })
                .collect();
            let audio = AudioBuffer {
                samples,
                sample_rate,
                channels: layout,
                format: SampleFormat::F32,
            };

            let output = root.join(format!("roundtrip-{channel_count}.ogg"));
            encode_vorbis(
                &audio,
                &output,
                "Q6",
                &VorbisOptions::default(),
                &mut |_, _| {},
            )
            .unwrap_or_else(|error| panic!("{channel_count}ch encode failed: {error}"));

            let decoded = decode_audio(&output, &mut |_, _| {})
                .unwrap_or_else(|error| panic!("{channel_count}ch decode failed: {error}"));
            assert_eq!(decoded.channels.channel_count(), channel_count);

            let expected_frames = audio.samples.len() / channel_count;
            let decoded_frames = decoded.samples.len() / channel_count;
            assert!(
                (decoded_frames as i64 - expected_frames as i64).abs() <= 2_048,
                "{channel_count}ch round-trip changed the duration: {decoded_frames} vs {expected_frames}"
            );

            let rms = (decoded.samples.iter().map(|s| s * s).sum::<f32>()
                / decoded.samples.len() as f32)
                .sqrt();
            assert!(
                (rms - 0.14).abs() < 0.05,
                "{channel_count}ch round-trip is not the original tone: RMS {rms}"
            );
        }

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn extended_codec_options_round_trip() {
        let audio = test_audio();
        let root = std::env::temp_dir().join(format!(
            "tems-extended-options-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let expected_frames = audio.samples.len() / audio.channels.channel_count();

        let opus = OpusOptions {
            application: OpusApplication::Voip,
            cbr: true,
            complexity: 7,
            frame_ms: 40.0,
            bandwidth: AudioBandwidth::Wideband,
            signal: SignalChoice::Voice,
            fec: true,
            dtx: false,
            packet_loss: 5,
        };
        let output = root.join("extended.opus");
        encode_opus(&audio, &output, 96, &opus, &mut |_, _| {}).unwrap();
        let decoded = decode_audio(&output, &mut |_, _| {}).unwrap();
        assert_eq!(decoded.sample_rate, 48_000);
        let decoded_frames = decoded.samples.len() / decoded.channels.channel_count();
        assert!((decoded_frames as i64 - expected_frames as i64).abs() <= 120);

        let oac = OacOptions {
            application: OacApplication::Voip,
            cbr: true,
            complexity: 6,
            frame_ms: 40.0,
            bandwidth: AudioBandwidth::Wideband,
            max_bandwidth: AudioBandwidth::Fullband,
            signal: SignalChoice::Voice,
            fec: true,
            packet_loss: 5,
            ambisonics: false,
        };
        let output = root.join("extended.oac");
        encode_oac(&audio, &output, 96, &oac, &mut |_, _| {}).unwrap();
        let decoded = decode_audio(&output, &mut |_, _| {}).unwrap();
        let decoded_frames = decoded.samples.len() / decoded.channels.channel_count();
        assert!((decoded_frames as i64 - expected_frames as i64).abs() <= 1_920);

        for mode in [VorbisMode::Abr, VorbisMode::Cbr] {
            let vorbis = VorbisOptions {
                mode,
                target_kbps: 128,
                lowpass_khz: Some(16.0),
                impulse_noisetune_db: Some(-3.0),
                disable_coupling: false,
            };
            let output = root.join(format!("extended-{mode:?}.ogg"));
            encode_vorbis(&audio, &output, "Q6", &vorbis, &mut |_, _| {}).unwrap();
            let decoded = decode_audio(&output, &mut |_, _| {}).unwrap();
            assert_eq!(decoded.channels.channel_count(), 2);
            assert!(!decoded.samples.is_empty());
        }

        let output = root.join("extended-24.flac");
        encode_flac(
            &audio,
            &output,
            "Level 5 · Balanced",
            &FlacOptions {
                bit_depth: FlacDepth::Bits24,
            },
        )
        .unwrap();
        let bytes = fs::read(&output).unwrap();
        assert_eq!(&bytes[..4], b"fLaC");
        let streaminfo = u64::from_be_bytes(bytes[18..26].try_into().unwrap());
        let bits_per_sample = ((streaminfo >> 36) & 0x1f) as u8 + 1;
        assert_eq!(bits_per_sample, 24);
        decode_audio(&output, &mut |_, _| {}).unwrap();

        let output = root.join("extended.vqf");
        encode_vqf(
            &audio,
            &output,
            "High · 44.1 kHz · 40 kbps/ch",
            &VqfOptions {
                headroom_db: 3.0,
                auto_window_switching: true,
                force_short_frames: false,
                force_medium_frames: false,
                auto_medium: false,
                legacy_long_lpc: false,
                window_hangover: 2,
            },
            &mut |_, _| {},
        )
        .unwrap();
        assert!(!decode_audio(&output, &mut |_, _| {})
            .unwrap()
            .samples
            .is_empty());

        let output = root.join("extended.aac");
        encode_aac_fdk(
            &audio,
            &output,
            "AAC-LC · CBR · High · 192 kbps",
            &AacFdkOptions {
                afterburner: crate::codec_options::OptionalBool::On,
                transport: AacTransport::Adts,
                bandwidth_khz: Some(16),
                protection: crate::codec_options::OptionalBool::On,
                peak_bitrate_kbps: None,
            },
            &mut |_, _| {},
        )
        .unwrap();
        let bytes = fs::read(&output).unwrap();
        assert!(bytes[0] == 0xff && bytes[1] & 0xf0 == 0xf0);
        decode_audio(&output, &mut |_, _| {}).unwrap();

        let output = root.join("extended-vbr.aac");
        encode_aac_fdk(
            &audio,
            &output,
            &aac_fdk_quality("AAC-LC", "VBR High", ""),
            &AacFdkOptions {
                peak_bitrate_kbps: Some(224),
                ..AacFdkOptions::default()
            },
            &mut |_, _| {},
        )
        .unwrap();
        decode_audio(&output, &mut |_, _| {}).unwrap();

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn taa_bitrate_presets_snap_to_supported_rates() {
        assert_eq!(taa_bitrate_from_quality("Standard · 128 kbps"), 128_000);
        assert_eq!(taa_bitrate_from_quality("Maximum · 384 kbps"), 384_000);
        assert_eq!(taa_bitrate_from_quality("150 kbps"), 128_000);
        assert_eq!(taa_bitrate_from_quality("Lossless"), 128_000);
    }

    #[test]
    fn taa_round_trip_uses_the_encoder_options() {
        let audio = test_audio();
        let root = std::env::temp_dir().join(format!(
            "tems-taa-roundtrip-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();

        let output = root.join("tone.taa");
        let options = TaaOptions {
            block_switching: false,
            stereo_ms: false,
            pns: true,
            intensity_stereo: false,
            spectral_tilt: Some(12),
            shape_smoothing: crate::codec_options::TaaShapeSmoothing::None,
            per_band: false,
            tns: false,
            ..TaaOptions::default()
        };
        encode_taa(
            &audio,
            &output,
            "Standard · 128 kbps",
            &options,
            &mut |_, _| {},
        )
        .unwrap();

        let bytes = fs::read(&output).unwrap();
        assert_eq!(&bytes[..4], b"TAA1");
        assert_eq!(bytes[9], 2, "128 kbps is bitrate index 2");
        let header = taa::container::read_stream_header(&mut &bytes[..]).unwrap();
        assert_eq!(header.sample_rate, audio.sample_rate);
        assert_eq!(header.channels, 2);
        assert_eq!(header.bitrate, 128_000);

        let decoded = decode_audio(&output, &mut |_, _| {}).unwrap();
        assert_eq!(decoded.sample_rate, audio.sample_rate);
        assert_eq!(decoded.channels.channel_count(), 2);
        assert!(
            decoded.samples.iter().any(|sample| sample.abs() > 0.001),
            "TAA round-trip decoded to silence"
        );

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn taa_lightweight_profile_and_decoder_options_round_trip() {
        let audio = test_audio();
        let root = std::env::temp_dir().join(format!(
            "tems-taa-light-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();

        let output = root.join("light.taa");
        let options = TaaOptions {
            lightweight: true,
            ..TaaOptions::default()
        };
        encode_taa(
            &audio,
            &output,
            "Standard · 128 kbps",
            &options,
            &mut |_, _| {},
        )
        .unwrap();
        let bytes = fs::read(&output).unwrap();
        let header = taa::container::read_stream_header(&mut &bytes[..]).unwrap();
        assert_eq!(header.profile, taa::container::PROFILE_LIGHT);

        let decode_options = CodecOptions {
            taa_decode: crate::codec_options::TaaDecodeOptions {
                hole_fill: true,
                spread_mode: crate::codec_options::TaaPostMode::Custom,
                fold_mode: crate::codec_options::TaaPostMode::Off,
                anti_collapse_mode: crate::codec_options::TaaPostMode::Auto,
                short_post: crate::codec_options::TaaAutoBool::Off,
                ..crate::codec_options::TaaDecodeOptions::default()
            },
            ..CodecOptions::default()
        };
        let decoded =
            decode_audio_with_options(&output, &decode_options.taa_decode, &mut |_, _| {}).unwrap();
        assert_eq!(decoded.sample_rate, audio.sample_rate);
        assert_eq!(decoded.channels.channel_count(), 2);
        assert!(decoded.samples.iter().any(|sample| sample.abs() > 0.001));

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn taa_parametric_stereo_and_sbr_profiles_round_trip() {
        let audio = test_audio();
        let root = std::env::temp_dir().join(format!(
            "tems-taa-profiles-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();

        let cases = [
            (
                "ps.taa",
                "Low · 64 kbps",
                taa::container::PROFILE_PS,
                TaaOptions {
                    parametric_stereo: true,
                    ..TaaOptions::default()
                },
            ),
            (
                "sbr.taa",
                "Medium · 96 kbps",
                taa::container::PROFILE_SBR,
                TaaOptions {
                    sbr: true,
                    ..TaaOptions::default()
                },
            ),
        ];
        for (name, quality, profile, options) in cases {
            let output = root.join(name);
            encode_taa(&audio, &output, quality, &options, &mut |_, _| {}).unwrap();
            let bytes = fs::read(&output).unwrap();
            let header = taa::container::read_stream_header(&mut &bytes[..]).unwrap();
            assert_eq!(header.profile, profile);
            let decoded = decode_audio(&output, &mut |_, _| {}).unwrap();
            assert_eq!(decoded.sample_rate, audio.sample_rate);
            assert_eq!(decoded.channels.channel_count(), 2);
            assert!(decoded.samples.iter().any(|sample| sample.abs() > 0.001));
        }

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn taa_decoder_post_processing_is_configurable() {
        let audio = test_audio();
        let root = std::env::temp_dir().join(format!(
            "tems-taa-post-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();

        let output = root.join("low.taa");
        encode_taa(
            &audio,
            &output,
            "Low · 64 kbps",
            &TaaOptions::default(),
            &mut |_, _| {},
        )
        .unwrap();

        let default_decoded = decode_audio(&output, &mut |_, _| {}).unwrap();
        let disabled = crate::codec_options::TaaDecodeOptions {
            spread_mode: crate::codec_options::TaaPostMode::Off,
            fold_mode: crate::codec_options::TaaPostMode::Off,
            anti_collapse_mode: crate::codec_options::TaaPostMode::Off,
            short_post: crate::codec_options::TaaAutoBool::Off,
            ..crate::codec_options::TaaDecodeOptions::default()
        };
        let disabled_decoded =
            decode_audio_with_options(&output, &disabled, &mut |_, _| {}).unwrap();
        assert_eq!(
            default_decoded.samples.len(),
            disabled_decoded.samples.len()
        );
        assert!(default_decoded
            .samples
            .iter()
            .zip(&disabled_decoded.samples)
            .any(|(a, b)| (a - b).abs() > 1e-6));

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn balrogg_compresses_mp3_and_vorbis_outputs() {
        let audio = test_audio();
        let root = std::env::temp_dir().join(format!(
            "tems-balrogg-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let input = root.join("source.wav");
        encode_wav(&audio, &input).unwrap();
        let output_dir = root.to_str().unwrap();

        for (format, quality, signature) in [
            ("MP3", "High · 256 kbps", None),
            ("OGG Vorbis", "Q6", Some(b"OggS".as_slice())),
        ] {
            let options = CodecOptions {
                balrogg_mp3: format == "MP3",
                balrogg_vorbis: format == "OGG Vorbis",
                ..CodecOptions::default()
            };
            convert_audio(
                &input,
                output_dir,
                None,
                format,
                quality,
                &crate::codec_support::CeltSettings::default(),
                &options,
                &mut |_, _| {},
            )
            .unwrap_or_else(|error| panic!("{format} Balrogg conversion failed: {error}"));

            let archive = root.join("source.blr");
            let bytes = fs::read(&archive).unwrap();
            assert_eq!(&bytes[..7], b"BALROGG");
            let restored = blr::unpack(&bytes).unwrap();
            if let Some(signature) = signature {
                assert!(restored.starts_with(signature));
            } else {
                assert!(!restored.is_empty());
            }
            fs::remove_file(archive).unwrap();
        }

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn bonk_round_trip_covers_lossless_and_expert_options() {
        let audio = test_audio();
        let root = std::env::temp_dir().join(format!(
            "tems-bonk-roundtrip-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();

        let lossy = BonkOptions {
            quality: 0.5,
            down_sampling: 4,
            predictor_taps: 64,
            mid_side: false,
            samples_per_packet: Some(512),
            comment: "TeMS test".into(),
        };
        let output = root.join("lossy.bonk");
        encode_bonk(&audio, &output, "Lossy", &lossy, &mut |_, _| {}).unwrap();
        let bytes = fs::read(&output).unwrap();
        assert!(bytes.starts_with(b"TeMS test\0BONK"));
        let decoded = decode_audio(&output, &mut |_, _| {}).unwrap();
        assert_eq!(decoded.sample_rate, audio.sample_rate);
        assert_eq!(decoded.channels.channel_count(), 2);
        assert_eq!(decoded.samples.len(), audio.samples.len());

        // In lossless mode the encoder must ignore quantization and
        // down-sampling while still honouring the predictor, stereo and
        // comment settings.
        let lossless = BonkOptions {
            quality: 7.0,
            down_sampling: 8,
            predictor_taps: 32,
            mid_side: true,
            samples_per_packet: None,
            comment: String::new(),
        };
        let output = root.join("lossless.bonk");
        encode_bonk(&audio, &output, "Lossless", &lossless, &mut |_, _| {}).unwrap();
        let decoded = decode_audio(&output, &mut |_, _| {}).unwrap();
        assert_eq!(decoded.samples.len(), audio.samples.len());
        for (original, restored) in audio.samples.iter().zip(decoded.samples.iter()) {
            let quantized = (original.clamp(-1.0, 1.0) * 32_767.0).round();
            assert!((restored - quantized / 32_768.0).abs() < 1e-6);
        }

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn encoders_write_their_expected_containers() {
        let audio = test_audio();
        let root = std::env::temp_dir().join(format!(
            "tems-codec-smoke-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();

        let cases: [(&str, &str, &[u8]); 15] = [
            ("OAC", "oac", b"OggS"),
            ("MP3", "mp3", b""),
            ("MP3 (TeMS)", "mp3", b""),
            ("FLAC", "flac", b"fLaC"),
            ("FLAC (rivet-lossless)", "flac", b"fLaC"),
            ("ALAC (rivet-lossless)", "caf", b"caff"),
            ("AAC", "aac", b"\xff\xf1"),
            ("AAC FDK", "aac", b"\xff\xf1"),
            ("M4A", "m4a", b"\0\0\0\x1cftyp"),
            ("OGG Vorbis", "ogg", b"OggS"),
            ("OPUS", "opus", b"OggS"),
            ("WAV", "wav", b"RIFF"),
            ("AIFF", "aiff", b"FORM"),
            ("VQF", "vqf", b"TWIN"),
            ("BONK", "bonk", b"\0BONK"),
        ];

        for (format, extension, signature) in cases {
            let output = root.join(format!("result.{extension}"));
            let result = match format {
                "OAC" => encode_oac(&audio, &output, 128, &OacOptions::default(), &mut |_, _| {}),
                "MP3" => encode_mp3(&audio, &output, 192, &mut |_, _| {}),
                "MP3 (TeMS)" => encode_mp3_tems(
                    &audio,
                    &output,
                    192,
                    &TemsMp3Options::default(),
                    &mut |_, _| {},
                ),
                "FLAC" => encode_flac(&audio, &output, "Level 8 · Best", &FlacOptions::default()),
                "FLAC (rivet-lossless)" => encode_flac_rivet(
                    &audio,
                    &output,
                    &RivetFlacOptions {
                        bit_depth: FlacDepth::Bits24,
                        threads: 1,
                        level: crate::codec_options::RivetFlacLevel::Best,
                    },
                ),
                "ALAC (rivet-lossless)" => encode_alac_rivet(
                    &audio,
                    &output,
                    &AlacOptions {
                        bit_depth: crate::codec_options::AlacDepth::Bits24,
                        threads: 1,
                    },
                ),
                "AAC" => encode_aac(&audio, &output, 192),
                "AAC FDK" => encode_aac_fdk(
                    &audio,
                    &output,
                    "AAC-LC · CBR · High · 192 kbps",
                    &AacFdkOptions::default(),
                    &mut |_, _| {},
                ),
                "M4A" => encode_m4a(&audio, &output),
                "OGG Vorbis" => encode_vorbis(
                    &audio,
                    &output,
                    "Q6",
                    &VorbisOptions::default(),
                    &mut |_, _| {},
                ),
                "OPUS" => encode_opus(
                    &audio,
                    &output,
                    128,
                    &OpusOptions::default(),
                    &mut |_, _| {},
                ),
                "WAV" => encode_wav(&audio, &output),
                "AIFF" => encode_aiff(&audio, &output),
                "VQF" => encode_vqf(
                    &audio,
                    &output,
                    "High · 44.1 kHz · 40 kbps/ch",
                    &VqfOptions::default(),
                    &mut |_, _| {},
                ),
                "BONK" => encode_bonk(
                    &audio,
                    &output,
                    "Lossy",
                    &BonkOptions::default(),
                    &mut |_, _| {},
                ),
                _ => unreachable!(),
            };
            result.unwrap_or_else(|error| panic!("{format} encoding failed: {error}"));
            let bytes = fs::read(&output).unwrap();
            assert!(!bytes.is_empty(), "{format} output is empty");
            if !signature.is_empty() {
                assert!(bytes.starts_with(signature), "invalid {format} file header");
            }
            let reopened = decode_audio(&output, &mut |_, _| {})
                .unwrap_or_else(|error| panic!("{format} output could not be decoded: {error}"));
            assert!(
                !reopened.samples.is_empty(),
                "{format} output decoded to no samples"
            );
            if format == "OPUS" || format == "OAC" {
                let expected = audio.samples.len() / audio.channels.channel_count();
                let decoded = reopened.samples.len() / reopened.channels.channel_count();
                assert_eq!(decoded, expected, "Opus round-trip changed the duration");
            }
        }

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tems_mp3_bitrates_snap_to_the_ladder_for_rate_and_format() {
        assert_eq!(tems_mp3_bitrate(44_100, 192, TemsMp3Format::Mp3), 192);
        assert_eq!(tems_mp3_bitrate(44_100, 256, TemsMp3Format::Mp3), 256);
        assert_eq!(tems_mp3_bitrate(22_050, 320, TemsMp3Format::Mp3), 160);
        assert_eq!(tems_mp3_bitrate(16_000, 128, TemsMp3Format::Mp3), 128);
        // mp3PRO uses a half-rate core above 32 kHz, so its core ladder is LSF.
        assert_eq!(tems_mp3_bitrate(44_100, 32, TemsMp3Format::Mp3Pro), 32);
        assert_eq!(tems_mp3_bitrate(44_100, 64, TemsMp3Format::Mp3Pro), 64);
        assert_eq!(tems_mp3_bitrate(44_100, 192, TemsMp3Format::Mp3Pro), 160);
        assert_eq!(tems_mp3_bitrate(44_100, 320, TemsMp3Format::Mp3Pro), 160);
        assert_eq!(tems_mp3_bitrate(24_000, 128, TemsMp3Format::Mp3Pro), 128);
    }

    #[test]
    fn tems_mp3_encodes_classic_and_mp3pro_with_all_options() {
        let audio = test_audio();
        let root = std::env::temp_dir().join(format!(
            "tems-mp3-options-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();

        let classic_options = TemsMp3Options {
            format: TemsMp3Format::Mp3,
            stereo_mode: crate::codec_options::TemsMp3StereoMode::JointStereo,
            quality: crate::codec_options::TemsMp3Quality::High,
            enable_info_frame: true,
            mp3pro_header_every_frame: false,
            mp3pro_crc_enabled: false,
            auto_adjust_bitrate: false,
        };
        let output = root.join("classic.mp3");
        encode_mp3_tems(&audio, &output, 192, &classic_options, &mut |_, _| {}).unwrap();
        let bytes = fs::read(&output).unwrap();
        let report = tems_mp3::detect(&bytes);
        assert_eq!(report.kind, tems_mp3::FileKind::ClassicMp3);
        assert!(report.has_info_tag || report.has_xing_tag);

        // Direct MP3 decoding goes through the tems-mp3 decoder.
        let decoded = decode_audio(&output, &mut |_, _| {}).unwrap();
        assert_eq!(decoded.sample_rate, 48_000);
        assert_eq!(decoded.channels.channel_count(), 2);
        assert!(decoded.samples.iter().any(|sample| sample.abs() > 0.001));

        let lame_options = TemsMp3Options {
            quality: crate::codec_options::TemsMp3Quality::Lame,
            enable_info_frame: false,
            ..classic_options
        };
        let output = root.join("lame.mp3");
        encode_mp3_tems(&audio, &output, 192, &lame_options, &mut |_, _| {}).unwrap();
        let bytes = fs::read(&output).unwrap();
        let report = tems_mp3::detect(&bytes);
        assert_eq!(report.kind, tems_mp3::FileKind::ClassicMp3);
        assert_eq!(report.channels, Some(2));
        assert_eq!(report.output_sample_rate, Some(48_000));
        let decoded = decode_audio(&output, &mut |_, _| {}).unwrap();
        assert_eq!(decoded.sample_rate, 48_000);
        assert_eq!(decoded.channels.channel_count(), 2);
        assert!(decoded.samples.iter().any(|sample| sample.abs() > 0.001));

        let mp3pro_options = TemsMp3Options {
            format: TemsMp3Format::Mp3Pro,
            stereo_mode: crate::codec_options::TemsMp3StereoMode::Auto,
            // Named presets are classic-only; mp3PRO must ignore this setting.
            quality: crate::codec_options::TemsMp3Quality::Transparent,
            enable_info_frame: false,
            mp3pro_header_every_frame: true,
            mp3pro_crc_enabled: true,
            auto_adjust_bitrate: true,
        };
        let output = root.join("pro.mp3");
        encode_mp3_tems(&audio, &output, 64, &mp3pro_options, &mut |_, _| {}).unwrap();
        let bytes = fs::read(&output).unwrap();
        let report = tems_mp3::detect(&bytes);
        assert_eq!(report.kind, tems_mp3::FileKind::Mp3Pro);
        assert_eq!(report.core_sample_rate, Some(24_000));
        assert_eq!(report.output_sample_rate, Some(48_000));
        let details = report.mp3pro.as_ref().expect("mp3PRO detection details");
        assert!(details.extension_frames >= 1);
        assert!(details.header_frames >= 1);
        assert!(details.crc_valid_frames >= 1);

        // Direct mp3PRO decoding uses full SBR synthesis at the doubled rate.
        let decoded = decode_audio(&output, &mut |_, _| {}).unwrap();
        assert_eq!(decoded.sample_rate, 48_000);
        assert_eq!(decoded.channels.channel_count(), 2);
        assert!(decoded.samples.iter().any(|sample| sample.abs() > 0.001));

        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn optimfrog_round_trip_reports_progress_and_honours_options() {
        let audio = test_audio();
        let root = std::env::temp_dir().join(format!("tems-optimfrog-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let output = root.join("tone.ofr");
        let options = OptimFrogOptions {
            preset: openfrog::CompressionPreset::Fast,
            sample_format: crate::codec_options::OptimFrogSampleFormat::Sint16,
            report_interval: 64,
            encoder_id: 0x1234,
            min_decoder_version_offset: 101,
        };
        let mut stages = Vec::new();
        let mut last_fraction = 0.0f32;
        let mut saw_progress = false;
        encode_optimfrog(&audio, &output, &options, &mut |stage, fraction| {
            stages.push(stage.to_string());
            if let Some(fraction) = fraction {
                assert!((0.0..=1.0).contains(&fraction));
                if fraction > last_fraction {
                    last_fraction = fraction;
                    saw_progress = true;
                }
            }
        })
        .unwrap();
        assert!(saw_progress);
        assert!(stages.iter().any(|stage| stage == "Encoding OptimFROG"));
        assert!((last_fraction - 1.0).abs() < 1e-6);

        let decoded = decode_optimfrog(&output, &mut |_, _| {}).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(decoded.sample_rate, audio.sample_rate);
        assert_eq!(decoded.channels.channel_count(), 2);
        assert_eq!(decoded.samples.len(), audio.samples.len());
        for (&original, &decoded) in audio.samples.iter().zip(decoded.samples.iter()) {
            let expected = ((f64::from(original) * 32_768.0).round() as i32).clamp(-32_768, 32_767)
                as f32
                / 32_768.0;
            assert!((decoded - expected).abs() < 1e-6, "{decoded} != {expected}");
        }
    }
}
