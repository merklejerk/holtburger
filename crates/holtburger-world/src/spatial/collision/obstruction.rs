//! Solid door obstacle collection, door cylinder ray intersection, and forward obstruction
//! diagnosis against [`WorldState`] and [`CollisionScene`].

use std::collections::HashSet;

use holtburger_common::position::WorldPosition;
use holtburger_common::properties::{
    PropertyFloat, WorldObjectExt as _, WorldObjectPropertyAccessors as _,
};
use holtburger_common::{Guid, Quaternion, Vector3};

use super::door_obstacle::AnchoredObstacleVolume;
use super::{
    CollisionQueryPolicy, CollisionScene, PathDoorObstacle, PathSolidObstacle,
    PhysicalCollisionFilter, StaticSphereSweepRequest, StaticSurfaceRayRequest,
    anchor_to_landblock, landblock_key,
};
use crate::entity::Entity;
use crate::entity_classification::{EntityClass, classify_entity};
use crate::entity_facts::EntityStorageLocation;
use crate::spatial::dynamic_index::TargetObstacleFootprint;
use crate::spatial::{EntityCollisionSnapshot, SpatialBodyId};
use crate::{EntityCollisionParticipation, RETAIL_WALKABLE_NORMAL_Z, WorldState};

/// Default horizontal avoidance radius (meters) around a non-target world portal at scale `1.0`
/// when exact posed collision bounds are unavailable (covers portal trigger sphere ~1.36–1.92m
/// plus player capsule, steering corner sway, and hallway clearance).
pub const PORTAL_HAZARD_DEFAULT_RADIUS_M: f32 = 3.5;
/// Extra lateral trigger cushion (meters) added to half a portal's posed collision AABB span so
/// full-speed `FollowPath` cornering stays well outside the portal trigger sphere.
const PORTAL_HAZARD_BOUNDS_CUSHION_M: f32 = 2.0;
/// Clamped bounds for computed portal avoidance radii (meters).
const PORTAL_HAZARD_MIN_RADIUS_M: f32 = 3.0;
const PORTAL_HAZARD_MAX_RADIUS_M: f32 = 5.0;

/// Horizontal occlusion cylinder radius (meters) approximated for a closed dynamic door at scale
/// `1.0` when exact BSP target geometry is unavailable.
pub const DYNAMIC_DOOR_RAY_RADIUS: f32 = 1.35;
/// Vertical occlusion cylinder height (meters) approximated for a closed dynamic door at scale
/// `1.0`.
pub const DYNAMIC_DOOR_RAY_HEIGHT: f32 = 3.6;
/// Fallback horizontal cylinder radius (meters) for a non-door solid entity at scale `1.0` when
/// posed collision AABB bounds are unavailable in `EntityCollisionSnapshot`.
const SOLID_ENTITY_FALLBACK_RADIUS_M: f32 = 0.5;
/// Fallback vertical cylinder height (meters) for a non-door solid entity at scale `1.0`.
const SOLID_ENTITY_FALLBACK_HEIGHT_M: f32 = 2.2;
/// Retail player capsule radius (meters) used for in-stride closed-door lookahead so walking past
/// a flush side-wall door in a corridor does not false-trigger.
const STEERING_DOOR_BODY_RADIUS_M: f32 = 0.30;
/// Tighter fallback cylinder radius (meters) for doors lacking posed `EntityCollisionSnapshot`
/// bounds during in-stride lookahead, matching `diagnose_forward_obstruction`'s corridor width.
const STEERING_DOOR_FALLBACK_RADIUS_M: f32 = 0.90;
const STEERING_DOOR_FALLBACK_CYL_PAD_M: f32 = 0.25;
const STEERING_DOOR_HEADROOM_M: f32 = 1.6;
const STEERING_DOOR_Z_MARGIN_M: f32 = 0.5;

/// Solid closed door lacking exact BSP geometry in the current `EntityCollisionSnapshot`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FallbackDoorObstacle {
    /// Door entity GUID.
    pub guid: Guid,
    /// Door world position.
    pub position: WorldPosition,
    /// Clamped default object scale (`0.5..=4.0`).
    pub scale: f32,
}

/// World-placed solid closed doors partitioned into snapshot-backed geometry vs cylinder fallback.
#[derive(Debug, Clone, Default)]
pub struct SolidDoorPartition {
    /// Door GUIDs backed by exact target geometry in the supplied `EntityCollisionSnapshot`.
    pub snapshot_guids: HashSet<Guid>,
    /// Door records needing cylinder approximation.
    pub fallback: Vec<FallbackDoorObstacle>,
}

/// Primary category of obstruction found ahead of a grounded actor along a heading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum ForwardObstructionKind {
    /// Forward ground slope is steeper than retail's walkable threshold (`normal.z < 0.664`).
    SteepSlope,
    /// A solid, closed door entity directly blocks the forward heading.
    ClosedDoor,
    /// A solid non-door world entity (creature, portal, or solid prop) blocks the forward heading.
    Entity,
    /// A whole-water landblock barrier or water boundary blocks forward travel.
    Water,
    /// Static world geometry (wall, building, rock, tree, or fence) blocks forward clearance.
    StaticObstacle,
    /// Grounded edge protection prevented stepping off a drop (`>= 1.2m` or missing floor ahead).
    EdgeDrop,
    /// Unable to isolate a single geometric obstruction along the attempted heading.
    Unknown,
}

/// Cold-path obstruction diagnosis along a heading from a grounded pose.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ForwardObstruction {
    /// Primary obstruction category along the attempted heading.
    pub kind: ForwardObstructionKind,
    /// Outward surface normal of the obstructing geometry or slope, when available.
    pub normal: Option<Vector3>,
    /// Solid entity obstructing forward travel (e.g. closed door or blocking creature), when any.
    pub blocking_entity: Option<Guid>,
}

fn clamped_entity_scale(entity: &Entity) -> f32 {
    entity
        .get_float_prop(PropertyFloat::DefaultScale)
        .unwrap_or(1.0)
        .clamp(0.5, 4.0) as f32
}

impl Entity {
    /// Returns `true` when this entity currently participates as a non-missile solid movement
    /// blocker (ignoring storage/placement).
    pub fn is_solid_non_missile(&self) -> bool {
        let dynamic_collision = self.physics.effective().dynamic_collision;
        !dynamic_collision.missile
            && dynamic_collision.target == EntityCollisionParticipation::Solid
    }

