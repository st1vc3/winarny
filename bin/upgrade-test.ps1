# Lets copies of the launcher replace themselves with a "newer" one, which a
# small server on this PC has in place of GitHub. A script stands in for
# wsl.exe, so that no Linux is touched. For development. Another program than
# the one here, such as an older release, can be tested with -Program.
param([string]$Program = "$(Split-Path $PSScriptRoot)\winarny.exe")
Set-Location (Split-Path $PSScriptRoot)
Add-Type -AssemblyName System.Drawing
Add-Type 'using System;using System.Text;using System.Runtime.InteropServices;public class U{public struct R{public int l,t,r,b;}
[DllImport("user32.dll",CharSet=CharSet.Unicode)]public static extern IntPtr FindWindow(string c,string n);[DllImport("user32.dll")]public static extern IntPtr GetDlgItem(IntPtr w,int i);[DllImport("user32.dll",CharSet=CharSet.Unicode)]public static extern int GetWindowText(IntPtr w,StringBuilder s,int n);[DllImport("user32.dll")]public static extern bool PostMessage(IntPtr w,int m,IntPtr a,IntPtr b);[DllImport("user32.dll")]public static extern bool IsWindowVisible(IntPtr w);[DllImport("user32.dll")]public static extern bool PrintWindow(IntPtr w,IntPtr dc,int f);[DllImport("user32.dll")]public static extern bool GetWindowRect(IntPtr w,out R r);[DllImport("user32.dll")]public static extern bool SetProcessDPIAware();[DllImport("user32.dll")]static extern IntPtr WindowFromPoint(long p);[DllImport("user32.dll")]static extern IntPtr GetAncestor(IntPtr w,int f);public static bool Seen(IntPtr w){R r;GetWindowRect(w,out r);foreach(int i in new[]{1,2,3}){long x=r.l+(r.r-r.l)*i/4,y=r.t+(r.b-r.t)*i/4;if(GetAncestor(WindowFromPoint(y<<32|x),2)!=w)return false;}return true;}}'
[void][U]::SetProcessDPIAware()
function Win { [U]::FindWindow('winarny-launcher', [NullString]::Value) }
function Text($i) { $s = [Text.StringBuilder]::new(99); [void][U]::GetWindowText([U]::GetDlgItem((Win), $i), $s, 99); "$s" }
function Wait-For($test, $s = 10) { $w = [Diagnostics.Stopwatch]::StartNew(); while ($w.Elapsed.TotalSeconds -lt $s) { if (& $test) { return $true }; Start-Sleep -Milliseconds 50 }; $false }
function Shot($to) { Start-Sleep -Milliseconds 400; $r = New-Object U+R; $w = Win; [void][U]::GetWindowRect($w, [ref]$r); $b = [Drawing.Bitmap]::new($r.r - $r.l, $r.b - $r.t); $g = [Drawing.Graphics]::FromImage($b); $dc = $g.GetHdc(); [void][U]::PrintWindow($w, $dc, 2); $g.ReleaseHdc($dc); $b.Save("$PSScriptRoot\upgrade-$to.png") }
if ((Win) -ne 0) { 'Winarny is open; close it first'; exit 1 }
$d = New-Item -ItemType Directory "$env:TEMP\winarny upgrade-test $PID"; $was = $env:LOCALAPPDATA; $env:LOCALAPPDATA = "$d\Local"
Set-Content "$d\wsl.cmd" "@echo off`r`nif `"%~1`"==`"--version`" echo WSL version: 2.7.14.0`r`nif `"%~1`"==`"--list`" echo winarny-arch`r`nif `"%~1`"==`"-d`" (echo arch=yes& echo encoder=yes& echo missing=& echo user=a)`r`nexit /b 0"
# The "newer" one is the same with something added, which Windows ignores.
$bytes = [IO.File]::ReadAllBytes($Program) + [byte[]](1..16); [IO.File]::WriteAllBytes("$d\newer.exe", $bytes)
$sum = (Get-FileHash "$d\newer.exe").Hash; $port = Get-Random -Minimum 20000 -Maximum 40000; $url = "http://localhost:$port"
$share = [hashtable]::Synchronized(@{ sum = $sum; tag = 'v7.8.9'; file = $bytes; asked = [Collections.ArrayList]::new() })
$http = [Net.HttpListener]::new(); $http.Prefixes.Add("$url/"); $http.Start()
$ps = [PowerShell]::Create().AddScript({ param($http, $share)
    while ($http.IsListening) {
        try { $c = $http.GetContext() } catch { break }
        [void]$share.asked.Add($c.Request.Url.AbsolutePath)
        $b = if ($c.Request.Url.AbsolutePath -eq '/latest') { [Text.Encoding]::UTF8.GetBytes("{`"tag_name`": `"$($share.tag)`", `"assets`": [{`"name`": `"winarny.exe`", `"size`": $($share.file.Length), `"digest`": `"sha256:$($share.sum)`"}]}") } else { $share.file }
        $c.Response.ContentLength64 = $b.Length; $c.Response.OutputStream.Write($b, 0, $b.Length); $c.Response.Close()
    } }).AddArgument($http).AddArgument($share); [void]$ps.BeginInvoke()
