#!/usr/bin/python3
"""Installs the real AnyPad service and plays with simulated Bluetooth controllers.

Only BlueZ and the radio are fake: controllers are created through /dev/uhid, exactly like BlueZ
does it, so the kernel, udev, systemd and AnyPad all behave as with real hardware.

CHANGES THE SYSTEM (installs and removes the service), so it is meant for CI. Run as a normal user
with sudo rights:
    tests/integration/service.py target/release/anypad   (or the .deb package)
"""
import os, pty, select, stat, struct, subprocess, sys, threading, time

if os.geteuid() != 0:
    os.execvp("sudo", ["sudo", "/usr/bin/python3", *sys.argv])

import dbus, dbus.mainloop.glib, dbus.service, evdev
from evdev import ecodes as e
from gi.repository import GLib

USER = os.environ["SUDO_USER"]
BUS_DIR = "/run/anypad-test"
BUS = f"unix:path={BUS_DIR}/bus"
DROP_IN = "/run/systemd/system/anypad.service.d"
PROGRAM = os.path.abspath(sys.argv[1])
PACKAGE = PROGRAM.endswith(".deb")
INSTALLED = "/usr/bin/anypad" if PACKAGE else "/usr/local/bin/anypad"
DEVICE = "org.bluez.Device1"
XBOX = "Microsoft X-Box 360 pad"
PLAYSTATION = "Sony Interactive Entertainment Wireless Controller"

DESCRIPTOR = bytes.fromhex(
    "05010905a101"  # gamepad
    "05091901291015002501750195108102"  # 16 buttons
    "05010930093109320935150026ff00750895048102"  # X, Y, Z, Rz
    "050209c409c5150026ff00750895028102"  # accelerator, brake
    "05010939150025073500463b016514750495018142"  # hat switch
    "6500750495018103"  # padding
    "c0")


class Pad:
    """A controller that can be switched on and off."""

    def __init__(self, address, name):
        self.address, self.name = address, name
        self.powered, self.uhid, self.connected_since = False, None, None
        self.reset()

    def reset(self):
        self.buttons = 0
        self.axes = dict(x=128, y=128, z=128, rz=128, gas=0, brake=0)

    def connect(self):
        if self.uhid is None:
            uhid = os.open("/dev/uhid", os.O_RDWR | os.O_NONBLOCK)
            os.write(uhid, struct.pack(
                "<I128s64s64sHHIIII4096s", 11, self.name.encode(), b"",
                self.address.lower().encode(), len(DESCRIPTOR), 5, 0xFFFF, 0x0450, 1, 0, DESCRIPTOR))
            self.uhid, self.connected_since = uhid, time.time()

    def disconnect(self):
        if self.uhid is not None:
            uhid, self.uhid = self.uhid, None
            os.close(uhid)

    def off(self):
        self.powered = False
        self.disconnect()
        self.reset()

    def report(self):
        a = self.axes
        data = struct.pack("<HBBBBBBB", self.buttons,
                           a["x"], a["y"], a["z"], a["rz"], a["gas"], a["brake"], 8)
        os.write(self.uhid, struct.pack("<IH4096s", 12, len(data), data))
        time.sleep(0.03)

    def move(self, **axes):
        self.axes.update(axes)
        self.report()

    def button(self, number, down):
        self.buttons = self.buttons | 1 << number if down else self.buttons & ~(1 << number)
        self.report()

    def tap(self, number, seconds=0.5):
        self.button(number, True)
        time.sleep(seconds)
        self.button(number, False)


class FakeDevice(dbus.service.Object):
    def __init__(self, bus, pad):
        self.pad = pad
        self.path = "/org/bluez/hci0/dev_" + pad.address.replace(":", "_")
        super().__init__(bus, self.path)

    def properties(self):
        return dbus.Dictionary({
            "Address": self.pad.address, "Alias": self.pad.name, "Paired": True,
            "Connected": self.pad.uhid is not None,
            "UUIDs": dbus.Array(["00001124-0000-1000-8000-00805f9b34fb"], signature="s"),
        }, signature="sv")

    @dbus.service.method(DEVICE)
    def Connect(self):
        if not self.pad.powered:
            raise dbus.DBusException("Host is down", name="org.bluez.Error.Failed")
        self.pad.connect()

    @dbus.service.method(DEVICE)
    def Disconnect(self):
        self.pad.disconnect()

    @dbus.service.method("org.freedesktop.DBus.Properties", in_signature="ss", out_signature="v")
    def Get(self, interface, name):
        return self.properties()[name]


class FakeBluez(dbus.service.Object):
    def __init__(self, bus):
        self.name = dbus.service.BusName("org.bluez", bus)
        self.bus, self.devices = bus, []
        super().__init__(bus, "/")

    def pair(self, pad):
        self.devices.append(FakeDevice(self.bus, pad))

    @dbus.service.method("org.freedesktop.DBus.ObjectManager", out_signature="a{oa{sa{sv}}}")
    def GetManagedObjects(self):
        return dbus.Dictionary({
            dbus.ObjectPath(d.path): dbus.Dictionary({DEVICE: d.properties()}, signature="sa{sv}")
            for d in self.devices}, signature="oa{sa{sv}}")