    /// Returns the authoritative live open/closed state (`Some(!is_solid_non_missile())`) for a
    /// world-placed door, or `None` for non-door or contained/wielded entities.
    ///
    /// Retail AC does not broadcast `PropertyBool::Open` until appraisal and does not re-broadcast
    /// it when a door opens or closes remotely; live dynamic collision (`PhysicsState::ETHEREAL`
    /// clearing solid collision) is the authoritative open/closed signal on world doors.
    pub fn live_world_door_is_open(&self) -> Option<bool> {
        let placed_in_world = !self.position.landblock_id.is_null()
            && self.container_id().is_none()
            && self.wielder_id().is_none();
        (placed_in_world && classify_entity(self) == EntityClass::Door)
            .then(|| !self.is_solid_non_missile())
    }
}

impl WorldState {
    fn entity_is_world_placed(&self, entity: &Entity) -> bool {
        !entity.position.landblock_id.is_null()
            && self
                .client_entity_facts(entity.guid)
                .ok()
                .flatten()
                .is_none_or(|facts| matches!(facts.location, EntityStorageLocation::None))
    }

    /// Returns `true` when `entity` is placed in the world (not contained/wielded) and currently
    /// participates as a non-missile solid movement blocker.
    pub fn entity_blocks_movement(&self, entity: &Entity) -> bool {
        entity.is_solid_non_missile() && self.entity_is_world_placed(entity)
    }

    /// Partitions world-placed solid closed doors into those backed by exact BSP/setup geometry in
    /// `entity_snapshot` and those requiring the cylinder fallback.
    pub fn collect_solid_doors(
        &self,
        entity_snapshot: Option<&EntityCollisionSnapshot>,
    ) -> SolidDoorPartition {
        let mut partition = SolidDoorPartition::default();
        for entity in self.entities.iter() {
            if !self.entity_blocks_movement(entity) || classify_entity(entity) != EntityClass::Door
            {
                continue;
            }
            let in_snapshot = entity_snapshot
                .is_some_and(|snap| snap.has_selectable_target(SpatialBodyId::Entity(entity.guid)));
            if in_snapshot {
                partition.snapshot_guids.insert(entity.guid);
            } else {
                partition.fallback.push(FallbackDoorObstacle {
                    guid: entity.guid,
                    position: entity.position,
                    scale: clamped_entity_scale(entity),
                });
            }
        }
        partition
    }

    /// Collects currently visible/retained solid closed doors into [`PathDoorObstacle`] records,
    /// attaching exact posed collision AABBs from [`EntityCollisionSnapshot`] when available.
    pub fn collect_path_door_obstacles(&self) -> Vec<PathDoorObstacle> {
        let entity_snapshot = self.scene.entity_collision_snapshot().ok();
        let partition = self.collect_solid_doors(None);
        partition
            .fallback
            .into_iter()
            .map(|door| {
                let bounds = entity_snapshot
                    .as_deref()
                    .and_then(|snap| snap.target_bounds(SpatialBodyId::Entity(door.guid)));
                PathDoorObstacle {
                    guid: door.guid,
                    position: door.position,
                    radius: DYNAMIC_DOOR_RAY_RADIUS * door.scale,
                    height: DYNAMIC_DOOR_RAY_HEIGHT * door.scale,
                    bounds,
                }
            })
            .collect()
    }

    /// Collects currently visible/retained solid non-door world entities into
    /// [`PathSolidObstacle`] records, preserving upright circular cylinders for centered non-BSP
    /// targets (e.g. NPCs, vendors, pillars) and posed collision AABBs for BSP or oblong targets
    /// from [`EntityCollisionSnapshot`] when available.
    ///
    /// Includes immobile solid props (signposts, lifestones, standing stones, chests, statues,
    /// pedestals) and stationary town creatures (`Npc`, `Vendor`), while excluding closed doors
    /// (handled by [`Self::collect_path_door_obstacles`]) and mobile creatures (`Monster`,
    /// `Player`).
    pub fn collect_path_solid_obstacles(&self) -> Vec<PathSolidObstacle> {
        let entity_snapshot = self.scene.entity_collision_snapshot().ok();
        let mut obstacles = Vec::new();
        for entity in self.entities.iter() {
            if entity.guid == self.player.guid || !self.entity_blocks_movement(entity) {
                continue;
            }
            if matches!(
                classify_entity(entity),
                EntityClass::Door | EntityClass::Monster | EntityClass::Player
            ) {
                continue;
            }
            let scale = clamped_entity_scale(entity);
            let (radius, height, bounds) = match entity_snapshot.as_deref().and_then(|snap| {
                snap.target_obstacle_footprint(SpatialBodyId::Entity(entity.guid), entity.position)
            }) {
                Some(TargetObstacleFootprint::Cylinder { radius, height }) => {
                    (radius, height, None)
                }
                Some(TargetObstacleFootprint::Bounds(anchor, min, max)) => (
                    SOLID_ENTITY_FALLBACK_RADIUS_M * scale,
                    SOLID_ENTITY_FALLBACK_HEIGHT_M * scale,
                    Some((anchor, min, max)),
                ),
                None => (
                    SOLID_ENTITY_FALLBACK_RADIUS_M * scale,
                    SOLID_ENTITY_FALLBACK_HEIGHT_M * scale,
                    None,
                ),
            };
            obstacles.push(PathSolidObstacle {
                position: entity.position,
                radius,
                height,
                bounds,
            });
        }
        obstacles
    }

    /// Collects world-placed collision-reporting portals as `(position, radius)` avoidance
    /// hazards for pathfinding so routes stay clear of adjacent portal triggers.
    pub fn collect_path_portal_hazards(&self) -> Vec<(WorldPosition, f32)> {
        let entity_snapshot = self.scene.entity_collision_snapshot().ok();
        let mut hazards = Vec::new();
        for entity in self.entities.iter() {
            if !self.entity_is_world_placed(entity)
                || classify_entity(entity) != EntityClass::Portal
                || !entity.physics.effective().reporting.enabled
            {
                continue;
            }
            let scale = clamped_entity_scale(entity);
            let raw_radius = entity_snapshot
                .as_deref()
                .and_then(|snap| snap.target_bounds(SpatialBodyId::Entity(entity.guid)))
                .map_or(PORTAL_HAZARD_DEFAULT_RADIUS_M * scale, |(_, bmin, bmax)| {
                    let half_span = 0.5 * (bmax.x - bmin.x).abs().max((bmax.y - bmin.y).abs());
                    half_span + PORTAL_HAZARD_BOUNDS_CUSHION_M
                });
            let radius = raw_radius.clamp(PORTAL_HAZARD_MIN_RADIUS_M, PORTAL_HAZARD_MAX_RADIUS_M);
            hazards.push((entity.position, radius));
        }
        hazards
    }

