//! Finds a newer Winarny among the releases on GitHub, and puts it in the
//! place of the program that runs.

use crate::servers::{curl, load, sha256};
use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const PAGE: &str = "https://github.com/st1vc3/winarny/releases";
const LIST: &str = "https://api.github.com/repos/st1vc3/winarny/releases";
const PROGRAM: &str = "winarny.exe";

type Version = (u32, u32, u32);

/// Where releases come from, and which one this is.
#[derive(Clone)]
pub struct Releases {
    /// For tests: a server in place of GitHub.
    instead: Option<String>,
    own: Version,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Release {
    version: Version,
    size: u64,
    sum: String,
}

impl Release {
    pub fn name(&self) -> String {
        let (a, b, c) = self.version;
        format!("{a}.{b}.{c}")
    }
}

/// Exactly three numbers, as in 0.1.2.
fn version(text: &str) -> Option<Version> {
    let mut parts = text.split('.').map(|p| p.parse().ok());
    let found = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(found)
}

/// What follows a name in JSON. Quotes inside of texts have a \ before them,
/// so what someone wrote into the notes of a release can't pass for a name.
fn value<'a>(json: &'a str, name: &str) -> Option<&'a str> {
    let (_, rest) = json.split_once(&format!("\"{name}\":"))?;
    let rest = rest.trim_start();
    match rest.strip_prefix('"') {
        Some(text) => text.split('"').next(),
        None => rest.split([',', '}', '\n']).next().map(str::trim),
    }
}

/// Reads what GitHub says about its latest release.
fn read(json: &str) -> Option<Release> {
    let version = version(value(json, "tag_name")?.strip_prefix('v')?)?;
    let program = &json[json.find("\"assets\":")?..];
    let at = [": ", ":"]
        .iter()
        .find_map(|s| program.find(&format!("\"name\"{s}\"{PROGRAM}\"")))?;
    let program = &program[at..];
    let sum = value(program, "digest")?.strip_prefix("sha256:")?.to_lowercase();
    let fine = sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit());
    let size = value(program, "size")?.parse().ok()?;
    fine.then_some(Release { version, size, sum })
}

impl Releases {
    pub fn new(instead: Option<String>, own: Option<&str>) -> Releases {
        let own = own.unwrap_or(env!("CARGO_PKG_VERSION"));
        Releases {
            instead,
            own: version(own).unwrap_or_default(),
        }
    }

    /// What another process of ours needs to look at the same place.
    pub fn args(&self, own: bool) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(instead) = &self.instead {
            args.extend(["--releases".into(), instead.clone()]);
            if own {
                let (a, b, c) = self.own;
                args.extend(["--own-version".into(), format!("{a}.{b}.{c}")]);
            }
        }
        args
    }

    /// The latest release, if it is newer than this program.
    pub fn newer(&self) -> Result<Option<Release>> {
        let list = self.instead.as_deref().unwrap_or(LIST);
        let out = curl(&["--fail", "--max-time", "15", &format!("{list}/latest")])
            .output()
            .context("starting curl.exe")?;
        ensure!(
            out.status.success(),
            "GitHub can't be reached. Is there an internet connection?"
        );
        let latest = read(&String::from_utf8_lossy(&out.stdout)).context("GitHub's answer makes no sense")?;
        Ok((latest.version > self.own).then_some(latest))
    }

    /// Replaces the program that runs. The next start is the newer one.
    pub fn upgrade(&self) -> Result<()> {
        println!("> Looking for a newer Winarny");
        let Some(release) = self.newer()? else {
            println!("> This is the newest Winarny already.");
            return Ok(());
        };
        let own = std::env::current_exe()?;
        let new = beside(&own, "new");
        // Tried first, as curl.exe wouldn't say much about it.
        std::fs::File::create(&new).with_context(|| {
            let folder = own.parent().unwrap_or(&own).display();
            format!("Winarny can't write into its folder {folder}. Download the new one from {PAGE}")
        })?;
        println!("> Downloading Winarny {}", release.name());
        let done = self.fetch(&release, &new).and_then(|()| replace(&own, &new));
        if done.is_err() {
            let _ = std::fs::remove_file(&new);
        }
        done?;
        println!("> Winarny is now {}.", release.name());
        Ok(())
    }

    fn fetch(&self, release: &Release, to: &Path) -> Result<()> {
        let from = self.instead.as_deref().unwrap_or(PAGE);
        load(
            &format!("{from}/download/v{}/{PROGRAM}", release.name()),
            to,
            release.size,
        )?;
        // Fails too if Windows' virus protection keeps the file closed.
        let sum = sha256(to).context("the downloaded file can't be read")?;
        ensure!(
            sum == release.sum,
            "The downloaded file isn't the one that was published, so nothing was changed"
        );
        Ok(())
    }
}

