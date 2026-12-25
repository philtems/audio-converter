//! Additional NihAV-backed audio decoding and encoding support.
//!
//! Existing formats keep their dedicated Symphonia/OxideAV/oxiaudio paths.
//! This module only covers the audio codecs/containers added on top of them:
//! legacy game and multimedia formats for decoding, plus the NihAV audio
//! encoders (Cook, MS/IMA ADPCM and Flash ADPCM).

use std::{fs::File, io::SeekFrom, path::Path};

use nihav_core::codecs::{
    EncodeParameters, EncoderError, NADecoderSupport, NAEncoder, NAOption, NAValue,
    RegisteredDecoders, RegisteredEncoders, RegisteredPacketisers,
};
use nihav_core::demuxers::{
    create_demuxer, create_raw_demuxer, DemuxerError, RegisteredDemuxers, RegisteredRawDemuxers,
    StreamManager,
};
use nihav_core::formats::{NAChannelMap, NAChannelType, NASoniton};
use nihav_core::frame::{
    alloc_audio_buffer, alloc_video_buffer, FrameType, NAAudioInfo, NABufferType, NACodecTypeInfo,
    NAFrame, NAPacket, NATimeInfo, NAVideoInfo, SND_F32P_FORMAT, SND_S16_FORMAT, YUV420_FORMAT,
};
use nihav_core::io::byteio::{ByteReader, ByteWriter, FileReader, FileWriter};
use nihav_core::muxers::{create_muxer, RegisteredMuxers};
use oxiaudio_core::{AudioBuffer, ChannelLayout, SampleFormat};

/// Extensions routed to the NihAV bridge instead of the existing decoders.
pub fn handles(path: &Path) -> bool {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(
        extension.as_str(),
        "avi"
            | "mov"
            | "flv"
            | "viv"
            | "smk"
            | "bik"
            | "bk2"
            | "rpl"
            | "bmv"
            | "cmp"
            | "fst"
            | "gdv"
            | "q"
            | "rbt"
            | "seq"
            | "dtv"
            | "avc"
            | "vb"
            | "vbc"
            | "fcp"
            | "son"
            | "san"
            | "snm"
            | "imc"
            | "vmd"
            | "vx"
    )
}

fn registered_decoders() -> RegisteredDecoders {
    let mut rd = RegisteredDecoders::new();
    nihav_commonfmt::generic_register_all_decoders(&mut rd);
    nihav_qt::qt_register_all_decoders(&mut rd);
    nihav_duck::duck_register_all_decoders(&mut rd);
    nihav_flash::flash_register_all_decoders(&mut rd);
    nihav_vivo::vivo_register_all_decoders(&mut rd);
    nihav_indeo::indeo_register_all_decoders(&mut rd);
    nihav_rad::rad_register_all_decoders(&mut rd);
    nihav_game::game_register_all_decoders(&mut rd);
    nihav_acorn::acorn_register_all_decoders(&mut rd);
    nihav_ms::ms_register_all_decoders(&mut rd);
    rd
}

fn registered_demuxers() -> RegisteredDemuxers {
    let mut rd = RegisteredDemuxers::new();
    nihav_commonfmt::generic_register_all_demuxers(&mut rd);
    nihav_flash::flash_register_all_demuxers(&mut rd);
    nihav_vivo::vivo_register_all_demuxers(&mut rd);
    nihav_rad::rad_register_all_demuxers(&mut rd);
    nihav_game::game_register_all_demuxers(&mut rd);
    rd
}

fn registered_encoders() -> RegisteredEncoders {
    let mut re = RegisteredEncoders::new();
    nihav_realmedia::realmedia_register_all_encoders(&mut re);
    nihav_flash::flash_register_all_encoders(&mut re);
    nihav_ms::ms_register_all_encoders(&mut re);
    nihav_rad::rad_register_all_encoders(&mut re);
    re
}

