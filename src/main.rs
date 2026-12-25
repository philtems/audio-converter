#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
#[cfg(target_os = "macos")]
use winit::platform::macos::EventLoopBuilderExtMacOS;
#[cfg(target_os = "macos")]
#[link(name = "Carbon", kind = "framework")]
extern "C" {}
#[cfg(target_os = "macos")]
#[link(name = "ColorSync", kind = "framework")]
extern "C" {}
#[cfg(target_os = "macos")]
#[link(name = "CoreServices", kind = "framework")]
extern "C" {}

mod audio;
mod codec_options;
mod codec_support;
mod dsd;
mod nihav;
mod realmedia;
use codec_options::*;
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
        Arc, Condvar, Mutex,
    },
    thread,
    time::Duration,
};

const NAVY: Color32 = Color32::from_rgb(27, 47, 73);
const BLUE: Color32 = Color32::from_rgb(48, 112, 231);
const BG: Color32 = Color32::from_rgb(246, 248, 251);
const TEXT: Color32 = Color32::from_rgb(37, 50, 68);
const MUTED: Color32 = Color32::from_rgb(123, 138, 158);

const CELT_CONTAINERS: &[&str] = &["Ogg", "Raw .celt"];
const CELT_CHANNELS: &[&str] = &["Stereo", "Mono"];
const CELT_FRAME_SIZES: &[&str] = &["2.5 ms", "5 ms", "10 ms", "20 ms"];
const CELT_BITRATE_MODES: &[&str] = &["CBR", "VBR"];

#[derive(Clone)]
struct AudioItem {
    path: PathBuf,
    relative_dir: Option<PathBuf>,
    name: String,
    format: String,
    quality: String,
    status: String,
    progress: f32,
    progress_indeterminate: bool,
    stage: String,
    custom: bool,
    bitrate: String,
    aac_profile: String,
    aac_mode: String,
    celt_container: String,
    celt_channels: String,
    celt_frame: String,
    celt_vbr: String,
    settings: CodecOptions,
}
enum ConversionUpdate {
    Started,
    Progress {
        stage: String,
        fraction: Option<f32>,
    },
    Finished(Result<(), String>),
    WorkerStopped,
}

struct ConversionTask {
    index: usize,
    item: AudioItem,
    output_dir: String,
    preserve_structure: bool,
    delete_source: bool,
}

struct WorkQueue {
    state: Mutex<WorkQueueState>,
    available: Condvar,
}
struct WorkQueueState {
    tasks: VecDeque<ConversionTask>,
    closed: bool,
}
impl WorkQueue {
    fn new(tasks: VecDeque<ConversionTask>) -> Self {
        Self {
            state: Mutex::new(WorkQueueState {
                tasks,
                closed: false,
            }),
            available: Condvar::new(),
        }
    }
    fn push(&self, task: ConversionTask) {
        let mut state = self.state.lock().unwrap();
        if !state.closed {
            state.tasks.push_back(task);
            self.available.notify_one();
        }
    }
    fn pop(&self, cancel: &AtomicBool) -> Option<ConversionTask> {
        let mut state = self.state.lock().unwrap();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            if let Some(task) = state.tasks.pop_front() {
                return Some(task);
            }
            if state.closed {
                return None;
            }
            let (guard, _) = self
                .available
                .wait_timeout(state, Duration::from_millis(100))
                .unwrap();
            state = guard;
        }
    }
    fn close(&self) {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        self.available.notify_all();
    }
}

struct App {
    items: Vec<AudioItem>,
    output_dir: String,
    output_format: String,
    quality: String,
    aac_profile: String,
    aac_mode: String,
    celt_container: String,
    celt_channels: String,
    celt_frame: String,
    celt_vbr: String,
    settings: CodecOptions,
    recursive: bool,
    preserve_structure: bool,
    delete_source: bool,
    is_converting: bool,
    notice: String,
    progress: f32,
    screenshot: Option<String>,
    frames: u16,
    rx: Option<Receiver<(usize, ConversionUpdate)>>,
    cancel: Option<Arc<AtomicBool>>,
    queue: Option<Arc<WorkQueue>>,
    stop_requested: bool,
    workers_remaining: usize,
    codec_info_open: bool,
}
impl Default for App {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            output_dir: String::new(),
            output_format: "MP3".into(),
            quality: default_quality("MP3").into(),
            aac_profile: audio::AAC_FDK_PROFILES[0].into(),
            aac_mode: audio::AAC_FDK_MODES[0].into(),
            celt_container: CELT_CONTAINERS[0].into(),
            celt_channels: CELT_CHANNELS[0].into(),
            celt_frame: CELT_FRAME_SIZES[3].into(),
            celt_vbr: CELT_BITRATE_MODES[0].into(),
            settings: CodecOptions::default(),
            recursive: true,
            preserve_structure: true,
            delete_source: false,
            is_converting: false,
            notice: "Ready to convert your audio".into(),
            progress: 0.0,
            screenshot: None,
            frames: 0,
            rx: None,
            cancel: None,
            queue: None,
            stop_requested: false,
            workers_remaining: 0,
            codec_info_open: false,
        }
    }
}
impl App {
    fn add_paths(&mut self, paths: Vec<PathBuf>) {
        for path in paths {
            let mut files = Vec::new();
            // When the user adds a folder, its own contents become the root of
            // the reconstructed tree. A file added on its own has no subfolder.
            let root = if path.is_dir() {
                Some(path.clone())
            } else {
                path.parent().map(Path::to_path_buf)
            };
            if path.is_dir() {
                if self.recursive {
                    for e in walkdir::WalkDir::new(&path)
                        .into_iter()
                        .filter_map(Result::ok)
                        .filter(|e| e.file_type().is_file())
                    {
                        if supported(e.path()) {
                            files.push(e.path().to_path_buf());
                        }
                    }
                } else if let Ok(rd) = std::fs::read_dir(&path) {
                    for e in rd.flatten() {
                        let p = e.path();
                        if p.is_file() && supported(&p) {
                            files.push(p);
                        }
                    }
                }
            } else if supported(&path) {
                files.push(path);
            }
            for f in files {
                let name = f
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                let relative_dir = root
                    .as_deref()
                    .and_then(|root| f.strip_prefix(root).ok())
                    .and_then(Path::parent)
                    .filter(|parent| !parent.as_os_str().is_empty())
                    .map(Path::to_path_buf);
                if !self.items.iter().any(|i| i.path == f) {
                    let index = self.items.len();
                    let item = AudioItem {
                        path: f,
                        relative_dir,
                        name,
                        format: self.output_format.clone(),
                        quality: self.quality.clone(),
                        status: "Queued".into(),
                        progress: 0.0,
                        progress_indeterminate: false,
                        stage: String::new(),
                        custom: false,
                        bitrate: default_bitrate_with_options(
                            &self.output_format,
                            &self.settings.tems_mp3,
                        )
                        .to_string(),
                        aac_profile: self.aac_profile.clone(),
                        aac_mode: self.aac_mode.clone(),
                        celt_container: self.celt_container.clone(),
                        celt_channels: self.celt_channels.clone(),
                        celt_frame: self.celt_frame.clone(),
                        celt_vbr: self.celt_vbr.clone(),
                        settings: self.settings.clone(),
                    };
                    if self.is_converting && !self.stop_requested {
                        if let Some(queue) = &self.queue {
                            queue.push(ConversionTask {
                                index,
                                item: item.clone(),
                                output_dir: self.output_dir.clone(),
                                preserve_structure: self.preserve_structure,
                                delete_source: self.delete_source,
                            });
                        }
                    }
                    self.items.push(item);
                }
            }
        }
        self.notice = format!(
            "{} audio file{} in the queue",
            self.items.len(),
            if self.items.len() == 1 { "" } else { "s" }
        );
    }
    fn convert(&mut self) {
        if self.items.is_empty() {
            self.notice = "Add some audio files to get started".into();
            return;
        }
        let (tx, rx) = mpsc::channel();
        let tasks: VecDeque<_> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.status != "Complete")
            .map(|(idx, item)| ConversionTask {
                index: idx,
                item: item.clone(),
                output_dir: self.output_dir.clone(),
                preserve_structure: self.preserve_structure,
                delete_source: self.delete_source,
            })
            .collect();
        if tasks.is_empty() {
            self.notice = "All files have already been processed".into();
            return;
        }
        // The VQF encoder already parallelises its codebook search with Rayon,
        // so only run one VQF file at a time to avoid oversubscribing the CPU.
        let max_workers = if tasks.iter().any(|task| task.item.format == "VQF") {
            1
        } else {
            usize::MAX
        };
        let task_count = tasks.len();
        let queue = Arc::new(WorkQueue::new(tasks));
        let cancel = Arc::new(AtomicBool::new(false));
        let vqf_lock = Arc::new(Mutex::new(()));
        let worker_count = thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(1)
            .min(task_count)
            .min(max_workers);

        self.stop_requested = false;
        self.workers_remaining = worker_count;
        for _ in 0..worker_count {
            let queue = Arc::clone(&queue);
            let tx = tx.clone();
            let cancel = Arc::clone(&cancel);
            let vqf_lock = Arc::clone(&vqf_lock);
            thread::spawn(move || {
                while let Some(task) = queue.pop(&cancel) {
                    let idx = task.index;
                    let item = task.item;
                    let _ = tx.send((idx, ConversionUpdate::Started));
                    let item_quality = if item.format == "AAC FDK" {
                        aac_fdk_item_quality(&item)
                    } else if supports_bitrate(&item.format) && item.custom {
                        format!("Custom · {} kbps", item.bitrate)
                    } else {
                        item.quality.clone()
                    };
                    let relative_dir = if task.preserve_structure {
                        item.relative_dir.as_deref()
                    } else {
                        None
                    };
                    let _vqf_guard = if item.format == "VQF" {
                        Some(vqf_lock.lock().unwrap())
                    } else {
                        None
                    };
                    let result = convert_audio(
                        idx,
                        &item,
                        &task.output_dir,
                        relative_dir,
                        &item.format,
                        &item_quality,
                        &tx,
                    )
                    .and_then(|()| {
                        if task.delete_source {
                            std::fs::remove_file(&item.path).map_err(|error| {
                                format!("Conversion succeeded, but source deletion failed: {error}")
                            })?;
                        }
                        Ok(())
                    });
                    let _ = tx.send((idx, ConversionUpdate::Finished(result)));
                }
                let _ = tx.send((usize::MAX, ConversionUpdate::WorkerStopped));
            });
        }
        drop(tx);
        self.rx = Some(rx);
        self.cancel = Some(cancel);
        self.queue = Some(queue);
        self.is_converting = true;
        self.notice = if max_workers == 1 {
            "Encoding VQF one file at a time (the encoder uses multiple cores)…".into()
        } else {
            format!("Converting files on {worker_count} threads…")
        };
        for item in &mut self.items {
            if item.status != "Complete" {
                item.status = "Queued".into();
                item.progress = 0.0;
                item.progress_indeterminate = false;
                item.stage.clear();
            }
        }
    }
    fn stop(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::Relaxed);
        }
        if let Some(queue) = &self.queue {
            queue.close();
        }
        self.stop_requested = true;
        self.notice = "Stopping encodings…".into();
    }
    fn tick(&mut self) {
        if !self.is_converting {
            return;
        }
        self.tick_updates();
        let mut done = 0usize;
        for it in &self.items {
            if it.status == "Complete" || it.status.starts_with("Failed:") {
                done += 1;
            }
        }
        self.progress = done as f32 / self.items.len().max(1) as f32;
        if done == self.items.len() && !self.stop_requested {
            if let Some(queue) = &self.queue {
                queue.close();
            }
            self.is_converting = false;
            self.cancel = None;
            self.queue = None;
            self.workers_remaining = 0;
            self.rx = None;
            self.notice = if self.items.iter().any(|i| i.status.starts_with("Failed:")) {
                "Some files could not be converted".into()
            } else {
                "Conversion complete".into()
            };
        }
    }
    fn tick_updates(&mut self) {
        if let Some(rx) = &self.rx {
            while let Ok((i, update)) = rx.try_recv() {
                if i == usize::MAX {
                    self.workers_remaining = self.workers_remaining.saturating_sub(1);
                    continue;
                }
                if let Some(item) = self.items.get_mut(i) {
                    match update {
                        ConversionUpdate::Started => {
                            item.status = "Converting".into();
                            item.progress = 0.0;
                            item.progress_indeterminate = true;
                            item.stage = "Starting".into();
                        }
                        ConversionUpdate::Progress { stage, fraction } => {
                            item.stage = stage;
                            item.progress_indeterminate = fraction.is_none();
                            if let Some(fraction) = fraction {
                                item.progress = fraction.clamp(0.0, 1.0);
                            } else {
                                item.progress = 0.0;
                            }
                        }
                        ConversionUpdate::Finished(Ok(())) => {
                            item.status = "Complete".into();
                            item.progress = 1.0;
                            item.progress_indeterminate = false;
                            item.stage.clear();
                        }
                        ConversionUpdate::Finished(Err(e)) => {
                            item.status = format!("Failed: {}", e);
                            item.progress = 1.0;
                            item.progress_indeterminate = false;
                            item.stage.clear();
                        }
                        ConversionUpdate::WorkerStopped => unreachable!(),
                    }
                }
            }
        }
        if self.stop_requested && self.workers_remaining == 0 {
            self.is_converting = false;
            for item in &mut self.items {
                if item.status == "Converting" || item.status == "Queued" {
                    item.status = "Paused".into();
                    item.progress = 0.0;
                    item.progress_indeterminate = false;
                    item.stage.clear();
                }
            }
            self.rx = None;
            self.cancel = None;
            self.queue = None;
            self.stop_requested = false;
            self.notice = "Encoding stopped. Press Start to resume remaining files.".into();
        }
    }
}
fn convert_audio(
    index: usize,
    item: &AudioItem,
    output_dir: &str,
    relative_dir: Option<&Path>,
    fmt: &str,
    quality: &str,
    tx: &mpsc::Sender<(usize, ConversionUpdate)>,
) -> Result<(), String> {
    let celt = celt_settings(item);
    audio::convert_audio(
        &item.path,
        output_dir,
        relative_dir,
        fmt,
        quality,
        &celt,
        &item.settings,
        &mut |stage, fraction| {
            let _ = tx.send((
                index,
                ConversionUpdate::Progress {
                    stage: stage.to_string(),
                    fraction,
                },
            ));
        },
    )
}

fn celt_settings(item: &AudioItem) -> crate::codec_support::CeltSettings {
    use crate::codec_support::{CeltContainer, CeltSettings};

    CeltSettings {
        container: if item.celt_container.starts_with("Raw") {
            CeltContainer::Raw
        } else {
            CeltContainer::Ogg
        },
        channels: if item.celt_channels == "Mono" { 1 } else { 2 },
        frame_size: match item.celt_frame.as_str() {
            "2.5 ms" => 120,
            "5 ms" => 240,
            "10 ms" => 480,
            _ => 960,
        },
        vbr: item.celt_vbr == "VBR",
    }
}

