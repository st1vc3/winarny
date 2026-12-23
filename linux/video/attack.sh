#!/bin/bash
# Tries to break the video decoder. For development:
#   wsl -d winarny-arch bash linux/video/attack.sh [requests]
cd "$(dirname "$0")" || exit
O=$HOME/.local/share/winarny; T=$O/video-test; mkdir -p $T
. ../../env.sh; cargo build -q --release -p winarny-video --bins --examples || exit
B=$CARGO_TARGET_DIR/release; cp $B/winarny-video $B/examples/attack $T/ || exit
echo "a decoder that was taken over could:"; $T/attack locks
export LD_LIBRARY_PATH=/usr/lib/wsl/lib GALLIUM_DRIVER=d3d12 MESA_D3D12_DEFAULT_ADAPTER_NAME=${WINARNY_GPU:-NVIDIA}
export XDG_RUNTIME_DIR=$(mktemp -d) LIBVA_MESSAGING_LEVEL=0
$T/winarny-video > $T/attack.log 2>&1 & server=$!
trap 'kill $server; rm -r $XDG_RUNTIME_DIR' EXIT
sleep 1
echo "broken requests:"; timeout 45 $T/attack requests ${1:-20000}; r=$?
sleep 1.5; sort $T/attack.log | sed 's/video [0-9]*/video/' | uniq -c | sort -rn | head -8; echo "exit $r"