# Local patch: cached/FFT forward MDCT

This directory is a vendored copy of `oxideav-celt` 0.1.16 (MIT), wired in
through `[patch.crates-io]` in the workspace `Cargo.toml`.

## Problem

The reference encoder's forward transform (`ref_encode::forward_freq`)
called `mdct::mdct_naive_f32`, whose inner loop evaluates
`cos((pi/N)(t + 1/2 + N/2)(k + 1/2))` for every `(k, t)` pair. At the
standard 20 ms frame size (N = 960, stereo) that is ~3.7 million `cos()`
calls per frame, 50 times per second — the encode ran at ~0.18x realtime
(~114 ms per frame, about 23 minutes for a 4-minute track).

The decoder in the same crate already cached the identical cosine basis
in `imdct_cached_f32`; only the encoder re-derived it.

## Change 1: cached basis (src/mdct.rs)

`mdct_cached_f32` reuses the existing `imdct_basis` cache. The same
`f64` factors are accumulated in the same per-`k` order over `t`, so the
output is bit-identical to `mdct_naive_f32`. Sizes outside the cache
allowlist (custom modes) still fall back to the direct loop.
`MdctAnalysis::frame` / `frame_short` also use it.

## Change 2: FFT fast path (src/mdct.rs, Cargo.toml)

`mdct_fft_f32` computes the same transform in `O(N log N)` with
`rustfft`: a `4*N`-point complex FFT of the zero-padded frame, sampled
at bins `m = 2k + 1`, rotated by `beta_m = pi*(N+1)*m/(4N)` and scaled
by `4/N`. Plans are cached per size in a process-wide map. This is the
same transform up to `f32` rounding (89.6 dB SNR vs the direct form).

`forward_mdct_f32` is the default entry point: it tries the FFT and
falls back to `mdct_cached_f32` (and thus, for exotic geometries, to
the direct form) if planning fails.

- `src/ref_encode.rs`: `forward_freq` uses `forward_mdct_f32`.
- `src/mdct.rs`: `MdctAnalysis::frame` / `frame_short` use it too.
- `src/lib.rs`: re-exports `mdct_fft_f32` and `forward_mdct_f32`.
- Tests `mdct_cached_is_bit_identical_to_naive` and
  `mdct_fft_matches_naive` pin both paths.

## Result

Measured on 30 s of stereo signal, 960-sample frames, 128 kbps
(`opt-level="s"` + LTO, the application's release profile):

| Version | ms per frame | Realtime factor | 4-minute track |
|---|---:|---:|---:|
| 0.1.16, unpatched | 114 | 0.18x | ~23 min |
| cached basis | 13.5 | 1.5x | ~2.7 min |
| **cached + FFT** | **6.8** | **2.9x** | **~1.4 min** |

With `opt-level=3` the FFT path reaches 6.1 ms/frame (3.3x realtime).
The MDCT alone drops from 2.06 ms to 0.045 ms per call (~46x).

## Quality / bit-exactness

The cached path is bit-identical to the original encoder. The FFT path
is not: on a 1500-frame test, 19 packets differ (rounding at decision
boundaries). Decoded audio differs from the original encoder by 59.5 dB
SNR (max sample difference 1.7e-2), and both decode to the same 21.78 dB
SNR against the input. Quality is unchanged; only refactor-level
bit-exactness is lost, so tests that assert encoded-byte equality need
tolerance instead.

## Change 3: encoding state / progress reporting (src/codec.rs)

The registry `Encoder` trait has no progress hook, and the streaming
encoder cannot know the input length up front. `CeltEncoder` now
exposes an additive, progress-aware API:

* `set_total_samples(n)` declares the expected input length (samples
  per channel) so a percentage can be computed;
* `send_frame_with_progress(frame, &mut callback)` and
  `flush_with_progress(&mut callback)` report an `EncodeProgress`
  snapshot after every encoded frame and at each state change;
* `progress()` returns the current snapshot at any time;
* `make_encoder_typed(params)` returns the concrete `CeltEncoder`
  (the existing `make_encoder` still returns `Box<dyn Encoder>`).

`EncodePhase` reports `Buffering` / `Encoding` / `Flushing` /
`Finished`; `EncodeProgress` carries the frame, sample and byte
counts plus the optional declared total, and `fraction()` yields the
same value as `Some(f32)` in `[0, 1]`. Counts are monotonic and
`samples_done` is clamped to the declared total, including the
zero-padded final frame. The callback runs synchronously on the
encoding thread, so the application's existing stage/fraction channel
can consume it directly.

The GUI wires this through `codec_support::encode_celt_ogg`, which
now feeds the converter's progress callback with "Encoding CELT" /
"Finalizing CELT" stages and a real percentage.

## Remaining cost

At 6.8 ms per 20 ms frame, the encoder is now dominated by the pitch
search, allocation and band walk rather than the transforms. Further
gains would need profiling there (and/or lowering `search_effort`).

The local patch can be dropped once the fixes land in
<https://github.com/OxideAV/oxideav-celt>.
