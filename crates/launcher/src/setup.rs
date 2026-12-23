//! Finds out what the desktop needs that isn't there yet, and installs it:
//! WSL, an Arch Linux of its own, and the programs in there. The user's other
//! distros are left alone.

use crate::progress::{Progress, Unit};
use crate::servers;
use crate::wsl::{RESTART, Wsl, cannot_run_linux, explain, version};
use anyhow::{Context, Result, bail, ensure};
use std::path::Path;
use std::sync::Mutex;

/// Older ones have a Linux without what locks the video decoder in.
const OLDEST: (u32, u32, u32) = (2, 7, 0);

const PROGRAMS: &str = "hyprland labwc mesa foot fuzzel waybar acl pipewire pipewire-pulse wireplumber libpulse libva \
     libxkbcommon dbus iproute2 kmod xorg-xwayland ttf-dejavu ttf-nerd-fonts-symbols firefox fastfetch git sudo \
     thunar gvfs tumbler wl-clipboard";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Need {
    Wsl,
    NewerWsl,
    Arch,
    Programs(usize),
    User,
}

impl Need {
    pub fn describe(&self) -> String {
        match self {
            Need::Wsl => "turn on WSL, for which Windows asks your permission".into(),
            Need::NewerWsl => "update WSL, which closes all Linux programs that are open".into(),
            Need::Arch => "install Arch Linux with the desktop and Firefox (about 500 MB to download)".into(),
            Need::Programs(1) => "install a Linux program that is missing".into(),
            Need::Programs(n) => format!("install {n} Linux programs that are missing"),
            Need::User => "add a Linux user for the desktop".into(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Check {
    /// With the mark of our own files in there.
    Ready(String),
    Needs(Vec<Need>),
    Cannot(String),
}

/// What was found out so far.
#[derive(Default)]
struct Facts {
    nvidia: bool,
    version: Option<(u32, u32, u32)>,
    distros: Vec<String>,
    /// What the distro said, or why it said nothing.
    inside: Option<Result<String, String>>,
}

fn diagnose(facts: &Facts, distro: &str) -> Check {
    if !facts.nvidia {
        return Check::Cannot("This needs an NVIDIA graphics card with a current driver.".into());
    }
    let arch = facts.distros.iter().any(|d| d.eq_ignore_ascii_case(distro));
    let mut needs = Vec::new();
    match facts.version {
        None => needs.push(Need::Wsl),
        Some(v) if v < OLDEST => needs.push(Need::NewerWsl),
        _ => {}
    }
    if !arch {
        needs.push(Need::Arch);
    }
    if !needs.is_empty() {
        return Check::Needs(needs);
    }
    let text = match &facts.inside {
        Some(Ok(text)) => text,
        Some(Err(text)) if cannot_run_linux(text) => return Check::Needs(vec![Need::Wsl]),
        Some(Err(text)) => return Check::Cannot(format!("{distro} doesn't start: {}", explain(text))),
        None => return Check::Cannot(format!("{distro} says nothing.")),
    };
    let value = |name: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix('='))
            .unwrap_or("")
            .trim()
    };
    if value("arch") != "yes" {
        return Check::Cannot(format!("The WSL distro {distro} isn't an Arch Linux."));
    }
    if value("encoder") != "yes" {
        return Check::Cannot("Linux can't use the NVIDIA card. Update its driver in Windows.".into());
    }
    match value("missing").split_whitespace().count() {
        0 => {}
        n => needs.push(Need::Programs(n)),
    }
    if value("user").is_empty() {
        needs.push(Need::User);
    }
    if needs.is_empty() {
        Check::Ready(value("files").into())
    } else {
        Check::Needs(needs)
    }
}

pub fn check(wsl: &Wsl) -> Check {
    match gather(wsl) {
        Ok(facts) => diagnose(&facts, &wsl.distro),
        Err(e) => Check::Cannot(format!("{e:#}")),
    }
}

fn gather(wsl: &Wsl) -> Result<Facts> {
    let system = std::env::var("SystemRoot").unwrap_or(r"C:\Windows".into());
    let mut facts = Facts {
        nvidia: Path::new(&system).join(r"System32\nvEncodeAPI64.dll").exists(),
        ..Facts::default()
    };
    if !facts.nvidia || !wsl.exe.exists() {
        return Ok(facts);
    }
    let out = wsl.ask(&["--version"])?;
    facts.version = version(&out.text).filter(|_| out.fine);
    if facts.version.is_none() {
        return Ok(facts);
    }
    facts.distros = distros(wsl)?;
    if facts.distros.iter().any(|d| d.eq_ignore_ascii_case(&wsl.distro)) {
        let script = format!(
            "export LC_ALL=C
             [ -e /etc/arch-release ] && echo arch=yes
             [ -e /usr/lib/wsl/lib/libnvidia-encode.so.1 ] && echo encoder=yes
             echo missing=$(pacman -T {PROGRAMS} < /dev/null)
             echo user=$(getent passwd 1000)
             echo files=$(cat /usr/lib/winarny/mark 2> /dev/null)
             exit 0\n"
        );
        let out = Wsl::run(wsl.inside().args(["/bin/sh", "-s"]), script.as_bytes(), |_| {})?;
        facts.inside = Some(if out.fine { Ok(out.text) } else { Err(out.text) });
    }
    Ok(facts)
}

/// Their names, the default one first. Fails quietly without any.
pub fn distros(wsl: &Wsl) -> Result<Vec<String>> {
    let out = wsl.ask(&["--list", "--quiet"])?;
    Ok(if out.fine {
        out.text.lines().map(str::to_owned).collect()
    } else {
        Vec::new()
    })
}

fn say(what: &str) {
    println!("> {what}");
}

/// Who the Linux user is to be. Not `Debug`, so that no log can have it.
pub struct Account {
    /// None for the user that is there already.
    pub name: Option<String>,
    pub password: String,
}

/// Names that Arch has for its own users and groups.
const TAKEN: &str = "root sys mem ftp mail log smmsp proc games lock network floppy scanner power nobody adm wheel \
     empower utmp audio clock disk input kmem kvm lp optical render sgx storage tty uucp video users rfkill alpm bin \
     daemon http dbus tss uuidd seat avahi polkitd git rtkit colord geoclue";

impl Account {
    pub fn name_problem(&self) -> Option<&'static str> {
        let name = self.name.as_deref()?;
        let fine = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-';
        if name.is_empty() {
            Some("Linux needs a user name.")
        } else if name.len() > 32 {
            Some("The user name can have 32 letters at most.")
        } else if !name.starts_with(|c: char| c.is_ascii_lowercase()) || !name.chars().all(fine) {
            Some(
                "The user name has to start with a small letter, and can only have small letters a to z, digits, - and _.",
            )
        } else if name.starts_with("systemd-") || TAKEN.split_whitespace().any(|t| t == name) {
            Some("Linux uses this name itself. Choose another one.")
        } else {
            None
        }
    }

    pub fn problem(&self) -> Option<&'static str> {
        self.name_problem().or(if self.password.is_empty() {
            Some("The password is empty.")
        } else if self.password.chars().any(char::is_control) {
            Some("The password has a sign in it that can't be typed.")
        } else {
            None
        })
    }

