#!/bin/sh
# Headless end-to-end run in a real foot: shoot.sh SCRIPT.json OUTDIR [sixels args...]
set -e
here=$(cd "$(dirname "$0")/.." && pwd); script=$(realpath "$1"); mkdir -p "$2"; out=$(realpath "$2"); shift 2
term=${TERMCMD:-foot -c /dev/null -f JetBrainsMono:size=${SIZE:-13}}
rm -f "$out/done" "$out/bytes.log"; run=$(mktemp -d); chmod 700 "$run"
cat > "$run/sway.cfg" <<C
output HEADLESS-1 resolution ${RES:-1600x1000}
default_border none
exec $term python3 $here/scripts/drive.py $script $out -- ${BIN:-$here/target/release/sixels} $* 2> $out/foot.log
C
env -u WAYLAND_DISPLAY -u DISPLAY -u SWAYSOCK XDG_RUNTIME_DIR="$run" WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 \
  WLR_RENDERER=${WLR_RENDERER:-pixman} timeout ${T:-30} sway -c "$run/sway.cfg" > "$out/sway.log" 2>&1 &
p=$!; i=0
while [ ! -e "$out/done" ] && kill -0 $p 2>/dev/null; do sleep 0.2; done
kill $p 2>/dev/null || true; wait $p 2>/dev/null || true; rm -rf "$run"; cat "$out/bytes.log"
