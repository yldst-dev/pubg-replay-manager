use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};
use crate::model::SwapPlan;

pub const DEFAULT_MAX_ACTIVE_SLOTS: usize = 19;
pub const HARD_MAX_ACTIVE_SLOTS: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveDemoSlot {
    pub folder_name: String,
    pub match_id: String,
    pub recorded_at: DateTime<Utc>,
    pub is_in_vault: bool,
    pub replayinfo_modified: bool,
    pub is_pinned_in_demos: bool,
    pub is_short_or_arcade: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestedRestoreItem {
    pub match_id: String,
    pub folder_name: String,
}

#[derive(Debug, Clone)]
pub struct SwapPlanRequest {
    pub current_demos: Vec<ActiveDemoSlot>,
    pub requested: Vec<RequestedRestoreItem>,
    pub max_active_slots: usize,
}

/// Computes a deterministic, zero-data-loss slot swap plan for PUBG's 20-slot Demos limit.
pub fn plan_slot_swap(req: &SwapPlanRequest) -> Result<SwapPlan> {
    if req.max_active_slots == 0 || req.max_active_slots > HARD_MAX_ACTIVE_SLOTS {
        return Err(CoreError::InvalidSlotCap(req.max_active_slots));
    }

    // Deduplicate requested items preserving order
    let mut seen_req = HashSet::new();
    let mut unique_requested = Vec::new();
    for item in &req.requested {
        if seen_req.insert(item.folder_name.clone()) {
            unique_requested.push(item.clone());
        }
    }

    if unique_requested.len() > req.max_active_slots {
        return Err(CoreError::SlotLimitExceeded {
            requested: unique_requested.len(),
            cap: req.max_active_slots,
        });
    }

    // Step 1: Every unbacked-up or modified active demo MUST be backed up first
    let to_backup_first: Vec<String> = req
        .current_demos
        .iter()
        .filter(|d| !d.is_in_vault || d.replayinfo_modified)
        .map(|d| d.folder_name.clone())
        .collect();

    let current_folders: HashSet<&str> = req
        .current_demos
        .iter()
        .map(|d| d.folder_name.as_str())
        .collect();

    let requested_folders: HashSet<&str> = unique_requested
        .iter()
        .map(|r| r.folder_name.as_str())
        .collect();

    let to_restore_into_demos: Vec<String> = unique_requested
        .iter()
        .filter(|r| !current_folders.contains(r.folder_name.as_str()))
        .map(|r| r.folder_name.clone())
        .collect();

    let projected_total = req.current_demos.len() + to_restore_into_demos.len();
    let needed_evictions = projected_total.saturating_sub(req.max_active_slots);

    let mut evictable: Vec<&ActiveDemoSlot> = req
        .current_demos
        .iter()
        .filter(|d| !requested_folders.contains(d.folder_name.as_str()) && !d.is_pinned_in_demos)
        .collect();

    // Eviction priority:
    // 1. Short/arcade sessions first
    // 2. Oldest recorded_at first
    // 3. Deterministic folder_name tiebreaker
    evictable.sort_by(|a, b| {
        b.is_short_or_arcade
            .cmp(&a.is_short_or_arcade)
            .then_with(|| a.recorded_at.cmp(&b.recorded_at))
            .then_with(|| a.folder_name.cmp(&b.folder_name))
    });

    if evictable.len() < needed_evictions {
        return Err(CoreError::PinnedSlotsBlockSwap {
            needed: needed_evictions,
            available: evictable.len(),
        });
    }

    let to_evict_from_demos: Vec<String> = evictable
        .into_iter()
        .take(needed_evictions)
        .map(|d| d.folder_name.clone())
        .collect();

    let resulting_active_count =
        req.current_demos.len() - to_evict_from_demos.len() + to_restore_into_demos.len();
    let free_recording_slots = HARD_MAX_ACTIVE_SLOTS.saturating_sub(resulting_active_count);

    Ok(SwapPlan {
        to_backup_first,
        to_evict_from_demos,
        to_restore_into_demos,
        resulting_active_count,
        free_recording_slots,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn make_active(idx: i64, pinned: bool, in_vault: bool, short: bool) -> ActiveDemoSlot {
        let base = Utc::now() - Duration::hours(100 - idx);
        ActiveDemoSlot {
            folder_name: format!("match_{idx:02}"),
            match_id: format!("match_{idx:02}"),
            recorded_at: base,
            is_in_vault: in_vault,
            replayinfo_modified: false,
            is_pinned_in_demos: pinned,
            is_short_or_arcade: short,
        }
    }

    #[test]
    fn keeps_one_free_slot_with_default_19_cap() {
        let current = (0..18)
            .map(|i| make_active(i, false, true, false))
            .collect();
        let requested = vec![
            RequestedRestoreItem {
                match_id: "vault_01".into(),
                folder_name: "vault_01".into(),
            },
            RequestedRestoreItem {
                match_id: "vault_02".into(),
                folder_name: "vault_02".into(),
            },
            RequestedRestoreItem {
                match_id: "vault_03".into(),
                folder_name: "vault_03".into(),
            },
        ];

        let plan = plan_slot_swap(&SwapPlanRequest {
            current_demos: current,
            requested,
            max_active_slots: DEFAULT_MAX_ACTIVE_SLOTS,
        })
        .unwrap();

        assert_eq!(plan.to_restore_into_demos.len(), 3);
        assert_eq!(plan.to_evict_from_demos, vec!["match_00", "match_01"]);
        assert_eq!(plan.resulting_active_count, 19);
        assert_eq!(plan.free_recording_slots, 1);
    }

    #[test]
    fn evicts_short_sessions_before_older_regular_matches() {
        let current = vec![
            make_active(1, false, true, false),
            make_active(2, false, false, false), // unbacked-up -> must backup first
            make_active(3, false, true, true),   // short session -> evict first!
        ];
        let requested = vec![RequestedRestoreItem {
            match_id: "vault_x".into(),
            folder_name: "vault_x".into(),
        }];

        let plan = plan_slot_swap(&SwapPlanRequest {
            current_demos: current,
            requested,
            max_active_slots: 3,
        })
        .unwrap();

        assert_eq!(plan.to_backup_first, vec!["match_02"]);
        assert_eq!(plan.to_evict_from_demos, vec!["match_03"]);
        assert_eq!(plan.resulting_active_count, 3);
    }

    #[test]
    fn allows_explicit_20_slot_full_load_and_rejects_21() {
        let current = (0..20)
            .map(|i| make_active(i, false, true, false))
            .collect();
        let req20: Vec<RequestedRestoreItem> = (100..120)
            .map(|i| RequestedRestoreItem {
                match_id: format!("v_{i}"),
                folder_name: format!("v_{i}"),
            })
            .collect();

        let plan = plan_slot_swap(&SwapPlanRequest {
            current_demos: current,
            requested: req20,
            max_active_slots: HARD_MAX_ACTIVE_SLOTS,
        })
        .unwrap();
        assert_eq!(plan.resulting_active_count, 20);
        assert_eq!(plan.free_recording_slots, 0);
        assert_eq!(plan.to_evict_from_demos.len(), 20);

        let req21: Vec<RequestedRestoreItem> = (0..21)
            .map(|i| RequestedRestoreItem {
                match_id: format!("v_{i}"),
                folder_name: format!("v_{i}"),
            })
            .collect();
        let err = plan_slot_swap(&SwapPlanRequest {
            current_demos: Vec::new(),
            requested: req21,
            max_active_slots: HARD_MAX_ACTIVE_SLOTS,
        })
        .unwrap_err();
        assert!(matches!(err, CoreError::SlotLimitExceeded { .. }));
    }

    #[test]
    fn respects_pinned_demos_and_errors_if_insufficient_evictable() {
        let current = vec![
            make_active(1, true, true, false),
            make_active(2, true, true, false),
        ];
        let err = plan_slot_swap(&SwapPlanRequest {
            current_demos: current,
            requested: vec![RequestedRestoreItem {
                match_id: "v1".into(),
                folder_name: "v1".into(),
            }],
            max_active_slots: 2,
        })
        .unwrap_err();
        assert!(matches!(err, CoreError::PinnedSlotsBlockSwap { .. }));
    }
}
