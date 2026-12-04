#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Drop a file onto an X11 window the way a file manager does (XDND v5).

usage: xdnd_drop.py WINDOW_NAME_SUBSTRING /path/to/file [--hover-only]

The script owns XdndSelection, sends XdndEnter/XdndPosition to the target,
waits for XdndStatus, then sends XdndDrop and serves the text/uri-list
selection until XdndFinished arrives. --hover-only sends XdndLeave instead
of dropping (to check the overlay appears and goes).
"""
import sys
import time
import urllib.parse

from Xlib import X, Xatom, display
from Xlib.protocol import event

name, path = sys.argv[1], sys.argv[2]
hover_only = "--hover-only" in sys.argv
d = display.Display()
root = d.screen().root
A = lambda n: d.intern_atom(n)


def find(win):
    try:
        wm = win.get_wm_name()
        if isinstance(wm, bytes):
            wm = wm.decode(errors="replace")
        if wm and name in wm:
            return win
        for c in win.query_tree().children:
            r = find(c)
            if r:
                return r
    except Exception:
        pass
    return None


target = None
for _ in range(100):
    target = find(root)
    if target:
        break
    time.sleep(0.1)
if not target:
    sys.exit(f"no window named like {name!r}")

source = root.create_window(0, 0, 1, 1, 0, X.CopyFromParent)
source.set_selection_owner(A("XdndSelection"), X.CurrentTime)
uri = "file://" + urllib.parse.quote(path) + "\r\n"
uri_list = A("text/uri-list")


def send(msg_type, data):
    ev = event.ClientMessage(window=target, client_type=A(msg_type),
                             data=(32, data + [0] * (5 - len(data))))
    target.send_event(ev, event_mask=0)
    d.flush()


def wait_for(kind, seconds=5):
    end = time.time() + seconds
    while time.time() < end:
        while d.pending_events():
            e = d.next_event()
            if e.type == X.ClientMessage and e.client_type == A(kind):
                return e
            if e.type == X.SelectionRequest:
                serve(e)
        time.sleep(0.02)
    return None


def serve(req):
    if req.target == uri_list:
        req.requestor.change_property(req.property, uri_list, 8, uri.encode())
        prop = req.property
    else:
        prop = X.NONE
    ev = event.SelectionNotify(time=req.time, requestor=req.requestor, selection=req.selection,
                               target=req.target, property=prop)
    req.requestor.send_event(ev)
    d.flush()


geo = target.get_geometry()
pos = root.translate_coords(target, geo.width // 2, geo.height // 2)
x, y = pos.x, pos.y
send("XdndEnter", [source.id, 5 << 24, uri_list, 0, 0])
send("XdndPosition", [source.id, 0, (x << 16) | y, X.CurrentTime, A("XdndActionCopy")])
status = wait_for("XdndStatus")
accepted = bool(status and status.data[1][1] & 1)
print("status:", "accepted" if accepted else ("refused" if status else "no answer"))
time.sleep(1.0)  # leave the overlay up for a screenshot
if hover_only or not accepted:
    send("XdndLeave", [source.id])
    sys.exit(0 if accepted else 1)
send("XdndDrop", [source.id, 0, X.CurrentTime])
fin = wait_for("XdndFinished")
print("finished:", bool(fin))