    /// Checks whether any currently solid world-placed closed door intersects the upcoming travel
    /// segment `from -> to`, clamped horizontally to `max_lookahead_m`.
    ///
    /// Uses posed `EntityCollisionSnapshot::target_bounds` padded by retail's `0.30m` capsule
    /// radius (with a tighter corridor cylinder fallback when bounds are absent) and honors
    /// [`AnchoredObstacleVolume::blocks_segment`]'s outward-motion escape so walking past or away
    /// from a closed side-wall door never false-triggers.
    pub fn find_blocking_door_on_segment(
        &self,
        from: WorldPosition,
        to: WorldPosition,
        max_lookahead_m: f32,
    ) -> Option<ForwardObstruction> {
        if from.landblock_id.is_null()
            || to.landblock_id.is_null()
            || !max_lookahead_m.is_finite()
            || max_lookahead_m <= 0.0
        {
            return None;
        }
        let indoors = from.is_indoors();
        if indoors != to.is_indoors() {
            return None;
        }
        let anchor = landblock_key(from.landblock_id);
        let to_owner = landblock_key(to.landblock_id);
        if indoors && to_owner != anchor {
            return None;
        }
        let a = from.coords;
        let raw_b = anchor_to_landblock(to.coords, to_owner, anchor);
        let delta = raw_b - a;
        let horiz = delta.x.hypot(delta.y);
        if !horiz.is_finite() || horiz <= 1e-3 {
            return None;
        }
        let t = (max_lookahead_m / horiz).min(1.0);
        let b = a + delta * t;

        // Lazily fetch the collision snapshot only if at least one solid door exists in PVS.
        let mut entity_snapshot: Option<Option<std::sync::Arc<EntityCollisionSnapshot>>> = None;
        let mut best: Option<(f32, Guid, Vector3)> = None;

        for entity in self.entities.iter() {
            if entity.guid == self.player.guid
                || !self.entity_blocks_movement(entity)
                || classify_entity(entity) != EntityClass::Door
                || entity.position.is_indoors() != indoors
            {
                continue;
            }
            if indoors && landblock_key(entity.position.landblock_id) != anchor {
                continue;
            }
            let snapshot =
                entity_snapshot.get_or_insert_with(|| self.scene.entity_collision_snapshot().ok());
            let bounds = snapshot
                .as_deref()
                .and_then(|snap| snap.target_bounds(SpatialBodyId::Entity(entity.guid)));
            let scale = clamped_entity_scale(entity);
            let Some(volume) = AnchoredObstacleVolume::from_raw(
                entity.position,
                STEERING_DOOR_FALLBACK_RADIUS_M * scale,
                DYNAMIC_DOOR_RAY_HEIGHT * scale,
                bounds,
                anchor,
                indoors,
            ) else {
                continue;
            };
            if !volume.blocks_segment(
                a,
                b,
                STEERING_DOOR_BODY_RADIUS_M,
                STEERING_DOOR_FALLBACK_CYL_PAD_M,
                STEERING_DOOR_HEADROOM_M,
                STEERING_DOOR_Z_MARGIN_M,
            ) {
                continue;
            }
            let dist = volume.horizontal_distance_2d(a.x, a.y);
            if best.is_none_or(|(best_d, ..)| dist < best_d) {
                let (cx, cy) = if let Some((bmin, bmax)) = volume.bounds {
                    (a.x.clamp(bmin.x, bmax.x), a.y.clamp(bmin.y, bmax.y))
                } else {
                    (volume.pos.x, volume.pos.y)
                };
                let ox = a.x - cx;
                let oy = a.y - cy;
                let olen = ox.hypot(oy);
                let outward = if olen > 1e-4 {
                    Vector3::new(ox / olen, oy / olen, 0.0)
                } else {
                    Vector3::new(-delta.x / horiz, -delta.y / horiz, 0.0)
                };
                best = Some((dist, entity.guid, outward));
            }
        }

        best.map(|(_, guid, normal)| ForwardObstruction {
            kind: ForwardObstructionKind::ClosedDoor,
            normal: Some(normal),
            blocking_entity: Some(guid),
        })
    }
}

/// Intersects a finite ray `(origin, dir, max_dist)` against a vertical cylinder centered at
/// `base` with horizontal `radius` and vertical span `[base.z - 0.1, base.z + height]`.
/// Returns `(hit_distance, outward_normal)` for the nearest valid entry hit in `(0.05, max_dist]`.
pub fn ray_intersects_vertical_cylinder(
    origin: Vector3,
    dir: Vector3,
    max_dist: f32,
    base: Vector3,
    radius: f32,
    height: f32,
) -> Option<(f32, Vector3)> {
    let ox = origin.x - base.x;
    let oy = origin.y - base.y;
    let a = dir.x * dir.x + dir.y * dir.y;
    if a <= 1e-8 {
        return None;
    }
    let b = 2.0 * (ox * dir.x + oy * dir.y);
    let c = ox * ox + oy * oy - radius * radius;
    let disc = b * b - 4.0 * a * c;
    if disc < 0.0 {
        return None;
    }
    let sqrt_disc = disc.sqrt();
    let t0 = (-b - sqrt_disc) / (2.0 * a);
    let t1 = (-b + sqrt_disc) / (2.0 * a);
    for t in [t0, t1] {
        if t <= 0.05 || t > max_dist {
            continue;
        }
        let z = origin.z + t * dir.z;
        if z < base.z - 0.1 || z > base.z + height {
            continue;
        }
        let hx = origin.x + t * dir.x - base.x;
        let hy = origin.y + t * dir.y - base.y;
        let len = (hx * hx + hy * hy).sqrt();
        let normal = if len > 1e-5 {
            Vector3::new(hx / len, hy / len, 0.0)
        } else {
            Vector3::new(-dir.x, -dir.y, 0.0).normalize()
        };
        return Some((t, normal));
    }
    None
}

