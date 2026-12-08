# Phase 0 findings — split OSK (historical)

Evidence tags: `verified on device` | `verified in source` | `assumed`.
Device: AYN Odin 2 (SM8550), split-osk live SD, gamescope **3.16.31-1.fc44.aarch64**,
NeoStation `--game-mode` as session client. Probed 2026-11-29.

## Session shape (S5)

| Claim | Tag |
|---|---|
| Game Mode shell is **NeoStation**, not Steam UI | `verified on device` — `pgrep` shows `/usr/lib/neostation/neostation --game-mode`; `GAMESCOPE_STEAM=0` in session env |
| Steam client is not part of the Game Mode compositor loop | `verified on device` — no `steam` process; Steam OSK coexistence is **N/A** for gamescope Game Mode |
| Steam may still be installed later as a store/launch client | `assumed` — product rule; if Steam UI ever runs under gamescope, revisit overlay stacking vs Steam OSK |

## Overlay (S1)

| Claim | Tag |
|---|---|
| NeoStation is an X11 client on gamescope Xwayland `:0` | `verified on device` — `DISPLAY=:0`, window `0x400003` "NeoStation" 1920×1080, class `com.neogamelab.neostation` |
| Second Xwayland (`:1` / `X1`) exists (`--xwayland-count 2`) | `verified on device` — `/tmp/.X11-unix/X0` and `X1` |
| Native Wayland display for clients is `gamescope-0` | `verified on device` — NeoStation env `GAMESCOPE_WAYLAND_DISPLAY=gamescope-0` |
| gamescope binary understands `GAMESCOPE_EXTERNAL_OVERLAY`, `STEAM_OVERLAY`, `STEAM_GAME`, `STEAM_INPUT_FOCUS` | `verified on device` — byte-scan of `/usr/bin/gamescope` |
| NeoStation window does **not** set `STEAM_GAME` / overlay atoms today | `verified on device` — `xprop -id 0x400003` |
| Focus feedback atoms are live on root | `verified on device` — `GAMESCOPE_FOCUSED_WINDOW`, `GAMESCOPE_FOCUSABLE_APPS`, `GAMESCOPE_KEYBOARD_FOCUS_DISPLAY` |
| Preferred overlay path: fullscreen or dual-pod X11 ARGB window(s) on `:0` with `GAMESCOPE_EXTERNAL_OVERLAY=1` (+ optional `STEAM_GAME`≠769) | `assumed` — matches gamescope protocol; spike must prove compositing + no focus steal |
| Centre gap: **two separate pod windows** preferred over one shaped window (clean input hole) | `assumed` — spike demo uses two windows |
| `backdrop-filter` / sample-behind is impossible for gamescope clients | `verified in source` — product constraint; prototype blur ignored |
| Idle/hidden cost: destroy or unmap pods + drop pad grab; daemon stays on unix socket | `assumed` |

## Inject (S2)

| Claim | Tag |
|---|---|
| `/dev/uinput` exists; root can `UI_DEV_CREATE` / destroy | `verified on device` — Python ioctl probe succeeded |
| XKB rules on root: `evdev` / `pc105` / `us` | `verified on device` — `_XKB_RULES_NAMES` |
| ASCII / key-chord path: uinput EV_KEY → focused X11 client | `assumed` — spike types `hello` into NeoStation field |
| Unicode beyond current XKB group: clipboard paste or XKB remap fallback | `assumed` — v1 QWERTY US covers OOBE; M3 alternates may need clipboard for rare glyphs |
| Native Wayland text clients under gamescope: not exercised (NeoStation is X11) | `verified on device` for NeoStation; native WL path deferred |

## Pad (S3)

| Claim | Tag |
|---|---|
| Odin pad is `/dev/input/event4` ("AYN Odin2 Gamepad") | `verified on device` |
| js0 also present (`/dev/input/js0`) | `verified on device` |
| NeoStation already maps Odin `BTN_DPAD` as Flutter `button-11..14` | `verified in source` — gamepad translator |
| While OSK visible: **evdev grab** on event4 so NeoStation does not also consume pad | `assumed` — spike; release grab on hide |
| Touch panel: Synaptics TD4328 (`event6`) | `verified on device` — touch hits go to overlay windows when mapped |

## Trigger (S4)

| Claim | Tag |
|---|---|
| gamescope binary has **no** `text-input` / `zwp_text` protocol strings | `verified on device` — byte-scan |
| No ibus/fcitx/maliit on image | `verified on device` — `rpm -qa` |
| Trigger path for split-osk: **unix socket** `show` / `hide` / `toggle` from NeoStation (+ optional gamepad chord) | `assumed` — chosen for M2 |
| Auto IME from compositor: **not available** | `verified on device` |

## Caret / field rect (S6)

| Claim | Tag |
|---|---|
| No compositor field-rect / caret protocol available to overlays | `verified on device` (no text-input) + `assumed` for Flutter |
| Design for **echo bubble only**; no content panning in v1 | `assumed` — matches plan out-of-scope |

## Spike gate

Transparent two-pod ARGB overlay + gamepad types `hello` into a focused NeoStation field via uinput → see `packages/split-osk` spike mode / Phase 0 demo.

## Wayland path (preferred)

Probed with `wayland-info` against `WAYLAND_DISPLAY=gamescope-0` (`verified on device`):

| Global | Notes |
|---|---|
| `zwlr_layer_shell_v1` v4 | Overlay pods as layer surfaces |
| `gamescope_input_method_manager` v3 | UTF-8 `set_string` / actions (backspace, submit, move) |
| `wl_shm` (AR24) | Software ARGB buffers |
| `wl_seat` | pointer + keyboard + touch |
| `xdg_wm_base` | Available; OSK uses layer-shell instead |

**Decision:** `split-osk` is **Wayland-native** on `gamescope-0` (layer-shell pods + gamescope IME). uinput remains a fallback for clients that do not take IME commits (current NeoStation is still an Xwayland client). NeoStation Wayland port: **ADR 0011** / NeoStation Game Mode notes (historical).

## Architecture lock-in (post–Phase 0)

Native Rust daemon **`split-osk`**: idle when hidden; unix socket CLI; JSON layouts; **two-pod Wayland layer-shell ARGB** on `gamescope-0`; **gamescope_input_method** inject (+ uinput fallback); evdev pad grab while visible.