fn codec_settings_summary(item: &AudioItem) -> Option<String> {
    match item.format.as_str() {
        "CELT" => Some(format!(
            "{} · {} · {} · {}",
            item.celt_container, item.celt_channels, item.celt_frame, item.celt_vbr
        )),
        "OPUS" => Some(format!(
            "{} · {} · {} ms · complexity {}",
            item.settings.opus.application.label(),
            if item.settings.opus.cbr { "CBR" } else { "VBR" },
            item.settings.opus.frame_ms,
            item.settings.opus.complexity
        )),
        "OAC" => Some(format!(
            "{} · {} · {} ms · complexity {}{}",
            item.settings.oac.application.label(),
            if item.settings.oac.cbr { "CBR" } else { "VBR" },
            item.settings.oac.frame_ms,
            item.settings.oac.complexity,
            if item.settings.oac.ambisonics {
                " · ambisonics"
            } else {
                ""
            }
        )),
        "OGG Vorbis" => Some(match item.settings.vorbis.mode {
            VorbisMode::Vbr => format!("VBR · {}", item.quality),
            mode => format!(
                "{} · {} kbps",
                mode.label(),
                item.settings.vorbis.target_kbps
            ),
        }),
        "FLAC" => Some(item.settings.flac.bit_depth.label().to_string()),
        "FLAC (rivet-lossless)" => Some(format!(
            "{} · {} · {} threads",
            item.settings.rivet_flac.bit_depth.label(),
            item.settings.rivet_flac.level.label(),
            if item.settings.rivet_flac.threads == 0 {
                "Auto".to_string()
            } else {
                item.settings.rivet_flac.threads.to_string()
            }
        )),
        "ALAC (rivet-lossless)" => Some(format!(
            "{} · {} threads",
            item.settings.alac.bit_depth.label(),
            if item.settings.alac.threads == 0 {
                "Auto".to_string()
            } else {
                item.settings.alac.threads.to_string()
            }
        )),
        "VQF" => Some(if item.settings.vqf == VqfOptions::default() {
            "Stock tuning".into()
        } else {
            "Custom tuning".into()
        }),
        "BONK" => {
            let options = &item.settings.bonk;
            let packet = options.samples_per_packet.map_or_else(
                || "auto packets".to_string(),
                |packet| format!("{packet} samples/packet"),
            );
            let stereo = if options.mid_side {
                "middle/side"
            } else {
                "left/right"
            };
            if item.quality == "Lossless" {
                Some(format!(
                    "Lossless · {} taps · {} · {}",
                    options.predictor_taps, stereo, packet
                ))
            } else {
                Some(format!(
                    "Lossy · q {:.2} · {}:1 down-sampling · {} taps · {} · {}",
                    options.quality, options.down_sampling, options.predictor_taps, stereo, packet
                ))
            }
        }
        "TAA" => {
            let options = &item.settings.taa;
            let mut parts = vec![
                item.quality.clone(),
                if options.block_switching {
                    "transient detection".to_string()
                } else {
                    "long blocks only".to_string()
                },
                if options.stereo_ms {
                    "M/S trial".to_string()
                } else {
                    "L/R only".to_string()
                },
            ];
            if options.pns {
                parts.push("PNS".into());
            }
            if !options.intensity_stereo {
                parts.push("no intensity stereo".into());
            }
            if !options.per_band {
                parts.push("no per-band".into());
            }
            if !options.tns {
                parts.push("no TNS".into());
            }
            if options.pvq {
                parts.push("PVQ-lite".into());
            }
            if options.reservoir {
                parts.push("bit reservoir".into());
            }
            if options.lightweight {
                parts.push("profile 3 lightweight".into());
            }
            if options.parametric_stereo {
                parts.push("profile 4 parametric stereo".into());
            }
            if options.sbr {
                parts.push("profile 5 SBR".into());
            }
            if let Some(tilt) = options.spectral_tilt {
                parts.push(format!("tilt {tilt}"));
            }
            if options.shape_smoothing != TaaShapeSmoothing::Auto {
                parts.push(format!("smoothing {}", options.shape_smoothing.label()));
            }
            Some(parts.join(" · "))
        }
        "OptimFROG" => {
            let options = &item.settings.optimfrog;
            let parts = [
                options.preset.name().to_string(),
                options.sample_format.label().to_string(),
                format!("interval {}", options.report_interval.max(1)),
                format!("encoder ID 0x{:04X}", options.encoder_id),
                format!("min decoder +{}", options.min_decoder_version_offset),
            ];
            Some(parts.join(" · "))
        }
        "MP3 (TeMS)" => {
            let options = &item.settings.tems_mp3;
            let bitrate = if item.custom {
                format!("Custom · {} kbps", item.bitrate)
            } else {
                item.quality.clone()
            };
            let mut parts = vec![
                options.format.label().to_string(),
                bitrate,
                options.stereo_mode.label().to_string(),
                format!("quality {}", options.quality.label()),
            ];
            if options.enable_info_frame {
                parts.push("Info/Xing frame".into());
            }
            if options.format == TemsMp3Format::Mp3Pro {
                parts.push(if options.mp3pro_header_every_frame {
                    "SBR header every frame".into()
                } else {
                    "SBR header once".into()
                });
                parts.push(format!(
                    "SBR CRC {}",
                    if options.mp3pro_crc_enabled {
                        "on"
                    } else {
                        "off"
                    }
                ));
                parts.push(if options.auto_adjust_bitrate {
                    "auto bitrate".into()
                } else {
                    "fixed bitrate".into()
                });
            }
            Some(parts.join(" · "))
        }
        "AAC FDK" => {
            let options = &item.settings.aac_fdk;
            let mut parts = Vec::new();
            if options.afterburner != OptionalBool::Default {
                parts.push(format!("afterburner {}", options.afterburner.label()));
            }
            if options.transport != AacTransport::Auto {
                parts.push(options.transport.label().to_string());
            }
            if let Some(khz) = options.bandwidth_khz {
                parts.push(format!("{khz} kHz BW"));
            }
            if options.protection != OptionalBool::Default {
                parts.push(format!("CRC {}", options.protection.label()));
            }
            if let Some(kbps) = options.peak_bitrate_kbps {
                parts.push(format!("peak {kbps} kbps"));
            }
            (!parts.is_empty()).then(|| parts.join(" · "))
        }
        _ => None,
    }
}

fn aac_fdk_item_quality(item: &AudioItem) -> String {
    let bitrate_quality = if item.custom {
        format!("Custom · {} kbps", item.bitrate)
    } else {
        item.quality.clone()
    };
    audio::aac_fdk_quality(&item.aac_profile, &item.aac_mode, &bitrate_quality)
}

/// VBR modes choose their own bitrate, so the custom-bitrate control only
/// applies to AAC FDK's constant-bitrate mode.
fn supports_custom_bitrate(item: &AudioItem) -> bool {
    supports_bitrate(&item.format) && !(item.format == "AAC FDK" && item.aac_mode != "CBR")
}

fn quality_options(format: &str, tems_mp3: &TemsMp3Options) -> &'static [&'static str] {
    match format {
        "MP3" => &[
            "Low · 128 kbps",
            "Standard · 192 kbps",
            "High · 256 kbps",
            "Maximum · 320 kbps",
        ],
        "MP3 (TeMS)" if tems_mp3.format == TemsMp3Format::Mp3Pro => &[
            "Low · 32 kbps",
            "Standard · 64 kbps",
            "High · 96 kbps",
            "Maximum · 128 kbps",
            "Extreme · 160 kbps",
        ],
        "MP3 (TeMS)" => &[
            "Low · 128 kbps",
            "Standard · 192 kbps",
            "High · 256 kbps",
            "Maximum · 320 kbps",
        ],
        "AAC" => &[
            "Low · 96 kbps",
            "Standard · 128 kbps",
            "High · 192 kbps",
            "Maximum · 256 kbps",
        ],
        "AAC FDK" => &[
            "Low · 96 kbps",
            "Standard · 128 kbps",
            "High · 192 kbps",
            "Maximum · 256 kbps",
            "Extreme · 320 kbps",
        ],
        "M4A" => &["Encoder default"],
        "OAC" => &[
            "Low · 64 kbps",
            "Standard · 96 kbps",
            "High · 128 kbps",
            "Maximum · 192 kbps",
            "Very high · 256 kbps",
            "Extreme · 384 kbps",
            "Insane · 510 kbps",
        ],
        "OPUS" => &[
            "Low · 64 kbps",
            "Standard · 96 kbps",
            "High · 128 kbps",
            "Maximum · 192 kbps",
            "Very high · 256 kbps",
            "Extreme · 384 kbps",
            "Insane · 510 kbps",
        ],
        "OGG Vorbis" => &[
            "Q0", "Q1", "Q2", "Q3", "Q4", "Q5", "Q6", "Q7", "Q8", "Q9", "Q10",
        ],
        "FLAC" => &[
            "Level 0 · Fastest",
            "Level 1 · Fast",
            "Level 2",
            "Level 3",
            "Level 4",
            "Level 5 · Balanced",
            "Level 6",
            "Level 7",
            "Level 8 · Best",
        ],
        "VQF" => &[
            "Voice · 8 kHz · 8 kbps/ch",
            "Voice · 11.025 kHz · 8 kbps/ch",
            "Voice · 11.025 kHz · 10 kbps/ch",
            "Voice · 16 kHz · 16 kbps/ch",
            "Standard · 22.05 kHz · 20 kbps/ch",
            "Standard · 22.05 kHz · 24 kbps/ch",
            "Standard · 22.05 kHz · 32 kbps/ch",
            "High · 44.1 kHz · 40 kbps/ch",
            "Maximum · 44.1 kHz · 48 kbps/ch",
            "Extended · 44.1 kHz · 64 kbps/ch (128 kbps stereo)",
            "Extended · 44.1 kHz · 80 kbps/ch (160 kbps stereo)",
        ],
        "BONK" => &["Lossless", "Lossy"],
        "AC-3" | "E-AC-3" => &[
            "Low · 192 kbps",
            "Standard · 256 kbps",
            "High · 384 kbps",
            "Maximum · 640 kbps",
        ],
        "DTS" => &["Low · 768 kbps", "Standard · 1024 kbps", "High · 1536 kbps"],
        "MP1" => &[
            "Low · 128 kbps",
            "Standard · 192 kbps",
            "High · 256 kbps",
            "Maximum · 448 kbps",
        ],
        "MP2" => &[
            "Low · 128 kbps",
            "Standard · 192 kbps",
            "High · 256 kbps",
            "Maximum · 384 kbps",
        ],
        "Speex" => &[
            "Narrowband · 8 kbps",
            "Standard · 16 kbps",
            "High · 24 kbps",
            "Maximum · 42 kbps",
        ],
        "CELT" => &[
            "Low · 32 kbps",
            "Voice · 48 kbps",
            "Standard · 64 kbps",
            "High · 96 kbps",
            "Very high · 128 kbps",
            "Maximum · 192 kbps",
            "Extreme · 256 kbps",
        ],
        "TAA" => &[
            "Low · 64 kbps",
            "Medium · 96 kbps",
            "Standard · 128 kbps",
            "High · 192 kbps",
            "Very high · 256 kbps",
            "Maximum · 384 kbps",
        ],
        "TTA" | "Shorten" | "OptimFROG" => &["Lossless"],
        "Cook" => &["Low · 32 kbps", "Standard · 64 kbps", "High · 96 kbps"],
        "MS ADPCM" | "IMA ADPCM" | "FLV ADPCM" => &["4-bit ADPCM"],
        "Bink Audio" => &["Low · 96 kbps", "Standard · 128 kbps", "High · 160 kbps"],
        "G.711 µ-law" | "G.711 A-law" | "G.722" => &["8/16 kHz · mono"],
        "G.723.1" => &["6.3 kbps · mono"],
        "G.728" => &["16 kbps · mono"],
        "G.729" => &["8 kbps · mono"],
        "GSM" => &["13 kbps · mono"],
        "iLBC" => &["15.2 kbps · mono"],
        _ => &["Lossless"],
    }
}

/// Human-readable label for the format dropdown. VQF encoding is still
/// experimental, so surface that in the UI without changing the format key.
fn format_label(format: &str) -> &str {
    if format == "VQF" {
        "VQF (alpha)"
    } else {
        format
    }
}

fn default_quality(format: &str) -> &'static str {
    match format {
        "MP3" => "High · 256 kbps",
        "MP3 (TeMS)" => "High · 256 kbps",
        "AAC" => "High · 192 kbps",
        "AAC FDK" => "High · 192 kbps",
        "M4A" => "Encoder default",
        "OAC" => "High · 128 kbps",
        "OPUS" => "High · 128 kbps",
        "OGG Vorbis" => "Q6",
        "FLAC" => "Level 5 · Balanced",
        "ALAC (rivet-lossless)" => "Lossless",
        "VQF" => "High · 44.1 kHz · 40 kbps/ch",
        "BONK" => "Lossy",
        "AC-3" => "High · 384 kbps",
        "E-AC-3" => "High · 384 kbps",
        "DTS" => "High · 1536 kbps",
        "MP1" => "Standard · 192 kbps",
        "MP2" => "Standard · 192 kbps",
        "Speex" => "Standard · 16 kbps",
        "CELT" => "Very high · 128 kbps",
        "TAA" => "Standard · 128 kbps",
        "OptimFROG" => "Lossless",
        "Cook" => "Standard · 64 kbps",
        "MS ADPCM" | "IMA ADPCM" | "FLV ADPCM" => "4-bit ADPCM",
        "Bink Audio" => "Standard · 128 kbps",
        "G.711 µ-law" | "G.711 A-law" | "G.722" => "8/16 kHz · mono",
        "G.723.1" => "6.3 kbps · mono",
        "G.728" => "16 kbps · mono",
        "G.729" => "8 kbps · mono",
        "GSM" => "13 kbps · mono",
        "iLBC" => "15.2 kbps · mono",
        _ => "Lossless",
    }
}

/// Default quality label taking the TeMS MP3 sub-format into account.
fn default_quality_with_options(format: &str, options: &TemsMp3Options) -> &'static str {
    if format == "MP3 (TeMS)" && options.format == TemsMp3Format::Mp3Pro {
        "High · 96 kbps"
    } else {
        default_quality(format)
    }
}

fn supports_bitrate(format: &str) -> bool {
    matches!(
        format,
        "MP3"
            | "MP3 (TeMS)"
            | "AAC"
            | "AAC FDK"
            | "OPUS"
            | "OAC"
            | "AC-3"
            | "E-AC-3"
            | "DTS"
            | "MP1"
            | "MP2"
            | "Speex"
            | "CELT"
    )
}

