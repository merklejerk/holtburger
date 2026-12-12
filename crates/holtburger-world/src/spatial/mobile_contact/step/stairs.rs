//! Grounded support queries and bounded, hard-swept stair/settle adjustments.

use super::{
    ContactBodyPath, ContactMotionSegment, ContactParticipant, HardMovement, HardTargets,
    MobileContactBody, PhysicalSphereSet, WorkingBody, accepted_prefix, sweep_body_motion,
    translated_spheres,
};
use crate::spatial::{
    CellTransitRequest, CollisionQueryError, CollisionScene, GroundState, GroundSupport,
    GroundedConfig, PlacementRequest, SpatialMembership, SupportContact, SupportRequest,
    SupportSource, bsp_query::CONTACT_EPSILON,
};
use crate::spatial::{bsp_query::SupportProbe, collision::SupportQuery};
use anyhow::Result;
use holtburger_common::{Guid, Vector3};

/// Minimum upward normal Z component for a rejected steep surface to participate in cliff-slide
/// (excludes near-vertical walls, which are already handled by hard body sweep sliding).
const MIN_CLIFF_SLIDE_NORMAL_Z: f32 = 0.05;

/// A completely proved alternative; no partial lift is published if later segments fail.
pub(super) struct StairManeuver {
    /// Final movement geometry after the supported settle.
    pub spheres: PhysicalSphereSet,
    /// Both movement spheres' domains with primary committed-cell ownership.
    pub membership: SpatialMembership,
    /// Current world or hard-entity support at the accepted pose.
    pub support: GroundSupport,
    /// Candidate-sized lift followed by timed forward travel, in application order.
    pub motion: Vec<ContactMotionSegment>,
}

/// Geometry and membership of the private stair candidate, changed together after each segment.
struct StairCursor {
    /// Pair policy and current candidate membership.
    contact: ContactParticipant,
    /// Movement spheres at the candidate position.
    spheres: PhysicalSphereSet,
}

impl StairCursor {
    fn accept(&mut self, path: &ContactBodyPath) -> Result<()> {
        let displacement = path.primary().final_point().center() - self.spheres.primary().center;
        self.spheres = translated_spheres(self.spheres, displacement)?;
        self.contact.membership = path.membership().clone();
        Ok(())
    }
}

/// Bounded downward travel and normal admission for one landing/step-down probe.
struct DescentProbe {
    /// Maximum ordinary downward settle distance.
    maximum_drop: f32,
    /// Minimum authored support normal, selected by walking versus landing policy.
    normal_threshold: f32,
}

/// Proven support plus the optional geometric adjustment used to reach it.
struct SettledSupport {
    /// Selected support source, normal, and footprint feature.
    support: GroundSupport,
    /// Accepted adjustment; absent when the candidate is already tangent.
    path: Option<Box<ContactBodyPath>>,
}

/// Whether the bounded candidate established reachable standing support.
enum SettleOutcome {
    /// A complete supported candidate, including its optional vertical adjustment.
    Supported(SettledSupport),
    /// No accepted support; carries the rejected steep surface normal when stepping onto an
    /// unwalkable slope so `try_edge_slide` can slide along the ridge contour.
    Unsupported { steep_normal: Option<Vector3> },
}

/// Footing result of a private navigation candidate, before route acceptance.
pub(super) enum NavigationFooting {
    /// Free flight or unavailable ordinary coverage preserves the incoming footing.
    Unchanged,
    /// The candidate did not establish support; edge policy decides whether to accept departure.
    /// `steep_normal` carries the rejected steep-slope normal when available for cliff sliding.
    Unsupported { steep_normal: Option<Vector3> },
    /// Accepted contact response; a real landing may finish airborne after restitution.
    Settled(GroundState),
}

