# AnyPad

AnyPad makes phone-oriented Bluetooth controllers work on a computer as a standard Xbox, PlayStation or Switch controller.

Works on Linux. Windows is [being researched](docs/WINDOWS.md). So far the only real controller tried is the **GameSir T1s**, and the current version has only been tested with simulated ones; see the [tested controllers](docs/COMPATIBILITY.md).

[User guide and troubleshooting](docs/GUIDE.md) · [Product description](docs/PRODUCT.md) · [Plan](docs/PLAN.md)

## What it does

- **Works with any paired controller** that Linux recognizes as a gamepad.
- **Shows a standard pad to games:** Xbox 360, PlayStation 4 or Switch Pro, with the correct button order.
- **Remaps and calibrates** each controller, with settings saved per controller.
- **Avoids the 30-second drop** some phone controllers have, by temporarily limiting Bluetooth to basic packets while they connect.
- **Supports several controllers at once**, each with its own virtual pad.
- **Reconnects automatically** when a controller drops, or when it connects but sends no input for 15 seconds (up to 3 times).
- **Hides the original controllers** while running, so games do not see two pads.

## Install

Pair the controller in the Bluetooth settings first.

**Debian and Ubuntu (64-bit PC):** build the package, or download `anypad-deb` from the latest [CI run](https://github.com/pd-phuc/bluetooth-controller-mapping/actions/workflows/ci.yml), then install it:

```bash
rustup target add x86_64-unknown-linux-musl
packaging/build-deb.sh
sudo apt install ./target/anypad_*_amd64.deb
```

If you use a graphical installer instead of `sudo apt`, run `sudo anypad install` once afterwards. Remove it with `sudo apt remove anypad`.

**Other systems** with BlueZ, systemd and `uinput`:

```bash
cargo build --release
sudo ./target/release/anypad install
```

`anypad` now runs in the background and starts with the computer. Turn a paired controller on to play; it can take a few seconds until it is found. If you are in a hurry, `anypad connect` looks right away.

To play with several controllers at once, run `sudo anypad install --players <n>`. To see what it is doing, use `journalctl -u anypad`. To remove it without the package manager, use `sudo anypad uninstall`. Your controller settings are kept.

### Without installing

`sudo ./target/release/anypad` runs in the terminal until you press `Ctrl+C`. If the controller was already connected, it asks you to turn it off first.

| Option | Meaning |
|---|---|
| `--mac <address>` | Only use this controller |
| `--players <n>` | Number of controllers to use at once (default 1) |
| `--no-hide` | Do not hide the original controllers |
| `--verbose` | Also show Bluetooth details and added latency |

## Settings

These commands do not need `sudo` and take effect right away, also while playing.

| Command | Effect |
|---|---|
| `anypad list` | Show paired controllers and their settings |
| `anypad map` | Assign every control by pressing it when asked |
| `anypad map a b` | Assign only these controls, e.g. to swap A and B |
| `anypad calibrate` | Measure stick center, stick range and triggers |
| `anypad type playstation` | Show a PlayStation pad to games (`xbox`, `playstation`, `switch`) |
| `anypad anti-disconnect on` | Always avoid the 30-second drop (`on`, `off`, `auto`) |
| `anypad reset` | Go back to the defaults |

With several paired devices, add `--mac <address>`. Settings are plain text files in `~/.config/anypad/controllers/`.

In `auto` mode, `anypad` turns the anti-disconnect mode on for a controller after its first drop at about 30 seconds.

## Notes

- While the anti-disconnect mode is active (while calling a controller that needs it, and 35 seconds after it connects), other Bluetooth devices that connect, such as headphones, may get reduced bandwidth. Connect them first.
- The background service calls missing controllers every 5 to 15 seconds, and only every 30 seconds while another Bluetooth device is connected, because calling can disturb the radio.
- With `--players`, `anypad` keeps calling missing controllers, which can disturb the ones in use. Set it to the number you really have.
- If `anypad` is killed with `kill -9`, turn Bluetooth off and on again to reset its settings, and delete `/run/udev/rules.d/65-anypad.rules` if it is still there.
- Rumble is not supported yet.

## Why the T1s drops after 30 seconds

`btmon` reports reason `0x22` (LMP Response Timeout) about 30.2 seconds after encryption starts: a request between the two Bluetooth chips is never answered. With DM1/DH1 packets only, the laptop as central and link policy disabled, one connection stayed up for more than 11 minutes. Which of these settings is sufficient is not known yet.

## Layout

| Path | Contents |
|---|---|
| `src/run.rs` | Connects controllers and gives each its own virtual pad |
| `src/service.rs` | Installs and removes the background service |
| `src/control.rs` | Lets setup commands talk to a running AnyPad |
| `src/session.rs` | Forwards input from one controller while it is connected |
| `src/setup.rs` | Guided mapping and calibration |
| `src/profile.rs` | Per-controller settings |
| `src/mapping.rs` | Translates buttons and axes |
| `src/layout.rs` | Virtual pad types |
| `src/pad.rs` | Reads the physical controller, creates the virtual pad |
| `src/bluez.rs`, `src/connect.rs` | Find and call paired controllers |
| `src/hci.rs` | Changes and restores Bluetooth settings |
| `src/hide.rs` | Hides the original controllers with a temporary udev rule |
| `src/latency.rs` | Measures added latency |
| `packaging/` | Builds the Debian package |
| `tests/integration/` | Plays through the installed service with simulated controllers, for CI |
| `tools/` | Diagnostic scripts for investigating controllers |
| `docs/` | Product description, plan and tested controllers |

## License

[MIT](LICENSE)
