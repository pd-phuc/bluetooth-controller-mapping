# User guide

## First use

1. Put the controller in **Android mode**. The key combination is in its manual; on the GameSir T1s it is `A + Home`.
2. Pair it in the Bluetooth settings of your computer.
3. Install AnyPad, see the [README](../README.md#install).
4. Turn the controller off and on. Games now see an Xbox 360 controller.

After that, turning the controller on is enough. It can take up to 15 seconds until it is found, or 30 seconds while other Bluetooth devices are connected. `anypad connect` looks right away.

## Buttons are wrong

Run `anypad map` and press what it asks for. Press Enter on the keyboard to skip a control your controller does not have. To fix only some controls, name them:

```bash
anypad map a b
```

Names: `a b x y l1 r1 l2 r2 select start home l3 r3 up down left right left_x left_y right_x right_y`. `a` is always the bottom button, `b` right, `x` left and `y` top, whatever is printed on the controller.

## A stick drifts or does not reach the edge

Run `anypad calibrate`. Let go of the sticks when asked, then circle both along the edge, press both triggers all the way, and press Enter.

## The game shows the wrong button icons

Choose the controller the game should see: `anypad type playstation`, `anypad type switch` or `anypad type xbox`. Xbox works in the most games.

## Editing settings by hand

Each controller has a file in `~/.config/anypad/controllers/`. For example, this ignores the Home button and gives the left stick a larger dead zone:

```toml
pad = "xbox"

[map]
BTN_MODE = "none"

[calibration.ABS_X]
min = 0
center = 128
max = 255
deadzone = 0.1
```

Changes to a file apply the next time the controller connects.

## Troubleshooting

| Problem | Try |
|---|---|
| The controller does not connect | Turn it off and on, then run `anypad connect`. Check with `anypad list` that it is paired |
| It connects but nothing happens | Wait 15 seconds; AnyPad reconnects by itself, up to 3 times. After that, turn the controller off and on |
| It drops after about 30 seconds | This should happen only once, then AnyPad turns on the anti-disconnect mode. To turn it on yourself: `anypad anti-disconnect on` |
| A game sees two controllers | Restart the game; it was probably open before AnyPad started |
| Headphones sound bad or do not connect | Connect them before the controller |
| `AnyPad is running for another user` | The service belongs to the account that installed it. Run `sudo anypad install` from yours to switch |

To see what AnyPad is doing:

```bash
journalctl -u anypad -f
```

When reporting a problem, include that output, the controller model and the output of `anypad list`. Both can contain the name of your controller and `list` its Bluetooth address, which you may want to remove.
