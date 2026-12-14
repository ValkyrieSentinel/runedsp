//! Tests for the colour and movement effects (drive, crush, chorus,
//! flanger, phaser, auto filter, tremolo, tape) as they run in a chain.

use super::*;

const FS: f64 = 48_000.0;
const NEW_KINDS: [FxKind; 8] = [
    FxKind::Drive,
    FxKind::Crush,
    FxKind::Chorus,
    FxKind::Flanger,
    FxKind::Phaser,
    FxKind::AutoFilter,
    FxKind::Tremolo,
    FxKind::Tape,
];

fn sine_at(freq: f64, amp: f32, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|i| (2.0 * std::f64::consts::PI * freq * i as f64 / FS).sin() as f32 * amp)
        .collect()
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

fn db(a: f32, b: f32) -> f32 {
    20.0 * (a / b).log10()
}

fn max_step(x: &[f32]) -> f32 {
    x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
}

/// Strength of `freq` in `x` (a single DFT bin), as amplitude.
fn tone(x: &[f32], freq: f64) -> f32 {
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (i, v) in x.iter().enumerate() {
        let w = 2.0 * std::f64::consts::PI * freq * i as f64 / FS;
        re += *v as f64 * w.cos();
        im += *v as f64 * w.sin();
    }
    (2.0 * (re * re + im * im).sqrt() / x.len() as f64) as f32
}

fn slot(kind: FxKind, settings: &[(&str, &str)]) -> FxChainControls {
    let c = FxChainControls::default();
    let s = c.slot(0).unwrap();
    s.set_kind(Some(kind));
    for (id, v) in settings {
        s.set_text(id, v).unwrap_or_else(|e| panic!("{kind:?} {id}: {e}"));
    }
    c
}

/// Runs a stereo input through the chain in 256-frame blocks; `beat0` is the
/// song position at the start, or None for stopped.
fn run_stereo(c: &FxChainControls, beat0: Option<f64>, l: &[f32], r: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let mut chain = FxChain::new(256);
    let (mut l, mut r) = (l.to_vec(), r.to_vec());
    let tempo = 120.0;
    for (k, (cl, cr)) in l.chunks_mut(256).zip(r.chunks_mut(256)).enumerate() {
        let beat = beat0.map(|b| b + (k * 256) as f64 / FS * tempo / 60.0);
        chain.process_at(c, &FxClock { fs: FS, tempo, beat }, cl, cr);
    }
    (l, r)
}

fn run(c: &FxChainControls, input: &[f32]) -> (Vec<f32>, Vec<f32>) {
    run_stereo(c, None, input, input)
}

#[test]
fn every_new_effect_is_listed_and_round_trips_its_id() {
    for k in NEW_KINDS {
        assert!(FxKind::ALL.contains(&k));
        assert_eq!(FxKind::from_id(k.id()), Ok(k));
        assert_eq!(FxKind::from_code(k.code()), Some(k));
        assert!(k.params().len() <= MAX_FX_PARAMS, "{k:?} has too many parameters");
        for (i, p) in k.params().iter().enumerate() {
            assert!(k.params()[i + 1..].iter().all(|q| q.id != p.id), "{k:?} repeats {}", p.id);
            assert!(p.min <= p.default && p.default <= p.max, "{k:?} {}", p.id);
        }
    }
}

#[test]
fn silence_stays_silent() {
    let input = vec![0.0f32; 48_000];
    for k in NEW_KINDS {
        let (l, r) = run(&slot(k, &[]), &input);
        assert!(l.iter().chain(&r).all(|v| v.abs() < 1e-9), "{k:?} made sound from silence");
    }
}

#[test]
fn every_setting_at_its_ends_stays_finite_and_bounded() {
    let input: Vec<f32> = sine_at(110.0, 0.9, 24_000).iter().zip(sine_at(3_300.0, 0.3, 24_000)).map(|(a, b)| a + b).collect();
    for k in NEW_KINDS {
        for end in [0, 1] {
            let c = FxChainControls::default();
            let s = c.slot(0).unwrap();
            s.set_kind(Some(k));
            for (i, p) in k.params().iter().enumerate() {
                s.set(i, if end == 0 { p.min } else { p.max });
            }
            let (l, r) = run(&c, &input);
            let peak = l.iter().chain(&r).fold(0.0f32, |m, v| m.max(v.abs()));
            assert!(l.iter().chain(&r).all(|v| v.is_finite()) && peak < 8.0, "{k:?} at {end}: peak {peak}");
        }
    }
}

