//! Intent-owned interpolation; only a containing endpoint may become a canonical world pose.

use crate::client::steering::NavigationStallDetail;
use anyhow::{Result, ensure};
use holtburger_common::{Guid, Quaternion, RigidTransform, Vector3, position::WorldPosition};
use holtburger_world::motion::DirectedMotionTravel;
use holtburger_world::{CollisionScene, PointPlacement};

/// Uncommitted progress through known voids, rebased whenever canonical placement changes.
/// This state never supplies world queries, packet positions, or arrival checks.
#[derive(Default)]
pub(super) struct NavigationProgress {
    interval: Option<NavigationInterval>,
    /// Last missing landblock owner and uncommitted sample that blocked advancing past
    /// `PointPlacement::Unavailable`.
    unavailable_block: Option<NavigationUnavailableBlock>,
}

#[derive(Clone, Copy)]
struct NavigationUnavailableBlock {
    owner: Guid,
    candidate: WorldPosition,
}

struct NavigationInterval {
    /// Last pose returned for canonical commitment; detects corrections independently of input.
    committed: WorldPosition,
    /// Current interpolation sample, which may lie outside all known cells.
    candidate: WorldPosition,
}

/// Exactly one translation owner: target-directed budget or authored relative displacement.
enum NavigationDisplacement {
    Target {
        travel: DirectedMotionTravel,
        /// Authored displacement supplies both its travel budget and a direction at coincidence.
        authored_delta: Vector3,
    },
    Relative(Vector3),
    /// Rate-limited pursuit with authored setup clearance, sampled before the physical collection.
    Sticky {
        target: holtburger_world::StickyBodyTarget,
        interval: f32,
    },
}

impl NavigationProgress {
    pub fn reset(&mut self) {
        self.interval = None;
        self.unavailable_block = None;
    }

    /// True while uncommitted linear interpolation is crossing a void (`Outside`) away from
    /// the last committed valid pose.
    pub fn is_in_void(&self) -> bool {
        self.interval.as_ref().is_some_and(|interval| {
            interval.candidate.landblock_id != interval.committed.landblock_id
                || interval.candidate.coords != interval.committed.coords
        })
    }

    /// Snapshot of why uncommitted `Navigation` progress has not settled, when stalled in void or
    /// blocked on missing landblock coverage.
    pub fn stall_detail(&self) -> Option<NavigationStallDetail> {
        let in_void = self.is_in_void();
        if !in_void && self.unavailable_block.is_none() {
            return None;
        }
        let unavailable_owner = self.unavailable_block.map(|block| block.owner);
        let candidate_position = self
            .unavailable_block
            .map(|block| block.candidate)
            .or_else(|| self.interval.as_ref().map(|interval| interval.candidate));
        Some(NavigationStallDetail {
            in_void,
            unavailable_owner,
            candidate_position,
        })
    }

    /// Uses the already admitted authored tick once. A server travel node supplies direction;
    /// manual/gesture motion keeps its relative root displacement without a second integrator.
    pub fn advance_authored(
        &mut self,
        scene: &CollisionScene,
        committed: WorldPosition,
        offset: RigidTransform,
        scale: f32,
        travel: Option<DirectedMotionTravel>,
    ) -> Result<Option<WorldPosition>> {
        let world_delta = committed.rotation.rotate_vector(offset.translation * scale);
        ensure!(
            world_delta.length().is_finite(),
            "navigation displacement must have finite length"
        );
        let displacement = match travel {
            Some(travel) => NavigationDisplacement::Target {
                travel,
                authored_delta: world_delta,
            },
            None => NavigationDisplacement::Relative(world_delta),
        };
        self.advance_displacement(
            scene,
            committed,
            displacement,
            committed.rotation.multiply(&offset.rotation),
        )
    }

    /// Sticky pursuit owns its translation budget independently of the playing attack's root.
    pub fn advance_sticky(
        &mut self,
        scene: &CollisionScene,
        committed: WorldPosition,
        target: holtburger_world::StickyBodyTarget,
        interval: std::time::Duration,
    ) -> Result<Option<WorldPosition>> {
        ensure!(
            target.heading.is_finite(),
            "navigation sticky heading must be finite"
        );
        self.advance_displacement(
            scene,
            committed,
            NavigationDisplacement::Sticky {
                target,
                interval: interval.as_secs_f32(),
            },
            Quaternion::from_heading(target.heading),
        )
    }