fn registered_muxers() -> RegisteredMuxers {
    let mut rm = RegisteredMuxers::new();
    nihav_commonfmt::generic_register_all_muxers(&mut rm);
    nihav_flash::flash_register_all_muxers(&mut rm);
    nihav_realmedia::realmedia_register_all_muxers(&mut rm);
    nihav_rad::rad_register_all_muxers(&mut rm);
    rm
}

/// Decodes a container handled by the NihAV bridge. Returns `Ok(None)` when
/// NihAV does not recognise the container so the caller can keep using the
/// existing decode path.
pub fn decode(
    path: &Path,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<Option<AudioBuffer<f32>>, String> {
    let mut file = File::open(path).map_err(|error| error.to_string())?;
    let mut file_reader = FileReader::new_read(&mut file);
    let mut reader = ByteReader::new(&mut file_reader);
    let display_name = path.to_string_lossy();
    let Some((container, _)) = nihav_registry::detect::detect_format(&display_name, &mut reader)
    else {
        return Ok(None);
    };

    reader
        .seek(SeekFrom::Start(0))
        .map_err(|error| format!("NihAV: could not reread the file: {error:?}"))?;

    if container == "armovie" {
        return decode_raw_armovie(path, progress).map(Some);
    }

    let demuxers = registered_demuxers();
    let Some(creator) = demuxers.find_demuxer(container) else {
        return Ok(None);
    };
    let mut demuxer = create_demuxer(creator, &mut reader)
        .map_err(|error| format!("NihAV: could not open container {container}: {error:?}"))?;

    let decoders = registered_decoders();
    let mut fallback_name = None;
    let mut opened = None;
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
        decoder.init(&mut support, info.clone()).map_err(|error| {
            format!("NihAV: could not initialise {}: {error:?}", info.get_name())
        })?;
        opened = Some((stream.get_num(), decoder, support));
        break;
    }
    let Some((stream_number, mut decoder, mut support)) = opened else {
        return match fallback_name {
            Some(name) => Err(format!("NihAV: unsupported audio codec: {name}")),
            None => Err(format!("NihAV: no audio track in {container}")),
        };
    };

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
            Err(error) => return Err(format!("NihAV: could not demux {container}: {error:?}")),
        };
        if packet.get_stream().get_num() != stream_number {
            continue;
        }
        let frame = decoder
            .decode(&mut support, &packet)
            .map_err(|error| format!("NihAV: audio decoding failed: {error:?}"))?;
        let (rate, frame_channels) = crate::realmedia::append_audio_frame(&frame, &mut samples)?;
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
    finish_decoded(samples, sample_rate, channels).map(Some)
}