#[test]
fn switching_new_effects_never_clicks() {
    for k in NEW_KINDS {
        let c = slot(k, &[]);
        let s = c.slot(0).unwrap();
        let input = sine_at(200.0, 0.5, 48_000);
        let mut chain = FxChain::new(64);
        let (mut l, mut r) = (input.clone(), input.clone());
        for (b, (cl, cr)) in l.chunks_mut(64).zip(r.chunks_mut(64)).enumerate() {
            match b {
                200 => s.set_bypass(true),
                250 => s.set_bypass(false),
                300 => {
                    // turn the first and last knobs part way
                    let ps = k.params();
                    s.set(0, ps[0].default + (ps[0].max - ps[0].default) * 0.3);
                    let last = ps.len() - 1;
                    s.set(last, ps[last].min + (ps[last].max - ps[last].min) * 0.7);
                }
                500 => s.set_kind(None),
                _ => {}
            }
            chain.process_at(&c, &FxClock::free(FS, 120.0), cl, cr);
        }
        // compare with how much the effect moves on its own, steadily on
        let steady = max_step(&l[6_000..12_000]).max(max_step(&r[6_000..12_000]));
        let worst = max_step(&l).max(max_step(&r));
        assert!(worst < (1.5 * steady).max(0.2), "{k:?}: jump of {worst} (steady {steady})");
        // removed: dry again
        assert!((rms(&l[40_000..]) - rms(&input[40_000..])).abs() < 1e-3, "{k:?} left something behind");
    }
}

#[test]
fn tails_go_fully_silent_instead_of_denormal() {
    let mut input = vec![0.0f32; 48_000 * 20];
    input[..4800].copy_from_slice(&sine_at(300.0, 0.5, 4800));
    for k in NEW_KINDS {
        let c = slot(k, &[("mix", "1")].iter().filter(|(id, _)| k.params().iter().any(|p| p.id == *id)).copied().collect::<Vec<_>>());
        if k == FxKind::Flanger || k == FxKind::Chorus {
            c.slot(0).unwrap().set_text("feedback", if k == FxKind::Flanger { "0.95" } else { "0.7" }).unwrap();
        }
        let (l, r) = run(&c, &input);
        let tail = 48_000 * 19;
        assert!(l[tail..].iter().chain(&r[tail..]).all(|v| *v == 0.0 || v.abs() > 1e-30 && v.is_normal() && v.abs() < 1e-6), "{k:?}");
    }
}

#[test]
fn drive_adds_harmonics_and_asymmetry_adds_even_ones() {
    let input = sine_at(500.0, 0.5, 48_000);
    let (clean, _) = run(&slot(FxKind::Drive, &[("drive", "0"), ("mode", "tube")]), &input);
    assert!(tone(&clean[24_000..], 1500.0) < 0.05, "barely any drive is nearly clean");
    for mode in DRIVE_MODES {
        let (l, _) = run(&slot(FxKind::Drive, &[("drive", "24"), ("mode", mode)]), &input);
        let w = &l[24_000..];
        let h1 = tone(w, 500.0);
        assert!(tone(w, 1500.0) > 0.1 * h1, "{mode}: third harmonic {}", tone(w, 1500.0) / h1);
        assert!(tone(w, 1000.0) < 0.01 * h1, "{mode}: symmetric curve made even harmonics");
        // the output roughly keeps the input's loudness
        let change = db(rms(w), rms(&input[24_000..]));
        assert!(change.abs() < 9.0, "{mode}: {change} dB");
        // no offset left over
        assert!((w.iter().sum::<f32>() / w.len() as f32).abs() < 1e-3);
    }
    let (l, _) = run(&slot(FxKind::Drive, &[("drive", "18"), ("asym", "0.8")]), &input);
    let w = &l[24_000..];
    assert!(tone(w, 1000.0) > 0.05 * tone(w, 500.0), "asymmetry makes the second harmonic");
    assert!((w.iter().sum::<f32>() / w.len() as f32).abs() < 2e-3, "DC blocked");
}

