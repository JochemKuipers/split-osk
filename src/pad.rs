//! Device gamepad via evdev (grab while OSK visible).
//! Face A/B/X/Y come from `devices/.../device.json` → [`crate::face_map::FaceMap`].

use crate::face_map::FaceMap;
use anyhow::{Context, Result};
use evdev::{AbsoluteAxisCode, Device, EventSummary, KeyCode};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PadAction {
    DpadUp,
    DpadDown,
    DpadLeft,
    DpadRight,
    A,
    B,
    X,
    Y,
    Lb,
    Rb,
    Lt,
    Rt,
    Start,
    Select,
    /// View / share — Ghost hold
    View,
}

pub struct Pad {
    device: Device,
    path: PathBuf,
    face: FaceMap,
    grabbed: bool,
    last_repeat: Instant,
    held_dir: Option<PadAction>,
    /// Analog LT/RT last pressed (edge-fire once per pull).
    trigger_down: [bool; 2],
    /// Press thresholds for LT/RT from absinfo (~25% of range).
    /// Odin ABS_Z/RZ ≈ 0..1552; Xbox virtual ≈ 0..255 — a fixed 400 never fires on Xbox.
    trigger_press: [i32; 2],
    /// South/A currently down (for ignoring the open-OSK press).
    a_down: bool,
}

impl Pad {
    /// Open the handheld pad for OSK grab.
    ///
    /// Prefer the raw Odin source. When InputPlumber hides it (`c---------`),
    /// fall back to the virtual Xbox target — that one is seat-readable and
    /// already has Nintendo→Xbox face remap applied, so use Xbox face labels.
    pub fn open_odin() -> Result<Self> {
        let (path, face) = openable_pad().context("find gamepad (Odin source or Xbox target)")?;
        let device = Device::open(&path).with_context(|| format!("open {}", path.display()))?;
        device.set_nonblocking(true).context("pad O_NONBLOCK")?;
        let trigger_press = trigger_thresholds(&device);
        eprintln!(
            "split-osk: trigger press LT>={} RT>={}",
            trigger_press[0], trigger_press[1]
        );
        Ok(Self {
            device,
            path,
            face,
            grabbed: false,
            last_repeat: Instant::now(),
            held_dir: None,
            trigger_down: [false, false],
            trigger_press,
            a_down: false,
        })
    }

    pub fn path(&self) -> &Path {
        self.path.as_path()
    }

    pub fn a_down(&self) -> bool {
        self.a_down
    }

    pub fn grab(&mut self) -> Result<()> {
        if !self.grabbed {
            self.device.grab().context("evdev grab")?;
            self.grabbed = true;
        }
        Ok(())
    }

    pub fn ungrab(&mut self) {
        if self.grabbed {
            let _ = self.device.ungrab();
            self.grabbed = false;
        }
    }

