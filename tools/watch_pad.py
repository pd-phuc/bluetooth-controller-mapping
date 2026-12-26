#!/usr/bin/env python3
"""Record why a Bluetooth controller disconnects. Read-only, no sudo needed.

Usage: watch_pad.py <MAC> [disconnects to record] [max minutes]
"""
import glob
import os
import struct
import sys
import time

from gi.repository import Gio, GLib

MAC = sys.argv[1].upper()
WANT = int(sys.argv[2]) if len(sys.argv) > 2 else 3
MAX_MIN = float(sys.argv[3]) if len(sys.argv) > 3 else 20

EVENT = struct.Struct("llHHi")
EV_KEY, EV_ABS = 1, 3
loop = GLib.MainLoop()
bus = Gio.bus_get_sync(Gio.BusType.SYSTEM)
s = {"start": None, "last": None, "events": 0, "gap": 0.0, "drops": 0, "fds": {}}


def log(msg):
    print(time.strftime("%H:%M:%S"), msg, flush=True)


def on_input(fd, cond):
    try:
        data = os.read(fd, EVENT.size * 64)
    except BlockingIOError:
        return True
    except OSError:
        data = b""
    if not data:
        s["fds"].pop(fd, None)
        os.close(fd)
        return False
    now = time.monotonic()
    n = sum(1 for e in EVENT.iter_unpack(data) if e[2] in (EV_KEY, EV_ABS))
    if n:
        if s["last"]:
            s["gap"] = max(s["gap"], now - s["last"])
        s["last"] = now
        s["events"] += n
    return True


def open_inputs():
    """Open the evdev nodes that belong to this MAC address (uniq field)."""
    found = 0
    for d in glob.glob("/sys/class/input/event*"):
        try:
            with open(d + "/device/uniq") as f:
                if f.read().strip().upper() != MAC:
                    continue
            with open(d + "/device/name") as f:
                name = f.read().strip()
            fd = os.open("/dev/input/" + os.path.basename(d), os.O_RDONLY | os.O_NONBLOCK)
        except OSError as e:
            log(f"  cannot read {os.path.basename(d)}: {e.strerror}")
            continue
        found += 1
        log(f"  reading {os.path.basename(d)} ({name})")
        s["fds"][fd] = GLib.io_add_watch(
            fd, GLib.PRIORITY_DEFAULT, GLib.IOCondition.IN | GLib.IOCondition.HUP | GLib.IOCondition.ERR, on_input)
    if not found:
        log("  cannot read button input, only recording disconnect reasons")
    return False


def started():
    s.update(start=time.monotonic(), last=None, events=0, gap=0.0)
    log("CONNECTED")
    GLib.timeout_add(1500, open_inputs)


def ended():
    now = time.monotonic()
    if s["start"]:
        idle = f"{now - s['last']:.1f}s" if s["last"] else "no input at all"
        log(f"DISCONNECTED after {now - s['start']:.1f}s | last input before the drop: {idle}"
            f" | events: {s['events']} | longest gap: {s['gap']:.1f}s")
    s["start"] = None
    s["drops"] += 1
    if s["drops"] >= WANT:
        GLib.timeout_add(1500, loop.quit)


def on_signal(_c, _sender, path, _iface, signal, params):
    if not path.endswith("dev_" + MAC.replace(":", "_")):
        return
    args = params.unpack()
    if signal == "Disconnected":
        log(f"REASON: {args}")
    elif signal == "PropertiesChanged" and args[0] == "org.bluez.Device1":
        if args[1].get("Connected") is True:
            started()
        elif args[1].get("Connected") is False:
            ended()


for iface, sig in (("org.freedesktop.DBus.Properties", "PropertiesChanged"),
                   ("org.bluez.Device1", "Disconnected")):
    bus.signal_subscribe("org.bluez", iface, sig, None, None, Gio.DBusSignalFlags.NONE, on_signal)

GLib.timeout_add_seconds(int(MAX_MIN * 60), loop.quit)
log(f"Waiting for {MAC}: recording {WANT} disconnects, up to {MAX_MIN:g} minutes")
loop.run()
log(f"Done, recorded {s['drops']} disconnects")
