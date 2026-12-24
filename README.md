# Winarny

A real Linux desktop (Arch Linux with Hyprland) in a window on Windows, at up
to 4K and 240 Hz. Linux runs in WSL 2 and draws on the GPU. Its picture is
encoded there, sent over an encrypted local connection and decoded by the
Windows program.

> **This is a beta.** It works well on the PC it's made on, but hasn't been tested on
> others yet, or on one without WSL. If something goes wrong, please
> [open an issue](https://github.com/st1vc3/winarny/issues).

**[Download winarny.exe](https://github.com/st1vc3/winarny/releases/latest/download/winarny.exe)**
(the [latest release](https://github.com/st1vc3/winarny/releases/latest), for Windows 11 with an NVIDIA graphics card)

Windows may warn you when you open it, because the program isn't signed. If you
downloaded it from here and want to run it, choose **More info** and then **Run anyway**.

![The Linux desktop with Firefox, a terminal and the file manager](docs/desktop.png)

A video plays in Firefox while more windows open. This recording shows 15 pictures a
second; the desktop itself ran at 60 here, and can do up to 240.

![A video playing in Firefox while a terminal, the file manager and the program starter open](docs/demo.webp)

## Use

<img src="docs/launcher.png" width="460" alt="The launcher, with its Start desktop button">

Open `winarny.exe` and press **Start desktop**. If WSL, Arch or programs in it
are missing, the button says **Install** and the window lists what it will do.
A first installation asks for a Linux user name and a password, and downloads
about 500 MB. It takes the fastest of Arch's servers, after trying each for a few
seconds, and the button shows how far it is.

**Update Linux** brings Arch and everything in it, such as Firefox, up to date.
Nothing does that by itself, so press it now and then, with the desktop closed. An
update can't be undone with a button. If something no longer works after one, the
packages from before may still be in `/var/cache/pacman/pkg`, and `pacman -U`
installs them again.

**A newer Winarny:** the launcher asks GitHub for one each time it opens, and then shows
a button that downloads it, compares its checksum with the one on GitHub, replaces the
program and opens it again. Without a connection it just doesn't ask. To turn this off,
change `updates=true` to `updates=false` in `%LOCALAPPDATA%\winarny\settings.txt`, or
write that line into a new file there.

Needs an NVIDIA graphics card with a current driver, and Windows 11.

| Keys | |
|---|---|
| Win+Shift+Q | Close the desktop **and everything open in it**, without asking |
| Ctrl+Alt+Home | Back to Windows; the desktop keeps running |
| Win+Q, Win+Enter | Terminal |
| Win+Space, Win+R | Start a program |
| Win+E | Files (Thunar) |
| Win+C | Close a window |
| Win+V | Let a window float, or put it back |
| Win+arrows | Go to another window |
| Win+1 … 0 | Go to a workspace; with Shift, move the window there |

- **Status bar:** click a workspace's number to go there. It lists those that have
  windows, and the one you are on.
- **Held keys** repeat as set in Windows, not in Hyprland, whose `repeat_rate`
  is 0 on purpose: over remote control a key's release can come late or never,
  and Linux would go on repeating it. Shortcuts with the Windows key happen once,
  however long they are held.
- **Ctrl+scroll** zooms one step for each notch of the wheel. The small movements
  of a trackpad or fine wheel are collected until they make a notch. Without
  Ctrl they scroll as they come.
- **Keyboard layout:** that of Windows. The desktop gets every key, so switch in the
  taskbar, or with the Windows keys after Ctrl+Alt+Home, and Linux follows. A
  layout that Linux doesn't have becomes the usual one of its language. To choose
  one yourself, use Linux' name for it: `.\run-desktop.ps1 -Fullscreen -Layout de`.
- **Clipboard:** text, images and files, both ways, while the desktop is in
  front.
- **Sound:** Linux plays through Windows.
- **Microphone:** open only while a Linux program records. The launcher has a
  switch; while it is on, any Linux program may record.
- **Firefox** decodes video on the GPU with its sandbox on.
- **Language:** that of Windows. To choose another, add it to `/etc/locale.gen`, run
  `locale-gen` and name it in `/etc/locale.conf`.
- **Also installed:** the Thunar file manager, `git`, `fastfetch`, `wl-clipboard` to
  copy and paste in the terminal (`wl-copy`, `wl-paste`), and the Nerd Fonts symbols,
  which the status bar needs for its icons.

Your own Hyprland settings go in `~/.config/winarny/hyprland.lua` in Linux, and those
for the status bar, which replace Winarny's, in `~/.config/waybar/config.jsonc`. The
launcher keeps its settings and log in `%LOCALAPPDATA%\winarny`, and the desktop
keeps logs in `~/.local/share/winarny/logs`.

### Linux user and password

Linux asks for the password when you use `sudo`, for example to install a program:
`sudo pacman -S gimp`. The desktop itself starts without it. **Account** in the
launcher sets a new password, also if you forgot the old one, or if your Linux
is from before Winarny asked for one. It doesn't change the user's name.

Winarny doesn't keep the password. It doesn't protect Linux from others who use your
Windows account, as `wsl -u root` needs no password.

### Start menu and uninstalling

Pressing **Install** or **Start desktop** also puts Winarny in the Start menu, for
your Windows user only. The entry opens a copy in `%LOCALAPPDATA%\Programs\Winarny`,
so the downloaded file can go. If you open a newer `winarny.exe` from elsewhere and press
the button there, it replaces the copy.

To remove it, choose **Uninstall** under *Settings > Apps > Installed apps*, or run
`.\winarny.exe uninstall`. It asks whether to delete `winarny-arch` too, **with all
files in it**, or to keep it for a later installation. WSL and other distros stay.
So do copies of `winarny.exe` elsewhere, and shortcuts made by hand.

### Processor and memory

Linux can use all processor cores, shared with Windows, and up to about half of
the memory. These are WSL's defaults. To change them, create `.wslconfig` in your
Windows user folder, for example:

```ini
[wsl2]
processors=12
memory=40GB
```

It counts for all WSL distros together, and from the next start of WSL.
`wsl --shutdown` stops it, and closes everything open in every distro.

### From a console

```powershell
.\winarny.exe check                              # what is missing
.\winarny.exe setup                              # install it, without a password for sudo
.\winarny.exe update                             # update all of Linux
.\winarny.exe upgrade | Out-Host                 # replace winarny.exe with the newest one
.\run-desktop.ps1 -Fullscreen -Run "firefox"    # start, and wait for the end
```

`run-desktop.ps1` only passes its options to `winarny.exe start`, and exists
because PowerShell doesn't wait for a program without a console.

`.\winarny.exe licenses` prints the licenses of all that is in the program; the
**Licenses** button shows them too.

## Limits

- Not tested: turning on or updating WSL on a PC that needs it, copy-protected
  streaming, voice calls.
- Images on the clipboard can have up to 24 MB as PNG and 50 megapixels.
- Broken video data can still crash the decoder now and then, inside Mesa.
  Firefox then goes on with the CPU.

## To do: less delay

It takes 17 to 19 ms from Linux drawing a picture to it being on the screen.
Measured on 2026-12-24 with 0.1.5, in 4K at 240 Hz on an RTX 4070 Ti (medians):

| Step | Time | Name in the output |
|---|---|---|
| Drawn until encoded | 9 ms | `encode` |
| To Windows | 0.2 ms | `send` |
| Handing it to the decoder | 0.3 ms | `decode call` |
| Finishing it and waiting for the screen | 6 to 9 ms | `decoded to on screen` |

To measure it again, with nothing else open. The mouse moves by itself:

```powershell
.\run-desktop.ps1 -Fullscreen -NoMicrophone -Seconds 14 -Run 'foot' -HostOptions '--demo','pause','--ahead','2'
```

Compare `TOTAL drawn to on screen`, and also `time between shown frames` and
`decoded but replaced`, which show whether it got less smooth.

What to try, in this order:

1. **Encoding** (`crates/agent/src/nvenc.rs`). First find out how much of the 9 ms
   is encoding, and how much is copying and waiting: a new picture comes every
   4.2 ms, so several overlap. Then set `splitEncodeMode`, which lets two encoder
   units share a picture. We don't set it yet; the driver may do so by itself.
2. **Waiting for the screen** (`crates/host/src/screen.rs`). `--ahead 1` instead of 2
   saved 2 to 3 ms, but skipped about 60 of 2,400 pictures instead of 10. It could
   become a "low delay" switch in the launcher.
3. **Not waiting for the refresh**, by presenting with tearing allowed. Only as a
   choice, as the picture can then show breaks in fast movement.

A guess at what is possible: 12 to 14 ms. After a change, also run `check.sh` and the
YouTube test (`.\bin\browser-test.ps1 youtube -Seconds 60`), for smooth video and GPU
decoding.

## Security

- Every start makes a new random 256-bit key. Both sides need it, and all that
  is sent is encrypted (Noise protocol, `snow`).
- The video decoder is a process of its own that can't read your files, use the
  network or start programs.
- None of this protects against malware that already runs as you.

## Parts

| Folder | |
|---|---|
| `crates/launcher` | `winarny.exe`: the window, setup and start |
| `crates/host` | The window that shows the desktop, input, sound, clipboard |
| `crates/proto` | The messages between both sides, and their encryption |
| `crates/session` | Starts and stops all that the desktop needs in Linux |
| `crates/agent` | Captures, encodes and sends the desktop |
| `crates/video` | The locked-in video decoder |
| `crates/driver` | The VA-API driver that passes Firefox's video to it |
| `crates/for-hyprland`, `crates/for-programs` | Loaded into Hyprland and its programs so that they use WSL's GPU |
| `crates/sys` | Definitions generated from C headers |
| `linux` | Settings for Hyprland and the status bar, and the video tests |
| `bin` | Tests of the running desktop |
| `docs` | The pictures and the recording in this file |

## Build

Everything is built in the `winarny-arch` distro, the Windows program too:

```powershell
wsl -d winarny-arch sh ./check.sh
```

That builds, tests, lints and puts a new `winarny.exe` here, with the Linux
programs inside. It needs these packages, and a Rust toolchain with the
`x86_64-pc-windows-gnu` target; `env.sh` says where that is kept:

    base-devel rustup mingw-w64-gcc ffnvcodec-headers mesa libva libdrm libxkbcommon wayland

GitHub runs the same `check.sh` on every push and pull request, in an Arch Linux
container, and then fails if it changed any code, which means the code wasn't formatted.

More tests, for a machine with the GPU:

```powershell
wsl -d winarny-arch bash linux/video/test.sh      # compares with CPU decoding
wsl -d winarny-arch bash linux/video/attack.sh    # tries to break the decoder
.\bin\launcher-test.ps1
.\bin\upgrade-test.ps1                          # a newer Winarny, from a made-up server
.\bin\install-test.ps1                           # Start menu and uninstalling, with a made-up user
wsl -d winarny-arch bash bin/clips.sh             # the clips for the next tests, once
.\bin\browser-test.ps1 'support,v1080' -Seconds 36
```

The first two need the `vgem` module, which starting the desktop loads.

Streaming in Firefox, in pieces as YouTube does, with five jumps and five changes
between 4K, 1080p and 720p. The second line plays 4K for four minutes instead:

```powershell
.\bin\browser-test.ps1 mse -Seconds 82
.\bin\browser-test.ps1 mse -Seconds 262 -Env 'MSE_STEPS=0 MSE_SECONDS=240'
```

Under `decoders`, `IsHardwareAccelerated=true` means the GPU. YouTube itself
(part `youtube`) stops sending video to an automated browser after about a
minute, or after a jump, so longer tests there have to be done by hand.

## License

MIT, see [LICENSE](LICENSE). `winarny.exe` also contains libraries of others, all
under licenses that allow passing it on together with their notices. Those are in
[THIRD-PARTY.txt](THIRD-PARTY.txt) and in the program itself, so `winarny.exe`
can be shared as a single file. `check.sh` collects them anew, and stops if a
library has a license that nobody has looked at yet.

The definitions in `crates/sys` are made from headers of
others, whose notices are in [crates/sys/NOTICES.txt](crates/sys/NOTICES.txt).
