// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::f64::consts::PI;

use crate::Frame;

/// Samples a second in a [`Frame`].
pub const SAMPLE_RATE: u32 = 16_000;
/// Samples in a [`Frame`].
pub const FRAME_SAMPLES: usize = 320;
/// How long a [`Frame`] is.
pub const FRAME_MS: u64 = 20;

/// How many zero crossings of the filter to keep on each side. More gives a
/// sharper filter and a longer delay; 16 is a delay of one millisecond.
const CROSSINGS: usize = 16;
/// Where the filter starts to cut, as a share of the lower of the two
/// bandwidths. What lies above would fold back into the speech.
const PASSBAND: f64 = 0.92;

/// Turns a microphone's own sound (any rate, any number of channels) into
/// [`Frame`]s: mixed to one channel, filtered, and resampled to 16 kHz.
pub struct Framer {
    channels: usize,
    /// The two rates, divided by what they share: `up` samples come out for
    /// every `down` that go in.
    up: usize,
    down: usize,
    /// The filter, one row for each of the `up` places an output sample can
    /// have between two input samples. Empty when the rates are the same.
    filter: Vec<f32>,
    taps: usize,
    /// Input still needed, oldest first.
    history: Vec<f32>,
    /// Where in `history` the next output's filter starts, and its place
    /// between two input samples, from 0 to `up`.
    start: usize,
    phase: usize,
    /// The frame being filled.
    pending: Vec<i16>,
}

impl Framer {
    pub fn new(rate: u32, channels: u16) -> Self {
        let rate = rate.max(1);
        let shared = gcd(rate, SAMPLE_RATE);
        let up = (SAMPLE_RATE / shared) as usize;
        let down = (rate / shared) as usize;
        let (filter, taps) = if up == down {
            (Vec::new(), 1)
        } else {
            filter(up, down)
        };
        Self {
            channels: channels.max(1) as usize,
            up,
            down,
            // Silence before the first sample, so the first output is not
            // late by half the filter.
            history: vec![0.0; taps / 2],
            filter,
            taps,
            start: 0,
            phase: 0,
            pending: Vec::with_capacity(FRAME_SAMPLES),
        }
    }

    /// Takes interleaved samples from -1.0 to 1.0 and gives each frame they
    /// complete. Runs on the system's sound thread, so it never waits.
    pub fn push(&mut self, interleaved: &[f32], mut each: impl FnMut(Frame)) {
        let channels = self.channels;
        self.history.extend(
            interleaved
                .chunks_exact(channels)
                .map(|all| all.iter().sum::<f32>() / channels as f32),
        );
        while self.start + self.taps <= self.history.len() {
            let input = &self.history[self.start..self.start + self.taps];
            let sample = if self.filter.is_empty() {
                input[0]
            } else {
                let row = &self.filter[self.phase * self.taps..][..self.taps];
                input.iter().zip(row).map(|(a, b)| a * b).sum()
            };
            // A cast from a float saturates, and gives 0 for "not a number".
            self.pending.push((sample * 32_767.0).round() as i16);
            if let Ok(samples) = <[i16; FRAME_SAMPLES]>::try_from(self.pending.as_slice()) {
                self.pending.clear();
                each(Frame { samples });
            }
            self.phase += self.down;
            self.start += self.phase / self.up;
            self.phase %= self.up;
        }
        // `start` can be past the end when the input is much faster than the
        // output; the rest is skipped when it comes.
        let used = self.start.min(self.history.len());
        self.history.drain(..used);
        self.start -= used;
    }
}

/// How loud a frame is, from 0 (-60 dB or less) to 100 (-10 dB or more).
/// Speech at a normal distance lies in the middle.
pub(crate) fn level(frame: &Frame) -> u8 {
    let power = frame
        .samples
        .iter()
        .map(|&s| (f64::from(s) / 32_768.0).powi(2))
        .sum::<f64>()
        / FRAME_SAMPLES as f64;
    let db = 10.0 * power.max(1e-12).log10();
    ((db + 60.0) * 2.0).clamp(0.0, 100.0).round() as u8
}

/// A low-pass filter (a sinc under a Blackman window), sampled at every place
/// an output can have between two inputs. Each row adds up to 1, so a steady
/// sound keeps its loudness.
fn filter(up: usize, down: usize) -> (Vec<f32>, usize) {
    // In cycles per input sample; half of it is the most the input can hold.
    let cutoff = 0.5 * PASSBAND * (up as f64 / down as f64).min(1.0);
    let half = (CROSSINGS as f64 / (2.0 * cutoff)).ceil() as usize;
    let taps = 2 * half;
    let mut rows = Vec::with_capacity(up * taps);
    for phase in 0..up {
        let between = phase as f64 / up as f64;
        let row: Vec<f64> = (0..taps)
            .map(|i| {
                let x = i as f64 - half as f64 - between;
                let window = {
                    let t = (x / half as f64).clamp(-1.0, 1.0);
                    0.42 + 0.5 * (PI * t).cos() + 0.08 * (2.0 * PI * t).cos()
                };
                let sinc = if x == 0.0 {
                    1.0
                } else {
                    let a = 2.0 * PI * cutoff * x;
                    a.sin() / a
                };
                sinc * window
            })
            .collect();
        let sum: f64 = row.iter().sum();
        rows.extend(row.iter().map(|value| (value / sum) as f32));
    }
    (rows, taps)
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}
