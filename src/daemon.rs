//! Main OSK state machine: layers, pad, touch, inject, overlay.

use crate::inject::Injector;
use crate::ipc::{Command, IpcServer, reply};
use crate::layout::{Focus, LayerId, Layout, Side};
use crate::overlay::{Overlay, OverlayEvent};
use crate::pad::{Pad, PadAction};
use crate::render::{self, CellHit, Fonts};
use crate::theme::{Geom, Theme};
use crate::touch::{Touch, TouchAction};
use anyhow::{Context, Result};
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub struct DaemonConfig {
    pub socket: PathBuf,
    pub layout_dirs: Vec<PathBuf>,
    /// Wayland display name under $XDG_RUNTIME_DIR (default: gamescope-0).
    pub wayland_display: Option<String>,
    pub spike: bool,
}

pub struct Daemon {
    cfg: DaemonConfig,
    layout: Layout,
    theme: Theme,
    fonts: Fonts,
    overlay: Overlay,
    geom: Geom,
    inject: Option<Injector>,
    pad: Option<Pad>,
    touch: Option<Touch>,
    ipc: IpcServer,
    visible: bool,
    layer: LayerId,
    shift_oneshot: bool,
    caps: bool,
    focus: Focus,
    ghost: bool,
    peek: bool,
    /// Absolute screen hit cells from last redraw.
    board_cells: Vec<CellHit>,
    hold_started: Option<Instant>,
    hold_id: Option<String>,
    alts: Option<AltState>,
    echo_until: Option<Instant>,
    echo_ch: Option<String>,
    gamepad_badges: bool,
    /// Ignore A until the open-OSK press is released (else it types the focused key).
    skip_open_a: bool,
    /// Why the board last closed — Flutter polls this to run onDone on Enter.
    close_reason: Option<&'static str>,
}

struct AltState {
    options: Vec<String>,
    focus: usize,
}

impl Daemon {
    pub fn new(cfg: DaemonConfig) -> Result<Self> {
        let layout = Layout::load_default(&cfg.layout_dirs)?;
        let fonts = Fonts::load().context("load fonts")?;
        let wl = cfg
            .wayland_display
            .clone()
            .or_else(|| std::env::var("WAYLAND_DISPLAY").ok())
            .or_else(|| Some("gamescope-0".into()));
        let overlay = Overlay::connect(wl.as_deref())?;
        let geom = Geom::for_screen(overlay.screen_w(), overlay.screen_h());
        let inject = Injector::open().ok();
        if inject.is_none() {
            eprintln!("split-osk: uinput unavailable — relying on gamescope_input_method");
        }
        eprintln!(
            "split-osk: layout {} ({}) from {}",
            layout.file.id(),
            layout.file.name(),
            layout.path().display()
        );
        eprintln!("split-osk: Wayland layer-shell backend (IME deferred until show)");
        let ipc = IpcServer::bind(&cfg.socket)?;
        let pad = match Pad::open_odin() {
            Ok(p) => {
                eprintln!("split-osk: pad {}", p.path().display());
                Some(p)
            }
            Err(e) => {
                eprintln!("split-osk: pad unavailable: {e:#}");
                None
            }
        };
        let touch = match Touch::open(geom.screen_w, geom.screen_h) {
            Ok(t) => {
                eprintln!("split-osk: touch ready {}", t.path().display());
                Some(t)
            }
            Err(e) => {
                eprintln!("split-osk: touch unavailable: {e:#}");
                None
            }
        };
        Ok(Self {
            cfg,
            layout,
            theme: Theme::dark_default(),
            fonts,
            overlay,
            geom,
            inject,
            pad,
            touch,
            ipc,
            visible: false,
            layer: LayerId::Letters,
            shift_oneshot: false,
            caps: false,
            focus: Focus::default_left(),
            ghost: false,
            peek: false,
            board_cells: Vec::new(),
            hold_started: None,
            hold_id: None,
            alts: None,
            echo_until: None,
            echo_ch: None,
            gamepad_badges: true,
            skip_open_a: false,
            close_reason: None,
        })
    }

    pub fn run(&mut self) -> Result<()> {
        eprintln!(
            "split-osk: listening on {} ({}×{}, scale={:.2})",
            self.ipc.path().display(),
            self.geom.screen_w,
            self.geom.screen_h,
            self.geom.scale
        );
        if self.cfg.spike {
            self.show()?;
            eprintln!("split-osk: spike mode — press A to type hello, B to hide");
        }
        loop {
            self.pump_ipc()?;
            if self.visible {
                self.pump_pad()?;
                self.pump_touch()?;
                self.pump_overlay()?;
                self.tick_hold()?;
                self.tick_echo()?;
            }
            std::thread::sleep(Duration::from_millis(8));
        }
    }

