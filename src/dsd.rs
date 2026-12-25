//! Minimal pure-Rust DSD (DSF / DSDIFF) to PCM decoder.
//!
//! DSD stores a 1-bit sigma-delta stream. This module decodes the two
//! common containers, converts each bit to ±1 and runs a cascaded
//! one-pole low-pass before decimating to a standard PCM rate. It is a
//! faithful format reader, not a bit-perfect DSD transport: the
//! conversion target is 176.4 kHz PCM.

use std::{
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    path::Path,
};

use oxiaudio_core::{AudioBuffer, ChannelLayout, SampleFormat};

const TARGET_RATE: u32 = 176_400;

pub fn decode(
    path: &Path,
    progress: &mut dyn FnMut(&str, Option<f32>),
) -> Result<AudioBuffer<f32>, String> {
    progress("Decoding DSD", None);
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut reader = BufReader::new(File::open(path).map_err(|error| error.to_string())?);
    let info = if extension == "dff" {
        parse_dff(&mut reader)?
    } else {
        parse_dsf(&mut reader)?
    };

    let decimation = (info.sample_rate / TARGET_RATE).max(1);
    let output_rate = info.sample_rate / decimation;
    let mut filters = vec![DsdFilter::new(info.sample_rate); info.channels as usize];
    let mut samples = Vec::new();
    let mut interleaved = vec![0.0f32; info.channels as usize];

    match info.layout {
        Layout::DsfBlocks {
            block_size,
            total_bits,
        } => {
            let mut remaining = total_bits;
            while remaining > 0 {
                let bits = remaining.min(u64::from(block_size) * 8);
                let bytes_per_channel = bits.div_ceil(8) as usize;
                let mut channel_pcm = vec![Vec::new(); info.channels as usize];
                for channel in 0..info.channels as usize {
                    let mut block = vec![0u8; bytes_per_channel];
                    reader
                        .read_exact(&mut block)
                        .map_err(|error| error.to_string())?;
                    decode_bits(
                        &block,
                        bits,
                        &mut filters[channel],
                        decimation,
                        &mut channel_pcm[channel],
                    );
                }
                interleave(&channel_pcm, &mut interleaved, &mut samples);
                remaining -= bits;
                progress(
                    "Decoding DSD",
                    Some((1.0 - remaining as f32 / total_bits as f32).min(0.99)),
                );
            }
        }
        Layout::DffInterleaved { total_bytes } => {
            let channels = info.channels as usize;
            let mut remaining = total_bytes;
            let mut frame = vec![0u8; channels];
            while remaining >= channels as u64 {
                reader
                    .read_exact(&mut frame)
                    .map_err(|error| error.to_string())?;
                let mut channel_pcm: Vec<Vec<f32>> = (0..channels).map(|_| Vec::new()).collect();
                for bit in 0..8 {
                    for channel in 0..channels {
                        let value = if frame[channel] & (0x80 >> bit) != 0 {
                            1.0
                        } else {
                            -1.0
                        };
                        if let Some(sample) = filters[channel].push(value, decimation) {
                            channel_pcm[channel].push(sample);
                        }
                    }
                }
                interleave(&channel_pcm, &mut interleaved, &mut samples);
                remaining -= channels as u64;
                progress(
                    "Decoding DSD",
                    Some((1.0 - remaining as f32 / total_bytes as f32).min(0.99)),
                );
            }
        }
    }

    if samples.is_empty() {
        return Err("No audio samples could be decoded".into());
    }
    Ok(AudioBuffer {
        samples,
        sample_rate: output_rate,
        channels: channel_layout(info.channels as usize)?,
        format: SampleFormat::F32,
    })
}

struct DsdInfo {
    channels: u16,
    sample_rate: u32,
    layout: Layout,
}

enum Layout {
    DsfBlocks { block_size: u32, total_bits: u64 },
    DffInterleaved { total_bytes: u64 },
}

fn parse_dsf(reader: &mut BufReader<File>) -> Result<DsdInfo, String> {
    let mut header = [0u8; 28];
    reader
        .read_exact(&mut header)
        .map_err(|error| error.to_string())?;
    if &header[0..4] != b"DSD " {
        return Err("DSD: not a DSF file".into());
    }
    let mut fmt = [0u8; 52];
    reader
        .read_exact(&mut fmt)
        .map_err(|error| error.to_string())?;
    if &fmt[0..4] != b"fmt " {
        return Err("DSD: missing DSF fmt chunk".into());
    }
    let channels = u32::from_le_bytes([fmt[24], fmt[25], fmt[26], fmt[27]]);
    let sample_rate = u32::from_le_bytes([fmt[28], fmt[29], fmt[30], fmt[31]]);
    let sample_count = u64::from_le_bytes([
        fmt[36], fmt[37], fmt[38], fmt[39], fmt[40], fmt[41], fmt[42], fmt[43],
    ]);
    let block_size = u32::from_le_bytes([fmt[44], fmt[45], fmt[46], fmt[47]]);
    if channels == 0 || sample_rate == 0 || block_size == 0 {
        return Err("DSD: invalid DSF header".into());
    }

    let mut chunk = [0u8; 12];
    loop {
        reader
            .read_exact(&mut chunk)
            .map_err(|error| error.to_string())?;
        if &chunk[0..4] == b"data" {
            break;
        }
        let size = u64::from_le_bytes([
            chunk[4], chunk[5], chunk[6], chunk[7], chunk[8], chunk[9], chunk[10], chunk[11],
        ]);
        reader
            .seek(SeekFrom::Current(size as i64))
            .map_err(|error| error.to_string())?;
    }

    Ok(DsdInfo {
        channels: channels as u16,
        sample_rate,
        layout: Layout::DsfBlocks {
            block_size,
            total_bits: sample_count,
        },
    })
}

