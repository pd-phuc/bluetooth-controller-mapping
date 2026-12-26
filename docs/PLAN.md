# Development plan

Each milestone ends with something that can be tested on a real controller. The next one starts only after its exit criteria are met.

## Where we are

Tested on one controller (GameSir T1s) and one laptop (Realtek RTL8852BU, Linux):

| Finding | Status |
|---|---|
| Drop after 30 s, HCI reason `0x22` | Avoided with basic packets; stayed up more than 11 minutes |
| Shifted buttons | Fixed with a virtual Xbox pad |
| Original still visible to Chrome | Fixed with a temporary udev rule |
| Added latency | Median about 0.05 ms, highest seen 0.943 ms |
| Connects but sends no input | Cause unknown; reconnect logic exists, not yet exercised |
| Windows | Researched, not measured |

## M1. Baseline

- Rename to AnyPad and commit the working prototype.
- Automatic build, lint and test on every push.

**Exit:** checks pass, and the T1s still works.

## M2. Any controller on Linux

- Find controllers by what they can do instead of by name; use whichever paired one is turned on.
- Several controllers at once, each with its own virtual Xbox pad.
- Profiles for layout and quirks, plus a generic Android default.
- Button mapping: remap any control, plus guided mapping ("press A", "press B"...) for unknown layouts.
- Virtual pad type: Xbox, PlayStation and others.
- Stick and trigger calibration: center, range and dead zone, saved per controller. Also covers sticks that rest off-center.
- Enable the anti-disconnect mode only for controllers that need it, and remember that choice.
- Split messages into normal output and `--verbose`.

**Status:** everything above is implemented and tested with simulated controllers. Not yet used with a real controller.

**Exit:** at least two different controller models work with no code change between them.

## M3. Windows feasibility

A short experiment before building anything for Windows. The test laptop dual-boots Windows, so the same Realtek chip and the same controller can be compared directly. The user already saw drops on Windows, but the timing and reason were not measured.

Questions to answer:

1. Does Windows expose the controller's input at all?
2. Does the 30-second drop happen there, and can the default Bluetooth stack avoid it?
3. Which virtual pad driver is usable: ViGEmBus (retired) or VIIPER with USB/IP?
4. If the default stack is not enough, does a dedicated USB Bluetooth dongle driven directly by AnyPad work?

**Status:** research done, see [WINDOWS.md](WINDOWS.md). Questions 1 and 2 need one run of the probe on Windows. Until then, work continues with M4.

**Exit:** a written decision: build on the default stack, require a dongle, or drop Windows support.

## M4. Everyday use on Linux

- Start automatically in the background; no `sudo` for each session.
- Packages for easy installation and removal.

**Status:** the background service and a Debian package are implemented and tested in CI with simulated controllers. The 60-minute test with a real controller is still open.

**Exit:** turn the controller on and play, with no terminal. 60-minute stability test passes.

## M5. Windows version

Scope depends on the M3 decision. Reuses the profiles and mapping from M2.

**Exit:** the same requirements as Linux, on the same controllers.

## M6. First release

- User guide, list of tested controllers, troubleshooting. (Written, see [GUIDE.md](GUIDE.md).)
- Version 1.0 for the supported systems.

## How we work

1. One branch per milestone or fix; `main` always works.
2. Write tests first for logic that needs no hardware (mapping, profiles, settings).
3. Before merging: formatting, lint and tests pass. Prefer simulated controllers; test on real hardware only for what cannot be simulated, and record what was not tested.
4. Record hardware results in `docs/COMPATIBILITY.md`, including failures.
5. Everything in the repository is in English.

## Risks

| Risk | Impact | Response |
|---|---|---|
| Windows gives no control over Bluetooth packet types | The 30-second drop may be unfixable on the default stack | Answer it in M3, before building |
| Virtual pad drivers on Windows are retired or young | Installation problems | Keep the driver behind an interface so it can be replaced |
| A controller uses a proprietary protocol | It cannot be supported by mapping alone | Mark as unsupported, or analyze it separately |
| Only one controller tested so far | Assumptions may not hold | Test a second model early in M2 |