    fn pump_ipc(&mut self) -> Result<()> {
        while let Some((mut stream, cmd)) = self.ipc.try_accept()? {
            let resp = match cmd {
                Command::Ping => "pong".into(),
                Command::Status => {
                    format!(
                        "visible={} layer={} opacity={:.2} theme={} layout={} close={}",
                        self.visible,
                        self.layer.as_str(),
                        self.theme.key_opacity,
                        if self.theme.dark { "dark" } else { "light" },
                        self.layout.file.id(),
                        self.close_reason.unwrap_or("-"),
                    )
                }
                Command::Show(theme) => {
                    if let Some(t) = theme {
                        self.apply_theme(&t);
                    }
                    self.show()?;
                    "ok show".into()
                }
                Command::Hide => {
                    self.hide()?;
                    "ok hide".into()
                }
                Command::Toggle => {
                    if self.visible {
                        self.hide()?;
                        "ok hide".into()
                    } else {
                        self.show()?;
                        "ok show".into()
                    }
                }
                Command::SetOpacity(v) => {
                    self.theme.key_opacity = v.clamp(0.2, 1.0);
                    if self.visible {
                        self.redraw()?;
                    }
                    format!("ok opacity={:.2}", self.theme.key_opacity)
                }
                Command::SetTheme(t) => {
                    self.apply_theme(&t);
                    if self.visible {
                        self.redraw()?;
                    }
                    "ok theme".into()
                }
                Command::SpikeHello => {
                    self.type_text("hello")?;
                    "ok hello".into()
                }
                Command::Quit => {
                    reply(&mut stream, "ok bye");
                    self.hide()?;
                    std::process::exit(0);
                }
                Command::Unknown(s) => format!("err unknown:{s}"),
            };
            reply(&mut stream, &resp);
        }
        Ok(())
    }

    fn pump_pad(&mut self) -> Result<()> {
        let Some(pad) = self.pad.as_mut() else {
            return Ok(());
        };
        let suppress_a = self.skip_open_a;
        let actions = pad.poll()?;
        // Drop suppress once the open-OSK A is up (tracked across drain/poll).
        if self.skip_open_a && !pad.a_down() {
            self.skip_open_a = false;
        }
        for a in actions {
            if suppress_a && a == PadAction::A {
                continue;
            }
            self.on_pad(a)?;
        }
        Ok(())
    }

    fn pump_touch(&mut self) -> Result<()> {
        let actions = {
            let Some(touch) = self.touch.as_mut() else {
                return Ok(());
            };
            touch.poll(&self.board_cells, &self.geom)?
        };
        for a in actions {
            match a {
                TouchAction::Down { x, y } => self.on_pointer(x, y, true)?,
                TouchAction::Up { x, y } => self.on_pointer(x, y, false)?,
            }
        }
        Ok(())
    }

    fn on_pad(&mut self, a: PadAction) -> Result<()> {
        if self.alts.is_some() {
            return self.on_pad_alts(a);
        }
        match a {
            PadAction::DpadUp => self.move_focus(-1, 0)?,
            PadAction::DpadDown => self.move_focus(1, 0)?,
            PadAction::DpadLeft => self.move_focus(0, -1)?,
            PadAction::DpadRight => self.move_focus(0, 1)?,
            PadAction::A => {
                if self.cfg.spike {
                    self.type_text("hello")?;
                    self.flash_echo("h")?;
                } else {
                    self.activate_focused()?;
                }
            }
            PadAction::B => self.hide()?,
            PadAction::X => self.do_backspace()?,
            PadAction::Y => {
                self.type_text(" ")?;
                self.flash_echo("␣")?;
            }
            PadAction::Lb => self.do_action_move(-1)?,
            PadAction::Rb => self.do_action_move(1)?,
            PadAction::Lt => {
                self.toggle_shift();
                self.redraw()?;
            }
            PadAction::Rt => {
                self.cycle_layer();
                self.redraw()?;
            }
            PadAction::Start => {
                self.close_reason = Some("enter");
                self.do_enter()?;
                self.hide()?;
            }
            PadAction::Select => self.hide()?,
            PadAction::View => {
                self.ghost = !self.ghost;
                self.redraw()?;
            }
        }
        Ok(())
    }