    /// For another process of ours: the name, if any, and the password.
    pub fn to_lines(&self) -> String {
        format!("{}\n{}\n", self.name.as_deref().unwrap_or(""), self.password)
    }
    pub fn from_lines(text: &str) -> Result<Account> {
        let mut lines = text.lines();
        let name = lines.next().context("no user name")?;
        let account = Account {
            name: (!name.is_empty()).then(|| name.to_owned()),
            password: lines.next().context("no password")?.to_owned(),
        };
        match account.problem() {
            Some(why) => bail!(why),
            None => Ok(account),
        }
    }
}

/// Sets the password, and lets the user do with it what needs root.
fn set_password(wsl: &Wsl, password: &str) -> Result<()> {
    say("Setting the password");
    let script = "set -e
export LC_ALL=C
name=$(getent passwd 1000 | cut -d: -f1)
usermod --append --groups wheel \"$name\"
umask 337
# sudo takes no notice of names with a dot, so it never sees half a file.
new=/etc/sudoers.d/winarny.new
rm -f $new
echo '%wheel ALL=(ALL:ALL) ALL' > $new
visudo -cqf $new
mv -f $new /etc/sudoers.d/winarny
echo \"user=$name\"
";
    let said = wsl.script(script, |_| {}).context("allowing sudo")?;
    let name = said.lines().find_map(|l| l.strip_prefix("user=")).unwrap_or("").trim();
    ensure!(!name.is_empty(), "there is no Linux user");
    // Through a pipe, as other programs can read what a command is given.
    let line = format!("{name}:{password}\n");
    let out = Wsl::run(wsl.inside().arg("chpasswd"), line.as_bytes(), |_| {})?;
    ensure!(out.fine, "setting the password: {}", explain(&out.text));
    Ok(())
}