#[test]
fn drive_aliases_far_less_than_a_plain_clipper() {
    // a 7 kHz sine hard-clipped makes harmonics above Nyquist that fold back
    // to 3 kHz (48 - 5 * 7 = 13 kHz ... 7 * 7 = 49 kHz -> 1 kHz). Compare the
    // energy at 1 kHz with a naive clipper.
    let input = sine_at(7000.0, 0.8, 48_000);
    let (l, _) = run(&slot(FxKind::Drive, &[("drive", "24"), ("mode", "hard")]), &input);
    let naive: Vec<f32> = input.iter().map(|x| (x * 16.0).clamp(-1.0, 1.0) / 4.0).collect();
    let ours = tone(&l[24_000..], 1000.0);
    let plain = tone(&naive[24_000..], 1000.0);
    assert!(ours < 0.5 * plain, "alias at 1 kHz: {ours} vs plain {plain}");
}

#[test]
fn crush_rounds_to_fewer_levels_and_holds_samples() {
    let input = sine_at(100.0, 0.9, 48_000);
    let (l, _) = run(&slot(FxKind::Crush, &[("bits", "3"), ("rate", "48000")]), &input);
    // (the first block fades the effect in)
    let mut levels: Vec<i32> = l[256..].iter().map(|v| (v * 1000.0).round() as i32).collect();
    levels.sort();
    levels.dedup();
    assert!(levels.len() <= 9, "{} levels", levels.len());
    let (l, _) = run(&slot(FxKind::Crush, &[("bits", "16"), ("rate", "1000")]), &input);
    // at 1 kHz each value is held for 48 samples
    let runs = l[1000..10_000].windows(2).filter(|w| w[0] != w[1]).count();
    assert!((180..=200).contains(&runs), "{runs} changes in 9000 samples");
    // 16 bits at the full rate is (almost) the dry sound
    let (l, _) = run(&slot(FxKind::Crush, &[("bits", "16"), ("rate", "48000")]), &input);
    assert!(l.iter().zip(&input).all(|(a, b)| (a - b).abs() < 1e-4));
}

#[test]
fn flanger_combs_the_sound() {
    // a still 1 ms delay mixed half and half: a notch at 500 Hz, and at 1 kHz
    // both in step, 3 dB up (the mix keeps the power even)
    let c = slot(FxKind::Flanger, &[("depth", "0"), ("delay", "1"), ("feedback", "0"), ("mix", "0.5")]);
    let notch = run(&c, &sine_at(500.0, 0.5, 48_000)).0;
    let full = run(&c, &sine_at(1000.0, 0.5, 48_000)).0;
    assert!(db(rms(&notch[24_000..]), 0.5 / 2f32.sqrt()) < -30.0);
    assert!((db(rms(&full[24_000..]), 0.5 / 2f32.sqrt()) - 3.0).abs() < 0.5);
}

#[test]
fn phaser_notches_where_two_stages_turn_half_way() {
    let c = slot(FxKind::Phaser, &[("depth", "0"), ("stages", "2"), ("freq", "1000"), ("feedback", "0"), ("mix", "0.5")]);
    let (at, _) = run(&c, &sine_at(1000.0, 0.5, 48_000));
    let (away, _) = run(&c, &sine_at(100.0, 0.5, 48_000));
    assert!(db(rms(&at[24_000..]), 0.5 / 2f32.sqrt()) < -30.0, "{}", db(rms(&at[24_000..]), 0.354));
    assert!(db(rms(&away[24_000..]), 0.5 / 2f32.sqrt()) > 1.0);
}

#[test]
fn chorus_moves_and_widens() {
    let input = sine_at(440.0, 0.5, 96_000);
    let (l, r) = run(&slot(FxKind::Chorus, &[]), &input);
    assert!(l.iter().zip(&r).any(|(a, b)| (a - b).abs() > 0.01), "width makes the sides differ");
    let (l0, _) = run(&slot(FxKind::Chorus, &[("mix", "0")]), &input);
    assert!(l0.iter().zip(&input).all(|(a, b)| (a - b).abs() < 1e-6), "mix 0 is dry");
    // the moving delay bends the pitch: the 440 Hz peak spreads
    assert!(tone(&l[48_000..], 440.0) < 0.95 * tone(&input[48_000..], 440.0));
}

