//! ACE World creature weakness projection and export.
//!
//! Reads attackable creature records from either a live ACE World MySQL database or an ACE World
//! SQL dump (`.sql` or `.zip`) and builds a compact, deterministic JSON lookup artifact:
//! - `profiles`: deduplicated top-3 tiered elemental damage profiles (preserving ties and immunities)
//! - `types`: consensus `CreatureType` fallback profiles for unknown/custom-server WCIDs
//! - `wcids`: per-WCID exact lookup with `ct`, `magic` profile, sparse `phys` override when
//!   physical armor materially shifts the ranking, sparse `nether` affinity, and sparse combat flags

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};
use holtburger_common::stats::CreatureType;
use mysql::prelude::Queryable;
use mysql::{Conn, Opts};
use regex::Regex;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

/// Current JSON schema version for the creature weaknesses artifact.
pub const CREATURE_WEAKNESSES_SCHEMA_VERSION: u32 = 1;
/// Canonical filename inside `local/content/`, release bundles, and the pinned ZIP archive.
pub const DEFAULT_CREATURE_WEAKNESSES_FILE: &str = "creature-weaknesses.json";

const WEENIE_TYPE_CREATURE: u32 = 10;
/// Base player character template (`human`) excluded from combat creatures.
const PLAYER_TEMPLATE_WCID: u32 = 1;

// ACE PropertyInt IDs
const PROP_INT_CREATURE_TYPE: u32 = 2;

// ACE PropertyBool IDs
const PROP_BOOL_ATTACKABLE: u32 = 19;
const PROP_BOOL_INVINCIBLE: u32 = 49;
const PROP_BOOL_IGNORE_MAGIC_RESIST: u32 = 65;
const PROP_BOOL_IGNORE_MAGIC_ARMOR: u32 = 66;
const PROP_BOOL_NON_PROJECTILE_MAGIC_IMMUNE: u32 = 103;

// ACE PropertyFloat IDs
const PROP_FLOAT_ARMOR_MOD_VS_SLASH: u32 = 13;
const PROP_FLOAT_ARMOR_MOD_VS_PIERCE: u32 = 14;
const PROP_FLOAT_ARMOR_MOD_VS_BLUDGEON: u32 = 15;
const PROP_FLOAT_ARMOR_MOD_VS_COLD: u32 = 16;
const PROP_FLOAT_ARMOR_MOD_VS_FIRE: u32 = 17;
const PROP_FLOAT_ARMOR_MOD_VS_ACID: u32 = 18;
const PROP_FLOAT_ARMOR_MOD_VS_ELECTRIC: u32 = 19;
const PROP_FLOAT_RESIST_SLASH: u32 = 64;
const PROP_FLOAT_RESIST_PIERCE: u32 = 65;
const PROP_FLOAT_RESIST_BLUDGEON: u32 = 66;
const PROP_FLOAT_RESIST_FIRE: u32 = 67;
const PROP_FLOAT_RESIST_COLD: u32 = 68;
const PROP_FLOAT_RESIST_ACID: u32 = 69;
const PROP_FLOAT_RESIST_ELECTRIC: u32 = 70;
const PROP_FLOAT_RESIST_NETHER: u32 = 166;

/// Retail armor mitigation constant (`66.666667 / (effective_al + 66.666667)`).
const ARMOR_MITIGATION_CONSTANT: f64 = 200.0 / 3.0;
/// Elements with effective damage multiplier at or below this threshold are classified as immune.
const IMMUNE_MULTIPLIER_THRESHOLD: f64 = 0.05;
/// Elements within this relative margin of a tier's leader share the same tier.
const TIER_GROUPING_TOLERANCE: f64 = 0.10;
/// Maximum number of ranked tiers stored per profile (ties within each tier are preserved).
const MAX_PROFILE_TIERS: usize = 3;
/// Relative effective-damage divergence above which a separate physical profile is emitted
/// or a creature is considered divergent from a `CreatureType` consensus profile.
const PROFILE_DIVERGENCE_TOLERANCE: f64 = 0.15;
/// Thresholds around 1.0 outside which `ResistNether` is emitted.
const NETHER_RESIST_THRESHOLD: f64 = 0.95;
const NETHER_WEAK_THRESHOLD: f64 = 1.05;

/// The seven standard damage elements ranked in weakness profiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DamageElement {
    Acid,
    Bludgeon,
    Cold,
    Electric,
    Fire,
    Pierce,
    Slash,
}

impl DamageElement {
    /// All seven standard damage elements in canonical alphabetical order.
    pub const ALL: [Self; 7] = [
        Self::Acid,
        Self::Bludgeon,
        Self::Cold,
        Self::Electric,
        Self::Fire,
        Self::Pierce,
        Self::Slash,
    ];

    const fn index(self) -> usize {
        match self {
            Self::Acid => 0,
            Self::Bludgeon => 1,
            Self::Cold => 2,
            Self::Electric => 3,
            Self::Fire => 4,
            Self::Pierce => 5,
            Self::Slash => 6,
        }
    }
}

/// Sparse non-neutral affinity for Void (`Nether`) damage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NetherAffinity {
    Weak,
    Resist,
    Immune,
}

/// Sparse server-exclusive combat flags that materially affect spell or mitigation tactics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CombatFlag {
    IgnoreMagicArmor,
    IgnoreMagicResist,
    NonProjectileMagicImmune,
}

/// Deduplicated tiered elemental damage profile.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DamageProfile {
    /// Up to three ordered tiers from most effective to least effective; elements within one tier
    /// deal within 10% of each other's effective damage. Excludes elements listed in `immune`.
    pub tiers: Vec<Vec<DamageElement>>,
    /// Elements whose effective damage multiplier is `<= 0.05`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub immune: Vec<DamageElement>,
}