    fn advance_displacement(
        &mut self,
        scene: &CollisionScene,
        committed: WorldPosition,
        displacement: NavigationDisplacement,
        rotation: Quaternion,
    ) -> Result<Option<WorldPosition>> {
        let interval = self.interval.get_or_insert(NavigationInterval {
            committed,
            candidate: committed,
        });
        if interval.committed.landblock_id != committed.landblock_id
            || interval.committed.coords != committed.coords
        {
            interval.committed = committed;
            interval.candidate = committed;
            self.unavailable_block = None;
        }
        let mut next = interval.candidate;
        next.rotation = rotation;
        let (delta, target_hint) = match displacement {
            NavigationDisplacement::Target {
                travel,
                authored_delta,
            } => {
                let target = travel.target;
                ensure!(
                    target.landblock_id != holtburger_common::Guid::NULL,
                    "navigation destination must have a cell identity"
                );
                ensure!(
                    target.coords.length().is_finite(),
                    "navigation destination must have finite coordinates"
                );
                let remaining = target.global_coords() - next.global_coords();
                let distance = remaining.length();
                let budget = authored_delta.length();
                let delta = if distance > 0.0 {
                    let travel_distance = if travel.moving_away {
                        -budget
                    } else {
                        budget.min(distance)
                    };
                    remaining * (travel_distance / distance)
                } else if travel.moving_away {
                    // The command already chose a heading at coincidence. Retain that authored
                    // direction rather than normalizing a zero target offset and stalling.
                    authored_delta
                } else {
                    Vector3::zero()
                };
                (delta, (!travel.moving_away).then_some(target))
            }
            NavigationDisplacement::Relative(delta) => (delta, None),
            NavigationDisplacement::Sticky { target, interval } => (
                target.spatial_displacement(next, interval)?,
                Some(target.position),
            ),
        };
        next.coords = next.coords + delta;
        let accepted = match resolve_navigation_placement(scene, committed, next, target_hint)? {
            NavigationPlacementResolution::Accepted(pose) => {
                interval.committed = pose;
                interval.candidate = pose;
                self.unavailable_block = None;
                Some(pose)
            }
            NavigationPlacementResolution::Outside => {
                interval.candidate = next;
                self.unavailable_block = None;
                None
            }
            NavigationPlacementResolution::Unavailable(owner) => {
                self.unavailable_block = Some(NavigationUnavailableBlock {
                    owner,
                    candidate: next,
                });
                None
            }
        };
        Ok(accepted)
    }
}

enum NavigationPlacementResolution {
    Accepted(WorldPosition),
    Outside,
    Unavailable(Guid),
}

impl NavigationPlacementResolution {
    const fn accepted(&self) -> Option<WorldPosition> {
        match *self {
            Self::Accepted(pose) => Some(pose),
            Self::Outside | Self::Unavailable(_) => None,
        }
    }
}

fn select_point_placement(
    scene: &CollisionScene,
    placement: PointPlacement,
    committed: WorldPosition,
    target_hint: Option<WorldPosition>,
) -> NavigationPlacementResolution {
    match placement {
        PointPlacement::Unique(pose) => NavigationPlacementResolution::Accepted(pose),
        PointPlacement::Overlapping { candidates } => {
            // Multiple resident cells contain this point (for example an intermediate hallway
            // cell overlapping an unrelated stacked/adjacent cell volume). Prefer target, then
            // current cell, then direct portal adjacency from current or to target, and finally
            // a deterministic candidate rather than treating resident overlap as Unavailable.
            let selected = target_hint
                .and_then(|target| {
                    candidates
                        .iter()
                        .find(|pose| pose.landblock_id == target.landblock_id)
                })
                .or_else(|| {
                    candidates
                        .iter()
                        .find(|pose| pose.landblock_id == committed.landblock_id)
                })
                .or_else(|| {
                    candidates.iter().find(|pose| {
                        scene.cell_has_portal_to(committed.landblock_id, pose.landblock_id)
                    })
                })
                .or_else(|| {
                    target_hint.and_then(|target| {
                        candidates.iter().find(|pose| {
                            scene.cell_has_portal_to(pose.landblock_id, target.landblock_id)
                        })
                    })
                })
                .or_else(|| candidates.first())
                .copied();
            selected.map_or(
                NavigationPlacementResolution::Outside,
                NavigationPlacementResolution::Accepted,
            )
        }
        PointPlacement::Outside => NavigationPlacementResolution::Outside,
        PointPlacement::Unavailable { owner } => NavigationPlacementResolution::Unavailable(owner),
    }
}