#[test]
fn auto_filter_filters_and_moves_with_the_song() {
    let still = [("depth", "0"), ("cutoff", "500"), ("resonance", "0")];
    let c = slot(FxKind::AutoFilter, &still);
    let low = run(&c, &sine_at(100.0, 0.5, 48_000)).0;
    let high = run(&c, &sine_at(8000.0, 0.5, 48_000)).0;
    assert!(db(rms(&low[24_000..]), 0.354).abs() < 1.0);
    assert!(db(rms(&high[24_000..]), 0.354) < -30.0);
    let c = slot(FxKind::AutoFilter, &[still.as_slice(), &[("type", "highpass")]].concat());
    assert!(db(rms(&run(&c, &sine_at(100.0, 0.5, 48_000)).0[24_000..]), 0.354) < -12.0);

    // a quarter-note sweep at 120 BPM: open on each beat (every 24 000
    // samples), closed half way between
    let c = slot(FxKind::AutoFilter, &[("cutoff", "200"), ("depth", "5"), ("sync", "1/4"), ("resonance", "0")]);
    let input = sine_at(3000.0, 0.5, 96_000);
    let (l, _) = run_stereo(&c, Some(0.0), &input, &input);
    let around = |i: usize| rms(&l[i - 600..i + 600]);
    assert!(around(48_000) > 4.0 * around(36_000), "{} vs {}", around(48_000), around(36_000));
    assert!(around(72_000) > 4.0 * around(60_000));
}

#[test]
fn auto_filter_follows_the_level() {
    // opens on loud sound: a 3 kHz sine gets through when loud
    let c = slot(FxKind::AutoFilter, &[("cutoff", "200"), ("depth", "0"), ("env", "5"), ("resonance", "0")]);
    let quiet = run(&c, &sine_at(3000.0, 0.01, 24_000)).0;
    let loud = run(&c, &sine_at(3000.0, 0.8, 24_000)).0;
    assert!(db(rms(&loud[12_000..]), 0.8) - db(rms(&quiet[12_000..]), 0.01) > 12.0);
}

#[test]
fn tremolo_pulses_on_the_beat_and_pans() {
    let input = vec![0.5f32; 96_000];
    let c = slot(FxKind::Tremolo, &[("sync", "1/4"), ("shape", "square"), ("depth", "1")]);
    let (l, _) = run_stereo(&c, Some(0.0), &input, &input);
    // on for the first half of each beat, off for the second
    assert!((l[24_000 + 6_000] - 0.5).abs() < 1e-3 && l[24_000 + 18_000].abs() < 1e-3);
    // no hard edges
    assert!(max_step(&l) < 0.02, "{}", max_step(&l));
    let c = slot(FxKind::Tremolo, &[("sync", "1/4"), ("depth", "1"), ("spread", "1")]);
    let (l, r) = run_stereo(&c, Some(0.0), &input, &input);
    // autopan: when one side is up the other is down
    assert!(l[24_000] > 0.45 && r[24_000] < 0.05, "{} {}", l[24_000], r[24_000]);
    assert!(l[36_000] < 0.05 && r[36_000] > 0.45);
}

#[test]
fn tape_runs_late_wobbles_and_dulls() {
    // (past the first block, which fades the effect in)
    let mut impulse = vec![0.0f32; 4800];
    impulse[1000] = 1.0;
    let still = [("wow", "0"), ("flutter", "0"), ("saturation", "0"), ("tone", "20000")];
    let (l, _) = run(&slot(FxKind::Tape, &still), &impulse);
    let at = l.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
    assert!(at.abs_diff(1216) <= 1, "tape head at {at} samples (4.5 ms)");

    // wow bends the pitch: a steady sine comes out with its peak spread
    let input = sine_at(1000.0, 0.5, 96_000);
    let (still_l, _) = run(&slot(FxKind::Tape, &still), &input);
    let (wobbly, _) = run(&slot(FxKind::Tape, &[("wow", "1"), ("flutter", "1"), ("saturation", "0"), ("tone", "20000")]), &input);
    assert!(tone(&wobbly[24_000..], 1000.0) < 0.9 * tone(&still_l[24_000..], 1000.0));

    // tone dulls the top
    let (dull, _) = run(&slot(FxKind::Tape, &[still.as_slice(), &[("tone", "2000")]].concat()), &sine_at(10_000.0, 0.5, 48_000));
    assert!(db(rms(&dull[24_000..]), 0.354) < -20.0);

    // hiss is quiet but there
    let (h, _) = run(&slot(FxKind::Tape, &[("hiss", "1")]), &vec![0.0; 48_000]);
    let level = db(rms(&h), 1.0);
    assert!((-60.0..-35.0).contains(&level), "hiss at {level} dB");
}

