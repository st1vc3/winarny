#!/bin/sh
# Builds everything into winarny.exe, runs the tests and lints:
#   wsl -d winarny-arch sh ./check.sh
. ./env.sh
O=$(mktemp -d); WIN="env CARGO_TARGET_DIR=$WINARNY_HOME/target-win WINARNY_FILES_FROM=$WINARNY_HOME/linux.tar.gz"
T="--target x86_64-pc-windows-gnu"; B=$CARGO_TARGET_DIR/release
pack() { # the Linux programs, as they will be in /usr/lib/winarny
    P=$O/pack; mkdir "$P" &&
        cp "$B/winarny-session" "$B/winarny-agent" "$B/winarny-video" linux/hyprland.lua linux/waybar.jsonc "$P" &&
        cp "$B/libwinarny_drv_video.so" "$P/winarny_drv_video.so" &&
        cp "$B/libwinarny_for_hyprland.so" "$P/for-hyprland.so" &&
        cp "$B/libwinarny_for_programs.so" "$P/for-programs.so" &&
        strip "$P"/winarny-* "$P"/*.so && chmod 755 "$P"/* && chmod 644 "$P/hyprland.lua" "$P/waybar.jsonc" &&
        tar -c --sort=name --mtime=@0 --owner=0 --group=0 -C "$P" . | gzip -9n > "$WINARNY_HOME/linux.tar.gz"
}
cargo fmt --all
python3 crates/launcher/notices.py || exit # THIRD-PARTY.txt, which goes into winarny.exe
LINUX="-p winarny-agent -p winarny-session -p winarny-video -p winarny-driver -p winarny-for-hyprland -p winarny-for-programs"
{ cargo build --release $LINUX && pack; echo "exit $?"; } > "$O/0-linux" 2>&1
{ cargo test --workspace; echo "exit $?"; } > "$O/1-tests" 2>&1 &
{ CARGO_TARGET_DIR=$WINARNY_HOME/target-lint cargo clippy --workspace --all-targets -- -D warnings; echo "exit $?"; } > "$O/2-lint-linux" 2>&1 &
# The launcher's own tests are Windows programs, which WSL can run from there.
{ $WIN cargo build --release -p winarny-host -p winarny-launcher $T && $WIN cargo clippy -p winarny-host -p winarny-launcher --all-targets $T -- -D warnings &&
    $WIN cargo test --no-run -p winarny-launcher $T 2>&1 | tee "$O/tests" && cp "$(sed -n "s/.*Executable.*(\(.*\))/\1/p" "$O/tests")" bin/launcher-tests.exe; echo "exit $?"; } > "$O/3-windows" 2>&1 &
wait
bad=0
for f in "$O"/?-*; do
    echo "== ${f##*/}"
    if [ "$(tail -1 "$f")" = "exit 0" ]; then grep -E '^test |^exit' "$f" | grep -v ' 0 passed'; else cat "$f"; bad=1; fi
done
cp "$WINARNY_HOME/target-win/x86_64-pc-windows-gnu/release/winarny.exe" . || { echo "winarny.exe was not replaced"; bad=1; }
{ cat winarny.exe && gzip -dc "$WINARNY_HOME/linux.tar.gz"; } | grep -aqF "$HOME/" && { echo "winarny.exe has paths of $HOME in it"; bad=1; }
rm -r "$O"
exit $bad