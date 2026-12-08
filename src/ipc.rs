//! Unix-socket CLI protocol: show | hide | toggle | status | ping | set …

use anyhow::{Context, Result};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

/// Legacy root path — prefer [`default_socket_path`] (session runtime dir).
pub const DEFAULT_SOCK: &str = "/run/split-osk.sock";

/// `$XDG_RUNTIME_DIR/split-osk.sock`, else [`DEFAULT_SOCK`].
pub fn default_socket_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("split-osk.sock");
        }
    }
    PathBuf::from(DEFAULT_SOCK)
}

#[derive(Debug, Clone)]
pub enum Command {
    /// Optional theme: "light" | "dark"
    Show(Option<String>),
    Hide,
    Toggle,
    Status,
    Ping,
    SetOpacity(f32),
    SetTheme(String),
    SpikeHello,
    Quit,
    Unknown(String),
}

impl Command {
    pub fn parse(line: &str) -> Self {
        let line = line.trim();
        let mut parts = line.split_whitespace();
        match parts.next().unwrap_or("") {
            "show" => {
                let theme = parts.next().map(|s| s.to_string());
                Self::Show(theme)
            }
            "hide" => Self::Hide,
            "toggle" => Self::Toggle,
            "status" => Self::Status,
            "ping" => Self::Ping,
            "quit" | "exit" => Self::Quit,
            "spike-hello" => Self::SpikeHello,
            "set" => match parts.next() {
                Some("opacity") => {
                    let v = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0.8);
                    Self::SetOpacity(v)
                }
                Some("theme") => Self::SetTheme(parts.next().unwrap_or("dark").to_string()),
                _ => Self::Unknown(line.to_string()),
            },
            "" => Self::Unknown(String::new()),
            other => Self::Unknown(other.to_string()),
        }
    }
}

pub struct IpcServer {
    listener: UnixListener,
    path: PathBuf,
}

impl IpcServer {
    pub fn bind(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        if path.exists() {
            let _ = std::fs::remove_file(&path);
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let listener =
            UnixListener::bind(&path).with_context(|| format!("bind {}", path.display()))?;
        listener.set_nonblocking(true)?;
        // World-readable socket for session user; daemon typically root in Game Mode.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666));
        }
        Ok(Self { listener, path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn try_accept(&self) -> Result<Option<(UnixStream, Command)>> {
        match self.listener.accept() {
            Ok((mut stream, _)) => {
                stream.set_nonblocking(false)?;
                let mut buf = String::new();
                // Read one line
                let mut bytes = [0u8; 512];
                let n = stream.read(&mut bytes).unwrap_or(0);
                buf.push_str(&String::from_utf8_lossy(&bytes[..n]));
                let cmd = Command::parse(&buf);
                Ok(Some((stream, cmd)))
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub fn reply(stream: &mut UnixStream, msg: &str) {
    let _ = stream.write_all(msg.as_bytes());
    let _ = stream.write_all(b"\n");
}

pub fn send(path: impl AsRef<Path>, cmd: &str) -> Result<String> {
    let mut stream = UnixStream::connect(path.as_ref())
        .with_context(|| format!("connect {}", path.as_ref().display()))?;
    stream.write_all(cmd.as_bytes())?;
    stream.write_all(b"\n")?;
    let mut out = String::new();
    stream.read_to_string(&mut out)?;
    Ok(out)
}
