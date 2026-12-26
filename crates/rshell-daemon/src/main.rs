//! rshelld: per-user background daemon for RShell.
#![windows_subsystem = "windows"]

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use rshell_config::ConfigStore;
use rshell_core::Core;
use tokio::sync::Notify;
use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows_sys::Win32::System::Threading::CreateMutexW;

struct FileGuard(Arc<Mutex<File>>);

impl Write for FileGuard {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut f = self
            .0
            .lock()
            .map_err(|_| io::Error::other("log poisoned"))?;
        f.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        let mut f = self
            .0
            .lock()
            .map_err(|_| io::Error::other("log poisoned"))?;
        f.flush()
    }
}

fn init_logging() -> Option<Arc<Mutex<File>>> {
    let path = rshell_proto::daemon_log_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    rotate_if_needed(&path);
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()?;
    let shared = Arc::new(Mutex::new(file));
    let writer = shared.clone();
    let level = std::env::var("RSHELL_DAEMON_LOG").unwrap_or_else(|_| "info".to_string());
    let filter = tracing_subscriber::EnvFilter::try_new(level)
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_env_filter(filter)
        .with_writer(move || FileGuard(writer.clone()))
        .try_init();
    Some(shared)
}

fn rotate_if_needed(path: &Path) {
    let max = 10 * 1024 * 1024;
    let ok = std::fs::metadata(path)
        .map(|m| m.len() >= max)
        .unwrap_or(false);
    if !ok {
        return;
    }
    for i in (2..=5).rev() {
        let from = path.with_extension(format!("log.{}", i - 1));
        let to = path.with_extension(format!("log.{i}"));
        let _ = std::fs::rename(from, to);
    }
    let _ = std::fs::rename(path, path.with_extension("log.1"));
}

fn acquire_single_instance() -> Option<HANDLE> {
    let sid = rshell_proto::current_user_sid().ok()?;
    let name: Vec<u16> = format!("Local\\RShellDaemon-{sid}")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if handle.is_null() {
            return None;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // Another daemon already owns this user's mutex.
            return None;
        }
        Some(handle)
    }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    let _log = init_logging();
    let Some(_mutex) = acquire_single_instance() else {
        return;
    };

    let config = match ConfigStore::open_default() {
        Ok(c) => Arc::new(Mutex::new(c)),
        Err(e) => {
            tracing::error!(error = %e, "failed to open config database");
            return;
        }
    };
    let version = env!("CARGO_PKG_VERSION");
    let token = rshell_proto::generate_token();
    if let Err(e) = rshell_proto::write_token(&token) {
        tracing::error!(error = %e, "failed to write daemon token");
        return;
    }
    tracing::info!(version, pid = std::process::id(), "rshelld starting");

    let core = Core::new(config);
    {
        let core_tick = core.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(5));
            loop {
                ticker.tick().await;
                core_tick.lock_tick();
            }
        });
    }
    let shutdown = Arc::new(Notify::new());

    let accept_core = core.clone();
    let accept_shutdown = shutdown.clone();
    let accept_task = tokio::spawn(async move {
        let mut first = true;
        loop {
            let server = match rshell_proto::create_pipe_server(first) {
                Ok(s) => s,
                Err(e) => {
                    tracing::error!(error = %e, first, "create pipe server failed");
                    if first {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    continue;
                }
            };
            first = false;
            tokio::select! {
                _ = accept_shutdown.notified() => break,
                connected = server.connect() => {
                    if let Err(e) = connected {
                        tracing::warn!(error = %e, "pipe connect failed");
                        continue;
                    }
                }
            }
            let core_conn = accept_core.clone();
            tokio::spawn(async move {
                core_conn.handle_connection(server).await;
            });
        }
    });

    // Wait for daemon.shutdown from any client.
    core.wait_shutdown().await;
    tracing::info!("rshelld shutting down");
    shutdown.notify_waiters();
    accept_task.abort();
    // Give in-flight replies a moment to flush before process teardown.
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let _ = std::fs::remove_file(rshell_proto::token_path());
    tracing::info!("rshelld stopped");
    if let Some(shared) = _log {
        if let Ok(mut f) = shared.lock() {
            let _ = f.flush();
        }
    }
}
