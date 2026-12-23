# Streams the moving bar and checks every picture sent. For development.
param([int]$Seconds = 10, [string[]]$More = @())
Set-Location (Split-Path $PSScriptRoot)
./run-desktop.ps1 -Fullscreen -Seconds $Seconds -Run "~/.local/share/winarny/target/release/examples/bar $($Seconds - 3)" -HostOptions (@('--save','bin\bar.hevc') + $More) 2>&1 | Select-String 'frames in|encode |between|TOTAL|presented|decode call|rror|replaced|bar:'
wsl.exe -d winarny-arch --exec /bin/sh -c 'ffmpeg -hide_banner -loglevel fatal -y -i bin/bar.hevc -vf "scale=960:9:flags=neighbor,format=gray" -fps_mode passthrough -f rawvideo /tmp/bar.gray; python3 bin/bar.py /tmp/bar.gray; rm /tmp/bar.gray'
