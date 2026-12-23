# Runs Firefox in the desktop and tests it. For development.
#   .\bin\browser-test.ps1 'support,typing,drawing,v1080,v4k,web' -Seconds 45
param([string]$Parts = 'support,typing', [int]$Seconds = 45, [string]$Prefs = '', [string]$Env = '', [string]$Demo = '')
Set-Location (Split-Path $PSScriptRoot)
$here = (wsl.exe -d winarny-arch --exec pwd).Trim()
$options = @('--save-sound', 'bin\browser.f32')
if ($Demo) { $options += '--demo', $Demo }
./run-desktop.ps1 -Fullscreen -Seconds $Seconds -Run "env $Env python3 $here/bin/browser.py $Parts $Prefs" -HostOptions $options 2>&1 | Select-String 'between|TOTAL|presented|rror|sound:|frames in'
wsl.exe -d winarny-arch --exec /bin/sh -c 'cat ~/.local/share/winarny/logs/run.log'