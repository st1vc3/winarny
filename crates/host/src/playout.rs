//! Holds the desktop's sound for a moment, so that it can be played evenly
//! though it arrives unevenly.
//!
//! The two sides' clocks don't agree on how long a second is. Left alone the
//! waiting sound would slowly run out or pile up, so it is played up to half a
//! percent faster or slower, which can't be heard, to keep its amount steady.

use std::collections::VecDeque;

pub type Frame = [f32; 2];

/// How much sound should be waiting: 30 ms at 48 kHz.
const TARGET: usize = 1440;
/// More than this is thrown away, as it would only be delay.
const MOST: usize = TARGET * 4;

#[derive(Default)]
pub struct Playout {
    waiting: VecDeque<Frame>,
    /// How far the next frame is from `waiting[1]` to `waiting[2]`.
    at: f64,
    playing: bool,
    level: f64,
    last: Frame,
    /// Rises from 0 when sound starts, so that it doesn't click.
    gain: f32,
    pub played: u64,
    /// Times that sound was cut off because none had arrived.
    pub gaps: u32,
    pub dropped: usize,
    /// All that was played, if asked for.
    pub record: Option<Vec<Frame>>,
}

impl Playout {
    /// Adds sound in the protocol's format.
    pub fn push(&mut self, data: &[u8]) {
        let sample = |a, b| f32::from(i16::from_le_bytes([a, b])) / 32768.0;
        self.waiting.extend(
            data.as_chunks()
                .0
                .iter()
                .map(|&[a, b, c, d]| [sample(a, b), sample(c, d)]),
        );
        if self.waiting.len() > MOST {
            let over = self.waiting.len() - TARGET;
            self.waiting.drain(..over);
            self.dropped += over;
        }
    }

    pub fn fill(&mut self, out: &mut [Frame]) {
        if !self.playing && self.waiting.len() >= TARGET {
            self.playing = true;
            self.level = self.waiting.len() as f64;
            self.gain = 0.0;
        }
        self.level += (self.waiting.len() as f64 - self.level) * 0.02;
        let target = TARGET as f64;
        let speed = 1.0 + ((self.level - target) / target * 0.01).clamp(-0.005, 0.005);
        for frame in out.iter_mut() {
            if self.playing && self.waiting.len() < 4 {
                self.playing = false;
                if self.last.iter().any(|s| s.abs() > 0.001) {
                    self.gaps += 1;
                }
            }
            if self.playing {
                let [a, b, c, d] = std::array::from_fn(|i| self.waiting[i]);
                self.gain = (self.gain + 1.0 / 240.0).min(1.0);
                self.last = std::array::from_fn(|s| between(a[s], b[s], c[s], d[s], self.at as f32) * self.gain);
                self.at += speed;
                while self.at >= 1.0 {
                    self.at -= 1.0;
                    self.waiting.pop_front();
                }
                self.played += 1;
            } else {
                self.last = self.last.map(|s| s * 0.98);
            }
            *frame = self.last;
        }
        if let Some(record) = &mut self.record {
            record.extend_from_slice(out);
        }
    }
}

/// The curve through four samples, at `t` from the second to the third.
fn between(a: f32, b: f32, c: f32, d: f32, t: f32) -> f32 {
    let (p, q) = ((c - a) * 0.5, (d - b) * 0.5);
    let bend = b - c;
    ((2.0 * bend + p + q) * t + (-3.0 * bend - 2.0 * p - q)) * t * t + p * t + b
}

#[cfg(test)]
mod tests {
    use super::*;

    const HZ: f64 = 440.0;

    /// `seconds` of a tone sent by a clock running `drift` too fast.
    fn play(drift: f64, seconds: usize) -> (Playout, Vec<Frame>) {
        let mut p = Playout::default();
        let (mut sent, mut out) = (0usize, Vec::new());
        for turn in 0..seconds * 100 {
            let due = ((turn + 1) as f64 * 480.0 * (1.0 + drift)) as usize;
            while sent + 240 <= due {
                let part: Vec<u8> = (sent..sent + 240)
                    .flat_map(|i| {
                        let s = (i as f64 * HZ * std::f64::consts::TAU / 48_000.0).sin();
                        let s = ((s * 16_000.0) as i16).to_le_bytes();
                        [s[0], s[1], s[0], s[1]]
                    })
                    .collect();
                p.push(&part);
                sent += 240;
            }
            let mut frames = [[0.0; 2]; 480];
            p.fill(&mut frames);
            out.extend(frames);
        }
        (p, out)
    }

    #[test]
    fn clocks_that_disagree_leave_no_gaps_or_clicks() {
        for drift in [-0.001, 0.0, 0.001] {
            let (p, out) = play(drift, 120);
            assert_eq!((p.gaps, p.dropped), (0, 0), "drift {drift}");
            let waiting = p.waiting.len();
            assert!((700..2400).contains(&waiting), "drift {drift}: {waiting}");
            // The steepest a tone of this loudness gets, and a little more.
            let most = 0.489 * HZ * std::f64::consts::TAU / 48_000.0 * 1.02;
            for w in out.windows(2) {
                assert!(f64::from((w[1][0] - w[0][0]).abs()) < most, "a click");
            }
        }
    }

    #[test]
    fn sound_that_stops_fades_and_too_much_is_dropped() {
        let mut p = Playout::default();
        p.push(&[0, 64].repeat(2 * TARGET));
        let mut out = vec![[0.0; 2]; TARGET + 2000];
        p.fill(&mut out);
        assert_eq!(p.gaps, 1);
        assert!(out.last().unwrap()[0].abs() < 0.001);
        assert!(out.windows(2).all(|w| (w[1][0] - w[0][0]).abs() < 0.02));
        p.push(&vec![0; (MOST + 100) * 4]);
        assert_eq!(p.waiting.len(), TARGET);
    }
}