fn decode_raw_armovie(
    path: &Path,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<AudioBuffer<f32>, String> {
    progress("Decoding", None);
    let mut file = File::open(path).map_err(|error| error.to_string())?;
    let mut file_reader = FileReader::new_read(&mut file);
    let mut reader = ByteReader::new(&mut file_reader);
    let mut raw_demuxers = RegisteredRawDemuxers::new();
    nihav_acorn::acorn_register_all_raw_demuxers(&mut raw_demuxers);
    let creator = raw_demuxers
        .find_demuxer("armovie")
        .ok_or_else(|| "NihAV: Acorn ARMovie demuxer unavailable".to_string())?;
    let mut demuxer = create_raw_demuxer(creator, &mut reader)
        .map_err(|error| format!("NihAV: could not open ARMovie: {error:?}"))?;

    let mut packetisers = RegisteredPacketisers::new();
    nihav_acorn::acorn_register_all_packetisers(&mut packetisers);
    let decoders = registered_decoders();
    let mut selected = None;
    let mut fallback_name = None;
    for index in 0..demuxer.get_num_streams() {
        let Some(stream) = demuxer.get_stream(index) else {
            continue;
        };
        let info = stream.get_info();
        if !info.is_audio() {
            continue;
        }
        let decoder_ctor = decoders.find_decoder(info.get_name());
        let packetiser_ctor = packetisers.find_packetiser(info.get_name());
        match (decoder_ctor, packetiser_ctor) {
            (Some(decoder_ctor), Some(packetiser_ctor)) => {
                let mut packetiser = packetiser_ctor();
                packetiser.attach_stream(stream.clone());
                let mut decoder = decoder_ctor();
                let mut support = Box::new(NADecoderSupport::new());
                decoder
                    .init(&mut support, info.clone())
                    .map_err(|error| format!("NihAV Acorn: could not initialise: {error:?}"))?;
                selected = Some((stream.get_num(), stream, packetiser, decoder, support));
                break;
            }
            _ => {
                fallback_name.get_or_insert_with(|| info.get_name().to_string());
            }
        }
    }
    let Some((stream_number, stream, mut packetiser, mut decoder, mut support)) = selected else {
        return match fallback_name {
            Some(name) => Err(format!("NihAV Acorn: unsupported audio codec: {name}")),
            None => Err("NihAV Acorn: no audio track".to_string()),
        };
    };

    let mut sample_rate = 0u32;
    let mut channels = 0usize;
    let mut samples = Vec::new();
    loop {
        let data = match demuxer.get_data() {
            Ok(data) => data,
            Err(DemuxerError::EOF) => break,
            Err(error) => return Err(format!("NihAV Acorn: demuxing failed: {error:?}")),
        };
        if data.get_stream().get_num() != stream_number {
            continue;
        }
        if !packetiser.add_data(&data.get_buffer()) {
            return Err("NihAV Acorn: packetiser buffer is full".to_string());
        }
        while let Ok(Some(packet)) = packetiser.get_packet(stream.clone()) {
            let frame = decoder
                .decode(&mut support, &packet)
                .map_err(|error| format!("NihAV Acorn: decoding failed: {error:?}"))?;
            let (rate, frame_channels) =
                crate::realmedia::append_audio_frame(&frame, &mut samples)?;
            if rate != 0 {
                sample_rate = rate;
            }
            if frame_channels != 0 {
                channels = frame_channels;
            }
        }
    }
    decoder.flush();
    finish_decoded(samples, sample_rate, channels)
}

fn finish_decoded(
    samples: Vec<f32>,
    sample_rate: u32,
    channels: usize,
) -> Result<AudioBuffer<f32>, String> {
    if samples.is_empty() || channels == 0 {
        return Err("No audio samples could be decoded".into());
    }
    if sample_rate == 0 {
        return Err("NihAV: the stream declares no sample rate".into());
    }
    Ok(AudioBuffer {
        samples,
        sample_rate,
        channels: crate::realmedia::channel_layout(channels)?,
        format: SampleFormat::F32,
    })
}

/// Encodes audio into one of the NihAV-backed output formats.
pub fn encode(
    audio: &AudioBuffer<f32>,
    output: &Path,
    format: &str,
    quality: &str,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<(), String> {
    if audio.samples.is_empty() {
        return Err("No audio samples to encode".into());
    }
    match format {
        "Cook" => {
            progress("Encoding Cook", None);
            let mut prepared = stereo_layout(audio)?;
            if prepared.sample_rate != 44_100 {
                prepared = crate::audio::resample(&prepared, 44_100, progress)?;
            }
            let kbps = nearest_preset(quality_kbps(quality).unwrap_or(64), &[32, 64, 96]);
            encode_nihav(
                &prepared,
                output,
                "cook",
                "realaudio",
                44_100,
                2,
                SND_F32P_FORMAT,
                0,
                kbps * 1_000,
                0,
                "Encoding Cook",
                progress,
            )
        }
        "MS ADPCM" => {
            progress("Encoding MS ADPCM", None);
            let prepared = crate::audio::lossy_channel_layout(audio)?;
            let channels = prepared.channels.channel_count() as u8;
            encode_nihav(
                &prepared,
                output,
                "ms-adpcm",
                "wav",
                prepared.sample_rate,
                channels,
                SND_S16_FORMAT,
                128,
                0,
                0,
                "Encoding MS ADPCM",
                progress,
            )
        }
        "IMA ADPCM" => {
            progress("Encoding IMA ADPCM", None);
            let prepared = crate::audio::lossy_channel_layout(audio)?;
            let channels = prepared.channels.channel_count() as u8;
            encode_nihav(
                &prepared,
                output,
                "ima-adpcm-ms",
                "wav",
                prepared.sample_rate,
                channels,
                SND_S16_FORMAT,
                128,
                0,
                0,
                "Encoding IMA ADPCM",
                progress,
            )
        }
        "FLV ADPCM" => {
            progress("Encoding FLV ADPCM", None);
            let mut prepared = crate::audio::lossy_channel_layout(audio)?;
            let rate = nearest_preset(prepared.sample_rate, &[5_500, 11_025, 22_050, 44_100]);
            if prepared.sample_rate != rate {
                prepared = crate::audio::resample(&prepared, rate, progress)?;
            }
            let channels = prepared.channels.channel_count() as u8;
            encode_nihav(
                &prepared,
                output,
                "flv-adpcm",
                "flv",
                rate,
                channels,
                SND_S16_FORMAT,
                4096,
                0,
                0,
                "Encoding FLV ADPCM",
                progress,
            )
        }
        "Bink Audio" => encode_bink_audio(audio, output, quality, progress),
        other => Err(format!("NihAV: unknown output format: {other}")),
    }
}

#[allow(clippy::too_many_arguments)]
fn encode_nihav(
    audio: &AudioBuffer<f32>,
    output: &Path,
    encoder_name: &str,
    muxer_name: &str,
    sample_rate: u32,
    channels: u8,
    sample_format: NASoniton,
    initial_block_len: usize,
    bitrate: u32,
    quality: u8,
    stage: &str,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<(), String> {
    let encoders = registered_encoders();
    let encoder_ctor = encoders
        .find_encoder(encoder_name)
        .ok_or_else(|| format!("NihAV: encoder {encoder_name} unavailable"))?;
    let mut encoder = encoder_ctor();
    let requested = EncodeParameters {
        format: NACodecTypeInfo::Audio(NAAudioInfo::new(
            sample_rate,
            channels,
            sample_format,
            initial_block_len,
        )),
        tb_num: 0,
        tb_den: 0,
        bitrate,
        flags: 0,
        quality,
    };
    let negotiated = encoder
        .negotiate_format(&requested)
        .map_err(|error| format!("NihAV ({encoder_name}): format rejected: {error:?}"))?;
    let out_info = negotiated
        .format
        .get_audio_info()
        .ok_or_else(|| format!("NihAV ({encoder_name}): invalid audio format"))?;
    let out_channels = out_info.channels as usize;
    let block_len = out_info.block_len.max(1);
    if out_info.format != SND_F32P_FORMAT && out_info.format != SND_S16_FORMAT {
        return Err(format!("NihAV ({encoder_name}): unsupported sample format"));
    }
    let stream = encoder
        .init(0, negotiated)
        .map_err(|error| format!("NihAV ({encoder_name}): could not initialise: {error:?}"))?;

    let mut streams = StreamManager::new();
    streams
        .add_stream_ref(stream.clone())
        .ok_or_else(|| format!("NihAV ({encoder_name}): could not register stream"))?;
    let muxers = registered_muxers();
    let muxer_ctor = muxers
        .find_muxer(muxer_name)
        .ok_or_else(|| format!("NihAV: container {muxer_name} unavailable"))?;
    let file = File::create(output).map_err(|error| error.to_string())?;
    let mut file_writer = FileWriter::new_write(file);
    let mut writer = ByteWriter::new(&mut file_writer);
    let mut muxer = create_muxer(muxer_ctor, streams, &mut writer)
        .map_err(|error| format!("NihAV ({muxer_name}): could not create: {error:?}"))?;

    let total_frames = audio.samples.len() / out_channels;
    let mut position = 0usize;
    let mut packet_time = 0u64;
    let mut last_reported = 0.0f32;
    while position < total_frames {
        let available = total_frames - position;
        let copy_frames = available.min(block_len);
        let buffer = make_frame_buffer(
            out_info,
            out_channels,
            block_len,
            copy_frames,
            audio,
            position,
        )?;
        let timestamp = NATimeInfo::new(
            Some(packet_time),
            None,
            Some(copy_frames as u64),
            1,
            out_info.sample_rate,
        );
        let frame = NAFrame::new(timestamp, FrameType::I, true, stream.get_info(), buffer);
        encoder
            .encode(&frame)
            .map_err(|error| format!("NihAV ({encoder_name}): encoding failed: {error:?}"))?;
        drain_packets(&mut *encoder, &mut muxer)?;
        position += copy_frames;
        packet_time += copy_frames as u64;
        let fraction = position as f32 / total_frames as f32;
        if fraction - last_reported >= 0.01 || fraction >= 1.0 {
            progress(stage, Some(fraction.min(0.99)));
            last_reported = fraction;
        }
    }
    encoder
        .flush()
        .map_err(|error| format!("NihAV ({encoder_name}): finalisation failed: {error:?}"))?;
    drain_packets(&mut *encoder, &mut muxer)?;
    progress(stage, Some(1.0));
    muxer
        .end()
        .map_err(|error| format!("NihAV ({muxer_name}): finalisation failed: {error:?}"))
}

fn encode_bink_audio(
    audio: &AudioBuffer<f32>,
    output: &Path,
    quality: &str,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<(), String> {
    progress("Encoding Bink Audio", None);
    let prepared = stereo_layout(audio)?;
    if prepared.sample_rate == 0 {
        return Err("Bink Audio: invalid sample rate".into());
    }
    let kbps = quality_kbps(quality).unwrap_or(128);
    let encoders = registered_encoders();
    let encoder_ctor = encoders
        .find_encoder("bink-audio-rdft")
        .ok_or_else(|| "NihAV: bink-audio-rdft encoder unavailable".to_string())?;
    let mut encoder = encoder_ctor();
    let requested = EncodeParameters {
        format: NACodecTypeInfo::Audio(NAAudioInfo::new(
            prepared.sample_rate,
            2,
            SND_F32P_FORMAT,
            1024,
        )),
        tb_num: 1,
        tb_den: 25,
        bitrate: kbps * 1_000,
        flags: 0,
        quality: 0,
    };
    let negotiated = encoder
        .negotiate_format(&requested)
        .map_err(|error| format!("NihAV (Bink Audio): format rejected: {error:?}"))?;
    let out_info = negotiated
        .format
        .get_audio_info()
        .ok_or_else(|| "NihAV (Bink Audio): invalid audio format".to_string())?;
    let block_len = out_info.block_len.max(1);
    let stream = encoder
        .init(1, negotiated)
        .map_err(|error| format!("NihAV (Bink Audio): could not initialise: {error:?}"))?;

    let total_frames = prepared.samples.len() / 2;
    let mut position = 0usize;
    let mut audio_packets = Vec::new();
    let mut last_reported = 0.0f32;
    while position < total_frames {
        let copy_frames = (total_frames - position).min(block_len);
        let buffer = make_frame_buffer(out_info, 2, block_len, copy_frames, &prepared, position)?;
        let timestamp = NATimeInfo::new(
            Some((position / 2) as u64),
            None,
            Some(copy_frames as u64),
            1,
            out_info.sample_rate,
        );
        let frame = NAFrame::new(timestamp, FrameType::I, true, stream.get_info(), buffer);
        encoder
            .encode(&frame)
            .map_err(|error| format!("NihAV (Bink Audio): encoding failed: {error:?}"))?;
        loop {
            match encoder.get_packet() {
                Ok(Some(packet)) => audio_packets.push(packet),
                Ok(None) | Err(EncoderError::TryAgain) => break,
                Err(error) => return Err(format!("NihAV (Bink Audio): packet failed: {error:?}")),
            }
        }
        position += copy_frames;
        let fraction = position as f32 / total_frames as f32;
        if fraction - last_reported >= 0.01 || fraction >= 1.0 {
            progress("Encoding Bink Audio", Some(fraction.min(0.99)));
            last_reported = fraction;
        }
    }
    encoder
        .flush()
        .map_err(|error| format!("NihAV (Bink Audio): finalisation failed: {error:?}"))?;
    loop {
        match encoder.get_packet() {
            Ok(Some(packet)) => audio_packets.push(packet),
            Ok(None) | Err(EncoderError::TryAgain) => break,
            Err(error) => return Err(format!("NihAV (Bink Audio): packet failed: {error:?}")),
        }
    }
    if audio_packets.is_empty() {
        return Err("NihAV (Bink Audio): no audio packets produced".into());
    }

    // Bink audio only exists inside a Bink container paired with a video
    // track. Generate one small black video frame with NihAV's Bink video
    // encoder and reuse it so the resulting .bik file is structurally valid.
    let video_info = NAVideoInfo::new(16, 16, false, YUV420_FORMAT);
    let video_ctor = encoders
        .find_encoder("bink-video")
        .ok_or_else(|| "NihAV (Bink Audio): Bink video encoder unavailable".to_string())?;
    let mut video_encoder = video_ctor();
    video_encoder.set_options(&[NAOption {
        name: "nframes",
        value: NAValue::Int(audio_packets.len() as i64),
    }]);
    let video_params = EncodeParameters {
        format: NACodecTypeInfo::Video(video_info),
        tb_num: 1,
        tb_den: 25,
        bitrate: 0,
        flags: 0,
        quality: 50,
    };
    let video_negotiated = video_encoder
        .negotiate_format(&video_params)
        .map_err(|error| format!("NihAV (Bink Audio): video format rejected: {error:?}"))?;
    let video_stream = video_encoder
        .init(0, video_negotiated)
        .map_err(|error| format!("NihAV (Bink Audio): could not initialise video: {error:?}"))?;
    let video_buffer = alloc_video_buffer(video_info, 4)
        .map_err(|error| format!("NihAV (Bink Audio): video allocation failed: {error:?}"))?;
    if let Some(mut vbuf) = video_buffer.get_vbuf() {
        let data = vbuf
            .get_data_mut()
            .ok_or_else(|| "NihAV (Bink Audio): video buffer is not writable".to_string())?;
        data.fill(0);
    }
    let video_timestamp = NATimeInfo::new(Some(0), None, Some(1), 1, 25);
    let video_frame = NAFrame::new(
        video_timestamp,
        FrameType::I,
        true,
        video_stream.get_info(),
        video_buffer,
    );
    video_encoder
        .encode(&video_frame)
        .map_err(|error| format!("NihAV (Bink Audio): video encoding failed: {error:?}"))?;
    let video_packet_data = loop {
        match video_encoder.get_packet() {
            Ok(Some(packet)) => break packet.get_buffer().as_slice().to_vec(),
            Ok(None) | Err(EncoderError::TryAgain) => {
                return Err("NihAV (Bink Audio): no video frame generated".to_string())
            }
            Err(error) => {
                return Err(format!(
                    "NihAV (Bink Audio): video packet failed: {error:?}"
                ))
            }
        }
    };
    let mut streams = StreamManager::new();
    streams
        .add_stream_ref(video_stream.clone())
        .ok_or_else(|| "NihAV (Bink Audio): video stream failed".to_string())?;
    streams
        .add_stream_ref(stream.clone())
        .ok_or_else(|| "NihAV (Bink Audio): audio stream failed".to_string())?;
    let muxers = registered_muxers();
    let muxer_ctor = muxers
        .find_muxer("bink")
        .ok_or_else(|| "NihAV: bink container unavailable".to_string())?;
    let file = File::create(output).map_err(|error| error.to_string())?;
    let mut file_writer = FileWriter::new_write(file);
    let mut writer = ByteWriter::new(&mut file_writer);
    let mut muxer = create_muxer(muxer_ctor, streams, &mut writer)
        .map_err(|error| format!("NihAV (bink): could not create: {error:?}"))?;

    for (index, audio_packet) in audio_packets.into_iter().enumerate() {
        let timestamp = NATimeInfo::new(Some(index as u64), None, Some(1), 1, 25);
        let video_packet = NAPacket::new(
            video_stream.clone(),
            timestamp,
            true,
            video_packet_data.clone(),
        );
        muxer
            .mux_frame(video_packet)
            .map_err(|error| format!("NihAV (bink): video muxing failed: {error:?}"))?;
        muxer
            .mux_frame(audio_packet)
            .map_err(|error| format!("NihAV (bink): audio muxing failed: {error:?}"))?;
    }
    progress("Encoding Bink Audio", Some(1.0));
    muxer
        .end()
        .map_err(|error| format!("NihAV (bink): finalisation failed: {error:?}"))
}

fn drain_packets(
    encoder: &mut dyn NAEncoder,
    muxer: &mut nihav_core::muxers::Muxer<'_>,
) -> Result<(), String> {
    loop {
        match encoder.get_packet() {
            Ok(Some(packet)) => muxer
                .mux_frame(packet)
                .map_err(|error| format!("NihAV: muxing failed: {error:?}"))?,
            Ok(None) | Err(EncoderError::TryAgain) => return Ok(()),
            Err(error) => return Err(format!("NihAV: could not retrieve packet: {error:?}")),
        }
    }
}

fn make_frame_buffer(
    info: NAAudioInfo,
    channels: usize,
    frame_len: usize,
    copy_frames: usize,
    audio: &AudioBuffer<f32>,
    position: usize,
) -> Result<NABufferType, String> {
    let mut chmap = NAChannelMap::new();
    match channels {
        1 => chmap.add_channel(NAChannelType::C),
        2 => chmap.add_channels(&[NAChannelType::L, NAChannelType::R]),
        other => return Err(format!("NihAV: unsupported channel count: {other}")),
    }
    let mut buffer = alloc_audio_buffer(info, frame_len, chmap)
        .map_err(|error| format!("NihAV: audio allocation failed: {error:?}"))?;
    match &mut buffer {
        NABufferType::AudioF32(audio_buffer) => {
            let offsets: Vec<usize> = (0..channels)
                .map(|channel| audio_buffer.get_offset(channel))
                .collect();
            let step = audio_buffer.get_step();
            let data = audio_buffer
                .get_data_mut()
                .ok_or_else(|| "NihAV: audio buffer is not writable".to_string())?;
            for frame in 0..frame_len {
                for channel in 0..channels {
                    let value = if frame < copy_frames {
                        audio.samples[(position + frame) * channels + channel]
                    } else {
                        0.0
                    };
                    let index = if step == 1 {
                        offsets[channel] + frame
                    } else {
                        offsets[channel] + frame * step
                    };
                    data[index] = value;
                }
            }
        }
        NABufferType::AudioI16(audio_buffer) => {
            let offsets: Vec<usize> = (0..channels)
                .map(|channel| audio_buffer.get_offset(channel))
                .collect();
            let step = audio_buffer.get_step();
            let data = audio_buffer
                .get_data_mut()
                .ok_or_else(|| "NihAV: audio buffer is not writable".to_string())?;
            for frame in 0..frame_len {
                for channel in 0..channels {
                    let value = if frame < copy_frames {
                        float_to_i16(audio.samples[(position + frame) * channels + channel])
                    } else {
                        0
                    };
                    let index = if step == 1 {
                        offsets[channel] + frame
                    } else {
                        offsets[channel] + frame * step
                    };
                    data[index] = value;
                }
            }
        }
        _ => return Err("NihAV: unexpected audio buffer type".to_string()),
    }
    Ok(buffer)
}

fn float_to_i16(sample: f32) -> i16 {
    let sample = sample.clamp(-1.0, 1.0);
    if sample <= -1.0 {
        i16::MIN
    } else if sample >= 1.0 {
        i16::MAX
    } else {
        (sample * 32_767.0).round() as i16
    }
}

fn stereo_layout(audio: &AudioBuffer<f32>) -> Result<AudioBuffer<f32>, String> {
    let channels = audio.channels.channel_count();
    if channels == 2 {
        return Ok(audio.clone());
    }
    if channels == 1 {
        let mut samples = Vec::with_capacity(audio.samples.len() * 2);
        for &sample in &audio.samples {
            samples.push(sample);
            samples.push(sample);
        }
        return Ok(AudioBuffer {
            samples,
            sample_rate: audio.sample_rate,
            channels: ChannelLayout::Stereo,
            format: SampleFormat::F32,
        });
    }
    crate::audio::lossy_channel_layout(audio)
}

fn quality_kbps(quality: &str) -> Option<u32> {
    quality
        .split_whitespace()
        .find_map(|part| part.parse::<u32>().ok())
}

fn nearest_preset(value: u32, presets: &[u32]) -> u32 {
    presets
        .iter()
        .copied()
        .min_by_key(|preset| preset.abs_diff(value))
        .unwrap_or(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(sample_rate: u32, channels: usize) -> AudioBuffer<f32> {
        let frames = sample_rate / 10;
        let mut samples = Vec::with_capacity(frames as usize * channels);
        for frame in 0..frames {
            let value =
                (std::f32::consts::TAU * 440.0 * frame as f32 / sample_rate as f32).sin() * 0.2;
            for _ in 0..channels {
                samples.push(value);
            }
        }
        AudioBuffer {
            samples,
            sample_rate,
            channels: if channels == 1 {
                ChannelLayout::Mono
            } else {
                ChannelLayout::Stereo
            },
            format: SampleFormat::F32,
        }
    }

    #[test]
    fn nihav_encoder_formats_roundtrip() {
        let audio = tone(48_000, 2);
        let root = std::env::temp_dir().join(format!("tems-nihav-enc-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();

        for (format, extension, quality) in [
            ("Cook", "ra", "Standard · 64 kbps"),
            ("MS ADPCM", "wav", "4-bit ADPCM"),
            ("IMA ADPCM", "wav", "4-bit ADPCM"),
            ("FLV ADPCM", "flv", "4-bit ADPCM"),
            ("Bink Audio", "bik", "Standard · 128 kbps"),
        ] {
            let path = root.join(format!("tone-{format}.{extension}"));
            encode(&audio, &path, format, quality, &mut |_, _| {})
                .unwrap_or_else(|error| panic!("{format} encode failed: {error}"));
            assert!(std::fs::metadata(&path).unwrap().len() > 0);
            let decoded = if format == "Cook" {
                crate::realmedia::decode(&path, &mut |_, _| {}).unwrap()
            } else if extension == "flv" || extension == "bik" {
                decode(&path, &mut |_, _| {})
                    .unwrap()
                    .expect("NihAV container should be handled")
            } else {
                crate::codec_support::decode(&path, &mut |_, _| {}).unwrap()
            };
            assert!(!decoded.samples.is_empty(), "{format} decoded no samples");
            assert!(
                decoded.samples.iter().any(|sample| sample.abs() > 0.001),
                "{format} decoded to silence"
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }
}
