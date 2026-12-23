use chrono::{DateTime, Utc};

use crate::model::{PatchCompatibility, PatchSignature};

/// Evaluates three-tier patch compatibility between a replay and the current patch baseline.
pub fn evaluate_patch_compatibility(
    replay: &PatchSignature,
    baseline: Option<&PatchSignature>,
) -> PatchCompatibility {
    let Some(base) = baseline else {
        return PatchCompatibility::UnknownBaseline;
    };

    if replay.network_version != base.network_version {
        return PatchCompatibility::MajorMismatch;
    }

    if replay.changelist != base.changelist {
        return PatchCompatibility::MinorHotfixCompatible;
    }

    // Modern PUBG sometimes writes Changelist=0 and bumps GameVersion on minor hotfixes.
    match (&replay.game_version, &base.game_version) {
        (Some(rv), Some(bv)) if rv != bv => PatchCompatibility::MinorHotfixCompatible,
        _ => PatchCompatibility::ExactMatch,
    }
}

/// Determines the latest patch baseline from a collection of (recorded_at, signature, is_valid_completed).
pub fn determine_baseline<'a>(
    entries: impl IntoIterator<Item = (DateTime<Utc>, &'a PatchSignature, bool)>,
) -> Option<PatchSignature> {
    let mut best_valid: Option<(DateTime<Utc>, &PatchSignature)> = None;
    let mut best_any: Option<(DateTime<Utc>, &PatchSignature)> = None;

    for (ts, sig, is_valid) in entries {
        if sig.network_version == 0 {
            continue;
        }
        if is_valid && best_valid.is_none_or(|(prev, _)| ts > prev) {
            best_valid = Some((ts, sig));
        }
        if best_any.is_none_or(|(prev, _)| ts > prev) {
            best_any = Some((ts, sig));
        }
    }

    best_valid.or(best_any).map(|(_, s)| s.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_tier_compatibility_rules() {
        let base = PatchSignature::with_game_version(24313858, 100, Some("2612.1.2.7".into()));
        let exact = PatchSignature::with_game_version(24313858, 100, Some("2612.1.2.7".into()));
        let hotfix_cl = PatchSignature::with_game_version(24313858, 101, Some("2612.1.2.7".into()));
        let hotfix_gv = PatchSignature::with_game_version(24313858, 100, Some("2612.1.2.8".into()));
        let major = PatchSignature::with_game_version(24313859, 100, Some("2612.2.0.0".into()));

        assert_eq!(
            evaluate_patch_compatibility(&exact, None),
            PatchCompatibility::UnknownBaseline
        );
        assert_eq!(
            evaluate_patch_compatibility(&exact, Some(&base)),
            PatchCompatibility::ExactMatch
        );
        assert_eq!(
            evaluate_patch_compatibility(&hotfix_cl, Some(&base)),
            PatchCompatibility::MinorHotfixCompatible
        );
        assert_eq!(
            evaluate_patch_compatibility(&hotfix_gv, Some(&base)),
            PatchCompatibility::MinorHotfixCompatible
        );
        assert_eq!(
            evaluate_patch_compatibility(&major, Some(&base)),
            PatchCompatibility::MajorMismatch
        );
    }
}
