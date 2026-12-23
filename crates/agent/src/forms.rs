//! The forms in which Linux programs put images and files on the clipboard.

use winarny_proto::Clip;
use winarny_proto::paths::{to_linux, to_send};

/// The names text goes by, best first.
pub const TEXT: [&str; 4] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "TEXT"];
pub const IMAGE: &str = "image/png";
/// A list of addresses, and the same as GTK's file managers want it.
pub const FILES: &str = "text/uri-list";
pub const GNOME_FILES: &str = "x-special/gnome-copied-files";

/// This system's place among the paths.
pub struct Here {
    pub drives: Vec<(char, String)>,
    pub distro: String,
}

fn address(path: &str) -> String {
    let mut out = String::from("file://");
    for &b in path.as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The path in a `file:` address of this computer.
fn path_of(address: &str) -> Option<String> {
    let rest = address.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let (mut out, mut bytes) = (Vec::new(), rest.bytes());
    while let Some(b) = bytes.next() {
        out.push(if b == b'%' {
            let mut digit = || char::from(bytes.next()?).to_digit(16);
            (digit()? * 16 + digit()?) as u8
        } else {
            b
        });
    }
    let path = String::from_utf8(out).ok()?;
    (path.starts_with('/') && !path.contains('\0')).then_some(path)
}

/// The files in a list of addresses, as they are sent. `None` if it has none,
/// such as when it's of web pages.
pub fn read_files(list: &str, here: &Here) -> Option<Clip> {
    let paths: Vec<_> = list
        .lines()
        .filter_map(|line| path_of(line.trim_end()))
        .map(|path| to_send(&path, &here.drives))
        .collect();
    (!paths.is_empty()).then_some(Clip::Files(paths))
}

/// What to offer the desktop's programs: each form's names and its bytes.
/// Empty if none of the files can be reached from here.
pub fn write(clip: &Clip, here: &Here, exists: fn(&str) -> bool) -> Vec<(Vec<&'static str>, Vec<u8>)> {
    match clip {
        Clip::Text(text) => vec![(TEXT.to_vec(), text.clone().into_bytes())],
        Clip::Image(png) => vec![(vec![IMAGE], png.clone())],
        Clip::Files(paths) => {
            let paths: Vec<_> = paths
                .iter()
                .filter_map(|p| to_linux(p, &here.drives, &here.distro))
                .filter(|p| exists(p))
                .collect();
            if paths.is_empty() {
                return Vec::new();
            }
            let list: Vec<_> = paths.iter().map(|p| address(p)).collect();
            vec![
                (vec![FILES], (list.join("\r\n") + "\r\n").into_bytes()),
                (vec![GNOME_FILES], format!("copy\n{}", list.join("\n")).into_bytes()),
                (TEXT.to_vec(), paths.join("\n").into_bytes()),
            ]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn here() -> Here {
        Here {
            drives: vec![('C', "/mnt/c".into())],
            distro: "arch".into(),
        }
    }

    #[test]
    fn files_become_addresses_and_back() {
        let files = Clip::Files(vec![r"C:\a b\ü%.txt".into(), r"\\server\x".into()]);
        let forms = write(&files, &here(), |_| true);
        assert_eq!(forms[0].1, b"file:///mnt/c/a%20b/%C3%BC%25.txt\r\n");
        assert_eq!(forms[2].1, "/mnt/c/a b/ü%.txt".as_bytes());
        let list = String::from_utf8(forms[0].1.clone()).unwrap();
        let back = read_files(&list, &here());
        assert_eq!(back, Some(Clip::Files(vec![r"C:\a b\ü%.txt".into()])));
        assert!(write(&files, &here(), |_| false).is_empty());
    }

    #[test]
    fn other_addresses_are_not_files() {
        let list = "# a comment\r\nhttps://example.com/\r\nfile://server/x\r\nfile:///a%2\r\nfile:///a%00b\r\n";
        assert_eq!(read_files(list, &here()), None);
        let mixed = format!("{list}file://localhost/tmp/x\r\n");
        assert_eq!(read_files(&mixed, &here()), Some(Clip::Files(vec!["/tmp/x".into()])));
    }
}
