use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use flume::{Receiver, Sender};
use interprocess::local_socket::{
    GenericNamespaced, ListenerOptions, Stream, ToNsName, traits::ListenerExt as _,
    traits::Stream as _,
};
use serde::{Deserialize, Serialize};

const DEFAULT_IPC_NAME: &str = "pubg-replay-backup-ipc.sock";
#[cfg(windows)]
const DEFAULT_MUTEX_NAME: &str = "Local\\PubgReplayBackup_SingleInstance_Mutex";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IpcCommand {
    FocusMainWindow,
    ImportPackage(PathBuf),
}

pub enum SingleInstanceOutcome {
    Primary(SingleInstanceGuard),
    NotifiedExisting,
}

pub struct SingleInstanceGuard {
    pub ipc_rx: Receiver<IpcCommand>,
    stop: Arc<AtomicBool>,
    ipc_name: String,
    #[cfg(windows)]
    mutex_handle: isize,
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Unblock listener accept() loop gracefully
        let _ = send_ipc_command_named(&self.ipc_name, &IpcCommand::FocusMainWindow);
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::Foundation::CloseHandle;
            if self.mutex_handle != 0 {
                CloseHandle(self.mutex_handle as *mut std::ffi::c_void);
            }
        }
    }
}

/// Enforces single-instance execution via a Windows Named Mutex + `interprocess` local socket (Scenario 18).
/// If another instance is already running, forwards `initial_cmd` (default `FocusMainWindow`) and returns `NotifiedExisting`.
pub fn acquire_single_instance(initial_cmd: Option<IpcCommand>) -> SingleInstanceOutcome {
    acquire_single_instance_named(DEFAULT_IPC_NAME, initial_cmd)
}

pub fn acquire_single_instance_named(
    ipc_name: &str,
    initial_cmd: Option<IpcCommand>,
) -> SingleInstanceOutcome {
    #[cfg(windows)]
    let mutex_handle = {
        let mutex_name = if ipc_name == DEFAULT_IPC_NAME {
            DEFAULT_MUTEX_NAME.to_string()
        } else {
            format!(
                "Local\\PubgReplayBackup_{}",
                sanitize_mutex_suffix(ipc_name)
            )
        };
        match try_acquire_windows_mutex(&mutex_name) {
            Some(h) => h,
            None => {
                let cmd = initial_cmd.unwrap_or(IpcCommand::FocusMainWindow);
                let _ = send_ipc_command_named(ipc_name, &cmd);
                return SingleInstanceOutcome::NotifiedExisting;
            }
        }
    };

    let (tx, rx) = flume::unbounded();
    let stop = Arc::new(AtomicBool::new(false));
    spawn_ipc_listener(ipc_name.to_string(), tx, stop.clone());

    SingleInstanceOutcome::Primary(SingleInstanceGuard {
        ipc_rx: rx,
        stop,
        ipc_name: ipc_name.to_string(),
        #[cfg(windows)]
        mutex_handle,
    })
}

pub fn send_ipc_command_named(ipc_name: &str, cmd: &IpcCommand) -> std::io::Result<()> {
    let name = ipc_name
        .to_ns_name::<GenericNamespaced>()
        .map_err(std::io::Error::other)?;
    let mut stream = Stream::connect(name)?;
    let line = serde_json::to_string(cmd).map_err(std::io::Error::other)?;
    writeln!(stream, "{line}")?;
    stream.flush()?;
    Ok(())
}

fn spawn_ipc_listener(ipc_name: String, tx: Sender<IpcCommand>, stop: Arc<AtomicBool>) {
    let _ = thread::Builder::new()
        .name("replay-ipc-listener".to_string())
        .spawn(move || {
            let Ok(ns_name) = ipc_name.as_str().to_ns_name::<GenericNamespaced>() else {
                return;
            };
            let Ok(listener) = ListenerOptions::new().name(ns_name).create_sync() else {
                return;
            };
            for conn in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = conn else {
                    continue;
                };
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                if reader.read_line(&mut line).is_ok()
                    && let Ok(cmd) = serde_json::from_str::<IpcCommand>(line.trim())
                {
                    let _ = tx.send(cmd);
                }
            }
        });
}

#[cfg(windows)]
fn sanitize_mutex_suffix(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

#[cfg(windows)]
fn try_acquire_windows_mutex(name: &str) -> Option<isize> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    let wide: Vec<u16> = std::ffi::OsStr::new(name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 1, wide.as_ptr());
        if handle.is_null() {
            return None;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(handle);
            return None;
        }
        Some(handle as isize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn second_instance_notifies_primary_via_ipc() {
        let unique_name = format!("pubg-replay-test-ipc-{}.sock", uuid::Uuid::new_v4());
        let first = acquire_single_instance_named(&unique_name, None);
        let SingleInstanceOutcome::Primary(guard) = first else {
            panic!("first instance must become primary");
        };

        // Give listener thread a moment to bind
        thread::sleep(Duration::from_millis(80));

        let second = acquire_single_instance_named(&unique_name, Some(IpcCommand::FocusMainWindow));
        assert!(matches!(second, SingleInstanceOutcome::NotifiedExisting));

        let received = guard.ipc_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(received, IpcCommand::FocusMainWindow);
    }
}