fn default_bitrate(format: &str) -> u32 {
    match format {
        "AAC" => 192,
        "AAC FDK" => 192,
        "M4A" => 192,
        "MP3 (TeMS)" => 256,
        "OAC" | "OPUS" => 128,
        "OGG Vorbis" => 192,
        "AC-3" | "E-AC-3" => 384,
        "DTS" => 1_536,
        "MP1" | "MP2" => 192,
        "Speex" => 16,
        "CELT" => 128,
        "TAA" => 128,
        "Cook" => 64,
        "MS ADPCM" | "IMA ADPCM" | "FLV ADPCM" => 0,
        "Bink Audio" => 128,
        _ => 256,
    }
}

/// Default custom-bitrate seed taking the TeMS MP3 sub-format into account.
fn default_bitrate_with_options(format: &str, options: &TemsMp3Options) -> u32 {
    if format == "MP3 (TeMS)" && options.format == TemsMp3Format::Mp3Pro {
        96
    } else {
        default_bitrate(format)
    }
}

fn supported(p: &Path) -> bool {
    p.extension()
        .and_then(|s| s.to_str())
        .map(|s| {
            matches!(
                s.to_ascii_lowercase().as_str(),
                "mp3"
                    | "flac"
                    | "aac"
                    | "m4a"
                    | "opus"
                    | "ogg"
                    | "wav"
                    | "vqf"
                    | "bonk"
                    | "oac"
                    | "aiff"
                    | "aif"
                    | "aifc"
                    | "wv"
                    | "ape"
                    | "mpc"
                    | "mp4"
                    | "mkv"
                    | "webm"
                    | "caf"
                    | "aiff-c"
                    | "oga"
                    | "mpga"
                    | "spx"
                    | "ac3"
                    | "eac3"
                    | "ac4"
                    | "dts"
                    | "dtshd"
                    | "mp1"
                    | "mp2"
                    | "latm"
                    | "loas"
                    | "wma"
                    | "asf"
                    | "ra"
                    | "rm"
                    | "rmvb"
                    | "avi"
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
                    | "tta"
                    | "taa"
                    | "ofr"
                    | "ofs"
                    | "shn"
                    | "gsm"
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
                    | "ilbc"
                    | "celt"
                    | "mid"
                    | "midi"
                    | "dsf"
                    | "dff"
            )
        })
        .unwrap_or(false)
}
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let shot = args
        .windows(2)
        .find(|w| w[0] == "--screenshot")
        .map(|w| w[1].clone());
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1180.0, 800.0])
        .with_min_inner_size([900.0, 650.0])
        .with_title("TeMS Audio Converter");
    if shot.is_some() {
        viewport = viewport.with_active(false);
        #[cfg(target_os = "windows")]
        {
            viewport = viewport.with_window_level(egui::WindowLevel::AlwaysOnBottom);
        }
    }
    let state = Arc::new(Mutex::new(App {
        screenshot: shot,
        ..Default::default()
    }));
    let app_state = state.clone();
    let options = eframe::NativeOptions {
        viewport,
        centered: true,
        event_loop_builder: Some(Box::new(|b| {
            #[cfg(target_os = "macos")]
            b.with_activate_ignoring_other_apps(false);
            #[cfg(not(target_os = "macos"))]
            let _ = b;
        })),
        ..Default::default()
    };
    let _ = eframe::run_native(
        "TeMS Audio Converter",
        options,
        Box::new(move |_cc| Ok(Box::new(ConverterUi { state: app_state }))),
    );
}
struct ConverterUi {
    state: Arc<Mutex<App>>,
}
impl eframe::App for ConverterUi {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let mut s = self.state.lock().unwrap();
        ctx.set_visuals(egui::Visuals::light());
        style(ctx);
        if s.is_converting {
            s.tick();
            ctx.request_repaint_after(Duration::from_millis(40));
        }
        if s.screenshot.is_some() {
            s.frames = s.frames.saturating_add(1);
            if s.frames == 120 {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
            }
            if let Some(img) = ctx.input(|i| {
                i.raw.events.iter().find_map(|e| {
                    if let egui::Event::Screenshot { image, .. } = e {
                        Some(image.clone())
                    } else {
                        None
                    }
                })
            }) {
                let path = s.screenshot.clone().unwrap();
                let mut rgba = Vec::with_capacity(img.pixels.len() * 4);
                for px in &img.pixels {
                    rgba.extend_from_slice(&[px.r(), px.g(), px.b(), px.a()]);
                }
                if let Some(parent) = Path::new(&path).parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = image::save_buffer(
                    path,
                    &rgba,
                    img.size[0] as u32,
                    img.size[1] as u32,
                    image::ColorType::Rgba8,
                );
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        egui::TopBottomPanel::top("top")
            .frame(egui::Frame::NONE.fill(Color32::WHITE))
            .show(ctx, |ui| {
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.add_space(22.0);
                    ui.label(RichText::new("♫").size(27.0).color(BLUE).strong());
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("TeMS Audio Converter")
                                .size(17.0)
                                .strong()
                                .color(NAVY),
                        );
                        ui.label(
                            RichText::new("Simple, powerful audio conversion")
                                .size(12.0)
                                .color(MUTED),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(24.0);
                        ui.label(
                            RichText::new("VERSION 1.0  ·  2026")
                                .size(11.0)
                                .color(MUTED),
                        );
                        if ui.small_button("Codecs info").clicked() {
                            s.codec_info_open = true;
                        }
                    });
                });
                ui.add_space(12.0);
                ui.separator();
            });
        egui::TopBottomPanel::bottom("footer")
            .frame(egui::Frame::NONE.fill(Color32::WHITE))
            .show(ctx, |ui| {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.label(
                        RichText::new("TeMS Audio Converter")
                            .color(MUTED)
                            .size(11.0),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(24.0);
                        ui.label(
                            RichText::new("Made by Philippe TEMESI  ·  2026")
                                .color(MUTED)
                                .size(11.0),
                        );
                    });
                });
                ui.add_space(8.0);
            });
        egui::TopBottomPanel::bottom("actions")
            .frame(egui::Frame::NONE.fill(BG))
            .show(ctx, |ui| {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.checkbox(
                        &mut s.delete_source,
                        "Delete source files after successful conversion",
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(24.0);
                        let btn = egui::Button::new(
                            RichText::new(if s.is_converting {
                                "■  Stop"
                            } else {
                                "▶  Start"
                            })
                            .color(Color32::WHITE)
                            .strong(),
                        )
                        .fill(if s.is_converting {
                            Color32::from_rgb(190, 63, 70)
                        } else {
                            BLUE
                        })
                        .corner_radius(7.0)
                        .min_size(Vec2::new(145.0, 38.0));
                        if ui.add(btn).clicked() {
                            if s.is_converting {
                                s.stop();
                            } else {
                                s.convert();
                            }
                        }
                        if s.is_converting {
                            ui.scope(|ui| {
                                ui.visuals_mut().extreme_bg_color = Color32::BLACK;
                                ui.visuals_mut().override_text_color = Some(Color32::YELLOW);
                                ui.add(
                                    egui::ProgressBar::new(s.progress)
                                        .desired_width(160.0)
                                        .fill(BLUE)
                                        .show_percentage(),
                                );
                            });
                        }
                    });
                });
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.label(RichText::new(&s.notice).size(12.0).color(MUTED));
                });
                ui.add_space(8.0);
            });
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(BG))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                ui.add_space(22.0);
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("Your audio, your way.")
                                .size(25.0)
                                .strong()
                                .color(NAVY),
                        );
                        ui.label(
                            RichText::new(
                                "Add files or folders, choose a format, and let the magic happen.",
                            )
                            .size(13.0)
                            .color(MUTED),
                        );
                    });
                });
                ui.add_space(20.0);
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width() - 48.0);
                        drop_card(ui, "ADD AUDIO", |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("＋").size(25.0).color(BLUE).strong());
                                ui.vertical(|ui| {
                                    ui.label(
                                        RichText::new("Bring in your audio")
                                            .strong()
                                            .size(16.0)
                                            .color(TEXT),
                                    );
                                    ui.label(
                                        RichText::new(
                                                          "MP3 · MP3 (TeMS) · FLAC · FLAC (rivet-lossless) · ALAC (rivet-lossless) · AAC · AAC FDK · M4A · OGG · OPUS · OAC · WAV · AIFF · AC-3 · DTS · WMA · TTA · TAA · GSM and more",

                                        )
                                        .size(12.0)
                                        .color(MUTED),
                                    );
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.button("Add files").clicked() {
                                            if let Some(fs) = rfd::FileDialog::new()
                                                .add_filter(
                                                    "Audio files",
                                                    &[
                                                         "mp3", "flac", "aac", "m4a", "opus", "oac", "ogg",

                                                        "wav", "vqf", "aiff", "aif", "aifc", "caf", "wv",
                                                        "ape", "mpc", "oga", "mpga", "webm", "aiff-c",
                                                        "ac3", "eac3", "ac4", "dts", "dtshd", "mp1",
                                                        "mp2", "latm", "loas", "wma", "asf", "ra", "rm", "rmvb", "tta",
                                                        "taa", "ofr", "ofs",
                                                        "shn", "gsm", "g711", "pcmu", "pcma", "ulaw",
                                                        "alaw", "g722", "g723", "g7231", "g728", "g729",
                                                        "ilbc", "celt", "mid", "midi",
                                                        "dsf", "dff",
                                                    ],
                                                )
                                                .pick_files()
                                            {
                                                s.add_paths(fs);
                                            }
                                        }
                                        if ui.button("Add folder").clicked() {
                                            if let Some(f) = rfd::FileDialog::new().pick_folder() {
                                                s.add_paths(vec![f]);
                                            }
                                        }
                                    },
                                );
                            });
                            ui.horizontal(|ui| {
                                ui.add_space(42.0);
                                ui.checkbox(&mut s.recursive, "Include subfolders");
                                ui.label(
                                    RichText::new("· Folders are scanned recursively")
                                        .color(MUTED)
                                        .size(11.0),
                                );
                            });
                        });
                    });
                });
                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width() - 48.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("CONVERSION SETTINGS")
                                    .size(11.0)
                                    .strong()
                                    .color(MUTED),
                            );
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new(
                                                    "Defaults for newly added files · existing files keep their settings",

                                )
                                .size(11.0)
                                .color(MUTED),
                            );
                        });
                        ui.add_space(8.0);
                        drop_card(ui, "settings", |ui| {
                            ui.horizontal(|ui| {
                                setting(ui, "NEW FILE FORMAT", |ui| {
                                    egui::ComboBox::from_id_salt("format")
                                        .selected_text(format_label(&s.output_format))
                                        .width(150.0)
                                        .show_ui(ui, |ui| {
                                            for f in [
                                                "MP3",
                                                "MP3 (TeMS)",
                                                "FLAC",
                                                "FLAC (rivet-lossless)",
                                                "ALAC (rivet-lossless)",
                                                "AAC",
                                                "AAC FDK",
                                                "M4A",
                                                "OGG Vorbis",
                                                "OPUS",
                                                "WAV",
                                                "AIFF",
                                                "Cook",
                                                "MS ADPCM",
                                                "IMA ADPCM",
                                                "FLV ADPCM",
                                                "Bink Audio",
                                                "OAC",
                                                "VQF",
                                                "BONK",
                                                "AC-3",
                                                "E-AC-3",
                                                "DTS",
                                                "MP1",
                                                "MP2",
                                                "Speex",
                                                "GSM",
                                                "G.711 µ-law",
                                                "G.711 A-law",
                                                "G.722",
                                                "G.723.1",
                                                "G.728",
                                                "G.729",
                                                "iLBC",
                                                "CELT",
                                                "TAA",
                                                "OptimFROG",
                                                "TTA",
                                                "Shorten",
                                            ] {
                                                if ui
                                                    .selectable_value(
                                                        &mut s.output_format,
                                                        f.into(),
                                                        format_label(f),
                                                    )
                                                    .changed()
                                                {
                                                    s.quality = default_quality_with_options(
                                                        &s.output_format,
                                                        &s.settings.tems_mp3,
                                                    )
                                                    .into();
                                                }
                                            }
                                        });
                                });
                                ui.add_space(20.0);
                                setting(ui, "NEW FILE QUALITY", |ui| {
                                    if s.output_format == "AAC FDK" && s.aac_mode != "CBR" {
                                        ui.label(
                                            RichText::new("Set by VBR mode")
                                                .color(MUTED)
                                                .size(12.0),
                                        );
                                    } else {
                                        egui::ComboBox::from_id_salt("quality")
                                            .selected_text(&s.quality)
                                            .width(180.0)
                                            .show_ui(ui, |ui| {
                                                for &q in quality_options(
                                                    &s.output_format,
                                                    &s.settings.tems_mp3,
                                                ) {
                                                    ui.selectable_value(
                                                        &mut s.quality,
                                                        q.into(),
                                                        q,
                                                    );
                                                }
                                            });
                                    }
                                });
                                ui.add_space(20.0);
                                setting(ui, "OUTPUT FOLDER", |ui| {
                                    ui.horizontal(|ui| {
                                        let label = if s.output_dir.is_empty() {
                                            "Same as source"
                                        } else {
                                            &s.output_dir
                                        };
                                        ui.label(RichText::new(label).color(TEXT).size(12.0));
                                        if ui.small_button("Choose…").clicked() {
                                            if let Some(p) = rfd::FileDialog::new().pick_folder() {
                                                s.output_dir = p.display().to_string();
                                            }
                                        }
                                        if ui.small_button("Same as source").clicked() {
                                            s.output_dir.clear();
                                        }
                                    });
                                });
                            });
                            if s.output_format == "AAC FDK" {
                                ui.add_space(10.0);
                                ui.horizontal(|ui| {
                                    setting(ui, "AAC PROFILE", |ui| {
                                        egui::ComboBox::from_id_salt("aac_profile")
                                            .selected_text(&s.aac_profile)
                                            .width(170.0)
                                            .show_ui(ui, |ui| {
                                                for &profile in &audio::AAC_FDK_PROFILES {
                                                    ui.selectable_value(
                                                        &mut s.aac_profile,
                                                        profile.into(),
                                                        profile,
                                                    );
                                                }
                                            });
                                    });
                                    ui.add_space(20.0);
                                    setting(ui, "AAC BITRATE MODE", |ui| {
                                        egui::ComboBox::from_id_salt("aac_mode")
                                            .selected_text(&s.aac_mode)
                                            .width(170.0)
                                            .show_ui(ui, |ui| {
                                                for &mode in &audio::AAC_FDK_MODES {
                                                    ui.selectable_value(
                                                        &mut s.aac_mode,
                                                        mode.into(),
                                                        mode,
                                                    );
                                                }
                                            });
                                    });
                                });
                                egui::CollapsingHeader::new("AAC FDK advanced options")
                                    .default_open(false)
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            setting(ui, "AFTERBURNER", |ui| {
                                                let choices = OptionalBool::ALL
                                                    .map(|value| (value, value.label()));
                                                option_combo(
                                                    ui,
                                                    "aac_afterburner",
                                                    &mut s.settings.aac_fdk.afterburner,
                                                    &choices,
                                                    100.0,
                                                );
                                            });
                                            ui.add_space(20.0);
                                            setting(ui, "TRANSPORT", |ui| {
                                                let choices = AacTransport::ALL
                                                    .map(|value| (value, value.label()));
                                                option_combo(
                                                    ui,
                                                    "aac_transport",
                                                    &mut s.settings.aac_fdk.transport,
                                                    &choices,
                                                    100.0,
                                                );
                                            });
                                            ui.add_space(20.0);
                                            setting(ui, "CRC PROTECTION", |ui| {
                                                let choices = OptionalBool::ALL
                                                    .map(|value| (value, value.label()));
                                                option_combo(
                                                    ui,
                                                    "aac_protection",
                                                    &mut s.settings.aac_fdk.protection,
                                                    &choices,
                                                    100.0,
                                                );
                                            });
                                        });
                                        ui.horizontal(|ui| {
                                            setting(ui, "BANDWIDTH LIMIT", |ui| {
                                                optional_u32(
                                                    ui,
                                                    "Limit",
                                                    &mut s.settings.aac_fdk.bandwidth_khz,
                                                    4..=96,
                                                    " kHz",
                                                    20,
                                                );
                                            });
                                            ui.add_space(20.0);
                                            setting(ui, "VBR PEAK BITRATE", |ui| {
                                                optional_u32(
                                                    ui,
                                                    "Cap",
                                                    &mut s.settings.aac_fdk.peak_bitrate_kbps,
                                                    8..=512,
                                                    " kbps",
                                                    192,
                                                );
                                            });
                                        });
                                    });
                                ui.label(
                                    RichText::new(
                                        "Pure-Rust FDK encoder · CBR or five VBR modes · profiles: AAC-LC, HE-AAC, HE-AAC v2, AAC-LD, AAC-ELD and MPEG-2",
                                    )
                                    .size(11.0)
                                    .color(MUTED),
                                );
                            }
                            if matches!(s.output_format.as_str(), "MP3" | "MP3 (TeMS)") {
                                ui.checkbox(
                                    &mut s.settings.balrogg_mp3,
                                    "Balrogg compression",
                                );
                            }
                            if s.output_format == "MP3 (TeMS)" {
                                ui.add_space(10.0);
                                if tems_mp3_options_ui(ui, &mut s.settings.tems_mp3) {
                                    s.quality = default_quality_with_options(
                                        "MP3 (TeMS)",
                                        &s.settings.tems_mp3,
                                    )
                                    .into();
                                }
                            }
                            if s.output_format == "OPUS" {
                                ui.checkbox(
                                    &mut s.settings.balrogg_opus,
                                    "Balrogg compression",
                                );
                                ui.add_space(10.0);
                                ui.horizontal(|ui| {
                                    setting(ui, "OPUS APPLICATION", |ui| {
                                        let choices = OpusApplication::ALL
                                            .map(|value| (value, value.label()));
                                        option_combo(
                                            ui,
                                            "opus_application",
                                            &mut s.settings.opus.application,
                                            &choices,
                                            110.0,
                                        );
                                    });
                                    ui.add_space(20.0);
                                    setting(ui, "OPUS BITRATE MODE", |ui| {
                                        let choices = [(false, "VBR"), (true, "CBR")];
                                        option_combo(
                                            ui,
                                            "opus_cbr",
                                            &mut s.settings.opus.cbr,
                                            &choices,
                                            90.0,
                                        );
                                    });
                                    ui.add_space(20.0);
                                    setting(ui, "OPUS COMPLEXITY", |ui| {
                                        ui.add(
                                            egui::Slider::new(
                                                &mut s.settings.opus.complexity,
                                                0..=10,
                                            )
                                            .show_value(true),
                                        );
                                    });
                                    ui.add_space(20.0);
                                    setting(ui, "OPUS FRAME SIZE", |ui| {
                                        option_combo(
                                            ui,
                                            "opus_frame",
                                            &mut s.settings.opus.frame_ms,
                                            &OPUS_FRAME_MS,
                                            100.0,
                                        );
                                    });
                                });
                                egui::CollapsingHeader::new("Opus advanced options")
                                    .default_open(false)
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            setting(ui, "BANDWIDTH", |ui| {
                                                let choices = AudioBandwidth::ALL
                                                    .map(|value| (value, value.label()));
                                                option_combo(
                                                    ui,
                                                    "opus_bandwidth",
                                                    &mut s.settings.opus.bandwidth,
                                                    &choices,
                                                    170.0,
                                                );
                                            });
                                            ui.add_space(20.0);
                                            setting(ui, "SIGNAL HINT", |ui| {
                                                let choices = SignalChoice::ALL
                                                    .map(|value| (value, value.label()));
                                                option_combo(
                                                    ui,
                                                    "opus_signal",
                                                    &mut s.settings.opus.signal,
                                                    &choices,
                                                    100.0,
                                                );
                                            });
                                            ui.add_space(20.0);
                                            ui.checkbox(
                                                &mut s.settings.opus.fec,
                                                "In-band FEC",
                                            );
                                            ui.checkbox(
                                                &mut s.settings.opus.dtx,
                                                "DTX (silence)",
                                            );
                                        });
                                        ui.horizontal(|ui| {
                                            setting(ui, "PACKET LOSS", |ui| {
                                                ui.add(
                                                    egui::Slider::new(
                                                        &mut s.settings.opus.packet_loss,
                                                        0..=100,
                                                    )
                                                    .suffix(" %"),
                                                );
                                            });
                                        });
                                    });
                                ui.label(
                                    RichText::new(
                                        "Opus · application, CBR/VBR, complexity, 2.5–60 ms frames, bandwidth, FEC and DTX",
                                    )
                                    .size(11.0)
                                    .color(MUTED),
                                );
                            }
                            if s.output_format == "OAC" {
                                ui.add_space(10.0);
                                ui.horizontal(|ui| {
                                    setting(ui, "OAC APPLICATION", |ui| {
                                        let choices = OacApplication::ALL
                                            .map(|value| (value, value.label()));
                                        option_combo(
                                            ui,
                                            "oac_application",
                                            &mut s.settings.oac.application,
                                            &choices,
                                            110.0,
                                        );
                                    });
                                    ui.add_space(20.0);
                                    setting(ui, "OAC BITRATE MODE", |ui| {
                                        let choices = [(false, "VBR"), (true, "CBR")];
                                        option_combo(
                                            ui,
                                            "oac_cbr",
                                            &mut s.settings.oac.cbr,
                                            &choices,
                                            90.0,
                                        );
                                    });
                                    ui.add_space(20.0);
                                    setting(ui, "OAC COMPLEXITY", |ui| {
                                        ui.add(
                                            egui::Slider::new(
                                                &mut s.settings.oac.complexity,
                                                0..=10,
                                            )
                                            .show_value(true),
                                        );
                                    });
                                    ui.add_space(20.0);
                                    setting(ui, "OAC FRAME SIZE", |ui| {
                                        option_combo(
                                            ui,
                                            "oac_frame",
                                            &mut s.settings.oac.frame_ms,
                                            &OPUS_FRAME_MS,
                                            100.0,
                                        );
                                    });
                                });
                                egui::CollapsingHeader::new("OAC advanced options")
                                    .default_open(false)
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            setting(ui, "BANDWIDTH", |ui| {
                                                let choices = AudioBandwidth::ALL
                                                    .map(|value| (value, value.label()));
                                                option_combo(
                                                    ui,
                                                    "oac_bandwidth",
                                                    &mut s.settings.oac.bandwidth,
                                                    &choices,
                                                    170.0,
                                                );
                                            });
                                            ui.add_space(20.0);
                                            setting(ui, "MAX BANDWIDTH", |ui| {
                                                let choices = AudioBandwidth::ALL
                                                    .map(|value| (value, value.label()));
                                                option_combo(
                                                    ui,
                                                    "oac_max_bandwidth",
                                                    &mut s.settings.oac.max_bandwidth,
                                                    &choices,
                                                    170.0,
                                                );
                                            });
                                            ui.add_space(20.0);
                                            setting(ui, "SIGNAL HINT", |ui| {
                                                let choices = SignalChoice::ALL
                                                    .map(|value| (value, value.label()));
                                                option_combo(
                                                    ui,
                                                    "oac_signal",
                                                    &mut s.settings.oac.signal,
                                                    &choices,
                                                    100.0,
                                                );
                                            });
                                        });
                                        ui.horizontal(|ui| {
                                            ui.checkbox(
                                                &mut s.settings.oac.fec,
                                                "In-band FEC",
                                            );
                                            ui.checkbox(
                                                &mut s.settings.oac.ambisonics,
                                                "Ambisonics (input channel count must be square)",
                                            );
                                            setting(ui, "PACKET LOSS", |ui| {
                                                ui.add(
                                                    egui::Slider::new(
                                                        &mut s.settings.oac.packet_loss,
                                                        0..=100,
                                                    )
                                                    .suffix(" %"),
                                                );
                                            });
                                        });
                                    });
                                ui.label(
                                    RichText::new(
                                        "OAC · application, CBR/VBR, complexity, 2.5–60 ms frames, bandwidth, FEC, DTX-free multichannel and ambisonics",
                                    )
                                    .size(11.0)
                                    .color(MUTED),
                                );
                            }
                            if s.output_format == "OGG Vorbis" {
                                ui.checkbox(
                                    &mut s.settings.balrogg_vorbis,
                                    "Balrogg compression",
                                );
                                ui.add_space(10.0);
                                ui.horizontal(|ui| {
                                    setting(ui, "VORBIS MODE", |ui| {
                                        let choices = VorbisMode::ALL
                                            .map(|value| (value, value.label()));
                                        option_combo(
                                            ui,
                                            "vorbis_mode",
                                            &mut s.settings.vorbis.mode,
                                            &choices,
                                            150.0,
                                        );
                                    });
                                    ui.add_space(20.0);
                                    setting(ui, "VORBIS ABR/CBR BITRATE", |ui| {
                                        ui.add(
                                            egui::DragValue::new(
                                                &mut s.settings.vorbis.target_kbps,
                                            )
                                            .range(1..=1_440)
                                            .suffix(" kbps")
                                            .speed(1.0),
                                        );
                                    });
                                });
                                egui::CollapsingHeader::new("Vorbis advanced options")
                                    .default_open(false)
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            setting(ui, "LOWPASS", |ui| {
                                                optional_float(
                                                    ui,
                                                    "Override",
                                                    &mut s.settings.vorbis.lowpass_khz,
                                                    2.0..=99.0,
                                                    " kHz",
                                                    15.0,
                                                );
                                            });
                                            ui.add_space(20.0);
                                            setting(ui, "IMPULSE NOISE", |ui| {
                                                optional_float(
                                                    ui,
                                                    "Tune",
                                                    &mut s.settings
                                                        .vorbis
                                                        .impulse_noisetune_db,
                                                    -15.0..=0.0,
                                                    " dB",
                                                    -3.0,
                                                );
                                            });
                                            ui.add_space(20.0);
                                            ui.checkbox(
                                                &mut s.settings.vorbis.disable_coupling,
                                                "Disable channel coupling (VBR only)",
                                            );
                                        });
                                    });
                                ui.label(
                                    RichText::new(
                                        "VBR quality Q0–Q10, managed ABR/CBR target, optional lowpass and coupling controls",
                                    )
                                    .size(11.0)
                                    .color(MUTED),
                                );
                            }
                            if matches!(s.output_format.as_str(), "FLAC" | "FLAC (rivet-lossless)") {
                                ui.add_space(10.0);
                                ui.horizontal(|ui| {
                                    if s.output_format == "FLAC (rivet-lossless)" {
                                        setting(ui, "RIVET COMPRESSION", |ui| {
                                            let choices = RivetFlacLevel::ALL
                                                .map(|value| (value, value.label()));
                                            option_combo(
                                                ui,
                                                "rivet_flac_level",
                                                &mut s.settings.rivet_flac.level,
                                                &choices,
                                                100.0,
                                            );
                                        });
                                        ui.add_space(20.0);
                                        setting(ui, "THREADS", |ui| {
                                            ui.add(
                                                egui::DragValue::new(
                                                    &mut s.settings.rivet_flac.threads,
                                                )
                                                .range(0..=256)
                                                .speed(1.0),
                                            );
                                            ui.label("0 = auto");
                                        });
                                        ui.add_space(20.0);
                                    }
                                    setting(ui, "FLAC BIT DEPTH", |ui| {
                                        let choices = FlacDepth::ALL
                                            .map(|value| (value, value.label()));
                                        let bit_depth = if s.output_format == "FLAC (rivet-lossless)" {
                                            &mut s.settings.rivet_flac.bit_depth
                                        } else {
                                            &mut s.settings.flac.bit_depth
                                        };
                                        option_combo(
                                            ui,
                                            "flac_depth",
                                            bit_depth,
                                            &choices,
                                            100.0,
                                        );
                                    });
                                    if s.output_format == "FLAC (rivet-lossless)" {
                                        ui.add_space(20.0);
                                        setting(ui, "ENCODER THREADS", |ui| {
                                            ui.add(
                                                egui::DragValue::new(
                                                    &mut s.settings.rivet_flac.threads,
                                                )
                                                .range(0..=256)
                                                .speed(1.0),
                                            );
                                            ui.label("0 = auto");
                                        });
                                    }
                                });
                                ui.label(
                                    RichText::new(if s.output_format == "FLAC (rivet-lossless)" {
                                        "rivet-lossless · separate Fast/Default/Best compression levels · 16/24-bit output"
                                    } else {
                                        "Lossless FLAC · 16- or 24-bit output; the quality preset selects compression level 0–8"
                                    })
                                    .size(11.0)
                                    .color(MUTED),
                                );
                            }
                            if s.output_format == "ALAC (rivet-lossless)" {
                                ui.add_space(10.0);
                                ui.horizontal(|ui| {
                                    setting(ui, "ALAC BIT DEPTH", |ui| {
                                        let choices = AlacDepth::ALL
                                            .map(|value| (value, value.label()));
                                        option_combo(
                                            ui,
                                            "alac_depth",
                                            &mut s.settings.alac.bit_depth,
                                            &choices,
                                            100.0,
                                        );
                                    });
                                    ui.add_space(20.0);
                                    setting(ui, "THREADS", |ui| {
                                        ui.add(
                                            egui::DragValue::new(&mut s.settings.alac.threads)
                                                .range(0..=256)
                                                .speed(1.0),
                                        );
                                        ui.label("0 = auto");
                                    });
                                });
                                ui.label(
                                    RichText::new(
                                        "rivet-lossless ALAC · 16/20/24/32-bit · writes Apple Core Audio Format (.caf)",
                                    )
                                    .size(11.0)
                                    .color(MUTED),
                                );
                            }
                            if s.output_format == "CELT" {
                                ui.add_space(10.0);
                                ui.horizontal(|ui| {
                                    setting(ui, "CELT CONTAINER", |ui| {
                                        egui::ComboBox::from_id_salt("celt_container")
                                            .selected_text(&s.celt_container)
                                            .width(110.0)
                                            .show_ui(ui, |ui| {
                                                for &container in CELT_CONTAINERS {
                                                    ui.selectable_value(
                                                        &mut s.celt_container,
                                                        container.into(),
                                                        container,
                                                    );
                                                }
                                            });
                                    });
                                    ui.add_space(20.0);
                                    setting(ui, "CELT CHANNELS", |ui| {
                                        egui::ComboBox::from_id_salt("celt_channels")
                                            .selected_text(&s.celt_channels)
                                            .width(100.0)
                                            .show_ui(ui, |ui| {
                                                for &channels in CELT_CHANNELS {
                                                    ui.selectable_value(
                                                        &mut s.celt_channels,
                                                        channels.into(),
                                                        channels,
                                                    );
                                                }
                                            });
                                    });
                                    ui.add_space(20.0);
                                    setting(ui, "CELT FRAME SIZE", |ui| {
                                        egui::ComboBox::from_id_salt("celt_frame")
                                            .selected_text(&s.celt_frame)
                                            .width(100.0)
                                            .show_ui(ui, |ui| {
                                                for &frame in CELT_FRAME_SIZES {
                                                    ui.selectable_value(
                                                        &mut s.celt_frame,
                                                        frame.into(),
                                                        frame,
                                                    );
                                                }
                                            });
                                    });
                                    ui.add_space(20.0);
                                    setting(ui, "CELT BITRATE MODE", |ui| {
                                        egui::ComboBox::from_id_salt("celt_vbr")
                                            .selected_text(&s.celt_vbr)
                                            .width(90.0)
                                            .show_ui(ui, |ui| {
                                                for &mode in CELT_BITRATE_MODES {
                                                    ui.selectable_value(
                                                        &mut s.celt_vbr,
                                                        mode.into(),
                                                        mode,
                                                    );
                                                }
                                            });
                                    });
                                });
                                ui.label(
                                    RichText::new(
                                        "48 kHz CELT · Ogg container or raw .celt stream · 2.5 to 20 ms frames · CBR or VBR",
                                    )
                                    .size(11.0)
                                    .color(MUTED),
                                );
                            }
                            if s.output_format == "TAA" {
                                ui.add_space(10.0);
                                ui.horizontal(|ui| {
                                    let lightweight = s.settings.taa.lightweight;
                                    ui.add_enabled(
                                        !lightweight,
                                        egui::Checkbox::new(
                                            &mut s.settings.taa.block_switching,
                                            "Transient detection (short blocks)",
                                        ),
                                    );
                                    ui.add_space(20.0);
                                    ui.checkbox(
                                        &mut s.settings.taa.stereo_ms,
                                        "M/S stereo trial",
                                    );
                                });
                                let taa_bitrate =
                                    audio::taa_bitrate_from_quality(&s.quality);
                                egui::CollapsingHeader::new("TAA encoding profiles & advanced options")
                                    .default_open(false)
                                    .show(ui, |ui| {
                                        let taa = &mut s.settings.taa;
                                        let current_profile = if taa.sbr {
                                            5u8
                                        } else if taa.parametric_stereo {
                                            4u8
                                        } else if taa.lightweight {
                                            3u8
                                        } else if taa.reservoir {
                                            2u8
                                        } else if taa.pvq {
                                            1u8
                                        } else {
                                            0u8
                                        };
                                        ui.horizontal(|ui| {
                                            setting(ui, "ENCODING PROFILE", |ui| {
                                                let mut profile = current_profile;
                                                let choices = [
                                                    (0u8, "Profile 0 · standard scalar"),
                                                    (1u8, "Profile 1 · PVQ-lite (experimental)"),
                                                    (2u8, "Profile 2 · bit reservoir (experimental)"),
                                                    (3u8, "Profile 3 · lightweight"),
                                                    (4u8, "Profile 4 · parametric stereo PS (experimental)"),
                                                    (5u8, "Profile 5 · SBR (experimental)"),
                                                ];
                                                option_combo(
                                                    ui,
                                                    "taa_profile",
                                                    &mut profile,
                                                    &choices,
                                                    320.0,
                                                );
                                                if profile != current_profile {
                                                    taa.lightweight = profile == 3;
                                                    taa.pvq = profile == 1;
                                                    taa.reservoir = profile == 2;
                                                    taa.parametric_stereo = profile == 4;
                                                    taa.sbr = profile == 5;
                                                }
                                            });
                                        });
                                        if taa.lightweight && taa_bitrate < 128_000 {
                                            ui.label(
                                                RichText::new(
                                                    "Profile 3 requires 128 kb/s or higher: choose Standard 128 kbps or a higher quality preset.",
                                                )
                                                .size(11.0)
                                                .color(Color32::from_rgb(190, 63, 70)),
                                            );
                                        }
                                        if taa.parametric_stereo && taa_bitrate != 64_000 {
                                            ui.label(
                                                RichText::new(
                                                    "Profile 4 requires 64 kb/s (Low · 64 kbps) and stereo input: set the quality preset to Low 64 kbps.",
                                                )
                                                .size(11.0)
                                                .color(Color32::from_rgb(190, 63, 70)),
                                            );
                                        }
                                        if taa.sbr && !matches!(taa_bitrate, 64_000 | 96_000 | 128_000) {
                                            ui.label(
                                                RichText::new(
                                                    "Profile 5 supports only 64, 96 and 128 kb/s: choose Low, Medium or Standard quality.",
                                                )
                                                .size(11.0)
                                                .color(Color32::from_rgb(190, 63, 70)),
                                            );
                                        }
                                        let lightweight = taa.lightweight;
                                        let ps_or_sbr = taa.parametric_stereo || taa.sbr;
                                        ui.horizontal(|ui| {
                                            ui.add_enabled(
                                                !lightweight && !ps_or_sbr,
                                                egui::Checkbox::new(
                                                    &mut taa.intensity_stereo,
                                                    "Intensity stereo (≤ 96 kbps)",
                                                ),
                                            );
                                            ui.add_space(20.0);
                                            ui.add_enabled(
                                                !lightweight && !ps_or_sbr,
                                                egui::Checkbox::new(
                                                    &mut taa.pns,
                                                    "Perceptual noise substitution (≤ 96 kbps)",
                                                ),
                                            );
                                        });
                                        ui.horizontal(|ui| {
                                            ui.add_enabled(
                                                !lightweight,
                                                egui::Checkbox::new(
                                                    &mut taa.per_band,
                                                    "Per-band reallocation",
                                                ),
                                            );
                                            ui.add_space(20.0);
                                            ui.checkbox(
                                                &mut taa.tns,
                                                "Temporal noise shaping (long blocks)",
                                            );
                                        });
                                        ui.horizontal(|ui| {
                                            setting(ui, "SPECTRAL TILT", |ui| {
                                                optional_i32(
                                                    ui,
                                                    "Override",
                                                    &mut taa.spectral_tilt,
                                                    -32..=32,
                                                    " q-steps",
                                                    8,
                                                );
                                            });
                                            ui.add_space(20.0);
                                            setting(ui, "SHAPE SMOOTHING", |ui| {
                                                let choices = TaaShapeSmoothing::ALL
                                                    .map(|value| (value, value.label()));
                                                option_combo(
                                                    ui,
                                                    "taa_shape_smoothing",
                                                    &mut taa.shape_smoothing,
                                                    &choices,
                                                    180.0,
                                                );
                                            });
                                        });
                                        ui.label(
                                            RichText::new(
                                                "Profiles: 0 standard scalar, 1 PVQ-lite, 2 bit reservoir, 3 lightweight (≥128 kb/s, long blocks, full-band M/S, scalar, optional TNS), 4 parametric stereo PS (64 kb/s stereo only; long-block PS cues, scalar short-block fallback), 5 SBR (64/96/128 kb/s mono or stereo; half-rate core + QMF SBR). Tilt and smoothing default to the encoder's per-bitrate tuning unless overridden. Profile 3 ignores short blocks, PNS, intensity stereo, per-band allocation and decoder post-processing.",
                                            )
                                            .size(11.0)
                                            .color(MUTED),
                                        );
                                    });
                                ui.label(
                                    RichText::new(
                                        "TeMS Advanced Audio · 44.1/48 kHz · mono or stereo · CBR 64–384 kbps (default 128 kbps) · long 1024-sample and short 128-sample blocks · profiles 0–5 · intensity stereo, PNS, TNS, per-band allocation, PVQ-lite, bit reservoir, parametric stereo and SBR",
                                    )
                                    .size(11.0)
                                    .color(MUTED),
                                );
                            }
                            if s.output_format == "VQF" {
                                ui.add_space(10.0);
                                egui::CollapsingHeader::new("VQF advanced options")
                                    .default_open(false)
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            setting(ui, "HEADROOM", |ui| {
                                                ui.add(
                                                    egui::Slider::new(
                                                        &mut s.settings.vqf.headroom_db,
                                                        0.0..=12.0,
                                                    )
                                                    .suffix(" dB"),
                                                );
                                            });
                                            ui.add_space(20.0);
                                            setting(ui, "WINDOW HANGOVER", |ui| {
                                                ui.add(
                                                    egui::DragValue::new(
                                                        &mut s.settings.vqf.window_hangover,
                                                    )
                                                    .range(0..=8)
                                                    .suffix(" frames"),
                                                );
                                            });
                                        });
                                        ui.horizontal(|ui| {
                                            ui.checkbox(
                                                &mut s.settings.vqf.auto_window_switching,
                                                "Automatic transient window switching",
                                            );
                                            ui.checkbox(
                                                &mut s.settings.vqf.auto_medium,
                                                "Automatic Medium frames at low rates",
                                            );
                                            ui.checkbox(
                                                &mut s.settings.vqf.legacy_long_lpc,
                                                "Legacy long-frame LPC",
                                            );
                                        });
                                        ui.horizontal(|ui| {
                                            ui.checkbox(
                                                &mut s.settings.vqf.force_short_frames,
                                                "Force short frames",
                                            );
                                            ui.checkbox(
                                                &mut s.settings.vqf.force_medium_frames,
                                                "Force Medium frames",
                                            );
                                        });
                                    });
                                ui.label(
                                    RichText::new(
                                        "VQF encoding is experimental (alpha). Files are processed one at a time because the encoder already uses all available cores.",
                                    )
                                    .size(11.0)
                                    .color(MUTED),
                                );
                            }
                            if s.output_format == "BONK" {
                                ui.add_space(10.0);
                                egui::CollapsingHeader::new("BONK advanced options")
                                    .default_open(false)
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            setting(ui, "QUANTIZATION", |ui| {
                                                ui.add(
                                                    egui::Slider::new(
                                                        &mut s.settings.bonk.quality,
                                                        0.0..=10.0,
                                                    ),
                                                );
                                            });
                                            ui.add_space(20.0);
                                            setting(ui, "DOWN-SAMPLING", |ui| {
                                                ui.add(
                                                    egui::DragValue::new(
                                                        &mut s.settings.bonk.down_sampling,
                                                    )
                                                    .range(1..=16)
                                                    .suffix(":1"),
                                                );
                                            });
                                            ui.add_space(20.0);
                                            setting(ui, "PREDICTOR TAPS", |ui| {
                                                ui.add(
                                                    egui::DragValue::new(
                                                        &mut s.settings.bonk.predictor_taps,
                                                    )
                                                    .range(1..=2_048)
                                                    .speed(1.0),
                                                );
                                            });
                                        });
                                        ui.horizontal(|ui| {
                                            ui.checkbox(
                                                &mut s.settings.bonk.mid_side,
                                                "Middle/side stereo",
                                            );
                                            ui.add_space(20.0);
                                            let mut custom_packet =
                                                s.settings.bonk.samples_per_packet.is_some();
                                            if ui
                                                .checkbox(
                                                    &mut custom_packet,
                                                    "Custom packet size",
                                                )
                                                .changed()
                                            {
                                                s.settings.bonk.samples_per_packet =
                                                    custom_packet.then_some(2_048);
                                            }
                                            if let Some(packet) =
                                                s.settings.bonk.samples_per_packet.as_mut()
                                            {
                                                let mut value = u32::from(*packet);
                                                if ui
                                                    .add(
                                                        egui::DragValue::new(&mut value)
                                                            .range(1..=u32::from(u16::MAX))
                                                            .suffix(" samples"),
                                                    )
                                                    .changed()
                                                {
                                                    *packet = value as u16;
                                                }
                                            }
                                        });
                                        ui.horizontal(|ui| {
                                            setting(ui, "COMMENT", |ui| {
                                                ui.add(
                                                    egui::TextEdit::singleline(
                                                        &mut s.settings.bonk.comment,
                                                    )
                                                    .desired_width(340.0),
                                                );
                                            });
                                        });
                                    });
                                ui.label(
                                    RichText::new(
                                        "Lossy or lossless BONK · quality preset selects the mode; quantization, down-sampling, predictor order, middle/side stereo, packet size and comment tune the encoder",
                                    )
                                    .size(11.0)
                                    .color(MUTED),
                                );
                            }
                            if s.output_format == "OptimFROG" {
                                ui.add_space(10.0);
                                ui.horizontal(|ui| {
                                    setting(ui, "COMPRESSION PRESET", |ui| {
                                        let choices = openfrog::CompressionPreset::ALL
                                            .map(|value| (value, value.name()));
                                        option_combo(
                                            ui,
                                            "optimfrog_preset",
                                            &mut s.settings.optimfrog.preset,
                                            &choices,
                                            150.0,
                                        );
                                    });
                                    ui.add_space(20.0);
                                    setting(ui, "SAMPLE FORMAT", |ui| {
                                        let choices = OptimFrogSampleFormat::ALL
                                            .map(|value| (value, value.label()));
                                        option_combo(
                                            ui,
                                            "optimfrog_sample_format",
                                            &mut s.settings.optimfrog.sample_format,
                                            &choices,
                                            150.0,
                                        );
                                    });
                                });
                                egui::CollapsingHeader::new("OptimFROG advanced options")
                                    .default_open(false)
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            setting(ui, "PROGRESS INTERVAL", |ui| {
                                                ui.add(
                                                    egui::DragValue::new(
                                                        &mut s.settings
                                                            .optimfrog
                                                            .report_interval,
                                                    )
                                                    .range(1..=1_000_000)
                                                    .speed(1.0),
                                                );
                                                ui.label("sample points");
                                            });
                                            ui.add_space(20.0);
                                            setting(ui, "ENCODER ID", |ui| {
                                                ui.add(
                                                    egui::DragValue::new(
                                                        &mut s.settings.optimfrog.encoder_id,
                                                    )
                                                    .range(0..=u16::MAX)
                                                    .custom_formatter(|value, _| {
                                                        format!("0x{:04X}", value as u16)
                                                    })
                                                    .custom_parser(|text| {
                                                        let text = text.trim();
                                                        if let Some(hex) = text
                                                            .strip_prefix("0x")
                                                            .or_else(|| text.strip_prefix("0X"))
                                                        {
                                                            u16::from_str_radix(hex, 16)
                                                                .ok()
                                                                .map(f64::from)
                                                        } else {
                                                            text.parse::<u16>()
                                                                .ok()
                                                                .map(f64::from)
                                                        }
                                                    }),
                                                );
                                            });
                                        });
                                        ui.horizontal(|ui| {
                                            setting(ui, "MIN DECODER VERSION", |ui| {
                                                ui.add(
                                                    egui::DragValue::new(
                                                        &mut s.settings
                                                            .optimfrog
                                                            .min_decoder_version_offset,
                                                    )
                                                    .range(0..=u16::MAX)
                                                    .speed(1.0),
                                                );
                                                ui.label(format!(
                                                    "= {}",
                                                    4500u32
                                                        + u32::from(
                                                            s.settings
                                                                .optimfrog
                                                                .min_decoder_version_offset
                                                        )
                                                ));
                                            });
                                        });
                                        ui.label(
                                            RichText::new(
                                                "EncoderConfig fields written to the OFR headers: progress callback interval, encoder ID and minimum decoder version (4500 + offset).",
                                            )
                                            .size(11.0)
                                            .color(MUTED),
                                        );
                                    });
                                ui.label(
                                    RichText::new(
                                        "OptimFROG lossless (OFR) · all 15 compression presets · 8/16/24/32-bit PCM output · live encode status and progress",
                                    )
                                    .size(11.0)
                                    .color(MUTED),
                                );
                            }
                            if s.output_format == "TAA" {
                                ui.add_space(8.0);
                                egui::CollapsingHeader::new(
                                    "TAA decoder post-processing (.taa inputs)",
                                )
                                .default_open(false)
                                .show(ui, |ui| {
                                    taa_decoder_options_ui(ui, &mut s.settings.taa_decode);
                                });
                            }
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                ui.checkbox(
                                    &mut s.preserve_structure,
                                    "Keep the original folder structure in the output folder",
                                );
                                ui.label(
                                    RichText::new("· Applies when a custom output folder is selected")
                                        .size(11.0)
                                        .color(MUTED),
                                );
                            });
                        });
                    });
                });
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.label(
                        RichText::new("CONVERSION QUEUE")
                            .size(11.0)
                            .strong()
                            .color(MUTED),
                    );
                    ui.label(
                        RichText::new(format!("{} files", s.items.len()))
                            .size(11.0)
                            .color(MUTED),
                    );
                    let completed_count = s.items.iter().filter(|item| item.status == "Complete").count();
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(24.0);
                        if !s.items.is_empty()
                            && ui
                                .add_enabled(!s.is_converting, egui::Button::new("Clear list"))
                                .clicked()
                        {
                            s.items.clear();
                            s.notice = "Queue cleared".into();
                        }
                        if completed_count > 0
                            && ui
                                .add_enabled(!s.is_converting, egui::Button::new("Clear completed"))
                                .clicked()
                        {
                            s.items.retain(|item| item.status != "Complete");
                            s.notice = "Completed files removed from queue".into();
                        }
                    });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width() - 24.0);
                        egui::Frame::new()
                            .fill(Color32::WHITE)
                            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(231, 236, 242)))
                            .corner_radius(10.0)
                            .inner_margin(0.0)
                            .show(ui, |ui| {
                                if s.items.is_empty() {
                                    ui.add_space(28.0);
                                    ui.vertical_centered(|ui| {
                                        ui.label(
                                            RichText::new("♫")
                                                .size(30.0)
                                                .color(Color32::from_rgb(193, 205, 220)),
                                        );
                                        ui.label(
                                            RichText::new("Your queue is empty")
                                                .strong()
                                                .color(TEXT),
                                        );
                                        ui.label(
                                            RichText::new("Add audio files or a folder to begin")
                                                .size(12.0)
                                                .color(MUTED),
                                        );
                                    });
                                    ui.add_space(25.0);
                                } else {
                                    let column_width =
                                        ((ui.available_width() - 48.0) / 5.0).max(60.0);
                                    egui::Grid::new("queue")
                                        .striped(true)
                                        .num_columns(5)
                                        .spacing([12.0, 8.0])
                                        .min_col_width(column_width)
                                        .max_col_width(column_width)
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new("FILE")
                                                    .size(10.0)
                                                    .strong()
                                                    .color(MUTED),
                                            );
                                            ui.label(
                                                RichText::new("OUTPUT")
                                                    .size(10.0)
                                                    .strong()
                                                    .color(MUTED),
                                            );
                                            ui.label(
                                                RichText::new("STATUS")
                                                    .size(10.0)
                                                    .strong()
                                                    .color(MUTED),
                                            );
                                            ui.label(
                                                RichText::new("PROGRESS")
                                                    .size(10.0)
                                                    .strong()
                                                    .color(MUTED),
                                            );
                                            ui.label(
                                                RichText::new("SETTINGS")
                                                    .size(10.0)
                                                    .strong()
                                                    .color(MUTED),
                                            );
                                            ui.end_row();
                                            let can_edit_queue = !s.is_converting;
                                            let mut remove_index = None;
                                            for (index, it) in s.items.iter_mut().enumerate() {
                                                let response = ui.horizontal(|ui| {
                                                    ui.label("♫");
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(&it.name)
                                                                .color(TEXT)
                                                                .size(12.0),
                                                        )
                                                        .truncate(),
                                                    );
                                                    if ui
                                                        .add_enabled(can_edit_queue, egui::Button::new("×"))
                                                        .on_hover_text("Remove")
                                                        .clicked()
                                                    {
                                                        remove_index = Some(index);
                                                    }
                                                });
                                                response.response.context_menu(|ui| {
                                                    if ui
                                                        .add_enabled(can_edit_queue, egui::Button::new("Remove"))
                                                        .clicked()
                                                    {
                                                        remove_index = Some(index);
                                                        ui.close_menu();
                                                    }
                                                });
                                                let output_format = it.format.as_str();
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(format_label(output_format))
                                                            .color(TEXT)
                                                            .size(12.0),
                                                    )
                                                    .truncate(),
                                                );
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(if it.status == "Converting" && !it.stage.is_empty() {
                                                            &it.stage
                                                        } else {
                                                            &it.status
                                                        })
                                                        .color(if it.status == "Complete" {
                                                            Color32::from_rgb(38, 151, 101)
                                                        } else if it.status == "Converting" {
                                                            BLUE
                                                        } else {
                                                            MUTED
                                                        })
                                                        .size(11.0),
                                                    )
                                                    .truncate(),
                                                );
                                                let progress_bar = egui::ProgressBar::new(it.progress)
                                                    .desired_width(115.0)
                                                    .fill(BLUE)
                                                    .animate(it.progress_indeterminate);
                                                ui.scope(|ui| {
                                                    ui.visuals_mut().extreme_bg_color = Color32::BLACK;
                                                    ui.visuals_mut().override_text_color = Some(Color32::YELLOW);
                                                    ui.add(if it.progress_indeterminate {
                                                        progress_bar.text("…")
                                                    } else {
                                                        progress_bar.show_percentage()
                                                    });
                                                });
                                                ui.vertical(|ui| {
                                                    if it.format == "AAC FDK" {
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "{} · {}",
                                                                it.aac_profile, it.aac_mode
                                                            ))
                                                            .size(9.0)
                                                            .color(MUTED),
                                                        );
                                                    }
                                                    ui.horizontal(|ui| {
                                                        if supports_custom_bitrate(it) {
                                                            let button = if it.custom {
                                                                "Custom ✓"
                                                            } else {
                                                                "Customize"
                                                            };
                                                            if ui.small_button(button).clicked() {
                                                                it.custom = !it.custom;
                                                            }
                                                            if it.custom {
                                                                ui.add(
                                                                    egui::TextEdit::singleline(
                                                                        &mut it.bitrate,
                                                                    )
                                                                    .desired_width(42.0),
                                                                );
                                                                ui.label("kbps");
                                                            }
                                                        } else if it.format == "BONK" {
                                                            ui.label(
                                                                if it.quality == "Lossless" {
                                                                    "Lossless"
                                                                } else {
                                                                    "Preset"
                                                                },
                                                            );
                                                        } else if it.format == "VQF"
                                                            || it.format == "AAC FDK"
                                                            || it.format == "OGG Vorbis"
                                                            || it.format == "TAA"
                                                            || crate::codec_support::is_output_format(
                                                                &it.format,
                                                            )
                                                        {
                                                            ui.label("Preset");
                                                        } else {
                                                            ui.label("Lossless");
                                                        }
                                                    });
                                                    if let Some(summary) =
                                                        codec_settings_summary(it)
                                                    {
                                                        ui.label(
                                                            RichText::new(summary)
                                                                .size(9.0)
                                                                .color(MUTED),
                                                        );
                                                    }
                                                });
                                                ui.end_row();
                                            }
                                            if let Some(index) = remove_index {
                                                s.items.remove(index);
                                                s.notice = "File removed from queue".into();
                                            }
                                        });
                                }
                            });
                    });
                });
                ui.add_space(18.0);
                });
            });
        codecs_info_window(ctx, &mut s.codec_info_open);
    }
}
fn codecs_info_window(ctx: &egui::Context, open: &mut bool) {
    egui::Window::new("Codecs info")
        .open(open)
        .default_size([760.0, 620.0])
        .resizable(true)
        .show(ctx, |ui| {
            ui.label(
                RichText::new("Supported audio formats and their typical characteristics")
                    .size(13.0)
                    .color(MUTED),
            );
            ui.add_space(8.0);
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.columns(2, |columns| {
                    columns[0].heading("INPUT / DECODING");
                    codec_entry(
                        &mut columns[0],
                        "MP3 / mp3PRO",
                        ".mp3, .mpga",
                        "Lossy; typically 32–320 kbps (mp3PRO core + SBR)",
                        "Widely compatible music and spoken audio. Direct MP3 and mp3PRO files are decoded by the TeMS MP3 decoder (including full SBR synthesis).",
                    );
                    codec_entry(&mut columns[0], "AAC / ALAC", ".aac, .m4a, .mp4", "AAC is lossy; ALAC is lossless", "Common in streaming, mobile devices, and Apple media libraries.");
                    codec_entry(&mut columns[0], "FLAC", ".flac", "Lossless; preserves the original samples", "Archival-quality music with smaller files than uncompressed audio.");
                    codec_entry(&mut columns[0], "WAV / AIFF / CAF",
                        ".wav, .aif, .aiff, .aifc, .aiff-c, .caf", "Usually uncompressed PCM", "Editing, production, and interchange; large files, broad software support.");
                    codec_entry(&mut columns[0], "Ogg Vorbis / Opus / Speex", ".ogg, .oga, .opus, .spx", "Lossy; efficient at low bitrates", "Vorbis for music; Opus and Speex are suited to streaming and speech.");
                    codec_entry(&mut columns[0], "OAC", ".oac", "Lossy; experimental Ogg mapping", "Open Audio Codec stream using the crate's private Ogg container mapping.");
                    codec_entry(&mut columns[0], "WavPack / APE / Musepack", ".wv, .ape, .mpc", "Lossless or high-quality lossy (format-dependent)", "Alternative music-library formats; Musepack is lossy, WavPack and APE commonly lossless.");
                    codec_entry(&mut columns[0], "VQF / TwinVQ", ".vqf", "Lossy, legacy format", "Older high-compression music format; decoder and encoder support is specialized.");
                    codec_entry(&mut columns[0], "Bonk", ".bonk", "Lossy or lossless; 16-bit PCM", "Bonk stream with perceptual quantization, down-sampling and a high-order predictor; comment stored in the header.");
                    codec_entry(&mut columns[0], "AC-3 / E-AC-3 / AC-4", ".ac3, .eac3, .ac4", "Lossy multichannel audio", "Used for surround sound in broadcast, DVD, and streaming media.");
                    codec_entry(&mut columns[0], "DTS", ".dts, .dtshd", "Lossy or high-resolution surround audio", "Multichannel soundtrack format used in discs and home cinema.");
                    codec_entry(&mut columns[0], "MP1 / MP2", ".mp1, .mp2", "Lossy MPEG audio", "Legacy formats, especially associated with digital broadcasting.");
                    codec_entry(&mut columns[0], "WMA", ".wma, .asf", "Lossy or lossless, depending on variant", "Microsoft media format; decoding depends on the contained codec.");
                    codec_entry(&mut columns[0], "RealMedia / RealAudio", ".ra, .rm, .rmvb", "Lossy speech/music or lossless, depending on the contained codec", "Cook, Sipro, ATRAC3, AAC, RealAudio 1.0/2.0 and RealAudio lossless; video tracks are ignored.");
                    codec_entry(&mut columns[0], "TTA / Shorten", ".tta, .shn", "Lossless", "Legacy lossless formats for archiving and music distribution.");
                    codec_entry(&mut columns[0], "OptimFROG", ".ofr, .ofs", "Lossless; all OFR/OFS modes", "OptimFROG lossless audio streams decoded natively, including reference encoder files and seekable OFR streams.");
                    codec_entry(&mut columns[0], "TAA", ".taa", "Lossy MDCT music codec; CBR 64–384 kbps; profiles 0–5; configurable decoder post-processing", "TeMS Advanced Audio, a mono/stereo MDCT codec with transient block switching, M/S and intensity stereo, PNS, TNS, per-band allocation, plus lightweight profile 3, parametric stereo profile 4, SBR profile 5 and decoder spreading, folding, anti-collapse and hole filling.");
                    codec_entry(&mut columns[0], "GSM / G.711 / G.722 / G.723.1 / G.728 / G.729 / iLBC", ".gsm, .g711, .pcmu, .pcma, .g722, .g723, .g728, .g729, .ilbc", "Speech codecs; often mono and low-bitrate", "Designed for telephony and voice communication, not music fidelity.");
                    codec_entry(&mut columns[0], "MIDI", ".mid, .midi", "Musical events, not recorded audio samples", "Stores notes and instrument events; rendered to audio during conversion.");
                    codec_entry(&mut columns[0], "DSD", ".dsf, .dff", "One-bit high-rate audio", "High-resolution SACD-style audio, converted to PCM before encoding.");
                    codec_entry(&mut columns[0], "AVI / MOV / FLV", ".avi, .mov, .flv", "Video/media containers with audio tracks", "Audio tracks are decoded natively; includes QuickTime MACE/QDesign/IMA, Flash ADPCM/ASAO, On2 AVC and Duck ADPCM.");
                    codec_entry(&mut columns[0], "Games and misc...", ".viv, .smk, .bik, .bk2, .rpl, .bmv, .fst, .gdv, .vmd, .vx, .san, .snm, .siff, .q, .rbt, .seq, .sga", "Multimedia and video game formats", "Siren, Indeo IMC/IAC, Bink/Smacker audio and video game audio codecs; video tracks are ignored.");
                    codec_entry(&mut columns[0], "Containers", ".mkv, .webm, .mp4, .asf, .rm, .rmvb", "Audio is decoded from supported tracks", "Video/media containers are accepted when they contain a supported audio track.");
                    columns[0].add_space(8.0);
                    columns[0].label(RichText::new("RealMedia (.ra / .rm / .rmvb) is decoded natively: Cook, Sipro, ATRAC3, AAC and RealAudio audio are supported. Additional decoders cover AVI/MOV/FLV, legacy game containers and their audio codecs; video tracks are ignored.")
                        .size(11.0)
                        .color(Color32::from_rgb(70, 120, 150)));

                    columns[1].heading("OUTPUT / ENCODING");
                    codec_entry(&mut columns[1], "MP3", ".mp3", "Lossy; adjustable bitrate", "Universal playback support; a practical choice for compact music files. Optional Balrogg archiving (.blr).");
                    codec_entry(&mut columns[1], "MP3 (TeMS)", ".mp3", "Lossy MPEG Layer III or mp3PRO (Layer III core + SBR); selectable stereo mode, classic quality preset (Transparent/High/Standard/Fast/LAME 4.1 psychoacoustic), Info/Xing frame, SBR header/CRC and automatic bitrate adjustment", "TeMS MP3 codec crate: pure-Rust MP3 and mp3PRO encoder/decoder with all encoding parameters exposed; output plays as a standard .mp3 file.");
                    codec_entry(&mut columns[1], "AAC / M4A", ".aac / .m4a", "Lossy; M4A is also encoded as AAC", "Efficient compressed audio, common on phones and streaming platforms.");
                    codec_entry(&mut columns[1], "AAC FDK", ".aac", "Lossy; selectable profile (AAC-LC, HE-AAC, HE-AAC v2, AAC-LD, AAC-ELD, MPEG-2), CBR or five VBR modes, plus expert afterburner/transport/bandwidth/CRC options", "Pure-Rust port of the Fraunhofer FDK AAC encoder, with all of the encoder's object types and bitrate modes.");
                    codec_entry(&mut columns[1], "Ogg Vorbis / Opus", ".ogg / .opus", "Lossy; Vorbis Q0–Q10 with managed ABR/CBR, Opus application/CBR-VBR/complexity/2.5–60 ms frames/FEC/DTX", "Open formats; Opus excels at low latency and low bitrates, Vorbis at music. Optional Balrogg archiving (.blr).");
                    codec_entry(&mut columns[1], "OAC", ".oac", "Lossy; application, CBR/VBR, complexity, frames, bandwidth, FEC and ambisonics", "Experimental OAC bitstream in the crate's private Ogg mapping.");
                     codec_entry(&mut columns[1], "FLAC", ".flac", "Lossless; configurable compression level and 16/24-bit output", "Preserves audio exactly and is popular for music archives.");
                     codec_entry(&mut columns[1], "FLAC (rivet-lossless)", ".flac", "Lossless; Fast/Default/Best compression, 16/24-bit, configurable thread count", "Separate pure-Rust implementation; produces standard native FLAC files.");
                     codec_entry(&mut columns[1], "ALAC (rivet-lossless)", ".caf", "Lossless; 16/20/24/32-bit, configurable thread count", "Pure-Rust ALAC encoder in a Core Audio Format container.");
                    codec_entry(&mut columns[1], "WAV / AIFF", ".wav / .aiff", "Uncompressed PCM; lossless", "Best for editing/interchange; large files. AIFF is common in Apple workflows.");
                    codec_entry(&mut columns[1], "Cook", ".ra", "Lossy RealAudio speech/music codec; 32–96 kbps", "Cook encoder in a RealAudio container; stereo 44.1 kHz output.");
                    codec_entry(&mut columns[1], "MS ADPCM / IMA ADPCM", ".wav", "Lossy 4-bit ADPCM; mono or stereo", "Compact PCM-compatible WAV output with 4-bit ADPCM encoding.");
                    codec_entry(&mut columns[1], "FLV ADPCM", ".flv", "Lossy 4-bit Flash ADPCM in FLV", "Flash-compatible ADPCM audio muxed in an FLV container.");
                    codec_entry(&mut columns[1], "Bink Audio", ".bik", "Lossy RDFT audio; 96–160 kbps", "Bink audio (RDFT) carried in a Bink container.");
                    codec_entry(&mut columns[1], "VQF (alpha)", ".vqf", "Lossy TwinVQ; preset rates/bitrates plus expert window-switching and headroom controls", "Legacy high-compression format; experimental encoder.");
                    codec_entry(&mut columns[1], "BONK", ".bonk", "Lossy or lossless; quantization, down-sampling, predictor order, middle/side stereo, packet size and comment", "Bonk headered bitstream; the quality preset selects lossless or lossy mode and the expert controls tune the encoder.");
                    codec_entry(&mut columns[1], "AC-3 / E-AC-3", ".ac3 / .eac3", "Lossy, stereo output; adjustable bitrate", "Compressed audio for home cinema and broadcast workflows.");
                    codec_entry(&mut columns[1], "DTS", ".dts", "Lossy, stereo output; adjustable bitrate", "Surround-sound family; this encoder currently writes stereo audio.");
                    codec_entry(&mut columns[1], "MP1 / MP2", ".mp1 / .mp2", "Lossy, stereo; adjustable bitrate", "Legacy MPEG audio, still used in some broadcast systems.");
                    codec_entry(&mut columns[1], "Speex / CELT", ".spx / .ogg / .celt", "Lossy speech/interactive audio; adjustable bitrate", "Speech (Speex) and low-latency interactive audio (CELT with selectable bitrate, channels, frame size, CBR/VBR, and an Ogg or raw .celt container).");
                    codec_entry(&mut columns[1], "GSM / G.711 µ-law / G.711 A-law / G.722 / G.723.1 / G.728 / G.729 / iLBC", "Various speech extensions", "Low-bitrate speech; mono, typically 8 or 16 kHz", "Telephony codecs intended for voice calls and narrowband/wideband speech.");
                    codec_entry(&mut columns[1], "TTA / Shorten", ".tta / .shn", "Lossless", "Lossless archival formats; output is supported without quality controls.");
                    codec_entry(&mut columns[1], "OptimFROG", ".ofr", "Lossless; 15 compression presets, 8/16/24/32-bit PCM, encoder ID/min decoder controls, live progress", "OptimFROG lossless encoder producing interoperable OFR files with embedded WAV header; progress and status are reported through the encoder callback.");
                    codec_entry(&mut columns[1], "TAA", ".taa", "Lossy MDCT; CBR 64/96/128/192/256/384 kbps; profiles 0 scalar, 1 PVQ-lite, 2 bit reservoir, 3 lightweight, 4 parametric stereo (PS, 64 kb/s stereo), 5 SBR (64/96/128 kb/s); block switching, M/S and intensity stereo, PNS, TNS, tilt/smoothing, per-band allocation, plus decoder spreading, folding, anti-collapse, short-block post-processing and hole filling", "TeMS Advanced Audio, encoded at 44.1 or 48 kHz from mono or stereo input. Default bitrate is 128 kbps.");
                });
            });
        });
}

