use std::collections::HashSet;
use std::path::Path;

use replay_vault::{
    InGameKeepPolicy, SwapExecutionReport, VaultDb, VaultError, VaultPaths, execute_slot_swap,
};

#[derive(Debug, Clone)]
pub struct PendingSwapOutcome {
    pub queue_id: i64,
    pub result: std::result::Result<SwapExecutionReport, String>,
}

/// Attempts to drain queued swap requests once Demos is no longer live or locked by playback (Scenario 6).
pub fn try_drain_pending_swaps(
    vault_paths: &VaultPaths,
    db: &mut VaultDb,
    demos_dir: &Path,
    keep_policy: InGameKeepPolicy,
) -> Vec<PendingSwapOutcome> {
    let Ok(pending) = db.list_pending_swaps() else {
        return Vec::new();
    };
    let mut outcomes = Vec::new();

    for row in pending {
        match execute_slot_swap(
            vault_paths,
            db,
            demos_dir,
            &row.requested_match_ids,
            row.max_active_slots,
            &HashSet::new(),
            keep_policy,
            false,
        ) {
            Ok(report) => {
                let _ = db.delete_pending_swap(row.id);
                outcomes.push(PendingSwapOutcome {
                    queue_id: row.id,
                    result: Ok(report),
                });
            }
            Err(VaultError::SwapDeferredBusy { .. }) => {
                // Still busy recording or watching replay: keep in queue and stop trying further swaps
                break;
            }
            Err(other) => {
                // Permanent failure (e.g. deleted replay): remove from queue and surface error
                let _ = db.delete_pending_swap(row.id);
                outcomes.push(PendingSwapOutcome {
                    queue_id: row.id,
                    result: Err(other.to_string()),
                });
            }
        }
    }

    outcomes
}