/// Cold-path forward obstruction diagnosis run when grounded travel stalls along `heading`.
///
/// Probes solid dynamic entities, a short waist-height static sphere sweep, and a step-ahead
/// ground probe along `heading` so the hot physics loop pays zero diagnostic overhead.
pub fn diagnose_forward_obstruction(
    world: &WorldState,
    scene: &CollisionScene,
    pose: WorldPosition,
    heading: f32,
) -> ForwardObstruction {
    let unknown = ForwardObstruction {
        kind: ForwardObstructionKind::Unknown,
        normal: None,
        blocking_entity: None,
    };
    if pose.landblock_id.is_null() || !heading.is_finite() {
        return unknown;
    }
    let raw_forward = Quaternion::from_heading(heading).rotate_vector(Vector3::new(0.0, 1.0, 0.0));
    let xy_len = raw_forward.x.hypot(raw_forward.y);
    if !xy_len.is_finite() || xy_len < 1e-4 {
        return unknown;
    }
    let forward = Vector3::new(raw_forward.x / xy_len, raw_forward.y / xy_len, 0.0);
    let anchor = landblock_key(pose.landblock_id);
    let previous_cell = (!pose.is_outdoor_frame()).then_some(pose.landblock_id);

    // 1. Check for a solid world entity (closed door, creature, prop) directly ahead.
    // Prefer posed collision AABBs from `EntityCollisionSnapshot` so off-center impacts against
    // wide archway doors or large props are attributed accurately; fall back to an origin-centered
    // cylinder check when posed collision geometry is unavailable.
    let player_global = pose.global_coords();
    let entity_snapshot = world.scene.entity_collision_snapshot().ok();
    let mut best_entity: Option<(f32, Guid, bool, Vector3)> = None;
    for entity in world.entities.iter() {
        if entity.guid == world.player.guid || !world.entity_blocks_movement(entity) {
            continue;
        }
        let scale = clamped_entity_scale(entity);
        let max_probe_dist = 2.2 * scale.max(1.0);
        let hit = if let Some((bounds_anchor, bmin, bmax)) = entity_snapshot
            .as_deref()
            .and_then(|snap| snap.target_bounds(SpatialBodyId::Entity(entity.guid)))
        {
            let global_min = WorldPosition {
                landblock_id: bounds_anchor,
                coords: bmin,
                rotation: Quaternion::identity(),
            }
            .global_coords();
            let global_max = WorldPosition {
                landblock_id: bounds_anchor,
                coords: bmax,
                rotation: Quaternion::identity(),
            }
            .global_coords();
            probe_entity_aabb_ahead(
                player_global,
                forward,
                max_probe_dist,
                global_min,
                global_max,
            )
        } else {
            let delta = entity.position.global_coords() - player_global;
            let forward_dist = delta.x * forward.x + delta.y * forward.y;
            let perp_dist = (delta.x * forward.y - delta.y * forward.x).abs();
            if delta.z.abs() > 2.5 * scale
                || forward_dist <= 0.05
                || forward_dist > max_probe_dist
                || perp_dist > 1.0 * scale
            {
                None
            } else {
                let horiz_len = delta.x.hypot(delta.y).max(1e-4);
                let outward = Vector3::new(-delta.x / horiz_len, -delta.y / horiz_len, 0.0);
                Some((forward_dist, outward))
            }
        };
        let Some((hit_dist, outward)) = hit else {
            continue;
        };
        let is_door = classify_entity(entity) == EntityClass::Door;
        if best_entity.is_none_or(|(best_d, ..)| hit_dist < best_d) {
            best_entity = Some((hit_dist, entity.guid, is_door, outward));
        }
    }

    // 2. Dual-sphere static sweeps matching retail's lower (waist) and upper (head/shoulder)
    //    player collision spheres (covering z in ~0.04..1.77m at 0.44m radius) so low lintels,
    //    tent roofs, and lateral wall grazes are diagnosed instead of falling through to `Unknown`.
    const SWEEP_LENGTH_M: f32 = 1.6;
    const SWEEP_RADIUS_M: f32 = 0.44;
    const LOWER_SWEEP_LIFT_M: f32 = 0.48;
    const UPPER_SWEEP_LIFT_M: f32 = 1.32;
    let mut static_hit: Option<(f32, ForwardObstructionKind, Vector3)> = None;
    for (lift_m, ignore_walkable_floor) in [(LOWER_SWEEP_LIFT_M, true), (UPPER_SWEEP_LIFT_M, false)]
    {
        let sweep_req = StaticSphereSweepRequest {
            anchor,
            start: pose.coords + Vector3::new(0.0, 0.0, lift_m),
            displacement: forward * SWEEP_LENGTH_M,
            previous_cell,
            radius: SWEEP_RADIUS_M,
            filter: PhysicalCollisionFilter::ALL,
        };
        let candidate = scene
            .sweep_static_sphere_with_policy(sweep_req, CollisionQueryPolicy::AllowUncoveredQuery)
            .ok()
            .and_then(|query| query.value)
            .and_then(|hit| {
                // On the lower body sphere, a walkable upward floor/ramp ahead is ground contact,
                // not a blocking obstacle.
                if ignore_walkable_floor && hit.normal.z >= RETAIL_WALKABLE_NORMAL_Z {
                    return None;
                }
                let hit_dist = hit.time_of_impact * SWEEP_LENGTH_M;
                let past_hit = pose.coords + forward * (hit_dist + 0.5);
                let kind = if previous_cell.is_none()
                    && scene
                        .sample_outdoor_terrain_point(anchor, past_hit)
                        .is_some_and(|sample| sample.entirely_water_landblock)
                {
                    ForwardObstructionKind::Water
                } else if hit.normal.z > 0.05 && hit.normal.z < RETAIL_WALKABLE_NORMAL_Z {
                    ForwardObstructionKind::SteepSlope
                } else {
                    ForwardObstructionKind::StaticObstacle
                };
                Some((hit_dist, kind, hit.normal))
            });
        if let Some(hit) = candidate
            && static_hit.is_none_or(|best| hit.0 < best.0)
        {
            static_hit = Some(hit);
        }
    }

    // Prefer a closed door sitting flush inside a static doorway arch, or any nearer solid entity.
    if let Some((entity_dist, guid, is_door, outward)) = best_entity {
        let entity_wins = match static_hit {
            None => true,
            Some((static_dist, ..)) => {
                if is_door {
                    entity_dist <= static_dist + 0.35
                } else {
                    entity_dist < static_dist
                }
            }
        };
        if entity_wins {
            return ForwardObstruction {
                kind: if is_door {
                    ForwardObstructionKind::ClosedDoor
                } else {
                    ForwardObstructionKind::Entity
                },
                normal: Some(outward),
                blocking_entity: Some(guid),
            };
        }
    }

    if let Some((_, kind, normal)) = static_hit {
        return ForwardObstruction {
            kind,
            normal: Some(normal),
            blocking_entity: None,
        };
    }

    // 3. Forward body sweeps were clear: probe a small forward fan (straight ahead at 0.9m and
    //    0.45m, plus +/-30 deg diagonals at 0.85m) for grounded edge-protection snags (steep
    //    downhill/uphill face, >= 1.2m drop-off, or whole-water landblock boundary). Cast the
    //    downward static ray first so elevated outdoor decks/piers over water or steep banks are
    //    diagnosed against the deck/edge drop rather than raw terrain underneath.
    const EDGE_DROP_THRESHOLD_M: f32 = 1.2;
    const FAN_COS: f32 = 0.866_025_4; // cos(30 deg)
    const FAN_SIN: f32 = 0.5; // sin(30 deg)
    let left_dir = Vector3::new(
        forward.x * FAN_COS - forward.y * FAN_SIN,
        forward.x * FAN_SIN + forward.y * FAN_COS,
        0.0,
    );
    let right_dir = Vector3::new(
        forward.x * FAN_COS + forward.y * FAN_SIN,
        -forward.x * FAN_SIN + forward.y * FAN_COS,
        0.0,
    );
    let probe_offsets = [
        forward * 0.9,
        forward * 0.45,
        left_dir * 0.85,
        right_dir * 0.85,
    ];
    for offset in probe_offsets {
        let ahead = pose.coords + offset;
        let ahead_terrain = previous_cell
            .is_none()
            .then(|| scene.sample_outdoor_terrain_point(anchor, ahead))
            .flatten();

        let ground_ray = StaticSurfaceRayRequest {
            anchor,
            start: ahead + Vector3::new(0.0, 0.0, 1.0),
            direction: Vector3::new(0.0, 0.0, -1.0),
            maximum_distance: 6.0,
            previous_cell,
            filter: PhysicalCollisionFilter::ALL,
        };
        if let Ok(query) = scene.cast_static_surface_ray_with_policy(
            ground_ray,
            CollisionQueryPolicy::AllowUncoveredQuery,
        ) {
            if let Some(hit) = query.value {
                if hit.normal.z < RETAIL_WALKABLE_NORMAL_Z {
                    return ForwardObstruction {
                        kind: ForwardObstructionKind::SteepSlope,
                        normal: Some(hit.normal),
                        blocking_entity: None,
                    };
                }
                if pose.coords.z - hit.point.z >= EDGE_DROP_THRESHOLD_M {
                    return ForwardObstruction {
                        kind: ForwardObstructionKind::EdgeDrop,
                        normal: Some(hit.normal),
                        blocking_entity: None,
                    };
                }
                if let Some(sample) = ahead_terrain
                    && hit.point.z <= sample.z + 0.25
                {
                    if sample.entirely_water_landblock {
                        return ForwardObstruction {
                            kind: ForwardObstructionKind::Water,
                            normal: Some(Vector3::new(-forward.x, -forward.y, 0.0)),
                            blocking_entity: None,
                        };
                    }
                    if sample.normal.z < RETAIL_WALKABLE_NORMAL_Z {
                        return ForwardObstruction {
                            kind: ForwardObstructionKind::SteepSlope,
                            normal: Some(sample.normal),
                            blocking_entity: None,
                        };
                    }
                }
            } else if query.unavailable_owner.is_none() {
                return ForwardObstruction {
                    kind: ForwardObstructionKind::EdgeDrop,
                    normal: None,
                    blocking_entity: None,
                };
            }
        }
    }

    unknown
}

