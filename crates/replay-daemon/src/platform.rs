use sysinfo::{ProcessesToUpdate, System};

/// Anti-cheat safe process check (Section 1.2):
/// Uses standard OS process-name enumeration ONLY.
/// NEVER calls `OpenProcess(PROCESS_VM_READ)`, never injects DLLs, never hooks DirectX.
pub struct ProcessMonitor {
    sys: System,
}

impl ProcessMonitor {
    pub fn new() -> Self {
        Self { sys: System::new() }
    }

    pub fn is_tsl_game_running(&mut self) -> bool {
        self.sys.refresh_processes(ProcessesToUpdate::All, true);
        self.sys.processes().values().any(|p| {
            let name = p.name().to_string_lossy();
            name.eq_ignore_ascii_case("TslGame.exe") || name.eq_ignore_ascii_case("TslGame")
        })
    }
}

impl Default for ProcessMonitor {
    fn default() -> Self {
        Self::new()
    }
}

/// Lowers current worker thread priority to `THREAD_PRIORITY_BELOW_NORMAL` on Windows
/// so heavy compression / GC / integrity tasks never compete with foreground gameplay (Section 7.2).
pub fn set_current_thread_below_normal_priority() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

/// Configures Windows startup autolaunch (`--minimized`) under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
/// Strictly skipped in Portable Mode (Section 4.1).
pub fn configure_auto_start(enable: bool, is_portable: bool) -> std::io::Result<()> {
    if is_portable {
        return Ok(());
    }
    #[cfg(windows)]
    {
        use winreg::RegKey;
        use winreg::enums::HKEY_CURRENT_USER;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (run_key, _) =
            hkcu.create_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Run")?;
        const VALUE_NAME: &str = "PubgReplayBackup";
        if enable {
            let exe = std::env::current_exe()?;
            let cmd = format!("\"{}\" --minimized", exe.display());
            run_key.set_value(VALUE_NAME, &cmd)?;
        } else {
            let _ = run_key.delete_value(VALUE_NAME);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = enable;
    }
    Ok(())
}
