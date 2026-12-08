//! split-osk — split on-screen keyboard (Wayland layer-shell on gamescope).

mod daemon;
mod face_map;
mod inject;
mod ipc;
mod layout;
mod overlay;
mod pad;
mod protocol;
mod render;
mod theme;
mod touch;

use anyhow::Result;
use clap::{Parser, Subcommand};
use daemon::{Daemon, DaemonConfig};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    name = "split-osk",
    about = "Split on-screen keyboard — Wayland overlay on gamescope"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,

    /// Unix socket path (default: $XDG_RUNTIME_DIR/split-osk.sock)
    #[arg(long, global = true, default_value_os_t = ipc::default_socket_path())]
    socket: PathBuf,

    /// Wayland display name under $XDG_RUNTIME_DIR (default: gamescope-0)
    #[arg(long, global = true)]
    wayland_display: Option<String>,

    /// Extra layout search directories
    #[arg(long, global = true)]
    layout_dir: Vec<PathBuf>,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Run the daemon (default)
    Daemon {
        /// Phase 0 spike: show pods; A types hello
        #[arg(long)]
        spike: bool,
    },
    /// Show the OSK; optional theme: light|dark
    Show {
        theme: Option<String>,
    },
    Hide,
    Toggle,
    Status,
    Ping,
    SpikeHello,
    Set {
        #[command(subcommand)]
        what: SetCmd,
    },
}

#[derive(Subcommand, Debug)]
enum SetCmd {
    Opacity { value: f32 },
    Theme { name: String },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd.unwrap_or(Cmd::Daemon { spike: false }) {
        Cmd::Daemon { spike } => {
            let mut dirs = cli.layout_dir;
            dirs.push(PathBuf::from("/usr/share/split-osk/layouts"));
            dirs.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("layouts"));
            dirs.push(PathBuf::from("./layouts"));
            let mut d = Daemon::new(DaemonConfig {
                socket: cli.socket,
                layout_dirs: dirs,
                wayland_display: cli.wayland_display,
                spike,
            })?;
            d.run()
        }
        Cmd::Show { theme } => {
            let cmd = match theme {
                Some(t) => format!("show {t}"),
                None => "show".into(),
            };
            print_send(&cli.socket, &cmd)
        }
        Cmd::Hide => print_send(&cli.socket, "hide"),
        Cmd::Toggle => print_send(&cli.socket, "toggle"),
        Cmd::Status => print_send(&cli.socket, "status"),
        Cmd::Ping => print_send(&cli.socket, "ping"),
        Cmd::SpikeHello => print_send(&cli.socket, "spike-hello"),
        Cmd::Set {
            what: SetCmd::Opacity { value },
        } => print_send(&cli.socket, &format!("set opacity {value}")),
        Cmd::Set {
            what: SetCmd::Theme { name },
        } => print_send(&cli.socket, &format!("set theme {name}")),
    }
}

fn print_send(sock: &PathBuf, cmd: &str) -> Result<()> {
    let out = ipc::send(sock, cmd)?;
    print!("{out}");
    Ok(())
}
