//! Touchscreen via evdev while OSK is visible.
//!
//! gamescope touch-mode passthrough delivers touches to NeoStation (Xwayland),
//! so the Wayland layer never sees `wl_touch`. We **grab** the panel while the
//! board is up, handle taps that land on the pods, and **re-inject** everything
//! else through a uinput touchscreen so the rest of the screen stays usable.

use crate::face_map;
use crate::render::CellHit;
use crate::theme::Geom;
use anyhow::{Context, Result};
use evdev::{AbsoluteAxisCode, Device, EventSummary, KeyCode};
use serde::Deserialize;
use std::fs::{self, OpenOptions};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TouchAction {
    Down { x: f32, y: f32 },
    Up { x: f32, y: f32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum Orientation {
    #[default]
    Normal,
    /// gamescope `--force-orientation right` (Odin 2 portrait panel → landscape).
    Right,
    Left,
    #[serde(rename = "upsidedown")]
    UpsideDown,
}

#[derive(Debug, Deserialize)]
struct TouchMatch {
    name_contains: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TouchSection {
    #[serde(rename = "match")]
    match_: Option<TouchMatch>,
    #[serde(default)]
    orientation: Orientation,
}

#[derive(Debug, Deserialize)]
struct DeviceFile {
    touch: Option<TouchSection>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContactOwner {
    None,
    /// Finger is on an OSK pod — consume, do not forward.
    Osk,
    /// Finger is outside pods — forward to uinput for NeoStation.
    Pass,
}

pub struct Touch {
    device: Device,
    path: PathBuf,
    grabbed: bool,
    max_x: i32,
    max_y: i32,
    min_x: i32,
    min_y: i32,
    screen_w: f32,
    screen_h: f32,
    orientation: Orientation,
    cur_x: i32,
    cur_y: i32,
    tracking: i32,
    owner: ContactOwner,
    /// Virtual touchscreen mirroring non-pod contacts.
    pass: Option<PassDevice>,
}

impl Touch {
    pub fn open(screen_w: u32, screen_h: u32) -> Result<Self> {
        let (orientation, name_hint) = load_touch_config();
        let path = find_touchscreen(name_hint.as_deref()).context("find touchscreen")?;
        let device = Device::open(&path).with_context(|| format!("open {}", path.display()))?;
        device.set_nonblocking(true).context("touch O_NONBLOCK")?;

        let (min_x, max_x, min_y, max_y) = abs_range(&device);
        eprintln!(
            "split-osk: touch {} (abs x={}..{} y={}..{}, orient={orientation:?} → {}×{} logical)",
            path.display(),
            min_x,
            max_x,
            min_y,
            max_y,
            screen_w,
            screen_h
        );

        let pass = PassDevice::open(min_x, max_x, min_y, max_y)
            .map_err(|e| {
                eprintln!("split-osk: touch passthrough uinput unavailable: {e:#}");
                e
            })
            .ok();

        Ok(Self {
            device,
            path,
            grabbed: false,
            max_x: max_x.max(min_x + 1),
            max_y: max_y.max(min_y + 1),
            min_x,
            min_y,
            screen_w: screen_w.max(1) as f32,
            screen_h: screen_h.max(1) as f32,
            orientation,
            cur_x: 0,
            cur_y: 0,
            tracking: -1,
            owner: ContactOwner::None,
            pass,
        })
    }

    pub fn path(&self) -> &Path {
        self.path.as_path()
    }

    pub fn grab(&mut self) -> Result<()> {
        if !self.grabbed {
            self.device.grab().context("touch evdev grab")?;
            self.grabbed = true;
        }
        Ok(())
    }

    pub fn ungrab(&mut self) {
        if self.grabbed {
            if self.owner == ContactOwner::Pass {
                if let Some(p) = self.pass.as_ref() {
                    let _ = p.up();
                }
            }
            self.owner = ContactOwner::None;
            let _ = self.device.ungrab();
            self.grabbed = false;
        }
    }

    /// Poll touches. [`cells`]/ [`geom`] decide pod vs passthrough ownership.
    pub fn poll(&mut self, cells: &[CellHit], geom: &Geom) -> Result<Vec<TouchAction>> {
        let mut out = Vec::new();
        let fetched = {
            match self.device.fetch_events() {
                Ok(e) => e.collect::<Vec<_>>(),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Vec::new(),
                Err(e) => return Err(e.into()),
            }
        };
        for ev in fetched {
            match ev.destructure() {
                EventSummary::AbsoluteAxis(_, axis, value) => match axis {
                    AbsoluteAxisCode::ABS_MT_TRACKING_ID => {
                        let was = self.tracking;
                        self.tracking = value;
                        if value < 0 && was >= 0 {
                            out.extend(self.end_contact());
                        }
                    }
                    AbsoluteAxisCode::ABS_MT_POSITION_X | AbsoluteAxisCode::ABS_X => {
                        self.cur_x = value;
                    }
                    AbsoluteAxisCode::ABS_MT_POSITION_Y | AbsoluteAxisCode::ABS_Y => {
                        self.cur_y = value;
                    }
                    _ => {}
                },
                EventSummary::Synchronization(..) => {
                    if self.tracking >= 0 {
                        out.extend(self.sync_contact(cells, geom)?);
                    }
                }
                EventSummary::Key(_, KeyCode::BTN_TOUCH, value) => {
                    if value != 0 && self.owner == ContactOwner::None {
                        self.tracking = 1;
                        out.extend(self.sync_contact(cells, geom)?);
                    } else if value == 0 && self.owner != ContactOwner::None {
                        out.extend(self.end_contact());
                        self.tracking = -1;
                    }
                }
                _ => {}
            }
        }
        Ok(out)
    }

    fn sync_contact(&mut self, cells: &[CellHit], geom: &Geom) -> Result<Vec<TouchAction>> {
        let (x, y) = self.map_xy(self.cur_x, self.cur_y);
        let mut out = Vec::new();
        match self.owner {
            ContactOwner::None => {
                if hits_pod(cells, geom, x, y) {
                    self.owner = ContactOwner::Osk;
                    out.push(TouchAction::Down { x, y });
                } else {
                    self.owner = ContactOwner::Pass;
                    if let Some(p) = self.pass.as_ref() {
                        p.down(self.cur_x, self.cur_y)?;
                    }
                }
            }
            ContactOwner::Osk => {
                // Stay on OSK for this contact; moves ignored (tap = down cell).
            }
            ContactOwner::Pass => {
                if let Some(p) = self.pass.as_ref() {
                    p.move_to(self.cur_x, self.cur_y)?;
                }
            }
        }
        Ok(out)
    }

    fn end_contact(&mut self) -> Vec<TouchAction> {
        let (x, y) = self.map_xy(self.cur_x, self.cur_y);
        let mut out = Vec::new();
        match self.owner {
            ContactOwner::Osk => out.push(TouchAction::Up { x, y }),
            ContactOwner::Pass => {
                if let Some(p) = self.pass.as_ref() {
                    let _ = p.up();
                }
            }
            ContactOwner::None => {}
        }
        self.owner = ContactOwner::None;
        out
    }

    fn map_xy(&self, tx: i32, ty: i32) -> (f32, f32) {
        let dx = (self.max_x - self.min_x) as f32;
        let dy = (self.max_y - self.min_y) as f32;
        let nx = ((tx - self.min_x) as f32 / dx).clamp(0.0, 1.0);
        let ny = ((ty - self.min_y) as f32 / dy).clamp(0.0, 1.0);
        let (lx, ly) = match self.orientation {
            Orientation::Normal => (nx, ny),
            Orientation::Right => (ny, 1.0 - nx),
            Orientation::Left => (1.0 - ny, nx),
            Orientation::UpsideDown => (1.0 - nx, 1.0 - ny),
        };
        (lx * self.screen_w, ly * self.screen_h)
    }
}

impl Drop for Touch {
    fn drop(&mut self) {
        self.ungrab();
    }
}

/// True if (x,y) is on a key or anywhere on a pod plate (including key gaps).
fn hits_pod(cells: &[CellHit], geom: &Geom, x: f32, y: f32) -> bool {
    if crate::render::hit_test(cells, x, y).is_some() {
        return true;
    }
    let py = geom.pod_y() as f32;
    let ph = geom.pod_h;
    let lx = geom.left_x() as f32;
    let rx = geom.right_x() as f32;
    let pw = geom.pod_w;
    in_rect(x, y, lx, py, pw, ph) || in_rect(x, y, rx, py, pw, ph)
}

fn in_rect(x: f32, y: f32, rx: f32, ry: f32, w: f32, h: f32) -> bool {
    x >= rx && y >= ry && x < rx + w && y < ry + h
}

fn load_touch_config() -> (Orientation, Option<String>) {
    for p in face_map::candidate_paths() {
        if let Ok(raw) = fs::read_to_string(&p)
            && let Ok(file) = serde_json::from_str::<DeviceFile>(&raw)
            && let Some(t) = file.touch
        {
            eprintln!("split-osk: touch config from {}", p.display());
            return (t.orientation, t.match_.and_then(|m| m.name_contains));
        }
    }
    (Orientation::Right, Some("Synaptics".into()))
}

fn abs_range(dev: &Device) -> (i32, i32, i32, i32) {
    let Ok(infos) = dev.get_abs_state() else {
        return (0, 1080, 0, 1920);
    };
    let ax = AbsoluteAxisCode::ABS_MT_POSITION_X.0 as usize;
    let ay = AbsoluteAxisCode::ABS_MT_POSITION_Y.0 as usize;
    let mut min_x = infos.get(ax).map(|a| a.minimum).unwrap_or(0);
    let mut max_x = infos.get(ax).map(|a| a.maximum).unwrap_or(0);
    let mut min_y = infos.get(ay).map(|a| a.minimum).unwrap_or(0);
    let mut max_y = infos.get(ay).map(|a| a.maximum).unwrap_or(0);
    if max_x <= min_x || max_y <= min_y {
        let bx = AbsoluteAxisCode::ABS_X.0 as usize;
        let by = AbsoluteAxisCode::ABS_Y.0 as usize;
        min_x = infos.get(bx).map(|a| a.minimum).unwrap_or(0);
        max_x = infos.get(bx).map(|a| a.maximum).unwrap_or(1080);
        min_y = infos.get(by).map(|a| a.minimum).unwrap_or(0);
        max_y = infos.get(by).map(|a| a.maximum).unwrap_or(1920);
    }
    (min_x, max_x.max(min_x + 1), min_y, max_y.max(min_y + 1))
}

fn find_touchscreen(name_hint: Option<&str>) -> Option<PathBuf> {
    let dir = Path::new("/dev/input");
    let entries = std::fs::read_dir(dir).ok()?;
    let hint = name_hint.unwrap_or("Synaptics").to_ascii_lowercase();
    let mut fallback = None;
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
        let n = dev.name().unwrap_or("").to_ascii_lowercase();
        let has_mt = dev
            .supported_absolute_axes()
            .is_some_and(|a| a.contains(AbsoluteAxisCode::ABS_MT_POSITION_X));
        if !has_mt {
            continue;
        }
        if n.contains(&hint) || n.contains("touch") || n.contains("goodix") {
            return Some(path);
        }
        fallback.get_or_insert(path);
    }
    fallback
}

// --- uinput passthrough touchscreen -----------------------------------------

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_ABS: u16 = 3;
const SYN_REPORT: u16 = 0;
const BTN_TOUCH: u16 = 0x14a;
const ABS_MT_SLOT: u16 = 0x2f;
const ABS_MT_TRACKING_ID: u16 = 0x39;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;

const UI_SET_EVBIT: libc::c_ulong = 0x4004_5564;
const UI_SET_KEYBIT: libc::c_ulong = 0x4004_5565;
const UI_SET_ABSBIT: libc::c_ulong = 0x4004_5567;
const UI_DEV_SETUP: libc::c_ulong = 0x405c_5503;
const UI_DEV_CREATE: libc::c_ulong = 0x0000_5501;
const UI_DEV_DESTROY: libc::c_ulong = 0x0000_5502;
const UI_ABS_SETUP: libc::c_ulong = 0x401c_5504;

#[repr(C)]
struct UinputSetup {
    id_bustype: u16,
    id_vendor: u16,
    id_product: u16,
    id_version: u16,
    name: [u8; 80],
    ff_effects_max: u32,
}

#[repr(C)]
struct UinputAbsSetup {
    code: u16,
    _pad: u16,
    absinfo: AbsInfoC,
}

#[repr(C)]
struct AbsInfoC {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

struct PassDevice {
    fd: OwnedFd,
}

impl PassDevice {
    fn open(min_x: i32, max_x: i32, min_y: i32, max_y: i32) -> Result<Self> {
        let file = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open("/dev/uinput")
            .context("open /dev/uinput for touch pass")?;
        let fd = unsafe { OwnedFd::from_raw_fd(file.into_raw_fd()) };
        let raw = fd.as_raw_fd();
        unsafe {
            ioctl_int(raw, UI_SET_EVBIT, EV_KEY as i32)?;
            ioctl_int(raw, UI_SET_EVBIT, EV_ABS as i32)?;
            ioctl_int(raw, UI_SET_KEYBIT, BTN_TOUCH as i32)?;
            for code in [
                ABS_MT_SLOT,
                ABS_MT_TRACKING_ID,
                ABS_MT_POSITION_X,
                ABS_MT_POSITION_Y,
            ] {
                ioctl_int(raw, UI_SET_ABSBIT, code as i32)?;
            }
            abs_setup(raw, ABS_MT_SLOT, 0, 0)?;
            abs_setup(raw, ABS_MT_TRACKING_ID, 0, 65535)?;
            abs_setup(raw, ABS_MT_POSITION_X, min_x, max_x)?;
            abs_setup(raw, ABS_MT_POSITION_Y, min_y, max_y)?;

            let mut setup = UinputSetup {
                id_bustype: 0x03,
                id_vendor: 0x1209,
                id_product: 0x05c1,
                id_version: 1,
                name: [0; 80],
                ff_effects_max: 0,
            };
            let name = b"split-osk-touch-pass";
            setup.name[..name.len()].copy_from_slice(name);
            let ret = libc::ioctl(raw, UI_DEV_SETUP, std::ptr::from_ref(&setup));
            if ret < 0 {
                anyhow::bail!("UI_DEV_SETUP: {}", std::io::Error::last_os_error());
            }
            ioctl_int(raw, UI_DEV_CREATE, 0)?;
        }
        // Give udev/gamescope a beat to pick up the device.
        std::thread::sleep(std::time::Duration::from_millis(50));
        Ok(Self { fd })
    }

    fn down(&self, x: i32, y: i32) -> Result<()> {
        self.emit_abs(ABS_MT_SLOT, 0)?;
        self.emit_abs(ABS_MT_TRACKING_ID, 1)?;
        self.emit_abs(ABS_MT_POSITION_X, x)?;
        self.emit_abs(ABS_MT_POSITION_Y, y)?;
        self.emit_key(BTN_TOUCH, 1)?;
        self.syn()?;
        Ok(())
    }

    fn move_to(&self, x: i32, y: i32) -> Result<()> {
        self.emit_abs(ABS_MT_POSITION_X, x)?;
        self.emit_abs(ABS_MT_POSITION_Y, y)?;
        self.syn()?;
        Ok(())
    }

    fn up(&self) -> Result<()> {
        self.emit_abs(ABS_MT_SLOT, 0)?;
        self.emit_abs(ABS_MT_TRACKING_ID, -1)?;
        self.emit_key(BTN_TOUCH, 0)?;
        self.syn()?;
        Ok(())
    }

    fn emit_abs(&self, code: u16, value: i32) -> Result<()> {
        self.emit(EV_ABS, code, value)
    }

    fn emit_key(&self, code: u16, value: i32) -> Result<()> {
        self.emit(EV_KEY, code, value)
    }

    fn syn(&self) -> Result<()> {
        self.emit(EV_SYN, SYN_REPORT, 0)
    }

    fn emit(&self, ev_type: u16, code: u16, value: i32) -> Result<()> {
        #[repr(C)]
        struct InputEvent {
            time: libc::timeval,
            type_: u16,
            code: u16,
            value: i32,
        }
        let ev = InputEvent {
            time: libc::timeval {
                tv_sec: 0,
                tv_usec: 0,
            },
            type_: ev_type,
            code,
            value,
        };
        let bytes = unsafe {
            std::slice::from_raw_parts(
                std::ptr::from_ref(&ev).cast::<u8>(),
                std::mem::size_of::<InputEvent>(),
            )
        };
        let n = unsafe { libc::write(self.fd.as_raw_fd(), bytes.as_ptr().cast(), bytes.len()) };
        if n < 0 {
            anyhow::bail!("uinput touch write: {}", std::io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for PassDevice {
    fn drop(&mut self) {
        let _ = self.up();
        unsafe {
            let _ = libc::ioctl(self.fd.as_raw_fd(), UI_DEV_DESTROY, 0);
        }
    }
}

unsafe fn ioctl_int(fd: i32, req: libc::c_ulong, arg: libc::c_int) -> Result<()> {
    let ret = unsafe { libc::ioctl(fd, req, arg) };
    if ret < 0 {
        anyhow::bail!("ioctl: {}", std::io::Error::last_os_error());
    }
    Ok(())
}

unsafe fn abs_setup(fd: i32, code: u16, minimum: i32, maximum: i32) -> Result<()> {
    let setup = UinputAbsSetup {
        code,
        _pad: 0,
        absinfo: AbsInfoC {
            value: 0,
            minimum,
            maximum,
            fuzz: 0,
            flat: 0,
            resolution: 0,
        },
    };
    let ret = unsafe { libc::ioctl(fd, UI_ABS_SETUP, std::ptr::from_ref(&setup)) };
    if ret < 0 {
        anyhow::bail!("UI_ABS_SETUP: {}", std::io::Error::last_os_error());
    }
    Ok(())
}
