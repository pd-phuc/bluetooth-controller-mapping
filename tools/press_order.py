#!/usr/bin/env python3
"""Print each button name in the order pressed. Read-only, does not grab the controller.

Usage: press_order.py <controller name> [seconds]
"""
import glob, os, select, struct, sys, time
NAMES = dict(zip(range(0x130, 0x140), "A B C X Y Z L1 R1 L2 R2 SELECT START HOME L3 R3 BTN16".split()))
node = None
for d in glob.glob("/sys/class/input/event*"):
    if open(d + "/device/name").read().strip() == sys.argv[1]:
        node = "/dev/input/" + os.path.basename(d)
if not node:
    sys.exit(f"{sys.argv[1]} not found")
fd = os.open(node, os.O_RDONLY)
end = time.monotonic() + float(sys.argv[2] if len(sys.argv) > 2 else 60)
while (left := end - time.monotonic()) > 0:
    if not select.select([fd], [], [], left)[0]:
        break
    try:
        data = os.read(fd, 24 * 64)
    except OSError:
        print("Controller disconnected"); break
    for _, _, t, c, v in struct.iter_unpack("llHHi", data):
        if t == 1 and v == 1:
            print(time.strftime("%H:%M:%S"), NAMES.get(c, hex(c)), hex(c), flush=True)
        elif t == 3 and c in (0x10, 0x11) and v:
            print(time.strftime("%H:%M:%S"), "D-pad", {(16,-1):"left",(16,1):"right",(17,-1):"up",(17,1):"down"}[c, v], flush=True)
