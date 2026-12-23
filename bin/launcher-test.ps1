# Presses the launcher's button and closes the desktop again. For development.
Set-Location (Split-Path $PSScriptRoot)
Add-Type -AssemblyName System.Drawing
Add-Type 'using System;using System.Text;using System.Runtime.InteropServices;public class L{public struct R{public int l,t,r,b;}
[DllImport("user32.dll",CharSet=CharSet.Unicode)]public static extern IntPtr FindWindow(string c,string n);[DllImport("user32.dll")]public static extern IntPtr GetDlgItem(IntPtr w,int i);[DllImport("user32.dll",CharSet=CharSet.Unicode)]public static extern int GetWindowText(IntPtr w,StringBuilder s,int n);[DllImport("user32.dll")]public static extern bool PostMessage(IntPtr w,int m,IntPtr a,IntPtr b);[DllImport("user32.dll",CharSet=CharSet.Unicode)]public static extern IntPtr SendMessage(IntPtr w,int m,IntPtr a,string b);[DllImport("user32.dll")]public static extern bool PrintWindow(IntPtr w,IntPtr dc,int f);[DllImport("user32.dll")]public static extern bool GetWindowRect(IntPtr w,out R r);[DllImport("user32.dll")]public static extern bool IsIconic(IntPtr w);[DllImport("user32.dll")]public static extern IntPtr GetForegroundWindow();[DllImport("user32.dll")]public static extern bool SetProcessDPIAware();}'
[void][L]::SetProcessDPIAware()
function Find($c) { [L]::FindWindow($c, [NullString]::Value) }
function Text($i) { $s = [Text.StringBuilder]::new(99); [void][L]::GetWindowText([L]::GetDlgItem((Find 'winarny-launcher'), $i), $s, 99); "$s" }
function Wait-For($test, $s = 25) { $w = [Diagnostics.Stopwatch]::StartNew(); while ($w.Elapsed.TotalSeconds -lt $s) { if (& $test) { return [math]::Round($w.Elapsed.TotalSeconds, 1) }; Start-Sleep -Milliseconds 50 }; 'NEVER' }
function Shot($to) { Start-Sleep -Milliseconds 400; $r = New-Object L+R; $w = Find 'winarny-launcher'; [void][L]::GetWindowRect($w, [ref]$r); $b = [Drawing.Bitmap]::new($r.r - $r.l, $r.b - $r.t); $g = [Drawing.Graphics]::FromImage($b); $dc = $g.GetHdc(); [void][L]::PrintWindow($w, $dc, 2); $g.ReleaseHdc($dc); $b.Save("$PSScriptRoot\launcher-$to.png") }
# Without an entry in the Start menu, which install-test.ps1 tests.
$p = Start-Process .\winarny.exe -PassThru -ArgumentList '--entry='
"window after: $(Wait-For { (Find 'winarny-launcher') -ne 0 } 5) s; buttons: $(Text 1) | $(Text 10) | $(Text 11)"; Shot idle
Start-Process .\winarny.exe -ArgumentList '--entry='; Start-Sleep 1; "launchers after a second start: $(@(Get-Process winarny).Count)"
[void][L]::PostMessage((Find 'winarny-launcher'), 0x111, 1, 0); Start-Sleep -Milliseconds 300; "pressed: $(Text 1)"; Shot starting
"desktop after: $(Wait-For { (Find 'winarny') -ne 0 }) s"; Start-Sleep 3
"button: $(Text 1); launcher minimised: $([L]::IsIconic((Find 'winarny-launcher'))); desktop in front: $([L]::GetForegroundWindow() -eq (Find 'winarny'))"
[void][L]::PostMessage((Find 'winarny'), 0x10, 0, 0)
"ready again after: $(Wait-For { (Text 1) -eq 'Start desktop' }) s; minimised: $([L]::IsIconic((Find 'winarny-launcher')))"; Shot closed
[void][L]::PostMessage((Find 'winarny-launcher'), 0x10, 0, 0); "launcher ended: $($p.WaitForExit(4000)), code $($p.ExitCode)"
# A PC without WSL, played by a script in place of wsl.exe
$d = New-Item -ItemType Directory "$PSScriptRoot\launcher-fake" -Force
Set-Content "$d\wsl.cmd" @"
@echo off
cd /d "%~dp0"
echo %*>>calls.txt
if "%~1"=="--version" if exist on (echo WSL-Version: 2.7.14.0& exit /b 0) else (echo WSL ist nicht installiert& exit /b 1)
if "%~2"=="--no-distribution" (echo x>on& exit /b 0)
if "%~1"=="--list" (echo NixOS& if exist arch echo winarny-arch
exit /b 0)
if "%~2"=="archlinux" if exist broken (echo Fehlercode: Wsl/InstallDistro/Service/RegisterDistro/CreateVm/HCS/HCS_E_HYPERV_NOT_INSTALLED& exit /b 1) else (echo x>arch& exit /b 0)
if "%~1"=="-d" findstr "^" >in.txt
if "%~1"=="-d" (findstr /c:"updated=" in.txt >nul && (echo Package ^(2^) Old Version  New Version& echo Total Download Size:   20.00 MiB& echo @got 9000000& ping -n 3 127.0.0.1 >nul& echo checking keyring...& echo upgrading mesa...& ping -n 3 127.0.0.1 >nul& echo upgrading firefox...& echo updated=2& exit /b 0)
findstr "useradd" in.txt >nul && (echo Package ^(4^) New Version& echo Total Download Size:   446.15 MiB& echo @got 100000000& ping -n 2 127.0.0.1 >nul& echo @got 130000000& ping -n 2 127.0.0.1 >nul& echo @got 160000000& ping -n 3 127.0.0.1 >nul& echo checking keyring...& echo installing firefox...& ping -n 2 127.0.0.1 >nul& echo x>done& exit /b 0)
echo arch=yes& echo encoder=yes& if exist done (echo missing=& echo user=a) else echo missing=firefox
)
exit /b 0
"@
function Open-Fake { $script:p = Start-Process .\winarny.exe -PassThru -ArgumentList '--entry=', '--wsl', "`"$d\wsl.cmd`""; [void](Wait-For { (Find 'winarny-launcher') -ne 0 } 5) }
# The questions for a new Linux user.
function Answer { $asked = Wait-For { (Find 'winarny-account') -ne 0 } 5; $w = Find 'winarny-account'; foreach ($i in 10, 11, 12) { [void][L]::SendMessage([L]::GetDlgItem($w, $i), 12, 0, 'tester') }; [void][L]::PostMessage($w, 0x111, 1, 0); "asked for a name and a password after $asked s" }
function Close-Fake { [void][L]::PostMessage((Find 'winarny-launcher'), 0x10, 0, 0); [void]$p.WaitForExit(4000) }
Set-Content "$d\broken" x; Open-Fake
"without WSL: offers to install after $(Wait-For { (Text 1) -eq 'Install' } 8) s"; Shot lacking
[void][L]::PostMessage((Find 'winarny-launcher'), 0x111, 1, 0); Answer
"virtualization is off: gave up after $(Wait-For { (Text 1) -eq 'Start desktop' } 15) s"; Shot failed; Close-Fake
Remove-Item "$d\broken"; Open-Fake; [void](Wait-For { (Text 1) -eq 'Install' } 8)
[void][L]::PostMessage((Find 'winarny-launcher'), 0x111, 1, 0); Answer; Start-Sleep 3; "installing: $(Text 1)"; Shot installing
"installed after: $(Wait-For { (Text 1) -eq 'Start desktop' } 20) s"; Shot installed
[void][L]::PostMessage((Find 'winarny-launcher'), 0x111, 22, 0); Start-Sleep 2; "updating: $(Text 1)"; Shot updating
"updated after: $(Wait-For { (Text 1) -eq 'Start desktop' } 20) s"; Shot updated; Close-Fake
'what was asked of wsl.exe:'; Get-Content "$d\calls.txt" | Group-Object | ForEach-Object { "  $($_.Count)x $($_.Name)" }
Remove-Item $d -Recurse
$a = 'idle', 'lacking', 'installing', 'failed', 'updating', 'updated' | ForEach-Object { [Drawing.Image]::FromFile("$PSScriptRoot\launcher-$_.png") }
$all = [Drawing.Bitmap]::new($a[0].Width * 2, $a[0].Height * 3); $g = [Drawing.Graphics]::FromImage($all); 0..5 | ForEach-Object { $g.DrawImage($a[$_], ($_ % 2) * $a[0].Width, [math]::Floor($_ / 2) * $a[0].Height, $a[0].Width, $a[0].Height) }; $all.Save("$PSScriptRoot\launcher.png"); $a | ForEach-Object Dispose
Remove-Item "$PSScriptRoot\launcher-*.png"