/// Supported navigation origin, retained when movement must preserve footing.
pub(super) struct ProtectedFooting {
    /// Geometry and residency must be restored together when a walking candidate is rejected.
    cursor: StairCursor,
    /// Canonical root saved with the movement geometry.
    root: Vector3,
    /// Velocity before private route impacts; rejected paths cannot alter continuation.
    velocity: Vector3,
    /// Current proved support and tick-local navigation policy.
    grounded: super::GroundedContactState,
    /// Index separating already accepted work from the navigation candidate's private paths.
    motion_start: usize,
}

impl ProtectedFooting {
    pub(super) fn capture(body: &WorkingBody<'_>, movement: HardMovement) -> Option<Self> {
        let grounded = body.grounded?;
        // Crowd correction may leave residual overlap, but cannot cause a supported body to
        // fall. Timed movement uses this tick's edge policy; launches are airborne.
        let support = grounded.ground.walkable_support()?;
        // Recovery supplies controls at the stalled pose, not a geometric ledge to protect.
        if matches!(support.source, SupportSource::StationaryFall(_))
            || (matches!(movement, HardMovement::Timed(_))
                && grounded.config.edge_protection != crate::spatial::EdgeProtection::Creature)
        {
            return None;
        }
        Some(Self {
            cursor: StairCursor {
                contact: body.contact.clone(),
                spheres: body.mobile.spheres,
            },
            grounded,
            velocity: body.mobile.velocity,
            root: body.root,
            motion_start: body.motion.len(),
        })
    }

    pub(super) fn restore(&self, body: &mut WorkingBody<'_>) {
        body.contact = self.cursor.contact.clone();
        body.mobile.spheres = self.cursor.spheres;
        body.root = self.root;
        body.mobile.velocity = self.velocity;
        body.grounded = Some(self.grounded);
        body.motion.truncate(self.motion_start);
    }
}

/// Computes the horizontal barrier normal perpendicular to the 3D ridge line where a walkable
/// support plane meets a steeper unwalkable slope (retail cliff-slide behavior).
fn cliff_slide_barrier_normal(
    walkable_normal: Vector3,
    steep_normal: Vector3,
    requested: Vector3,
) -> Option<Vector3> {
    let ridge = steep_normal.cross(&walkable_normal);
    // Horizontal normal perpendicular to the ridge line (`cross(ridge, +Z)`).
    let mut barrier = Vector3::new(ridge.y, -ridge.x, 0.0);
    if barrier.length_squared() <= 1e-6 {
        barrier = Vector3::new(steep_normal.x, steep_normal.y, 0.0);
    }
    let len = barrier.length();
    if len <= 1e-6 {
        return None;
    }
    barrier = barrier * (1.0 / len);
    if requested.dot(&barrier) > 0.0 {
        barrier = barrier * -1.0;
    }
    Some(barrier)
}