/// Consensus fallback profile for one `CreatureType`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatureTypeFallback {
    /// Canonical `CreatureType` display name.
    pub name: String,
    /// Index into `CreatureWeaknessesArtifact::profiles` for magic (`Resist*`) damage.
    pub magic: usize,
    /// Optional index into `profiles` when physical (`Resist* * ArmorMod`) consensus differs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phys: Option<usize>,
}

/// Per-WCID creature combat metadata entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatureWcidEntry {
    /// Numeric ACE `CreatureType` ID when present on the weenie (useful for Slayer weapons).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ct: Option<u32>,
    /// Index into `CreatureWeaknessesArtifact::profiles` for magic (`Resist*`) damage.
    pub magic: usize,
    /// Optional index into `profiles` when physical (`Resist* * ArmorMod`) diverges by `> 15%`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phys: Option<usize>,
    /// Non-neutral Nether (Void) affinity; omitted when within `[0.95, 1.05]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nether: Option<NetherAffinity>,
    /// Server-exclusive combat flags; omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<CombatFlag>,
}

/// Complete serialized creature weaknesses artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatureWeaknessesArtifact {
    pub schema_version: u32,
    pub profiles: Vec<DamageProfile>,
    pub types: BTreeMap<u32, CreatureTypeFallback>,
    pub wcids: BTreeMap<u32, CreatureWcidEntry>,
}

/// Raw per-creature source facts extracted from MySQL or an SQL dump before projection.
#[derive(Debug, Clone)]
pub struct RawCreature {
    pub wcid: u32,
    pub creature_type: Option<u32>,
    /// ACE defaults absent `PropertyBool::Attackable` to `true`.
    pub attackable: Option<bool>,
    pub invincible: bool,
    pub ignore_magic_resist: bool,
    pub ignore_magic_armor: bool,
    pub non_projectile_magic_immune: bool,
    /// Indexed by `DamageElement::index()`; defaults to `1.0`.
    pub resists: [f64; 7],
    /// Indexed by `DamageElement::index()`; defaults to `1.0`.
    pub armor_mods: [f64; 7],
    pub resist_nether: f64,
    pub base_armor_sum: f64,
    pub base_armor_count: u32,
}

impl RawCreature {
    pub fn new(wcid: u32) -> Self {
        Self {
            wcid,
            creature_type: None,
            attackable: None,
            invincible: false,
            ignore_magic_resist: false,
            ignore_magic_armor: false,
            non_projectile_magic_immune: false,
            resists: [1.0; 7],
            armor_mods: [1.0; 7],
            resist_nether: 1.0,
            base_armor_sum: 0.0,
            base_armor_count: 0,
        }
    }

    fn is_combat_creature(&self) -> bool {
        self.wcid != PLAYER_TEMPLATE_WCID && self.attackable != Some(false) && !self.invincible
    }

    fn avg_base_armor(&self) -> f64 {
        if self.base_armor_count == 0 {
            0.0
        } else {
            self.base_armor_sum / f64::from(self.base_armor_count)
        }
    }

    fn magic_multipliers(&self) -> [f64; 7] {
        self.resists.map(|value| value.max(0.0))
    }

    fn physical_multipliers(&self) -> [f64; 7] {
        let avg_al = self.avg_base_armor();
        let mut out = [0.0; 7];
        for elem in DamageElement::ALL {
            let idx = elem.index();
            let resist = self.resists[idx].max(0.0);
            let effective_al = avg_al * self.armor_mods[idx];
            out[idx] = resist * calc_armor_mod(effective_al);
        }
        out
    }

    fn nether_affinity(&self) -> Option<NetherAffinity> {
        let value = self.resist_nether.max(0.0);
        if value <= IMMUNE_MULTIPLIER_THRESHOLD {
            Some(NetherAffinity::Immune)
        } else if value < NETHER_RESIST_THRESHOLD {
            Some(NetherAffinity::Resist)
        } else if value > NETHER_WEAK_THRESHOLD {
            Some(NetherAffinity::Weak)
        } else {
            None
        }
    }

    fn combat_flags(&self) -> Vec<CombatFlag> {
        let mut flags = Vec::new();
        if self.ignore_magic_armor {
            flags.push(CombatFlag::IgnoreMagicArmor);
        }
        if self.ignore_magic_resist {
            flags.push(CombatFlag::IgnoreMagicResist);
        }
        if self.non_projectile_magic_immune {
            flags.push(CombatFlag::NonProjectileMagicImmune);
        }
        flags
    }
}

/// Summary statistics returned after building an artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportStats {
    pub total_creatures: usize,
    pub combat_creatures: usize,
    pub creature_types: usize,
    pub unique_profiles: usize,
    pub phys_overrides: usize,
    pub nether_entries: usize,
    pub flagged_entries: usize,
}

/// Retail armor mitigation factor (`66.666667 / (effective_al + 66.666667)` when `effective_al > 0`).
pub fn calc_armor_mod(effective_al: f64) -> f64 {
    if effective_al > 0.0 {
        ARMOR_MITIGATION_CONSTANT / (effective_al + ARMOR_MITIGATION_CONSTANT)
    } else {
        1.0
    }
}