def run(*command):
    done = subprocess.run(command, text=True, capture_output=True)
    if done.returncode != 0:
        raise AssertionError(f"{command} failed:\n{done.stdout}{done.stderr}")
    return done.stdout


def as_user(*args):
    """AnyPad as the normal user, without root."""
    return ["runuser", "-u", USER, "--", "env", "-u", "XDG_CONFIG_HOME", f"HOME=/home/{USER}",
            f"DBUS_SYSTEM_BUS_ADDRESS={BUS}", INSTALLED, *args]


def wait(what, check, seconds=20):
    started = time.time()
    while time.time() - started < seconds:
        result = check()
        if result:
            print(f"ok  {what} ({time.time() - started:.1f}s)", flush=True)
            return result
        time.sleep(0.05)
    raise AssertionError(f"timed out: {what}")


def expect(what, condition):
    if not condition:
        raise AssertionError(what)
    print(f"ok  {what}", flush=True)


def devices(name):
    found = []
    for path in evdev.list_devices():
        try:
            device = evdev.InputDevice(path)
        except OSError:
            continue
        if device.name == name:
            found.append(device)
    return found


def game_pad(name):
    """The virtual pad, opened like a game would."""
    def single():
        found = devices(name)
        return found[0] if len(found) == 1 else None
    return wait(name, single)


def axis(device, code):
    return device.absinfo(code).value


class Terminal:
    """Runs a setup command like a person would."""

    def __init__(self, *args):
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            command = as_user(*args)
            os.execvp(command[0], command)
        self.text = ""

    def see(self, text, seconds=20):
        until = time.time() + seconds
        while text not in self.text:
            if time.time() > until:
                raise AssertionError(f"did not see {text!r} in:\n{self.text}")
            if select.select([self.fd], [], [], 0.2)[0]:
                try:
                    self.text += os.read(self.fd, 4096).decode()
                except OSError:
                    raise AssertionError(f"ended without {text!r}:\n{self.text}")
        print(f"ok  terminal: {text}", flush=True)
        self.text = self.text.split(text, 1)[1]

    def enter(self):
        os.write(self.fd, b"\n")

    def finish(self):
        self.see("Saved to")
        try:
            while os.read(self.fd, 4096):
                pass
        except OSError:
            pass
        status = os.waitpid(self.pid, 0)[1]
        expect("command succeeded", os.waitstatus_to_exitcode(status) == 0)


def original_nodes(pad):
    nodes = []
    for device in os.listdir("/sys/class/input"):
        try:
            with open(f"/sys/class/input/{device}/device/uniq") as f:
                if device.startswith("event") and f.read().strip().lower() == pad.address.lower():
                    nodes.append("/dev/input/" + device)
        except OSError:
            pass
    return nodes


def mode(path):
    try:
        return stat.S_IMODE(os.stat(path).st_mode)
    except OSError:
        return None


def install():
    if PACKAGE:
        run("apt-get", "install", "-yq", PROGRAM)
        expect("the package starts the service", active())
        run("anypad", "install", "--players", "2")
        # Installing it again is what an upgrade does; the service must keep its options.
        run("apt-get", "install", "-yq", "--reinstall", PROGRAM)
        unit = open("/etc/systemd/system/anypad.service").read()
        expect("an upgrade keeps the options", "/usr/bin/anypad" in unit and "--players 2" in unit)
    else:
        run(PROGRAM, "install", "--players", "2")


def uninstall():
    if PACKAGE:
        run("apt-get", "remove", "-yq", "anypad")
    else:
        run(PROGRAM, "uninstall")


def active():
    return subprocess.run(["systemctl", "is-active", "-q", "anypad"]).returncode == 0


def main():
    os.makedirs(BUS_DIR, exist_ok=True)
    config = f"{BUS_DIR}/bus.conf"
    with open(config, "w") as f:
        f.write(f"""<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><listen>{BUS}</listen><auth>EXTERNAL</auth><policy context="default">
<allow user="*"/><allow own="*"/><allow send_destination="*"/><allow receive_sender="*"/>
</policy></busconfig>""")
    daemon = subprocess.Popen(["dbus-daemon", "--nofork", f"--config-file={config}"])
    wait("private bus", lambda: os.path.exists(f"{BUS_DIR}/bus"))
    os.chmod(f"{BUS_DIR}/bus", 0o777)
    dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
    dbus.mainloop.glib.threads_init()
    bluez = FakeBluez(dbus.bus.BusConnection(BUS))
    loop = GLib.MainLoop()
    threading.Thread(target=loop.run, daemon=True).start()

    first = Pad("02:00:00:00:00:01", "Test Pad One")
    second = Pad("02:00:00:00:00:02", "Test Pad Two")
    os.makedirs(DROP_IN, exist_ok=True)
    with open(f"{DROP_IN}/test.conf", "w") as f:
        f.write(f"[Service]\nEnvironment=DBUS_SYSTEM_BUS_ADDRESS={BUS}\n")
    try:
        scenario(bluez, first, second)
    except BaseException:
        subprocess.run(["journalctl", "-u", "anypad", "--no-pager", "-n", "80"])
        raise
    finally:
        first.off()
        second.off()
        if os.path.exists(INSTALLED):
            uninstall()
        os.remove(f"{DROP_IN}/test.conf")
        daemon.terminate()


