# Streams the test picture from WSL to a window here and prints the timings.
#   .\run-test.ps1 -Fps 120 -Seconds 8 -Fullscreen
param([int]$Width = 3840, [int]$Height = 2160, [int]$Fps = 120, [int]$Bitrate = 100, [int]$Seconds = 8, [switch]$Fullscreen, [switch]$Noise, [switch]$H264, [string[]]$HostOptions = @(), [string]$AgentOptions = '')
$ErrorActionPreference = 'Stop'
$wslHome = (wsl.exe -d winarny-arch --exec /bin/sh -c 'echo $HOME').Trim()
$ip = (wsl.exe -d winarny-arch --exec /bin/sh -lc "ip -4 -o addr show eth0 | awk '{print `$4}' | cut -d/ -f1" | Select-Object -First 1) -replace '[^0-9.]', ''
$bin = Join-Path $PSScriptRoot 'bin'
New-Item -ItemType Directory -Force $bin | Out-Null
# The agent runs in the project's own Arch distro.
wsl.exe -d winarny-arch --cd $bin --exec /bin/sh -lc 'cp ~/.local/share/winarny/target-win/x86_64-pc-windows-gnu/release/winarny-host.exe .' | Out-Null
# A key for this start only, which reaches both sides without being on a
# command line.
$key = [Convert]::ToHexString([Security.Cryptography.RandomNumberGenerator]::GetBytes(32)).ToLower()
$keyFile = "/dev/shm/winarny-test-$PID"
$key | wsl.exe -d winarny-arch --exec /bin/sh -c "umask 077; tr -dc 0-9a-f > $keyFile"
$log = Join-Path $bin 'agent.log'
$agent = Start-Process wsl.exe -PassThru -NoNewWindow -RedirectStandardOutput $log -RedirectStandardError "$log.err" -ArgumentList @(
    '-d', 'winarny-arch', '--exec', '/bin/sh', '-lc', "`"LD_LIBRARY_PATH=/usr/lib/wsl/lib exec timeout $($Seconds + 30) $wslHome/.local/share/winarny/target/release/winarny-agent --listen ${ip}:47800 --width $Width --height $Height --fps $Fps --bitrate $Bitrate $($Noise ? '--noise' : '') $($H264 ? '--h264' : '') $AgentOptions --key-file $keyFile --once`"")
for ($i = 0; $i -lt 50 -and -not (Select-String -Quiet 'listening' $log -ErrorAction Ignore); $i++) { Start-Sleep -Milliseconds 100 }
$options = @('--connect', "${ip}:47800", '--seconds', $Seconds)
if ($Fullscreen) { $options += '--fullscreen' }
$options += $HostOptions
$key | & "$bin\winarny-host.exe" @options
if (-not $agent.WaitForExit(8000)) { $agent.Kill() }
wsl.exe -d winarny-arch --exec rm -f $keyFile
'--- agent'
Get-Content $log, "$log.err"
