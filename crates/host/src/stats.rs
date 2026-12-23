//! What happened to every frame, and when.
#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::BTreeMap;

/// Relates the agent's clock to this one. The answer that came back fastest
/// says it best: half its round trip is the most it can be wrong by.
#[derive(Default)]
pub struct Clock {
    best: Option<(u64, i128)>,
}

impl Clock {
    pub fn sample(&mut self, sent: u64, agent: u64, received: u64) {
        let trip = received.saturating_sub(sent);
        if self.best.is_none_or(|(b, _)| trip < b) {
            self.best = Some((trip, agent as i128 - (sent + trip / 2) as i128));
        }
    }

    fn to_host(&self, agent: u64) -> Option<i128> {
        self.best.map(|(_, offset)| agent as i128 - offset)
    }
}

#[derive(Default, Clone, Copy)]
struct Times {
    drawn: u64,
    encoded: u64,
    received: u64,
    begun: u64,
    bytes: usize,
    decoded: u64,
    presented: u64,
    displayed: u64,
}

#[derive(Default)]
pub struct Stats {
    frames: BTreeMap<u64, Times>,
    presents: BTreeMap<u32, u64>,
    bytes: usize,
    checks: u32,
    mismatches: u32,
    pub skipped: u32,
    answers: BTreeMap<u32, u32>,
    failures: BTreeMap<i32, u32>,
}

impl Stats {
    pub fn received(&mut self, seq: u64, drawn: u64, encoded: u64, received: u64, bytes: usize) {
        self.bytes += bytes;
        self.frames.insert(
            seq,
            Times {
                drawn,
                encoded,
                received,
                bytes,
                ..Times::default()
            },
        );
    }

    pub fn begun(&mut self, seq: u64, at: u64) {
        if let Some(f) = self.frames.get_mut(&seq) {
            f.begun = at;
        }
    }

    /// Every frame's times as a table, in ms on this clock.
    pub fn trace(&self, clock: &Clock) -> String {
        let zero = self.frames.values().next().map_or(0, |f| f.received) as i128;
        let ms = |t: i128| {
            if t <= 0 {
                String::new()
            } else {
                format!("{:.3}", (t - zero) as f64 / 1e6)
            }
        };
        let host = |t| clock.to_host(t).unwrap_or(0);
        let mut out = String::from("seq,bytes,drawn,encoded,received,begun,decoded,presented,displayed\n");
        for (seq, f) in &self.frames {
            out += &format!(
                "{seq},{},{},{},{},{},{},{},{}\n",
                f.bytes,
                ms(host(f.drawn)),
                ms(host(f.encoded)),
                ms(f.received as i128),
                ms(f.begun as i128),
                ms(f.decoded as i128),
                ms(f.presented as i128),
                ms(f.displayed as i128)
            );
        }
        out
    }

    pub fn decoded(&mut self, seq: u64, at: u64) {
        if let Some(f) = self.frames.get_mut(&seq) {
            f.decoded = at;
        }
    }

    pub fn presented(&mut self, seq: u64, id: u32, at: u64) {
        self.presents.insert(id, seq);
        if let Some(f) = self.frames.get_mut(&seq) {
            f.presented = at;
        }
    }

    pub fn no_answer(&mut self, code: i32) {
        *self.failures.entry(code).or_default() += 1;
    }

    /// Windows says present `id` reached the screen at `vsync`.
    pub fn displayed(&mut self, id: u32, vsync: u64) {
        *self.answers.entry(id).or_default() += 1;
        if let Some(f) = self.presents.get(&id).and_then(|seq| self.frames.get_mut(seq))
            && f.displayed == 0
        {
            f.displayed = vsync;
        }
    }

    pub fn checked(&mut self, expected: u32, found: u32) {
        self.checks += 1;
        if expected != found {
            self.mismatches += 1;
        }
    }

    pub fn report(&self, clock: &Clock, fps: u32, seconds: f64) {
        // The first second is start-up: shaders, the window, the key frame.
        let steady: Vec<Times> = self.frames.range(u64::from(fps)..).map(|(_, f)| *f).collect();
        println!(
            "\n{} frames in {seconds:.1} s, {:.0} Mbit/s",
            self.frames.len(),
            self.bytes as f64 * 8.0 / seconds / 1e6
        );
        println!(
            "frame number read from the picture: {} checked, {} wrong",
            self.checks, self.mismatches
        );
        println!("decoded but replaced by a newer frame before showing: {}", self.skipped);
        let Some((trip, _)) = clock.best else {
            println!("no clock answers, so no delays");
            return;
        };
        println!(
            "clock uncertainty between the two sides: up to {:.2} ms",
            trip as f64 / 2e6
        );
        let ms = |later: i128, earlier: i128| (later - earlier) as f64 / 1e6;
        let host = |agent| clock.to_host(agent).unwrap_or(0);
        println!("{:28}{:>8}{:>8}{:>8}{:>8}  (ms)", "", "median", "p95", "p99", "worst");
        line("encode", steady.iter().map(|f| ms(f.encoded as i128, f.drawn as i128)));
        line("send", steady.iter().map(|f| ms(f.received as i128, host(f.encoded))));
        let decoded = || steady.iter().filter(|f| f.decoded > 0);
        line(
            "decode call",
            decoded().map(|f| ms(f.decoded as i128, f.received as i128)),
        );
        let presented: Vec<u64> = steady.iter().map(|f| f.presented).filter(|&t| t > 0).collect();
        line(
            "time between presents",
            presented.windows(2).map(|w| ms(w[1] as i128, w[0] as i128)),
        );
        println!("presented {} of {} steady frames", presented.len(), steady.len());
        println!(
            "screen statistics: {} answers for {} presents; failures {:x?}",
            self.answers.values().sum::<u32>(),
            self.answers.len(),
            self.failures
        );
        let mut shown: Vec<&Times> = steady.iter().filter(|f| f.displayed > 0).collect();
        line(
            "decoded to on screen",
            shown.iter().map(|f| ms(f.displayed as i128, f.decoded as i128)),
        );
        line(
            "TOTAL drawn to on screen",
            shown.iter().map(|f| ms(f.displayed as i128, host(f.drawn))),
        );
        shown.sort_by_key(|f| f.displayed);
        line(
            "time between shown frames",
            shown
                .windows(2)
                .map(|w| ms(w[1].displayed as i128, w[0].displayed as i128)),
        );
        println!(
            "display times known for {} of {} steady frames",
            shown.len(),
            steady.len()
        );
    }
}

fn line(what: &str, values: impl Iterator<Item = f64>) {
    let mut v: Vec<f64> = values.collect();
    if v.is_empty() {
        println!("{what:28}  no data");
        return;
    }
    v.sort_by(f64::total_cmp);
    let at = |p: f64| v[((v.len() - 1) as f64 * p).round() as usize];
    println!(
        "{what:28}{:8.2}{:8.2}{:8.2}{:8.2}",
        at(0.5),
        at(0.95),
        at(0.99),
        at(1.0)
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fastest_answer_sets_the_clock() {
        let mut c = Clock::default();
        c.sample(1000, 5100, 1400); // 400 round trip
        c.sample(2000, 6050, 2100); // 100 round trip: offset 4000
        c.sample(3000, 9999, 3900);
        assert_eq!(c.to_host(7000), Some(3000));
    }
}