$exe = "$d\winarny.exe"; $mine = (Get-FileHash $Program).Hash
function Open-It { Copy-Item $Program $exe -Force; $script:p = Start-Process $exe -PassThru -ArgumentList '--entry=', '--wsl', "`"$d\wsl.cmd`"", '--releases', $url, '--own-version', '0.0.1'; [void](Wait-For { (Win) -ne 0 }) }
function Offered { [U]::IsWindowVisible([U]::GetDlgItem((Win), 23)) }
function Close-It { [void][U]::PostMessage((Win), 0x10, 0, 0); [void](Wait-For { -not (Get-Process winarny -ErrorAction Ignore | Where-Object Path -Like "$d*") }) }
function Now { $h = (Get-FileHash $exe).Hash; if ($h -eq $sum) { 'the newer one' } elseif ($h -eq $mine) { 'the old one' } else { 'BROKEN' } }
try {
    Open-It; "offered: $(Wait-For { Offered } 6): $(Text 23)"; Shot offered
    [void][U]::PostMessage((Win), 0x111, 23, 0); "old one ended: $($p.WaitForExit(15000)), code $($p.ExitCode)"
    "new one opened: $(Wait-For { (Win) -ne 0 }); in front of all others: $(Wait-For { [U]::Seen((Win)) } 3); the program is $(Now)"; Shot upgraded
    "old file deleted: $(Wait-For { -not (Test-Path "$exe.old") }); files: $((Get-ChildItem $d -File).Name -join ', ')"; Close-It
    $share.sum = 'a' * 64; Open-It; [void](Wait-For { Offered } 6); [void][U]::PostMessage((Win), 0x111, 23, 0); [void](Wait-For { (Text 1) -like 'Updating*' } 3)
    "wrong checksum: back after a refusal: $(Wait-For { (Text 1) -eq 'Start desktop' }); the program is $(Now); leftovers: $(@(Get-ChildItem $d | Where-Object Name -Like 'winarny.exe.*').Count)"; Shot refused; Close-It
    $share.sum = $sum; $share.tag = 'v0.0.1'; Open-It; Start-Sleep 2; "same version offered: $(Offered)"; Close-It
    $n = $share.asked.Count; Set-Content "$d\Local\winarny\settings.txt" 'updates=false'; $share.tag = 'v7.8.9'; Open-It; Start-Sleep 2; "turned off: offered $(Offered), asked the server $($share.asked.Count - $n) times"; Close-It
    $http.Stop(); Remove-Item "$d\Local\winarny\settings.txt"; Open-It; Start-Sleep 3; "without a connection: offered $(Offered), says: $(Text 1)"; Close-It
} finally {
    $http.Close(); $ps.Dispose(); $env:LOCALAPPDATA = $was
    [void](Wait-For { -not (Get-Process winarny -ErrorAction Ignore | Where-Object Path -Like "$d*") } 5); Remove-Item -LiteralPath $d -Recurse
}
$a = 'offered', 'upgraded', 'refused' | ForEach-Object { [Drawing.Image]::FromFile("$PSScriptRoot\upgrade-$_.png") }
$all = [Drawing.Bitmap]::new($a[0].Width * 3, $a[0].Height); $g = [Drawing.Graphics]::FromImage($all); 0..2 | ForEach-Object { $g.DrawImage($a[$_], $_ * $a[0].Width, 0, $a[$_].Width, $a[$_].Height) }; $all.Save("$PSScriptRoot\upgrade.png"); $a | ForEach-Object Dispose
Remove-Item "$PSScriptRoot\upgrade-*.png"