/// Installs all that is missing, and tells how it goes on lines that begin
/// with ">".
pub fn run(wsl: &Wsl, account: Option<&Account>) -> Result<()> {
    let name = account.and_then(|a| a.name.clone()).unwrap_or_else(suggested_name);
    install(wsl, &name)?;
    account.map_or(Ok(()), |a| set_password(wsl, &a.password))
}

fn install(wsl: &Wsl, name: &str) -> Result<()> {
    let mut before = None;
    loop {
        let need = match check(wsl) {
            Check::Ready(_) => return Ok(()),
            Check::Cannot(why) => bail!(why),
            Check::Needs(all) => all.into_iter().next().context("nothing to do")?,
        };
        if before.as_ref() == Some(&need) {
            ensure!(need != Need::Wsl, RESTART);
            bail!("It's still necessary to {}.", need.describe());
        }
        match &need {
            Need::Wsl => {
                say("Turning on WSL. Windows asks for your permission.");
                elevated(wsl, "--install --no-distribution")?;
            }
            Need::NewerWsl => {
                say("Updating WSL. Windows may ask for your permission.");
                let out = Wsl::run(wsl.command().arg("--update"), b"", |l| println!("{l}"))?;
                ensure!(out.fine, "updating WSL: {}", explain(&out.text));
            }
            Need::Arch => install_arch(wsl, name)?,
            Need::Programs(_) => furnish(wsl, name, fastest(wsl))?,
            Need::User => furnish(wsl, name, None)?,
        }
        before = Some(need);
    }
}

/// The fastest of Arch's servers, unless this is only a test.
fn fastest(wsl: &Wsl) -> Option<&'static str> {
    if !wsl.real {
        return None;
    }
    say("Looking for the fastest server");
    servers::fastest()
}

fn install_arch(wsl: &Wsl, name: &str) -> Result<()> {
    let default = distros(wsl)?.into_iter().next();
    let server = fastest(wsl);
    say("Downloading Arch Linux");
    let own = server.is_some_and(|server| {
        let done = servers::install_image(wsl, server);
        done.inspect_err(|e| println!("WSL has to do it: {e:#}")).is_ok()
    });
    if !own {
        say("Downloading Arch Linux");
        let args = ["--install", "archlinux", "--name", &wsl.distro, "--no-launch"];
        let out = Wsl::run(wsl.command().args(args), b"", |l| println!("{l}"))?;
        ensure!(out.fine, "{}", explain(&out.text));
    }
    // The user's own choice stays, whatever WSL makes of a new one.
    if let Some(default) = default
        && distros(wsl)?.first() != Some(&default)
    {
        wsl.ask(&["--set-default", &default])?;
    }
    furnish(wsl, name, server)?;
    // It reads who the usual user is when it starts.
    wsl.ask(&["--terminate", &wsl.distro])?;
    Ok(())
}

