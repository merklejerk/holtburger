//! Best-effort correlation of name-only server feedback with successful attack and cast requests.

use crate::client::server_combat_text::TextCombatSource;
use crate::client::types::CombatOutcomeAttribution;
use holtburger_common::Guid;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Recent targets are hints, not a guarantee about projectile travel time.
const ATTRIBUTION_HISTORY_LIFETIME: Duration = Duration::from_secs(8);
/// Bounds each history independently of the server's automatic repeat loop.
const MAX_RECENT_TARGETS: usize = 8;

/// A successfully sent target whose public name may not yet have been received.
#[derive(Debug)]
struct AttackTarget {
    guid: Guid,
    name: Option<String>,
}

impl AttackTarget {
    fn matches_name(&self, defender_name: &str) -> bool {
        self.name.as_deref() == Some(defender_name)
    }
}

/// One retired engagement retained briefly for committed swings and in-flight missiles.
#[derive(Debug)]
struct RetiredTarget {
    target: AttackTarget,
    retired_at: Instant,
}

/// A successful targeted cast retained independently of physical repeat engagement.
#[derive(Debug)]
struct RecentCast {
    /// Resolved outgoing target and its captured public name.
    target: AttackTarget,
    /// Validated catalog name consumed by named spell damage correlation.
    spell_name: String,
    /// Successful send time; busy completion does not change expiry.
    sent_at: Instant,
}

/// Owns attribution hints only; the engagement runtime owns attack lifecycle decisions.
#[derive(Debug, Default)]
pub(in crate::client) struct CombatOutcomeAttributor {
    active: Option<AttackTarget>,
    retired: VecDeque<RetiredTarget>,
    /// One-shot casts have their own bounded lifetime, independent of physical repeat.
    casts: VecDeque<RecentCast>,
}

impl CombatOutcomeAttributor {
    /// Called only after a physical attack request was successfully sent.
    pub(in crate::client) fn sent(&mut self, guid: Guid, name: Option<&str>, now: Instant) {
        if self
            .active
            .as_ref()
            .is_some_and(|target| target.guid != guid)
        {
            self.retire(now);
        }
        self.retired.retain(|entry| entry.target.guid != guid);
        self.active = Some(AttackTarget {
            guid,
            name: name.map(str::to_owned),
        });
    }

    /// Terminal feedback retires active context, while ordinary refill feedback does not.
    pub(in crate::client) fn retire(&mut self, now: Instant) {
        if let Some(target) = self.active.take() {
            self.retired.push_back(RetiredTarget {
                target,
                retired_at: now,
            });
            while self.retired.len() > MAX_RECENT_TARGETS {
                self.retired.pop_front();
            }
        }
    }

    /// Resolve against successfully sent targets; prefers active, then most recently retired.
    pub(in crate::client) fn resolve(
        &mut self,
        defender_name: &str,
        now: Instant,
    ) -> CombatOutcomeAttribution {
        self.retired
            .retain(|entry| now.duration_since(entry.retired_at) < ATTRIBUTION_HISTORY_LIFETIME);
        first_match(
            defender_name,
            self.active
                .iter()
                .chain(self.retired.iter().rev().map(|entry| &entry.target)),
        )
    }

    /// Successful sends refresh a pair; spell completion never retires this history.
    pub(in crate::client) fn sent_cast(
        &mut self,
        guid: Guid,
        name: Option<&str>,
        spell_name: &str,
        now: Instant,
    ) {
        self.casts
            .retain(|entry| entry.target.guid != guid || entry.spell_name != spell_name);
        self.casts.push_back(RecentCast {
            target: AttackTarget {
                guid,
                name: name.map(str::to_owned),
            },
            spell_name: spell_name.to_owned(),
            sent_at: now,
        });
        while self.casts.len() > MAX_RECENT_TARGETS {
            self.casts.pop_front();
        }
    }

    /// Select source-appropriate hints and attribute to the active or most recent match.
    pub(in crate::client) fn resolve_text(
        &mut self,
        defender_name: &str,
        source: TextCombatSource<'_>,
        now: Instant,
    ) -> CombatOutcomeAttribution {
        self.casts
            .retain(|entry| now.duration_since(entry.sent_at) < ATTRIBUTION_HISTORY_LIFETIME);
        self.retired
            .retain(|entry| now.duration_since(entry.retired_at) < ATTRIBUTION_HISTORY_LIFETIME);
        match source {
            TextCombatSource::NamedSpell(spell) => first_match(
                defender_name,
                self.casts
                    .iter()
                    .rev()
                    .filter(|entry| entry.spell_name == spell)
                    .map(|entry| &entry.target),
            ),
            TextCombatSource::Resistance => first_match(
                defender_name,
                self.casts.iter().rev().map(|entry| &entry.target),
            ),
            TextCombatSource::Periodic => self
                .active
                .as_ref()
                .filter(|target| target.matches_name(defender_name))
                .map(|target| target.guid)
                .or_else(|| {
                    let retired = self
                        .retired
                        .iter()
                        .rev()
                        .find(|entry| entry.target.matches_name(defender_name))
                        .map(|entry| (entry.retired_at, entry.target.guid));
                    let cast = self
                        .casts
                        .iter()
                        .rev()
                        .find(|entry| entry.target.matches_name(defender_name))
                        .map(|entry| (entry.sent_at, entry.target.guid));
                    // `max_by_key` returns the last maximum on ties, preferring the cast.
                    retired
                        .into_iter()
                        .chain(cast)
                        .max_by_key(|(at, _)| *at)
                        .map(|(_, guid)| guid)
                })
                .map_or(CombatOutcomeAttribution::Unplaced, |target| {
                    CombatOutcomeAttribution::Attributed { target }
                }),
        }
    }

