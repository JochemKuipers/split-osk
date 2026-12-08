//! Software raster of the split board (tiny-skia + fontdue).

use crate::layout::{KeySpec, Side};
use crate::theme::{Geom, Theme};
use anyhow::{Context, Result};
use fontdue::Font;
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

pub struct Fonts {
    pub ui: Font,
}

impl Fonts {
    pub fn load() -> Result<Self> {
        // Prefer *static* TTFs — fontdue + variable fonts = wrong metrics / missing glyphs.
        let candidates = [
            "/usr/share/fonts/adwaita-sans-fonts/AdwaitaSans-Regular.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/google-noto-vf/NotoSans[wght].ttf", // last resort
        ];
        for p in candidates {
            if let Ok(bytes) = std::fs::read(p) {
                if let Ok(font) = Font::from_bytes(bytes, fontdue::FontSettings::default()) {
                    eprintln!("split-osk: font {p}");
                    return Ok(Self { ui: font });
                }
            }
        }
        anyhow::bail!("no usable UI font (install adwaita-sans-fonts)")
    }
}

pub struct PodFrame {
    pub pixmap: Pixmap,
    pub cells: Vec<CellHit>,
}

#[derive(Debug, Clone)]
pub struct CellHit {
    pub id: String,
    pub side: Side,
    pub row: usize,
    pub col: usize,
    /// Coordinates relative to pod origin (or absolute if board-composited).
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Fullscreen ARGB board: both pods (+ optional echo / alts) in nested logical pixels.
pub struct BoardFrame {
    pub pixmap: Pixmap,
    pub cells: Vec<CellHit>,
    pub input_rects: Vec<(i32, i32, i32, i32)>, // x,y,w,h for wl_region
}

pub fn render_board(
    geom: &Geom,
    theme: &Theme,
    fonts: &Fonts,
    left_keys: &[Vec<KeySpec>],
    right_keys: &[Vec<KeySpec>],
    focus: Option<(Side, usize, usize)>,
    ghost: bool,
    show_badges: bool,
    echo: Option<&str>,
    alts: Option<(&[String], usize)>,
) -> Result<BoardFrame> {
    let sw = geom.screen_w;
    let sh = geom.screen_h;
    let mut pixmap = Pixmap::new(sw, sh).context("board pixmap")?;
    // Fully transparent — only pods / chrome draw pixels.
    pixmap.data_mut().fill(0);

    let lx = geom.left_x() as f32;
    let rx = geom.right_x() as f32;
    let py = geom.pod_y() as f32;

    let lf = focus.and_then(|(s, r, c)| (s == Side::Left).then_some((r, c)));
    let rf = focus.and_then(|(s, r, c)| (s == Side::Right).then_some((r, c)));

    let left = render_pod(geom, theme, fonts, left_keys, lf, None, ghost, show_badges)?;
    let right = render_pod(geom, theme, fonts, right_keys, rf, None, ghost, show_badges)?;

    blit_pixmap(&mut pixmap, &left.pixmap, lx as i32, py as i32);
    blit_pixmap(&mut pixmap, &right.pixmap, rx as i32, py as i32);

    let mut cells = Vec::new();
    for c in &left.cells {
        cells.push(CellHit {
            id: c.id.clone(),
            side: Side::Left,
            row: c.row,
            col: c.col,
            x: lx + c.x,
            y: py + c.y,
            w: c.w,
            h: c.h,
        });
    }
    for c in &right.cells {
        cells.push(CellHit {
            id: c.id.clone(),
            side: Side::Right,
            row: c.row,
            col: c.col,
            x: rx + c.x,
            y: py + c.y,
            w: c.w,
            h: c.h,
        });
    }

    let mut input_rects = if ghost {
        Vec::new()
    } else {
        vec![
            (
                lx as i32,
                py as i32,
                left.pixmap.width() as i32,
                left.pixmap.height() as i32,
            ),
            (
                rx as i32,
                py as i32,
                right.pixmap.width() as i32,
                right.pixmap.height() as i32,
            ),
        ]
    };

    if let Some((opts, fi)) = alts {
        let (apm, acells) = render_alternates(geom, theme, fonts, opts, fi)?;
        let ax = ((sw as f32 - apm.width() as f32) * 0.5).round();
        let ay = (py - apm.height() as f32 - 12.0 * geom.scale).max(0.0);
        blit_pixmap(&mut pixmap, &apm, ax as i32, ay as i32);
        for c in acells {
            cells.push(CellHit {
                id: c.id,
                side: Side::Left, // unused for alts
                row: 0,
                col: c.col,
                x: ax + c.x,
                y: ay + c.y,
                w: c.w,
                h: c.h,
            });
        }
        if !ghost {
            input_rects.push((
                ax as i32,
                ay as i32,
                apm.width() as i32,
                apm.height() as i32,
            ));
        }
    }

    if let Some(ch) = echo {
        let epm = render_echo(fonts, theme, ch, geom.scale)?;
        let ex = ((sw as f32 - epm.width() as f32) * 0.5).round();
        let ey = (py - epm.height() as f32 - 24.0 * geom.scale).max(0.0);
        blit_pixmap(&mut pixmap, &epm, ex as i32, ey as i32);
        // echo is visual-only (no input)
    }

    Ok(BoardFrame {
        pixmap,
        cells,
        input_rects,
    })
}

pub fn render_pod(
    geom: &Geom,
    theme: &Theme,
    fonts: &Fonts,
    keys: &[Vec<KeySpec>],
    focus: Option<(usize, usize)>,
    pressed: Option<&str>,
    ghost: bool,
    show_badges: bool,
) -> Result<PodFrame> {
    let w = geom.pod_w.ceil() as u32;
    let h = geom.pod_h.ceil() as u32;
    let mut pixmap = Pixmap::new(w, h).context("pixmap")?;
    if !ghost {
        fill_round_rect(
            &mut pixmap,
            0.0,
            0.0,
            geom.pod_w,
            geom.pod_h,
            geom.pod_radius,
            theme.plate,
        );
    }

    let mut cells = Vec::new();
    let mut y = geom.pad;
    for (ri, row) in keys.iter().enumerate() {
        let mut x = geom.pad;
        let mut col_slot = 0usize;
        for key in row {
            let span = key.span.max(1);
            let kw = geom.key_w * span as f32 + geom.gap * (span.saturating_sub(1) as f32);
            let kh = geom.key_h;
            cells.push(CellHit {
                id: key.id.clone(),
                side: Side::Left,
                row: ri,
                col: col_slot,
                x,
                y,
                w: kw,
                h: kh,
            });

            let is_focus = focus == Some((ri, col_slot));
            let is_pressed = pressed == Some(key.id.as_str());
            draw_key(
                &mut pixmap,
                fonts,
                theme,
                key,
                x,
                y,
                kw,
                kh,
                geom.key_radius,
                geom.scale,
                is_focus,
                is_pressed,
                ghost,
                show_badges,
            );

            x += kw + geom.gap;
            col_slot += span as usize;
        }
        y += geom.key_h + geom.gap;
    }

    Ok(PodFrame { pixmap, cells })
}

fn draw_key(
    pixmap: &mut Pixmap,
    fonts: &Fonts,
    theme: &Theme,
    key: &KeySpec,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    scale: f32,
    focus: bool,
    pressed: bool,
    ghost: bool,
    show_badges: bool,
) {
    if ghost {
        let mut stroke = Paint::default();
        stroke.set_color(Color::from_rgba8(255, 255, 255, 128));
        stroke.anti_alias = true;
        if let Some(path) = round_rect_path(x, y, w, h, radius) {
            pixmap.stroke_path(
                &path,
                &stroke,
                &Stroke {
                    width: 1.5,
                    ..Stroke::default()
                },
                Transform::identity(),
                None,
            );
        }
        return;
    }

    let fill = if pressed {
        theme.accent
    } else if key.is_fn {
        theme.with_opacity(theme.key_fn)
    } else {
        theme.with_opacity(theme.key)
    };
    fill_round_rect(pixmap, x, y, w, h, radius, fill);

    let mut edge = Paint::default();
    edge.set_color(if pressed { theme.accent } else { theme.edge });
    edge.anti_alias = true;
    if let Some(path) = round_rect_path(x, y, w, h, radius) {
        pixmap.stroke_path(
            &path,
            &edge,
            &Stroke {
                width: 1.0,
                ..Stroke::default()
            },
            Transform::identity(),
            None,
        );
    }

    if focus {
        let mut r1 = Paint::default();
        r1.set_color(theme.ring1);
        r1.anti_alias = true;
        let mut r2 = Paint::default();
        r2.set_color(theme.ring2);
        r2.anti_alias = true;
        if let Some(path) = round_rect_path(x - 3.0, y - 3.0, w + 6.0, h + 6.0, radius + 2.0) {
            pixmap.stroke_path(
                &path,
                &r1,
                &Stroke {
                    width: 3.0,
                    ..Default::default()
                },
                Transform::identity(),
                None,
            );
        }
        if let Some(path) = round_rect_path(x - 6.0, y - 6.0, w + 12.0, h + 12.0, radius + 3.0) {
            pixmap.stroke_path(
                &path,
                &r2,
                &Stroke {
                    width: 3.0,
                    ..Default::default()
                },
                Transform::identity(),
                None,
            );
        }
    }

    let ink = if pressed {
        Color::from_rgba8(255, 255, 255, 255)
    } else {
        theme.ink
    };
    let size = if key.is_fn && key.label.chars().count() > 2 {
        (h * 0.30).max(12.0)
    } else if key.is_fn {
        (h * 0.36).max(13.0)
    } else {
        (h * 0.44).max(16.0)
    };
    draw_text_centered(pixmap, fonts, &key.label, x, y, w, h, size, ink);

    if show_badges {
        if let Some(badge) = &key.badge {
            draw_badge(pixmap, fonts, badge, x, y, w, h, scale, theme.accent);
        }
    }
}

fn draw_badge(
    pixmap: &mut Pixmap,
    fonts: &Fonts,
    text: &str,
    key_x: f32,
    key_y: f32,
    key_w: f32,
    key_h: f32,
    scale: f32,
    accent: Color,
) {
    // Prototype badge was 12px; bump ~1.5× so hints stay readable on handheld.
    let size = (18.0 * scale).max(16.0);
    let (tw, th) = measure_ink(fonts, text, size);
    let pad_x = (8.0 * scale).max(7.0);
    let pad_y = (4.5 * scale).max(4.0);
    let bw = tw + pad_x * 2.0;
    let bh = th + pad_y * 2.0;
    let inset = (3.0 * scale).max(3.0);
    let bx = key_x + key_w - bw - inset;
    let by = key_y + inset;
    let _ = key_h;
    fill_round_rect(pixmap, bx, by, bw, bh, (9.0 * scale).max(7.0), accent);
    draw_text_centered(
        pixmap,
        fonts,
        text,
        bx,
        by,
        bw,
        bh,
        size,
        Color::from_rgba8(255, 255, 255, 255),
    );
}

pub fn render_echo(fonts: &Fonts, theme: &Theme, ch: &str, scale: f32) -> Result<Pixmap> {
    let w = (90.0 * scale) as u32;
    let h = (100.0 * scale) as u32;
    let mut pixmap = Pixmap::new(w, h).context("echo pixmap")?;
    fill_round_rect(
        &mut pixmap,
        0.0,
        0.0,
        w as f32,
        h as f32,
        16.0 * scale,
        theme.accent,
    );
    draw_text_centered(
        &mut pixmap,
        fonts,
        ch,
        0.0,
        0.0,
        w as f32,
        h as f32,
        52.0 * scale,
        Color::from_rgba8(255, 255, 255, 255),
    );
    Ok(pixmap)
}

pub fn render_alternates(
    geom: &Geom,
    theme: &Theme,
    fonts: &Fonts,
    alts: &[String],
    focus: usize,
) -> Result<(Pixmap, Vec<CellHit>)> {
    let n = alts.len().max(1);
    let pad = geom.pad;
    let gap = geom.gap;
    let kw = geom.key_w;
    let kh = geom.key_h;
    let w = (pad * 2.0 + n as f32 * kw + (n.saturating_sub(1) as f32) * gap).ceil() as u32;
    let h = (pad * 2.0 + kh).ceil() as u32;
    let mut pixmap = Pixmap::new(w, h).context("alts pixmap")?;
    fill_round_rect(&mut pixmap, 0.0, 0.0, w as f32, h as f32, 16.0, theme.plate);
    let mut cells = Vec::new();
    let mut x = pad;
    for (i, a) in alts.iter().enumerate() {
        let key = KeySpec {
            id: a.clone(),
            label: a.clone(),
            badge: None,
            span: 1,
            is_fn: false,
        };
        draw_key(
            &mut pixmap,
            fonts,
            theme,
            &key,
            x,
            pad,
            kw,
            kh,
            geom.key_radius,
            geom.scale,
            i == focus,
            false,
            false,
            false,
        );
        cells.push(CellHit {
            id: a.clone(),
            side: Side::Left,
            row: 0,
            col: i,
            x,
            y: pad,
            w: kw,
            h: kh,
        });
        x += kw + gap;
    }
    Ok((pixmap, cells))
}

/// fontdue `Metrics.ymin` is the **bottom** of the bitmap in PositiveYUp font
/// space. Pixmaps are PositiveYDown — top of the bitmap relative to baseline is
/// `-(ymin + height)`. Using ymin raw makes multi-letter labels (hide/shift/…)
/// jump vertically per glyph.
#[inline]
fn glyph_y_down(ymin: i32, height: usize) -> (f32, f32) {
    let top = -(ymin as f32 + height as f32);
    let bot = -(ymin as f32);
    (top, bot)
}

fn draw_text_centered(
    pixmap: &mut Pixmap,
    fonts: &Fonts,
    text: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    size: f32,
    color: Color,
) {
    if text.is_empty() {
        return;
    }
    let mut glyphs = Vec::new();
    let mut pen = 0.0f32;
    let mut ink_left = f32::MAX;
    let mut ink_right = f32::MIN;
    let mut ink_top = f32::MAX;
    let mut ink_bot = f32::MIN;
    for ch in text.chars() {
        let (m, bitmap) = fonts.ui.rasterize(ch, size);
        if m.width > 0 && m.height > 0 {
            let left = pen + m.xmin as f32;
            let right = left + m.width as f32;
            let (top, bot) = glyph_y_down(m.ymin, m.height);
            ink_left = ink_left.min(left);
            ink_right = ink_right.max(right);
            ink_top = ink_top.min(top);
            ink_bot = ink_bot.max(bot);
        }
        glyphs.push((m, bitmap, pen));
        pen += m.advance_width;
    }
    if ink_left == f32::MAX {
        return;
    }
    let ink_w = (ink_right - ink_left).max(1.0);
    let ink_h = (ink_bot - ink_top).max(1.0);
    // Place baseline so the ink box is centered in (x,y,w,h).
    let origin_x = x + (w - ink_w) * 0.5 - ink_left;
    let baseline = y + (h - ink_h) * 0.5 - ink_top;
    for (m, bitmap, adv) in glyphs {
        if m.width == 0 || m.height == 0 {
            continue;
        }
        let (top, _) = glyph_y_down(m.ymin, m.height);
        blit_glyph(
            pixmap,
            &bitmap,
            m.width,
            m.height,
            origin_x + adv + m.xmin as f32,
            baseline + top,
            color,
        );
    }
}

fn measure_ink(fonts: &Fonts, text: &str, size: f32) -> (f32, f32) {
    let mut pen = 0.0f32;
    let mut ink_left = f32::MAX;
    let mut ink_right = f32::MIN;
    let mut ink_top = f32::MAX;
    let mut ink_bot = f32::MIN;
    for ch in text.chars() {
        let m = fonts.ui.metrics(ch, size);
        if m.width > 0 && m.height > 0 {
            let left = pen + m.xmin as f32;
            let right = left + m.width as f32;
            let (top, bot) = glyph_y_down(m.ymin, m.height);
            ink_left = ink_left.min(left);
            ink_right = ink_right.max(right);
            ink_top = ink_top.min(top);
            ink_bot = ink_bot.max(bot);
        }
        pen += m.advance_width;
    }
    if ink_left == f32::MAX {
        return (pen.max(size * 0.5), size);
    }
    (
        (ink_right - ink_left).max(1.0),
        (ink_bot - ink_top).max(size * 0.5),
    )
}

fn blit_pixmap(dst: &mut Pixmap, src: &Pixmap, dx: i32, dy: i32) {
    let sw = src.width() as i32;
    let sh = src.height() as i32;
    let dw = dst.width() as i32;
    let dh = dst.height() as i32;
    let src_w = src.width();
    let dst_w = dst.width();
    let src_data = src.data();
    let dst_data = dst.data_mut();
    for row in 0..sh {
        let dyrow = dy + row;
        if dyrow < 0 || dyrow >= dh {
            continue;
        }
        for col in 0..sw {
            let dxcol = dx + col;
            if dxcol < 0 || dxcol >= dw {
                continue;
            }
            let si = ((row as u32 * src_w + col as u32) * 4) as usize;
            let di = ((dyrow as u32 * dst_w + dxcol as u32) * 4) as usize;
            let sa = src_data[si + 3] as f32 / 255.0;
            if sa <= 0.0 {
                continue;
            }
            let inv = 1.0 - sa;
            dst_data[di] = (src_data[si] as f32 * sa + dst_data[di] as f32 * inv) as u8;
            dst_data[di + 1] = (src_data[si + 1] as f32 * sa + dst_data[di + 1] as f32 * inv) as u8;
            dst_data[di + 2] = (src_data[si + 2] as f32 * sa + dst_data[di + 2] as f32 * inv) as u8;
            dst_data[di + 3] = ((sa + (dst_data[di + 3] as f32 / 255.0) * inv) * 255.0) as u8;
        }
    }
}

fn blit_glyph(
    pixmap: &mut Pixmap,
    bitmap: &[u8],
    gw: usize,
    gh: usize,
    x: f32,
    y: f32,
    color: Color,
) {
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let stride = pixmap.width();
    let data = pixmap.data_mut();
    for row in 0..gh {
        for col in 0..gw {
            let cover = bitmap[row * gw + col] as f32 / 255.0;
            if cover <= 0.0 {
                continue;
            }
            let px = x.round() as i32 + col as i32;
            let py = y.round() as i32 + row as i32;
            if px < 0 || py < 0 || px >= pw || py >= ph {
                continue;
            }
            let i = ((py as u32 * stride + px as u32) * 4) as usize;
            let a = (color.alpha() * cover).clamp(0.0, 1.0);
            let inv = 1.0 - a;
            data[i] = ((color.red() * a + (data[i] as f32 / 255.0) * inv) * 255.0) as u8;
            data[i + 1] = ((color.green() * a + (data[i + 1] as f32 / 255.0) * inv) * 255.0) as u8;
            data[i + 2] = ((color.blue() * a + (data[i + 2] as f32 / 255.0) * inv) * 255.0) as u8;
            data[i + 3] = ((a + (data[i + 3] as f32 / 255.0) * inv) * 255.0) as u8;
        }
    }
}

fn fill_round_rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, radius: f32, color: Color) {
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    if let Some(path) = round_rect_path(x, y, w, h, radius) {
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    } else if let Some(rect) = Rect::from_xywh(x, y, w, h) {
        pixmap.fill_rect(rect, &paint, Transform::identity(), None);
    }
}

fn round_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w * 0.5).min(h * 0.5);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    pb.finish()
}

pub fn hit_test(cells: &[CellHit], x: f32, y: f32) -> Option<&CellHit> {
    cells
        .iter()
        .find(|c| x >= c.x && y >= c.y && x < c.x + c.w && y < c.y + c.h)
}