/// Builds a canonical tiered damage profile (up to 3 tiers + immunities) from effective
/// per-element multipliers and raw intrinsic `Resist*` multipliers.
///
/// True immunity (`immune`) is determined from intrinsic `Resist* <= 0.05`, not from high body
/// armor reducing unbuffed physical multipliers below 0.05.
pub fn build_profile(multipliers: &[f64; 7], resists: &[f64; 7]) -> DamageProfile {
    let mut immune = Vec::new();
    let mut active: Vec<(DamageElement, f64)> = Vec::new();

    for elem in DamageElement::ALL {
        let intrinsic_resist = resists[elem.index()].max(0.0);
        if intrinsic_resist <= IMMUNE_MULTIPLIER_THRESHOLD {
            immune.push(elem);
        } else {
            active.push((elem, multipliers[elem.index()].max(0.0)));
        }
    }

    active.sort_by(|left, right| {
        right
            .1
            .total_cmp(&left.1)
            .then_with(|| left.0.cmp(&right.0))
    });

    let mut tiers: Vec<Vec<DamageElement>> = Vec::new();
    let mut tier_anchor = 0.0_f64;

    for (elem, value) in active {
        if let Some(current) = tiers.last_mut()
            && value >= tier_anchor * (1.0 - TIER_GROUPING_TOLERANCE)
        {
            current.push(elem);
            continue;
        }
        if tiers.len() == MAX_PROFILE_TIERS {
            break;
        }
        tier_anchor = value;
        tiers.push(vec![elem]);
    }

    for tier in &mut tiers {
        tier.sort();
    }
    immune.sort();

    DamageProfile { tiers, immune }
}

/// Returns `true` when `profile` diverges by more than `PROFILE_DIVERGENCE_TOLERANCE` against
/// `multipliers` (either disagreeing on intrinsic immunities or recommending an element >15% below
/// the best remaining element at that tier).
pub fn profile_diverges(
    profile: &DamageProfile,
    multipliers: &[f64; 7],
    resists: &[f64; 7],
) -> bool {
    let actual_immune: Vec<DamageElement> = DamageElement::ALL
        .into_iter()
        .filter(|elem| resists[elem.index()].max(0.0) <= IMMUNE_MULTIPLIER_THRESHOLD)
        .collect();
    if profile.immune != actual_immune {
        return true;
    }

    let mut remaining = [true; 7];
    for elem in &actual_immune {
        remaining[elem.index()] = false;
    }

    let has_remaining = remaining.iter().any(|&active| active);
    if profile.tiers.is_empty() {
        return has_remaining;
    }

    for tier in &profile.tiers {
        let best_remaining = DamageElement::ALL
            .into_iter()
            .filter(|elem| remaining[elem.index()])
            .map(|elem| multipliers[elem.index()].max(0.0))
            .fold(0.0_f64, f64::max);
        if best_remaining <= 0.0 {
            return true;
        }
        let min_acceptable = best_remaining * (1.0 - PROFILE_DIVERGENCE_TOLERANCE);
        for elem in tier {
            if !remaining[elem.index()] || multipliers[elem.index()].max(0.0) < min_acceptable {
                return true;
            }
        }
        for elem in tier {
            remaining[elem.index()] = false;
        }
    }

    false
}

