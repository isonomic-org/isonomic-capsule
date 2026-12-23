// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::f32::consts::TAU;

use proptest::prelude::*;

use crate::frames::level;
use crate::{Frame, Framer, FRAME_SAMPLES};

fn tone(rate: u32, hz: f32, seconds: f32) -> Vec<f32> {
    (0..(rate as f32 * seconds) as usize)
        .map(|i| 0.5 * (TAU * hz * i as f32 / rate as f32).sin())
        .collect()
}

fn run(framer: &mut Framer, input: &[f32]) -> Vec<i16> {
    let mut out = Vec::new();
    framer.push(input, |frame| out.extend(frame.samples));
    out
}

/// The largest sample, past the first frame.
fn peak(samples: &[i16]) -> i32 {
    samples[FRAME_SAMPLES..]
        .iter()
        .map(|&s| i32::from(s).abs())
        .max()
        .unwrap()
}

#[test]
fn a_tone_in_the_speech_band_keeps_its_pitch_and_loudness() {
    for rate in [8_000, 16_000, 24_000, 44_100, 48_000, 96_000] {
        let out = run(&mut Framer::new(rate, 1), &tone(rate, 1_000.0, 1.0));
        assert!(
            (15_600..=16_000).contains(&out.len()),
            "{rate}: a second in gives {} samples",
            out.len()
        );
        let expected = tone(16_000, 1_000.0, 1.0);
        for (i, (&got, want)) in out.iter().zip(&expected).enumerate().skip(FRAME_SAMPLES) {
            let error = (f32::from(got) / 32_767.0 - want).abs();
            assert!(error < 0.01, "{rate}: sample {i} is off by {error}");
        }
    }
}

#[test]
fn sound_too_high_for_the_output_does_not_fold_back_into_speech() {
    for rate in [24_000, 44_100, 48_000] {
        let out = run(&mut Framer::new(rate, 1), &tone(rate, 10_000.0, 0.5));
        assert!(peak(&out) < 40, "{rate}: {} is left of 16383", peak(&out));
    }
}

#[test]
fn channels_are_mixed_to_one() {
    let mono = tone(48_000, 440.0, 0.2);
    let stereo: Vec<f32> = mono.iter().flat_map(|&s| [s * 2.0, 0.0]).collect();
    let one = run(&mut Framer::new(48_000, 1), &mono);
    let two = run(&mut Framer::new(48_000, 2), &stereo);
    assert_eq!(one, two);
}

#[test]
fn too_loud_is_cut_off_and_broken_samples_are_silence() {
    let mut framer = Framer::new(16_000, 1);
    let mut input = vec![4.0; 160];
    input.extend([-4.0; 80]);
    input.extend([f32::NAN; 80]);
    let out = run(&mut framer, &input);
    assert_eq!(out[0], i16::MAX);
    assert_eq!(out[200], i16::MIN);
    assert_eq!(out[300], 0);
}

#[test]
fn the_level_goes_from_silence_to_loud() {
    let frame = |value| Frame {
        samples: [value; FRAME_SAMPLES],
    };
    assert_eq!(level(&frame(0)), 0);
    assert_eq!(level(&frame(i16::MIN)), 100);
    let speech = level(&frame(1_000));
    assert!((50..=70).contains(&speech), "{speech}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// The system chooses how much sound comes at a time; it must not matter.
    #[test]
    fn how_the_sound_is_split_changes_nothing(
        rate in prop::sample::select(vec![8_000u32, 16_000, 22_050, 44_100, 48_000, 192_000]),
        sizes in prop::collection::vec(1usize..900, 1..30),
    ) {
        let input = tone(rate, 700.0, 0.15);
        let whole = run(&mut Framer::new(rate, 1), &input);
        let mut framer = Framer::new(rate, 1);
        let mut parts = Vec::new();
        let mut rest = &input[..];
        for size in sizes.iter().cycle() {
            if rest.is_empty() { break; }
            let (now, later) = rest.split_at((*size).min(rest.len()));
            parts.extend(run(&mut framer, now));
            rest = later;
        }
        prop_assert_eq!(whole, parts);
    }
}