fn codec_entry(
    ui: &mut egui::Ui,
    name: &str,
    extensions: &str,
    characteristics: &str,
    description: &str,
) {
    egui::Frame::new()
        .fill(Color32::from_rgb(249, 251, 253))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.label(RichText::new(name).strong().color(NAVY));
            ui.label(RichText::new(extensions).size(10.0).color(BLUE));
            ui.label(RichText::new(characteristics).size(11.0).color(TEXT));
            ui.label(RichText::new(description).size(11.0).color(MUTED));
        });
    ui.add_space(6.0);
}

fn style(ctx: &egui::Context) {
    let mut v = egui::Visuals::light();
    v.panel_fill = Color32::WHITE;
    v.window_fill = Color32::WHITE;
    v.widgets.inactive.bg_fill = Color32::from_rgb(249, 251, 253);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    v.widgets.hovered.bg_fill = Color32::from_rgb(237, 244, 255);
    v.selection.bg_fill = BLUE;
    ctx.set_visuals(v);
}
fn drop_card(ui: &mut egui::Ui, _id: &str, content: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(Color32::WHITE)
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(231, 236, 242)))
        .corner_radius(10.0)
        .inner_margin(egui::Margin::same(15))
        .show(ui, content);
}
fn setting(ui: &mut egui::Ui, title: &str, f: impl FnOnce(&mut egui::Ui)) {
    ui.vertical(|ui| {
        ui.label(RichText::new(title).size(9.0).strong().color(MUTED));
        f(ui);
    });
}

