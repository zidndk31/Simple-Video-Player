use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const APP_TAG: &str = "simple-video-player";
const HELLO_PREFIX: &str = "SVP ";
const CONNECT_TIMEOUT: Duration = Duration::from_millis(60);
const IO_TIMEOUT: Duration = Duration::from_millis(250);

/// Message sent from a secondary launch to the already-running primary instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IpcMessage {
    pub path: Option<PathBuf>,
}

#[derive(Serialize, Deserialize)]
struct WireMessage {
    app: String,
    path: Option<String>,
}

/// Result of attempting to acquire the single-instance guard.
pub enum AcquireResult {
    /// This process is the primary instance. Keep the guard alive for the app lifetime.
    Primary(SingleInstanceGuard),
    /// Another instance is already running and received the focus / open-file request.
    ForwardedToExisting,
}

/// Holds the local IPC listener and port file for the primary instance.
pub struct SingleInstanceGuard {
    port: u16,
    port_file: PathBuf,
    stop: Arc<AtomicBool>,
    has_pending: Arc<AtomicBool>,
    queue: Arc<Mutex<VecDeque<IpcMessage>>>,
    ui_ctx: Arc<Mutex<Option<egui::Context>>>,
    handle: Option<JoinHandle<()>>,
}

impl SingleInstanceGuard {
    /// Attach the egui context so incoming IPC messages wake up the window immediately.
    pub fn set_context(&self, ctx: egui::Context) {
        if let Ok(mut slot) = self.ui_ctx.lock() {
            *slot = Some(ctx);
        }
    }

    /// Pop all pending focus / open-file messages received since the last frame.
    /// Uses a relaxed atomic check so idle frames never touch the mutex.
    pub fn drain_messages(&self) -> Vec<IpcMessage> {
        if !self.has_pending.load(Ordering::Acquire) {
            return Vec::new();
        }
        let Ok(mut q) = self.queue.lock() else {
            return Vec::new();
        };
        self.has_pending.store(false, Ordering::Release);
        q.drain(..).collect()
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Unblock accept() cleanly by opening a dummy connection.
        let addr = SocketAddr::from(([127, 0, 0, 1], self.port));
        let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(60));
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        // Only remove the port file if it still points to our own port.
        if read_port_file(&self.port_file) == Some(self.port) {
            let _ = fs::remove_file(&self.port_file);
        }
    }
}

/// Resolve a CLI path argument to an absolute path so the primary instance can open it
/// regardless of its own working directory.
pub fn resolve_absolute_path(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    }
}

/// Acquire single-instance ownership using the default per-user port file.
pub fn acquire(initial_file: Option<&Path>) -> AcquireResult {
    let port_file = default_port_file();
    acquire_with_port_file(&port_file, initial_file)
}

