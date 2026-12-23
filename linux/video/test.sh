#!/bin/bash
# Checks the video decoder against software decoding. For development:
#   wsl -d winarny-arch bash linux/video/test.sh [h264.mp4...]
cd "$(dirname "$0")" || exit
O=$HOME/.local/share/winarny; T=$O/video-test; mkdir -p $T
W="-Wall -Wextra"
. ../../env.sh; cargo build -q --release -p winarny-video -p winarny-driver || exit
B=$CARGO_TARGET_DIR/release; cp $B/winarny-video $T/ && cp $B/libwinarny_drv_video.so $T/winarny_drv_video.so || exit
cc -O2 $W -o $T/test test.c -lavcodec -lavformat -lavutil -lEGL -lGLESv2 -lgbm || exit
export SVT_LOG=1
make() { # make <name> <size> <pixel format> <encoder...>
    [ -s $T/$1 ] || ffmpeg -hide_banner -nostdin -loglevel error -y -f lavfi -i "testsrc2=s=$2:r=60,noise=alls=12:allf=t" -t 1 -pix_fmt $3 -c:v "${@:4}" $T/$1 &
}
make h264.mp4 1280x720 yuv420p libx264 -preset fast -b:v 6M
make h264-slices.mp4 854x480 yuv420p libx264 -preset fast -slices 6
make hevc.mp4 1920x1080 yuv420p libx265 -preset fast -x265-params log-level=error
make hevc-10bit.mp4 1280x720 yuv420p10le libx265 -preset fast -x265-params log-level=error
make vp9.webm 1280x720 yuv420p libvpx-vp9 -deadline realtime -cpu-used 6 -b:v 4M
make vp9-10bit.webm 854x480 yuv420p10le libvpx-vp9 -deadline realtime -cpu-used 6 -b:v 3M
make av1.mp4 1280x720 yuv420p libsvtav1 -preset 10
make av1-10bit.mp4 1920x1080 yuv420p10le libsvtav1 -preset 10
make av1-tiles.mp4 3840x2160 yuv420p libsvtav1 -preset 12 -svtav1-params tile-columns=2:tile-rows=1
make av1-tiles-10bit.mp4 2560x1440 yuv420p10le libsvtav1 -preset 12 -svtav1-params tile-columns=1:tile-rows=2
make av1-tile-groups.mp4 1920x1080 yuv420p libaom-av1 -cpu-used 8 -usage realtime -row-mt 1 -threads 4 -b:v 8M -tiles 4x2 -aom-params num-tile-groups=4
make vp9-tiles.webm 3840x2160 yuv420p libvpx-vp9 -deadline realtime -cpu-used 8 -row-mt 1 -threads 4 -tile-columns 3 -b:v 20M
wait
export LD_LIBRARY_PATH=/usr/lib/wsl/lib GALLIUM_DRIVER=d3d12 MESA_D3D12_DEFAULT_ADAPTER_NAME=${WINARNY_GPU:-NVIDIA}
export XDG_RUNTIME_DIR=$(mktemp -d) LIBVA_DRIVERS_PATH=$T LIBVA_DRIVER_NAME=winarny LIBVA_MESSAGING_LEVEL=1
$T/winarny-video & server=$!
trap 'kill $server; rm -r $XDG_RUNTIME_DIR' EXIT
for i in $(seq 40); do [ -S $XDG_RUNTIME_DIR/winarny-video ] && break; sleep .05; done; sleep ${READY:-8} # as in the desktop, it was started earlier
if [ $# = 0 ]; then set -- $T/*.mp4 $T/*.webm; else set -- "${@/#/$T/}"; fi
timeout ${LIMIT:-60} $T/test "$@"; r=$?; echo "exit $r"; exit $r