/// The name in Windows, if Linux takes it.
pub fn suggested_name() -> String {
    user_name(&std::env::var("USERNAME").unwrap_or_default())
}

/// A name that Linux takes, like the one in Windows.
fn user_name(windows: &str) -> String {
    let name: String = windows
        .to_lowercase()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(30)
        .collect();
    let account = Account {
        name: Some(name),
        password: String::new(),
    };
    match (account.name_problem(), account.name) {
        (None, Some(name)) => name,
        _ => "winarny".into(),
    }
}

/// Bytes, from what pacman says, such as "446.15 MiB".
fn bytes(text: &str) -> Option<u64> {
    let (number, unit) = text.trim().split_once(' ')?;
    let unit = match unit {
        "B" => 0,
        "KiB" => 10,
        "MiB" => 20,
        "GiB" => 30,
        _ => return None,
    };
    Some((number.parse::<f64>().ok()? * f64::from(1u32 << unit)) as u64)
}

/// Follows what pacman says while it installs.
#[derive(Default)]
struct Pacman {
    /// How much it loads, while it does.
    loading: Option<u64>,
    packages: u64,
    installed: u64,
}

impl Pacman {
    /// What a line means: a new step, and how far that is.
    fn hear(&mut self, line: &str) -> (Option<String>, Option<Progress>) {
        if let Some(got) = line.strip_prefix("@got ") {
            let progress = |total| Progress::new(Unit::Bytes, got.trim().parse().ok()?, total);
            return (None, self.loading.and_then(progress));
        }
        if let Some((n, _)) = line.strip_prefix("Package (").and_then(|l| l.split_once(')')) {
            self.packages = n.parse().unwrap_or(0);
            self.installed = 0;
        } else if line.starts_with("Total Download Size") {
            self.loading = line.split_once(':').and_then(|(_, size)| bytes(size));
            return (Some("Downloading the packages".into()), None);
        } else if line.starts_with("checking keyring") {
            self.loading = None;
            return (Some("Checking the packages".into()), None);
        }
        for (what, step) in [("installing ", "Installing"), ("upgrading ", "Updating")] {
            // "installing firefox..."
            if let Some(name) = line.strip_prefix(what).and_then(|l| l.strip_suffix("...")) {
                self.loading = None;
                self.installed += 1;
                let progress = Progress::new(Unit::Packages, self.installed, self.packages);
                return (Some(format!("{step} {name}")), progress);
            }
        }
        (None, None)
    }
}

/// Shell functions for scripts that run pacman.
const PACMAN: &str = r#"set -e
export LC_ALL=C.UTF-8 # what it says is read by us
# The given server goes first, unless the user chose others.
prefer() {
    list=/etc/pacman.d/mirrorlist
    if [ -n "$1" ] && ! grep "^ *Server" $list | grep -qv "\.mirror\.pkgbuild\.com/"; then
        { grep "//$1/" $list; grep -v "//$1/" $list; } > $list.new && mv $list.new $list
    fi
}
size() { du -sb /var/cache/pacman/pkg 2> /dev/null | cut -f1; }
# Runs a command, and says meanwhile how much is loaded.
watched() {
    had=$(size)
    while kill -0 $$ 2> /dev/null; do
        echo "@got $(($(size) - had))"
        sleep 1
    done < /dev/null &
    watch=$!
    trap "kill $watch 2> /dev/null" EXIT
    code=0
    "$@" < /dev/null || code=$?
    kill $watch
    trap - EXIT
    return $code
}
"#;

/// Runs a script with these functions, and tells how far pacman is.
fn follow(wsl: &Wsl, script: &str) -> Result<String> {
    let pacman = Mutex::new(Pacman::default());
    wsl.script(&format!("{PACMAN}{script}"), |line| {
        if !line.starts_with("@got ") {
            println!("{line}");
        }
        let mut pacman = pacman.lock().unwrap_or_else(|e| e.into_inner());
        let (step, progress) = pacman.hear(line);
        step.iter().for_each(|s| say(s));
        progress.into_iter().for_each(Progress::tell);
    })
}

