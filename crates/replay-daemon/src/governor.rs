use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GovernorMode {
    /// Normal background activity (compression, GC, spool drain, integrity checks permitted).
    Normal,
    /// Match recording active while `TslGame.exe` is running: pause all heavy disk/CPU background jobs
    /// so in-game frametime interference remains 0% (Section 7.2).
    InMatchQuiet,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GovernorState {
    pub tsl_game_running: bool,
    pub active_live_folders: Vec<String>,
    pub mode: GovernorMode,
}

impl Default for GovernorState {
    fn default() -> Self {
        Self {
            tsl_game_running: false,
            active_live_folders: Vec::new(),
            mode: GovernorMode::Normal,
        }
    }
}

impl GovernorState {
    pub fn evaluate(tsl_game_running: bool, active_live_folders: Vec<String>) -> Self {
        let mode = if tsl_game_running && !active_live_folders.is_empty() {
            GovernorMode::InMatchQuiet
        } else {
            GovernorMode::Normal
        };
        Self {
            tsl_game_running,
            active_live_folders,
            mode,
        }
    }

    pub fn allow_heavy_background_work(&self) -> bool {
        self.mode == GovernorMode::Normal
    }
}
