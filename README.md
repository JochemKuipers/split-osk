# split-osk

Split on-screen keyboard for **Wayland / gamescope**: two ARGB layer-shell pods,
gamepad + touch, unix-socket IPC.

Reusable from any client that can talk to a unix socket (shell frontends,
games mode sessions, tools).

## Features

- **Display:** `zwlr_layer_shell_v1` on a nested Wayland display (default `gamescope-0`)
- **Inject:** `gamescope_input_method` (UTF-8) with `/dev/uinput` fallback
- **Pad:** evdev grab while visible (optional `device.json` face/trigger map)
- **IPC:** `$XDG_RUNTIME_DIR/split-osk.sock` — `show` / `hide` / `toggle` / `status` / …

## Build

```bash
cargo build --release
# cross (needs aarch64-linux-gnu-gcc — see .cargo/config.toml):
cargo build --release --target aarch64-unknown-linux-gnu
```

Layouts ship under `layouts/` and install to `/usr/share/split-osk/layouts`.

## Run (gamescope)

```bash
export XDG_RUNTIME_DIR=/run/user/$(id -u)
export WAYLAND_DISPLAY=gamescope-0   # or pass --wayland-display

split-osk daemon &
split-osk show
split-osk hide
```

Optional face map: `SPLIT_OSK_DEVICE_JSON=/path/to/device.json` (see face map
JSON shape in `src/face_map.rs` tests).

## systemd (example)

See [`contrib/split-osk.service`](contrib/split-osk.service). Point
`WantedBy=` / `After=` at whatever owns your gamescope session — this unit is
not tied to any particular OS.

## Client IPC

Connect to the socket and write a single line:

| Command | Effect |
|---|---|
| `show` / `show light` / `show dark` | Show pods |
| `hide` | Hide |
| `toggle` | Toggle |
| `status` | JSON-ish status |
| `ping` | Liveness |
| `set opacity <0..1>` | Opacity |
| `set theme light\|dark` | Theme |

## License

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).

## History

Originated as `neoos-osk` inside NeoOS; extracted for use across projects.
