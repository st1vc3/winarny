# Tests the microphone in the desktop. For development. The mode is tone (no
# microphone is opened), real (only its level is looked at) or off.
param([ValidateSet('tone', 'drift', 'real', 'off')][string]$Mode = 'tone', [int]$Seconds = 45, [string]$Speed = '1')
Set-Location (Split-Path $PSScriptRoot)
$here = (wsl.exe -d winarny-arch --exec pwd).Trim()
$with = @{ Width = 1920; Height = 1080; Seconds = $Seconds; Run = "python3 $here/bin/mic-test.py $Mode" }
if ($Mode -in 'tone', 'drift') { $with.HostOptions = @('--tone', $Speed) }
if ($Mode -eq 'off') { $with.NoMicrophone = $true }
$clock = [Diagnostics.Stopwatch]::StartNew()
./run-desktop.ps1 @with 2>&1 | Where-Object { "$_" -match 'microphone|rror|no sound|frames in' } | ForEach-Object { '{0,5:n1} {1}' -f $clock.Elapsed.TotalSeconds, $_ }
wsl.exe -d winarny-arch --exec /bin/sh -c 'grep -vE "^ +[0-9]+ |^--" ~/.local/share/winarny/logs/run.log'