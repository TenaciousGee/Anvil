#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Drops a film on Anvil the way a file manager does (XDND), on a virtual X
# display, and saves screenshots before, during and after.
# Usage: xvfb-run -a -s "-screen 0 1280x820x24" ./x11-drop-test.sh BINARY FILM OUTDIR
# Needs python-xlib and ImageMagick (import).
B=$1; FILE=$2; OUT=$3
mkdir -p "$OUT"
# Pretend to be on a Wayland desktop too: Anvil should still choose X11.
WAYLAND_DISPLAY=wayland-test "$B" > "$OUT/app.log" 2>&1 &
APP=$!
sleep 4
import -window root "$OUT/1-started.png"
python3 "$(dirname "$0")/xdnd_drop.py" "Anvil" "$FILE" > "$OUT/drop.log" 2>&1 &
sleep 0.6
import -window root "$OUT/2-hover.png"
wait $!
echo "drop exit $?" >> "$OUT/drop.log"
sleep 14
import -window root "$OUT/3-dropped.png"
kill $APP