/// Projects raw creature records into the deterministic `CreatureWeaknessesArtifact`.
pub fn project_creatures(
    raw_creatures: &[RawCreature],
) -> (CreatureWeaknessesArtifact, ExportStats) {
    let mut combat: Vec<&RawCreature> = raw_creatures
        .iter()
        .filter(|creature| creature.is_combat_creature())
        .collect();
    combat.sort_by_key(|creature| creature.wcid);

    struct ComputedCreature<'a> {
        raw: &'a RawCreature,
        magic_mults: [f64; 7],
        phys_mults: [f64; 7],
        magic_profile: DamageProfile,
        phys_override: Option<DamageProfile>,
    }

    let computed: Vec<ComputedCreature<'_>> = combat
        .into_iter()
        .map(|raw| {
            let magic_mults = raw.magic_multipliers();
            let phys_mults = raw.physical_multipliers();
            let magic_profile = build_profile(&magic_mults, &magic_mults);
            let phys_profile = build_profile(&phys_mults, &magic_mults);
            let phys_override = if phys_profile != magic_profile
                && profile_diverges(&magic_profile, &phys_mults, &magic_mults)
            {
                Some(phys_profile)
            } else {
                None
            };
            ComputedCreature {
                raw,
                magic_mults,
                phys_mults,
                magic_profile,
                phys_override,
            }
        })
        .collect();

    // Group combat creatures by valid CreatureType (> 0) for consensus fallbacks.
    let mut by_ct: BTreeMap<u32, Vec<&ComputedCreature<'_>>> = BTreeMap::new();
    for creature in &computed {
        if let Some(ct) = creature.raw.creature_type
            && ct > 0
        {
            by_ct.entry(ct).or_default().push(creature);
        }
    }

    let mut type_profiles: BTreeMap<u32, (String, DamageProfile, Option<DamageProfile>)> =
        BTreeMap::new();
    for (ct, members) in &by_ct {
        let magic_candidates = collect_candidates(
            members.iter().map(|m| m.magic_profile.clone()),
            members.iter().map(|m| (m.magic_mults, m.magic_mults)),
        );
        let best_magic = select_consensus_profile(&magic_candidates, |profile| {
            members
                .iter()
                .filter(|m| !profile_diverges(profile, &m.magic_mults, &m.magic_mults))
                .count()
        });

        let phys_candidates = collect_candidates(
            members
                .iter()
                .map(|m| build_profile(&m.phys_mults, &m.magic_mults)),
            members.iter().map(|m| (m.phys_mults, m.magic_mults)),
        );
        let magic_phys_cov = members
            .iter()
            .filter(|m| !profile_diverges(&best_magic, &m.phys_mults, &m.magic_mults))
            .count();
        let best_phys = select_consensus_profile(&phys_candidates, |profile| {
            members
                .iter()
                .filter(|m| !profile_diverges(profile, &m.phys_mults, &m.magic_mults))
                .count()
        });
        let best_phys_cov = members
            .iter()
            .filter(|m| !profile_diverges(&best_phys, &m.phys_mults, &m.magic_mults))
            .count();

        let min_improvement = (members.len() / 20).max(2);
        let phys_fallback =
            if best_phys != best_magic && best_phys_cov >= magic_phys_cov + min_improvement {
                Some(best_phys)
            } else {
                None
            };

        type_profiles.insert(*ct, (creature_type_name(*ct), best_magic, phys_fallback));
    }

    // Collect every referenced profile into a BTreeSet for deterministic profile indices.
    let mut profile_set: BTreeSet<DamageProfile> = BTreeSet::new();
    for (_, magic, phys) in type_profiles.values() {
        profile_set.insert(magic.clone());
        if let Some(phys_profile) = phys {
            profile_set.insert(phys_profile.clone());
        }
    }
    for creature in &computed {
        profile_set.insert(creature.magic_profile.clone());
        if let Some(phys_profile) = &creature.phys_override {
            profile_set.insert(phys_profile.clone());
        }
    }

    let profiles: Vec<DamageProfile> = profile_set.into_iter().collect();
    let profile_index: HashMap<&DamageProfile, usize> = profiles
        .iter()
        .enumerate()
        .map(|(index, profile)| (profile, index))
        .collect();

    let types: BTreeMap<u32, CreatureTypeFallback> = type_profiles
        .iter()
        .map(|(&ct, (name, magic, phys))| {
            (
                ct,
                CreatureTypeFallback {
                    name: name.clone(),
                    magic: profile_index[magic],
                    phys: phys.as_ref().map(|p| profile_index[p]),
                },
            )
        })
        .collect();

    let mut wcids = BTreeMap::new();
    let mut phys_overrides = 0;
    let mut nether_entries = 0;
    let mut flagged_entries = 0;

    for creature in &computed {
        let ct = creature.raw.creature_type.filter(|&id| id > 0);
        let phys = creature.phys_override.as_ref().map(|p| profile_index[p]);
        if phys.is_some() {
            phys_overrides += 1;
        }
        let nether = creature.raw.nether_affinity();
        if nether.is_some() {
            nether_entries += 1;
        }
        let flags = creature.raw.combat_flags();
        if !flags.is_empty() {
            flagged_entries += 1;
        }

        wcids.insert(
            creature.raw.wcid,
            CreatureWcidEntry {
                ct,
                magic: profile_index[&creature.magic_profile],
                phys,
                nether,
                flags,
            },
        );
    }

    let stats = ExportStats {
        total_creatures: raw_creatures.len(),
        combat_creatures: wcids.len(),
        creature_types: types.len(),
        unique_profiles: profiles.len(),
        phys_overrides,
        nether_entries,
        flagged_entries,
    };

    (
        CreatureWeaknessesArtifact {
            schema_version: CREATURE_WEAKNESSES_SCHEMA_VERSION,
            profiles,
            types,
            wcids,
        },
        stats,
    )
}

fn collect_candidates(
    observed: impl Iterator<Item = DamageProfile>,
    rows: impl Iterator<Item = ([f64; 7], [f64; 7])>,
) -> Vec<DamageProfile> {
    let mut set: BTreeSet<DamageProfile> = observed.collect();
    let mut normalized: [Vec<f64>; 7] = std::array::from_fn(|_| Vec::new());
    let mut resists_by_elem: [Vec<f64>; 7] = std::array::from_fn(|_| Vec::new());
    for (mults, resists) in rows {
        let max_val = mults.into_iter().fold(0.0_f64, f64::max);
        let denom = if max_val > 0.0 { max_val } else { 1.0 };
        for elem in DamageElement::ALL {
            let idx = elem.index();
            normalized[idx].push(mults[idx] / denom);
            resists_by_elem[idx].push(resists[idx]);
        }
    }
    if !normalized[0].is_empty() {
        let mut medians = [1.0; 7];
        let mut median_resists = [1.0; 7];
        for elem in DamageElement::ALL {
            let idx = elem.index();
            normalized[idx].sort_by(f64::total_cmp);
            medians[idx] = normalized[idx][normalized[idx].len() / 2];
            resists_by_elem[idx].sort_by(f64::total_cmp);
            median_resists[idx] = resists_by_elem[idx][resists_by_elem[idx].len() / 2];
        }
        set.insert(build_profile(&medians, &median_resists));
    }
    set.into_iter().collect()
}

fn select_consensus_profile(
    candidates: &[DamageProfile],
    coverage: impl Fn(&DamageProfile) -> usize,
) -> DamageProfile {
    candidates
        .iter()
        .max_by(|left, right| {
            coverage(left)
                .cmp(&coverage(right))
                // Deterministic tie-break: prefer the lexicographically smaller profile
                .then_with(|| right.cmp(left))
        })
        .cloned()
        .unwrap_or_else(|| build_profile(&[1.0; 7], &[1.0; 7]))
}

fn creature_type_name(ct: u32) -> String {
    CreatureType::from_repr(ct)
        .map(|variant| variant.to_string())
        .unwrap_or_else(|| format!("CreatureType{ct}"))
}