/// Tests whether moving from `player_global` along unit horizontal `forward` up to
/// `max_probe_dist` hits a solid entity's posed global AABB `[bounds_min, bounds_max]` expanded
/// laterally by player capsule radius (`0.35m`).
///
/// Returns `(hit_distance, outward_normal)` for the nearest forward impact, or `None` if
/// vertically disjoint, outside the forward probe, or if the player is standing flush against the
/// box and heading away from it.
fn probe_entity_aabb_ahead(
    player_global: Vector3,
    forward: Vector3,
    max_probe_dist: f32,
    bounds_min: Vector3,
    bounds_max: Vector3,
) -> Option<(f32, Vector3)> {
    const PLAYER_CAPSULE_HEIGHT_M: f32 = 1.6;
    const VERTICAL_MARGIN_M: f32 = 0.3;
    const LATERAL_PAD_M: f32 = 0.35;

    if player_global.z + PLAYER_CAPSULE_HEIGHT_M < bounds_min.z - VERTICAL_MARGIN_M
        || player_global.z > bounds_max.z + VERTICAL_MARGIN_M
    {
        return None;
    }

    let cx = player_global.x.clamp(bounds_min.x, bounds_max.x);
    let cy = player_global.y.clamp(bounds_min.y, bounds_max.y);
    let to_box_x = cx - player_global.x;
    let to_box_y = cy - player_global.y;
    let outside_dist_sq = to_box_x * to_box_x + to_box_y * to_box_y;
    if outside_dist_sq > 1e-6 && to_box_x * forward.x + to_box_y * forward.y <= 0.0 {
        return None;
    }

    let mut t_min = f32::NEG_INFINITY;
    let mut t_max = f32::INFINITY;
    let mut enter_normal = Vector3::new(-forward.x, -forward.y, 0.0);
    for (p0, d, lo, hi, neg_n, pos_n) in [
        (
            player_global.x,
            forward.x,
            bounds_min.x - LATERAL_PAD_M,
            bounds_max.x + LATERAL_PAD_M,
            Vector3::new(-1.0, 0.0, 0.0),
            Vector3::new(1.0, 0.0, 0.0),
        ),
        (
            player_global.y,
            forward.y,
            bounds_min.y - LATERAL_PAD_M,
            bounds_max.y + LATERAL_PAD_M,
            Vector3::new(0.0, -1.0, 0.0),
            Vector3::new(0.0, 1.0, 0.0),
        ),
    ] {
        if d.abs() < 1e-8 {
            if p0 < lo || p0 > hi {
                return None;
            }
        } else {
            let inv = 1.0 / d;
            let t0 = (lo - p0) * inv;
            let t1 = (hi - p0) * inv;
            let (t_lo, t_hi, n_lo) = if t0 <= t1 {
                (t0, t1, neg_n)
            } else {
                (t1, t0, pos_n)
            };
            if t_lo > t_min {
                t_min = t_lo;
                enter_normal = n_lo;
            }
            t_max = t_max.min(t_hi);
        }
    }

    if t_min > t_max || t_max <= 0.05 || t_min > max_probe_dist {
        return None;
    }
    if t_min >= 0.0 {
        Some((t_min, enter_normal))
    } else {
        let len = outside_dist_sq.sqrt();
        let outward = if len > 1e-4 {
            Vector3::new(-to_box_x / len, -to_box_y / len, 0.0)
        } else {
            Vector3::new(-forward.x, -forward.y, 0.0)
        };
        Some((0.0, outward))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use holtburger_common::properties::{ObjectDescriptionFlag, PhysicsState};
    use holtburger_content::{
        LandblockCollisionAsset, LandblockTerrain, TERRAIN_CELL_METERS, TERRAIN_GRID_CELLS,
        TerrainCellDiagonals, TerrainCollisionSurface,
    };

    fn build_outdoor_scene(
        owner: Guid,
        heights: Vec<f32>,
        terrain_samples: Vec<u16>,
    ) -> CollisionScene {
        let side = TERRAIN_GRID_CELLS + 1;
        let terrain = TerrainCollisionSurface::from_terrain(&LandblockTerrain {
            grid_size: side,
            tile_size: TERRAIN_CELL_METERS,
            height_indices: vec![0; side * side],
            heights,
            terrain_samples,
            cell_diagonals: TerrainCellDiagonals::for_landblock(owner.0),
        })
        .unwrap();
        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain,
                static_geometry: Default::default(),
            })
            .unwrap();
        scene
    }

    #[test]
    fn ray_intersects_vertical_cylinder_detects_blocking_door_and_skips_miss() {
        let door_base = Vector3::new(10.0, 0.0, 0.0);
        let dir_x = Vector3::new(1.0, 0.0, 0.0);
        let hit = ray_intersects_vertical_cylinder(
            Vector3::new(0.0, 0.0, 1.2),
            dir_x,
            20.0,
            door_base,
            DYNAMIC_DOOR_RAY_RADIUS,
            DYNAMIC_DOOR_RAY_HEIGHT,
        );
        let (t, normal) = hit.expect("ray through closed door should hit");
        assert!((t - (10.0 - DYNAMIC_DOOR_RAY_RADIUS)).abs() < 1e-4);
        assert!((normal.x - (-1.0)).abs() < 1e-4);

        assert!(
            ray_intersects_vertical_cylinder(
                Vector3::new(0.0, 0.0, 5.0),
                dir_x,
                20.0,
                door_base,
                DYNAMIC_DOOR_RAY_RADIUS,
                DYNAMIC_DOOR_RAY_HEIGHT,
            )
            .is_none()
        );
        assert!(
            ray_intersects_vertical_cylinder(
                Vector3::new(0.0, 0.0, 1.2),
                dir_x,
                5.0,
                door_base,
                DYNAMIC_DOOR_RAY_RADIUS,
                DYNAMIC_DOOR_RAY_HEIGHT,
            )
            .is_none()
        );
    }

    #[test]
    fn diagnose_forward_obstruction_classifies_door_steep_slope_and_water() {
        let owner = Guid(0x0101_ffff);
        let side = TERRAIN_GRID_CELLS + 1;

        let mut world = WorldState::synthetic();
        let player_guid = Guid(0x5000_0001);
        world.player.guid = player_guid;
        let player_pose = WorldPosition {
            landblock_id: Guid(0x0101_0001),
            coords: Vector3::new(10.0, 0.0, 0.0),
            rotation: Quaternion::identity(),
        };
        world.add_entity(Entity::new(player_guid, "Runner".into(), player_pose));

        // 1. Closed solid door directly East of the player.
        let door_guid = Guid(0x8000_0001);
        let mut door = Entity::new(
            door_guid,
            "Heavy Door".into(),
            WorldPosition {
                landblock_id: Guid(0x0101_0001),
                coords: Vector3::new(11.2, 0.0, 0.0),
                rotation: Quaternion::identity(),
            },
        );
        door.flags = ObjectDescriptionFlag::DOOR;
        door.physics = crate::EntityPhysicsRuntimeState::reconciled(
            crate::resolve_effective_entity_physics_state(PhysicsState::empty()),
        );
        world.add_entity(door);
        let flat_scene = build_outdoor_scene(owner, vec![0.0; side * side], vec![0; side * side]);
        let door_diag =
            diagnose_forward_obstruction(&world, &flat_scene, player_pose, std::f32::consts::PI);
        assert_eq!(door_diag.kind, ForwardObstructionKind::ClosedDoor);
        assert_eq!(door_diag.blocking_entity, Some(door_guid));

        // 2. Steep cliff rising East across x >= 24m (48m rise over 24m tile -> normal.z ~0.45).
        world.remove_entity(door_guid);
        let mut cliff_heights = vec![0.0; side * side];
        for row in 0..side {
            for col in 1..side {
                cliff_heights[row * side + col] = (col as f32) * 48.0;
            }
        }
        let cliff_scene = build_outdoor_scene(owner, cliff_heights, vec![0; side * side]);
        let cliff_pose = WorldPosition {
            landblock_id: Guid(0x0101_0001),
            coords: Vector3::new(23.5, 12.0, 47.0),
            rotation: Quaternion::from_heading(std::f32::consts::PI),
        };
        let slope_diag =
            diagnose_forward_obstruction(&world, &cliff_scene, cliff_pose, std::f32::consts::PI);
        assert_eq!(slope_diag.kind, ForwardObstructionKind::SteepSlope);
        assert!(
            slope_diag
                .normal
                .is_some_and(|n| n.z < RETAIL_WALKABLE_NORMAL_Z)
        );

        // 3. Whole-water landblock immediately East of the player's landblock seam.
        let water_owner = Guid(0x0201_ffff);
        let mut water_scene =
            build_outdoor_scene(owner, vec![0.0; side * side], vec![0; side * side]);
        let water_sample = 0x10u16 << 2;
        let water_terrain = TerrainCollisionSurface::from_terrain(&LandblockTerrain {
            grid_size: side,
            tile_size: TERRAIN_CELL_METERS,
            height_indices: vec![0; side * side],
            heights: vec![0.0; side * side],
            terrain_samples: vec![water_sample; side * side],
            cell_diagonals: TerrainCellDiagonals::for_landblock(water_owner.0),
        })
        .unwrap();
        water_scene
            .insert(LandblockCollisionAsset {
                landblock_id: water_owner.0,
                terrain: water_terrain,
                static_geometry: Default::default(),
            })
            .unwrap();
        let shore_pose = WorldPosition {
            landblock_id: Guid(0x0101_0001),
            coords: Vector3::new(191.5, 12.0, 0.0),
            rotation: Quaternion::from_heading(std::f32::consts::PI),
        };
        let water_diag =
            diagnose_forward_obstruction(&world, &water_scene, shore_pose, std::f32::consts::PI);
        assert_eq!(water_diag.kind, ForwardObstructionKind::Water);
    }

    #[test]
    fn probe_entity_aabb_ahead_detects_off_center_wide_door_and_ignores_away_heading() {
        let bmin = Vector3::new(7.8, -134.5, -24.0);
        let bmax = Vector3::new(12.2, -134.1, -20.4);
        let north = Vector3::new(0.0, 1.0, 0.0);
        let south = Vector3::new(0.0, -1.0, 0.0);
        let east = Vector3::new(1.0, 0.0, 0.0);

        let hit = probe_entity_aabb_ahead(Vector3::new(8.3, -135.2, -24.0), north, 2.2, bmin, bmax)
            .expect("off-center wide door approach should hit posed AABB");
        assert!((hit.0 - 0.35).abs() < 1e-3);
        assert!((hit.1.y + 1.0).abs() < 1e-4);

        let flush =
            probe_entity_aabb_ahead(Vector3::new(8.3, -134.7, -24.0), north, 2.2, bmin, bmax)
                .expect("flush contact heading into door should hit");
        assert!(flush.0.abs() < 1e-4);
        assert!((flush.1.y + 1.0).abs() < 1e-4);

        assert!(
            probe_entity_aabb_ahead(Vector3::new(8.3, -134.7, -24.0), south, 2.2, bmin, bmax)
                .is_none()
        );
        assert!(
            probe_entity_aabb_ahead(Vector3::new(8.3, -135.2, -24.0), east, 2.2, bmin, bmax)
                .is_none()
        );
        assert!(
            probe_entity_aabb_ahead(Vector3::new(8.3, -135.2, -18.0), north, 2.2, bmin, bmax)
                .is_none()
        );
    }

    #[test]
    fn collect_path_portal_hazards_returns_collision_reporting_world_portals() {
        let mut world = WorldState::synthetic();
        let portal_pos = WorldPosition {
            landblock_id: Guid(0x0007_0112),
            coords: Vector3::new(20.07, -53.86, -0.06),
            rotation: Quaternion::identity(),
        };
        let mut portal = Entity::new(Guid(0x7000_0001), "Portal to Xarabydun".into(), portal_pos);
        portal.flags = ObjectDescriptionFlag::PORTAL | ObjectDescriptionFlag::STUCK;
        portal.physics = crate::EntityPhysicsRuntimeState::reconciled(
            crate::resolve_effective_entity_physics_state(
                PhysicsState::ETHEREAL | PhysicsState::REPORT_COLLISIONS,
            ),
        );
        world.add_entity(portal);

        // Hidden or non-reporting portals must be excluded.
        let mut hidden_portal = Entity::new(Guid(0x7000_0002), "Hidden Portal".into(), portal_pos);
        hidden_portal.flags = ObjectDescriptionFlag::PORTAL | ObjectDescriptionFlag::STUCK;
        hidden_portal.physics = crate::EntityPhysicsRuntimeState::reconciled(
            crate::resolve_effective_entity_physics_state(
                PhysicsState::ETHEREAL | PhysicsState::REPORT_COLLISIONS | PhysicsState::HIDDEN,
            ),
        );
        world.add_entity(hidden_portal);

        let hazards = world.collect_path_portal_hazards();
        assert_eq!(hazards.len(), 1);
        assert_eq!(hazards[0].0.coords, portal_pos.coords);
        assert!((hazards[0].1 - PORTAL_HAZARD_DEFAULT_RADIUS_M).abs() < 1e-4);
    }

    #[test]
    fn collect_path_solid_obstacles_includes_solid_props_and_npcs_but_excludes_doors_and_mobs() {
        use holtburger_common::properties::{
            ItemType, PropertyInt, WorldObjectPropertyAccessorsMut,
        };

        let mut world = WorldState::synthetic();
        let pos = WorldPosition {
            landblock_id: Guid(0x8090_0013),
            coords: Vector3::new(60.16, 60.71, 124.0),
            rotation: Quaternion::identity(),
        };
        let solid_physics = crate::EntityPhysicsRuntimeState::reconciled(
            crate::resolve_effective_entity_physics_state(PhysicsState::empty()),
        );
        let ethereal_physics = crate::EntityPhysicsRuntimeState::reconciled(
            crate::resolve_effective_entity_physics_state(PhysicsState::ETHEREAL),
        );

        // Included: solid signpost (`StaticObject`).
        let mut signpost = Entity::new(Guid(0x7809_001c), "Zaikhal".into(), pos);
        signpost.flags = ObjectDescriptionFlag::STUCK;
        signpost.physics = solid_physics;
        world.add_entity(signpost);

        // Included: stationary solid vendor (`Vendor`).
        let mut vendor = Entity::new(Guid(0x7809_001d), "Merchant".into(), pos);
        vendor.flags = ObjectDescriptionFlag::VENDOR;
        vendor.set_int_prop(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
        vendor.physics = solid_physics;
        world.add_entity(vendor);

        // Excluded: closed door (`Door` — handled by `collect_path_door_obstacles`).
        let mut door = Entity::new(Guid(0x7809_001e), "Gate".into(), pos);
        door.flags = ObjectDescriptionFlag::STUCK | ObjectDescriptionFlag::DOOR;
        door.physics = solid_physics;
        world.add_entity(door);

        // Excluded: mobile monster (`Monster`).
        let mut monster = Entity::new(Guid(0x7809_001f), "Drudge".into(), pos);
        monster.flags = ObjectDescriptionFlag::ATTACKABLE;
        monster.set_int_prop(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
        monster.physics = solid_physics;
        world.add_entity(monster);

        // Excluded: ethereal non-solid prop.
        let mut ethereal = Entity::new(Guid(0x7809_0020), "Ghost Sign".into(), pos);
        ethereal.flags = ObjectDescriptionFlag::STUCK;
        ethereal.physics = ethereal_physics;
        world.add_entity(ethereal);

        let obstacles = world.collect_path_solid_obstacles();
        assert_eq!(obstacles.len(), 2);
        assert!(
            obstacles
                .iter()
                .all(|obs| (obs.radius - SOLID_ENTITY_FALLBACK_RADIUS_M).abs() < 1e-4)
        );
    }

    #[test]
    fn find_blocking_door_on_segment_catches_crossing_and_ignores_side_wall_or_open_doors() {
        let mut world = WorldState::synthetic();
        let cell = Guid(0x015E_02AF);
        let at = |x: f32, y: f32| WorldPosition {
            landblock_id: cell,
            coords: Vector3::new(x, y, 0.0),
            rotation: Quaternion::identity(),
        };
        let solid = crate::EntityPhysicsRuntimeState::reconciled(
            crate::resolve_effective_entity_physics_state(PhysicsState::empty()),
        );
        let ethereal = crate::EntityPhysicsRuntimeState::reconciled(
            crate::resolve_effective_entity_physics_state(PhysicsState::ETHEREAL),
        );

        let door_guid = Guid(0x7015_E052);
        let mut door = Entity::new(door_guid, "Door".into(), at(0.0, 5.0));
        door.flags = ObjectDescriptionFlag::STUCK | ObjectDescriptionFlag::DOOR;
        door.physics = solid;
        world.add_entity(door);

        // Segment crossing the door within 1.8m lookahead triggers ClosedDoor.
        let hit = world
            .find_blocking_door_on_segment(at(0.0, 3.3), at(0.0, 10.0), 1.8)
            .expect("crossing closed door within lookahead must trigger");
        assert_eq!(hit.kind, ForwardObstructionKind::ClosedDoor);
        assert_eq!(hit.blocking_entity, Some(door_guid));
        assert!(hit.normal.is_some_and(|n| n.y < -0.9));

        // Still far from door (3.5m away, outside 1.8m lookahead + fallback radius): clear.
        assert!(
            world
                .find_blocking_door_on_segment(at(0.0, 1.5), at(0.0, 10.0), 1.8)
                .is_none()
        );

        // Approach segment terminating cleanly before the door footprint: clear.
        assert!(
            world
                .find_blocking_door_on_segment(at(0.0, 2.0), at(0.0, 3.5), 1.8)
                .is_none()
        );

        // Passing parallel down a corridor beside a side-wall closed door (1.6m offset): clear.
        assert!(
            world
                .find_blocking_door_on_segment(at(1.6, 3.5), at(1.6, 7.0), 1.8)
                .is_none()
        );

        // Open (ethereal) door: clear.
        world.entities.get_mut(door_guid).unwrap().physics = ethereal;
        assert!(
            world
                .find_blocking_door_on_segment(at(0.0, 3.3), at(0.0, 10.0), 1.8)
                .is_none()
        );
    }

    #[test]
    fn diagnose_forward_obstruction_detects_upper_body_lintel_and_diagonal_edge_drop() {
        use holtburger_content::{LandblockColliders, PlacedCollider, StaticColliderPlacement};

        let owner = Guid(0x0101_ffff);
        let flat_terrain =
            || crate::spatial::differential_fixtures::flat_terrain_at_z(owner.0, 0.0);
        let make_quad = |verts: Vec<Vector3>, normal: Vector3| -> PlacedCollider {
            crate::spatial::differential_fixtures::make_quad_collider(
                verts,
                normal,
                StaticColliderPlacement::OutdoorExplicit { source_index: 0 },
            )
        };

        let mut world = WorldState::synthetic();
        let player_guid = Guid(0x5000_0001);
        world.player.guid = player_guid;
        let player_pose = WorldPosition {
            landblock_id: Guid(0x0101_0001),
            coords: Vector3::new(10.0, 10.0, 0.0),
            rotation: Quaternion::identity(),
        };
        world.add_entity(Entity::new(player_guid, "Runner".into(), player_pose));

        // 1. Low doorway lintel floating at z in [1.35, 2.2] ahead (North, heading 0 -> +Y):
        //    clears the old 0.55 +/- 0.35m waist sweep completely, but blocks the upper sphere!
        let lintel_wall = make_quad(
            vec![
                Vector3::new(8.0, 10.9, 1.35),
                Vector3::new(12.0, 10.9, 1.35),
                Vector3::new(12.0, 10.9, 2.2),
                Vector3::new(8.0, 10.9, 2.2),
            ],
            Vector3::new(0.0, -1.0, 0.0),
        );
        let mut lintel_scene = CollisionScene::new();
        lintel_scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: flat_terrain(),
                static_geometry: LandblockColliders::new(vec![lintel_wall], Vec::new()),
            })
            .unwrap();
        let diag = diagnose_forward_obstruction(
            &world,
            &lintel_scene,
            player_pose,
            std::f32::consts::FRAC_PI_2,
        );
        assert_eq!(
            diag.kind,
            ForwardObstructionKind::StaticObstacle,
            "upper-body doorway lintel must classify as StaticObstacle, not Unknown: {diag:?}"
        );

        // 2. Elevated ledge with a drop immediately off the +30 deg diagonal ahead:
        //    straight ahead (+Y) stays on the ledge, while left-forward drops off the cliff.
        let elevated_deck = make_quad(
            vec![
                Vector3::new(9.8, 8.0, 5.0),
                Vector3::new(14.0, 8.0, 5.0),
                Vector3::new(14.0, 14.0, 5.0),
                Vector3::new(9.8, 14.0, 5.0),
            ],
            Vector3::new(0.0, 0.0, 1.0),
        );
        let mut drop_scene = CollisionScene::new();
        drop_scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: flat_terrain(),
                static_geometry: LandblockColliders::new(vec![elevated_deck], Vec::new()),
            })
            .unwrap();
        let ledge_pose = WorldPosition {
            landblock_id: Guid(0x0101_0001),
            coords: Vector3::new(10.0, 10.0, 5.0),
            rotation: Quaternion::identity(),
        };
        let drop_diag = diagnose_forward_obstruction(
            &world,
            &drop_scene,
            ledge_pose,
            std::f32::consts::FRAC_PI_2,
        );
        assert_eq!(
            drop_diag.kind,
            ForwardObstructionKind::EdgeDrop,
            "diagonal grazing ledge drop must classify as EdgeDrop, not Unknown: {drop_diag:?}"
        );
    }
}
