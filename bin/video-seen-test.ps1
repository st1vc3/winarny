# Plays a video in Firefox, records what is sent to Windows, and counts how
# often the picture really changes. Firefox's own numbers can't tell. For development.
#   .\bin\video-seen-test.ps1 v4k -Prefs '...'
param([string]$Part = 'v4k', [int]$Seconds = 17, [string]$Prefs = '', [string]$Env = '', [string]$Name = 'seen', [double]$From = -7)
Set-Location (Split-Path $PSScriptRoot)
$here = (wsl.exe -d winarny-arch --exec pwd).Trim()
./run-desktop.ps1 -Fullscreen -Seconds $Seconds -Run "env LINES_SHOWN=0 $Env python3 $here/bin/browser.py $Part $Prefs" -HostOptions @('--save', "bin\$Name.hevc") *> $null
wsl.exe -d winarny-arch --exec /bin/bash bin/video-seen.sh $Name