/// Recovers the crossed polygon edge's inward normal when a grounded tick stepped straight off
/// interior (`SupportFeature::Surface`) footing past a precipice overhang in a single stride.
fn probe_crossed_edge_inward_normal(
    collision: &CollisionScene,
    hard: &HardTargets,
    anchor: Guid,
    start: &ProtectedFooting,
    base_mobile: MobileContactBody,
    requested: Vector3,
) -> Result<Option<Vector3>> {
    if requested.x.hypot(requested.y) <= CONTACT_EPSILON {
        return Ok(None);
    }
    let config = start.grounded.config;
    let mut lo = 0.0_f32;
    let mut hi = 1.0_f32;
    for _ in 0..5 {
        let mid = 0.5 * (lo + hi);
        let probe_spheres = translated_spheres(start.cursor.spheres, requested * mid)?;
        let probe_mobile = MobileContactBody {
            spheres: probe_spheres,
            velocity: start.velocity,
            ..base_mobile
        };
        let support = match standing_support_candidate(
            collision,
            hard,
            anchor,
            probe_mobile,
            &start.cursor.contact,
            config,
        ) {
            Ok(s) => s.filter(|s| s.normal.z >= config.walkable_normal_z),
            Err(CollisionQueryError::UnavailableOwner { .. }) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        match support {
            Some(s) => {
                if let Some(inward) = s.feature.inward_normal() {
                    return Ok(Some(inward));
                }
                lo = mid;
            }
            None => hi = mid,
        }
    }
    Ok(None)
}

/// One optional tangent route from saved footing; the navigation owner restores rejection.
/// Retail restores its saved pose before performing either a cliff slide (against a rejected
/// steep surface normal) or a precipice slide (against the crossed walkable polygon edge).
pub(super) fn try_edge_slide(
    collision: &CollisionScene,
    hard: &HardTargets,
    anchor: Guid,
    body: &mut WorkingBody<'_>,
    start: &ProtectedFooting,
    movement: HardMovement,
    steep_normal: Option<Vector3>,
) -> Result<NavigationFooting> {
    let requested = body.mobile.spheres.primary().center - start.cursor.spheres.primary().center;
    let start_support = start.grounded.ground.walkable_support();
    let slide_normal = match (steep_normal, start_support) {
        (Some(steep_n), Some(walkable)) => {
            cliff_slide_barrier_normal(walkable.normal, steep_n, requested)
        }
        _ => None,
    }
    .or_else(|| start_support.and_then(|support| support.feature.inward_normal()));
    let slide_normal = match slide_normal {
        Some(normal) => Some(normal),
        None => probe_crossed_edge_inward_normal(
            collision,
            hard,
            anchor,
            start,
            body.mobile,
            requested,
        )?,
    };
    start.restore(body);
    let Some(normal) = slide_normal else {
        return Ok(NavigationFooting::Unsupported { steep_normal });
    };
    let tangent = requested - normal * requested.dot(&normal);
    if tangent.length_squared() <= f32::EPSILON {
        return Ok(NavigationFooting::Unsupported { steep_normal });
    }
    let swept = match sweep_body_motion(
        collision,
        hard,
        anchor,
        &body.contact,
        body.mobile.spheres,
        tangent,
    ) {
        Ok(swept) => swept,
        // This is an optional route. Its absent coverage leaves the proved start intact.
        Err(CollisionQueryError::UnavailableOwner { .. }) => {
            return Ok(NavigationFooting::Unsupported { steep_normal });
        }
        Err(error) => return Err(error.into()),
    };
    let fraction = swept.hit.map_or(1.0, |hit| hit.contact().time_of_impact);
    if fraction == 0.0 {
        return Ok(NavigationFooting::Unsupported { steep_normal });
    }
    let path = swept.path;
    super::translate_to(body, &path)?;
    body.motion.push(ContactMotionSegment::Travel {
        path,
        supported: true,
        start_fraction: 0.0,
        end_fraction: fraction,
    });
    body.mobile.velocity = body.mobile.velocity - normal * body.mobile.velocity.dot(&normal);
    if let Some(hit) = swept.hit {
        body.mobile.velocity = movement.impact_velocity(body, hit.contact().normal, true);
    }
    settle_after_movement(collision, hard, anchor, body, movement)
}

/// Fan in world and pair-eligible hard shapes under one support admission contract.
fn support_candidates(
    collision: &CollisionScene,
    hard: &HardTargets,
    contact: &ContactParticipant,
    query: SupportQuery<'_>,
) -> std::result::Result<Vec<SupportContact>, CollisionQueryError> {
    let mut supports = collision.support_query(query)?;
    let SupportQuery {
        sphere: request,
        probe,
    } = query;
    let mut slot_scratch = Vec::new();
    hard.support_candidates_into(request.center, request.radius, &mut slot_scratch)?;
    for target in slot_scratch
        .iter()
        .map(|&slot| hard.resolved_slot(slot))
        .filter(|target| {
            contact.receives_response_from(&target.contact)
                && request
                    .placement
                    .intersects_reached(&target.contact.membership)
        })
    {
        for shape in target.shapes.iter() {
            crate::spatial::volume_query::visit_placed_shape_supports(
                shape,
                request.center,
                request.radius,
                probe,
                &mut |support| {
                    supports.push(SupportContact {
                        normal: support.normal,
                        height_delta: support.height_delta,
                        feature: support.feature,
                        source: SupportSource::Entity(
                            target.contact.body_id,
                            target.geometry_stamp,
                        ),
                    })
                },
            );
        }
    }
    Ok(supports)
}

pub(super) fn support_at(
    collision: &CollisionScene,
    hard: &HardTargets,
    anchor: Guid,
    mobile: MobileContactBody,
    contact: &ContactParticipant,
    config: GroundedConfig,
) -> std::result::Result<GroundState, CollisionQueryError> {
    Ok(
        match standing_support_candidate(collision, hard, anchor, mobile, contact, config)? {
            Some(support)
                if support.height_delta.abs() <= CONTACT_EPSILON
                    && mobile.velocity.dot(&support.normal) <= CONTACT_EPSILON =>
            {
                classify_support(ground_support(support), config)
            }
            _ => GroundState::Airborne,
        },
    )
}

/// Select admissible standing targets in descending `height_delta` order before testing clearance
/// or confirmation tolerance. A near lower plane cannot hide a higher unobstructed surface, while
/// callers that attempt vertical settlement can fall back to lower proved footing when an
/// overhanging wall or ceiling blocks a rising step-up candidate.
fn standing_support_candidates(
    collision: &CollisionScene,
    hard: &HardTargets,
    anchor: Guid,
    mobile: MobileContactBody,
    contact: &ContactParticipant,
    config: GroundedConfig,
) -> std::result::Result<Vec<SupportContact>, CollisionQueryError> {
    let primary = mobile.spheres.primary();
    let mut supports: Vec<SupportContact> = support_candidates(
        collision,
        hard,
        contact,
        SupportQuery {
            sphere: PlacementRequest {
                anchor,
                center: primary.center,
                radius: primary.radius,
                placement: &contact.membership,
            },
            probe: SupportProbe::Standing {
                maximum_rise: config.step_up_height,
            },
        },
    )?
    .into_iter()
    .filter(|support| {
        support.normal.z
            >= if support.height_delta > CONTACT_EPSILON {
                config.walkable_normal_z
            } else {
                config.landing_normal_z
            }
    })
    .collect();
    supports.sort_by(|a, b| b.height_delta.total_cmp(&a.height_delta));
    Ok(supports)
}

fn standing_support_candidate(
    collision: &CollisionScene,
    hard: &HardTargets,
    anchor: Guid,
    mobile: MobileContactBody,
    contact: &ContactParticipant,
    config: GroundedConfig,
) -> std::result::Result<Option<SupportContact>, CollisionQueryError> {
    Ok(
        standing_support_candidates(collision, hard, anchor, mobile, contact, config)?
            .into_iter()
            .next(),
    )
}

/// Checks whether a walkable surface exists directly beneath the body within `maximum_drop`.
/// Used by recovery validation so poses a few centimeters above clear ground unpark into active
/// physics instead of being misclassified as unsupported floating poses.
pub(super) fn has_walkable_support_within_drop(
    collision: &CollisionScene,
    hard: &HardTargets,
    anchor: Guid,
    mobile: MobileContactBody,
    contact: &ContactParticipant,
    config: GroundedConfig,
    maximum_drop: f32,
) -> std::result::Result<bool, CollisionQueryError> {
    let primary = mobile.spheres.primary();
    Ok(support_candidates(
        collision,
        hard,
        contact,
        SupportQuery {
            sphere: PlacementRequest {
                anchor,
                center: primary.center,
                radius: primary.radius,
                placement: &contact.membership,
            },
            probe: SupportProbe::Column {
                maximum_drop,
                maximum_rise: 0.0,
            },
        },
    )?
    .into_iter()
    .any(|support| support.normal.z >= config.walkable_normal_z))
}

/// Attempt terrain repair, then acquire bounded standing height before motor selection.
/// Object support recovery is swept; terrain reinsertion validates only the endpoint. Neither
/// consumes physical time or a landing/restitution event. RETAIL DIVERGENCE: terrain
/// grounding uses the vertical sphere bottom; our full-sphere clearance instead requires a
/// higher resting pose on slopes. Removing recovery while retaining that geometry strands
/// compatible authority poses airborne or rejects their arrival. Evidence: captured Old Bones
/// terrain overlap, a slope-tangent arrival, and a scaled body crossing a terrain diagonal,
/// plus synthetic slope, diagonal, ceiling, step-cap, and cell-transit fixtures; no full terrain
/// census. Recovery uses the same finite horizontal terrain footprint as standing support;
/// checking only the center polygon can leave the full sphere overlapping its neighbor.
pub(super) fn prepare_support(
    collision: &CollisionScene,
    hard: &HardTargets,
    anchor: Guid,
    body: &mut WorkingBody<'_>,
    config: GroundedConfig,
) -> Result<GroundState> {
    super::terrain::recover(collision, hard, anchor, body)?;
    let candidates =
        standing_support_candidates(collision, hard, anchor, body.mobile, &body.contact, config)?;
    for support in candidates {
        if body.mobile.velocity.dot(&support.normal) > CONTACT_EPSILON {
            continue;
        }
        if support.height_delta.abs() <= CONTACT_EPSILON {
            return Ok(classify_support(ground_support(support), config));
        }
        let mut cursor = StairCursor {
            contact: body.contact.clone(),
            spheres: body.mobile.spheres,
        };
        let SettleOutcome::Supported(settled) =
            settle_support_candidate(collision, hard, anchor, &mut cursor, support)?
        else {
            continue;
        };
        body.root =
            body.root + (cursor.spheres.primary().center - body.mobile.spheres.primary().center);
        body.mobile.spheres = cursor.spheres;
        body.contact.membership = cursor.contact.membership;
        body.mobile.velocity =
            body.mobile.velocity - support.normal * body.mobile.velocity.dot(&support.normal);
        if let Some(path) = settled.path {
            body.motion.push(ContactMotionSegment::Adjustment {
                path: *path,
                fraction: 0.0,
            });
        }
        return Ok(classify_support(settled.support, config));
    }
    Ok(GroundState::Airborne)
}

fn ground_support(support: SupportContact) -> GroundSupport {
    GroundSupport {
        normal: support.normal,
        feature: support.feature,
        source: support.source,
    }
}

fn classify_support(support: GroundSupport, config: GroundedConfig) -> GroundState {
    if support.normal.z >= config.walkable_normal_z {
        GroundState::Supported(support)
    } else {
        GroundState::Sliding(support)
    }
}

/// Evaluate candidate settlement using the standing footprint and shared impact response.
/// Geometry stays private until navigation accepts the route; footing is returned explicitly.
pub(super) fn settle_after_movement(
    collision: &CollisionScene,
    hard: &HardTargets,
    anchor: Guid,
    body: &mut WorkingBody<'_>,
    movement: HardMovement,
) -> Result<NavigationFooting> {
    let Some(grounded) = body.grounded else {
        return Ok(NavigationFooting::Unchanged);
    };
    // Keep recovered support at its exact stalled pose. Successful departure must establish
    // real support or become airborne, and launches have already released this plane.
    if body.root == body.initial_root
        && grounded
            .ground
            .walkable_support()
            .is_some_and(|support| matches!(support.source, SupportSource::StationaryFall(_)))
    {
        return Ok(NavigationFooting::Unchanged);
    }
    let walking = grounded.ground.walkable_support().is_some();
    // World-Z ascent is not departure from an uphill surface. Candidate admission
    // and the final normal check below own separation, including genuine launches.
    let config = grounded.config;
    let mut cursor = StairCursor {
        contact: body.contact.clone(),
        spheres: body.mobile.spheres,
    };
    let settled =
        match try_settle_standing_or_down(collision, hard, anchor, body, grounded, &mut cursor) {
            Ok((SettleOutcome::Supported(settled), _)) => settled,
            Ok((SettleOutcome::Unsupported { steep_normal }, rejected_steep)) => {
                return Ok(NavigationFooting::Unsupported {
                    steep_normal: steep_normal.or(rejected_steep),
                });
            }
            // An optional settle outside coverage does not invalidate already accepted movement.
            Err(error)
                if matches!(
                    error.downcast_ref::<CollisionQueryError>(),
                    Some(CollisionQueryError::UnavailableOwner { .. })
                ) =>
            {
                return Ok(NavigationFooting::Unsupported { steep_normal: None });
            }
            Err(error) => return Err(error),
        };
    let normal = settled.support.normal;
    let upward_recovery =
        cursor.spheres.primary().center.z > body.mobile.spheres.primary().center.z;
    if !walking && body.mobile.velocity.dot(&normal) > CONTACT_EPSILON {
        return Ok(NavigationFooting::Unsupported { steep_normal: None });
    }
    // A checked walking settle owns the new support plane. Remove the normal component
    // produced by sliding around an edge; a launch already left the walking state.
    if walking || upward_recovery {
        body.mobile.velocity = body.mobile.velocity - normal * body.mobile.velocity.dot(&normal);
    }
    body.root =
        body.root + (cursor.spheres.primary().center - body.mobile.spheres.primary().center);
    body.mobile.spheres = cursor.spheres;
    body.contact.membership = cursor.contact.membership;
    if !upward_recovery {
        body.mobile.velocity = movement.impact_velocity(body, normal, walking);
    }
    let ground = if body.mobile.velocity.dot(&normal) > CONTACT_EPSILON {
        GroundState::Airborne
    } else {
        classify_support(settled.support, config)
    };
    if let Some(path) = settled.path {
        body.motion.push(ContactMotionSegment::Adjustment {
            path: *path,
            fraction: 1.0,
        });
    }
    if !walking && !upward_recovery {
        // A descending settle is an accepted landing even when restitution immediately
        // makes the body airborne again. Preserve it before later ticks move the body.
        let contact = crate::spatial::StaticSphereSweepHit {
            time_of_impact: 1.0,
            normal,
        };
        let hit = match settled.support.source {
            SupportSource::World(_) | SupportSource::StationaryFall(_) => {
                crate::spatial::HardSphereSweepHit::World(contact)
            }
            SupportSource::Entity(body_id, _) => crate::spatial::HardSphereSweepHit::Entity {
                body_id,
                hit: contact,
            },
        };
        body.record_impact(hit, 1.0, anchor);
    }
    Ok(NavigationFooting::Settled(ground))
}

/// Tries admissible standing support candidates from highest to lowest before falling back to
/// downward settlement, so an overhanging wall blocking an optional step-up candidate cannot
/// discard valid footing directly beneath the body.
fn try_settle_standing_or_down(
    collision: &CollisionScene,
    hard: &HardTargets,
    anchor: Guid,
    body: &WorkingBody<'_>,
    grounded: super::GroundedContactState,
    cursor: &mut StairCursor,
) -> Result<(SettleOutcome, Option<Vector3>)> {
    let config = grounded.config;
    let walking = grounded.ground.walkable_support().is_some();
    let candidates =
        standing_support_candidates(collision, hard, anchor, body.mobile, &body.contact, config)?;
    let mut rejected_steep: Option<Vector3> = None;
    for support in candidates {
        if walking && support.normal.z < config.walkable_normal_z {
            rejected_steep.get_or_insert(support.normal);
            continue;
        }
        let mut attempt_cursor = StairCursor {
            contact: body.contact.clone(),
            spheres: body.mobile.spheres,
        };
        if let SettleOutcome::Supported(settled) =
            settle_support_candidate(collision, hard, anchor, &mut attempt_cursor, support)?
        {
            *cursor = attempt_cursor;
            return Ok((SettleOutcome::Supported(settled), rejected_steep));
        }
    }
    let descent = DescentProbe {
        maximum_drop: if walking {
            config.step_down_height
        } else {
            config.airborne_step_down_height
        },
        normal_threshold: if walking {
            config.walkable_normal_z
        } else {
            config.landing_normal_z
        },
    };
    let outcome = settle_down(collision, hard, anchor, cursor, descent)?;
    Ok((outcome, rejected_steep))
}

/// Restore nominal resting height without bypassing other hard obstacles. Exact represented
/// rest needs no movement query; a nearby support proof alone does not authorize a snap.
fn settle_support_candidate(
    collision: &CollisionScene,
    hard: &HardTargets,
    anchor: Guid,
    cursor: &mut StairCursor,
    support: SupportContact,
) -> Result<SettleOutcome> {
    let primary = cursor.spheres.primary();
    let represented_height = primary.center.z + support.height_delta;
    let displacement = Vector3::new(0.0, 0.0, represented_height - primary.center.z);
    let path = if displacement.z == 0.0 {
        None
    } else {
        let swept = sweep_body_motion(
            collision,
            hard,
            anchor,
            &cursor.contact,
            cursor.spheres,
            displacement,
        )?;
        if swept
            .hit
            .is_some_and(|hit| hit.contact().time_of_impact < 1.0)
        {
            // Already within the contact band of this surface; an overhanging wall blocking a
            // sub-epsilon vertical micro-adjustment must not discard valid footing.
            if displacement.z.abs() <= CONTACT_EPSILON {
                None
            } else {
                return Ok(SettleOutcome::Unsupported { steep_normal: None });
            }
        } else {
            cursor.accept(&swept.path)?;
            Some(Box::new(swept.path))
        }
    };
    Ok(SettleOutcome::Supported(SettledSupport {
        support: ground_support(support),
        path,
    }))
}

fn settle_down(
    collision: &CollisionScene,
    hard: &HardTargets,
    anchor: Guid,
    cursor: &mut StairCursor,
    probe: DescentProbe,
) -> Result<SettleOutcome> {
    let down = sweep_body_motion(
        collision,
        hard,
        anchor,
        &cursor.contact,
        cursor.spheres,
        Vector3::new(0.0, 0.0, -probe.maximum_drop),
    )?;
    let domains = down.path.reached_membership();
    let primary = cursor.spheres.primary();
    let all_supports = support_candidates(
        collision,
        hard,
        &cursor.contact,
        SupportRequest {
            anchor,
            center: primary.center,
            radius: primary.radius,
            maximum_drop: probe.maximum_drop,
            maximum_rise: 0.0,
            placement: domains,
        }
        .into(),
    )?;
    let Some(SupportContact {
        normal,
        source,
        height_delta,
        feature,
    }) = all_supports
        .iter()
        .copied()
        .filter(|support| support.normal.z >= probe.normal_threshold)
        .max_by(|a, b| a.height_delta.total_cmp(&b.height_delta))
    else {
        let steep_normal = all_supports
            .iter()
            .filter(|support| {
                support.normal.z > MIN_CLIFF_SLIDE_NORMAL_Z
                    && support.normal.z < probe.normal_threshold
            })
            .max_by(|a, b| a.height_delta.total_cmp(&b.height_delta))
            .map(|support| support.normal);
        return Ok(SettleOutcome::Unsupported { steep_normal });
    };
    let path = if height_delta > 0.0 {
        // The shape query's tolerance can include a tiny positive height. Upward
        // acquisition is owned by the standing target path, not this downward sweep.
        return Ok(SettleOutcome::Unsupported { steep_normal: None });
    } else if height_delta < 0.0 {
        if probe.maximum_drop == 0.0 {
            return Ok(SettleOutcome::Unsupported { steep_normal: None });
        }
        let fraction = -height_delta / probe.maximum_drop;
        if fraction > 1.0 {
            return Ok(SettleOutcome::Unsupported { steep_normal: None });
        }
        // The sweep already owns the contact band. Advancing past its hit here would
        // grant a second penetration allowance, including against unrelated geometry.
        if down
            .hit
            .is_some_and(|hit| fraction > hit.contact().time_of_impact)
        {
            return Ok(SettleOutcome::Unsupported { steep_normal: None });
        }
        // The path is normalized to the collision-limited descent, whereas the support
        // fraction still refers to the original requested drop.
        let stop_fraction = down.hit.map_or(1.0, |hit| hit.contact().time_of_impact);
        Some(Box::new(accepted_prefix(
            down.path,
            fraction / stop_fraction,
        )?))
    } else {
        None
    };
    if let Some(path) = &path {
        cursor.accept(path)?;
    }
    Ok(SettleOutcome::Supported(SettledSupport {
        support: GroundSupport {
            normal,
            source,
            feature,
        },
        path,
    }))
}

pub(super) fn try_stair_maneuver(
    collision: &CollisionScene,
    hard: &HardTargets,
    anchor: Guid,
    body: &WorkingBody<'_>,
    requested: Vector3,
    elapsed: f32,
    blocking_normal: Vector3,
) -> Result<Option<StairManeuver>> {
    let Some(grounded) = body.grounded else {
        return Ok(None);
    };
    let config = grounded.config;
    let Some(footing) = grounded.ground.walkable_support() else {
        return Ok(None);
    };
    if config.step_up_height <= 0.0
        || blocking_normal.z >= config.walkable_normal_z
        || requested.x * requested.x + requested.y * requested.y == 0.0
        || body.mobile.velocity.dot(&footing.normal) > CONTACT_EPSILON
    {
        return Ok(None);
    }
    let initial = body.mobile.spheres.primary();
    // Retail searches from its attempted check position, before geometric correction. The
    // shape query owns finite polygon admission and interpolation; ordinary tangent ascent is
    // never charged twice.
    let attempted = initial.center + requested;
    let placement = collision.transit_cell(CellTransitRequest {
        previous_cell: body.contact.membership.committed_cell(),
        anchor,
        center: attempted,
        radius: initial.radius,
    })?;
    let supports = support_candidates(
        collision,
        hard,
        &body.contact,
        SupportQuery {
            sphere: PlacementRequest {
                anchor,
                center: attempted,
                radius: initial.radius,
                placement: &placement,
            },
            probe: SupportProbe::Stair {
                height: config.step_up_height,
            },
        },
    )?;
    let Some(target) = supports
        .into_iter()
        .filter(|support| support.normal.z > config.walkable_normal_z && support.height_delta > 0.0)
        .max_by(|a, b| a.height_delta.total_cmp(&b.height_delta))
    else {
        return Ok(None);
    };
    let mut cursor = StairCursor {
        contact: body.contact.clone(),
        spheres: body.mobile.spheres,
    };
    let up = sweep_body_motion(
        collision,
        hard,
        anchor,
        &cursor.contact,
        cursor.spheres,
        Vector3::new(0.0, 0.0, target.height_delta),
    )?;
    if up.hit.is_some() {
        return Ok(None);
    }
    let up = up.path;
    cursor.accept(&up)?;
    let rise = cursor.spheres.primary().center.z - initial.center.z;
    if rise <= CONTACT_EPSILON {
        return Ok(None);
    }
    let forward = sweep_body_motion(
        collision,
        hard,
        anchor,
        &cursor.contact,
        cursor.spheres,
        requested,
    )?;
    if forward.hit.is_some() {
        return Ok(None);
    }
    cursor.accept(&forward.path)?;

    let final_rise = cursor.spheres.primary().center.z - initial.center.z;
    if final_rise <= config.minimum_stair_rise {
        return Ok(None);
    }

    let motion = vec![
        ContactMotionSegment::Adjustment {
            path: up,
            fraction: elapsed,
        },
        ContactMotionSegment::Travel {
            path: forward.path,
            supported: true,
            start_fraction: elapsed,
            end_fraction: 1.0,
        },
    ];
    Ok(Some(StairManeuver {
        spheres: cursor.spheres,
        membership: cursor.contact.membership,
        support: ground_support(target),
        motion,
    }))
}
