//! RealMedia support backed by NihAV.
//!
//! NihAV provides the RealMedia (`.rm`/`.rmvb`) and RealAudio (`.ra`)
//! demuxers. Its RealMedia crate supplies Cook, RealAudio 1.0/2.0 and
//! RealAudio lossless decoders, while `nihav-commonfmt` adds Sipro,
//! ATRAC3, AAC and PCM for the other audio tracks found in RealMedia
//! files. The API is packet/frame oriented, so this module bridges it
//! to the converter's interleaved `f32` audio buffer.

use std::{fs::File, path::Path};

use nihav_core::codecs::{NADecoder, NADecoderSupport, RegisteredDecoders};
use nihav_core::demuxers::{create_demuxer, DemuxerError, RegisteredDemuxers};
use nihav_core::frame::{NAAudioBuffer, NABufferType, NAFrame};
use nihav_core::io::byteio::{ByteReader, FileReader};
use oxiaudio_core::{AudioBuffer, ChannelLayout, SampleFormat};

pub fn decode(
    path: &Path,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<AudioBuffer<f32>, String> {
    progress("Decoding RealMedia", None);

    let mut demuxers = RegisteredDemuxers::new();
    nihav_realmedia::realmedia_register_all_demuxers(&mut demuxers);
    let mut decoders = RegisteredDecoders::new();
    nihav_realmedia::realmedia_register_all_decoders(&mut decoders);
    nihav_commonfmt::generic_register_all_decoders(&mut decoders);

    let demuxer_name = if path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("ra"))
    {
        "realaudio"
    } else {
        "realmedia"
    };
    let demuxer = demuxers
        .find_demuxer(demuxer_name)
        .ok_or_else(|| format!("RealMedia: no {demuxer_name} demuxer registered"))?;

    let mut file = File::open(path).map_err(|error| error.to_string())?;
    let mut file_reader = FileReader::new_read(&mut file);
    let mut reader = ByteReader::new(&mut file_reader);
    let mut demuxer = create_demuxer(demuxer, &mut reader)
        .map_err(|error| format!("RealMedia: could not open stream: {error:?}"))?;

    let (stream_number, mut decoder, mut support) = open_audio_stream(&demuxer, &decoders)?;

    let duration_ms = demuxer.get_duration();
    let mut sample_rate = 0u32;
    let mut channels = 0usize;
    let mut samples = Vec::new();
    let mut decoded_frames = 0u64;
    let mut last_reported = 0.0f32;

    loop {
        let packet = match demuxer.get_frame() {
            Ok(packet) => packet,
            Err(DemuxerError::EOF) => break,
            Err(error) => return Err(format!("RealMedia: demuxing failed: {error:?}")),
        };
        if packet.get_stream().get_num() != stream_number {
            continue;
        }
        let frame = decoder
            .decode(&mut support, &packet)
            .map_err(|error| format!("RealMedia decoder: {error:?}"))?;
        let (rate, frame_channels) = append_audio_frame(&frame, &mut samples)?;
        if rate != 0 {
            sample_rate = rate;
        }
        if frame_channels != 0 {
            channels = frame_channels;
        }
        decoded_frames += frame.get_buffer().get_audio_length() as u64;

        if duration_ms > 0 && sample_rate > 0 {
            let total_frames = (u64::from(duration_ms) * u64::from(sample_rate) / 1_000).max(1);
            let fraction = (decoded_frames as f32 / total_frames as f32).clamp(0.0, 0.99);
            if fraction - last_reported >= 0.01 {
                progress("Decoding", Some(fraction));
                last_reported = fraction;
            }
        }
    }

    decoder.flush();

    if samples.is_empty() || channels == 0 {
        return Err("No audio samples could be decoded".into());
    }
    if sample_rate == 0 {
        return Err("RealMedia: the stream declares no sample rate".into());
    }

    progress("Preparing audio", None);
    Ok(AudioBuffer {
        samples,
        sample_rate,
        channels: channel_layout(channels)?,
        format: SampleFormat::F32,
    })
}