def scenario(bluez, first, second):
    settings = f"/home/{USER}/.config/anypad/controllers/02-00-00-00-00-01.toml"

    print("== install", flush=True)
    install()
    time.sleep(2)
    expect("service runs without any controller", active())

    print("== a controller paired later is found and played with", flush=True)
    bluez.pair(first)
    first.powered = True
    pad = game_pad(XBOX)
    wait("original is hidden", lambda: [mode(n) for n in original_nodes(first)] == [0])
    first.button(0, True)
    wait("A pressed", lambda: pad.active_keys() == [e.BTN_SOUTH])
    first.button(0, False)
    first.move(x=255, brake=255)
    wait("stick right", lambda: axis(pad, e.ABS_X) == 32767)
    wait("left trigger", lambda: axis(pad, e.ABS_Z) == 255)
    first.move(x=128, brake=0)

    print("== settings change without root, while playing", flush=True)
    run(*as_user("type", "playstation"))
    pad = game_pad(PLAYSTATION)
    expect("old virtual pad is gone", not devices(XBOX))
    first.button(3, True)
    wait("left face button is square", lambda: pad.active_keys() == [e.BTN_WEST])
    first.button(3, False)

    print("== map: swap A and B", flush=True)
    terminal = Terminal("map", "a", "b")
    terminal.see("Press any button")
    first.tap(0)
    terminal.see("Press A")
    first.button(1, True)
    time.sleep(0.5)
    expect("the game sees nothing meanwhile", not pad.active_keys())
    first.button(1, False)
    terminal.see("Press B")
    first.tap(0)
    terminal.finish()
    time.sleep(1)
    first.button(0, True)
    wait("A now gives B", lambda: pad.active_keys() == [e.BTN_EAST])
    first.button(0, False)

    print("== calibrate a stick that rests off-center", flush=True)
    first.move(x=150)
    wait("stick drifts", lambda: axis(pad, e.ABS_X) == 150)
    terminal = Terminal("calibrate")
    terminal.see("Press any button")
    first.tap(0)
    terminal.see("Circle both sticks")
    for name in ["x", "y", "z", "rz"]:
        for value in [5, 250, first.axes[name]]:
            first.move(**{name: value})
    for name in ["gas", "brake"]:
        first.move(**{name: 240})
        first.move(**{name: 0})
    time.sleep(0.5)
    terminal.enter()
    terminal.finish()
    time.sleep(1)
    first.move(x=151)
    wait("stick is centered now", lambda: axis(pad, e.ABS_X) == 128)
    first.move(x=250)
    wait("and still reaches the end", lambda: axis(pad, e.ABS_X) == 255)

    print("== connection lost while the stick is held", flush=True)
    first.disconnect()
    wait("everything is released", lambda: axis(pad, e.ABS_X) == 128)
    wait("reconnected", lambda: first.uhid is not None)

    print("== a drop after 30 seconds turns on the anti-disconnect mode", flush=True)
    time.sleep(1)
    first.tap(0)
    time.sleep(max(0, first.connected_since + 30 - time.time()))
    first.disconnect()
    wait("the drop is remembered", lambda: "anti_disconnect = true" in open(settings).read())
    expect("settings belong to the user", os.stat(settings).st_uid == int(os.environ["SUDO_UID"]))
    wait("reconnected again", lambda: first.uhid is not None)
    expect("service survived", active())

    print("== two players", flush=True)
    first.off()
    bluez.pair(second)
    time.sleep(6)
    first.powered = second.powered = True
    one, two = game_pad(PLAYSTATION), game_pad(XBOX)
    second.button(0, True)
    wait("second player presses A", lambda: two.active_keys() == [e.BTN_SOUTH])
    expect("first player does not", not one.active_keys())
    second.button(0, False)

    print("== uninstall", flush=True)
    uninstall()
    expect("service removed", not os.path.exists("/etc/systemd/system/anypad.service"))
    expect("no virtual pads left", not devices(XBOX) and not devices(PLAYSTATION))
    expect("no udev rule left", not os.path.exists("/run/udev/rules.d/65-anypad.rules"))
    expect("program removed", not os.path.exists(INSTALLED))
    expect("settings kept", os.path.exists(settings))
    wait("original visible again", lambda: any(mode(n) for n in original_nodes(first)))
    print("ALL GOOD", flush=True)


main()