fn acquire_with_port_file(port_file: &Path, initial_file: Option<&Path>) -> AcquireResult {
    // 1. Check if an existing primary instance is already listening.
    if let Some(port) = read_port_file(port_file) {
        if try_forward(port, initial_file) {
            return AcquireResult::ForwardedToExisting;
        }
    }

    // 2. Try to become the primary instance with a tiny lock-file race guard.
    let lock_file = port_file.with_extension("lock");
    if let Ok(meta) = fs::metadata(&lock_file) {
        let is_stale = meta
            .modified()
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|age| age > Duration::from_secs(3));
        if is_stale {
            let _ = fs::remove_file(&lock_file);
        }
    }
    let mut created_lock = false;
    for _ in 0..2 {
        if OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_file)
            .is_ok()
        {
            created_lock = true;
            break;
        }
        // Another instance might be finishing startup right now — wait briefly and retry forwarding.
        thread::sleep(Duration::from_millis(30));
        if let Some(port) = read_port_file(port_file) {
            if try_forward(port, initial_file) {
                return AcquireResult::ForwardedToExisting;
            }
        }
    }

    // Bind an ephemeral loopback port.
    let listener = match TcpListener::bind("127.0.0.1:0") {
        Ok(l) => l,
        Err(_) => {
            if created_lock {
                let _ = fs::remove_file(&lock_file);
            }
            // Fall back to starting normally if loopback binding is somehow unavailable.
            return AcquireResult::Primary(SingleInstanceGuard {
                port: 0,
                port_file: port_file.to_path_buf(),
                stop: Arc::new(AtomicBool::new(true)),
                has_pending: Arc::new(AtomicBool::new(false)),
                queue: Arc::new(Mutex::new(VecDeque::new())),
                ui_ctx: Arc::new(Mutex::new(None)),
                handle: None,
            });
        }
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);

    // Atomically write the port file before releasing the startup lock.
    let tmp_path = port_file.with_extension("tmp");
    if fs::write(&tmp_path, port.to_string()).is_ok() {
        let _ = fs::rename(&tmp_path, port_file);
    } else {
        let _ = fs::write(port_file, port.to_string());
    }
    if created_lock {
        let _ = fs::remove_file(&lock_file);
    }

    let stop = Arc::new(AtomicBool::new(false));
    let has_pending = Arc::new(AtomicBool::new(false));
    let queue = Arc::new(Mutex::new(VecDeque::new()));
    let ui_ctx = Arc::new(Mutex::new(None));

    let handle = {
        let stop = Arc::clone(&stop);
        let has_pending = Arc::clone(&has_pending);
        let queue = Arc::clone(&queue);
        let ui_ctx = Arc::clone(&ui_ctx);
        thread::spawn(move || {
            run_ipc_server(listener, stop, has_pending, queue, ui_ctx);
        })
    };

    AcquireResult::Primary(SingleInstanceGuard {
        port,
        port_file: port_file.to_path_buf(),
        stop,
        has_pending,
        queue,
        ui_ctx,
        handle: Some(handle),
    })
}

fn default_port_file() -> PathBuf {
    // Keep the port file in a user-scoped temp directory so each user gets one instance.
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("XDG_RUNTIME_DIR"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("simple-video-player.port")
}

fn read_port_file(path: &Path) -> Option<u16> {
    fs::read_to_string(path).ok()?.trim().parse::<u16>().ok()
}

fn try_forward(port: u16, initial_file: Option<&Path>) -> bool {
    if port == 0 {
        return false;
    }
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

    // Step 1: Verify the listener really is Simple Video Player and read its PID.
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return false,
    });
    let mut hello = String::new();
    if reader.read_line(&mut hello).is_err() {
        return false;
    }
    let Some(pid_str) = hello.trim().strip_prefix(HELLO_PREFIX) else {
        return false;
    };
    let Ok(existing_pid) = pid_str.parse::<u32>() else {
        return false;
    };

    // Grant Windows foreground permission BEFORE asking the primary window to focus itself.
    allow_set_foreground(existing_pid);

    // Step 2: Send focus + optional file path payload.
    let payload = WireMessage {
        app: APP_TAG.to_string(),
        path: initial_file.map(|p| resolve_absolute_path(p).to_string_lossy().to_string()),
    };
    let Ok(json) = serde_json::to_string(&payload) else {
        return false;
    };
    if writeln!(stream, "{json}").is_err() || stream.flush().is_err() {
        return false;
    }

    // Step 3: Wait for acknowledgment.
    let mut ack = String::new();
    if reader.read_line(&mut ack).is_err() {
        return false;
    }
    ack.trim() == "OK"
}