fn parse_dff(reader: &mut BufReader<File>) -> Result<DsdInfo, String> {
    let mut header = [0u8; 16];
    reader
        .read_exact(&mut header)
        .map_err(|error| error.to_string())?;
    if &header[0..4] != b"FRM8" || &header[12..16] != b"DSD " {
        return Err("DSD: not a DSDIFF file".into());
    }
    let total = u64::from_be_bytes([
        header[4], header[5], header[6], header[7], header[8], header[9], header[10], header[11],
    ]);

    let mut channels = 2u16;
    let mut sample_rate = 2_822_400u32;
    let mut data_bytes = 0u64;
    let mut read = 16u64;
    while read + 12 <= 12 + total {
        let mut chunk = [0u8; 12];
        reader
            .read_exact(&mut chunk)
            .map_err(|error| error.to_string())?;
        read += 12;
        let size = u64::from_be_bytes([
            chunk[4], chunk[5], chunk[6], chunk[7], chunk[8], chunk[9], chunk[10], chunk[11],
        ]);
        match &chunk[0..4] {
            b"PROP" => {
                let mut prop = vec![0u8; size as usize];
                reader
                    .read_exact(&mut prop)
                    .map_err(|error| error.to_string())?;
                read += size;
                if prop.len() >= 4 && &prop[0..4] == b"SND " {
                    parse_dff_prop(&prop[4..], &mut channels, &mut sample_rate)?;
                }
            }
            b"DSD " => {
                data_bytes = size;
                break;
            }
            _ => {
                reader
                    .seek(SeekFrom::Current(size as i64))
                    .map_err(|error| error.to_string())?;
                read += size;
            }
        }
        if read % 2 == 1 {
            reader
                .seek(SeekFrom::Current(1))
                .map_err(|error| error.to_string())?;
            read += 1;
        }
    }

    if data_bytes == 0 {
        return Err("DSD: missing DSDIFF audio data".into());
    }
    Ok(DsdInfo {
        channels,
        sample_rate,
        layout: Layout::DffInterleaved {
            total_bytes: data_bytes,
        },
    })
}

fn parse_dff_prop(data: &[u8], channels: &mut u16, sample_rate: &mut u32) -> Result<(), String> {
    let mut offset = 0usize;
    while offset + 12 <= data.len() {
        let id = &data[offset..offset + 4];
        let size = u64::from_be_bytes([
            data[offset + 4],
            data[offset + 5],
            data[offset + 6],
            data[offset + 7],
            data[offset + 8],
            data[offset + 9],
            data[offset + 10],
            data[offset + 11],
        ]) as usize;
        offset += 12;
        match id {
            b"FS  " => {
                if let Some(bytes) = data.get(offset..offset + 4) {
                    *sample_rate = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                }
            }
            b"CHNL" => {
                if let Some(bytes) = data.get(offset..offset + 2) {
                    *channels = u16::from_be_bytes([bytes[0], bytes[1]]);
                }
            }
            _ => {}
        }
        offset = offset.saturating_add(size);
        if offset % 2 == 1 {
            offset += 1;
        }
    }
    if *channels == 0 {
        return Err("DSD: DSDIFF stream declares no channels".into());
    }
    Ok(())
}

fn decode_bits(
    data: &[u8],
    bits: u64,
    filter: &mut DsdFilter,
    decimation: u32,
    out: &mut Vec<f32>,
) {
    for index in 0..bits as usize {
        let byte = data.get(index / 8).copied().unwrap_or(0);
        let value = if byte & (0x80 >> (index % 8)) != 0 {
            1.0
        } else {
            -1.0
        };
        if let Some(sample) = filter.push(value, decimation) {
            out.push(sample);
        }
    }
}

fn interleave(channel_pcm: &[Vec<f32>], scratch: &mut [f32], out: &mut Vec<f32>) {
    let frames = channel_pcm.iter().map(Vec::len).min().unwrap_or(0);
    for frame in 0..frames {
        for (channel, samples) in channel_pcm.iter().enumerate() {
            scratch[channel] = samples[frame];
        }
        out.extend_from_slice(scratch);
    }
}

#[derive(Clone)]
struct DsdFilter {
    stages: [f32; 4],
    alpha: f32,
    counter: u32,
}

impl DsdFilter {
    fn new(sample_rate: u32) -> Self {
        let cutoff = 24_000.0f32.min(sample_rate as f32 / 8.0);
        let alpha = 1.0 - (-2.0 * std::f32::consts::PI * cutoff / sample_rate as f32).exp();
        Self {
            stages: [0.0; 4],
            alpha,
            counter: 0,
        }
    }

    fn push(&mut self, value: f32, decimation: u32) -> Option<f32> {
        self.stages[0] += self.alpha * (value - self.stages[0]);
        for stage in 1..self.stages.len() {
            self.stages[stage] += self.alpha * (self.stages[stage - 1] - self.stages[stage]);
        }
        self.counter += 1;
        if self.counter >= decimation {
            self.counter = 0;
            Some(self.stages[self.stages.len() - 1])
        } else {
            None
        }
    }
}

fn channel_layout(channels: usize) -> Result<ChannelLayout, String> {
    match channels {
        1 => Ok(ChannelLayout::Mono),
        2 => Ok(ChannelLayout::Stereo),
        4 => Ok(ChannelLayout::Quad),
        6 => Ok(ChannelLayout::Surround51),
        8 => Ok(ChannelLayout::Surround71),
        other => Err(format!("Unsupported DSD channel count: {other}")),
    }
}
