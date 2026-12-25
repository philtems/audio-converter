# TeMS Audio Converter

![Version](https://img.shields.io/badge/version-1.0.0-blue)
![Rust](https://img.shields.io/badge/Rust-2021-orange?logo=rust)
![Platforms](https://img.shields.io/badge/platforms-Linux%20%7C%20Windows%20%7C%20macOS-lightgrey)

**Simple, powerful audio conversion.**  
A desktop batch audio converter written in Rust, with a clean graphical interface and an unusually broad set of pure-Rust encoders and decoders.

Author: **Philippe TEMESI** — [tems.be](https://www.tems.be)

---

## Features

- **Batch conversion queue** — add single files or entire folders; each queue entry keeps its own format, quality and options.
- **Per-file settings** — choose a different output format, quality preset, or custom bitrate for any file before starting.
- **Parallel processing** — files are converted across all available CPU cores. VQF runs one file at a time because its encoder already parallelizes internally.
- **Folder handling** — optional recursive scanning, optional preservation of the source folder structure in a custom output folder, or output next to the source files.
- **Progress and control** — per-file progress with conversion stages, stop/pause and resume, and optional deletion of source files after a successful conversion.
- **Built-in codec reference** — a *Codecs info* window lists supported formats and their characteristics.
- **Wide codec coverage** — MP3, mp3PRO, AAC, HE-AAC, FLAC, ALAC, Vorbis, Opus, CELT, OAC, AC-3, DTS, OptimFROG, TTA, Shorten, Bonk, VQF, RealAudio, game formats and many more.
- **Advanced encoder controls** — AAC FDK profiles and VBR modes, Opus/OAC tuning, CELT container and frame options, TAA profiles 0–5, configurable TeMS MP3/mp3PRO settings, FLAC compression levels and bit depths, and more.
- **Optional Balrogg compression** — archive MP3, Opus and Vorbis output with Balrogg (`.blr`).
- **Audio-only extraction** — decode the audio track from media containers (AVI, MOV, FLV, MKV, WebM, RealMedia, etc.); video tracks are ignored.

## Screenshots

> Screenshots can be added here. The UI can also capture itself to a PNG with:
>
> ```bash
> tems-audio-converter --screenshot screenshot.png
> ```

## Supported formats

### Input / decoding

| Format | Extensions | Notes |
| --- | --- | --- |
| MP3 / mp3PRO | `.mp3`, `.mpga` | Decoded by the TeMS MP3 decoder, including SBR synthesis |
| AAC / ALAC / M4A | `.aac`, `.m4a`, `.mp4`, `.latm`, `.loas` | ADTS, LATM/LOAS and CRC-protected streams |
| FLAC | `.flac` | Lossless |
| WAV / AIFF / CAF | `.wav`, `.aif`, `.aiff`, `.aifc`, `.aiff-c`, `.caf` | Uncompressed PCM and variants |
| Ogg Vorbis / Opus / Speex / CELT | `.ogg`, `.oga`, `.opus`, `.spx`, `.celt` | Ogg Vorbis, Opus (including WebM), Speex, Ogg CELT |
| OAC | `.oac` | Experimental Ogg-mapped audio codec |
| WavPack / APE / Musepack | `.wv`, `.ape`, `.mpc` | Lossless or lossy depending on the stream |
| VQF / TwinVQ | `.vqf` | Legacy lossy format |
| Bonk | `.bonk` | Lossy or lossless |
| AC-3 / E-AC-3 / AC-4 / DTS | `.ac3`, `.eac3`, `.ac4`, `.dts`, `.dtshd` | Surround formats |
| MP1 / MP2 | `.mp1`, `.mp2` | MPEG audio layers |
| WMA / ASF | `.wma`, `.asf` | Depends on the contained codec |
| RealMedia / RealAudio | `.ra`, `.rm`, `.rmvb` | Cook, Sipro, ATRAC3, AAC, RealAudio 1.0/2.0 and RealAudio lossless |
| TTA / Shorten | `.tta`, `.shn` | Lossless |
| OptimFROG | `.ofr`, `.ofs` | Lossless, all modes |
| TAA | `.taa` | TeMS Advanced Audio |
| Telephony / voice | `.gsm`, `.g711`, `.pcmu`, `.pcma`, `.ulaw`, `.alaw`, `.g722`, `.g723`, `.g7231`, `.g728`, `.g729`, `.ilbc` | GSM, G.711, G.722, G.723.1, G.728, G.729, iLBC |
| MIDI | `.mid`, `.midi` | Rendered to audio during conversion |
| DSD | `.dsf`, `.dff` | Converted to PCM |
| Media containers | `.avi`, `.mov`, `.flv`, `.mkv`, `.webm` | Audio track decoded; video ignored |
| Game / legacy | `.viv`, `.smk`, `.bik`, `.bk2`, `.rpl`, `.bmv`, `.fst`, `.gdv`, `.vmd`, `.vx`, `.q`, `.rbt`, `.seq`, `.dtv`, `.avc`, `.vb`, `.vbc`, `.fcp`, `.son`, `.san`, `.snm`, `.imc` | Siren, Indeo, Bink, Smacker, Duck/On2, game audio codecs, etc. |

### Output / encoding

| Format | Extension | Highlights |
| --- | --- | --- |
| MP3 | `.mp3` | Adjustable bitrate; optional Balrogg compression (`.blr`) |
| MP3 (TeMS) | `.mp3` | Layer III or mp3PRO, stereo mode, quality presets, Info/Xing frame, SBR header/CRC options |
| AAC | `.aac` | Adjustable bitrate |
| AAC FDK | `.aac` | Profiles: AAC-LC, HE-AAC, HE-AAC v2, AAC-LD, AAC-ELD, MPEG-2 AAC-LC/HE-AAC; CBR or five VBR modes; advanced controls |
| M4A | `.m4a` | AAC in M4A |
| OGG Vorbis | `.ogg` | Q0–Q10, managed ABR/CBR, lowpass and coupling controls; optional Balrogg compression |
| Opus | `.opus` | Application mode, CBR/VBR, complexity, 2.5–60 ms frames, bandwidth, signal hint, FEC, DTX; optional Balrogg compression |
| OAC | `.oac` | Experimental Ogg mapping; application, CBR/VBR, complexity, frames, bandwidth, FEC, packet loss, ambisonics |
| FLAC | `.flac` | Levels 0–8, 16/24-bit output |
| FLAC (rivet-lossless) | `.flac` | Fast/Default/Best levels, 16/24-bit, configurable thread count |
| ALAC (rivet-lossless) | `.caf` | 16/20/24/32-bit, configurable thread count, Core Audio Format |
| WAV / AIFF | `.wav`, `.aiff` | Uncompressed PCM |
| CELT | `.ogg` / `.celt` | Ogg or raw stream, mono/stereo, 2.5/5/10/20 ms frames, CBR/VBR |
| TAA | `.taa` | 44.1/48 kHz, mono/stereo, CBR 64–384 kbps, profiles 0–5, advanced tuning |
| Bonk | `.bonk` | Lossy or lossless; quantization, down-sampling, predictor order, M/S stereo, packet size, comment |
| VQF | `.vqf` | Presets from voice to high-quality stereo; advanced window/headroom controls *(experimental alpha)* |
| OptimFROG | `.ofr` | 15 compression presets, 8/16/24/32-bit PCM, encoder metadata controls |
| TTA / Shorten | `.tta`, `.shn` | Lossless |
| Cook | `.ra` | 32/64/96 kbps, stereo 44.1 kHz |
| ADPCM | `.wav` / `.flv` | MS ADPCM, IMA ADPCM, FLV ADPCM |
| Bink Audio | `.bik` | RDFT audio in a Bink container |
| AC-3 / E-AC-3 / DTS | `.ac3`, `.eac3`, `.dts` | Stereo output, adjustable bitrate |
| MP1 / MP2 | `.mp1`, `.mp2` | Stereo, adjustable bitrate |
| Speex | `.spx` | Adjustable bitrate |
| Voice codecs | various | GSM, G.711 µ-law/A-law, G.722, G.723.1, G.728, G.729, iLBC |

## Download

Prebuilt executables are available in the repository under [`Binaries/`](Binaries):

- [`Binaries/Linux/tems-audio-converter`](Binaries/Linux/tems-audio-converter)
- [`Binaries/Windows/tems-audio-converter.exe`](Binaries/Windows/tems-audio-converter.exe)
- [`Binaries/Apple/silicon/tems-audio-converter`](Binaries/Apple/silicon/tems-audio-converter) (Apple Silicon)
- [`Binaries/Apple/Intel/tems-audio-converter`](Binaries/Apple/Intel/tems-audio-converter) (Intel Mac)

On Linux, make sure the binary is executable:

```bash
chmod +x Binaries/Linux/tems-audio-converter
./Binaries/Linux/tems-audio-converter
```

## Usage

1. Launch **TeMS Audio Converter**.
2. Add audio files or a folder with **Add files** / **Add folder**. Enable **Include subfolders** to scan folders recursively.
3. Choose the default **New file format** and **New file quality** for newly added files.
4. Optionally pick an **Output folder** (or keep *Same as source*), choose whether to preserve the folder structure, and whether to delete source files after a successful conversion.
5. Adjust format-specific options if needed (AAC FDK, Opus, OAC, Vorbis, FLAC, CELT, TAA, Bonk, VQF, OptimFROG, TeMS MP3, …).
6. Review the queue: each row can use a custom bitrate where supported, or be removed before conversion.
7. Press **Start**. Use **Stop** to cancel; paused files can be converted later by pressing **Start** again.

The **Codecs info** button in the top bar opens a reference of all supported formats.

## Building from source

### Prerequisites

- A recent stable [Rust toolchain](https://rustup.rs/) (edition 2021)
- Git (required to fetch the `rivet-lossless` dependency; `.cargo/config.toml` enables `git-fetch-with-cli`)
- On Linux: a C compiler, `pkg-config`, and X11/Wayland/OpenGL development libraries. For example on Debian/Ubuntu:

  ```bash
  sudo apt install build-essential pkg-config libxkbcommon-dev libwayland-dev \
    libx11-dev libxcb1-dev libgl1-mesa-dev
  ```

- On macOS: Xcode Command Line Tools (`xcode-select --install`). The Carbon, ColorSync and CoreServices frameworks are linked automatically.
- On Windows: the MSVC toolchain (`rustup default stable-msvc`).

### Build

```bash
git clone <repository-url>
cd audio-converter
cargo build --release
```

The release binary is written to:

```text
target/release/tems-audio-converter        # Linux / macOS
target\release\tems-audio-converter.exe    # Windows
```

Release builds use size-optimized settings (LTO, single codegen unit, `opt-level = "s"`, stripped symbols, abort on panic), while Vorbis hot paths stay at `opt-level = 3`.

### Run

```bash
cargo run --release
```

### Tests

```bash
cargo test
```

Tests for the individual codec crates live in their respective directories under `crates/`.

## Project structure

```text
.
├── Cargo.toml            # Application crate and release profile
├── src/
│   ├── main.rs           # egui/eframe desktop UI, queue and worker pool
│   ├── audio.rs          # Decoding/encoding orchestration per format
│   ├── codec_options.rs  # Typed options for every encoder
│   ├── codec_support.rs  # Additional encoders/decoders and format helpers
│   ├── dsd.rs            # DSD (.dsf/.dff) decoding
│   ├── nihav.rs          # NihAV-backed formats and encoders
│   └── realmedia.rs      # RealMedia / RealAudio support
├── crates/
│   ├── balrogg/          # Pure-Rust Balrogg compression (Opus, MP3, Vorbis)
│   ├── bonk/             # Bonk encoder/decoder
│   ├── celt-rs/          # CELT encoder/decoder and Ogg container
│   ├── nihav/            # Vendored NihAV codec/container modules
│   ├── oac/              # OAC encoder/decoder
│   ├── openfrog/         # OptimFROG (.ofr/.ofs) encoder/decoder
│   ├── oxideav-celt/     # CELT reference implementation used by the codec stack
│   ├── taa/              # TeMS Advanced Audio (.taa) codec
│   ├── tems-mp3/         # TeMS MP3 / mp3PRO codec
│   └── vqf-rs/           # TwinVQ/VQF codec (vqf-rs)
└── Binaries/             # Prebuilt executables for Linux, Windows and macOS
```

## Developer notes

- **Screenshot automation:** running the app with `--screenshot <path>` captures the main window to a PNG after a short delay and exits.
- **Output naming:** output files are written next to the source files by default, or into the selected output folder. When a custom folder is selected and *Keep the original folder structure* is enabled, subfolders relative to each added folder are recreated.
- **Encoder concurrency:** most formats run in parallel across CPU cores; VQF files are serialized because the VQF encoder already uses Rayon internally.
- **Balrogg:** enabling Balrogg compression for MP3, Opus or Vorbis produces a `.blr` archive next to the output and removes the intermediate encoded file.

## Credits and license

Created by **Philippe TEMESI** — [tems.be](https://www.tems.be).

This application crate does not declare a license in its `Cargo.toml`; the bundled crates and dependencies carry their own licenses, including:

- NihAV modules: **AGPL-3.0** — redistributing a build that includes them requires complying with that license.
- Balrogg: **GPL-3.0-only**
- TAA and Bonk: **GPL-2.0-or-later**
- CELT (`celt-rs`): **BSD-2-Clause**
- OAC: **BSD-3-Clause**
- OptimFROG (`openfrog`): **MIT**
- TeMS MP3: **MIT AND LGPL-2.0-or-later**
- VQF (`twinvq`): **LGPL-2.1-or-later**
- Other dependencies retain their respective licenses as listed in `Cargo.toml` and `Cargo.lock`.
