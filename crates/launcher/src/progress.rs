//! How far an installation is. The setup writes it into its log, between the
//! steps, and the window reads it from there.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Bytes,
    Packages,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub unit: Unit,
    pub done: u64,
    pub total: u64,
}

impl Progress {
    pub fn new(unit: Unit, done: u64, total: u64) -> Option<Progress> {
        let done = done.min(total);
        (total > 0).then_some(Progress { unit, done, total })
    }

    pub fn tell(self) {
        let unit = match self.unit {
            Unit::Bytes => "bytes",
            Unit::Packages => "packages",
        };
        println!("% {} {} {unit}", self.done, self.total);
    }

    fn parse(line: &str) -> Option<Progress> {
        let mut words = line.strip_prefix("% ")?.split(' ');
        let (done, total) = (words.next()?.parse().ok()?, words.next()?.parse().ok()?);
        let unit = match words.next()? {
            "bytes" => Unit::Bytes,
            "packages" => Unit::Packages,
            _ => return None,
        };
        Progress::new(unit, done, total)
    }

    pub fn share(self) -> f64 {
        self.done as f64 / self.total as f64
    }

    /// For people, with the speed in bytes a second if it is known.
    pub fn describe(self, speed: Option<f64>) -> String {
        const MB: f64 = 1048576.0;
        let (done, total) = (self.done as f64, self.total as f64);
        if self.unit == Unit::Packages {
            return format!("{} of {} packages", self.done, self.total);
        }
        let mut text = format!("{:.0} of {:.0} MB", done / MB, total / MB);
        if let Some(speed) = speed {
            text += &format!(", {:.1} MB/s", speed / MB);
            let minutes = (total - done) / speed / 60.0;
            text += &match minutes {
                ..1.0 => ", less than a minute left".into(),
                ..600.0 => format!(", about {:.0} minutes left", minutes.ceil()),
                _ => String::new(),
            };
        }
        text
    }
}

/// The newest step in a log, and how far that is.
pub fn read(log: &str) -> (&str, Option<Progress>) {
    let mut progress = None;
    for line in log.lines().rev() {
        if let Some(step) = line.strip_prefix("> ") {
            return (step, progress);
        }
        progress = progress.or_else(|| Progress::parse(line));
    }
    ("Starting", None)
}

/// Finds the speed from what was seen in the last seconds.
#[derive(Default)]
pub struct Pace(VecDeque<(Instant, u64)>);

impl Pace {
    pub fn see(&mut self, now: Instant, progress: Option<Progress>) {
        let Some(done) = progress.filter(|p| p.unit == Unit::Bytes).map(|p| p.done) else {
            return self.0.clear();
        };
        // Less than before is another download.
        if self.0.back().is_some_and(|(_, before)| *before > done) {
            self.0.clear();
        }
        self.0.push_back((now, done));
        while self.0.len() > 2 && now - self.0[1].0 >= Duration::from_secs(10) {
            self.0.pop_front();
        }
    }

    pub fn speed(&self) -> Option<f64> {
        let ((from, before), (to, after)) = (self.0.front()?, self.0.back()?);
        let time = (*to - *from).as_secs_f64();
        (time >= 2.0 && after > before).then(|| (after - before) as f64 / time)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1 << 20;

    #[test]
    fn progress_belongs_to_its_step() {
        let log = "> A\n% 5 10 bytes\nx\n% 7 10 bytes\n";
        assert_eq!(read(log), ("A", Progress::new(Unit::Bytes, 7, 10)));
        assert_eq!(read(&format!("{log}> B\nnews\n")), ("B", None));
        assert_eq!(read("% 1 2 bytes\n"), ("Starting", None));
        for bad in ["% 1 0 bytes", "% x 2 bytes", "% 1 2", "% 1 2 apples"] {
            assert_eq!(Progress::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn it_is_told_for_people() {
        let half = Progress::new(Unit::Bytes, 215 * MB, 446 * MB).unwrap();
        assert_eq!(half.describe(None), "215 of 446 MB");
        let slow = half.describe(Some(0.5 * MB as f64));
        assert_eq!(slow, "215 of 446 MB, 0.5 MB/s, about 8 minutes left");
        assert!(
            half.describe(Some(33.0 * MB as f64))
                .ends_with("less than a minute left")
        );
        let packages = Progress::new(Unit::Packages, 12, 180).unwrap();
        assert_eq!(packages.describe(Some(1.0)), "12 of 180 packages");
    }

    #[test]
    fn the_speed_is_that_of_the_last_seconds() {
        let (mut pace, start) = (Pace::default(), Instant::now());
        let mut see = |second: u64, done: u64| {
            pace.see(
                start + Duration::from_secs(second),
                Progress::new(Unit::Bytes, done, 1000),
            );
            pace.speed()
        };
        assert_eq!(see(0, 0), None);
        assert_eq!(see(10, 500), Some(50.0));
        assert_eq!(see(20, 510), Some(1.0));
        assert_eq!(see(40, 510), None);
        assert_eq!(see(41, 3), None);
    }
}