/// Loads all creature weenies from a live ACE World MySQL database.
pub fn load_creatures_from_mysql(database_url: &str) -> Result<Vec<RawCreature>> {
    let options = Opts::from_url(database_url).context("could not parse ACE World database URL")?;
    let mut conn = Conn::new(options).context("could not connect to ACE World database")?;

    let creature_ids: Vec<u32> = conn
        .query("SELECT class_Id FROM weenie WHERE type = 10")
        .context("failed to query creature weenie IDs")?;

    let mut creatures: HashMap<u32, RawCreature> = creature_ids
        .into_iter()
        .map(|wcid| (wcid, RawCreature::new(wcid)))
        .collect();

    let int_rows: Vec<(u32, u32)> = conn
        .query(
            "SELECT i.object_Id, i.value \
             FROM weenie_properties_int i \
             JOIN weenie w ON w.class_Id = i.object_Id AND w.type = 10 \
             WHERE i.type = 2",
        )
        .context("failed to query creature types")?;
    for (wcid, ct) in int_rows {
        if let Some(creature) = creatures.get_mut(&wcid) {
            creature.creature_type = Some(ct);
        }
    }

    let bool_rows: Vec<(u32, u32, u8)> = conn
        .query(
            "SELECT b.object_Id, b.type, CAST(b.value AS UNSIGNED) \
             FROM weenie_properties_bool b \
             JOIN weenie w ON w.class_Id = b.object_Id AND w.type = 10 \
             WHERE b.type IN (19, 49, 65, 66, 103)",
        )
        .context("failed to query creature bool flags")?;
    for (wcid, prop_type, value) in bool_rows {
        if let Some(creature) = creatures.get_mut(&wcid) {
            apply_bool_property(creature, prop_type, value != 0);
        }
    }

    let float_rows: Vec<(u32, u32, f64)> = conn
        .query(
            "SELECT f.object_Id, f.type, f.value \
             FROM weenie_properties_float f \
             JOIN weenie w ON w.class_Id = f.object_Id AND w.type = 10 \
             WHERE f.type IN (13, 14, 15, 16, 17, 18, 19, 64, 65, 66, 67, 68, 69, 70, 166)",
        )
        .context("failed to query creature resistance and armor floats")?;
    for (wcid, prop_type, value) in float_rows {
        if let Some(creature) = creatures.get_mut(&wcid) {
            apply_float_property(creature, prop_type, value);
        }
    }

    let body_part_rows: Vec<(u32, f64, u32)> = conn
        .query(
            "SELECT bp.object_Id, SUM(bp.base_Armor), COUNT(*) \
             FROM weenie_properties_body_part bp \
             JOIN weenie w ON w.class_Id = bp.object_Id AND w.type = 10 \
             GROUP BY bp.object_Id",
        )
        .context("failed to query creature body part armor")?;
    for (wcid, sum, count) in body_part_rows {
        if let Some(creature) = creatures.get_mut(&wcid) {
            creature.base_armor_sum = sum;
            creature.base_armor_count = count;
        }
    }

    let mut out: Vec<RawCreature> = creatures.into_values().collect();
    out.sort_by_key(|creature| creature.wcid);
    Ok(out)
}

/// Loads all creature weenies from an ACE World `.sql` dump or `.zip` containing one `.sql` file.
pub fn load_creatures_from_sql_path(path: &Path) -> Result<Vec<RawCreature>> {
    if path.extension().is_some_and(|ext| ext == "zip") {
        let file = File::open(path)
            .with_context(|| format!("failed to open SQL zip archive {}", path.display()))?;
        let mut archive = ZipArchive::new(file)
            .with_context(|| format!("failed to read SQL zip archive {}", path.display()))?;
        let sql_name = (0..archive.len())
            .find_map(|index| {
                let entry = archive.by_index(index).ok()?;
                entry
                    .name()
                    .ends_with(".sql")
                    .then(|| entry.name().to_owned())
            })
            .context("no .sql entry found in input zip archive")?;
        let entry = archive.by_name(&sql_name)?;
        parse_creatures_sql(BufReader::new(entry))
    } else {
        let file = File::open(path)
            .with_context(|| format!("failed to open SQL dump {}", path.display()))?;
        parse_creatures_sql(BufReader::new(file))
    }
}