    /// Drop queued events (call after grab so the open-OSK A does not type).
    pub fn drain(&mut self) {
        loop {
            let batch = match self.device.fetch_events() {
                Ok(iter) => {
                    let v: Vec<_> = iter.collect();
                    if v.is_empty() {
                        break;
                    }
                    v
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            };
            for ev in batch {
                if let EventSummary::Key(_, key, value) = ev.destructure() {
                    if self.map_key(key) == Some(PadAction::A) {
                        self.a_down = value != 0;
                    }
                }
            }
        }
        self.held_dir = None;
        self.trigger_down = [false, false];
    }

    pub fn poll(&mut self) -> Result<Vec<PadAction>> {
        let mut out = Vec::new();
        let fetched = {
            match self.device.fetch_events() {
                Ok(e) => e.collect::<Vec<_>>(),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Vec::new(),
                // Device yanked / IP recreate — keep daemon alive; show() will re-grab.
                Err(e)
                    if e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(19) =>
                {
                    self.grabbed = false;
                    Vec::new()
                }
                Err(e) => return Err(e.into()),
            }
        };
        if fetched.is_empty() {
            return Ok(self.maybe_repeat());
        }
        for ev in fetched {
            match ev.destructure() {
                EventSummary::Key(_, key, value) => {
                    let pressed = value != 0;
                    if let Some(a) = self.map_key(key) {
                        if a == PadAction::A {
                            self.a_down = pressed;
                        }
                        if matches!(
                            a,
                            PadAction::DpadUp
                                | PadAction::DpadDown
                                | PadAction::DpadLeft
                                | PadAction::DpadRight
                        ) {
                            if pressed {
                                self.held_dir = Some(a);
                                self.last_repeat = Instant::now();
                                out.push(a);
                            } else if self.held_dir == Some(a) {
                                self.held_dir = None;
                            }
                        } else if pressed {
                            out.push(a);
                        }
                    }
                }
                EventSummary::AbsoluteAxis(_, axis, value) => {
                    if let Some(a) = self.face.trigger_for(axis) {
                        let idx = usize::from(a == PadAction::Rt);
                        let pressed = value >= self.trigger_press[idx];
                        if pressed && !self.trigger_down[idx] {
                            out.push(a);
                        }
                        self.trigger_down[idx] = pressed;
                    } else if axis == AbsoluteAxisCode::ABS_HAT0Y {
                        match value {
                            -1 => {
                                self.held_dir = Some(PadAction::DpadUp);
                                self.last_repeat = Instant::now();
                                out.push(PadAction::DpadUp);
                            }
                            1 => {
                                self.held_dir = Some(PadAction::DpadDown);
                                self.last_repeat = Instant::now();
                                out.push(PadAction::DpadDown);
                            }
                            0 => {
                                if matches!(
                                    self.held_dir,
                                    Some(PadAction::DpadUp | PadAction::DpadDown)
                                ) {
                                    self.held_dir = None;
                                }
                            }
                            _ => {}
                        }
                    } else if axis == AbsoluteAxisCode::ABS_HAT0X {
                        match value {
                            -1 => {
                                self.held_dir = Some(PadAction::DpadLeft);
                                self.last_repeat = Instant::now();
                                out.push(PadAction::DpadLeft);
                            }
                            1 => {
                                self.held_dir = Some(PadAction::DpadRight);
                                self.last_repeat = Instant::now();
                                out.push(PadAction::DpadRight);
                            }
                            0 => {
                                if matches!(
                                    self.held_dir,
                                    Some(PadAction::DpadLeft | PadAction::DpadRight)
                                ) {
                                    self.held_dir = None;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        out.extend(self.maybe_repeat());
        Ok(out)
    }

    fn maybe_repeat(&mut self) -> Vec<PadAction> {
        let mut out = Vec::new();
        if let Some(dir) = self.held_dir {
            if self.last_repeat.elapsed() > Duration::from_millis(180) {
                self.last_repeat = Instant::now();
                out.push(dir);
            }
        }
        out
    }

    fn map_key(&self, key: KeyCode) -> Option<PadAction> {
        if let Some(a) = self.face.action_for(key) {
            return Some(a);
        }
        match key {
            KeyCode::BTN_TL => Some(PadAction::Lb),
            KeyCode::BTN_TR => Some(PadAction::Rb),
            KeyCode::BTN_TL2 => Some(PadAction::Lt),
            KeyCode::BTN_TR2 => Some(PadAction::Rt),
            KeyCode::BTN_START => Some(PadAction::Start),
            KeyCode::BTN_SELECT => Some(PadAction::Select),
            KeyCode::BTN_MODE => Some(PadAction::View),
            KeyCode::BTN_DPAD_UP => Some(PadAction::DpadUp),
            KeyCode::BTN_DPAD_DOWN => Some(PadAction::DpadDown),
            KeyCode::BTN_DPAD_LEFT => Some(PadAction::DpadLeft),
            KeyCode::BTN_DPAD_RIGHT => Some(PadAction::DpadRight),
            _ => None,
        }
    }
}

impl Drop for Pad {
    fn drop(&mut self) {
        self.ungrab();
    }
}

/// LT/RT press thresholds from absinfo (~25% of axis range). Fallback 64 works
/// for both Odin (~1552 max) and Xbox virtual (255 max).
fn trigger_thresholds(device: &Device) -> [i32; 2] {
    let mut out = [64, 64];
    let Ok(infos) = device.get_absinfo() else {
        return out;
    };
    for (axis, info) in infos {
        let idx = match axis {
            AbsoluteAxisCode::ABS_Z | AbsoluteAxisCode::ABS_BRAKE => 0,
            AbsoluteAxisCode::ABS_RZ | AbsoluteAxisCode::ABS_GAS => 1,
            _ => continue,
        };
        let span = (info.maximum() - info.minimum()).max(1);
        out[idx] = info.minimum() + span / 4;
    }
    out
}

/// `(path, face)` for the first openable pad. Odin source uses device.json
/// Nintendo labels; InputPlumber's Xbox virtual pad uses Xbox face map.
fn openable_pad() -> Option<(PathBuf, FaceMap)> {
    let dir = Path::new("/dev/input");
    let entries = std::fs::read_dir(dir).ok()?;
    let mut xbox: Option<PathBuf> = None;
    for ent in entries.flatten() {
        let name = ent.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("event") {
            continue;
        }
        let path = ent.path();
        let Ok(dev) = Device::open(&path) else {
            continue;
        };
        let n = dev.name().unwrap_or("");
        if n.contains("Odin2 Gamepad") || n.contains("Odin 2 Gamepad") {
            return Some((path, FaceMap::load()));
        }
        if xbox.is_none() && (n.contains("X-Box") || n.contains("Xbox") || n.contains("xpad")) {
            xbox = Some(path);
        }
    }
    xbox.map(|path| (path, FaceMap::xbox_default()))
}
