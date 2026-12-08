//! Fullscreen Wayland layer-shell board on gamescope (`zwlr_layer_shell_v1`).
//!
//! One surface covering the nested output — avoids LEFT/RIGHT anchor bugs under
//! `--force-orientation` (portrait panel rotated to landscape).

use anyhow::{Context, Result, bail};
use std::collections::VecDeque;
use std::os::fd::AsFd;
use tiny_skia::Pixmap;
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_output, wl_pointer, wl_region, wl_registry, wl_seat, wl_shm,
    wl_shm_pool, wl_surface, wl_touch,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum};
use wayland_protocols::xdg::shell::client::xdg_wm_base;
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};

use crate::protocol::gamescope_input_method::{
    gamescope_input_method, gamescope_input_method_manager,
};

#[derive(Debug)]
pub enum OverlayEvent {
    Button {
        x: f32,
        y: f32,
        pressed: bool,
    },
    /// Pointer/touch moved on the board (coords unused until hover UI).
    Motion,
}

struct ShmBuf {
    _file: std::fs::File,
    _mmap: memmap2::MmapMut,
    /// Pool + buffer proxies kept alive until the next paint replaces them.
    _pool: wl_shm_pool::WlShmPool,
    _buffer: wl_buffer::WlBuffer,
}

struct BoardSurface {
    surface: wl_surface::WlSurface,
    /// Retained so the layer-shell role stays alive (never destroy under gamescope).
    _layer: zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
    configured: bool,
    w: u32,
    h: u32,
    buf: Option<ShmBuf>,
}

struct Globals {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    layer_shell: Option<zwlr_layer_shell_v1::ZwlrLayerShellV1>,
    seat: Option<wl_seat::WlSeat>,
    output: Option<wl_output::WlOutput>,
    ime_manager: Option<gamescope_input_method_manager::GamescopeInputMethodManager>,
    xdg_wm_base: Option<xdg_wm_base::XdgWmBase>,
}

pub struct Overlay {
    conn: Connection,
    qh: QueueHandle<State>,
    queue: EventQueue<State>,
    state: State,
}

struct State {
    globals: Globals,
    screen_w: i32,
    screen_h: i32,
    board: Option<BoardSurface>,
    /// Seat peripherals — retained so the compositor keeps sending events.
    _pointer: Option<wl_pointer::WlPointer>,
    _touch: Option<wl_touch::WlTouch>,
    pointer_on_board: bool,
    pointer_x: f64,
    pointer_y: f64,
    events: VecDeque<OverlayEvent>,
    ime: Option<gamescope_input_method::GamescopeInputMethod>,
    ime_serial: u32,
    ime_available: bool,
}

impl Overlay {
    pub fn connect(wayland_display: Option<&str>) -> Result<Self> {
        let conn = if let Some(name) = wayland_display {
            let dir = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR")?;
            let path = std::path::Path::new(&dir).join(name);
            Connection::from_socket(
                std::os::unix::net::UnixStream::connect(&path)
                    .with_context(|| format!("connect wayland {}", path.display()))?,
            )
            .context("wayland Connection")?
        } else if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
            let gs = std::path::Path::new(&dir).join("gamescope-0");
            if gs.exists() {
                Connection::from_socket(
                    std::os::unix::net::UnixStream::connect(&gs)
                        .with_context(|| format!("connect wayland {}", gs.display()))?,
                )
                .context("wayland Connection")?
            } else {
                Connection::connect_to_env().context("WAYLAND_DISPLAY connect")?
            }
        } else {
            Connection::connect_to_env().context("WAYLAND_DISPLAY connect")?
        };

        let mut queue = conn.new_event_queue::<State>();
        let qh = queue.handle();
        let display = conn.display();
        let _registry = display.get_registry(&qh, ());

        let mut state = State {
            globals: Globals {
                compositor: None,
                shm: None,
                layer_shell: None,
                seat: None,
                output: None,
                ime_manager: None,
                xdg_wm_base: None,
            },
            screen_w: 1920,
            screen_h: 1080,
            board: None,
            _pointer: None,
            _touch: None,
            pointer_on_board: false,
            pointer_x: 0.0,
            pointer_y: 0.0,
            events: VecDeque::new(),
            ime: None,
            ime_serial: 0,
            ime_available: false,
        };