type OpenedStream = (usize, Box<dyn NADecoder + Send>, Box<NADecoderSupport>);

fn open_audio_stream<'a>(
    demuxer: &nihav_core::demuxers::Demuxer<'a>,
    decoders: &RegisteredDecoders,
) -> Result<OpenedStream, String> {
    let mut fallback_name = None;
    for index in 0..demuxer.get_num_streams() {
        let Some(stream) = demuxer.get_stream(index) else {
            continue;
        };
        let info = stream.get_info();
        if !info.is_audio() {
            continue;
        }
        let Some(create) = decoders.find_decoder(info.get_name()) else {
            fallback_name.get_or_insert_with(|| info.get_name().to_string());
            continue;
        };
        let mut decoder = create();
        let mut support = Box::new(NADecoderSupport::new());
        decoder
            .init(&mut support, info.clone())
            .map_err(|error| format!("RealMedia decoder ({}): {error:?}", info.get_name()))?;
        return Ok((stream.get_num(), decoder, support));
    }

    match fallback_name {
        Some(name) => Err(format!(
            "RealMedia: the {} audio codec is not supported",
            name
        )),
        None => Err("RealMedia: no audio stream found".into()),
    }
}

pub(crate) fn append_audio_frame(
    frame: &NAFrame,
    out: &mut Vec<f32>,
) -> Result<(u32, usize), String> {
    let buffer = frame.get_buffer();
    let info = buffer
        .get_audio_info()
        .ok_or_else(|| "RealMedia decoder produced a non-audio frame".to_string())?;
    let length = buffer.get_audio_length();
    let channels = if info.channels != 0 {
        info.channels as usize
    } else {
        buffer
            .get_chmap()
            .map(|map| map.num_channels())
            .unwrap_or(0)
    };
    if length == 0 {
        return Ok((info.sample_rate, channels));
    }
    if channels == 0 {
        return Err("RealMedia decoder produced a frame with no channels".into());
    }

    match buffer {
        NABufferType::AudioI16(ref audio) => {
            append_i16(audio, length, channels, out);
        }
        NABufferType::AudioI32(ref audio) => {
            append_i32(audio, length, channels, out);
        }
        NABufferType::AudioU8(ref audio) => {
            append_u8(audio, length, channels, out);
        }
        NABufferType::AudioF32(ref audio) => {
            append_f32(audio, length, channels, out);
        }
        NABufferType::AudioPacked(ref audio) => {
            append_packed(audio, length, channels, info, out)?;
        }
        _ => return Err("RealMedia: unsupported audio buffer type".into()),
    }
    Ok((info.sample_rate, channels))
}

fn sample_index<T>(audio: &NAAudioBuffer<T>, channel: usize, frame: usize) -> usize
where
    T: Clone,
{
    audio.get_offset(channel) + frame * audio.get_step()
}

fn append_i16(audio: &NAAudioBuffer<i16>, length: usize, channels: usize, out: &mut Vec<f32>) {
    let data = audio.get_data();
    for frame in 0..length {
        for channel in 0..channels {
            let value = data[sample_index(audio, channel, frame)];
            out.push(f32::from(value) / 32_768.0);
        }
    }
}

fn append_i32(audio: &NAAudioBuffer<i32>, length: usize, channels: usize, out: &mut Vec<f32>) {
    let data = audio.get_data();
    for frame in 0..length {
        for channel in 0..channels {
            let value = data[sample_index(audio, channel, frame)];
            out.push(value as f32 / 2_147_483_648.0);
        }
    }
}

fn append_u8(audio: &NAAudioBuffer<u8>, length: usize, channels: usize, out: &mut Vec<f32>) {
    let data = audio.get_data();
    for frame in 0..length {
        for channel in 0..channels {
            let value = data[sample_index(audio, channel, frame)];
            out.push((f32::from(value) - 128.0) / 128.0);
        }
    }
}

fn append_f32(audio: &NAAudioBuffer<f32>, length: usize, channels: usize, out: &mut Vec<f32>) {
    let data = audio.get_data();
    for frame in 0..length {
        for channel in 0..channels {
            out.push(data[sample_index(audio, channel, frame)]);
        }
    }
}