/// Resolves a navigation step against resident cell volumes:
/// - Prefers `target_hint`, `committed`, and portal-adjacent cells on overlapping boundaries.
/// - Enters an indoor target cell once XY enters its horizontal footprint even if linear 3D
///   interpolation is still slightly below the indoor floor plane.
/// - Lifts a buried/sub-floor indoor start (`committed` outside cell containment) onto valid
///   indoor containment at `target.coords.z` rather than swimming underground through void.
/// - Retains the committed indoor elevation when linear 3D interpolation toward a slightly
///   sunk or elevated indoor target (e.g. a portal authored below the floor plane) exits the
///   containing cell volume before horizontal travel finishes.
fn resolve_navigation_placement(
    scene: &CollisionScene,
    committed: WorldPosition,
    next: WorldPosition,
    target_hint: Option<WorldPosition>,
) -> Result<NavigationPlacementResolution> {
    let initial =
        select_point_placement(scene, scene.point_placement(next)?, committed, target_hint);
    let was_outside = matches!(initial, NavigationPlacementResolution::Outside);
    let indoor_target = target_hint.filter(|t| t.is_indoors());

    // When approaching an indoor cell from outdoors (or across an elevation step), linear 3D
    // interpolation often stops below the room's floor plane and falls back to an outdoor cell
    // inside the building foundation. Once XY enters the target cell's volume at target Z, step
    // cleanly onto the indoor cell elevation.
    let mut resolved = initial.accepted();
    if let Some(target) = indoor_target
        && resolved.is_none_or(|pose| !pose.is_indoors())
        && let Some(indoor) = probe_indoor_target_entry(scene, next, target)?
    {
        resolved = Some(indoor);
    }

    // If the starting pose itself lies outside valid containment (for example sunk below a room
    // floor plane), linear 3D interpolation toward a target at floor elevation can stay below
    // every room's floor plane for the entire trip. Probe at `target.coords.z` to re-enter valid
    // indoor space immediately rather than traversing void underground.
    if resolved.is_none()
        && was_outside
        && let Some(target) = indoor_target
        && matches!(scene.point_placement(committed)?, PointPlacement::Outside)
        && let Some(lifted) = probe_indoor_elevation_recovery(scene, committed, next, target)?
    {
        resolved = Some(lifted);
    }

    // Indoor targets (notably portals) are frequently authored slightly below the EnvCell floor
    // plane (e.g. z = -0.063 on a z = 0.0 floor). Linear 3D interpolation dips below the floor
    // plane on the first step and either leaves the dungeon volume (`Outside`) or drops into the
    // outdoor terrain beneath a building. Keep advancing horizontally at the committed elevation
    // while that horizontal step remains inside a valid containing cell.
    let moved_horizontally =
        next.coords.x != committed.coords.x || next.coords.y != committed.coords.y;
    let fell_out_of_indoor_domain = committed.is_indoors()
        && indoor_target.is_some()
        && resolved.is_none_or(|pose| !pose.is_indoors());
    if moved_horizontally
        && next.coords.z != committed.coords.z
        && ((resolved.is_none() && was_outside) || fell_out_of_indoor_domain)
    {
        let horizontal = WorldPosition {
            coords: Vector3::new(next.coords.x, next.coords.y, committed.coords.z),
            ..next
        };
        if let Some(pose) = select_point_placement(
            scene,
            scene.point_placement(horizontal)?,
            committed,
            target_hint,
        )
        .accepted()
            && (!fell_out_of_indoor_domain || pose.is_indoors())
        {
            resolved = Some(pose);
        }
    }

    Ok(resolved.map_or(initial, NavigationPlacementResolution::Accepted))
}

fn reanchor_at_target_z(next: WorldPosition, target: WorldPosition) -> Option<WorldPosition> {
    let target_owner = Guid((target.landblock_id.0 & 0xffff_0000) | 0xffff);
    let mut probe = next.reanchor_to_landblock_owner(target_owner).ok()?;
    probe.coords.z = target.coords.z;
    probe.rotation = next.rotation;
    Some(probe)
}

fn probe_indoor_target_entry(
    scene: &CollisionScene,
    next: WorldPosition,
    target: WorldPosition,
) -> Result<Option<WorldPosition>> {
    let Some(probe) = reanchor_at_target_z(next, target) else {
        return Ok(None);
    };
    match scene.point_placement(probe)? {
        PointPlacement::Unique(pose) if pose.landblock_id == target.landblock_id => Ok(Some(pose)),
        PointPlacement::Overlapping { candidates } => Ok(candidates
            .into_iter()
            .find(|pose| pose.landblock_id == target.landblock_id)),
        _ => Ok(None),
    }
}

fn probe_indoor_elevation_recovery(
    scene: &CollisionScene,
    committed: WorldPosition,
    next: WorldPosition,
    target: WorldPosition,
) -> Result<Option<WorldPosition>> {
    let Some(probe) = reanchor_at_target_z(next, target) else {
        return Ok(None);
    };
    let candidate = select_point_placement(
        scene,
        scene.point_placement(probe)?,
        committed,
        Some(target),
    )
    .accepted();
    Ok(candidate.filter(WorldPosition::is_indoors))
}

#[cfg(test)]
mod tests;