/// Compact combo box over a typed value/label table.
fn option_combo<T: PartialEq + Copy>(
    ui: &mut egui::Ui,
    id: &str,
    selected: &mut T,
    values: &[(T, &'static str)],
    width: f32,
) {
    let label = values
        .iter()
        .find(|(value, _)| value == selected)
        .map(|(_, label)| *label)
        .unwrap_or("");
    egui::ComboBox::from_id_salt(id)
        .selected_text(label)
        .width(width)
        .show_ui(ui, |ui| {
            for &(value, label) in values {
                ui.selectable_value(selected, value, label);
            }
        });
}

/// Optional floating-point expert control: unchecked means "encoder
/// default".
fn optional_float(
    ui: &mut egui::Ui,
    enabled_label: &str,
    value: &mut Option<f32>,
    range: std::ops::RangeInclusive<f32>,
    suffix: &str,
    default: f32,
) {
    let mut enabled = value.is_some();
    if ui.checkbox(&mut enabled, enabled_label).changed() {
        *value = enabled.then_some(default);
    }
    if let Some(current) = value {
        ui.add(
            egui::DragValue::new(current)
                .range(range)
                .suffix(suffix)
                .speed(0.1),
        );
    }
}

/// Optional integer expert control: unchecked means "encoder default".
fn optional_u32(
    ui: &mut egui::Ui,
    enabled_label: &str,
    value: &mut Option<u32>,
    range: std::ops::RangeInclusive<u32>,
    suffix: &str,
    default: u32,
) {
    let mut enabled = value.is_some();
    if ui.checkbox(&mut enabled, enabled_label).changed() {
        *value = enabled.then_some(default);
    }
    if let Some(current) = value {
        ui.add(
            egui::DragValue::new(current)
                .range(range)
                .suffix(suffix)
                .speed(1.0),
        );
    }
}

/// Optional signed integer expert control: unchecked means "encoder default".
fn optional_i32(
    ui: &mut egui::Ui,
    enabled_label: &str,
    value: &mut Option<i32>,
    range: std::ops::RangeInclusive<i32>,
    suffix: &str,
    default: i32,
) {
    let mut enabled = value.is_some();
    if ui.checkbox(&mut enabled, enabled_label).changed() {
        *value = enabled.then_some(default);
    }
    if let Some(current) = value {
        ui.add(
            egui::DragValue::new(current)
                .range(range)
                .suffix(suffix)
                .speed(1.0),
        );
    }
}

/// Render the TeMS MP3/mp3PRO encoder options. Returns true when the output
/// format changed so the caller can reset the quality/bitrate preset.
fn tems_mp3_options_ui(ui: &mut egui::Ui, options: &mut TemsMp3Options) -> bool {
    let mut format_changed = false;
    ui.horizontal_wrapped(|ui| {
        setting(ui, "MP3 FORMAT", |ui| {
            let choices = TemsMp3Format::ALL.map(|value| (value, value.label()));
            let previous = options.format;
            option_combo(ui, "tems_mp3_format", &mut options.format, &choices, 210.0);
            if options.format != previous {
                format_changed = true;
            }
        });
        ui.add_space(20.0);
        setting(ui, "STEREO MODE", |ui| {
            let choices = TemsMp3StereoMode::ALL.map(|value| (value, value.label()));
            option_combo(
                ui,
                "tems_mp3_stereo",
                &mut options.stereo_mode,
                &choices,
                130.0,
            );
        });
        ui.add_space(20.0);
        setting(ui, "QUALITY PRESET", |ui| {
            ui.add_enabled_ui(options.format == TemsMp3Format::Mp3, |ui| {
                let choices = TemsMp3Quality::ALL.map(|value| (value, value.label()));
                option_combo(
                    ui,
                    "tems_mp3_quality",
                    &mut options.quality,
                    &choices,
                    200.0,
                );
            });
        });
    });
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.checkbox(&mut options.enable_info_frame, "Info/Xing frame");
        let mp3pro = options.format == TemsMp3Format::Mp3Pro;
        ui.add_enabled(
            mp3pro,
            egui::Checkbox::new(
                &mut options.mp3pro_header_every_frame,
                "SBR header every frame",
            ),
        );
        ui.add_enabled(
            mp3pro,
            egui::Checkbox::new(&mut options.mp3pro_crc_enabled, "SBR CRC field"),
        );
        ui.add_enabled(
            mp3pro,
            egui::Checkbox::new(
                &mut options.auto_adjust_bitrate,
                "Auto-adjust core bitrate to fit SBR",
            ),
        );
    });
    ui.label(
        RichText::new(match options.format {
            TemsMp3Format::Mp3 => {
                "tems-mp3 Layer III · 8 / 11.025 / 12 / 16 / 22.05 / 24 / 32 / 44.1 / 48 kHz · bitrate snap to MPEG-1 (32–320 kbps) or LSF (8–160 kbps) ladder · quality preset (including LAME 4.1 psychoacoustic) applies to classic MP3 only"
            }
            TemsMp3Format::Mp3Pro => {
                "tems-mp3 mp3PRO · Layer III core + SBR high band · bitrate presets follow the LSF core ladder (8–160 kbps; stereo ≤ 160) · SBR header, CRC-7 and ancillary-space bitrate adjustment are configurable"
            }
        })
        .size(11.0)
        .color(MUTED),
    );
    format_changed
}

