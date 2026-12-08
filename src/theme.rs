//! Visual tokens — prototype geometry + NeoStation accent (not Anta).

use tiny_skia::Color;

#[derive(Debug, Clone)]
pub struct Theme {
    pub dark: bool,
    /// 0.0–1.0 overall opacity multiplier for keycaps (~0.8 prototype).
    pub key_opacity: f32,
    pub accent: Color,
    pub plate: Color,
    pub key: Color,
    pub key_fn: Color,
    pub edge: Color,
    pub ink: Color,
    pub ring1: Color,
    pub ring2: Color,
}

impl Theme {
    pub fn dark_default() -> Self {
        Self {
            dark: true,
            key_opacity: 0.80,
            accent: Color::from_rgba8(0x25, 0x63, 0xeb, 0xff), // maps to NeoStation primary
            plate: Color::from_rgba8(20, 22, 28, 89),          // ~0.35
            key: Color::from_rgba8(26, 29, 37, 204),           // ~0.8
            key_fn: Color::from_rgba8(48, 53, 66, 209),
            edge: Color::from_rgba8(255, 255, 255, 51),
            ink: Color::from_rgba8(255, 255, 255, 255),
            ring1: Color::from_rgba8(255, 255, 255, 255),
            ring2: Color::from_rgba8(11, 13, 18, 255),
        }
    }

    pub fn light_default() -> Self {
        // Matches split-osk-prototype.html touch/light tokens.
        Self {
            dark: false,
            key_opacity: 0.80,
            accent: Color::from_rgba8(0x25, 0x63, 0xeb, 0xff),
            plate: Color::from_rgba8(228, 232, 239, 102), // ~0.4
            key: Color::from_rgba8(255, 255, 255, 204),   // ~0.8
            key_fn: Color::from_rgba8(214, 220, 230, 217),
            edge: Color::from_rgba8(0, 0, 0, 46),
            ink: Color::from_rgba8(20, 23, 29, 255),
            ring1: Color::from_rgba8(255, 255, 255, 255),
            ring2: Color::from_rgba8(11, 13, 18, 255),
        }
    }

    pub fn toggle(&mut self) {
        *self = if self.dark {
            Self::light_default()
        } else {
            Self::dark_default()
        };
    }

    pub fn with_opacity(&self, base: Color) -> Color {
        let a = (base.alpha() * 255.0 * self.key_opacity).clamp(0.0, 255.0) as u8;
        Color::from_rgba8(
            (base.red() * 255.0) as u8,
            (base.green() * 255.0) as u8,
            (base.blue() * 255.0) as u8,
            a,
        )
    }
}

/// Prototype reference: 1280×800 @ ~8.48 px/mm. Scale to device pixels.
#[derive(Debug, Clone, Copy)]
pub struct Geom {
    pub screen_w: u32,
    pub screen_h: u32,
    pub scale: f32,
    pub margin: f32,
    pub pod_w: f32,
    pub pod_h: f32,
    pub key_w: f32,
    pub key_h: f32,
    pub gap: f32,
    pub key_radius: f32,
    pub pod_radius: f32,
    pub pad: f32,
}

impl Geom {
    pub fn for_screen(screen_w: u32, screen_h: u32) -> Self {
        // Prototype 1280×800 — scale by the tighter axis so both pods fit.
        let scale = (screen_w as f32 / 1280.0).min(screen_h as f32 / 800.0);
        Self {
            screen_w,
            screen_h,
            scale,
            margin: 17.0 * scale,
            pod_w: 494.0 * scale,
            pod_h: 304.0 * scale,
            key_w: 73.0 * scale,
            key_h: 64.0 * scale,
            gap: 8.0 * scale,
            key_radius: 12.0 * scale,
            pod_radius: 22.0 * scale,
            pad: 8.0 * scale,
        }
    }

    pub fn pod_y(&self) -> i32 {
        (self.screen_h as f32 - self.pod_h).round() as i32
    }

    pub fn left_x(&self) -> i32 {
        self.margin.round() as i32
    }

    pub fn right_x(&self) -> i32 {
        (self.screen_w as f32 - self.margin - self.pod_w).round() as i32
    }
}