fn run_ipc_server(
    listener: TcpListener,
    stop: Arc<AtomicBool>,
    has_pending: Arc<AtomicBool>,
    queue: Arc<Mutex<VecDeque<IpcMessage>>>,
    ui_ctx: Arc<Mutex<Option<egui::Context>>>,
) {
    let my_pid = std::process::id();

    for incoming in listener.incoming() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let Ok(mut stream) = incoming else {
            continue;
        };
        let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
        let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

        // Step 1: Identify ourselves and share our PID so Windows can hand over focus rights.
        if writeln!(stream, "{HELLO_PREFIX}{my_pid}").is_err() || stream.flush().is_err() {
            continue;
        }

        // Step 2: Read JSON command from the second instance.
        let mut line = String::new();
        let mut reader = BufReader::new(match stream.try_clone() {
            Ok(s) => s,
            Err(_) => continue,
        });
        if reader.read_line(&mut line).is_err() {
            continue;
        }
        let Ok(wire) = serde_json::from_str::<WireMessage>(line.trim()) else {
            continue;
        };
        if wire.app != APP_TAG {
            continue;
        }

        let msg = IpcMessage {
            path: wire.path.map(PathBuf::from),
        };
        if let Ok(mut q) = queue.lock() {
            q.push_back(msg);
            has_pending.store(true, Ordering::Release);
        }
        if let Ok(ctx_guard) = ui_ctx.lock() {
            if let Some(ctx) = ctx_guard.as_ref() {
                ctx.request_repaint();
            }
        }

        let _ = writeln!(stream, "OK");
        let _ = stream.flush();
    }
}

#[cfg(windows)]
fn allow_set_foreground(pid: u32) {
    #[link(name = "user32")]
    extern "system" {
        fn AllowSetForegroundWindow(dwProcessId: u32) -> i32;
    }
    // Safety: AllowSetForegroundWindow is a safe Win32 call taking a process ID.
    unsafe {
        let _ = AllowSetForegroundWindow(pid);
    }
}

#[cfg(not(windows))]
fn allow_set_foreground(_pid: u32) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_port_file(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("svp_test_{}_{name}.port", std::process::id()))
    }

    #[test]
    fn test_single_instance_forwards_focus_and_file() {
        let port_file = temp_port_file("forward");
        let _ = fs::remove_file(&port_file);

        let guard = match acquire_with_port_file(&port_file, None) {
            AcquireResult::Primary(g) => g,
            AcquireResult::ForwardedToExisting => panic!("expected primary instance"),
        };

        // Second launch with no file should forward a focus-only message.
        assert!(matches!(
            acquire_with_port_file(&port_file, None),
            AcquireResult::ForwardedToExisting
        ));

        // Third launch with a file should forward the resolved file path.
        let sample_path = PathBuf::from("sample_video.mp4");
        assert!(matches!(
            acquire_with_port_file(&port_file, Some(&sample_path)),
            AcquireResult::ForwardedToExisting
        ));

        let msgs = guard.drain_messages();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].path, None);
        assert_eq!(msgs[1].path, Some(resolve_absolute_path(&sample_path)));

        drop(guard);
        assert!(!port_file.exists(), "port file should be removed on drop");
    }

    #[test]
    fn test_stale_port_file_recovers_as_primary() {
        let port_file = temp_port_file("stale");
        fs::write(&port_file, "1").expect("write stale port file");

        let guard = match acquire_with_port_file(&port_file, None) {
            AcquireResult::Primary(g) => g,
            AcquireResult::ForwardedToExisting => panic!("expected stale port file recovery"),
        };
        assert!(guard.port > 0);
        drop(guard);
    }

    #[test]
    fn test_unrelated_listener_is_ignored() {
        let fake = TcpListener::bind("127.0.0.1:0").unwrap();
        let fake_port = fake.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            if let Ok((mut stream, _)) = fake.accept() {
                let _ = writeln!(stream, "NOT_SVP 1234");
            }
        });

        let port_file = temp_port_file("unrelated");
        fs::write(&port_file, fake_port.to_string()).unwrap();

        let guard = match acquire_with_port_file(&port_file, None) {
            AcquireResult::Primary(g) => g,
            AcquireResult::ForwardedToExisting => panic!("should not forward to unrelated server"),
        };
        let _ = handle.join();
        drop(guard);
    }
}