/// Updates all of Arch, and gives how many packages are new. Arch only works if
/// all of it is of the same age, so there is no choice of some.
pub fn update(wsl: &Wsl) -> Result<usize> {
    let server = fastest(wsl).unwrap_or_default();
    say("Looking for updates");
    let script = format!(
        r#"prefer "{server}"
# What an update that was cut off left behind; pacman would wait for it forever.
lock=/var/lib/pacman/db.lck
if [ -e $lock ] && ! pidof pacman > /dev/null; then rm -f $lock; fi
before=$(mktemp)
pacman -Q > $before
# The newest packages may be signed with keys that only a newer keyring has.
watched pacman -Sy --noconfirm --needed --noprogressbar archlinux-keyring
watched pacman -Su --noconfirm --noprogressbar
echo "updated=$(pacman -Q | grep -cvxFf $before)"
rm -f $before
"#
    );
    let said = follow(wsl, &script).context("updating Linux")?;
    let count = said.lines().rev().find_map(|l| l.strip_prefix("updated="));
    count
        .and_then(|n| n.parse().ok())
        .context("Linux doesn't say what was updated")
}

/// Puts the programs and the user into the distro. Does no harm if they are
/// there already.
fn furnish(wsl: &Wsl, name: &str, server: Option<&str>) -> Result<()> {
    say("Installing the desktop. This takes a few minutes.");
    let server = server.unwrap_or_default();
    let script = format!(
        "if ! pacman-key --list-keys > /dev/null 2>&1; then
    echo '> Preparing the keys that packages are checked with'
    pacman-key --init < /dev/null
    pacman-key --populate < /dev/null
fi
if [ -n \"$(pacman -T {PROGRAMS})\" ]; then
    prefer \"{server}\"
    # Arch only works if all of it is of the same age. So this adds what is
    # missing at the age of the rest, and updates all only if that is gone
    # from the servers, or on a new Arch.
    add='--noconfirm --needed --noprogressbar {PROGRAMS}'
    [ -e /var/lib/pacman/sync/extra.db ] && watched pacman -S $add || watched pacman -Syu $add
fi
echo '> Finishing'
if ! getent passwd 1000 > /dev/null; then
    useradd --create-home --uid 1000 {name}
    if ! grep -q '^\\[user\\]' /etc/wsl.conf 2> /dev/null; then
        printf '\\n[user]\\ndefault={name}\\n' >> /etc/wsl.conf
    fi
fi
usermod --append --groups input,render,video \"$(getent passwd 1000 | cut -d: -f1)\"
"
    );
    follow(wsl, &script).context("installing the desktop")?;
    say("Setting up the language");
    set_language(wsl)
}

/// The Linux name of a language like en-GB, if it has a region.
fn language(windows: &str) -> Option<String> {
    let mut parts = windows.split('-');
    let (first, region) = (parts.next()?, parts.next_back()?);
    let fine = (2..=3).contains(&first.len())
        && first.bytes().all(|b| b.is_ascii_lowercase())
        && region.len() == 2
        && region.bytes().all(|b| b.is_ascii_uppercase());
    fine.then(|| format!("{first}_{region}"))
}

/// The language that Windows itself is shown in.
fn windows_language() -> Option<String> {
    use windows::Win32::Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName, MAX_LOCALE_NAME};
    let mut name = [0; MAX_LOCALE_NAME as usize];
    // SAFETY: plain calls; the buffer is a local.
    let n = unsafe { LCIDToLocaleName(GetUserDefaultUILanguage().into(), Some(&mut name), 0) };
    language(&String::from_utf16_lossy(&name[..usize::try_from(n - 1).ok()?]))
}

