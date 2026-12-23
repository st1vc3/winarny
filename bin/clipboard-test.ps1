# Copies text, images and files between Windows and the Linux desktop, both
# ways, and pastes them into Firefox and Explorer. For development. Uses the
# real clipboard, and puts back what was on it.
Set-Location (Split-Path $PSScriptRoot)
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type 'using System;using System.Runtime.InteropServices;public class Win{[DllImport("user32.dll")]public static extern IntPtr GetForegroundWindow();[DllImport("user32.dll")]public static extern void keybd_event(byte k,byte scan,int flags,IntPtr x);[DllImport("user32.dll")]public static extern int GetWindowThreadProcessId(IntPtr w,out int p);}'
$C = [Windows.Forms.Clipboard]
function Get-Front { $p = 0; [void][Win]::GetWindowThreadProcessId([Win]::GetForegroundWindow(), [ref]$p); (Get-Process -Id $p).ProcessName }
function Say($what, $ok, $more = '') { "{0,-58} {1} {2}" -f $what, ($ok ? 'ok' : 'FAILED'), ($ok ? '' : $more) }
function Invoke-Linux($script) { (($script -replace "`r") + "`n#") | wsl.exe -d winarny-arch --exec /bin/bash -c 'export XDG_RUNTIME_DIR=$(ls -dt /run/winarny/* | head -1) WAYLAND_DISPLAY=wayland-1; export HYPRLAND_INSTANCE_SIGNATURE=$(ls $XDG_RUNTIME_DIR/hypr | head -1); T=~/.local/share/winarny/clip-test; mkdir -p $T; cd $T; s=$(cat); wl-copy() { cat > .copy.$$; setsid -f wl-copy --foreground "$@" < .copy.$$ > /dev/null 2>&1; sleep .4; }; export -f wl-copy; exec bash -c "$s" < /dev/null' 2>&1 }
function Wait-For($test, $ms = 5000) { $w = [Diagnostics.Stopwatch]::StartNew(); do { try { $r = & $test } catch { $r = $null }; if ($r) { return $r }; Start-Sleep -Milliseconds 60 } while ($w.ElapsedMilliseconds -lt $ms) }
function Get-Title { (Invoke-Linux 'hyprctl clients -j | grep -oE "\"title\": \".*(pasted|waiting).*\"" | head -1') -join '' }
function Send-Paste { if ((Get-Front) -ne 'winarny') { throw "the desktop is not in front but $(Get-Front)" }; foreach ($k in (17, 0x1d, 0), (0x56, 0x2f, 0), (0x56, 0x2f, 2), (17, 0x1d, 2)) { [Win]::keybd_event($k[0], $k[1], $k[2], 0); Start-Sleep -Milliseconds 30 } }
function Get-Hash2($bitmap) { # of the pixels, as blue, green, red
    $bitmap = [Drawing.Bitmap]::new($bitmap) # from the top, whatever it was
    $r = [Drawing.Rectangle]::new(0, 0, $bitmap.Width, $bitmap.Height); $d = $bitmap.LockBits($r, 'ReadOnly', 'Format32bppRgb'); $b = New-Object byte[] ($d.Stride * $d.Height)
    [Runtime.InteropServices.Marshal]::Copy($d.Scan0, $b, 0, $b.Length); $bitmap.UnlockBits($d); for ($i = 3; $i -lt $b.Length; $i += 4) { $b[$i] = 0 }; [BitConverter]::ToString([Security.Cryptography.MD5]::Create().ComputeHash($b)).Replace('-', '').ToLower() }
$hash = 'ffmpeg -hide_banner -loglevel error -i - -f rawvideo -pix_fmt bgra - | python3 -c "import sys,hashlib;b=bytearray(sys.stdin.buffer.read());b[3::4]=bytes(len(b)//4);print(hashlib.md5(b).hexdigest())"'