fn append_packed(
    audio: &NAAudioBuffer<u8>,
    length: usize,
    channels: usize,
    info: nihav_core::frame::NAAudioInfo,
    out: &mut Vec<f32>,
) -> Result<(), String> {
    let format = info.format;
    if format.bits == 0 || format.bits % 8 != 0 || format.packed {
        return Err("Audio: packed sample layout is not supported".into());
    }
    let bytes = usize::from(format.bits / 8);
    let data = audio.get_data();
    let needed = length
        .checked_mul(channels)
        .and_then(|count| count.checked_mul(bytes))
        .ok_or_else(|| "Audio: packed buffer is too large".to_string())?;
    if data.len() < needed {
        return Err("Audio: truncated packed buffer".into());
    }
    for frame in 0..length {
        for channel in 0..channels {
            let index = if format.planar {
                (channel * length + frame) * bytes
            } else {
                (frame * channels + channel) * bytes
            };
            let sample = &data[index..index + bytes];
            let value = match (format.bits, format.float, format.signed, format.be) {
                (8, false, true, _) => f32::from(sample[0] as i8) / 128.0,
                (8, false, false, _) => (f32::from(sample[0]) - 128.0) / 128.0,
                (16, false, true, true) => {
                    f32::from(i16::from_be_bytes([sample[0], sample[1]])) / 32_768.0
                }
                (16, false, true, false) => {
                    f32::from(i16::from_le_bytes([sample[0], sample[1]])) / 32_768.0
                }
                (16, false, false, true) => {
                    (f32::from(u16::from_be_bytes([sample[0], sample[1]])) - 32_768.0) / 32_768.0
                }
                (16, false, false, false) => {
                    (f32::from(u16::from_le_bytes([sample[0], sample[1]])) - 32_768.0) / 32_768.0
                }
                (24, false, _, true) => {
                    let raw = (i32::from(sample[0]) << 16)
                        | (i32::from(sample[1]) << 8)
                        | i32::from(sample[2]);
                    let raw = (raw << 8) >> 8;
                    raw as f32 / 8_388_608.0
                }
                (24, false, _, false) => {
                    let raw = i32::from(sample[0])
                        | (i32::from(sample[1]) << 8)
                        | (i32::from(sample[2]) << 16);
                    let raw = (raw << 8) >> 8;
                    raw as f32 / 8_388_608.0
                }
                (32, true, _, true) => f32::from_bits(u32::from_be_bytes([
                    sample[0], sample[1], sample[2], sample[3],
                ])),
                (32, true, _, false) => f32::from_bits(u32::from_le_bytes([
                    sample[0], sample[1], sample[2], sample[3],
                ])),
                (32, false, true, true) => {
                    i32::from_be_bytes([sample[0], sample[1], sample[2], sample[3]]) as f32
                        / 2_147_483_648.0
                }
                (32, false, true, false) => {
                    i32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]) as f32
                        / 2_147_483_648.0
                }
                (64, true, _, true) => f64::from_be_bytes([
                    sample[0], sample[1], sample[2], sample[3], sample[4], sample[5], sample[6],
                    sample[7],
                ]) as f32,
                (64, true, _, false) => f64::from_le_bytes([
                    sample[0], sample[1], sample[2], sample[3], sample[4], sample[5], sample[6],
                    sample[7],
                ]) as f32,
                _ => return Err("Audio: unsupported packed sample format".into()),
            };
            out.push(value);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Optional smoke test: set `REALMEDIA_TEST_FILE` to a `.rm`, `.rmvb`
    /// or `.ra` sample to verify the demuxer and decoder bridge.
    #[test]
    fn decodes_optional_realmedia_sample() {
        let Ok(path) = std::env::var("REALMEDIA_TEST_FILE") else {
            return;
        };
        let audio = decode(Path::new(&path), &mut |_, _| {}).unwrap();
        assert!(!audio.samples.is_empty());
        assert!(audio.sample_rate > 0);
        assert!(audio.channels.channel_count() >= 1);
    }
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
