use tems_mp3::mp3core::frame::FrameWalker;
use tems_mp3::mp3core::side_info::{BlockType, parse_side_info};
use tems_mp3::mp3core::{Mp3Encoder, QualityPreset};
use tems_mp3::{EncoderOptions, decode, detect, encode_pcm};

fn sine_pcm(rate: u32, ch: u16, amp: f32, freq: f32, ms: usize) -> Vec<i16> {
    let n = rate as usize * ms / 1000;
    let mut out = Vec::with_capacity(n * ch as usize);
    for i in 0..n {
        for c in 0..ch {
            let f = freq * (1.0 + 0.25 * c as f32);
            let t = i as f32 / rate as f32;
            let v = (2.0 * std::f32::consts::PI * f * t).sin() * amp;
            out.push((v * 32767.0) as i16);
        }
    }
    out
}

fn transient_pcm(rate: u32, ch: u16) -> Vec<i16> {
    let n = rate as usize * 400 / 1000;
    let mut out = Vec::with_capacity(n * ch as usize);
    let mut seed: u32 = 0x1234_5678;
    for i in 0..n {
        let t = i as f32 / rate as f32;
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let nz = ((seed >> 8) as f32 / 8_388_608.0) - 1.0;
        let base = if t < 0.12 {
            0.0
        } else if t < 0.22 {
            0.55 * nz
        } else if t < 0.32 {
            0.05 * nz
        } else {
            0.0
        };
        for c in 0..ch {
            let s = if c == 0 { base } else { 0.7 * base + 0.05 * nz };
            out.push((s.clamp(-1.0, 1.0) * 32767.0) as i16);
        }
    }
    out
}

fn collect_block_types(bytes: &[u8]) -> Vec<BlockType> {
    let mut out = Vec::new();
    for frame in FrameWalker::new(bytes) {
        let crc = if frame.header.crc_protected { 2 } else { 0 };
        let si_start = 4 + crc;
        let si = parse_side_info(&frame.header, &frame.data[si_start..]).expect("side info");
        for gr in 0..si.granule_count as usize {
            for ch in 0..si.channels as usize {
                out.push(si.granules[gr][ch].block_type);
            }
        }
    }
    out
}

#[test]
fn lame_preset_roundtrips_mono_and_stereo() {
    for (rate, ch, kbps) in [
        (44_100u32, 1u16, 128u32),
        (44_100, 2, 192),
        (48_000, 2, 192),
        (22_050, 1, 64),
        (8_000, 1, 32),
    ] {
        let pcm = sine_pcm(rate, ch, 0.35, 440.0, 250);
        let opts = EncoderOptions::mp3()
            .with_bitrate(kbps)
            .with_quality(QualityPreset::Lame);
        let enc = encode_pcm(&pcm, rate, ch, &opts, None).expect("Lame encode");
        assert!(!enc.bytes.is_empty());
        let report = detect(&enc.bytes);
        assert_eq!(report.channels, Some(ch as u8));
        assert_eq!(report.output_sample_rate, Some(rate));
        assert!(report.frames_scanned >= 1);
        let dec = decode(&enc.bytes, &Default::default()).expect("Lame decode");
        assert_eq!(dec.channels, ch);
        assert_eq!(dec.sample_rate, rate);
        assert!(dec.pcm.len() >= pcm.len() / 2);
    }
}

#[test]
fn lame_model_switches_to_short_blocks_on_transient() {
    let pcm = transient_pcm(44_100, 2);
    let opts = EncoderOptions::mp3()
        .with_bitrate(128)
        .with_quality(QualityPreset::Lame);
    let enc = encode_pcm(&pcm, 44_100, 2, &opts, None).expect("Lame encode transient");
    let types = collect_block_types(&enc.bytes);
    assert!(
        types.iter().any(|&t| t == BlockType::Short),
        "no short block: {types:?}"
    );
    assert!(
        types.iter().any(|&t| t == BlockType::Start) || types.iter().any(|&t| t == BlockType::End),
        "no transition block: {types:?}"
    );
    let dec = decode(&enc.bytes, &Default::default()).expect("decode transient");
    assert_eq!(dec.channels, 2);
}

#[test]
fn lame_requires_outer_loop_and_independent_stereo() {
    // Default constructor has no outer loop.
    let mut plain = Mp3Encoder::new(
        128,
        44_100,
        tems_mp3::mp3core::frame::ChannelMode::SingleChannel,
    )
    .expect("plain encoder");
    assert!(plain.enable_lame_psychoacoustics().is_err());

    // MS joint-stereo cannot consume L/R LAME thresholds.
    let mut ms = Mp3Encoder::new_joint_stereo_ms(128, 44_100).expect("ms encoder");
    assert!(ms.enable_lame_psychoacoustics().is_err());
}

#[test]
fn lame_model_is_deterministic() {
    let pcm = transient_pcm(44_100, 1);
    let opts = EncoderOptions::mp3()
        .with_bitrate(96)
        .with_quality(QualityPreset::Lame);
    let a = encode_pcm(&pcm, 44_100, 1, &opts, None)
        .expect("encode a")
        .bytes;
    let b = encode_pcm(&pcm, 44_100, 1, &opts, None)
        .expect("encode b")
        .bytes;
    assert_eq!(a, b);
}