/// Sets up the language in the distro, which does no harm if it is there
/// already. Runs once for each version, so that older installations get it.
pub fn set_language(wsl: &Wsl) -> Result<()> {
    let wanted = windows_language().unwrap_or_default();
    let script = format!(
        r#"set -e
# The language of Windows, and the one that WSL asks for. Arch has none at first.
export LC_ALL=C
usual=en_US new=
for l in en_US "{wanted}" "${{LANG%%.*}}"; do
    case $l in ""|C|POSIX|*[!a-zA-Z_]*) continue;; esac
    [ -e "/usr/share/i18n/locales/$l" ] || continue
    [ "$l" != "{wanted}" ] || usual=$l
    ! locale -a | grep -qx "$l.utf8" || continue
    new=1
    grep -q "^$l.UTF-8 UTF-8" /etc/locale.gen 2> /dev/null || echo "$l.UTF-8 UTF-8" >> /etc/locale.gen
done
[ -z "$new" ] || locale-gen < /dev/null
# One that the user chose stays.
case $(sed -n "s/^LANG=//p" /etc/locale.conf 2> /dev/null | tr -d "\"'") in ""|C|C.*|POSIX)
    [ ! -e /etc/locale.conf ] || sed -i "/^LANG=/d" /etc/locale.conf
    echo "LANG=$usual.UTF-8" >> /etc/locale.conf
esac
"#
    );
    wsl.script(&script, |_| {}).context("setting up the language")?;
    Ok(())
}

