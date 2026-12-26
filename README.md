# AnyPad

AnyPad makes phone-oriented Bluetooth controllers work on a computer as a standard Xbox controller.

Early prototype: Linux only, tested only with the **GameSir T1s** in Android mode (`A + Home`). See the [product description](docs/PRODUCT.md), the [plan](docs/PLAN.md) and the [tested controllers](docs/COMPATIBILITY.md).

## What it does

- **Keeps the connection up.** The T1s drops after 30 seconds with default settings, so `anypad` temporarily limits Bluetooth to basic packets while connecting. The previous settings are restored after 35 seconds.
- **Fixes the button order.** It creates a virtual Xbox 360 pad and drops the Android-only C and Z buttons that shift the order.
- **Reconnects automatically** when the controller drops, or when it connects but sends no input for 15 seconds (up to 3 times).
- **Hides the original controller** while running, so games do not see two pads.

## Usage

Requires Rust, BlueZ and a kernel with `uinput`. Pair the controller in the Bluetooth settings first, then:

```bash
cargo build --release
sudo ./target/release/anypad
```

Turn the controller on with `A + Home`. If it is already connected, `anypad` reconnects it to apply its settings. Press `Ctrl+C` to quit; the measured latency is printed on exit.

| Option | Meaning |
|---|---|
| `--mac <address>` | Select a controller when several are paired |
| `--no-hide` | Do not hide the original controller |

## Notes

- While `anypad` waits for the controller, and for 35 seconds after it connects, other Bluetooth devices that connect (such as headphones) may get reduced bandwidth. Connect them first.
- If `anypad` is killed with `kill -9`, turn Bluetooth off and on again to reset its settings, and delete `/run/udev/rules.d/65-anypad.rules` if it is still there.

## Why the T1s drops after 30 seconds

`btmon` reports reason `0x22` (LMP Response Timeout) about 30.2 seconds after encryption starts: a request between the two Bluetooth chips is never answered. With DM1/DH1 packets only, the laptop as central and link policy disabled, one connection stayed up for more than 11 minutes. Which of these settings is sufficient is not known yet.

## Layout

| Path | Contents |
|---|---|
| `src/hci.rs` | Changes and restores Bluetooth settings |
| `src/bluez.rs` | Finds, connects and disconnects the controller |
| `src/mapping.rs` | Translates buttons and axes |
| `src/pad.rs` | Reads the physical controller, creates the virtual pad |
| `src/hide.rs` | Hides the original controller with a temporary udev rule |
| `src/latency.rs` | Measures added latency |
| `tools/` | Diagnostic scripts for investigating controllers |
| `docs/` | Product description, plan and tested controllers |
