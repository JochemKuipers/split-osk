//! Virtual keyboard via `/dev/uinput`.

use anyhow::{Context, Result};
use std::fs::OpenOptions;
use std::os::fd::{AsRawFd, IntoRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::thread;
use std::time::Duration;

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const SYN_REPORT: u16 = 0;

const KEY_ESC: u16 = 1;
const KEY_1: u16 = 2;
const KEY_2: u16 = 3;
const KEY_3: u16 = 4;
const KEY_4: u16 = 5;
const KEY_5: u16 = 6;
const KEY_6: u16 = 7;
const KEY_7: u16 = 8;
const KEY_8: u16 = 9;
const KEY_9: u16 = 10;
// Linux KEY_* are QWERTY-position codes, not alphabetical — do not derive
// letters as KEY_A + (c - 'a').
const KEY_Q: u16 = 16;
const KEY_W: u16 = 17;
const KEY_E: u16 = 18;
const KEY_R: u16 = 19;
const KEY_T: u16 = 20;
const KEY_Y: u16 = 21;
const KEY_U: u16 = 22;
const KEY_I: u16 = 23;
const KEY_O: u16 = 24;
const KEY_P: u16 = 25;
const KEY_A: u16 = 30;
const KEY_S: u16 = 31;
const KEY_D: u16 = 32;
const KEY_F: u16 = 33;
const KEY_G: u16 = 34;
const KEY_H: u16 = 35;
const KEY_J: u16 = 36;
const KEY_K: u16 = 37;
const KEY_L: u16 = 38;
const KEY_Z: u16 = 44;
const KEY_X: u16 = 45;
const KEY_C: u16 = 46;
const KEY_V: u16 = 47;
const KEY_B: u16 = 48;
const KEY_N: u16 = 49;
const KEY_M: u16 = 50;
const KEY_LEFTSHIFT: u16 = 42;
const KEY_COMMA: u16 = 51;
const KEY_DOT: u16 = 52;
const KEY_SLASH: u16 = 53;
const KEY_SPACE: u16 = 57;
const KEY_F1: u16 = 59;
const KEY_BACKSPACE: u16 = 14;
const KEY_TAB: u16 = 15;
const KEY_ENTER: u16 = 28;
const KEY_LEFTCTRL: u16 = 29;
const KEY_LEFT: u16 = 105;
const KEY_RIGHT: u16 = 106;
const KEY_UP: u16 = 103;
const KEY_DOWN: u16 = 108;
const KEY_HOME: u16 = 102;
const KEY_END: u16 = 107;
const KEY_PAGEUP: u16 = 104;
const KEY_PAGEDOWN: u16 = 109;
const KEY_SEMICOLON: u16 = 39;
const KEY_APOSTROPHE: u16 = 40;
const KEY_GRAVE: u16 = 41;
const KEY_BACKSLASH: u16 = 43;
const KEY_LEFTBRACE: u16 = 26;
const KEY_RIGHTBRACE: u16 = 27;
const KEY_MINUS: u16 = 12;
const KEY_EQUAL: u16 = 13;
const KEY_0: u16 = 11;

const UI_SET_EVBIT: libc::c_ulong = 0x4004_5564;
const UI_SET_KEYBIT: libc::c_ulong = 0x4004_5565;
const UI_DEV_SETUP: libc::c_ulong = 0x405c_5503;
const UI_DEV_CREATE: libc::c_ulong = 0x0000_5501;
const UI_DEV_DESTROY: libc::c_ulong = 0x0000_5502;

#[repr(C)]
struct UinputSetup {
    id_bustype: u16,
    id_vendor: u16,
    id_product: u16,
    id_version: u16,
    name: [u8; 80],
    ff_effects_max: u32,
}

pub struct Injector {
    fd: OwnedFd,
}

impl Injector {
    pub fn open() -> Result<Self> {
        let file = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open("/dev/uinput")
            .context("open /dev/uinput")?;
        let fd = unsafe { OwnedFd::from_raw_fd(file.into_raw_fd()) };

        unsafe {
            ioctl_int(fd.as_raw_fd(), UI_SET_EVBIT, EV_SYN as libc::c_int)?;
            ioctl_int(fd.as_raw_fd(), UI_SET_EVBIT, EV_KEY as libc::c_int)?;
            for code in 1..256u16 {
                let _ = ioctl_int(fd.as_raw_fd(), UI_SET_KEYBIT, code as libc::c_int);
            }
        }

        let mut setup = UinputSetup {
            id_bustype: 0x03,
            id_vendor: 0x0e05,
            id_product: 0x05a1,
            id_version: 1,
            name: [0; 80],
            ff_effects_max: 0,
        };
        let name = b"split-osk";
        setup.name[..name.len()].copy_from_slice(name);

        unsafe {
            let rc = libc::ioctl(fd.as_raw_fd(), UI_DEV_SETUP, &setup as *const _);
            if rc < 0 {
                anyhow::bail!("UI_DEV_SETUP: {}", std::io::Error::last_os_error());
            }
            let rc = libc::ioctl(fd.as_raw_fd(), UI_DEV_CREATE);
            if rc < 0 {
                anyhow::bail!("UI_DEV_CREATE: {}", std::io::Error::last_os_error());
            }
        }
        thread::sleep(Duration::from_millis(80));
        Ok(Self { fd })
    }

    pub fn key_chord(&self, codes: &[u16], press: bool) -> Result<()> {
        let value = if press { 1i32 } else { 0 };
        for &code in codes {
            self.emit(EV_KEY, code, value)?;
        }
        self.emit(EV_SYN, SYN_REPORT, 0)?;
        Ok(())
    }

    pub fn tap(&self, codes: &[u16]) -> Result<()> {
        self.key_chord(codes, true)?;
        thread::sleep(Duration::from_millis(12));
        self.key_chord(codes, false)?;
        Ok(())
    }

    pub fn type_ascii(&self, text: &str) -> Result<()> {
        for ch in text.chars() {
            self.type_char(ch)?;
        }
        Ok(())
    }

    pub fn type_char(&self, ch: char) -> Result<()> {
        if let Some((code, shift)) = map_ascii(ch) {
            if shift {
                self.tap(&[KEY_LEFTSHIFT, code])?;
            } else {
                self.tap(&[code])?;
            }
            return Ok(());
        }
        eprintln!("split-osk: no uinput mapping for {ch:?} (ponytail: clipboard paste)");
        Ok(())
    }

    pub fn backspace(&self) -> Result<()> {
        self.tap(&[KEY_BACKSPACE])
    }

    pub fn enter(&self) -> Result<()> {
        self.tap(&[KEY_ENTER])
    }

    pub fn left(&self) -> Result<()> {
        self.tap(&[KEY_LEFT])
    }

    pub fn right(&self) -> Result<()> {
        self.tap(&[KEY_RIGHT])
    }

    pub fn special(&self, id: &str) -> Result<()> {
        match id {
            "backspace" => self.backspace(),
            "enter" => self.enter(),
            "left" => self.left(),
            "right" => self.right(),
            "up" => self.tap(&[KEY_UP]),
            "down" => self.tap(&[KEY_DOWN]),
            "home" => self.tap(&[KEY_HOME]),
            "end" => self.tap(&[KEY_END]),
            "pgup" => self.tap(&[KEY_PAGEUP]),
            "pgdn" => self.tap(&[KEY_PAGEDOWN]),
            "tab" => self.tap(&[KEY_TAB]),
            "esc" => self.tap(&[KEY_ESC]),
            "space5" | "space4" | " " => self.tap(&[KEY_SPACE]),
            "copy" => self.tap(&[KEY_LEFTCTRL, key_letter('c')]),
            "paste" => self.tap(&[KEY_LEFTCTRL, key_letter('v')]),
            "cut" => self.tap(&[KEY_LEFTCTRL, key_letter('x')]),
            "undo" => self.tap(&[KEY_LEFTCTRL, key_letter('z')]),
            "select" => self.tap(&[KEY_LEFTCTRL, key_letter('a')]),
            id if id.starts_with('f') && id.len() == 2 => {
                let n = id.as_bytes()[1].wrapping_sub(b'1');
                if n < 6 {
                    self.tap(&[KEY_F1 + n as u16])
                } else {
                    Ok(())
                }
            }
            _ => Ok(()),
        }
    }

    fn emit(&self, ev_type: u16, code: u16, value: i32) -> Result<()> {
        let ev = libc::input_event {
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
                (&ev as *const libc::input_event) as *const u8,
                std::mem::size_of::<libc::input_event>(),
            )
        };
        let written = unsafe {
            libc::write(
                self.fd.as_raw_fd(),
                bytes.as_ptr() as *const libc::c_void,
                bytes.len(),
            )
        };
        if written < 0 {
            anyhow::bail!("uinput write: {}", std::io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Injector {
    fn drop(&mut self) {
        unsafe {
            let _ = libc::ioctl(self.fd.as_raw_fd(), UI_DEV_DESTROY);
        }
    }
}

use std::os::fd::FromRawFd;

unsafe fn ioctl_int(fd: i32, req: libc::c_ulong, arg: libc::c_int) -> Result<()> {
    // Edition 2024: unsafe ops inside `unsafe fn` still need an unsafe block.
    let rc = unsafe { libc::ioctl(fd, req, arg) };
    if rc < 0 {
        anyhow::bail!("ioctl: {}", std::io::Error::last_os_error());
    }
    Ok(())
}

const fn key_letter(c: char) -> u16 {
    match c {
        'a' => KEY_A,
        'b' => KEY_B,
        'c' => KEY_C,
        'd' => KEY_D,
        'e' => KEY_E,
        'f' => KEY_F,
        'g' => KEY_G,
        'h' => KEY_H,
        'i' => KEY_I,
        'j' => KEY_J,
        'k' => KEY_K,
        'l' => KEY_L,
        'm' => KEY_M,
        'n' => KEY_N,
        'o' => KEY_O,
        'p' => KEY_P,
        'q' => KEY_Q,
        'r' => KEY_R,
        's' => KEY_S,
        't' => KEY_T,
        'u' => KEY_U,
        'v' => KEY_V,
        'w' => KEY_W,
        'x' => KEY_X,
        'y' => KEY_Y,
        'z' => KEY_Z,
        _ => KEY_A,
    }
}

fn map_ascii(ch: char) -> Option<(u16, bool)> {
    match ch {
        'a'..='z' => Some((key_letter(ch), false)),
        'A'..='Z' => Some((key_letter(ch.to_ascii_lowercase()), true)),
        '1'..='9' => Some((KEY_1 + (ch as u8 - b'1') as u16, false)),
        '0' => Some((KEY_0, false)),
        '!' => Some((KEY_1, true)),
        '@' => Some((KEY_2, true)),
        '#' => Some((KEY_3, true)),
        '$' => Some((KEY_4, true)),
        '%' => Some((KEY_5, true)),
        '^' => Some((KEY_6, true)),
        '&' => Some((KEY_7, true)),
        '*' => Some((KEY_8, true)),
        '(' => Some((KEY_9, true)),
        ')' => Some((KEY_0, true)),
        '-' => Some((KEY_MINUS, false)),
        '_' => Some((KEY_MINUS, true)),
        '=' => Some((KEY_EQUAL, false)),
        '+' => Some((KEY_EQUAL, true)),
        '[' => Some((KEY_LEFTBRACE, false)),
        '{' => Some((KEY_LEFTBRACE, true)),
        ']' => Some((KEY_RIGHTBRACE, false)),
        '}' => Some((KEY_RIGHTBRACE, true)),
        ';' => Some((KEY_SEMICOLON, false)),
        ':' => Some((KEY_SEMICOLON, true)),
        '\'' => Some((KEY_APOSTROPHE, false)),
        '"' => Some((KEY_APOSTROPHE, true)),
        '`' => Some((KEY_GRAVE, false)),
        '~' => Some((KEY_GRAVE, true)),
        '\\' => Some((KEY_BACKSLASH, false)),
        '|' => Some((KEY_BACKSLASH, true)),
        ',' => Some((KEY_COMMA, false)),
        '<' => Some((KEY_COMMA, true)),
        '.' => Some((KEY_DOT, false)),
        '>' => Some((KEY_DOT, true)),
        '/' => Some((KEY_SLASH, false)),
        '?' => Some((KEY_SLASH, true)),
        ' ' => Some((KEY_SPACE, false)),
        '\n' => Some((KEY_ENTER, false)),
        '\t' => Some((KEY_TAB, false)),
        _ => None,
    }
}
