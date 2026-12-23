//! Where a file is, as the other system would write it. Files that are copied
//! are not sent: Linux sees Windows' drives, and Windows sees Linux' files.
//!
//! What goes between the two is a Windows path on a drive, or a Linux path.

/// Windows allows none of these in names. For files that have them, both
/// systems' views of the other use a private character in their place.
const BARRED: &str = "<>:\"\\|?*";
const PRIVATE: u32 = 0xf000;

fn hide(name: &str) -> String {
    name.chars()
        .map(|c| match char::from_u32(PRIVATE + c as u32) {
            Some(hidden) if c < ' ' || BARRED.contains(c) => hidden,
            _ => c,
        })
        .collect()
}

fn reveal(name: &str) -> String {
    name.chars()
        .map(|c| match (c as u32).checked_sub(PRIVATE).and_then(char::from_u32) {
            Some(real) if real != '\0' && (real < ' ' || BARRED.contains(real)) => real,
            _ => c,
        })
        .collect()
}

fn plain(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
}

/// The drives in `/proc/mounts`, each with where it is.
pub fn drives(mounts: &str) -> Vec<(char, String)> {
    mounts
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(' ');
            let (what, place) = (fields.next()?, fields.next()?);
            let letter = what.chars().next()?;
            let is_drive = letter.is_ascii_alphabetic() && matches!(&what[1..], ":" | r":\134");
            is_drive.then(|| (letter, place.replace(r"\040", " ").replace(r"\134", r"\")))
        })
        .collect()
}

/// For the agent: a Windows path as Linux has it, if it can get there.
pub fn to_linux(path: &str, drives: &[(char, String)], distro: &str) -> Option<String> {
    let (root, rest) = match path.strip_prefix(r"\\") {
        Some(share) => {
            let mut parts = share.splitn(3, '\\');
            let (server, name) = (parts.next()?, parts.next()?);
            let ours = ["wsl.localhost", "wsl$"].iter().any(|s| s.eq_ignore_ascii_case(server));
            if !ours || !name.eq_ignore_ascii_case(distro) {
                return None;
            }
            ("", parts.next()?)
        }
        None => {
            let letter = path.chars().next()?;
            let (_, place) = drives.iter().find(|(l, _)| l.eq_ignore_ascii_case(&letter))?;
            (place.as_str(), path.get(1..)?.strip_prefix(r":\")?)
        }
    };
    let mut out = root.trim_end_matches('/').to_owned();
    for name in rest.trim_end_matches('\\').split('\\') {
        if name.is_empty() && out == root.trim_end_matches('/') {
            break; // the drive itself
        }
        if !plain(name) || name.contains('/') {
            return None;
        }
        out.push('/');
        out.push_str(&reveal(name));
    }
    (!out.is_empty()).then_some(out)
}

/// For the agent: a Linux path as it is sent. One on a drive becomes that.
pub fn to_send(path: &str, drives: &[(char, String)]) -> String {
    for (letter, place) in drives {
        if let Some(rest) = path.strip_prefix(place.trim_end_matches('/'))
            && let Some(rest) = rest.strip_prefix('/')
        {
            let names: Vec<_> = rest.split('/').map(hide).collect();
            return format!(r"{letter}:\{}", names.join(r"\"));
        }
    }
    path.to_owned()
}

/// For the host: what the agent sent as a path for Windows' programs. Only a
/// drive's or that distro's files come out, never another computer's: merely
/// looking at such a path would send it a proof of the user's password.
pub fn to_windows(path: &str, distro: &str) -> Option<String> {
    let (root, names): (_, Vec<_>) = if let Some(rest) = path.strip_prefix('/') {
        let names = rest.trim_end_matches('/').split('/').map(hide).collect();
        (format!(r"\\wsl.localhost\{distro}\"), names)
    } else {
        let letter = path.chars().next().filter(char::is_ascii_alphabetic)?;
        let rest = path[1..].strip_prefix(r":\")?;
        let names: Vec<_> = rest.split('\\').map(str::to_owned).collect();
        let barred = |c: char| c < ' ' || c == '/' || BARRED.contains(c);
        if names.iter().any(|n| n.contains(barred)) {
            return None;
        }
        (format!(r"{letter}:\"), names)
    };
    names
        .iter()
        .all(|n| plain(n) && !n.contains('\0'))
        .then(|| root + &names.join(r"\"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mounts() -> Vec<(char, String)> {
        drives(
            "none /usr/lib/wsl/drivers 9p ro,aname=drivers 0 0\n\
             C:\\134 /mnt/c 9p rw,aname=drvfs;path=C:\\ 0 0\n\
             D: /mnt/my\\040disk 9p rw 0 0\n\
             /dev/sdd / ext4 rw 0 0\n",
        )
    }

    #[test]
    fn drives_are_found() {
        let expected = [('C', "/mnt/c".into()), ('D', "/mnt/my disk".into())];
        assert_eq!(mounts(), expected);
    }

    #[test]
    fn windows_paths_reach_linux() {
        for (from, to) in [
            (r"C:\Users\me\a b.txt", Some("/mnt/c/Users/me/a b.txt")),
            (r"d:\x", Some("/mnt/my disk/x")),
            (r"C:\", Some("/mnt/c")),
            (r"\\wsl.localhost\Arch\home\me\ü", Some("/home/me/ü")),
            (r"\\WSL$\arch\tmp", Some("/tmp")),
            ("\\\\wsl$\\arch\\a\u{f03a}b", Some("/a:b")),
            (r"\\wsl.localhost\other\home", None),
            (r"\\server\share\x", None),
            (r"E:\x", None),
            (r"C:\a\..\b", None),
            (r"C:relative", None),
            ("", None),
        ] {
            assert_eq!(to_linux(from, &mounts(), "arch").as_deref(), to, "{from}");
        }
    }

    #[test]
    fn linux_paths_reach_windows() {
        for (from, to) in [
            ("/home/me/a b.txt", r"\\wsl.localhost\arch\home\me\a b.txt"),
            ("/mnt/c/Users/x", r"C:\Users\x"),
            ("/mnt/cd/x", r"\\wsl.localhost\arch\mnt\cd\x"),
            ("/mnt/my disk/x", r"D:\x"),
            ("/tmp/a:b?", "\\\\wsl.localhost\\arch\\tmp\\a\u{f03a}b\u{f03f}"),
            ("/tmp/dir/", r"\\wsl.localhost\arch\tmp\dir"),
            (r"/\\evil\x", "\\\\wsl.localhost\\arch\\\u{f05c}\u{f05c}evil\u{f05c}x"),
        ] {
            let sent = to_send(from, &mounts());
            assert_eq!(to_windows(&sent, "arch").as_deref(), Some(to), "{from}");
        }
    }

    #[test]
    fn a_hostile_agent_cannot_point_elsewhere() {
        for path in [
            r"\\evil\share\x",
            r"//evil/share",
            r"C:\..\x",
            r"C:\a\\b",
            r"C:\a:stream",
            r"C:\a/b",
            r"C:/a",
            "C:\\a\0b",
            r"\\?\C:\x",
            r"\\.\pipe\x",
            "/a/../../other/x",
            "/",
            "/a//b",
            "relative",
            "é:\\x",
            "",
        ] {
            assert_eq!(to_windows(path, "arch"), None, "{path}");
        }
    }
}