    fn on_pad_alts(&mut self, a: PadAction) -> Result<()> {
        let Some(alts) = self.alts.as_mut() else {
            return Ok(());
        };
        match a {
            PadAction::DpadLeft => {
                if alts.focus > 0 {
                    alts.focus -= 1;
                }
                self.redraw()?;
            }
            PadAction::DpadRight => {
                if alts.focus + 1 < alts.options.len() {
                    alts.focus += 1;
                }
                self.redraw()?;
            }
            PadAction::A | PadAction::Y => {
                let ch = alts.options[alts.focus].clone();
                self.alts = None;
                self.overlay.hide_alts()?;
                self.commit_text(&ch)?;
                self.redraw()?;
            }
            PadAction::B | PadAction::X => {
                self.alts = None;
                self.overlay.hide_alts()?;
                self.redraw()?;
            }
            _ => {}
        }
        Ok(())
    }

    fn pump_overlay(&mut self) -> Result<()> {
        for ev in self.overlay.poll()? {
            match ev {
                OverlayEvent::Button { x, y, pressed } => self.on_pointer(x, y, pressed)?,
                OverlayEvent::Motion => {}
            }
        }
        Ok(())
    }

    fn on_pointer(&mut self, x: f32, y: f32, pressed: bool) -> Result<()> {
        let Some(cell) = render::hit_test(&self.board_cells, x, y) else {
            return Ok(());
        };
        let id = cell.id.clone();
        let side = cell.side;
        let row = cell.row;
        let col = cell.col;
        if pressed {
            self.gamepad_badges = false;
            if let Some(alts) = self.alts.as_ref()
                && alts.options.iter().any(|o| o == &id)
            {
                self.alts = None;
                self.commit_text(&id)?;
                return self.redraw();
            }
            self.focus = Focus { side, row, col };
            self.hold_started = Some(Instant::now());
            self.hold_id = Some(id.clone());
            self.activate_id(&id)?;
        } else {
            self.hold_started = None;
            self.hold_id = None;
        }
        Ok(())
    }

    fn tick_hold(&mut self) -> Result<()> {
        let Some(start) = self.hold_started else {
            return Ok(());
        };
        if start.elapsed() < Duration::from_millis(450) {
            return Ok(());
        }
        let Some(id) = self.hold_id.clone() else {
            return Ok(());
        };
        let alts = self.layout.alternates_for(&id);
        if alts.is_empty() {
            return Ok(());
        }
        self.hold_started = None;
        self.alts = Some(AltState {
            options: alts,
            focus: 0,
        });
        self.redraw()?;
        Ok(())
    }

    fn tick_echo(&mut self) -> Result<()> {
        if let Some(until) = self.echo_until {
            if Instant::now() >= until {
                self.echo_until = None;
                self.echo_ch = None;
                self.redraw()?;
            }
        }
        Ok(())
    }

    fn apply_theme(&mut self, t: &str) {
        let opacity = self.theme.key_opacity;
        match t {
            "light" => self.theme = Theme::light_default(),
            "toggle" => self.theme.toggle(),
            _ => self.theme = Theme::dark_default(),
        }
        self.theme.key_opacity = opacity;
    }

    fn show(&mut self) -> Result<()> {
        // Fresh board every open (layer / shift / focus / alts).
        self.reset_typing_state();
        self.close_reason = None;
        let already = self.visible;
        self.visible = true;
        if let Some(pad) = self.pad.as_mut() {
            let _ = pad.grab();
            pad.drain();
            // Opening A is often still held / queued — suppress until release.
            self.skip_open_a = true;
        }
        // Grab panel only while visible: pod hits → OSK, elsewhere → uinput pass.
        if let Some(touch) = self.touch.as_mut() {
            let _ = touch.grab();
        }
        // IME after pods: avoid gamescope crash on cold bind (lab).
        if !self.overlay.ime_available() {
            let _ = self.overlay.try_enable_ime();
            if self.overlay.ime_available() {
                eprintln!("split-osk: gamescope_input_method ready");
            }
        }
        let _ = already;
        self.redraw()?;
        Ok(())
    }

    fn reset_typing_state(&mut self) {
        self.layer = LayerId::Letters;
        self.shift_oneshot = false;
        self.caps = false;
        self.focus = Focus::default_left();
        self.ghost = false;
        self.peek = false;
        self.alts = None;
        self.echo_until = None;
        self.echo_ch = None;
        self.hold_started = None;
        self.hold_id = None;
        self.skip_open_a = false;
        let _ = self.overlay.hide_alts();
    }

