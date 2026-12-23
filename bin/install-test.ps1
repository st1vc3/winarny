# Adds Winarny to a made-up user's Start menu and uninstalls it again, with a
# script in place of wsl.exe, so that no Linux is touched. For development.
Set-Location (Split-Path $PSScriptRoot)
Add-Type 'using System;using System.Text;using System.Runtime.InteropServices;public class I{
[DllImport("user32.dll",CharSet=CharSet.Unicode)]public static extern IntPtr FindWindow(string c,string n);[DllImport("user32.dll")]public static extern IntPtr GetDlgItem(IntPtr w,int i);[DllImport("user32.dll",CharSet=CharSet.Unicode)]public static extern int GetWindowText(IntPtr w,StringBuilder s,int n);[DllImport("user32.dll")]public static extern bool PostMessage(IntPtr w,int m,IntPtr a,IntPtr b);}'
function Find($c, $n) { [I]::FindWindow($(if ($c) { $c } else { [NullString]::Value }), $(if ($n) { $n } else { [NullString]::Value })) }
function Wait-For($test, $s = 10) { $w = [Diagnostics.Stopwatch]::StartNew(); while ($w.Elapsed.TotalSeconds -lt $s) { if (& $test) { return $true }; Start-Sleep -Milliseconds 50 }; $false }
function Text($w, $i) { $s = [Text.StringBuilder]::new(900); [void][I]::GetWindowText([I]::GetDlgItem($w, $i), $s, 900); "$s" }
if ((Find 'winarny-launcher') -ne 0 -or (Find 'winarny') -ne 0) { 'Winarny is open; close it first'; exit 1 }
$name = 'Winarny test'; $key = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$name"
$d = New-Item -ItemType Directory "$env:TEMP\winarny install-test $PID"; $was = $env:LOCALAPPDATA, $env:APPDATA
$env:LOCALAPPDATA = "$d\Local"; $env:APPDATA = "$d\Roaming"; $fake = "$d\wsl.cmd"
Set-Content $fake @"
@echo off
cd /d "%~dp0"
echo %*>>calls.txt
if "%~1"=="--version" echo WSL version: 2.7.14.0
if "%~1"=="--list" (echo NixOS& if not exist gone echo winarny-arch)
if "%~1"=="--unregister" (if exist stuck (echo Error: in use& exit /b 1) else echo x>gone)
if "%~1"=="-d" (echo arch=yes& echo encoder=yes& echo missing=& echo user=a)
exit /b 0
"@
$exe = "$env:LOCALAPPDATA\Programs\$name\winarny.exe"; $link = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\$name.lnk"
$opt = '--wsl', "`"$fake`"", '--entry', "`"$name`""
function State { "program $(Test-Path $exe), Start menu $(Test-Path -LiteralPath $link), Installed apps $(Test-Path $key), settings $(Test-Path "$env:LOCALAPPDATA\winarny\log.txt"), Linux $(-not (Test-Path "$d\gone"))" }
function Add-It($from) {
    $p = Start-Process $from -PassThru -ArgumentList $opt; [void](Wait-For { (Find 'winarny-launcher') -ne 0 }); Start-Sleep 1
    [void][I]::PostMessage((Find 'winarny-launcher'), 0x111, 1, 0); [void](Wait-For { (Test-Path $key) -and (Test-Path "$env:LOCALAPPDATA\winarny\log.txt") }); Start-Sleep 1
    $script:open = $p
}
function Close-It { [void][I]::PostMessage((Find 'winarny-launcher'), 0x10, 0, 0); [void]$open.WaitForExit(4000); [void](Wait-For { -not (Get-Process winarny -ErrorAction Ignore | Where-Object Path -Like "$d*") }) }
# Presses one button after the other: 2 Cancel, or OK where
# that is the only one, 6 Yes, 7 No.
function Remove-It($buttons) {
    $p = Start-Process $exe -PassThru -ArgumentList (@('uninstall') + $opt)
    foreach ($b in $buttons) {
        if (-not (Wait-For { (Find '#32770' 'Uninstall Winarny') -ne 0 })) { 'no question'; break }
        $box = Find '#32770' 'Uninstall Winarny'; [void](Wait-For { Text $box 0xffff }); Start-Sleep -Milliseconds 300; "  says: $((Text $box 0xffff).Split("`n")[0])"
        [void][I]::PostMessage($box, 0x111, $b, 0); [void](Wait-For { (Find '#32770' 'Uninstall Winarny') -ne $box })
    }
    [void]$p.WaitForExit(5000); "  code $($p.ExitCode)"
}
try {
    Add-It .\winarny.exe; "added: $(State)"
    $s = (New-Object -ComObject WScript.Shell).CreateShortcut($link); "shortcut leads to the copy: $($s.TargetPath -eq $exe); same program: $((Get-FileHash $exe).Hash -eq (Get-FileHash .\winarny.exe).Hash)"
    Get-ItemProperty $key | Select-Object DisplayName, DisplayVersion, EstimatedSize, UninstallString | Format-List | Out-String | ForEach-Object Trim
    'while it is open:'; Remove-It 2; "  $(State)"; Close-It
    'cancelled:'; Remove-It 2; "  $(State)"
    Set-Content "$d\stuck" x; 'Yes, but Linux can''t be deleted:'; Remove-It 6, 2; "  $(State)"; Remove-Item "$d\stuck"
    'No, keep Linux:'; Remove-It 7, 2; [void](Wait-For { -not (Test-Path (Split-Path $exe)) }); "  $(State)"
    Add-It .\winarny.exe; Close-It; Add-It $exe; Close-It; "added again, then opened from the copy: $(State)"
    'Yes, delete Linux too:'; Remove-It 6, 2; [void](Wait-For { -not (Test-Path (Split-Path $exe)) }); "  $(State)"
    "asked to delete: $((Get-Content "$d\calls.txt" | Where-Object { $_ -match 'unregister' }) -join '; ')"
    "left in the folders: $((Get-ChildItem $env:LOCALAPPDATA, $env:APPDATA -Recurse -File).Name); program folder: $(Test-Path (Split-Path $exe))"
} finally {
    $env:LOCALAPPDATA, $env:APPDATA = $was
    Remove-Item $key -ErrorAction Ignore; Remove-Item -LiteralPath $d -Recurse -ErrorAction Ignore
}