/// Parses ACE World `INSERT INTO` statements for creature weenies and their combat properties.
pub fn parse_creatures_sql<R: BufRead>(reader: R) -> Result<Vec<RawCreature>> {
    let weenie_re = Regex::new(r"\((\d+)\s*,\s*'(?:\\.|[^'\\])*'\s*,\s*(\d+)\s*,\s*'[^']*'\)")?;
    let int_re = Regex::new(r"\((\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*,\s*(-?\d+)\s*\)")?;
    let bool_re =
        Regex::new(r"\((\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*,\s*(?:b'(\d)'|(\d)|true|false)\s*\)")?;
    let float_re = Regex::new(
        r"\((\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*,\s*([-+]?[0-9]*\.?[0-9]+(?:[eE][-+]?[0-9]+)?)\s*\)",
    )?;
    // (id, object_Id, key, d_Type, d_Val, d_Var, base_Armor, ...)
    let body_part_re = Regex::new(
        r"\(\d+\s*,\s*(\d+)\s*,\s*\d+\s*,\s*-?\d+\s*,\s*-?\d+\s*,\s*[-+]?[0-9]*\.?[0-9]+(?:[eE][-+]?[0-9]+)?\s*,\s*(-?\d+)\s*,",
    )?;

    let mut creatures: HashMap<u32, RawCreature> = HashMap::new();
    let mut creature_ids: HashSet<u32> = HashSet::new();

    for line_result in reader.lines() {
        let line = line_result?;
        let lower = line.to_ascii_lowercase();
        if lower.contains("insert into `weenie` ") {
            for caps in weenie_re.captures_iter(&line) {
                let wcid: u32 = caps[1].parse()?;
                let weenie_type: u32 = caps[2].parse()?;
                if weenie_type == WEENIE_TYPE_CREATURE {
                    creature_ids.insert(wcid);
                    creatures
                        .entry(wcid)
                        .or_insert_with(|| RawCreature::new(wcid));
                }
            }
        } else if lower.contains("insert into `weenie_properties_int` ") {
            for caps in int_re.captures_iter(&line) {
                let prop_type: u32 = caps[3].parse()?;
                if prop_type != PROP_INT_CREATURE_TYPE {
                    continue;
                }
                let wcid: u32 = caps[2].parse()?;
                let value: i64 = caps[4].parse()?;
                if let Ok(ct) = u32::try_from(value) {
                    creatures
                        .entry(wcid)
                        .or_insert_with(|| RawCreature::new(wcid))
                        .creature_type = Some(ct);
                }
            }
        } else if lower.contains("insert into `weenie_properties_bool` ") {
            for caps in bool_re.captures_iter(&line) {
                let prop_type: u32 = caps[3].parse()?;
                if !is_relevant_bool(prop_type) {
                    continue;
                }
                let wcid: u32 = caps[2].parse()?;
                let raw_bool = caps
                    .get(4)
                    .or_else(|| caps.get(5))
                    .map(|m| m.as_str() != "0")
                    .unwrap_or_else(|| caps[0].to_ascii_lowercase().contains("true"));
                let creature = creatures
                    .entry(wcid)
                    .or_insert_with(|| RawCreature::new(wcid));
                apply_bool_property(creature, prop_type, raw_bool);
            }
        } else if lower.contains("insert into `weenie_properties_float` ") {
            for caps in float_re.captures_iter(&line) {
                let prop_type: u32 = caps[3].parse()?;
                if !is_relevant_float(prop_type) {
                    continue;
                }
                let wcid: u32 = caps[2].parse()?;
                let value: f64 = caps[4].parse()?;
                let creature = creatures
                    .entry(wcid)
                    .or_insert_with(|| RawCreature::new(wcid));
                apply_float_property(creature, prop_type, value);
            }
        } else if lower.contains("insert into `weenie_properties_body_part` ") {
            for caps in body_part_re.captures_iter(&line) {
                let wcid: u32 = caps[1].parse()?;
                let base_armor: f64 = caps[2].parse()?;
                let creature = creatures
                    .entry(wcid)
                    .or_insert_with(|| RawCreature::new(wcid));
                creature.base_armor_sum += base_armor;
                creature.base_armor_count += 1;
            }
        }
    }

    creatures.retain(|wcid, _| creature_ids.contains(wcid));
    let mut out: Vec<RawCreature> = creatures.into_values().collect();
    out.sort_by_key(|creature| creature.wcid);
    Ok(out)
}

fn is_relevant_bool(prop_type: u32) -> bool {
    matches!(
        prop_type,
        PROP_BOOL_ATTACKABLE
            | PROP_BOOL_INVINCIBLE
            | PROP_BOOL_IGNORE_MAGIC_RESIST
            | PROP_BOOL_IGNORE_MAGIC_ARMOR
            | PROP_BOOL_NON_PROJECTILE_MAGIC_IMMUNE
    )
}

fn apply_bool_property(creature: &mut RawCreature, prop_type: u32, value: bool) {
    match prop_type {
        PROP_BOOL_ATTACKABLE => creature.attackable = Some(value),
        PROP_BOOL_INVINCIBLE => creature.invincible = value,
        PROP_BOOL_IGNORE_MAGIC_RESIST => creature.ignore_magic_resist = value,
        PROP_BOOL_IGNORE_MAGIC_ARMOR => creature.ignore_magic_armor = value,
        PROP_BOOL_NON_PROJECTILE_MAGIC_IMMUNE => creature.non_projectile_magic_immune = value,
        _ => {}
    }
}

fn is_relevant_float(prop_type: u32) -> bool {
    matches!(
        prop_type,
        PROP_FLOAT_ARMOR_MOD_VS_SLASH
            | PROP_FLOAT_ARMOR_MOD_VS_PIERCE
            | PROP_FLOAT_ARMOR_MOD_VS_BLUDGEON
            | PROP_FLOAT_ARMOR_MOD_VS_COLD
            | PROP_FLOAT_ARMOR_MOD_VS_FIRE
            | PROP_FLOAT_ARMOR_MOD_VS_ACID
            | PROP_FLOAT_ARMOR_MOD_VS_ELECTRIC
            | PROP_FLOAT_RESIST_SLASH
            | PROP_FLOAT_RESIST_PIERCE
            | PROP_FLOAT_RESIST_BLUDGEON
            | PROP_FLOAT_RESIST_FIRE
            | PROP_FLOAT_RESIST_COLD
            | PROP_FLOAT_RESIST_ACID
            | PROP_FLOAT_RESIST_ELECTRIC
            | PROP_FLOAT_RESIST_NETHER
    )
}

fn apply_float_property(creature: &mut RawCreature, prop_type: u32, value: f64) {
    match prop_type {
        PROP_FLOAT_RESIST_SLASH => creature.resists[DamageElement::Slash.index()] = value,
        PROP_FLOAT_RESIST_PIERCE => creature.resists[DamageElement::Pierce.index()] = value,
        PROP_FLOAT_RESIST_BLUDGEON => creature.resists[DamageElement::Bludgeon.index()] = value,
        PROP_FLOAT_RESIST_FIRE => creature.resists[DamageElement::Fire.index()] = value,
        PROP_FLOAT_RESIST_COLD => creature.resists[DamageElement::Cold.index()] = value,
        PROP_FLOAT_RESIST_ACID => creature.resists[DamageElement::Acid.index()] = value,
        PROP_FLOAT_RESIST_ELECTRIC => creature.resists[DamageElement::Electric.index()] = value,
        PROP_FLOAT_RESIST_NETHER => creature.resist_nether = value,
        PROP_FLOAT_ARMOR_MOD_VS_SLASH => creature.armor_mods[DamageElement::Slash.index()] = value,
        PROP_FLOAT_ARMOR_MOD_VS_PIERCE => {
            creature.armor_mods[DamageElement::Pierce.index()] = value
        }
        PROP_FLOAT_ARMOR_MOD_VS_BLUDGEON => {
            creature.armor_mods[DamageElement::Bludgeon.index()] = value
        }
        PROP_FLOAT_ARMOR_MOD_VS_COLD => creature.armor_mods[DamageElement::Cold.index()] = value,
        PROP_FLOAT_ARMOR_MOD_VS_FIRE => creature.armor_mods[DamageElement::Fire.index()] = value,
        PROP_FLOAT_ARMOR_MOD_VS_ACID => creature.armor_mods[DamageElement::Acid.index()] = value,
        PROP_FLOAT_ARMOR_MOD_VS_ELECTRIC => {
            creature.armor_mods[DamageElement::Electric.index()] = value
        }
        _ => {}
    }
}