    fn hide(&mut self) -> Result<()> {
        if !self.visible {
            return Ok(());
        }
        if self.close_reason.is_none() {
            self.close_reason = Some("hide");
        }
        self.visible = false;
        self.alts = None;
        self.echo_until = None;
        self.overlay.hide_all()?;
        if let Some(pad) = self.pad.as_mut() {
            pad.ungrab();
        }
        if let Some(touch) = self.touch.as_mut() {
            touch.ungrab();
        }
        Ok(())
    }

    fn redraw(&mut self) -> Result<()> {
        let layer = self.effective_layer();
        let left_keys = self.layout.keys_for(layer, Side::Left)?;
        let right_keys = self.layout.keys_for(layer, Side::Right)?;
        let focus = Some((self.focus.side, self.focus.row, self.focus.col));
        let show_ghost = self.ghost || self.peek;
        let alts = self.alts.as_ref().map(|a| (a.options.as_slice(), a.focus));
        let board = render::render_board(
            &self.geom,
            &self.theme,
            &self.fonts,
            &left_keys,
            &right_keys,
            focus,
            show_ghost,
            self.gamepad_badges,
            self.echo_ch.as_deref(),
            alts,
        )?;
        self.overlay.show_board(&board.pixmap, &board.input_rects)?;
        self.board_cells = board.cells;
        Ok(())
    }

    fn flash_echo(&mut self, ch: &str) -> Result<()> {
        self.echo_ch = Some(ch.to_string());
        self.echo_until = Some(Instant::now() + Duration::from_millis(700));
        self.redraw()
    }

    fn effective_layer(&self) -> LayerId {
        match self.layer {
            LayerId::Letters if self.shift_oneshot || self.caps => LayerId::LettersShift,
            other => other,
        }
    }

    fn toggle_shift(&mut self) {
        if self.layer == LayerId::Letters || self.layer == LayerId::LettersShift {
            if self.shift_oneshot {
                self.caps = true;
                self.shift_oneshot = false;
            } else if self.caps {
                self.caps = false;
            } else {
                self.shift_oneshot = true;
            }
        }
    }

    fn cycle_layer(&mut self) {
        self.layer = match self.layer {
            LayerId::Letters | LayerId::LettersShift => LayerId::Symbols,
            LayerId::Symbols => LayerId::Symbols2,
            LayerId::Symbols2 => LayerId::Nav,
            LayerId::Nav => LayerId::Letters,
        };
        self.shift_oneshot = false;
    }

    fn move_focus(&mut self, drow: i32, dcol: i32) -> Result<()> {
        self.gamepad_badges = true;
        let layer = self.effective_layer();
        let keys = self.layout.keys_for(layer, self.focus.side)?;
        let rows = keys.len() as i32;
        let mut row = self.focus.row as i32 + drow;
        let mut col = self.focus.col as i32 + dcol;
        let mut side = self.focus.side;

        // Horizontal wrap across pods (and around the outer edges).
        if col < 0 {
            match side {
                Side::Right => {
                    side = Side::Left;
                    let left = self.layout.keys_for(layer, Side::Left)?;
                    let r = row.clamp(0, rows - 1) as usize;
                    col = max_col(&left, r) as i32;
                }
                Side::Left => {
                    side = Side::Right;
                    let right = self.layout.keys_for(layer, Side::Right)?;
                    let r = row.clamp(0, rows - 1) as usize;
                    col = max_col(&right, r) as i32;
                }
            }
        } else {
            let maxc = max_col(&keys, self.focus.row) as i32;
            if col > maxc {
                match side {
                    Side::Left => {
                        side = Side::Right;
                        col = 0;
                    }
                    Side::Right => {
                        side = Side::Left;
                        col = 0;
                    }
                }
            }
        }

        let keys = self.layout.keys_for(layer, side)?;
        let rows = keys.len() as i32;
        // Vertical wrap within the current pod.
        if drow != 0 && rows > 0 {
            if row < 0 {
                row = rows - 1;
            } else if row >= rows {
                row = 0;
            }
        } else {
            row = row.clamp(0, (rows - 1).max(0));
        }
        col = col.clamp(0, max_col(&keys, row as usize) as i32);
        self.focus = Focus {
            side,
            row: row as usize,
            col: col as usize,
        };
        self.redraw()
    }

    fn activate_focused(&mut self) -> Result<()> {
        let layer = self.effective_layer();
        let keys = self.layout.keys_for(layer, self.focus.side)?;
        let id = id_at(&keys, self.focus.row, self.focus.col).context("focus cell")?;
        self.activate_id(&id)
    }