/// Runs wsl.exe as administrator, for which Windows asks the user.
fn elevated(wsl: &Wsl, args: &str) -> Result<()> {
    use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED};
    use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
    use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::core::{HSTRING, PCWSTR, w};
    if !wsl.real {
        let args: Vec<_> = args.split(' ').collect();
        let out = wsl.ask(&args)?;
        ensure!(out.fine, "{}", explain(&out.text));
        return Ok(());
    }
    let (file, args) = (HSTRING::from(wsl.exe.as_path()), HSTRING::from(args));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: 1,
        ..Default::default()
    };
    let mut code = 0;
    // SAFETY: the texts outlive the call; the handle is ours to close.
    unsafe {
        if let Err(e) = ShellExecuteExW(&mut info) {
            ensure!(
                e.code() != ERROR_CANCELLED.to_hresult(),
                "Windows needs your permission to turn on WSL."
            );
            return Err(e).context("turning on WSL");
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let asked = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        asked?;
    }
    const NEEDS_RESTART: u32 = 3010;
    ensure!(code != NEEDS_RESTART, RESTART);
    ensure!(code == 0, "turning on WSL failed ({code:#x})");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(inside: &str) -> Facts {
        Facts {
            nvidia: true,
            version: Some((2, 7, 14)),
            distros: vec!["NixOS".into(), "winarny-arch".into()],
            inside: Some(Ok(inside.into())),
        }
    }
    const GOOD: &str = "arch=yes\nencoder=yes\nmissing=\nuser=me:x:1000:\nfiles=abc\n";

    #[test]
    fn what_is_missing_is_found() {
        let name = "winarny-arch";
        assert_eq!(diagnose(&facts(GOOD), name), Check::Ready("abc".into()));
        let nothing = Facts {
            nvidia: true,
            ..Facts::default()
        };
        assert_eq!(diagnose(&nothing, name), Check::Needs(vec![Need::Wsl, Need::Arch]));
        let old = Facts {
            version: Some((2, 5, 9)),
            ..facts(GOOD)
        };
        assert_eq!(diagnose(&old, name), Check::Needs(vec![Need::NewerWsl]));
        assert_eq!(diagnose(&facts(GOOD), "other"), Check::Needs(vec![Need::Arch]));
        let bare = GOOD
            .replace("missing=", "missing=firefox mesa")
            .replace("me:x:1000:", "");
        assert_eq!(
            diagnose(&facts(&bare), name),
            Check::Needs(vec![Need::Programs(2), Need::User])
        );
    }

    #[test]
    fn what_cannot_work_is_said() {
        let name = "winarny-arch";
        assert!(matches!(diagnose(&Facts::default(), name), Check::Cannot(_)));
        assert!(matches!(
            diagnose(&facts(&GOOD.replace("encoder=yes", "")), name),
            Check::Cannot(_)
        ));
        assert!(matches!(
            diagnose(&facts(&GOOD.replace("arch=yes", "")), name),
            Check::Cannot(_)
        ));
        let failed = |text: &str| Facts {
            inside: Some(Err(text.into())),
            ..facts("")
        };
        assert_eq!(
            diagnose(&failed("x/HCS_E_HYPERV_NOT_INSTALLED"), name),
            Check::Needs(vec![Need::Wsl])
        );
        assert!(matches!(diagnose(&failed("disk not found"), name), Check::Cannot(_)));
    }

    #[test]
    fn pacman_is_understood() {
        let mut p = Pacman::default();
        assert_eq!(p.hear("@got 5"), (None, None));
        p.hear("Package (2)       Old Version  New Version  Net Change  Download Size");
        let (step, _) = p.hear("Total Download Size:    446.15 MiB");
        assert_eq!(step.as_deref(), Some("Downloading the packages"));
        let half = Progress::new(Unit::Bytes, 1 << 20, 467_822_182);
        assert_eq!(p.hear("@got 1048576"), (None, half));
        assert_eq!(p.hear("Total Installed Size:  1698.42 MiB"), (None, None));
        p.hear("checking keyring...");
        assert_eq!(p.hear("@got 1048576"), (None, None), "it comes late");
        p.hear("upgrading mesa...");
        let (step, progress) = p.hear("installing firefox...");
        assert_eq!(step.as_deref(), Some("Installing firefox"));
        assert_eq!(progress, Progress::new(Unit::Packages, 2, 2));
        assert_eq!(bytes("312.25 KiB"), Some(319_744));
        assert_eq!(bytes("much"), None);
    }

    #[test]
    fn languages_get_their_linux_name() {
        assert_eq!(language("en-GB").as_deref(), Some("en_GB"));
        assert_eq!(language("sr-Latn-RS").as_deref(), Some("sr_RS"));
        for none in ["", "en", "en-150", "x\"-GB", "en-gb"] {
            assert_eq!(language(none), None, "{none}");
        }
    }

    #[test]
    fn user_names_suit_linux() {
        assert_eq!(user_name("Anna"), "anna");
        assert_eq!(user_name("Ana Maria-2"), "anamaria2");
        assert_eq!(user_name("Žiga"), "iga");
        assert_eq!(user_name("7of9"), "winarny");
        assert_eq!(user_name("root"), "winarny");
    }

    #[test]
    fn bad_names_and_passwords_are_refused() {
        let problem = |name: &str, password: &str| {
            let account = Account {
                name: Some(name.into()),
                password: password.into(),
            };
            account.problem().is_some()
        };
        for fine in ["anna", "a", "anna-maria_2"] {
            assert!(!problem(fine, "x"), "{fine}");
        }
        let long = "a".repeat(33);
        for bad in [
            "",
            "Anna",
            "2a",
            "-a",
            "a b",
            "a:b",
            "a;b",
            "$(id)",
            "ž",
            "a\n",
            "root",
            "wheel",
            "systemd-x",
            &long,
        ] {
            assert!(problem(bad, "x"), "{bad}");
        }
        assert!(problem("anna", ""));
        assert!(problem("anna", "a\nroot:b"));
        assert!(!problem("anna", " ä:\"$(id) "));
    }

    #[test]
    fn accounts_survive_the_way_to_the_setup() {
        for name in [None, Some("anna".to_owned())] {
            let account = Account {
                name,
                password: " a:b ".into(),
            };
            let back = Account::from_lines(&account.to_lines()).unwrap();
            assert!(back.name == account.name && back.password == account.password);
        }
        assert!(Account::from_lines("anna\n").is_err());
        assert!(Account::from_lines("a b\nx\n").is_err());
    }
}
