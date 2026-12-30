use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum IpcCommand {
    Show,
    AddTargets(Vec<String>),
    Quit,
}

/// Has the main loop look at once.
pub fn wake(fd: i32) {
    let val: u64 = 1;
    unsafe {
        libc::write(fd, (&val as *const u64).cast(), 8);
    }
}

pub struct WakeFd {
    fd: OwnedFd,
}

impl WakeFd {
    pub fn new() -> Result<Self, String> {
        let raw = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        if raw < 0 {
            return Err("eventfd 创建失败".into());
        }
        Ok(Self {
            fd: unsafe { OwnedFd::from_raw_fd(raw) },
        })
    }

    pub fn raw_fd(&self) -> i32 {
        self.fd.as_raw_fd()
    }

    pub fn drain(&self) {
        let mut val: u64 = 0;
        unsafe {
            libc::read(
                self.fd.as_raw_fd(),
                (&mut val as *mut u64).cast(),
                std::mem::size_of::<u64>(),
            );
        }
    }
}

/// Try to send command to an already-running instance. Returns true if forwarded.
pub fn try_send(sock_path: &Path, cmd: &IpcCommand) -> bool {
    let Ok(mut stream) = UnixStream::connect(sock_path) else {
        return false;
    };
    let Ok(mut line) = serde_json::to_string(cmd) else {
        return false;
    };
    line.push('\n');
    stream.write_all(line.as_bytes()).is_ok()
}

pub struct IpcServer {
    sock_path: PathBuf,
}

impl IpcServer {
    pub fn start(sock_path: PathBuf, tx: Sender<IpcCommand>, wake_raw_fd: i32) -> Result<Self, String> {
        if sock_path.exists() {
            let _ = std::fs::remove_file(&sock_path);
        }
        if let Some(parent) = sock_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let listener = UnixListener::bind(&sock_path)
            .map_err(|e| format!("无法绑定单实例 socket {}: {e}", sock_path.display()))?;
        std::thread::Builder::new()
            .name("ipc-server".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    let reader = BufReader::new(stream);
                    for line in reader.lines().map_while(Result::ok) {
                        if let Ok(cmd) = serde_json::from_str::<IpcCommand>(&line) {
                            let _ = tx.send(cmd);
                            wake(wake_raw_fd);
                        }
                    }
                }
            })
            .map_err(|e| format!("启动 IPC 线程失败: {e}"))?;
        Ok(Self { sock_path })
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.sock_path);
    }
}