    fn activate_id(&mut self, id: &str) -> Result<()> {
        match id {
            "hide" => self.hide(),
            "shift" => {
                self.toggle_shift();
                self.redraw()
            }
            "l1" => {
                self.layer = LayerId::Letters;
                self.redraw()
            }
            "l2" => {
                self.layer = LayerId::Symbols;
                self.redraw()
            }
            "l3" | "fn" => {
                self.layer = LayerId::Symbols2;
                self.redraw()
            }
            "en" => {
                self.layer = LayerId::Nav;
                self.redraw()
            }
            "settings" | "theme" => {
                self.theme.toggle();
                self.redraw()
            }
            "opacity+" => {
                self.theme.key_opacity = (self.theme.key_opacity + 0.05).min(1.0);
                self.redraw()
            }
            "opacity-" => {
                self.theme.key_opacity = (self.theme.key_opacity - 0.05).max(0.2);
                self.redraw()
            }
            "ghost" | "peek" => {
                self.ghost = !self.ghost;
                self.redraw()
            }
            "backspace" => self.do_backspace(),
            "enter" => {
                self.close_reason = Some("enter");
                self.do_enter()?;
                self.hide()
            }
            "left" => self.do_action_move(-1),
            "right" => self.do_action_move(1),
            "space5" | "space4" => self.type_text(" "),
            "up" | "down" | "home" | "end" | "pgup" | "pgdn" | "tab" | "esc" | "copy" | "paste"
            | "cut" | "undo" | "select" | "f1" | "f2" | "f3" | "f4" | "f5" | "f6" => {
                if let Some(inj) = self.inject.as_ref() {
                    inj.special(id)?;
                }
                Ok(())
            }
            other => {
                // Character key
                let text = if other.chars().count() == 1 {
                    other.to_string()
                } else {
                    self.layout
                        .file
                        .labels
                        .get(other)
                        .cloned()
                        .unwrap_or_else(|| other.to_string())
                };
                self.commit_text(&text)?;
                if self.shift_oneshot {
                    self.shift_oneshot = false;
                    self.redraw()?;
                }
                Ok(())
            }
        }
    }

    fn commit_text(&mut self, text: &str) -> Result<()> {
        if text.is_empty() {
            return self.type_text(" ");
        }
        self.type_text(text)?;
        let echo = text.chars().next().unwrap_or(' ').to_string();
        self.flash_echo(&echo)?;
        Ok(())
    }

    /// Prefer uinput keycodes — NeoStation is still Xwayland and does not
    /// consume gamescope_input_method commits (IME "succeeds" with no text).
    /// Fall back to IME for future native Wayland clients when uinput is absent.
    fn type_text(&mut self, text: &str) -> Result<()> {
        if let Some(inj) = self.inject.as_ref() {
            inj.type_ascii(text)?;
            return Ok(());
        }
        if self.overlay.ime_commit_string(text)? {
            return Ok(());
        }
        anyhow::bail!("no inject path (IME + uinput unavailable)")
    }

    fn do_backspace(&mut self) -> Result<()> {
        use crate::protocol::gamescope_input_method::gamescope_input_method::Action;
        if let Some(inj) = self.inject.as_ref() {
            return inj.backspace();
        }
        let _ = self.overlay.ime_action(Action::DeleteLeft)?;
        Ok(())
    }

    fn do_enter(&mut self) -> Result<()> {
        use crate::protocol::gamescope_input_method::gamescope_input_method::Action;
        if let Some(inj) = self.inject.as_ref() {
            return inj.enter();
        }
        let _ = self.overlay.ime_action(Action::Submit)?;
        Ok(())
    }

    fn do_action_move(&mut self, dir: i32) -> Result<()> {
        use crate::protocol::gamescope_input_method::gamescope_input_method::Action;
        if let Some(inj) = self.inject.as_ref() {
            return if dir < 0 { inj.left() } else { inj.right() };
        }
        let action = if dir < 0 {
            Action::MoveLeft
        } else {
            Action::MoveRight
        };
        let _ = self.overlay.ime_action(action)?;
        Ok(())
    }
}

fn max_col(keys: &[Vec<crate::layout::KeySpec>], row: usize) -> usize {
    let Some(r) = keys.get(row) else {
        return 0;
    };
    let mut c = 0usize;
    for k in r {
        c += k.span as usize;
    }
    c.saturating_sub(1)
}

fn id_at(keys: &[Vec<crate::layout::KeySpec>], row: usize, col: usize) -> Option<String> {
    let r = keys.get(row)?;
    let mut c = 0usize;
    for k in r {
        let span = k.span as usize;
        if col >= c && col < c + span {
            return Some(k.id.clone());
        }
        c += span;
    }
    None
}