/// Serializes the artifact as compact deterministic JSON (trailing newline).
pub fn serialize_artifact_json(
    artifact: &CreatureWeaknessesArtifact,
    pretty: bool,
) -> Result<Vec<u8>> {
    let mut bytes = if pretty {
        serde_json::to_vec_pretty(artifact)?
    } else {
        serde_json::to_vec(artifact)?
    };
    bytes.push(b'\n');
    Ok(bytes)
}

/// Atomically writes bytes to `output`, creating parent directories when needed.
pub fn write_atomic(output: &Path, bytes: &[u8]) -> Result<()> {
    let parent = output.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(parent) = parent {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
    }
    let dir = parent.unwrap_or_else(|| Path::new("."));
    let mut temp = NamedTempFile::new_in(dir)
        .with_context(|| format!("failed to create temporary file in {}", dir.display()))?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(output)
        .map_err(|error| error.error)
        .with_context(|| format!("failed to publish {}", output.display()))?;
    Ok(())
}

/// Atomically writes a deterministic ZIP archive containing `creature-weaknesses.json` at its root.
pub fn write_pinned_zip_atomic(zip_path: &Path, json_bytes: &[u8]) -> Result<()> {
    if json_bytes.is_empty() {
        bail!("cannot write empty creature weaknesses payload to zip");
    }
    let parent = zip_path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(parent) = parent {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
    }
    let dir = parent.unwrap_or_else(|| Path::new("."));
    let temp = NamedTempFile::new_in(dir)
        .with_context(|| format!("failed to create temporary zip in {}", dir.display()))?;
    {
        let mut zip = ZipWriter::new(temp.as_file().try_clone()?);
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .last_modified_time(DateTime::default())
            .unix_permissions(0o644);
        zip.start_file(DEFAULT_CREATURE_WEAKNESSES_FILE, options)?;
        zip.write_all(json_bytes)?;
        zip.finish()?.sync_all()?;
    }
    temp.persist(zip_path)
        .map_err(|error| error.error)
        .with_context(|| format!("failed to publish {}", zip_path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn build_profile_preserves_top_ties_and_separates_immunities() {
        // Virindi-like: 5 elements tied at 1.0, cold & electric resisted, plus one immune test
        let mut mults = [1.0; 7];
        mults[DamageElement::Cold.index()] = 0.0;
        mults[DamageElement::Electric.index()] = 0.5;
        let profile = build_profile(&mults, &mults);
        assert_eq!(
            profile.tiers,
            vec![
                vec![
                    DamageElement::Acid,
                    DamageElement::Bludgeon,
                    DamageElement::Fire,
                    DamageElement::Pierce,
                    DamageElement::Slash,
                ],
                vec![DamageElement::Electric],
            ]
        );
        assert_eq!(profile.immune, vec![DamageElement::Cold]);
    }

    #[test]
    fn build_profile_preserves_vulnerabilities_above_one_point_zero() {
        let mut mults = [1.0; 7];
        mults[DamageElement::Fire.index()] = 1.5;
        mults[DamageElement::Slash.index()] = 1.45; // within 10% of 1.5
        mults[DamageElement::Bludgeon.index()] = 1.2; // >10% above 1.0
        mults[DamageElement::Cold.index()] = 0.25;
        let profile = build_profile(&mults, &mults);
        assert_eq!(profile.tiers.len(), 3);
        assert_eq!(
            profile.tiers[0],
            vec![DamageElement::Fire, DamageElement::Slash]
        );
        assert_eq!(profile.tiers[1], vec![DamageElement::Bludgeon]);
        assert_eq!(
            profile.tiers[2],
            vec![
                DamageElement::Acid,
                DamageElement::Electric,
                DamageElement::Pierce
            ]
        );
        assert!(profile.immune.is_empty());
    }

    #[test]
    fn high_body_armor_does_not_falsely_mark_resisted_elements_as_immune() {
        let mut shadow = RawCreature::new(500);
        shadow.creature_type = Some(22);
        shadow.base_armor_sum = 400.0;
        shadow.base_armor_count = 1;
        shadow.resists[DamageElement::Fire.index()] = 1.2;
        shadow.resists[DamageElement::Acid.index()] = 0.25;
        shadow.armor_mods[DamageElement::Acid.index()] = 1.6;
        // Effective physical multiplier is ~0.0235 <= 0.05, but intrinsic resist is 0.25 (not immune).
        let (artifact, _) = project_creatures(&[shadow]);
        let entry = &artifact.wcids[&500];
        assert!(artifact.profiles[entry.magic].immune.is_empty());
        if let Some(phys_idx) = entry.phys {
            assert!(artifact.profiles[phys_idx].immune.is_empty());
        }
    }

    #[test]
    fn project_creatures_filters_non_attackable_and_emits_sparse_phys_nether_and_flags() {
        // Unattackable NPC excluded
        let mut npc = RawCreature::new(10);
        npc.attackable = Some(false);
        npc.creature_type = Some(31);

        // Player template excluded
        let mut player_tpl = RawCreature::new(1);
        player_tpl.creature_type = Some(31);

        // Default attackable (None) undead weak to fire & slash
        let mut lich = RawCreature::new(204);
        lich.creature_type = Some(14);
        lich.resists[DamageElement::Fire.index()] = 1.5;
        lich.resists[DamageElement::Slash.index()] = 1.5;
        lich.resists[DamageElement::Cold.index()] = 0.0;
        lich.resist_nether = 0.5;
        lich.non_projectile_magic_immune = true;
        lich.ignore_magic_resist = true;

        // High-AL mob where physical armor shifts optimal damage from electric to acid
        let mut banderling = RawCreature::new(1462);
        banderling.attackable = Some(true);
        banderling.creature_type = Some(2);
        banderling.resists[DamageElement::Electric.index()] = 1.2;
        banderling.resists[DamageElement::Acid.index()] = 1.0;
        banderling.base_armor_sum = 600.0;
        banderling.base_armor_count = 2; // avg AL = 300
        banderling.armor_mods[DamageElement::Electric.index()] = 2.0; // eff AL 600 -> 0.10 -> 0.12
        banderling.armor_mods[DamageElement::Acid.index()] = 0.2; // eff AL 60 -> 0.526 -> 0.526

        let (artifact, stats) = project_creatures(&[npc, player_tpl, lich, banderling]);
        assert_eq!(stats.combat_creatures, 2);
        assert!(!artifact.wcids.contains_key(&1));
        assert!(!artifact.wcids.contains_key(&10));

        let lich_entry = &artifact.wcids[&204];
        assert_eq!(lich_entry.ct, Some(14));
        assert_eq!(lich_entry.phys, None);
        assert_eq!(lich_entry.nether, Some(NetherAffinity::Resist));
        assert_eq!(
            lich_entry.flags,
            vec![
                CombatFlag::IgnoreMagicResist,
                CombatFlag::NonProjectileMagicImmune,
            ]
        );
        assert_eq!(artifact.types[&14].name, "Undead");
        assert_eq!(artifact.types[&14].magic, lich_entry.magic);

        let banderling_entry = &artifact.wcids[&1462];
        assert_eq!(banderling_entry.ct, Some(2));
        assert!(banderling_entry.phys.is_some());
        let magic_top = &artifact.profiles[banderling_entry.magic].tiers[0];
        let phys_top = &artifact.profiles[banderling_entry.phys.unwrap()].tiers[0];
        assert_eq!(magic_top, &vec![DamageElement::Electric]);
        assert_eq!(phys_top, &vec![DamageElement::Acid]);
    }

    #[test]
    fn parse_creatures_sql_reads_resists_armor_body_parts_and_bools_in_any_order() {
        // Interleave property inserts before and after `weenie` inserts to verify order independence.
        let sql = "\
INSERT INTO `weenie_properties_float` VALUES (1,204,67,1.5),(2,204,17,0.5),(3,204,166,1.25),(4,99,67,0.1);
INSERT INTO `weenie` VALUES (99,'sword',1,'2020-01-01 00:00:00');
INSERT INTO `weenie_properties_int` VALUES (1,204,2,14);
INSERT INTO `weenie_properties_bool` VALUES (1,204,19,b'1'),(2,204,103,1);
INSERT INTO `weenie_properties_body_part` VALUES (1,204,0,4,10,0.5,120,0,0,0,0,0,0,0,0,0,0),(2,204,1,4,10,0.5,80,0,0,0,0,0,0,0,0,0,0);
INSERT INTO `weenie` VALUES (204,'lich',10,'2020-01-01 00:00:00');
";
        let creatures = parse_creatures_sql(Cursor::new(sql)).unwrap();
        assert_eq!(creatures.len(), 1);
        let lich = &creatures[0];
        assert_eq!(lich.wcid, 204);
        assert_eq!(lich.creature_type, Some(14));
        assert_eq!(lich.attackable, Some(true));
        assert!(lich.non_projectile_magic_immune);
        assert_eq!(lich.resists[DamageElement::Fire.index()], 1.5);
        assert_eq!(lich.armor_mods[DamageElement::Fire.index()], 0.5);
        assert_eq!(lich.resist_nether, 1.25);
        assert!((lich.avg_base_armor() - 100.0).abs() < 1e-6);
    }

    #[test]
    fn pinned_zip_round_trip_is_deterministic() {
        let mut mob = RawCreature::new(42);
        mob.creature_type = Some(1);
        mob.resists[DamageElement::Bludgeon.index()] = 1.4;
        let (artifact, _) = project_creatures(&[mob]);
        let json = serialize_artifact_json(&artifact, false).unwrap();

        let dir = tempfile::tempdir().unwrap();
        let zip_a = dir.path().join("a.zip");
        let zip_b = dir.path().join("b.zip");
        write_pinned_zip_atomic(&zip_a, &json).unwrap();
        write_pinned_zip_atomic(&zip_b, &json).unwrap();
        assert_eq!(
            std::fs::read(&zip_a).unwrap(),
            std::fs::read(&zip_b).unwrap()
        );

        let mut archive = ZipArchive::new(File::open(&zip_a).unwrap()).unwrap();
        assert_eq!(archive.len(), 1);
        let entry = archive.by_index(0).unwrap();
        assert_eq!(entry.name(), DEFAULT_CREATURE_WEAKNESSES_FILE);
    }
}
