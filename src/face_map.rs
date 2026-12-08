//! Pad face / trigger map from optional `device.json`.

use crate::pad::PadAction;
use evdev::{AbsoluteAxisCode, KeyCode};
use serde::Deserialize;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Default Xbox-style layout (BTN_SOUTH=A, BTN_EAST=B, …).
fn xbox_face() -> HashMap<String, String> {
    HashMap::from([
        ("BTN_SOUTH".into(), "a".into()),
        ("BTN_EAST".into(), "b".into()),
        ("BTN_NORTH".into(), "x".into()),
        ("BTN_WEST".into(), "y".into()),
    ])
}

/// Default analog triggers (Xbox-style).
fn xbox_triggers() -> HashMap<String, String> {
    HashMap::from([
        ("ABS_Z".into(), "lt".into()),
        ("ABS_RZ".into(), "rt".into()),
    ])
}

#[derive(Debug, Clone)]
pub struct FaceMap {
    /// Keys like `BTN_SOUTH` → `a`|`b`|`x`|`y`
    map: HashMap<String, String>,
    /// Axes like `ABS_Z` → `lt`|`rt`
    triggers: HashMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct DeviceFile {
    gamepad: Option<GamepadSection>,
}

#[derive(Debug, Deserialize)]
struct GamepadSection {
    /// Evdev face codes → logical face (`a`/`b`/`x`/`y`).
    evdev_face: Option<HashMap<String, String>>,
    /// Analog trigger axes → `lt`/`rt`.
    evdev_triggers: Option<HashMap<String, String>>,
}

impl FaceMap {
    pub fn xbox_default() -> Self {
        Self {
            map: xbox_face(),
            triggers: xbox_triggers(),
        }
    }

    /// Load from `SPLIT_OSK_DEVICE_JSON`, then `/etc/split-osk/device.json`.
    pub fn load() -> Self {
        for p in candidate_paths() {
            if let Ok(m) = Self::from_path(&p) {
                eprintln!("split-osk: face map from {}", p.display());
                return m;
            }
        }
        eprintln!("split-osk: face map xbox-default (no device.json)");
        Self::xbox_default()
    }

    pub fn from_path(path: &Path) -> anyhow::Result<Self> {
        let raw = fs::read_to_string(path)?;
        let file: DeviceFile = serde_json::from_str(&raw)?;
        let mut map = xbox_face();
        let mut triggers = xbox_triggers();
        if let Some(gp) = file.gamepad {
            if let Some(face) = gp.evdev_face {
                for (k, v) in face {
                    map.insert(k.to_ascii_uppercase(), v.to_ascii_lowercase());
                }
            }
            if let Some(tr) = gp.evdev_triggers {
                triggers.clear();
                for (k, v) in tr {
                    triggers.insert(k.to_ascii_uppercase(), v.to_ascii_lowercase());
                }
            }
        }
        Ok(Self { map, triggers })
    }

    pub fn action_for(&self, key: KeyCode) -> Option<PadAction> {
        let name = keycode_name(key)?;
        let logical = self.map.get(name)?;
        match logical.as_str() {
            "a" => Some(PadAction::A),
            "b" => Some(PadAction::B),
            "x" => Some(PadAction::X),
            "y" => Some(PadAction::Y),
            _ => None,
        }
    }

    pub fn trigger_for(&self, axis: AbsoluteAxisCode) -> Option<PadAction> {
        let name = abs_name(axis)?;
        let logical = self.triggers.get(name)?;
        match logical.as_str() {
            "lt" => Some(PadAction::Lt),
            "rt" => Some(PadAction::Rt),
            _ => None,
        }
    }
}

pub fn candidate_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(p) = std::env::var("SPLIT_OSK_DEVICE_JSON") {
        out.push(PathBuf::from(p));
    }
    out.push(PathBuf::from("/etc/split-osk/device.json"));
    if let Ok(id) = std::env::var("SPLIT_OSK_DEVICE") {
        out.push(PathBuf::from(format!(
            "/usr/share/split-osk/devices/{id}/device.json"
        )));
    }
    out
}

fn keycode_name(key: KeyCode) -> Option<&'static str> {
    Some(match key {
        KeyCode::BTN_SOUTH => "BTN_SOUTH",
        KeyCode::BTN_EAST => "BTN_EAST",
        KeyCode::BTN_NORTH => "BTN_NORTH",
        KeyCode::BTN_WEST => "BTN_WEST",
        _ => return None,
    })
}

fn abs_name(axis: AbsoluteAxisCode) -> Option<&'static str> {
    Some(match axis {
        AbsoluteAxisCode::ABS_Z => "ABS_Z",
        AbsoluteAxisCode::ABS_RZ => "ABS_RZ",
        AbsoluteAxisCode::ABS_GAS => "ABS_GAS",
        AbsoluteAxisCode::ABS_BRAKE => "ABS_BRAKE",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    #[test]
    fn nintendo_face_from_json() {
        let mut f = NamedTempFile::new().unwrap();
        write!(
            f,
            r#"{{
              "id": "example",
              "gamepad": {{
                "evdev_face": {{
                  "BTN_EAST": "a",
                  "BTN_SOUTH": "b",
                  "BTN_NORTH": "x",
                  "BTN_WEST": "y"
                }},
                "evdev_triggers": {{
                  "ABS_Z": "lt",
                  "ABS_RZ": "rt"
                }}
              }}
            }}"#
        )
        .unwrap();
        let map = FaceMap::from_path(f.path()).unwrap();
        assert_eq!(map.action_for(KeyCode::BTN_EAST), Some(PadAction::A));
        assert_eq!(map.action_for(KeyCode::BTN_SOUTH), Some(PadAction::B));
        assert_eq!(
            map.trigger_for(AbsoluteAxisCode::ABS_Z),
            Some(PadAction::Lt)
        );
        assert_eq!(
            map.trigger_for(AbsoluteAxisCode::ABS_RZ),
            Some(PadAction::Rt)
        );
    }
}
