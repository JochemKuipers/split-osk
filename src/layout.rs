//! JSON keyboard layouts (QWERTY first; same 6×4 grid for AZERTY/QWERTZ later).

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerId {
    Letters,
    LettersShift,
    Symbols,
    Symbols2,
    Nav,
}

impl LayerId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Letters => "letters",
            Self::LettersShift => "letters_shift",
            Self::Symbols => "symbols",
            Self::Symbols2 => "symbols2",
            Self::Nav => "nav",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct LayoutFile {
    pub id: String,
    pub name: String,
    pub layers: HashMap<String, LayerPods>,
    #[serde(default)]
    pub alternates: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub labels: HashMap<String, String>,
    #[serde(default)]
    pub badges: HashMap<String, String>,
}

impl LayoutFile {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct LayerPods {
    pub left: Vec<Vec<String>>,
    pub right: Vec<Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct KeySpec {
    pub id: String,
    pub label: String,
    pub badge: Option<String>,
    pub span: u32,
    pub is_fn: bool,
}

#[derive(Debug, Clone)]
pub struct Layout {
    pub file: LayoutFile,
    path: PathBuf,
}

impl Layout {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let raw = std::fs::read_to_string(&path)
            .with_context(|| format!("read layout {}", path.display()))?;
        let file: LayoutFile = serde_json::from_str(&raw).context("parse layout JSON")?;
        Ok(Self { file, path })
    }

    pub fn load_default(search: &[PathBuf]) -> Result<Self> {
        for dir in search {
            let p = dir.join("qwerty.json");
            if p.is_file() {
                return Self::load(p);
            }
        }
        bail!("qwerty.json not found in {:?}", search);
    }

    pub fn keys_for(&self, layer: LayerId, side: Side) -> Result<Vec<Vec<KeySpec>>> {
        let name = layer.as_str();
        let pods = self
            .file
            .layers
            .get(name)
            .with_context(|| format!("missing layer {name}"))?;
        let rows = match side {
            Side::Left => &pods.left,
            Side::Right => &pods.right,
        };
        Ok(rows
            .iter()
            .map(|row| row.iter().map(|id| self.spec(id)).collect())
            .collect())
    }

    fn spec(&self, id: &str) -> KeySpec {
        let span = match id {
            "space5" => 5,
            "space4" => 4,
            _ => 1,
        };
        let is_fn = matches!(
            id,
            "hide"
                | "l1"
                | "l2"
                | "l3"
                | "shift"
                | "fn"
                | "en"
                | "backspace"
                | "enter"
                | "left"
                | "right"
                | "settings"
                | "home"
                | "end"
                | "pgup"
                | "pgdn"
                | "tab"
                | "esc"
                | "up"
                | "down"
                | "copy"
                | "paste"
                | "cut"
                | "select"
                | "undo"
                | "opacity-"
                | "opacity+"
                | "theme"
                | "ghost"
                | "peek"
                | "layout"
                | "accent"
                | "dpi"
                | "debug"
                | "about"
                | "f1"
                | "f2"
                | "f3"
                | "f4"
                | "f5"
                | "f6"
                | "space5"
                | "space4"
        );
        let label = self.file.labels.get(id).cloned().unwrap_or_else(|| {
            if id.starts_with("space") {
                String::new()
            } else {
                id.to_string()
            }
        });
        let badge = self.file.badges.get(id).cloned();
        KeySpec {
            id: id.to_string(),
            label,
            badge,
            span,
            is_fn,
        }
    }

    pub fn alternates_for(&self, id: &str) -> Vec<String> {
        self.file.alternates.get(id).cloned().unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// Flattened cell index (row-major, accounting for spans) within one pod.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Focus {
    pub side: Side,
    pub row: usize,
    pub col: usize,
}

impl Focus {
    pub fn default_left() -> Self {
        Self {
            side: Side::Left,
            row: 1,
            col: 5, // 'g' in prototype
        }
    }
}