fn taa_decoder_options_ui(ui: &mut egui::Ui, options: &mut TaaDecodeOptions) {
    ui.label(
        RichText::new(
            "Defaults for newly added .taa inputs. Auto follows the stream bitrate: spreading, folding, anti-collapse and short-block post-processing are on at 64/96 kb/s and off above. Profile 3 streams bypass these decoder post-processing stages.",
        )
        .size(11.0)
        .color(MUTED),
    );
    ui.add_space(6.0);
    ui.checkbox(
        &mut options.hole_fill,
        "Fine hole filling (experimental, disabled by default)",
    );
    if options.hole_fill {
        ui.horizontal_wrapped(|ui| {
            setting(ui, "ALPHA", |ui| {
                ui.add(
                    egui::DragValue::new(&mut options.hole_fill_alpha)
                        .range(0.0..=1.0)
                        .speed(0.01)
                        .max_decimals(3),
                );
            });
            ui.add_space(14.0);
            setting(ui, "CUTOFF BAND", |ui| {
                ui.add(
                    egui::DragValue::new(&mut options.hole_fill_cutoff_band)
                        .range(0..=48)
                        .suffix(" band")
                        .speed(1.0),
                );
            });
            ui.add_space(14.0);
            setting(ui, "MAX RUN", |ui| {
                ui.add(
                    egui::DragValue::new(&mut options.hole_fill_max_run)
                        .range(1..=1024)
                        .suffix(" coeffs")
                        .speed(1.0),
                );
            });
            ui.add_space(14.0);
            setting(ui, "DELTA CAP", |ui| {
                ui.add(
                    egui::DragValue::new(&mut options.hole_fill_delta_cap)
                        .range(0.001..=1.0)
                        .speed(0.01)
                        .max_decimals(3),
                );
            });
        });
    }
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        setting(ui, "SPREADING", |ui| {
            let choices = TaaPostMode::ALL.map(|value| (value, value.label()));
            option_combo(
                ui,
                "taa_spread_mode",
                &mut options.spread_mode,
                &choices,
                180.0,
            );
        });
        if options.spread_mode == TaaPostMode::Custom {
            ui.add_space(14.0);
            setting(ui, "LEVEL", |ui| {
                ui.add(
                    egui::DragValue::new(&mut options.spread_level)
                        .range(1..=3)
                        .speed(1.0),
                );
            });
            ui.add_space(14.0);
            setting(ui, "CUTOFF", |ui| {
                ui.add(
                    egui::DragValue::new(&mut options.spread_cutoff_hz)
                        .range(1.0..=24_000.0)
                        .suffix(" Hz")
                        .speed(100.0)
                        .max_decimals(0),
                );
            });
            ui.add_space(14.0);
            setting(ui, "MAX DENSITY", |ui| {
                ui.add(
                    egui::DragValue::new(&mut options.spread_max_density)
                        .range(0.0..=1.0)
                        .speed(0.01)
                        .max_decimals(3),
                );
            });
            ui.add_space(14.0);
            setting(ui, "MIN WIDTH", |ui| {
                ui.add(
                    egui::DragValue::new(&mut options.spread_min_width)
                        .range(1..=1024)
                        .suffix(" bins")
                        .speed(1.0),
                );
            });
            ui.add_space(14.0);
            setting(ui, "MAX |Q|", |ui| {
                ui.add(
                    egui::DragValue::new(&mut options.spread_max_abs)
                        .range(1..=1000)
                        .speed(1.0),
                );
            });
        }
    });
    ui.horizontal_wrapped(|ui| {
        setting(ui, "FOLDING", |ui| {
            let choices = TaaPostMode::ALL.map(|value| (value, value.label()));
            option_combo(ui, "taa_fold_mode", &mut options.fold_mode, &choices, 180.0);
        });
        if options.fold_mode == TaaPostMode::Custom {
            ui.add_space(14.0);
            setting(ui, "ALPHA", |ui| {
                ui.add(
                    egui::DragValue::new(&mut options.fold_alpha)
                        .range(0.001..=1.0)
                        .speed(0.01)
                        .max_decimals(3),
                );
            });
            ui.add_space(14.0);
            setting(ui, "CUTOFF", |ui| {
                ui.add(
                    egui::DragValue::new(&mut options.fold_cutoff_hz)
                        .range(1.0..=24_000.0)
                        .suffix(" Hz")
                        .speed(100.0)
                        .max_decimals(0),
                );
            });
            ui.add_space(14.0);
            setting(ui, "MAX SEARCH", |ui| {
                ui.add(
                    egui::DragValue::new(&mut options.fold_max_search)
                        .range(1..=64)
                        .suffix(" bands")
                        .speed(1.0),
                );
            });
            ui.add_space(14.0);
            setting(ui, "MIN WIDTH", |ui| {
                ui.add(
                    egui::DragValue::new(&mut options.fold_min_width)
                        .range(1..=1024)
                        .suffix(" bins")
                        .speed(1.0),
                );
            });
        }
    });
    ui.horizontal_wrapped(|ui| {
        setting(ui, "ANTI-COLLAPSE", |ui| {
            let choices = TaaPostMode::ALL.map(|value| (value, value.label()));
            option_combo(
                ui,
                "taa_anti_collapse_mode",
                &mut options.anti_collapse_mode,
                &choices,
                180.0,
            );
        });
        if options.anti_collapse_mode == TaaPostMode::Custom {
            ui.add_space(14.0);
            setting(ui, "ALPHA", |ui| {
                ui.add(
                    egui::DragValue::new(&mut options.anti_collapse_alpha)
                        .range(0.001..=1.0)
                        .speed(0.01)
                        .max_decimals(3),
                );
            });
            ui.add_space(14.0);
            setting(ui, "CUTOFF", |ui| {
                ui.add(
                    egui::DragValue::new(&mut options.anti_collapse_cutoff_hz)
                        .range(1.0..=24_000.0)
                        .suffix(" Hz")
                        .speed(100.0)
                        .max_decimals(0),
                );
            });
            ui.add_space(14.0);
            setting(ui, "MIN WIDTH", |ui| {
                ui.add(
                    egui::DragValue::new(&mut options.anti_collapse_min_width)
                        .range(1..=1024)
                        .suffix(" bins")
                        .speed(1.0),
                );
            });
        }
    });
    ui.horizontal_wrapped(|ui| {
        setting(ui, "SHORT-BLOCK SPREAD/FOLD", |ui| {
            let choices = TaaAutoBool::ALL.map(|value| (value, value.label()));
            option_combo(
                ui,
                "taa_short_post",
                &mut options.short_post,
                &choices,
                180.0,
            );
        });
    });
    ui.label(
        RichText::new(
            "Spreading rotates sparse high bands; folding fills zero-bit bands; anti-collapse fills collapsed short windows; hole filling fills short zero runs between non-zero coefficients.",
        )
        .size(11.0)
        .color(MUTED),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balrogg_compression_is_disabled_by_default() {
        let settings = CodecOptions::default();

        assert!(!settings.balrogg_mp3);
        assert!(!settings.balrogg_opus);
        assert!(!settings.balrogg_vorbis);
    }

    #[test]
    fn taa_defaults_match_the_encoder_recommendations() {
        let settings = CodecOptions::default();

        assert!(settings.taa.block_switching);
        assert!(settings.taa.stereo_ms);
        assert!(!settings.taa.pns);
        assert!(settings.taa.intensity_stereo);
        assert_eq!(settings.taa.spectral_tilt, None);
        assert_eq!(settings.taa.shape_smoothing, TaaShapeSmoothing::Auto);
        assert!(settings.taa.per_band);
        assert!(settings.taa.tns);
        assert!(!settings.taa.pvq);
        assert!(!settings.taa.reservoir);
        assert!(!settings.taa.lightweight);
        assert!(!settings.taa.parametric_stereo);
        assert!(!settings.taa.sbr);
        assert!(!settings.taa_decode.hole_fill);
        assert_eq!(settings.taa_decode.spread_mode, TaaPostMode::Auto);
        assert_eq!(settings.taa_decode.fold_mode, TaaPostMode::Auto);
        assert_eq!(settings.taa_decode.anti_collapse_mode, TaaPostMode::Auto);
        assert_eq!(settings.taa_decode.short_post, TaaAutoBool::Auto);
        assert_eq!(default_bitrate("TAA"), 128);
        assert_eq!(default_quality("TAA"), "Standard · 128 kbps");
    }

    #[test]
    fn taa_profile_summaries_include_parametric_stereo_and_sbr() {
        let mut settings = CodecOptions::default();
        let item = |settings: &CodecOptions| AudioItem {
            path: PathBuf::new(),
            relative_dir: None,
            name: "sample.wav".into(),
            format: "TAA".into(),
            quality: "Low · 64 kbps".into(),
            status: "Queued".into(),
            progress: 0.0,
            progress_indeterminate: false,
            stage: String::new(),
            custom: false,
            bitrate: "128".into(),
            aac_profile: String::new(),
            aac_mode: String::new(),
            celt_container: CELT_CONTAINERS[0].into(),
            celt_channels: CELT_CHANNELS[0].into(),
            celt_frame: CELT_FRAME_SIZES[0].into(),
            celt_vbr: CELT_BITRATE_MODES[0].into(),
            settings: settings.clone(),
        };

        settings.taa.parametric_stereo = true;
        let summary = codec_settings_summary(&item(&settings)).unwrap();
        assert!(summary.contains("profile 4 parametric stereo"));

        settings.taa.parametric_stereo = false;
        settings.taa.sbr = true;
        let summary = codec_settings_summary(&item(&settings)).unwrap();
        assert!(summary.contains("profile 5 SBR"));
    }

    #[test]
    fn added_items_keep_the_format_and_quality_selected_at_addition() {
        let root = std::env::temp_dir().join(format!("tems-queue-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let first = root.join("first.wav");
        let second = root.join("second.wav");
        std::fs::write(&first, []).unwrap();
        std::fs::write(&second, []).unwrap();

        let mut app = App::default();
        app.add_paths(vec![first.clone()]);
        app.output_format = "FLAC".into();
        app.quality = default_quality("FLAC").into();
        app.add_paths(vec![second.clone()]);

        assert_eq!(app.items[0].format, "MP3");
        assert_eq!(app.items[0].quality, default_quality("MP3"));
        assert_eq!(app.items[1].format, "FLAC");
        assert_eq!(app.items[1].quality, default_quality("FLAC"));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn items_added_during_conversion_are_queued_with_current_settings() {
        let root = std::env::temp_dir().join(format!("tems-queue-live-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("added.wav");
        std::fs::write(&path, []).unwrap();

        let mut app = App::default();
        app.output_dir = "/old/output".into();
        app.preserve_structure = false;
        app.delete_source = true;
        app.is_converting = true;
        app.queue = Some(Arc::new(WorkQueue::new(VecDeque::new())));

        app.output_format = "FLAC".into();
        app.quality = default_quality("FLAC").into();
        app.output_dir = "/new/output".into();
        app.preserve_structure = true;
        app.delete_source = false;
        app.add_paths(vec![path.clone()]);

        let queue = app.queue.as_ref().unwrap();
        let cancel = AtomicBool::new(false);
        let task = queue.pop(&cancel).expect("new item should be queued");
        assert_eq!(task.index, 0);
        assert_eq!(task.item.format, "FLAC");
        assert_eq!(task.item.quality, default_quality("FLAC"));
        assert_eq!(task.output_dir, "/new/output");
        assert!(task.preserve_structure);
        assert!(!task.delete_source);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn aac_fdk_items_keep_their_profile_and_mode() {
        let mut item = AudioItem {
            path: PathBuf::new(),
            relative_dir: None,
            name: "sample.wav".into(),
            format: "AAC FDK".into(),
            quality: "High · 192 kbps".into(),
            status: "Queued".into(),
            progress: 0.0,
            progress_indeterminate: false,
            stage: String::new(),
            custom: false,
            bitrate: "192".into(),
            aac_profile: "HE-AAC v2".into(),
            aac_mode: "CBR".into(),
            celt_container: CELT_CONTAINERS[0].into(),
            celt_channels: CELT_CHANNELS[0].into(),
            celt_frame: CELT_FRAME_SIZES[3].into(),
            celt_vbr: CELT_BITRATE_MODES[0].into(),
            settings: CodecOptions::default(),
        };
        assert!(supports_custom_bitrate(&item));
        assert_eq!(
            aac_fdk_item_quality(&item),
            "HE-AAC v2 · CBR · High · 192 kbps"
        );

        item.custom = true;
        item.bitrate = "256".into();
        assert_eq!(
            aac_fdk_item_quality(&item),
            "HE-AAC v2 · CBR · Custom · 256 kbps"
        );

        item.aac_mode = "VBR High".into();
        assert!(!supports_custom_bitrate(&item));
        assert_eq!(aac_fdk_item_quality(&item), "HE-AAC v2 · VBR High");
    }

    #[test]
    fn tems_mp3_options_select_mp3pro_bitrate_ladder_and_summary() {
        let mut settings = CodecOptions::default();
        assert_eq!(
            quality_options("MP3 (TeMS)", &settings.tems_mp3)[2],
            "High · 256 kbps"
        );
        assert_eq!(
            default_quality_with_options("MP3 (TeMS)", &settings.tems_mp3),
            "High · 256 kbps"
        );

        settings.tems_mp3 = TemsMp3Options {
            format: TemsMp3Format::Mp3Pro,
            stereo_mode: TemsMp3StereoMode::JointStereo,
            quality: TemsMp3Quality::Fast,
            enable_info_frame: true,
            mp3pro_header_every_frame: true,
            mp3pro_crc_enabled: false,
            auto_adjust_bitrate: false,
        };
        assert_eq!(
            quality_options("MP3 (TeMS)", &settings.tems_mp3)[2],
            "High · 96 kbps"
        );
        assert_eq!(
            default_quality_with_options("MP3 (TeMS)", &settings.tems_mp3),
            "High · 96 kbps"
        );
        assert_eq!(
            default_bitrate_with_options("MP3 (TeMS)", &settings.tems_mp3),
            96
        );
        assert_eq!(
            default_bitrate_with_options("MP3 (TeMS)", &TemsMp3Options::default()),
            256
        );

        let item = AudioItem {
            path: PathBuf::new(),
            relative_dir: None,
            name: "sample.wav".into(),
            format: "MP3 (TeMS)".into(),
            quality: "High · 96 kbps".into(),
            status: "Queued".into(),
            progress: 0.0,
            progress_indeterminate: false,
            stage: String::new(),
            custom: false,
            bitrate: "256".into(),
            aac_profile: audio::AAC_FDK_PROFILES[0].into(),
            aac_mode: audio::AAC_FDK_MODES[0].into(),
            celt_container: CELT_CONTAINERS[0].into(),
            celt_channels: CELT_CHANNELS[0].into(),
            celt_frame: CELT_FRAME_SIZES[3].into(),
            celt_vbr: CELT_BITRATE_MODES[0].into(),
            settings,
        };
        let summary = codec_settings_summary(&item).unwrap();
        assert!(summary.contains("mp3PRO"));
        assert!(summary.contains("High · 96 kbps"));
        assert!(summary.contains("Joint stereo"));
        assert!(summary.contains("quality Fast"));
        assert!(summary.contains("Info/Xing frame"));
        assert!(summary.contains("SBR header every frame"));
        assert!(summary.contains("SBR CRC off"));
        assert!(summary.contains("fixed bitrate"));
    }
}
