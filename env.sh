# The build settings, for a shell in the winarny-arch WSL distro: . ./env.sh
# Packages: base-devel rustup mingw-w64-gcc ffnvcodec-headers mesa libva libdrm libxkbcommon wayland
# Rust itself, its cache and the build output stay under ~/.local/share/winarny.
export WINARNY_HOME="$HOME/.local/share/winarny"
export RUSTUP_HOME="$WINARNY_HOME/rustup" CARGO_HOME="$WINARNY_HOME/cargo"
export CARGO_TARGET_DIR="$WINARNY_HOME/target"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
# Keeps the paths of whoever builds this out of the programs.
export RUSTFLAGS="--remap-path-prefix=$HOME=~ --remap-path-prefix=$PWD=."
# WSL's own GPU libraries: NVENC, NVDEC and Direct3D 12.
export LD_LIBRARY_PATH=/usr/lib/wsl/lib