$kept = [Windows.Forms.DataObject]::new(); $had = $C::GetDataObject()
foreach ($f in 'UnicodeText', 'Rich Text Format', 'HTML Format', 'FileDrop', 'Bitmap', 'PNG', 'Preferred DropEffect') { try { if ($had -and $had.GetDataPresent($f)) { $kept.SetData($f, $had.GetData($f)) } } catch {} }
$place = Join-Path $PSScriptRoot 'clip files'; Remove-Item $place -Recurse -ErrorAction Ignore
New-Item -ItemType Directory "$place\folder", "$place\to" | Out-Null
Set-Content "$place\note ü%.txt" 'from Windows'; Set-Content "$place\folder\in.txt" 'inside'
$desktop = Start-Process pwsh -PassThru -NoNewWindow -RedirectStandardOutput "$PSScriptRoot\clip.log" -ArgumentList '-NoProfile', '-File', "`"$PWD\run-desktop.ps1`"", '-Fullscreen', '-Seconds', '50', '-Run', "`"firefox file://$((wsl.exe -d winarny-arch --exec pwd).Trim())/bin/paste.html`""
try {
    if (-not (Wait-For { (Get-Title) -match 'waiting' } 25000)) { throw 'Firefox did not start' }
    Start-Sleep 1; "in front: $(Get-Front)"
    # Windows to Linux
    $b = [Drawing.Bitmap]::new(640, 360); $g = [Drawing.Graphics]::FromImage($b)
    $g.FillRectangle([Drawing.Drawing2D.LinearGradientBrush]::new([Drawing.Point]::new(0, 0), [Drawing.Point]::new(640, 360), 'Red', 'Blue'), 0, 0, 640, 360)
    $C::SetImage($b); $want = Get-Hash2 $b
    $got = Wait-For { $h = Invoke-Linux "wl-paste -t image/png | $hash"; $h -match $want ? $h : $null }
    Say 'image, Windows to Linux: the same pixels' $got "$(Invoke-Linux 'wl-paste -l')"
    Send-Paste; Say 'image pasted into Firefox' (Wait-For { (Get-Title) -match 'pasted .*image/png \d+ 640x360' }) (Get-Title)
    $l = [Collections.Specialized.StringCollection]::new(); $l.Add("$place\note ü%.txt") | Out-Null; $l.Add("$place\folder") | Out-Null; $C::SetFileDropList($l)
    $got = Wait-For { $r = Invoke-Linux 'wl-paste -t text/uri-list | tr -d "\r" | python3 -c "import sys,urllib.parse as u;[print(u.unquote(l.strip()[7:])) for l in sys.stdin]" | while read -r p; do if [ -d "$p" ]; then cat "$p"/*; else cat "$p"; fi; done'; "$r" -match 'from Windows' ? "$r" : $null }
    Say 'file and folder, Windows to Linux: readable there' ($got -match 'from Windows.*inside') "$got"
    $l.RemoveAt(1); $C::SetFileDropList($l); Start-Sleep 1
    Send-Paste; Say 'file pasted into Firefox' (Wait-For { (Get-Title) -match 'pasted note ü%.txt text/plain \d+ from Windows' }) (Get-Title)
    $C::SetText("words ü`r`nmore"); Say 'text, Windows to Linux' (Wait-For { ((Invoke-Linux 'wl-paste -n') -join '|') -eq 'words ü|more' }) "$(Invoke-Linux 'wl-paste -n')"
    # Linux to Windows
    $want = (Invoke-Linux "ffmpeg -hide_banner -loglevel fatal -y -f lavfi -i testsrc2=s=3840x2160 -frames:v 1 -pix_fmt rgb24 big.png; cat big.png | $hash; wl-copy -t image/png < big.png") | Select-Object -First 1
    $w = [Diagnostics.Stopwatch]::StartNew(); $got = Wait-For { $C::ContainsImage() ? $C::GetImage() : $null }; $took = $w.ElapsedMilliseconds
    Say '4K image, Linux to Windows: the same pixels' ($got -and (Get-Hash2 $got) -eq $want) "$($C::GetDataObject().GetFormats($false))"; "    there after about $took ms"
    $s = $C::GetData('PNG'); Say '    also as PNG' ($s -and (Get-Hash2 ([Drawing.Bitmap]::new([IO.Stream]$s))) -eq $want)
    Invoke-Linux 'echo from Linux > "a:b ü.txt"; mkdir -p dir; echo deep > dir/x.txt; printf "file://$PWD/a%%3Ab%%20%%C3%%BC.txt\r\nfile://$PWD/dir\r\n" | wl-copy -t text/uri-list' | Out-Null
    $got = Wait-For { $C::ContainsFileDropList() ? $C::GetFileDropList() : $null }
    Say 'files, Linux to Windows' (@($got).Count -eq 2 -and (Get-Content -LiteralPath @($got)[0]) -eq 'from Linux') "$got"
    (New-Object -ComObject Shell.Application).NameSpace("$place\to").Self.InvokeVerb('Paste')
    Say 'pasted by Explorer: file and folder are copied' (Wait-For { (Get-ChildItem "$place\to" -Recurse -File | Get-Content) -join ' ' -match 'from Linux' -and (Test-Path "$place\to\dir\x.txt") } 8000) "$(Get-ChildItem "$place\to" -Recurse)"
    Invoke-Linux 'test -e dir/x.txt && echo kept' | ForEach-Object { Say '    and the originals are still in Linux' ($_ -eq 'kept') }
    Invoke-Linux 'printf "https://example.com/\r\n" | wl-copy -t text/uri-list; sleep .3; printf "after" | wl-copy' | Out-Null
    Say 'text, Linux to Windows' (Wait-For { $C::GetText() -eq 'after' }) $C::GetText()
    Invoke-Linux 'printf "\211PNG\r\n\032\nbroken" | wl-copy -t image/png; sleep .7' | Out-Null
    Say 'a broken image changes nothing' ($C::GetText() -eq 'after')
} catch { "stopped: $_" } finally {
    if (-not $desktop.WaitForExit(52000)) { 'the desktop did not end' }
    if ($kept.GetFormats($false).Count) { $C::SetDataObject($kept, $true) } else { $C::Clear() }
    Remove-Item $place -Recurse; wsl.exe -d winarny-arch --exec /bin/sh -c 'rm -r ~/.local/share/winarny/clip-test'
}
Get-Content "$PSScriptRoot\clip.log" | Select-String 'frames in|time between shown|clipboard|usable|shared|rror|reached|TOTAL'