    /// World/session discontinuities invalidate all correlation hints.
    pub(in crate::client) fn clear(&mut self) {
        self.active = None;
        self.retired.clear();
        self.casts.clear();
    }
}

/// Best-effort cosmetic correlation prefers the active target, then the most recent hint.
/// Rare overlap with an in-flight shot on a previously targeted same-name creature is accepted
/// to avoid multi-second unplaced blackouts when switching targets or chaining kills.
fn first_match<'a>(
    defender_name: &str,
    mut candidates: impl Iterator<Item = &'a AttackTarget>,
) -> CombatOutcomeAttribution {
    match candidates.find(|target| target.matches_name(defender_name)) {
        Some(target) => CombatOutcomeAttribution::Attributed {
            target: target.guid,
        },
        None => CombatOutcomeAttribution::Unplaced,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cast_sources_refresh_expire_and_prefer_most_recent_without_overwriting_physical() {
        let mut owner = CombatOutcomeAttributor::default();
        let now = Instant::now();
        owner.sent(Guid(1), Some("Drudge"), now);
        owner.sent_cast(Guid(2), Some("Drudge"), "Flame", now);
        owner.sent_cast(Guid(2), Some("Drudge"), "Frost", now);
        owner.sent_cast(Guid(2), Some("Drudge"), "Flame", now);
        assert_eq!(owner.casts.len(), 2);
        for source in [
            TextCombatSource::NamedSpell("Flame"),
            TextCombatSource::NamedSpell("Frost"),
            TextCombatSource::Resistance,
        ] {
            assert_eq!(
                owner.resolve_text("Drudge", source, now),
                CombatOutcomeAttribution::Attributed { target: Guid(2) }
            );
        }
        assert_eq!(
            owner.resolve("Drudge", now),
            CombatOutcomeAttribution::Attributed { target: Guid(1) }
        );
        // Active physical target takes precedence for periodic outcomes.
        assert_eq!(
            owner.resolve_text("Drudge", TextCombatSource::Periodic, now),
            CombatOutcomeAttribution::Attributed { target: Guid(1) }
        );
        assert_eq!(
            owner.resolve_text("Drudge", TextCombatSource::NamedSpell("Other"), now),
            CombatOutcomeAttribution::Unplaced
        );
        owner.sent_cast(Guid(3), Some("Drudge"), "Flame", now);
        assert_eq!(
            owner.resolve_text("Drudge", TextCombatSource::NamedSpell("Flame"), now),
            CombatOutcomeAttribution::Attributed { target: Guid(3) }
        );
        assert_eq!(
            owner.resolve_text("Drudge", TextCombatSource::Resistance, now),
            CombatOutcomeAttribution::Attributed { target: Guid(3) }
        );
        assert_eq!(
            owner.resolve_text(
                "Drudge",
                TextCombatSource::Resistance,
                now + ATTRIBUTION_HISTORY_LIFETIME
            ),
            CombatOutcomeAttribution::Unplaced
        );
        assert_eq!(
            owner.resolve_text(
                "Drudge",
                TextCombatSource::Periodic,
                now + ATTRIBUTION_HISTORY_LIFETIME
            ),
            CombatOutcomeAttribution::Attributed { target: Guid(1) }
        );
        owner.sent_cast(
            Guid(2),
            Some("Drudge"),
            "Flame",
            now + ATTRIBUTION_HISTORY_LIFETIME,
        );
        owner.clear();
        assert_eq!(
            owner.resolve_text(
                "Drudge",
                TextCombatSource::Resistance,
                now + ATTRIBUTION_HISTORY_LIFETIME
            ),
            CombatOutcomeAttribution::Unplaced
        );
    }

    #[test]
    fn casts_are_bounded_and_missing_names_never_establish_identity() {
        let mut owner = CombatOutcomeAttributor::default();
        let now = Instant::now();
        for index in 0..=MAX_RECENT_TARGETS {
            owner.sent_cast(
                Guid(index as u32),
                Some(&format!("Target {index}")),
                "Flame",
                now,
            );
        }
        assert_eq!(owner.casts.len(), MAX_RECENT_TARGETS);
        assert_eq!(
            owner.resolve_text("Target 0", TextCombatSource::Resistance, now),
            CombatOutcomeAttribution::Unplaced
        );
        owner.sent_cast(Guid(100), None, "Flame", now);
        owner.sent_cast(Guid(101), Some("Unknown"), "Other Spell", now);
        assert_eq!(
            owner.resolve_text("Target 100", TextCombatSource::NamedSpell("Flame"), now),
            CombatOutcomeAttribution::Unplaced
        );
        assert_eq!(
            owner.resolve_text("Unknown", TextCombatSource::NamedSpell("Flame"), now),
            CombatOutcomeAttribution::Unplaced
        );
    }

    #[test]
    fn active_repeat_survives_history_expiry_and_requires_a_matching_name() {
        let mut owner = CombatOutcomeAttributor::default();
        let start = Instant::now();
        owner.sent(Guid(1), Some("Drudge"), start);
        let later = start + ATTRIBUTION_HISTORY_LIFETIME * 2;
        assert_eq!(
            owner.resolve("Drudge", later),
            CombatOutcomeAttribution::Attributed { target: Guid(1) }
        );
        assert_eq!(
            owner.resolve("Other", later),
            CombatOutcomeAttribution::Unplaced
        );
    }

    #[test]
    fn active_target_wins_over_same_name_retired_and_retired_prefers_most_recent() {
        let mut owner = CombatOutcomeAttributor::default();
        let start = Instant::now();
        owner.sent(Guid(1), Some("Drudge"), start);
        owner.retire(start);
        owner.sent(Guid(2), Some("Drudge"), start);
        assert_eq!(
            owner.resolve("Drudge", start),
            CombatOutcomeAttribution::Attributed { target: Guid(2) }
        );
        owner.retire(start + Duration::from_secs(1));
        assert_eq!(
            owner.resolve("Drudge", start + Duration::from_secs(2)),
            CombatOutcomeAttribution::Attributed { target: Guid(2) }
        );
        assert_eq!(
            owner.resolve(
                "Drudge",
                start + Duration::from_secs(1) + ATTRIBUTION_HISTORY_LIFETIME
            ),
            CombatOutcomeAttribution::Unplaced
        );
        owner.sent(Guid(3), Some("Drudge"), start);
        owner.clear();
        assert_eq!(
            owner.resolve("Drudge", start),
            CombatOutcomeAttribution::Unplaced
        );
    }

    #[test]
    fn periodic_fallback_prefers_newest_timestamp_across_casts_and_retired() {
        let mut owner = CombatOutcomeAttributor::default();
        let start = Instant::now();
        owner.sent(Guid(1), Some("Drudge"), start);
        owner.retire(start + Duration::from_secs(1));
        owner.sent_cast(
            Guid(2),
            Some("Drudge"),
            "Flame",
            start + Duration::from_secs(2),
        );
        assert_eq!(
            owner.resolve_text(
                "Drudge",
                TextCombatSource::Periodic,
                start + Duration::from_secs(3)
            ),
            CombatOutcomeAttribution::Attributed { target: Guid(2) }
        );
        owner.sent(Guid(3), Some("Drudge"), start + Duration::from_secs(3));
        owner.retire(start + Duration::from_secs(4));
        assert_eq!(
            owner.resolve_text(
                "Drudge",
                TextCombatSource::Periodic,
                start + Duration::from_secs(5)
            ),
            CombatOutcomeAttribution::Attributed { target: Guid(3) }
        );
    }

    #[test]
    fn refresh_and_missing_names_do_not_create_extra_candidates() {
        let mut owner = CombatOutcomeAttributor::default();
        let now = Instant::now();
        owner.sent(Guid(1), None, now);
        assert_eq!(
            owner.resolve("Unknown", now),
            CombatOutcomeAttribution::Unplaced
        );
        owner.sent(Guid(1), Some("Drudge"), now);
        owner.retire(now);
        owner.sent(Guid(1), Some("Drudge"), now);
        assert!(owner.retired.is_empty());
        assert_eq!(
            owner.resolve("Drudge", now),
            CombatOutcomeAttribution::Attributed { target: Guid(1) }
        );
    }

    #[test]
    fn bounded_history_retires_oldest_context_but_preserves_recent_delayed_outcomes() {
        let mut owner = CombatOutcomeAttributor::default();
        let now = Instant::now();
        for index in 0..=MAX_RECENT_TARGETS {
            owner.sent(Guid(index as u32), Some(&format!("Target {index}")), now);
            owner.retire(now);
        }
        assert_eq!(owner.retired.len(), MAX_RECENT_TARGETS);
        assert_eq!(
            owner.resolve("Target 0", now),
            CombatOutcomeAttribution::Unplaced
        );
        assert_eq!(
            owner.resolve(&format!("Target {MAX_RECENT_TARGETS}"), now),
            CombatOutcomeAttribution::Attributed {
                target: Guid(MAX_RECENT_TARGETS as u32)
            }
        );
    }
}
