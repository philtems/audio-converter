//! Golden-vector test for the LAME 4.1 psychoacoustic port.
//!
//! The fixture under `tests/data/` was generated from an instrumented build of
//! LAME 4.1 (`libmp3lame/quantize.c` dumping `L3psycho_anal_vbr()`'s bands) on
//! the bundled deterministic PCM input (10 frames stereo interleaved; this
//! fixture reads the left channel). LAME's 128 kbit/s preset scales its input
//! by 0.95, so the reference test applies the same gain to the PCM samples.

use tems_mp3::mp3core::psy_lame::{LameChannelMode, LamePsy, LamePsyParams};

const PCM: &[u8] = include_bytes!("data/input_10f_44100_mono.pcm");
const GOLDEN: &str = include_str!("data/lame_mono44100_128_golden.txt");

#[derive(Debug)]
struct Golden {
    frame: usize,
    gr: usize,
    ch: usize,
    bt: i32,
    pe: f32,
    en_l: Vec<f32>,
    th_l: Vec<f32>,
    en_s: Vec<f32>,
    th_s: Vec<f32>,
}

fn parse_golden(text: &str) -> Vec<Golden> {
    let mut recs = Vec::new();
    let mut lines = text.lines();
    while let Some(l) = lines.next() {
        if !l.starts_with("G ") {
            continue;
        }
        let kv = |k: &str| -> String {
            l.split_whitespace()
                .find_map(|p| p.strip_prefix(k))
                .unwrap_or("")
                .to_string()
        };
        let frame: usize = kv("frame=").parse().unwrap();
        let gr: usize = kv("gr=").parse().unwrap();
        let ch: usize = kv("ch=").parse().unwrap();
        let bt: i32 = kv("bt=").parse().unwrap();
        let pe: f32 = kv("pe=").parse().unwrap();
        let parse = |s: &str| -> Vec<f32> {
            s.split_whitespace()
                .skip(1)
                .map(|v| v.parse().unwrap())
                .collect()
        };
        let en_l = parse(lines.next().unwrap());
        let th_l = parse(lines.next().unwrap());
        let en_s = parse(lines.next().unwrap());
        let th_s = parse(lines.next().unwrap());
        let _xmin = lines.next();
        recs.push(Golden {
            frame,
            gr,
            ch,
            bt,
            pe,
            en_l,
            th_l,
            en_s,
            th_s,
        });
    }
    recs
}

#[test]
fn lame_model_matches_reference_vectors() {
    let pcm: Vec<i16> = PCM
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect();
    let golden = parse_golden(GOLDEN);
    let mut psy = LamePsy::new(LamePsyParams::new(44_100, 1, LameChannelMode::Mono));
    let n = pcm.len();

    let mut max_rel_en_th = 0.0f64;
    let mut max_pe_diff = 0.0f32;

    let mut pefirbuf = [700.0f32 * 2.0; 19];
    const FIRCOEF: [f32; 9] = [
        -0.020_788_7 * 5.0,
        -0.037_841_3 * 5.0,
        -0.043_247_2 * 5.0,
        -0.031_183 * 5.0,
        7.796_09e-18 * 5.0,
        0.046_774_5 * 5.0,
        0.100_91 * 5.0,
        0.151_365 * 5.0,
        0.187_098 * 5.0,
    ];

    for frame in 0..=8usize {
        // Reconstruct the centered frame buffer LAME's `run_psymodel` sees:
        // the encoder input pointer has 528 samples of encoder delay, and the
        // FFT window extends 224 samples before / 800 after each granule.
        let mut inbuf = vec![0.0f32; 1904];
        for (i, slot) in inbuf.iter_mut().enumerate() {
            let idx = frame as isize * 1152 + i as isize - 528;
            *slot = if idx >= 0 && (idx as usize) < n {
                pcm[idx as usize] as f32 * 0.95
            } else {
                0.0
            };
        }
        let mut res = psy.analyze_frame([&inbuf, &inbuf]);

        // LAME's smooth_pe(): the dumped `pe` is the smoothed value the CBR
        // loop consumes, not the raw pecalc output.
        for i in 0..18 {
            pefirbuf[i] = pefirbuf[i + 1];
        }
        pefirbuf[18] = res[0].pe[0] + res[1].pe[0];
        let mut f = pefirbuf[9];
        for i in 0..9 {
            f += (pefirbuf[i] + pefirbuf[18 - i]) * FIRCOEF[i];
        }
        if f > 0.0 {
            let scale = (670.0 * 5.0 * 2.0) / f;
            res[0].pe[0] *= scale;
            res[1].pe[0] *= scale;
        }

        for gr in 0..2 {
            let g = golden
                .iter()
                .find(|g| g.frame == frame && g.gr == gr && g.ch == 0)
                .unwrap();
            assert_eq!(
                res[gr].blocktype_d[0], g.bt,
                "block type mismatch at frame {frame} gr {gr}"
            );
            let pe_diff = (res[gr].pe[0] - g.pe).abs();
            max_pe_diff = max_pe_diff.max(pe_diff);
            assert!(
                pe_diff < 0.5,
                "PE mismatch at frame {frame} gr {gr}: ours={} golden={}",
                res[gr].pe[0],
                g.pe
            );

            let rr = &res[gr].masking_ratio[0];
            for i in 0..22 {
                for (o, gv) in [(rr.en.l[i], g.en_l[i]), (rr.thm.l[i], g.th_l[i])] {
                    let rel = ((o - gv).abs() / gv.abs().max(1e-30)) as f64;
                    max_rel_en_th = max_rel_en_th.max(rel);
                    assert!(
                        rel < 0.01,
                        "long-band mismatch at frame {frame} gr {gr} band {i}: ours={o} golden={gv}"
                    );
                }
            }
            for sfb in 0..13 {
                for b in 0..3 {
                    let k = sfb * 3 + b;
                    for (o, gv) in [(rr.en.s[sfb][b], g.en_s[k]), (rr.thm.s[sfb][b], g.th_s[k])] {
                        let rel = ((o - gv).abs() / gv.abs().max(1e-30)) as f64;
                        max_rel_en_th = max_rel_en_th.max(rel);
                        assert!(
                            rel < 0.01,
                            "short-band mismatch at frame {frame} gr {gr} sfb {sfb} win {b}: ours={o} golden={gv}"
                        );
                    }
                }
            }
        }
    }
    eprintln!("LAME golden: max_rel={max_rel_en_th:e}, max_pe_diff={max_pe_diff}");
}