        queue.roundtrip(&mut state).context("registry roundtrip")?;
        if state.globals.compositor.is_none()
            || state.globals.shm.is_none()
            || state.globals.layer_shell.is_none()
        {
            bail!("gamescope missing compositor/shm/layer_shell");
        }

        if let Some(seat) = state.globals.seat.clone() {
            state._pointer = Some(seat.get_pointer(&qh, ()));
            state._touch = Some(seat.get_touch(&qh, ()));
        }
        queue.roundtrip(&mut state).context("seat roundtrip")?;

        Ok(Self {
            conn,
            qh,
            queue,
            state,
        })
    }

    pub fn screen_w(&self) -> u32 {
        self.state.screen_w.max(1) as u32
    }

    pub fn screen_h(&self) -> u32 {
        self.state.screen_h.max(1) as u32
    }

    pub fn ime_available(&self) -> bool {
        self.state.ime_available
    }

    pub fn try_enable_ime(&mut self) -> Result<()> {
        if self.state.ime.is_some() {
            return Ok(());
        }
        let (Some(seat), Some(mgr)) = (
            self.state.globals.seat.clone(),
            self.state.globals.ime_manager.clone(),
        ) else {
            return Ok(());
        };
        let ime = mgr.create_input_method(&seat, &self.qh, ());
        self.state.ime = Some(ime);
        self.queue.roundtrip(&mut self.state)?;
        Ok(())
    }

    pub fn ime_commit_string(&mut self, text: &str) -> Result<bool> {
        let Some(ime) = self.state.ime.as_ref() else {
            return Ok(false);
        };
        if !self.state.ime_available {
            return Ok(false);
        }
        ime.set_string(text.to_string());
        ime.commit(self.state.ime_serial);
        self.conn.flush()?;
        Ok(true)
    }

    pub fn ime_action(&mut self, action: gamescope_input_method::Action) -> Result<bool> {
        let Some(ime) = self.state.ime.as_ref() else {
            return Ok(false);
        };
        if !self.state.ime_available {
            return Ok(false);
        }
        ime.set_action(action);
        ime.commit(self.state.ime_serial);
        self.conn.flush()?;
        Ok(true)
    }

    pub fn poll(&mut self) -> Result<Vec<OverlayEvent>> {
        use std::os::fd::AsRawFd;
        let _ = self.conn.flush();
        let mut fds = [libc::pollfd {
            fd: self.conn.as_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        }];
        let n = unsafe { libc::poll(fds.as_mut_ptr(), 1, 0) };
        if n > 0 {
            if let Some(guard) = self.conn.prepare_read() {
                let _ = guard.read();
            }
        }
        let _ = self.queue.dispatch_pending(&mut self.state);
        let mut out = Vec::new();
        while let Some(e) = self.state.events.pop_front() {
            out.push(e);
        }
        Ok(out)
    }

    /// Present a fullscreen ARGB board; `input_rects` are opaque hit targets (x,y,w,h).
    pub fn show_board(&mut self, pm: &Pixmap, input_rects: &[(i32, i32, i32, i32)]) -> Result<()> {
        self.ensure_board(pm.width(), pm.height())?;
        self.queue.roundtrip(&mut self.state)?;
        self.paint_board(pm, input_rects)?;
        self.conn.flush()?;
        Ok(())
    }

    /// Hide the board without destroying or unmapping the layer surface.
    ///
    /// Destroying `zwlr_layer_surface` SIGSEGVs gamescope; attaching a null
    /// buffer unmaps it and the next commit hits
    /// `layer_surface has never been configured`. Keep the surface mapped with
    /// a fully transparent buffer and an empty input region instead.
    pub fn hide_all(&mut self) -> Result<()> {
        let (w, h, configured) = match self.state.board.as_ref() {
            Some(b) => (b.w.max(1), b.h.max(1), b.configured),
            None => return Ok(()),
        };
        if !configured {
            return Ok(());
        }
        let pm = Pixmap::new(w, h).context("transparent hide pixmap")?;
        self.paint_board(&pm, &[])?;
        self.conn.flush()?;
        Ok(())
    }

    /// Echo/alts are composited into the board pixmap; keep a no-op for daemon calls.
    pub fn hide_alts(&mut self) -> Result<()> {
        Ok(())
    }

    fn ensure_board(&mut self, w: u32, h: u32) -> Result<()> {
        // Keep one layer surface for the session — recreate only if missing.
        // Size changes are handled by the next paint (buffer dimensions).
        if self.state.board.is_some() {
            if let Some(board) = self.state.board.as_mut() {
                board.w = w;
                board.h = h;
            }
            return Ok(());
        }

        let compositor = self.state.globals.compositor.clone().unwrap();
        let layer_shell = self.state.globals.layer_shell.clone().unwrap();
        let output = self.state.globals.output.clone();

        let surface = compositor.create_surface(&self.qh, ());
        let layer = layer_shell.get_layer_surface(
            &surface,
            output.as_ref(),
            zwlr_layer_shell_v1::Layer::Overlay,
            "split-osk".into(),
            &self.qh,
            (),
        );
        // Anchor all edges → fullscreen in nested logical space (matches NeoStation).
        layer.set_anchor(
            zwlr_layer_surface_v1::Anchor::Top
                | zwlr_layer_surface_v1::Anchor::Bottom
                | zwlr_layer_surface_v1::Anchor::Left
                | zwlr_layer_surface_v1::Anchor::Right,
        );
        layer.set_size(0, 0); // compositor fills output when all-anchored
        layer.set_exclusive_zone(0);
        layer.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::None);
        surface.commit();

        self.state.board = Some(BoardSurface {
            surface,
            _layer: layer,
            configured: false,
            w,
            h,
            buf: None,
        });
        Ok(())
    }

    fn paint_board(&mut self, pm: &Pixmap, input_rects: &[(i32, i32, i32, i32)]) -> Result<()> {
        let qh = self.qh.clone();
        let shm = self.state.globals.shm.clone().context("shm")?;
        let compositor = self
            .state
            .globals
            .compositor
            .clone()
            .context("compositor")?;
        let Some(board) = self.state.board.as_mut() else {
            return Ok(());
        };
        if !board.configured {
            return Ok(());
        }

        // Use configured size if compositor resized us; scale blit by painting at pm size
        // into a matching buffer — prefer our pixmap size when it matches screen.
        let w = pm.width();
        let h = pm.height();
        let stride = w * 4;
        let size = (stride * h) as i32;

        let file = tempfile::tempfile().context("shm tempfile")?;
        file.set_len(size as u64)?;
        let mut mmap = unsafe { memmap2::MmapMut::map_mut(&file)? };
        let src = pm.data();
        for (dst, px) in mmap.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
            dst[0] = px[2];
            dst[1] = px[1];
            dst[2] = px[0];
            dst[3] = px[3];
        }
        let pool = shm.create_pool(file.as_fd(), size, &qh, ());
        let buffer = pool.create_buffer(
            0,
            w as i32,
            h as i32,
            stride as i32,
            wl_shm::Format::Argb8888,
            &qh,
            (),
        );

        // Input region = pods only (centre gap passes through to NeoStation).
        let region = compositor.create_region(&qh, ());
        for &(x, y, rw, rh) in input_rects {
            region.add(x, y, rw, rh);
        }
        board.surface.set_input_region(Some(&region));
        region.destroy();

        board.surface.attach(Some(&buffer), 0, 0);
        board.surface.damage_buffer(0, 0, w as i32, h as i32);
        board.surface.commit();
        board.w = w;
        board.h = h;
        board.buf = Some(ShmBuf {
            _file: file,
            _mmap: mmap,
            _pool: pool,
            _buffer: buffer,
        });
        Ok(())
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match &interface[..] {
                "wl_compositor" => {
                    state.globals.compositor = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "wl_shm" => {
                    state.globals.shm = Some(registry.bind(name, 1, qh, ()));
                }
                "wl_seat" => {
                    state.globals.seat = Some(registry.bind(name, version.min(7), qh, ()));
                }
                "wl_output" => {
                    state.globals.output = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "zwlr_layer_shell_v1" => {
                    state.globals.layer_shell = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "xdg_wm_base" => {
                    state.globals.xdg_wm_base = Some(registry.bind(name, version.min(3), qh, ()));
                }
                "gamescope_input_method_manager" => {
                    state.globals.ime_manager = Some(registry.bind(name, version.min(3), qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_compositor::WlCompositor,
        _: wl_compositor::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_shm::WlShm, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_shm::WlShm,
        _: wl_shm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_shm_pool::WlShmPool, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_buffer::WlBuffer, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_region::WlRegion, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_region::WlRegion,
        _: wl_region::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<zwlr_layer_shell_v1::ZwlrLayerShellV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &zwlr_layer_shell_v1::ZwlrLayerShellV1,
        _: zwlr_layer_shell_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<xdg_wm_base::XdgWmBase, ()> for State {
    fn event(
        _: &mut Self,
        proxy: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            proxy.pong(serial);
        }
    }
}
impl Dispatch<wl_output::WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Mode {
            width,
            height,
            flags,
            ..
        } = event
        {
            let current = matches!(flags, WEnum::Value(f) if f.contains(wl_output::Mode::Current));
            if current {
                state.screen_w = width;
                state.screen_h = height;
            }
        }
    }
}
impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_surface::WlSurface, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_surface::WlSurface,
        _: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for State {
    fn event(
        state: &mut Self,
        layer: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                layer.ack_configure(serial);
                if let Some(b) = state.board.as_mut() {
                    if width > 0 {
                        b.w = width;
                    }
                    if height > 0 {
                        b.h = height;
                    }
                    b.configured = true;
                }
            }
            zwlr_layer_surface_v1::Event::Closed => {
                state.board = None;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_on_board = true;
                state.pointer_x = surface_x;
                state.pointer_y = surface_y;
            }
            wl_pointer::Event::Leave { .. } => {
                state.pointer_on_board = false;
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_x = surface_x;
                state.pointer_y = surface_y;
                if state.pointer_on_board {
                    state.events.push_back(OverlayEvent::Motion);
                }
            }
            wl_pointer::Event::Button { state: st, .. } => {
                let pressed = matches!(st, WEnum::Value(wl_pointer::ButtonState::Pressed));
                if state.pointer_on_board {
                    state.events.push_back(OverlayEvent::Button {
                        x: state.pointer_x as f32,
                        y: state.pointer_y as f32,
                        pressed,
                    });
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_touch::WlTouch, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_touch::WlTouch,
        event: wl_touch::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_touch::Event::Down { x, y, .. } => {
                state.pointer_x = x;
                state.pointer_y = y;
                state.events.push_back(OverlayEvent::Button {
                    x: x as f32,
                    y: y as f32,
                    pressed: true,
                });
            }
            wl_touch::Event::Up { .. } => {
                state.events.push_back(OverlayEvent::Button {
                    x: state.pointer_x as f32,
                    y: state.pointer_y as f32,
                    pressed: false,
                });
            }
            wl_touch::Event::Motion { x, y, .. } => {
                state.pointer_x = x;
                state.pointer_y = y;
                state.events.push_back(OverlayEvent::Motion);
            }
            _ => {}
        }
    }
}

impl Dispatch<gamescope_input_method_manager::GamescopeInputMethodManager, ()> for State {
    fn event(
        _: &mut Self,
        _: &gamescope_input_method_manager::GamescopeInputMethodManager,
        _: gamescope_input_method_manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<gamescope_input_method::GamescopeInputMethod, ()> for State {
    fn event(
        state: &mut Self,
        _: &gamescope_input_method::GamescopeInputMethod,
        event: gamescope_input_method::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            gamescope_input_method::Event::Done { serial } => {
                state.ime_serial = serial;
                state.ime_available = true;
            }
            gamescope_input_method::Event::Unavailable => {
                state.ime_available = false;
                eprintln!("split-osk: gamescope_input_method unavailable");
            }
        }
    }
}