/// The same path with something added: winarny.exe.old
fn beside(program: &Path, what: &str) -> PathBuf {
    let mut name = program.as_os_str().to_owned();
    name.push(format!(".{what}"));
    name.into()
}

/// Windows lets a program that runs be renamed, but not overwritten.
fn replace(own: &Path, new: &Path) -> Result<()> {
    let old = beside(own, "old");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(own, &old).context("moving the old Winarny away")?;
    if let Err(e) = std::fs::rename(new, own) {
        std::fs::rename(&old, own).with_context(|| format!("the old Winarny is now {}", old.display()))?;
        return Err(e).context("putting the new Winarny in place");
    }
    Ok(())
}

/// Deletes what an upgrade left. It may still run for a moment, and longer if
/// it shows a desktop; then a later start does it.
pub fn clean_up() {
    let Ok(old) = std::env::current_exe().map(|own| beside(&own, "old")) else {
        return;
    };
    std::thread::spawn(move || {
        for _ in 0..20 {
            if !old.exists() || std::fs::remove_file(&old).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUM: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn answer(tag: &str, digest: &str) -> String {
        format!(
            r#"{{ "url": "x", "tag_name": "{tag}", "name": "Winarny", "assets": [ {{ "name": "other.txt", "size": 1,
            "digest": "sha256:0" }}, {{ "url": "y", "name": "winarny.exe", "uploader": {{ "id": 1 }},
            "size": 3883520, "digest": {digest}, "download_count": 0 }} ],
            "body": "\"tag_name\": \"v9.9.9\"" }}"#
        )
    }

    #[test]
    fn releases_are_read() {
        let good = answer("v0.1.10", &format!("\"sha256:{SUM}\""));
        let release = Release {
            version: (0, 1, 10),
            size: 3883520,
            sum: SUM.into(),
        };
        assert_eq!(read(&good), Some(release));
        assert!(read(&good.replace(": ", ":")).is_some(), "without spaces");
        for bad in ["null", "\"sha256:abc\"", "\"md5:1\""] {
            assert_eq!(read(&answer("v1.0.0", bad)), None, "{bad}");
        }
        for tag in ["1.0.0", "v1.0", "v1.0.0.0", "v1.0.0-beta", "v../../x"] {
            assert_eq!(read(&answer(tag, &format!("\"sha256:{SUM}\""))), None, "{tag}");
        }
        assert_eq!(read(""), None);
        assert!((0, 1, 10) > version("0.1.9").unwrap());
    }

    #[test]
    fn programs_are_replaced() {
        let folder = std::env::temp_dir().join(format!("winarny-replace-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (own, text) = (folder.join(PROGRAM), |p: &Path| std::fs::read_to_string(p).unwrap());
        let new = beside(&own, "new");
        std::fs::write(&own, "1").unwrap();
        assert!(replace(&own, &new).is_err());
        assert_eq!(text(&own), "1", "without a new one the old one stays");
        for n in ["2", "3"] {
            std::fs::write(&new, n).unwrap();
            replace(&own, &new).unwrap();
            assert_eq!(text(&own), n);
        }
        assert_eq!(text(&beside(&own, "old")), "2");
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
