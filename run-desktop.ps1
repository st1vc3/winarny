# The same as `winarny.exe start`, for a console and the tests in bin.
#   .\run-desktop.ps1 -Fullscreen
param([int]$Width = 0, [int]$Height = 0, [int]$Fps = 0, [int]$Bitrate = 200, [string]$Layout = 'windows', [int]$Seconds = 0, [string]$Run = '', [switch]$Fullscreen, [switch]$NoMicrophone, [string]$Distro = 'winarny-arch', [string[]]$HostOptions = @())
$options = @('start', '--distro', $Distro, '--width', $Width, '--height', $Height, '--fps', $Fps, '--bitrate', $Bitrate, '--layout', $Layout, '--seconds', $Seconds)
if ($Run) { $options += '--run', $Run }
if ($Fullscreen) { $options += '--fullscreen' }
if ($NoMicrophone) { $options += '--no-microphone' }
if ($HostOptions) { $options += @('--') + $HostOptions }
# PowerShell waits for a program without a console only if it reads from it.
& "$PSScriptRoot\winarny.exe" @options | ForEach-Object { $_ }
exit $LASTEXITCODE