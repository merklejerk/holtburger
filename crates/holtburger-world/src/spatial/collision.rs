//! Resident static collision geometry and explicit query families.

mod cell_topology;
mod door_obstacle;
mod entity_surface_ray;
mod navmesh;
mod obstruction;
mod point_placement;
mod selection_ray;
mod solid_recovery;
mod static_sphere_sweep;
pub(super) use solid_recovery::SolidPlacementRecovery;
pub(crate) use static_sphere_sweep::{PreparedHardSphereSweep, sphere_path_touches_shape};
mod static_surface_ray;
mod surface_ray_path;
mod terrain_placement;
mod walkable_surfaces;

pub use cell_topology::{
    ClassifiedCellPortal, ClassifiedCellTopology, PortalTraversalKind, classify_cell_topology,
};
pub use door_obstacle::{PathDoorObstacle, PathSolidObstacle};
pub use entity_surface_ray::{CollisionSurfaceRayHit, EntitySurfaceRayHit};
pub use navmesh::{MAX_PATH_WAYPOINTS, PathAvoidZone, PathFailureReason, PathRequest, PathResult};
pub use obstruction::{
    DYNAMIC_DOOR_RAY_HEIGHT, DYNAMIC_DOOR_RAY_RADIUS, FallbackDoorObstacle, ForwardObstruction,
    ForwardObstructionKind, SolidDoorPartition, diagnose_forward_obstruction,
    ray_intersects_vertical_cylinder,
};
pub use point_placement::PointPlacement;
pub use selection_ray::{
    AvailableEntitySelectionCandidates, EntitySelectionCandidateResult, EntitySelectionQueryError,
    EntitySelectionRayRequest, EntitySelectionUnavailable,
};
pub use static_sphere_sweep::{
    HardEntityShape, HardSphereSweep, HardSphereSweepHit, StaticSphereSweepHit,
    StaticSphereSweepRequest,
};
pub use static_surface_ray::{StaticSurfaceRayHit, StaticSurfaceRayRequest};
pub use walkable_surfaces::{WalkableSurfacePad, WalkableSurfacesRequest, WalkableSurfacesResult};

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use holtburger_common::position::{
    MAX_OUTDOOR_LANDBLOCK_AXIS, METERS_PER_LANDBLOCK, WorldPosition, outdoor_landblock_owner_at,
};
use holtburger_common::{Guid, Vector3};
use holtburger_content::{
    CellCollisionPortal, CellCollisionPortalTarget, CellVolume, CollisionShape, LandblockColliders,
    LandblockCollisionAsset, PlacedCollider, PlacedCollisionShape, StaticColliderPlacement,
    TerrainCollisionSurfaceKind, TerrainCollisionTriangle,
};
use thiserror::Error;

use super::bsp_query::{
    SupportProbe, placed_polygon_contacts, placed_polygon_obstructions, placed_solid_contacts,
    polygon_sphere_contact,
};
use super::cell_index::{GlobalCellRange, OUTDOOR_CELL_METERS};
use super::volume_query::PreparedStaticSupport;
use super::volume_query::{placed_ball_contact, placed_cylinder_contact};
use super::{ContactMotionSegment, PhysicalCollisionExclusions, PhysicalCollisionFilter};

const CELL_PLANE_TOLERANCE: f32 = 0.000_2;
/// Maximum perpendicular gap between a source portal plane and its target EnvCell's
/// containment volume admitted across an authored seam.
///
/// Archive census across all 1,360,018 internal EnvCell portals: 1,191 real adjacent seams
/// exceed `CELL_PLANE_TOLERANCE` (0.2mm) due to rotated float cell placements, with a maximum
/// real seam gap of 1.203mm and zero portals between 1.203mm and 50.0mm.
const PORTAL_SEAM_TOLERANCE: f32 = 0.002;
/// Retail building-entry sphere BSP allowance.
const BUILDING_ENTRY_SPHERE_TOLERANCE: f32 = 0.01;
static NEXT_COLLISION_SCENE_LINEAGE: AtomicU64 = AtomicU64::new(1);

/// Invalid collision-query geometry rejected before traversal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum CollisionQueryError {
    /// A point-placement query has no coordinate-frame identity.
    #[error("point placement requires a non-null position")]
    NullPlacement,
    /// A center contains NaN or infinity.
    #[error("collision query center must be finite")]
    NonFiniteCenter,
    /// A radius is non-finite or not positive.
    #[error("collision query radius must be finite and positive")]
    InvalidRadius,
    /// A bounded probe distance is non-finite or negative.
    #[error("collision query distance must be finite and non-negative")]
    InvalidDistance,
    /// A ray direction contains NaN or infinity.
    #[error("collision query direction must be finite")]
    NonFiniteDirection,
    /// A ray direction is not unit length.
    #[error("collision query direction must be normalized")]
    UnnormalizedDirection,
    /// The collision backend does not support one authored static shape pairing.
    #[error("static sphere sweep reached an unsupported collision shape pairing")]
    UnsupportedSphereSweep,
    /// A selected immutable peer could not be placed into the query's coordinate frame.
    /// The preparation owner logs the peer identity and source error.
    #[error("collision query could not prepare selected peer geometry")]
    InvalidPeerPlacement,
    /// A placed-motion request supplied no accepted geometric leg.
    #[error("placed-motion path must contain at least one waypoint")]
    EmptyMotionPath,
    /// A waypoint fraction contains NaN or infinity.
    #[error("placed-motion waypoint fraction must be finite")]
    NonFiniteMotionFraction,
    /// A waypoint fraction does not lie inside the normalized fixed-tick interval.
    #[error("placed-motion waypoint fraction must be between zero and one")]
    MotionFractionOutOfRange,
    /// Waypoint fractions do not advance strictly through the fixed tick.
    #[error("placed-motion waypoint fractions must be strictly increasing")]
    NonIncreasingMotionFraction,
    /// The final accepted waypoint does not close the fixed tick.
    #[error("placed-motion path must end at normalized tick fraction one")]
    IncompleteMotionPath,
    /// Directed portal traversal cycled instead of advancing through distinct boundaries.
    #[error("placed-motion path exceeded the resident portal-transition bound")]
    MotionTransitionLimitExceeded,
    /// A supplied prior cell is not present in the authoritative collision scene.
    #[error("placed-motion EnvCell 0x{cell:08X} is absent from the collision scene")]
    UnknownMotionCell {
        /// Full missing EnvCell DID.
        cell: u32,
    },
    /// The exact geometric query reaches an authored owner absent from this immutable snapshot.
    #[error("collision query requires unavailable owner 0x{owner:08X}")]
    UnavailableOwner {
        /// First unavailable normalized owner in deterministic coordinate order.
        owner: u32,
    },
}

impl CollisionQueryError {
    /// True when the query failed solely because required landblock or cell coverage is not yet
    /// resident in the snapshot (as opposed to invalid geometric inputs).
    pub(crate) const fn is_missing_coverage(&self) -> bool {
        matches!(
            self,
            Self::UnavailableOwner { .. } | Self::UnknownMotionCell { .. }
        )
    }
}

/// Result of an exceptional query permitted to inspect only the topology currently available.
#[derive(Debug, Clone, PartialEq)]
pub struct UncoveredCollisionQuery<T> {
    /// Result derived from installed collision products only.
    pub value: T,
    /// First exact query owner absent from the sampled scene, when coverage was incomplete.
    pub unavailable_owner: Option<Guid>,
}

/// Whether a static query requires complete coverage or may inspect installed topology only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollisionQueryPolicy {
    /// Reject the query when any selected collision owner is unavailable.
    RequireCollisionCoverage,
    /// Return an installed-topology result together with its first unavailable owner.
    AllowUncoveredQuery,
}

/// Invalid collision facts or residency changes rejected before scene state commits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum CollisionSceneUpdateError {
    /// An indoor static placement names a source EnvCell absent from the same atomic artifact.
    #[error(
        "collision owner 0x{owner:08X} static placement references missing source EnvCell 0x{cell:08X}"
    )]
    MissingSourceCell {
        /// Normalized owning landblock DID.
        owner: u32,
        /// Full missing source EnvCell DID.
        cell: u32,
    },
    /// An authored internal portal names a target EnvCell absent from the same atomic artifact.
    #[error("collision owner 0x{owner:08X} portal references missing target EnvCell 0x{cell:08X}")]
    MissingTargetCell {
        /// Normalized owning landblock DID.
        owner: u32,
        /// Full missing target EnvCell DID.
        cell: u32,
    },
    /// One batch supplied the same insertion owner more than once.
    #[error("collision residency update contains duplicate insertion owner 0x{owner:08X}")]
    DuplicateInsertion {
        /// Duplicated normalized owner DID.
        owner: u32,
    },
    /// One batch tried to insert and remove the same owner without defining an ordering.
    #[error("collision residency update both inserts and removes owner 0x{owner:08X}")]
    ConflictingChange {
        /// Conflicting normalized owner DID.
        owner: u32,
    },
}

/// One sphere-separating contact in absolute world coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StaticContact {
    /// Outward-facing unit normal.
    pub normal: Vector3,
    /// Positive world-meter displacement required along `normal`.
    pub depth: f32,
}

/// Grounded movement obstruction with two-sided authored polygon response.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroundedObstruction {
    /// Radial unit normal used only to separate overlapping geometry.
    pub separation_normal: Vector3,
    /// Authored surface normal facing the body, used for grounded response decisions.
    pub response_normal: Vector3,
    /// Positive world-meter displacement required along `separation_normal`.
    pub depth: f32,
}

/// One source surface reachable by lowering a sphere vertically.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SupportContact {
    /// Source that must remain valid while the accepted support is retained.
    pub source: SupportSource,
    /// Authored outward-facing unit normal.
    pub normal: Vector3,
    /// Signed vertical correction from the requested center to tangency; positive rises.
    pub height_delta: f32,
    /// Authored feature reached by the bounded vertical probe.
    pub feature: SupportFeature,
}

/// Retained support provenance; entity identity always requires geometric revalidation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupportSource {
    /// Immutable world product whose revision proves unchanged support geometry.
    World(CollisionOwnerProof),
    /// Horizontal recovery plane at a stalled body's current pose, valid only while this
    /// collision product remains installed and the body has not moved away.
    StationaryFall(CollisionOwnerProof),
    /// Hard body and monotonic geometry stamp validating unchanged target geometry across ticks.
    Entity(super::SpatialBodyId, u64),
}

/// Opaque owner-scoped identity of one installed immutable collision product.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CollisionOwnerProof {
    lineage: u64,
    owner: Guid,
    revision: u64,
}

impl CollisionOwnerProof {
    /// Returns the normalized owner that supplied the static fact.
    pub const fn owner(self) -> Guid {
        self.owner
    }

    /// Returns the owner-product revision for diagnostics and shared snapshot contracts.
    pub const fn revision(self) -> u64 {
        self.revision
    }

    #[cfg(test)]
    pub(crate) const fn fixture(owner: Guid) -> Self {
        Self {
            lineage: 0,
            owner,
            revision: 1,
        }
    }
}

/// Authored surface feature reached by a support query.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SupportFeature {
    /// The footprint center lies within the authored surface.
    Surface,
    /// The finite footing allowance reaches the surface outside its central region.
    Overhang {
        /// Horizontal normal pointing toward the interior of the valid footprint.
        inward_normal: Vector3,
    },
}

impl SupportFeature {
    /// Direction available for one bounded edge-guard tangent attempt from valid footing.
    pub(crate) fn inward_normal(self) -> Option<Vector3> {
        match self {
            Self::Surface => None,
            Self::Overhang { inward_normal } => Some(inward_normal),
        }
    }
}

/// Validated swept-sphere geometry expressed in one outdoor anchor frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SphereSweep {
    /// Normalized landblock whose local frame contains both centers.
    pub anchor: Guid,
    /// Anchor-local start center; it may lie outside the anchor's 0..192 extent.
    pub start: Vector3,
    /// Anchor-local candidate center; it may lie outside the anchor's 0..192 extent.
    pub end: Vector3,
    /// Positive body radius in meters.
    pub radius: f32,
}

/// One candidate body's authoritative resident cell and every spatial domain reached by its
/// spheres.
///
/// Retail commits the cell containing sphere zero's center separately from the `CELLARRAY` used
/// to query collision. Keeping both facts together prevents query families from inventing
/// different terrain/interior selection rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpatialMembership {
    committed_cell: Option<Guid>,
    reaches_outdoors: bool,
    reached_env_cells: Vec<Guid>,
}

impl SpatialMembership {
    /// Membership for a body wholly in outdoor land cells.
    pub fn outdoor() -> Self {
        Self {
            committed_cell: None,
            reaches_outdoors: true,
            reached_env_cells: Vec::new(),
        }
    }

    /// Membership for a body wholly in one EnvCell.
    pub fn interior(cell: Guid) -> Self {
        Self {
            committed_cell: Some(cell),
            reaches_outdoors: false,
            reached_env_cells: vec![cell],
        }
    }

    /// Cell containing the authoritative sphere center, or `None` while outdoors.
    pub fn committed_cell(&self) -> Option<Guid> {
        self.committed_cell
    }

    /// Whether any body sphere reaches outdoor land cells.
    pub fn reaches_outdoors(&self) -> bool {
        self.reaches_outdoors
    }

    /// Deduplicated EnvCells reached by any body sphere.
    pub fn reached_env_cells(&self) -> &[Guid] {
        &self.reached_env_cells
    }

    /// Whether two independently traversed placements share any ordinary spatial domain.
    pub(crate) fn intersects_reached(&self, other: &Self) -> bool {
        (self.reaches_outdoors && other.reaches_outdoors)
            || self
                .reached_env_cells
                .iter()
                .any(|cell| other.reached_env_cells.contains(cell))
    }

    pub(super) fn merge_reached(mut self, other: Self) -> Self {
        self.merge_reached_ref(&other);
        self
    }

    pub(super) fn merge_reached_ref(&mut self, other: &Self) {
        self.reaches_outdoors |= other.reaches_outdoors;
        for cell in &other.reached_env_cells {
            if !self.reached_env_cells.contains(cell) {
                self.reached_env_cells.push(*cell);
            }
        }
    }

    fn reaches_interior_in(&self, owner: Guid) -> bool {
        self.reached_env_cells
            .iter()
            .any(|cell| landblock_key(*cell) == owner)
    }

    /// Whether prior-cell traversal found no authoritative domain containing sphere zero's center.
    ///
    /// Reaching a different EnvCell or authored outdoor space is a resolved topology transition,
    /// not evidence that the retained cell escaped its portal graph.
    pub(in crate::spatial) fn center_domain_is_unresolved(&self) -> bool {
        self.committed_cell.is_none() && !self.reaches_outdoors
    }
}

/// Directional movement-obstruction query.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MovementObstructionRequest<'a> {
    /// Swept sphere being tested.
    pub sweep: SphereSweep,
    /// Candidate placement selecting the collision domains visible to this query.
    pub placement: &'a SpatialMembership,
}

/// Grounded movement query that preserves two-sided polygon identity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroundedObstructionRequest<'a> {
    /// Swept sphere being tested.
    pub sweep: SphereSweep,
    /// Candidate placement selecting the collision domains visible to this query.
    pub placement: &'a SpatialMembership,
}

/// Directionless placement-confirmation query.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacementRequest<'a> {
    /// Normalized landblock whose local frame contains `center`.
    pub anchor: Guid,
    /// Anchor-local sphere center.
    pub center: Vector3,
    /// Positive body radius in meters.
    pub radius: f32,
    /// Candidate placement selecting the collision domains visible to this query.
    pub placement: &'a SpatialMembership,
}

/// Directional support probe for the grounded lower sphere.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SupportRequest<'a> {
    /// Normalized landblock whose local frame contains `center`.
    pub anchor: Guid,
    /// Anchor-local sphere center before settling.
    pub center: Vector3,
    /// Positive lower-sphere radius in meters.
    pub radius: f32,
    /// Maximum vertical distance the sphere may settle.
    pub maximum_drop: f32,
    /// Maximum vertical distance a penetrated walkable plane may lift the sphere.
    pub maximum_rise: f32,
    /// Candidate placement selecting the collision domains visible to this query.
    pub placement: &'a SpatialMembership,
}

/// Internal support query: sphere/domain selection and one owner of vertical admission.
#[derive(Debug, Clone, Copy)]
pub(super) struct SupportQuery<'a> {
    /// Queried sphere and collision domains; no placement is committed by this query.
    pub sphere: PlacementRequest<'a>,
    /// Shape-specific search distances and finite-face admission.
    pub probe: SupportProbe,
}

impl<'a> From<SupportRequest<'a>> for SupportQuery<'a> {
    fn from(request: SupportRequest<'a>) -> Self {
        Self {
            sphere: PlacementRequest {
                anchor: request.anchor,
                center: request.center,
                radius: request.radius,
                placement: request.placement,
            },
            probe: SupportProbe::Column {
                maximum_drop: request.maximum_drop,
                maximum_rise: request.maximum_rise,
            },
        }
    }
}

/// Body-primary directional query for optional filtered movement restrictions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MovementRestrictionRequest<'a> {
    /// Swept primary sphere whose center selects retail land restrictions.
    pub sweep: SphereSweep,
    /// Candidate placement selecting whether outdoor restrictions participate.
    pub placement: &'a SpatialMembership,
    /// Body-owned optional collision-domain exclusions.
    pub filter: PhysicalCollisionFilter,
}

/// Body-primary directionless query for optional filtered placement restrictions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacementRestrictionRequest<'a> {
    /// Normalized landblock whose local frame contains `center`.
    pub anchor: Guid,
    /// Primary sphere center selecting retail land restrictions.
    pub center: Vector3,
    /// Positive primary-sphere radius used to select installed restrictions.
    pub radius: f32,
    /// Candidate placement selecting whether outdoor restrictions participate.
    pub placement: &'a SpatialMembership,
    /// Body-owned optional collision-domain exclusions.
    pub filter: PhysicalCollisionFilter,
}

/// Complete internal input for directionless or directional static contacts.
#[derive(Debug, Clone, Copy)]
struct StaticContactRequest<'a> {
    touched: &'a [Guid],
    anchor: Guid,
    center: Vector3,
    radius: f32,
    movement: Option<Vector3>,
    placement: &'a SpatialMembership,
}

/// Prior-cell-aware interior transit query.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellTransitRequest {
    /// Interior cell committed with the prior pose, or `None` while outdoors.
    pub previous_cell: Option<Guid>,
    /// Normalized landblock whose local frame contains `center`.
    pub anchor: Guid,
    /// Anchor-local candidate body center.
    pub center: Vector3,
    /// Body radius used to admit a doorway candidate before its center crosses the boundary.
    pub radius: f32,
}

/// One accepted geometric endpoint within a normalized fixed-tick motion path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionWaypoint {
    /// Anchor-local sphere center at this accepted endpoint.
    pub center: Vector3,
    /// Strictly increasing completion fraction in `[0, 1]`; the final waypoint must be `1`.
    /// An initial zero-time waypoint carries positional correction before timed travel.
    pub end_fraction: f32,
    /// Whether traversal derives this endpoint's cell or preserves a solver commitment.
    pub placement: MotionWaypointPlacement,
}

/// Placement authority attached to one accepted motion endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionWaypointPlacement {
    /// Derive placement by directed portal traversal, as for a presentation offset.
    Traverse,
    /// Preserve the cell already accepted by collision response, including outdoors.
    Committed(Option<Guid>),
}

/// Camera-agnostic request to attach authoritative placement to accepted motion geometry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedMotionPathRequest<'a> {
    /// Interior cell committed with the initial point, or `None` while outdoors.
    pub previous_cell: Option<Guid>,
    /// Normalized landblock whose local frame contains every waypoint center.
    pub anchor: Guid,
    /// Anchor-local initial sphere center.
    pub start: Vector3,
    /// Positive mover radius used to derive reached collision domains.
    pub radius: f32,
    /// Ordered collision-accepted geometry; portal crossings are inserted between these endpoints.
    pub waypoints: &'a [MotionWaypoint],
}

/// Observable fallback used only when directed traversal leaves an invalid retained EnvCell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlacementRecovery {
    /// Point containment found one unambiguous replacement placement.
    Recovered {
        /// Interior cell retained by directed traversal before validation failed.
        previous_cell: Guid,
        /// Unique containing EnvCell, or `None` when no resident EnvCell contains the point.
        recovered_cell: Option<Guid>,
    },
    /// Several EnvCells contain the point, so portal history remains authoritative.
    Ambiguous {
        /// Interior cell retained by directed traversal before validation failed.
        previous_cell: Guid,
        /// Sorted containing EnvCells intentionally not resolved by iteration order.
        candidates: Vec<Guid>,
        /// Placement selected by topology-seeded transit, or outdoors when none was reached.
        selected_cell: Option<Guid>,
    },
}

/// One position paired with the complete spatial membership valid at that position.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedMotionPoint {
    center: Vector3,
    placement: SpatialMembership,
    recovery: Option<PlacementRecovery>,
}

impl PlacedMotionPoint {
    /// Anchor-local mover center.
    pub fn center(&self) -> Vector3 {
        self.center
    }

    /// Authoritative cell and collision domains at `center`.
    pub fn placement(&self) -> &SpatialMembership {
        &self.placement
    }

    /// Exceptional placement repair attempted at this exact point, if any.
    pub fn recovery(&self) -> Option<&PlacementRecovery> {
        self.recovery.as_ref()
    }

    /// Sample a placement-stable interval; recovery belongs only to its exact endpoints.
    pub(super) fn interpolate(&self, end: &Self, fraction: f32) -> Self {
        if fraction == 0.0 {
            return self.clone();
        }
        if fraction == 1.0 {
            return end.clone();
        }
        Self {
            center: self.center + (end.center - self.center) * fraction,
            placement: self.placement.clone(),
            recovery: None,
        }
    }

    /// Add another sphere's reached domains without changing primary geometry or cell ownership.
    pub(super) fn merge_reached(mut self, other: &SpatialMembership) -> Self {
        self.placement = self.placement.merge_reached(other.clone());
        self
    }
}

/// One placement-stable path leg ending at an authoritative point.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedMotionLeg {
    end_fraction: f32,
    end: PlacedMotionPoint,
}

impl PlacedMotionLeg {
    /// Monotonic normalized fixed-tick fraction at this leg boundary.
    pub fn end_fraction(&self) -> f32 {
        self.end_fraction
    }

    /// Position and placement that become authoritative at the exact boundary.
    pub fn end(&self) -> &PlacedMotionPoint {
        &self.end
    }
}

/// Non-empty accepted motion whose position and placement transitions cannot be sampled apart.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedMotionPath {
    anchor: Guid,
    initial: PlacedMotionPoint,
    legs: Vec<PlacedMotionLeg>,
}

impl PlacedMotionPath {
    /// Directionless placement exposes only the accepted endpoint, never a traversed chord.
    /// Report queries must not invent contacts with geometry skipped by terrain reinsertion.
    pub(in crate::spatial) fn placed_endpoint(
        anchor: Guid,
        center: Vector3,
        placement: SpatialMembership,
    ) -> Self {
        let point = PlacedMotionPoint {
            center,
            placement,
            recovery: None,
        };
        Self {
            anchor,
            initial: point.clone(),
            legs: vec![PlacedMotionLeg {
                end_fraction: 1.0,
                end: point,
            }],
        }
    }

    /// Projects accepted movement-sphere segments into a canonical body-root publication path.
    /// Placement proofs survive projection; angular chords never translate the root. Gaps hold
    /// position, and zero-time adjustments retain only their final placement at that instant.
    pub(crate) fn from_contact_motion(
        previous: &super::SpatialBody,
        current: &super::SpatialBody,
        motion: &[super::ContactMotionSegment],
    ) -> anyhow::Result<Self> {
        let physical = previous
            .physical
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("contact path source has no physics"))?;
        let first = motion.iter().find_map(ContactMotionSegment::path);
        let anchor = first.map_or(landblock_key(previous.pose.landblock_id), |path| {
            path.primary().anchor()
        });
        let start = previous.pose.reanchor_to_landblock_owner(anchor)?.coords;
        let initial = PlacedMotionPoint {
            center: start,
            placement: previous.spatial_membership(),
            recovery: None,
        };
        let mut result = Self {
            anchor,
            initial,
            legs: Vec::new(),
        };
        let mut rotation = previous.pose.rotation;
        let mut root = start;
        for segment in motion {
            let Some(path) = segment.path() else {
                continue;
            };
            anyhow::ensure!(
                path.primary().anchor() == anchor,
                "contact path changed its query frame"
            );
            let start_fraction = segment.start_fraction();
            let end_fraction = segment.end_fraction();
            let previous_point = result
                .legs
                .last()
                .map_or(&result.initial, |leg| &leg.end)
                .clone();
            let previous_fraction = result.legs.last().map_or(0.0, |leg| leg.end_fraction);
            if start_fraction > previous_fraction {
                append_motion_leg(&mut result, start_fraction, previous_point.clone());
            }
            let mut segment_initial = path.publication_initial();
            segment_initial.center = root;
            if start_fraction == 0.0 && result.legs.is_empty() {
                result.initial = segment_initial;
            } else if segment_initial.placement != previous_point.placement
                || segment_initial.recovery.is_some()
            {
                append_motion_leg(&mut result, start_fraction, segment_initial);
            }
            let offset = rotation.rotate_vector(physical.definition.spheres().primary().center);
            let rotating = matches!(segment, ContactMotionSegment::Rotation { .. });
            for (fraction, mut point) in path.publication_points() {
                if !rotating {
                    root = point.center - offset;
                }
                point.center = root;
                append_motion_leg(
                    &mut result,
                    start_fraction + (end_fraction - start_fraction) * fraction,
                    point,
                );
            }
            if let ContactMotionSegment::Rotation {
                rotation: accepted, ..
            } = segment
            {
                rotation = *accepted;
            }
        }
        let mut final_point = result
            .legs
            .last()
            .map_or(&result.initial, |leg| &leg.end)
            .clone();
        final_point.center = current.pose.reanchor_to_landblock_owner(anchor)?.coords;
        final_point.placement = current.spatial_membership();
        append_motion_leg(&mut result, 1.0, final_point);
        Ok(result)
    }

    /// Normalized landblock frame shared by every retained point.
    pub fn anchor(&self) -> Guid {
        self.anchor
    }

    /// Authoritative point at normalized tick fraction zero.
    pub fn initial(&self) -> &PlacedMotionPoint {
        &self.initial
    }

    /// Non-empty ordered path legs, including accepted bends and placement-only splits.
    pub fn legs(&self) -> &[PlacedMotionLeg] {
        &self.legs
    }

    /// Authoritative point committed for the next fixed tick.
    pub fn final_point(&self) -> &PlacedMotionPoint {
        &self
            .legs
            .last()
            .expect("placed-motion paths are constructed non-empty")
            .end
    }

    /// Samples accepted geometry without separating it from the path's retained boundaries.
    pub fn center_at_fraction(&self, fraction: f32) -> Option<Vector3> {
        if !fraction.is_finite() || !(0.0..=1.0).contains(&fraction) {
            return None;
        }
        let mut start_fraction = 0.0;
        let mut start = self.initial.center;
        for leg in &self.legs {
            if fraction <= leg.end_fraction {
                let span = leg.end_fraction - start_fraction;
                let local = if span <= f32::EPSILON {
                    1.0
                } else {
                    ((fraction - start_fraction) / span).clamp(0.0, 1.0)
                };
                return Some(start + (leg.end.center - start) * local);
            }
            start_fraction = leg.end_fraction;
            start = leg.end.center;
        }
        Some(self.final_point().center)
    }

    /// Retains an accepted subinterval with its existing placement proofs, normalized to [0, 1].
    /// Consumers can retain geometric travel up to an earlier obstruction without repeating
    /// topology traversal. These normalized fractions do not determine physical elapsed time.
    pub(crate) fn interval(&self, start: f32, end: f32) -> anyhow::Result<Self> {
        anyhow::ensure!(
            start.is_finite() && end.is_finite() && 0.0 <= start && start < end && end <= 1.0,
            "placed-motion interval must satisfy 0 <= start < end <= 1"
        );
        let point_at = |fraction: f32| {
            let mut previous = &self.initial;
            let mut previous_fraction = 0.0;
            for leg in &self.legs {
                if fraction == previous_fraction {
                    return previous.clone();
                }
                if fraction == leg.end_fraction {
                    return leg.end.clone();
                }
                if fraction < leg.end_fraction {
                    let local =
                        (fraction - previous_fraction) / (leg.end_fraction - previous_fraction);
                    return previous.interpolate(&leg.end, local);
                }
                previous = &leg.end;
                previous_fraction = leg.end_fraction;
            }
            unreachable!("validated normalized fraction belongs to the complete placed-motion path")
        };
        let mut legs = self
            .legs
            .iter()
            .filter(|leg| start < leg.end_fraction && leg.end_fraction < end)
            .map(|leg| PlacedMotionLeg {
                end_fraction: (leg.end_fraction - start) / (end - start),
                end: leg.end.clone(),
            })
            .collect::<Vec<_>>();
        legs.push(PlacedMotionLeg {
            end_fraction: 1.0,
            end: point_at(end),
        });
        Ok(Self {
            anchor: self.anchor,
            initial: point_at(start),
            legs,
        })
    }

    /// Whether any point required exceptional placement repair.
    pub fn has_recovery(&self) -> bool {
        self.initial.recovery.is_some() || self.legs.iter().any(|leg| leg.end.recovery.is_some())
    }

    /// Translates every geometric center while preserving authoritative placement transitions.
    pub fn translated(mut self, offset: Vector3) -> Self {
        self.initial.center = self.initial.center + offset;
        for leg in &mut self.legs {
            leg.end.center = leg.end.center + offset;
        }
        self
    }
}

/// Stable reference to a collider that remains owned by its source landblock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct ColliderReference {
    owner: Guid,
    collider_index: usize,
}

/// Reusable scratch buffer for resident static-collider selection during sphere sweeps.
#[derive(Debug, Default)]
pub(super) struct StaticSweepScratch {
    colliders: Vec<ColliderReference>,
}

impl Clone for StaticSweepScratch {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// One selected static collider and the retail BSP leaf policy for this spatial membership.
#[derive(Debug, Clone, Copy)]
struct SelectedCollider<'a> {
    /// Stable reference to source-owned collider geometry.
    reference: ColliderReference,
    /// Geometry resolved once by selection and borrowed for this query.
    collider: &'a PlacedCollider,
    /// Prepared static support geometry from the same immutable owner and collider ordinal.
    support: &'a PreparedStaticSupport,
    /// Whether a center-containing solid BSP leaf obstructs this query.
    center_solid: bool,
}

/// One exact directed portal crossing along a single accepted geometric leg.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PlacementTransition {
    fraction: f32,
    target_cell: Option<Guid>,
}

/// Physical traversal follows portal planes; visual selection also requires the visible
/// aperture.
///
/// A visibility portal does not guarantee physical passage. Renald's shop window (0xA9B4014F ->
/// 0xA9B40141) has an authored physics face across its visible opening; user testing in retail
/// confirmed that shots hit the barrier. Retail tests these faces through retail
/// environment-cell env collisions query and retail collisions query. Selection may cross that
/// opening, but physical queries must retain the barrier. Making the selection cap exception
/// universal would let physical queries pass through an authored obstacle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PortalTraversalPolicy {
    Physical,
    VisibleSelection,
}

/// One geometric segment evaluated against currently installed placement topology.
#[derive(Debug, Clone, Copy)]
struct PlacementMotionSegment<'a> {
    /// Normalized landblock whose local frame contains both endpoints.
    anchor: Guid,
    /// Anchor-local accepted segment start.
    start: Vector3,
    /// Anchor-local accepted segment end.
    end: Vector3,
    /// Sphere radius used for portal reach and far-side placement.
    radius: f32,
    /// Installed outdoor owners touched by this segment.
    touched: &'a [Guid],
}

/// One registered outdoor entrance, retaining the exact portal rather than just its volume.
#[derive(Debug, Clone, Copy)]
struct OutdoorEntrance {
    /// Immutable geometry owner.
    owner: Guid,
    /// Source volume ordinal within that owner's cell collection.
    volume_index: usize,
    /// Registered outside portal ordinal within that volume.
    portal_index: usize,
}

/// Snapshot-owned static collider shadow lists and registered outdoor entrances.
#[derive(Debug, Clone, Default)]
struct StaticSceneIndex {
    /// Outdoor colliders and building shells bucketed by the global 24m cells their placed
    /// bounds shadow. One map serves both: they were always selected together under the same
    /// outdoors gate, and building identity lives on `source_placement`.
    outdoor_cells: HashMap<(i32, i32), Vec<ColliderReference>>,
    interior_colliders: HashMap<Guid, Vec<ColliderReference>>,
    /// Building entrances bucketed by the global outdoor cell containing the building origin.
    outdoor_entrances: HashMap<(i32, i32), Vec<OutdoorEntrance>>,
}

impl StaticSceneIndex {
    fn compile(
        landblocks: &HashMap<Guid, Arc<ResidentLandblock>>,
    ) -> Result<Self, CollisionSceneUpdateError> {
        let mut index = Self::default();
        let mut outdoor_placements = Vec::new();
        let mut building_entries = Vec::new();
        let mut owners = landblocks.keys().copied().collect::<Vec<_>>();
        owners.sort_unstable();

        for owner in owners {
            let asset = &landblocks[&owner].asset;
            let mut indoor_placements = BTreeMap::<(u32, usize), Vec<usize>>::new();
            let mut outdoor_groups = BTreeMap::<StaticColliderPlacement, Vec<usize>>::new();
            for (collider_index, collider) in asset.static_geometry.colliders.iter().enumerate() {
                let reference = ColliderReference {
                    owner,
                    collider_index,
                };
                match collider.source_placement {
                    source @ (StaticColliderPlacement::OutdoorExplicit { .. }
                    | StaticColliderPlacement::OutdoorGenerated { .. }) => {
                        index.stamp_outdoor(owner, collider, reference);
                        outdoor_groups
                            .entry(source)
                            .or_default()
                            .push(collider_index);
                    }
                    StaticColliderPlacement::BuildingShell { .. } => {
                        index.stamp_outdoor(owner, collider, reference);
                    }
                    StaticColliderPlacement::EnvCellShell { cell_id } => {
                        index
                            .interior_colliders
                            .entry(Guid(cell_id))
                            .or_default()
                            .push(reference);
                    }
                    StaticColliderPlacement::IndoorStatic {
                        source_cell_id,
                        source_index,
                    } => {
                        indoor_placements
                            .entry((source_cell_id, source_index))
                            .or_default()
                            .push(collider_index);
                    }
                }
            }

            for ((source_cell, _), collider_indices) in indoor_placements {
                let references = collider_indices
                    .iter()
                    .copied()
                    .map(|collider_index| ColliderReference {
                        owner,
                        collider_index,
                    })
                    .collect::<Vec<_>>();
                for reached_cell in static_reached_cells(
                    owner.0,
                    source_cell,
                    owner.0,
                    &collider_indices,
                    &asset.static_geometry.colliders,
                    &asset.static_geometry,
                )? {
                    index
                        .interior_colliders
                        .entry(Guid((owner.0 & 0xffff_0000) | u32::from(reached_cell)))
                        .or_default()
                        .extend(references.iter().copied());
                }
            }

            for (_, collider_indices) in outdoor_groups {
                outdoor_placements.push((owner, collider_indices));
            }
            for (volume_index, volume) in asset.static_geometry.cell_volumes().iter().enumerate() {
                for (portal_index, portal) in volume.portals.iter().enumerate() {
                    if portal.target == CellCollisionPortalTarget::Outdoor
                        && let Some(building) = portal.outdoor_building
                    {
                        let outdoor_cell =
                            outdoor_cell_coordinates(owner, building.building_origin);
                        index
                            .outdoor_entrances
                            .entry(outdoor_cell)
                            .or_default()
                            .push(OutdoorEntrance {
                                owner,
                                volume_index,
                                portal_index,
                            });
                        building_entries.push((
                            owner,
                            Guid((owner.0 & 0xffff_0000) | u32::from(volume.cell_selector)),
                            volume,
                            portal,
                            outdoor_cell,
                        ));
                    }
                }
            }
        }

        for (source_owner, collider_indices) in outdoor_placements {
            let source_asset = &landblocks[&source_owner].asset;
            let cell_bounds = outdoor_cell_bounds(
                source_owner,
                &collider_indices,
                &source_asset.static_geometry.colliders,
            );
            let references = collider_indices
                .iter()
                .copied()
                .map(|collider_index| ColliderReference {
                    owner: source_owner,
                    collider_index,
                })
                .collect::<Vec<_>>();
            for (target_owner, target_cell, volume, portal, outdoor_cell) in &building_entries {
                if !cell_bounds.contains(*outdoor_cell) {
                    continue;
                }
                if !collider_indices.iter().copied().any(|collider_index| {
                    let collider = &source_asset.static_geometry.colliders[collider_index];
                    part_reaches_building_portal(
                        collider,
                        source_owner.0,
                        volume,
                        target_owner.0,
                        portal,
                    ) && part_box_intersects_volume(
                        collider,
                        source_owner.0,
                        volume,
                        target_owner.0,
                    )
                }) {
                    continue;
                }
                let target_asset = &landblocks[target_owner].asset;
                for reached_cell in static_reached_cells(
                    target_owner.0,
                    target_cell.0,
                    source_owner.0,
                    &collider_indices,
                    &source_asset.static_geometry.colliders,
                    &target_asset.static_geometry,
                )? {
                    index
                        .interior_colliders
                        .entry(Guid(
                            (target_owner.0 & 0xffff_0000) | u32::from(reached_cell),
                        ))
                        .or_default()
                        .extend(references.iter().copied());
                }
            }
        }

        for colliders in index
            .outdoor_cells
            .values_mut()
            .chain(index.interior_colliders.values_mut())
        {
            colliders.sort_unstable();
            colliders.dedup();
        }
        Ok(index)
    }

    /// Registers one placed collider into every global cell its bounds shadow.
    fn stamp_outdoor(
        &mut self,
        owner: Guid,
        collider: &PlacedCollider,
        reference: ColliderReference,
    ) {
        let range = GlobalCellRange::from_local_extent(
            owner,
            collider.bounds.minimum(),
            collider.bounds.maximum(),
        );
        for cell in range.cells() {
            self.outdoor_cells.entry(cell).or_default().push(reference);
        }
    }

    #[cfg(test)]
    fn selected_colliders(
        &self,
        query_cells: GlobalCellRange,
        placement: &SpatialMembership,
    ) -> Vec<ColliderReference> {
        let mut scratch = Vec::new();
        self.select_colliders(query_cells, placement, &mut scratch)
            .to_vec()
    }

    /// Returns the deduplicated collider references touching `query_cells` / `placement`,
    /// borrowing single-cell slices directly without heap allocation and only merging into
    /// `scratch` when multiple distinct cell lists overlap.
    fn select_colliders<'a>(
        &'a self,
        query_cells: GlobalCellRange,
        placement: &'a SpatialMembership,
        scratch: &'a mut Vec<ColliderReference>,
    ) -> &'a [ColliderReference] {
        let mut single: Option<&[ColliderReference]> = None;
        let mut merged = false;
        let mut accept = |list: &'a [ColliderReference]| {
            if list.is_empty() {
                return;
            }
            if merged {
                scratch.extend_from_slice(list);
                return;
            }
            match single {
                None => single = Some(list),
                Some(first) => {
                    scratch.clear();
                    scratch.reserve(first.len() + list.len());
                    scratch.extend_from_slice(first);
                    scratch.extend_from_slice(list);
                    merged = true;
                }
            }
        };
        if placement.reaches_outdoors {
            for cell in query_cells.cells() {
                if let Some(colliders) = self.outdoor_cells.get(&cell) {
                    accept(colliders.as_slice());
                }
            }
        }
        for cell in &placement.reached_env_cells {
            if let Some(colliders) = self.interior_colliders.get(cell) {
                accept(colliders.as_slice());
            }
        }
        if merged {
            scratch.sort_unstable();
            scratch.dedup();
            scratch.as_slice()
        } else {
            single.unwrap_or(&[])
        }
    }
}

/// Authored and prepared geometry share one immutable owner-product lifetime.
#[derive(Debug)]
struct ResidentLandblock {
    /// Lossless source asset, still consumed by topology, casts, and contact queries.
    asset: LandblockCollisionAsset,
    /// Static support kernels in the source collider order, prepared only on product insertion.
    support: Box<[PreparedStaticSupport]>,
    /// Lazily built outdoor `48m x 48m` and indoor `EnvCell` navigation tiles shared across snapshots.
    nav_tiles: navmesh::LandblockNavTiles,
}

impl ResidentLandblock {
    fn new(asset: LandblockCollisionAsset) -> Self {
        let support = asset
            .static_geometry
            .colliders
            .iter()
            .map(|collider| PreparedStaticSupport::new(collider))
            .collect();
        Self {
            asset,
            support,
            nav_tiles: navmesh::LandblockNavTiles::default(),
        }
    }
}

/// Static collision geometry resident by atomic landblock owner.
#[derive(Debug)]
pub struct CollisionScene {
    lineage: u64,
    landblocks: HashMap<Guid, Arc<ResidentLandblock>>,
    owner_revisions: HashMap<Guid, u64>,
    next_owner_revision: u64,
    static_index: StaticSceneIndex,
    /// Snapshot-owned portal count bounds traversal without rescanning resident cells per segment.
    motion_transition_limit: usize,
    /// Monotonic topology revision bumped on every resident landblock insertion or eviction.
    topology_revision: u64,
}

impl Default for CollisionScene {
    fn default() -> Self {
        let lineage = NEXT_COLLISION_SCENE_LINEAGE.fetch_add(1, Ordering::Relaxed);
        assert_ne!(lineage, u64::MAX, "collision scene lineage exhausted");
        Self {
            lineage,
            landblocks: HashMap::new(),
            owner_revisions: HashMap::new(),
            next_owner_revision: 0,
            static_index: StaticSceneIndex::default(),
            motion_transition_limit: 1,
            topology_revision: 0,
        }
    }
}

/// Read-only portal connection projected into its owning landblock's coordinate frame.
#[derive(Debug, Clone, PartialEq)]
pub struct CellPortalTopology {
    /// Target indoor cell GUID within the same landblock, or `None` when leading outdoors.
    pub other_cell_id: Option<Guid>,
    /// True when this portal connects to the outdoor landblock surface.
    pub is_outdoor: bool,
    /// Centroid of the doorway polygon in landblock-local coordinates.
    pub center: Vector3,
    /// Unit outward normal pointing from the owning cell toward the target domain in
    /// landblock/world axes (for outdoor portals, negating this points into the indoor cell).
    pub outward_normal: Vector3,
    /// Ordered doorway polygon corners in landblock-local coordinates.
    pub vertices: Vec<Vector3>,
}

/// Read-only indoor cell connectivity and visibility projected from a resident collision landblock.
#[derive(Debug, Clone, PartialEq)]
pub struct CellTopology {
    /// Full EnvCell GUID (`(landblock & 0xFFFF_0000) | selector`).
    pub cell_id: Guid,
    /// Authored cell origin in landblock-local coordinates.
    pub origin: Vector3,
    /// Whether outdoor visibility contributes to this cell.
    pub seen_outside: bool,
    /// Directed potentially visible indoor cells in the same landblock.
    pub visible_cells: Vec<Guid>,
    /// Doorway portals connecting this cell to adjacent cells or the outdoor surface.
    pub portals: Vec<CellPortalTopology>,
}

/// Sampled outdoor terrain facts at one planar `(x, y)` point in a resident landblock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutdoorTerrainSample {
    /// Authored outdoor landblock owner containing `(x, y)`.
    pub owner: Guid,
    /// Immersed terrain elevation (meters) matching grounded movement.
    pub z: f32,
    /// Unit upward surface normal of the terrain triangle at `(x, y)` (XY points downhill).
    pub normal: Vector3,
    /// Whether `(x, y)` lies on a partially or wholly flooded water terrain surface.
    pub is_water: bool,
    /// Whether the containing landblock is wholly water (blocks ordinary grounded entry).
    pub entirely_water_landblock: bool,
}

impl CollisionScene {
    /// Creates an empty scene.
    pub fn new() -> Self {
        Self::default()
    }

    /// Unique instance lineage distinguishing independent scene stores at equal numerical revisions.
    pub fn lineage(&self) -> u64 {
        self.lineage
    }

    /// Monotonic topology revision bumped whenever resident collision assets change.
    pub fn revision(&self) -> u64 {
        self.topology_revision
    }

    /// Atomically inserts or replaces all collision facts owned by an artifact.
    pub fn insert(
        &mut self,
        asset: LandblockCollisionAsset,
    ) -> Result<(), CollisionSceneUpdateError> {
        self.apply_residency_change(vec![asset], &[])
    }

    /// Atomically applies a resident-set delta and rebuilds the static query index exactly once.
    pub fn apply_residency_change(
        &mut self,
        insertions: Vec<LandblockCollisionAsset>,
        removals: &[Guid],
    ) -> Result<(), CollisionSceneUpdateError> {
        let next = self.staged_residency_change(insertions, removals)?;
        *self = next;
        Ok(())
    }

    /// Builds an independent resident scene while the current snapshot remains queryable.
    ///
    /// Landblock products are immutable and shared between snapshots. Only the small owner map and
    /// its derived shadow index are rebuilt, allowing a runtime to prepare residency off its
    /// simulation lock and commit the complete scene with one pointer swap.
    pub fn staged_residency_change(
        &self,
        insertions: Vec<LandblockCollisionAsset>,
        removals: &[Guid],
    ) -> Result<Self, CollisionSceneUpdateError> {
        if insertions.is_empty() && removals.is_empty() {
            return Ok(Self {
                lineage: self.lineage,
                landblocks: self.landblocks.clone(),
                owner_revisions: self.owner_revisions.clone(),
                next_owner_revision: self.next_owner_revision,
                static_index: self.static_index.clone(),
                motion_transition_limit: self.motion_transition_limit,
                topology_revision: self.topology_revision,
            });
        }

        let mut insertions_by_owner = BTreeMap::new();
        for asset in insertions {
            let owner = landblock_key(Guid(asset.landblock_id));
            if insertions_by_owner.insert(owner, asset).is_some() {
                return Err(CollisionSceneUpdateError::DuplicateInsertion { owner: owner.0 });
            }
        }
        let mut removal_owners = removals
            .iter()
            .copied()
            .map(landblock_key)
            .collect::<Vec<_>>();
        removal_owners.sort_unstable();
        removal_owners.dedup();
        if let Some(owner) = removal_owners
            .iter()
            .copied()
            .find(|owner| insertions_by_owner.contains_key(owner))
        {
            return Err(CollisionSceneUpdateError::ConflictingChange { owner: owner.0 });
        }

        let mut landblocks = self.landblocks.clone();
        let mut owner_revisions = self.owner_revisions.clone();
        let mut next_owner_revision = self.next_owner_revision;
        for owner in removal_owners {
            landblocks.remove(&owner);
            owner_revisions.remove(&owner);
        }
        for (owner, asset) in insertions_by_owner {
            next_owner_revision = next_owner_revision
                .checked_add(1)
                .expect("collision owner revision exhausted");
            landblocks.insert(owner, Arc::new(ResidentLandblock::new(asset)));
            owner_revisions.insert(owner, next_owner_revision);
        }
        let static_index = StaticSceneIndex::compile(&landblocks)?;
        let motion_transition_limit = landblocks
            .values()
            .flat_map(|product| product.asset.static_geometry.cell_volumes())
            .map(|volume| volume.portals.len())
            .sum::<usize>()
            .max(1);
        Ok(Self {
            lineage: self.lineage,
            landblocks,
            owner_revisions,
            next_owner_revision,
            static_index,
            motion_transition_limit,
            topology_revision: self
                .topology_revision
                .checked_add(1)
                .expect("collision topology revision exhausted"),
        })
    }

    /// Atomically evicts one landblock's terrain, shapes, and cell volumes.
    pub fn remove(&mut self, landblock_id: Guid) -> bool {
        let owner = landblock_key(landblock_id);
        let removed = self.landblocks.contains_key(&owner);
        if removed {
            self.apply_residency_change(Vec::new(), &[owner])
                .expect("eviction cannot invalidate independently validated collision assets");
        }
        removed
    }

    /// Read the lossless source for queries that do not consume prepared support geometry.
    fn landblock_asset(&self, owner: Guid) -> Option<&LandblockCollisionAsset> {
        self.landblocks.get(&owner).map(|product| &product.asset)
    }

    /// Returns `true` when `cell_id` names a resident indoor EnvCell volume in this scene.
    pub fn has_resident_indoor_cell(&self, cell_id: Guid) -> bool {
        if !WorldPosition::is_indoor_cell_id(cell_id) {
            return false;
        }
        let owner = landblock_key(cell_id);
        self.landblock_asset(owner)
            .and_then(|asset| {
                asset
                    .static_geometry
                    .cell_volume((cell_id.0 & 0xffff) as u16)
            })
            .is_some()
    }

    /// Projects resident indoor cell connectivity and landblock-space portal geometry for one landblock.
    pub fn resident_cell_topology(&self, landblock: Guid) -> Option<Vec<CellTopology>> {
        let owner = landblock_key(landblock);
        let prefix = owner.0 & 0xffff_0000;
        let asset = self.landblock_asset(owner)?;
        let cells = asset
            .static_geometry
            .cell_volumes()
            .iter()
            .map(|volume| {
                let cell_id = Guid(prefix | u32::from(volume.cell_selector));
                let visible_cells = volume
                    .visibility
                    .visible_cell_selectors
                    .iter()
                    .map(|&sel| Guid(prefix | u32::from(sel)))
                    .collect();
                let portals = volume
                    .portals
                    .iter()
                    .map(|portal| {
                        let (other_cell_id, is_outdoor) = match portal.target {
                            holtburger_content::CellCollisionPortalTarget::Outdoor => (None, true),
                            holtburger_content::CellCollisionPortalTarget::EnvCell(sel) => {
                                (Some(Guid(prefix | u32::from(sel))), false)
                            }
                        };
                        let vertices: Vec<Vector3> = portal
                            .aperture_vertices
                            .iter()
                            .map(|&v| {
                                volume.placement.origin
                                    + volume.placement.orientation.rotate_vector(v)
                            })
                            .collect();
                        let center = portal_centroid(volume, portal);
                        CellPortalTopology {
                            other_cell_id,
                            is_outdoor,
                            center,
                            outward_normal: portal_target_direction(volume, portal),
                            vertices,
                        }
                    })
                    .collect();
                CellTopology {
                    cell_id,
                    origin: volume.placement.origin,
                    seen_outside: volume.visibility.seen_outside,
                    visible_cells,
                    portals,
                }
            })
            .collect();
        Some(cells)
    }

    /// Authored retention visibility for an exact resident EnvCell; absence means unavailable.
    pub fn cell_visibility(&self, cell: Guid) -> Option<&holtburger_content::CellVisibility> {
        self.landblock_asset(landblock_key(cell))?
            .static_geometry
            .cell_volume(cell.0 as u16)
            .map(|volume| &volume.visibility)
    }

    /// Whether the current immutable snapshot contains one exact authored EnvCell.
    pub fn contains_env_cell(&self, cell: Guid) -> bool {
        if cell.0 & 0xffff < 0x0100 {
            return false;
        }
        self.landblock_asset(landblock_key(cell))
            .is_some_and(|asset| {
                asset
                    .static_geometry
                    .cell_volume((cell.0 & 0xffff) as u16)
                    .is_some()
            })
    }

    /// Whether the immutable snapshot contains one canonical outdoor collision owner.
    pub fn contains_landblock(&self, owner: Guid) -> bool {
        self.landblocks.contains_key(&landblock_key(owner))
    }

    /// Whether a resident landblock has authored outdoor landscape terrain (as opposed to an
    /// indoor-only dungeon landblock). Returns `None` when the landblock is not resident.
    pub fn landblock_has_outdoor_terrain(&self, landblock: Guid) -> Option<bool> {
        self.landblock_asset(landblock_key(landblock))
            .map(|asset| !asset.terrain.cells.is_empty() || asset.terrain.entirely_water)
    }

    /// Samples exact resident outdoor terrain elevation, slope normal Z, and water classification
    /// at the planar `(point.x, point.y)` coordinates relative to `anchor`.
    ///
    /// Returns `None` when `(x, y)` falls outside AC's finite landscape, in an unresident
    /// landblock, or in an indoor-only landblock with no outdoor terrain mesh.
    pub fn sample_outdoor_terrain_point(
        &self,
        anchor: Guid,
        point: Vector3,
    ) -> Option<OutdoorTerrainSample> {
        if !point.x.is_finite() || !point.y.is_finite() {
            return None;
        }
        let owner = outdoor_landblock_owner_at(anchor, point)?;
        let asset = self.landblock_asset(owner)?;
        let local = anchor_to_landblock(point, anchor, owner);
        let sample = asset.terrain.sample_local_point(local.x, local.y)?;
        Some(OutdoorTerrainSample {
            owner,
            z: sample.z,
            normal: sample.normal,
            is_water: sample.is_water,
            entirely_water_landblock: sample.entirely_water_landblock,
        })
    }

    pub(super) fn is_static_sphere_sweep_clear(
        &self,
        anchor: Guid,
        previous_cell: Option<Guid>,
        start: Vector3,
        end: Vector3,
        radius: f32,
    ) -> bool {
        let disp = end - start;
        if disp.length_squared() <= 1e-8 {
            return true;
        }
        let req = StaticSphereSweepRequest {
            anchor,
            start,
            displacement: disp,
            previous_cell,
            radius,
            filter: PhysicalCollisionFilter::ALL,
        };
        matches!(
            self.sweep_static_sphere_with_policy(req, CollisionQueryPolicy::AllowUncoveredQuery),
            Ok(query) if query.value.is_none()
        )
    }

    fn visit_static_collider_contacts<F>(
        &self,
        anchor: Guid,
        placement: &SpatialMembership,
        center: Vector3,
        radius: f32,
        mut visitor: F,
    ) -> std::ops::ControlFlow<()>
    where
        F: FnMut(super::bsp_query::ShapeContact) -> std::ops::ControlFlow<()>,
    {
        let query_cells = GlobalCellRange::from_sphere(anchor, center, radius);
        let mut collider_scratch = Vec::new();
        for selected in self.selected_colliders_with(query_cells, placement, &mut collider_scratch)
        {
            let reference = selected.reference;
            let collider = selected.collider;
            let local_center = anchor_to_landblock(center, anchor, reference.owner);
            if !collider.bounds.intersects_sphere(local_center, radius) {
                continue;
            }
            match &*collider.shape {
                CollisionShape::Bsp(solid) => {
                    for contact in placed_solid_contacts(
                        collider,
                        solid,
                        local_center,
                        radius,
                        selected.center_solid,
                    )
                    .into_iter()
                    .chain(placed_polygon_contacts(
                        collider,
                        solid,
                        local_center,
                        radius,
                    )) {
                        visitor(contact)?;
                    }
                }
                CollisionShape::Cylinder(cylinder) => {
                    if let Some(contact) =
                        placed_cylinder_contact(collider, cylinder, local_center, radius)
                    {
                        visitor(contact)?;
                    }
                }
                CollisionShape::Ball(ball) => {
                    if let Some(contact) = placed_ball_contact(collider, ball, local_center, radius)
                    {
                        visitor(contact)?;
                    }
                }
            }
        }
        std::ops::ControlFlow::Continue(())
    }

    fn has_static_collider_contact(
        &self,
        anchor: Guid,
        placement: &SpatialMembership,
        center: Vector3,
        radius: f32,
    ) -> bool {
        self.visit_static_collider_contacts(anchor, placement, center, radius, |_| {
            std::ops::ControlFlow::Break(())
        })
        .is_break()
    }

    /// Returns the exact installed product proof for one normalized owner.
    pub fn owner_proof(&self, owner: Guid) -> Option<CollisionOwnerProof> {
        let owner = landblock_key(owner);
        self.owner_revisions
            .get(&owner)
            .copied()
            .map(|revision| CollisionOwnerProof {
                lineage: self.lineage,
                owner,
                revision,
            })
    }

    /// Whether an earlier static fact is still supplied by the exact installed owner product.
    pub fn proves(&self, proof: CollisionOwnerProof) -> bool {
        self.lineage == proof.lineage
            && self.owner_revisions.get(&proof.owner) == Some(&proof.revision)
    }

    /// Whether one authoritative body center occupies a region forbidden by its active domains.
    pub fn body_center_is_forbidden(
        &self,
        anchor: Guid,
        center: Vector3,
        placement: &SpatialMembership,
        filter: PhysicalCollisionFilter,
    ) -> bool {
        if !entirely_water_restriction_participates(placement, filter) {
            return false;
        }
        outdoor_landblock_owner_at(anchor, center)
            .and_then(|owner| self.landblock_asset(owner))
            .is_some_and(|asset| asset.terrain.entirely_water)
    }

    /// Returns every directional obstruction at the candidate sphere position.
    pub fn movement_obstructions(
        &self,
        request: MovementObstructionRequest,
    ) -> Result<Vec<StaticContact>, CollisionQueryError> {
        Ok(self
            .movement_obstructions_with_policy(
                request,
                CollisionQueryPolicy::RequireCollisionCoverage,
            )?
            .value)
    }

    /// Evaluates movement obstructions under one explicit coverage policy.
    pub fn movement_obstructions_with_policy(
        &self,
        request: MovementObstructionRequest,
        policy: CollisionQueryPolicy,
    ) -> Result<UncoveredCollisionQuery<Vec<StaticContact>>, CollisionQueryError> {
        validate_sweep(request.sweep)?;
        let touched = touched_landblocks(request.sweep);
        let movement = request.sweep.end - request.sweep.start;
        let value = self.contacts(StaticContactRequest {
            touched: &touched,
            anchor: request.sweep.anchor,
            center: request.sweep.end,
            radius: request.sweep.radius,
            movement: Some(movement),
            placement: request.placement,
        });
        self.complete_query(policy, &touched, request.placement, value)
    }

    /// Returns optional body-primary restrictions crossed by directional movement.
    pub fn movement_restrictions(
        &self,
        request: MovementRestrictionRequest,
    ) -> Result<Vec<StaticContact>, CollisionQueryError> {
        Ok(self
            .movement_restrictions_with_policy(
                request,
                CollisionQueryPolicy::RequireCollisionCoverage,
            )?
            .value)
    }

    /// Evaluates optional movement restrictions under one explicit coverage policy.
    pub fn movement_restrictions_with_policy(
        &self,
        request: MovementRestrictionRequest,
        policy: CollisionQueryPolicy,
    ) -> Result<UncoveredCollisionQuery<Vec<StaticContact>>, CollisionQueryError> {
        validate_sweep(request.sweep)?;
        let touched = touched_landblocks(request.sweep);
        let value = if entirely_water_restriction_participates(request.placement, request.filter) {
            self.entirely_water_contacts(
                &touched,
                request.sweep.anchor,
                request.sweep.end,
                Some(request.sweep.end - request.sweep.start),
            )
        } else {
            Vec::new()
        };
        self.complete_query(policy, &touched, request.placement, value)
    }

    /// Returns directional grounded obstructions without collapsing polygon back faces.
    pub fn grounded_obstructions(
        &self,
        request: GroundedObstructionRequest,
    ) -> Result<Vec<GroundedObstruction>, CollisionQueryError> {
        validate_sweep(request.sweep)?;
        let touched = touched_landblocks(request.sweep);
        self.require_query_coverage(&touched, request.placement)?;
        let movement = request.sweep.end - request.sweep.start;
        let mut contacts = Vec::new();
        for owner in &touched {
            let Some(asset) = self.landblock_asset(*owner) else {
                continue;
            };
            let local_center = anchor_to_landblock(request.sweep.end, request.sweep.anchor, *owner);
            if request.placement.reaches_outdoors {
                for cell in
                    overlapped_terrain_cells(&asset.terrain, local_center, request.sweep.radius)
                {
                    for triangle in &cell.immersed_triangles {
                        if let Some(contact) =
                            terrain_contact(triangle, local_center, request.sweep.radius)
                            && movement.dot(&triangle.normal) <= 0.0
                        {
                            // Edges separate radially, but the terrain face still owns slope response.
                            contacts.push(GroundedObstruction {
                                separation_normal: contact.normal,
                                response_normal: triangle.normal,
                                depth: contact.depth,
                            });
                        }
                    }
                }
            }
        }
        let query_cells = GlobalCellRange::from_sphere(
            request.sweep.anchor,
            request.sweep.end,
            request.sweep.radius,
        );
        let mut collider_scratch = Vec::new();
        for selected in
            self.selected_colliders_with(query_cells, request.placement, &mut collider_scratch)
        {
            let reference = selected.reference;
            let collider = selected.collider;
            let local_center =
                anchor_to_landblock(request.sweep.end, request.sweep.anchor, reference.owner);
            if !collider
                .bounds
                .intersects_sphere(local_center, request.sweep.radius)
            {
                continue;
            }
            let undirected_start = contacts.len();
            match &*collider.shape {
                CollisionShape::Bsp(solid) => {
                    contacts.extend(
                        placed_solid_contacts(
                            collider,
                            solid,
                            local_center,
                            request.sweep.radius,
                            selected.center_solid,
                        )
                        .into_iter()
                        .map(|contact| GroundedObstruction {
                            separation_normal: contact.normal,
                            response_normal: contact.normal,
                            depth: contact.depth,
                        }),
                    );
                    contacts.extend(
                        placed_polygon_obstructions(
                            collider,
                            solid,
                            local_center,
                            request.sweep.radius,
                        )
                        .into_iter()
                        .map(|contact| {
                            // Orient the authored polygon normal toward the body; the shared
                            // facing filter below applies to the oriented response.
                            let response_normal =
                                if contact.polygon_normal.dot(&contact.separation.normal) >= 0.0 {
                                    contact.polygon_normal
                                } else {
                                    contact.polygon_normal * -1.0
                                };
                            GroundedObstruction {
                                separation_normal: contact.separation.normal,
                                response_normal,
                                depth: contact.separation.depth,
                            }
                        }),
                    );
                }
                CollisionShape::Cylinder(cylinder) => contacts.extend(
                    placed_cylinder_contact(collider, cylinder, local_center, request.sweep.radius)
                        .map(volume_obstruction),
                ),
                CollisionShape::Ball(ball) => contacts.extend(
                    placed_ball_contact(collider, ball, local_center, request.sweep.radius)
                        .map(volume_obstruction),
                ),
            }
            // One facing rule for every shape: keep only obstructions the movement runs into.
            retain_from(&mut contacts, undirected_start, |obstruction| {
                movement.dot(&obstruction.response_normal) <= 0.0
            });
        }
        Ok(contacts)
    }

    /// Returns every overlap at a candidate placement without directional filtering.
    pub fn placement_contacts(
        &self,
        request: PlacementRequest,
    ) -> Result<Vec<StaticContact>, CollisionQueryError> {
        Ok(self
            .placement_contacts_with_policy(
                request,
                CollisionQueryPolicy::RequireCollisionCoverage,
            )?
            .value)
    }

    /// Evaluates placement contacts under one explicit coverage policy.
    pub fn placement_contacts_with_policy(
        &self,
        request: PlacementRequest,
        policy: CollisionQueryPolicy,
    ) -> Result<UncoveredCollisionQuery<Vec<StaticContact>>, CollisionQueryError> {
        self.placement_contacts_on_surface(request, policy, TerrainCollisionSurfaceKind::Immersed)
    }

    /// Stationary contacts using the same terrain geometry as the caller's continuous queries.
    pub(super) fn placement_contacts_on_surface(
        &self,
        request: PlacementRequest,
        policy: CollisionQueryPolicy,
        terrain_surface: TerrainCollisionSurfaceKind,
    ) -> Result<UncoveredCollisionQuery<Vec<StaticContact>>, CollisionQueryError> {
        let sweep = SphereSweep {
            anchor: request.anchor,
            start: request.center,
            end: request.center,
            radius: request.radius,
        };
        validate_sweep(sweep)?;
        let touched = touched_landblocks(sweep);
        let value = self.contacts_on_surface(
            StaticContactRequest {
                touched: &touched,
                anchor: request.anchor,
                center: request.center,
                radius: request.radius,
                movement: None,
                placement: request.placement,
            },
            terrain_surface,
        );
        self.complete_query(policy, &touched, request.placement, value)
    }

    /// Returns optional body-primary restrictions at a stationary placement.
    pub fn placement_restrictions(
        &self,
        request: PlacementRestrictionRequest,
    ) -> Result<Vec<StaticContact>, CollisionQueryError> {
        Ok(self
            .placement_restrictions_with_policy(
                request,
                CollisionQueryPolicy::RequireCollisionCoverage,
            )?
            .value)
    }

    /// Evaluates optional placement restrictions under one explicit coverage policy.
    pub fn placement_restrictions_with_policy(
        &self,
        request: PlacementRestrictionRequest,
        policy: CollisionQueryPolicy,
    ) -> Result<UncoveredCollisionQuery<Vec<StaticContact>>, CollisionQueryError> {
        let sweep = SphereSweep {
            anchor: request.anchor,
            start: request.center,
            end: request.center,
            radius: request.radius,
        };
        validate_sweep(sweep)?;
        let touched = touched_landblocks(sweep);
        let value = if entirely_water_restriction_participates(request.placement, request.filter) {
            self.entirely_water_contacts(&touched, request.anchor, request.center, None)
        } else {
            Vec::new()
        };
        self.complete_query(policy, &touched, request.placement, value)
    }

    /// Returns authored surfaces reachable by lowering the sphere within a finite distance.
    ///
    /// This query reports geometry only. Grounded response policy owns the walkable-normal test.
    pub fn support_contacts(
        &self,
        request: SupportRequest,
    ) -> Result<Vec<SupportContact>, CollisionQueryError> {
        self.support_query(request.into())
    }

    /// Shares coverage, ownership and shape selection for ordinary footing and stair admission.
    pub(super) fn support_query(
        &self,
        query: SupportQuery,
    ) -> Result<Vec<SupportContact>, CollisionQueryError> {
        let SupportQuery {
            sphere: request,
            probe,
        } = query;
        let (maximum_drop, maximum_rise) = probe.column_limits();
        validate_probe(request, maximum_drop, maximum_rise)?;
        let sweep = SphereSweep {
            anchor: request.anchor,
            start: request.center,
            end: request.center - Vector3::new(0.0, 0.0, maximum_drop),
            radius: request.radius,
        };
        let touched = touched_landblocks(sweep);
        self.require_query_coverage(&touched, request.placement)?;

        let mut supports = Vec::new();
        // Terrain grounding does not use CPolygon's walk_interp rule. Keep its
        // existing bounded column; the finite stair allowance belongs to BSP faces.
        let terrain_probe = SupportProbe::Column {
            maximum_drop,
            maximum_rise,
        };
        for owner in &touched {
            let Some(asset) = self.landblock_asset(*owner) else {
                continue;
            };
            let local_center = anchor_to_landblock(request.center, request.anchor, *owner);
            if request.placement.reaches_outdoors {
                // A settle probe is vertical, so its planar reach is only the sphere radius; the
                // drop and rise change which triangles can be reached in Z, not in XY.
                for cell in overlapped_terrain_cells(&asset.terrain, local_center, request.radius) {
                    for triangle in &cell.immersed_triangles {
                        let plane_d = -triangle.normal.dot(&triangle.vertices[0]);
                        if let Some(support) = terrain_probe.on_polygon(
                            || triangle.vertices.iter().copied(),
                            triangle.normal,
                            plane_d,
                            local_center,
                            request.radius,
                        ) {
                            supports.push(SupportContact {
                                source: SupportSource::World(
                                    self.owner_proof(*owner).expect(
                                        "selected terrain owner must have a product revision",
                                    ),
                                ),
                                normal: support.normal,
                                height_delta: support.height_delta,
                                feature: support.feature,
                            });
                        }
                    }
                }
            }
        }
        let query_cells =
            GlobalCellRange::from_sphere(request.anchor, request.center, request.radius);
        let mut collider_scratch = Vec::new();
        for selected in
            self.selected_colliders_with(query_cells, request.placement, &mut collider_scratch)
        {
            let reference = selected.reference;
            let local_center = anchor_to_landblock(request.center, request.anchor, reference.owner);
            // One contract mapping for every shape's supports.
            let mut push = |support: super::bsp_query::ShapeSupport| {
                supports.push(SupportContact {
                    source: SupportSource::World(
                        self.owner_proof(reference.owner)
                            .expect("selected collider owner must have a product revision"),
                    ),
                    normal: support.normal,
                    height_delta: support.height_delta,
                    feature: support.feature,
                });
            };
            selected
                .support
                .visit(local_center, request.radius, probe, &mut push);
        }
        Ok(supports)
    }

    /// Resolves both the center-containing cell and every collision cell reached by one sphere.
    ///
    /// Retail seeds the prior EnvCell (or outdoor land cells), expands the touched-cell array
    /// through portals, then separately selects the cell containing sphere zero's center.
    pub fn transit_cell(
        &self,
        request: CellTransitRequest,
    ) -> Result<SpatialMembership, CollisionQueryError> {
        let uncovered = self.transit_cell_allow_uncovered(request)?;
        if let Some(owner) = uncovered.unavailable_owner {
            return Err(CollisionQueryError::UnavailableOwner { owner: owner.0 });
        }
        Ok(uncovered.value)
    }

    /// Expands one physics-BSP object's source cell through every portal reached by its placed
    /// part boxes, matching retail's `find_bbox_cell_list` shadow traversal.
    pub(crate) fn part_box_membership(
        &self,
        anchor: Guid,
        parts: &[PlacedCollisionShape],
        committed_cell: Option<Guid>,
    ) -> Result<SpatialMembership, CollisionQueryError> {
        let mut placement = committed_cell
            .map(SpatialMembership::interior)
            .unwrap_or_else(SpatialMembership::outdoor);

        if placement.reaches_outdoors {
            // Retail unions multipart bounds before choosing outdoor cells, then tests every
            // part against each registered building. Coverage and entrance lookup must use
            // that same rectangle, including gaps between parts.
            if let Some(range) = part_cell_bounds(anchor, parts.iter()) {
                for target_owner in range.owners() {
                    if !self.landblocks.contains_key(&target_owner) {
                        return Err(CollisionQueryError::UnavailableOwner {
                            owner: target_owner.0,
                        });
                    }
                }
                for (owner, volume, portal, _) in self.outdoor_entrances(range) {
                    if parts.iter().any(|part| {
                        part_reaches_building_portal(part, anchor.0, volume, owner.0, portal)
                            && part_box_intersects_volume(part, anchor.0, volume, owner.0)
                    }) {
                        let cell = Guid((owner.0 & 0xffff_0000) | u32::from(volume.cell_selector));
                        if !placement.reached_env_cells.contains(&cell) {
                            placement.reached_env_cells.push(cell);
                        }
                    }
                }
            }
        }

        let mut index = 0;
        while index < placement.reached_env_cells.len() {
            let source_cell = placement.reached_env_cells[index];
            index += 1;
            let owner = landblock_key(source_cell);
            let asset = self
                .landblocks
                .get(&owner)
                .map(|product| &product.asset)
                .ok_or(CollisionQueryError::UnavailableOwner { owner: owner.0 })?;
            let source = asset
                .static_geometry
                .cell_volume((source_cell.0 & 0xffff) as u16)
                .ok_or(CollisionQueryError::UnknownMotionCell {
                    cell: source_cell.0,
                })?;
            for portal in &source.portals {
                if !parts
                    .iter()
                    .any(|part| part_reaches_portal(part, anchor.0, source, owner.0, portal))
                {
                    continue;
                }
                match portal.target {
                    CellCollisionPortalTarget::Outdoor => placement.reaches_outdoors = true,
                    CellCollisionPortalTarget::EnvCell(selector) => {
                        let target_cell = Guid((owner.0 & 0xffff_0000) | u32::from(selector));
                        let target = asset.static_geometry.cell_volume(selector).ok_or(
                            CollisionQueryError::UnknownMotionCell {
                                cell: target_cell.0,
                            },
                        )?;
                        if !parts
                            .iter()
                            .any(|part| part_box_intersects_volume(part, anchor.0, target, owner.0))
                        {
                            continue;
                        }
                        if !placement.reached_env_cells.contains(&target_cell) {
                            placement.reached_env_cells.push(target_cell);
                        }
                    }
                }
            }
        }
        Ok(placement)
    }

    /// Resolves placement from installed topology while honestly reporting missing query coverage.
    ///
    /// This is reserved for authoritative placement and presentation consumers. Physical-body
    /// transactions use [`Self::transit_cell`] so unavailable coverage cannot be mistaken for
    /// collision-proven open space.
    pub fn transit_cell_allow_uncovered(
        &self,
        request: CellTransitRequest,
    ) -> Result<UncoveredCollisionQuery<SpatialMembership>, CollisionQueryError> {
        self.transit_cell_allow_uncovered_internal(request, false)
    }

    fn transit_cell_allow_uncovered_internal(
        &self,
        request: CellTransitRequest,
        allow_zero_radius: bool,
    ) -> Result<UncoveredCollisionQuery<SpatialMembership>, CollisionQueryError> {
        if let Some(previous_cell) = request.previous_cell
            && !self.contains_env_cell(previous_cell)
        {
            return Err(CollisionQueryError::UnknownMotionCell {
                cell: previous_cell.0,
            });
        }
        let sweep = SphereSweep {
            anchor: request.anchor,
            start: request.center,
            end: request.center,
            radius: request.radius,
        };
        validate_sweep_radius(sweep, allow_zero_radius)?;
        let touched = touched_landblocks(sweep);
        let value = self.transit_cell_installed(request, &touched);
        Ok(UncoveredCollisionQuery {
            unavailable_owner: self.first_unavailable_query_owner(&touched, &value),
            value,
        })
    }

    /// Resolves placement using only currently installed owners touched by `request.center`.
    fn transit_cell_installed(
        &self,
        request: CellTransitRequest,
        touched: &[Guid],
    ) -> SpatialMembership {
        let mut placement = if request.previous_cell.is_some() {
            SpatialMembership {
                committed_cell: None,
                reaches_outdoors: false,
                reached_env_cells: Vec::new(),
            }
        } else {
            SpatialMembership::outdoor()
        };

        if let Some(previous_cell) = request.previous_cell {
            let owner = landblock_key(previous_cell);
            if let Some(asset) = self.landblock_asset(owner)
                && asset
                    .static_geometry
                    .cell_volume((previous_cell.0 & 0xffff) as u16)
                    .is_some()
            {
                let local = anchor_to_landblock(request.center, request.anchor, owner);
                placement.reached_env_cells.push(previous_cell);
                expand_reached_cells(asset, owner, local, request.radius, &mut placement);
                placement.committed_cell = containing_reached_cell(asset, local, &placement);
                if placement.committed_cell.is_none() && !placement.reaches_outdoors {
                    placement.committed_cell = seam_reached_cell(asset, local, &placement);
                }
                if !placement.reaches_outdoors {
                    return placement;
                }
            }
        }

        let range = GlobalCellRange::from_sphere(request.anchor, request.center, request.radius);
        for (owner, volume, _, _) in self.outdoor_entrances(range) {
            let local = anchor_to_landblock(request.center, request.anchor, owner);
            let cell = Guid((owner.0 & 0xffff_0000) | u32::from(volume.cell_selector));
            if volume_reaches(volume, local, request.radius)
                && !placement.reached_env_cells.contains(&cell)
            {
                placement.reached_env_cells.push(cell);
            }
        }
        for owner in touched.iter().copied() {
            let local = anchor_to_landblock(request.center, request.anchor, owner);
            let Some(asset) = self.landblock_asset(owner) else {
                continue;
            };
            expand_reached_cells(asset, owner, local, request.radius, &mut placement);
            if placement.committed_cell.is_none() {
                placement.committed_cell = containing_reached_cell(asset, local, &placement);
            }
        }
        placement
    }

    /// Retail outdoor cells consult their registered building, then its portal destinations. An
    /// interior's outside endpoint alone supplies no entrance. The index is rebuilt with the
    /// immutable scene.
    fn outdoor_entrances(
        &self,
        range: GlobalCellRange,
    ) -> impl Iterator<Item = (Guid, &CellVolume, &CellCollisionPortal, (i32, i32))> {
        range.cells().flat_map(move |cell| {
            self.static_index
                .outdoor_entrances
                .get(&cell)
                .into_iter()
                .flatten()
                .map(move |entry| {
                    let volume = &self.landblocks[&entry.owner]
                        .asset
                        .static_geometry
                        .cell_volumes()[entry.volume_index];
                    (
                        entry.owner,
                        volume,
                        &volume.portals[entry.portal_index],
                        cell,
                    )
                })
        })
    }

    fn has_outdoor_entrance(&self, range: GlobalCellRange) -> bool {
        !self.static_index.outdoor_entrances.is_empty()
            && range
                .cells()
                .any(|cell| self.static_index.outdoor_entrances.contains_key(&cell))
    }

    fn first_unavailable_query_owner(
        &self,
        touched: &[Guid],
        placement: &SpatialMembership,
    ) -> Option<Guid> {
        let outdoor = if placement.reaches_outdoors {
            touched.iter().copied()
        } else {
            [].iter().copied()
        };
        outdoor
            .chain(
                placement
                    .reached_env_cells
                    .iter()
                    .copied()
                    .map(landblock_key),
            )
            .filter(|owner| !self.landblocks.contains_key(owner))
            .min()
    }

    fn require_query_coverage(
        &self,
        touched: &[Guid],
        placement: &SpatialMembership,
    ) -> Result<(), CollisionQueryError> {
        if let Some(owner) = self.first_unavailable_query_owner(touched, placement) {
            return Err(CollisionQueryError::UnavailableOwner { owner: owner.0 });
        }
        Ok(())
    }

    fn complete_query<T>(
        &self,
        policy: CollisionQueryPolicy,
        touched: &[Guid],
        placement: &SpatialMembership,
        value: T,
    ) -> Result<UncoveredCollisionQuery<T>, CollisionQueryError> {
        let unavailable_owner = self.first_unavailable_query_owner(touched, placement);
        if policy == CollisionQueryPolicy::RequireCollisionCoverage
            && let Some(owner) = unavailable_owner
        {
            return Err(CollisionQueryError::UnavailableOwner { owner: owner.0 });
        }
        Ok(UncoveredCollisionQuery {
            value,
            unavailable_owner,
        })
    }

    /// Attaches exact, prior-cell-seeded placement transitions to accepted geometric motion.
    ///
    /// This operation does not solve collision or predict future motion. Callers provide every
    /// accepted bend. The scene only inserts directed portal boundaries and derives the complete
    /// spatial membership valid at each retained point.
    pub fn transit_motion_path(
        &self,
        request: PlacedMotionPathRequest<'_>,
    ) -> Result<PlacedMotionPath, CollisionQueryError> {
        validate_motion_waypoints(request.waypoints)?;
        let (initial_placement, initial_recovery) = match request.previous_cell {
            Some(cell) => self.infer_placement_from_cell(
                request.anchor,
                request.start,
                request.radius,
                Some(cell),
                false,
            )?,
            // A new body query may enter a building after the preceding query committed
            // outdoors and rebased the body. Ray roots and path endpoints retain their
            // explicit domain instead; they do not start a fresh body-placement search.
            None => (
                self.transit_cell_allow_uncovered(CellTransitRequest {
                    anchor: request.anchor,
                    previous_cell: None,
                    center: request.start,
                    radius: request.radius,
                })?
                .value,
                None,
            ),
        };
        let mut path = PlacedMotionPath {
            anchor: landblock_key(request.anchor),
            initial: PlacedMotionPoint {
                center: request.start,
                placement: initial_placement,
                recovery: initial_recovery,
            },
            legs: Vec::new(),
        };
        let mut geometric_start = request.start;
        let mut geometric_start_fraction = 0.0;
        let mut current_cell = path.initial.placement.committed_cell;

        for waypoint in request.waypoints {
            let segment_leg_start = path.legs.len();
            let sweep = SphereSweep {
                anchor: request.anchor,
                start: geometric_start,
                end: waypoint.center,
                radius: request.radius,
            };
            validate_sweep_radius(sweep, false)?;
            let touched = touched_landblocks(sweep);
            let segment = PlacementMotionSegment {
                anchor: request.anchor,
                start: geometric_start,
                end: waypoint.center,
                radius: request.radius,
                touched: &touched,
            };
            current_cell = self.append_portal_transitions(
                &mut path,
                segment,
                geometric_start_fraction,
                waypoint.end_fraction,
                current_cell,
                false,
            )?;

            let inferred = self.infer_placement_from_cell(
                request.anchor,
                waypoint.center,
                request.radius,
                current_cell,
                false,
            )?;
            let (placement, recovery) = match waypoint.placement {
                MotionWaypointPlacement::Traverse => inferred,
                MotionWaypointPlacement::Committed(cell) if inferred.0.committed_cell() == cell => {
                    // Preserve explicit containment recovery when it agrees with collision
                    // response; this is the graceful escape path for an invalid retained cell.
                    inferred
                }
                MotionWaypointPlacement::Committed(cell) => {
                    // Collision response already validated this endpoint and its placement. A
                    // contradictory ordinary traversal is a numerical portal graze, so none of
                    // that segment's inferred transitions may leak into the authoritative path.
                    path.legs.truncate(segment_leg_start);
                    self.infer_placement_from_cell(
                        request.anchor,
                        waypoint.center,
                        request.radius,
                        cell,
                        false,
                    )?
                }
            };
            append_motion_leg(
                &mut path,
                waypoint.end_fraction,
                PlacedMotionPoint {
                    center: waypoint.center,
                    placement,
                    recovery,
                },
            );
            current_cell = path.final_point().placement.committed_cell;
            geometric_start = waypoint.center;
            geometric_start_fraction = waypoint.end_fraction;
        }

        Ok(path)
    }

    /// Appends directed center crossings; endpoint containment belongs to the caller.
    fn append_portal_transitions(
        &self,
        path: &mut PlacedMotionPath,
        segment: PlacementMotionSegment<'_>,
        start_fraction: f32,
        end_fraction: f32,
        mut current_cell: Option<Guid>,
        allow_zero_radius: bool,
    ) -> Result<Option<Guid>, CollisionQueryError> {
        let mut transition_count = 0;
        // No crossing has been consumed yet: a doorway at the segment start is eligible.
        let mut cursor = None;
        while let Some(transition) = self.next_placement_transition(
            segment,
            cursor,
            current_cell,
            PortalTraversalPolicy::Physical,
        )? {
            transition_count += 1;
            if transition_count > self.motion_transition_limit {
                return Err(CollisionQueryError::MotionTransitionLimitExceeded);
            }
            let center = interpolate_point(segment.start, segment.end, transition.fraction);
            let (placement, recovery) = self.infer_placement_from_cell(
                segment.anchor,
                center,
                segment.radius,
                transition.target_cell,
                allow_zero_radius,
            )?;
            let end_fraction =
                start_fraction + (end_fraction - start_fraction) * transition.fraction;
            append_motion_leg(
                path,
                end_fraction,
                PlacedMotionPoint {
                    center,
                    placement,
                    recovery,
                },
            );
            current_cell = path.final_point().placement.committed_cell;
            cursor = Some(transition.fraction);
        }
        Ok(current_cell)
    }

    /// Builds candidate domains for collision without recovering the unaccepted endpoint.
    /// Initial placement still uses ordinary recovery: an invalid retained start is distinct
    /// from a proposed endpoint behind a solid floor or wall.
    fn sweep_candidate_membership(
        &self,
        sweep: SphereSweep,
        previous_cell: Option<Guid>,
    ) -> Result<SpatialMembership, CollisionQueryError> {
        if previous_cell.is_none()
            && !self.has_outdoor_entrance(static_sphere_sweep::swept_query_cells(sweep))
        {
            return Ok(SpatialMembership::outdoor());
        }
        let (placement, recovery) = self.infer_placement_from_cell(
            sweep.anchor,
            sweep.start,
            sweep.radius,
            previous_cell,
            false,
        )?;
        let current_cell = placement.committed_cell();
        let mut path = PlacedMotionPath {
            anchor: landblock_key(sweep.anchor),
            initial: PlacedMotionPoint {
                center: sweep.start,
                placement,
                recovery,
            },
            legs: Vec::new(),
        };
        let touched = touched_landblocks(sweep);
        let current_cell = self.append_portal_transitions(
            &mut path,
            PlacementMotionSegment {
                anchor: sweep.anchor,
                start: sweep.start,
                end: sweep.end,
                radius: sweep.radius,
                touched: &touched,
            },
            0.0,
            1.0,
            current_cell,
            false,
        )?;
        let placement = self
            .transit_cell_allow_uncovered(CellTransitRequest {
                anchor: sweep.anchor,
                previous_cell: current_cell,
                center: sweep.end,
                radius: sweep.radius,
            })?
            .value;
        // Candidate reach does not certify placement at the proposed endpoint. Only the
        // collision-limited path is subsequently allowed to recover and publish a center domain.
        let mut reached = path.initial().placement().clone();
        for leg in path.legs() {
            reached = reached.merge_reached(leg.end().placement().clone());
        }
        Ok(reached.merge_reached(placement))
    }

    /// Infers the center domain from prior-cell-seeded topology, recovering only if unresolved.
    fn infer_placement_from_cell(
        &self,
        anchor: Guid,
        center: Vector3,
        radius: f32,
        previous_cell: Option<Guid>,
        allow_zero_radius: bool,
    ) -> Result<(SpatialMembership, Option<PlacementRecovery>), CollisionQueryError> {
        let mut placement = self
            .transit_cell_allow_uncovered_internal(
                CellTransitRequest {
                    previous_cell,
                    anchor,
                    center,
                    radius,
                },
                allow_zero_radius,
            )?
            .value;
        let recovery = if let Some(previous_cell) =
            previous_cell.filter(|_| placement.center_domain_is_unresolved())
        {
            Some(self.recover_placement(
                anchor,
                center,
                radius,
                previous_cell,
                placement.committed_cell,
                allow_zero_radius,
            )?)
        } else {
            None
        };
        if let Some(PlacementRecovery::Recovered { recovered_cell, .. }) = &recovery {
            placement = self
                .transit_cell_allow_uncovered_internal(
                    CellTransitRequest {
                        previous_cell: *recovered_cell,
                        anchor,
                        center,
                        radius,
                    },
                    allow_zero_radius,
                )?
                .value;
            return Ok((placement, recovery));
        }
        if previous_cell.is_none() {
            // Explicit outdoor ray roots and already traversed path endpoints keep their
            // selected domain. A fresh body query performs its own initial placement above.
            placement.committed_cell = None;
            placement.reaches_outdoors = true;
        }
        Ok((placement, recovery))
    }

    fn recover_placement(
        &self,
        anchor: Guid,
        center: Vector3,
        radius: f32,
        previous_cell: Guid,
        transit_cell: Option<Guid>,
        allow_zero_radius: bool,
    ) -> Result<PlacementRecovery, CollisionQueryError> {
        let sweep = SphereSweep {
            anchor,
            start: center,
            end: center,
            radius,
        };
        validate_sweep_radius(sweep, allow_zero_radius)?;
        let touched = touched_landblocks(sweep);
        let mut candidates = touched
            .into_iter()
            .flat_map(|owner| {
                let local = anchor_to_landblock(center, anchor, owner);
                self.landblock_asset(owner)
                    .into_iter()
                    .flat_map(move |asset| {
                        asset
                            .static_geometry
                            .cell_volumes()
                            .iter()
                            .filter(move |volume| volume_reaches(volume, local, 0.0))
                            .map(move |volume| {
                                Guid((owner.0 & 0xffff_0000) | u32::from(volume.cell_selector))
                            })
                    })
            })
            .collect::<Vec<_>>();
        candidates.sort_unstable();
        candidates.dedup();
        Ok(match candidates.as_slice() {
            [] => PlacementRecovery::Recovered {
                previous_cell,
                recovered_cell: None,
            },
            [cell] => PlacementRecovery::Recovered {
                previous_cell,
                recovered_cell: Some(*cell),
            },
            _ => PlacementRecovery::Ambiguous {
                previous_cell,
                candidates,
                selected_cell: transit_cell,
            },
        })
    }

    fn next_placement_transition(
        &self,
        segment: PlacementMotionSegment<'_>,
        cursor: Option<f32>,
        current_cell: Option<Guid>,
        portal_policy: PortalTraversalPolicy,
    ) -> Result<Option<PlacementTransition>, CollisionQueryError> {
        let segment_length = segment.start.distance(&segment.end);
        if segment_length <= f32::EPSILON {
            return Ok(None);
        }
        let minimum_advance = CELL_PLANE_TOLERANCE / segment_length;
        let mut selected: Option<PlacementTransition> = None;

        if let Some(cell) = current_cell {
            let owner = landblock_key(cell);
            let asset = self
                .landblocks
                .get(&owner)
                .map(|product| &product.asset)
                .ok_or(CollisionQueryError::UnknownMotionCell { cell: cell.0 })?;
            let source = asset
                .static_geometry
                .cell_volume((cell.0 & 0xffff) as u16)
                .ok_or(CollisionQueryError::UnknownMotionCell { cell: cell.0 })?;
            let local_start = source.placement.to_local_space(anchor_to_landblock(
                segment.start,
                segment.anchor,
                owner,
            ));
            let local_end = source.placement.to_local_space(anchor_to_landblock(
                segment.end,
                segment.anchor,
                owner,
            ));
            for portal in &source.portals {
                let portal_start_distance = portal.plane.distance_to_point(&local_start);
                let portal_end_distance = portal.plane.distance_to_point(&local_end);
                let Some(fraction) = directed_plane_crossing_fraction(
                    portal_start_distance,
                    portal_end_distance,
                    portal.positive_side,
                    cursor,
                    minimum_advance,
                ) else {
                    continue;
                };
                if portal_policy == PortalTraversalPolicy::VisibleSelection
                    && !portal_aperture_contains_point(
                        portal,
                        interpolate_point(local_start, local_end, fraction),
                    )
                {
                    continue;
                }
                let (transition_fraction, target_cell) = match portal.target {
                    CellCollisionPortalTarget::Outdoor => (
                        fraction,
                        self.adjacent_outdoor_target_after_crossing(
                            segment,
                            fraction,
                            minimum_advance,
                            cell,
                            portal_target_direction(source, portal),
                        ),
                    ),
                    CellCollisionPortalTarget::EnvCell(selector) => {
                        let target = Guid((owner.0 & 0xffff_0000) | u32::from(selector));
                        let Some(entry_fraction) = self.target_entry_after_crossing(
                            segment,
                            PortalPlaneCrossing {
                                start_distance: portal_start_distance,
                                end_distance: portal_end_distance,
                                fraction,
                                minimum_advance,
                            },
                            target,
                            portal_policy,
                        )?
                        else {
                            continue;
                        };
                        (entry_fraction, Some(target))
                    }
                };
                select_earlier_transition(
                    &mut selected,
                    PlacementTransition {
                        fraction: transition_fraction,
                        target_cell,
                    },
                );
            }
        } else {
            let range = static_sphere_sweep::swept_query_cells(SphereSweep {
                anchor: segment.anchor,
                start: segment.start,
                end: segment.end,
                radius: segment.radius,
            });
            for (owner, source, portal, outdoor_cell) in self.outdoor_entrances(range) {
                let landblock_start = anchor_to_landblock(segment.start, segment.anchor, owner);
                let landblock_end = anchor_to_landblock(segment.end, segment.anchor, owner);
                let local_start = source.placement.to_local_space(landblock_start);
                let local_end = source.placement.to_local_space(landblock_end);
                let portal_start_distance = portal.plane.distance_to_point(&local_start);
                let portal_end_distance = portal.plane.distance_to_point(&local_end);
                let Some(fraction) = directed_plane_crossing_fraction(
                    portal_start_distance,
                    portal_end_distance,
                    !portal.positive_side,
                    cursor,
                    minimum_advance,
                ) else {
                    continue;
                };
                // A long segment may visit the building's bucket far from this crossing.
                // Probe just inside, so a zero-radius ray on a terrain seam reaches the
                // destination's outdoor cell rather than inheriting boundary rounding.
                if !GlobalCellRange::from_sphere(
                    segment.anchor,
                    interpolate_point(
                        segment.start,
                        segment.end,
                        (fraction + minimum_advance).min(1.0),
                    ),
                    segment.radius,
                )
                .contains(outdoor_cell)
                {
                    continue;
                }
                if portal_policy == PortalTraversalPolicy::VisibleSelection
                    && !portal_aperture_contains_point(
                        portal,
                        interpolate_point(local_start, local_end, fraction),
                    )
                {
                    continue;
                }
                let target_cell = Guid((owner.0 & 0xffff_0000) | u32::from(source.cell_selector));
                let Some(entry_fraction) = self.target_entry_after_crossing(
                    segment,
                    PortalPlaneCrossing {
                        start_distance: portal_start_distance,
                        end_distance: portal_end_distance,
                        fraction,
                        minimum_advance,
                    },
                    target_cell,
                    portal_policy,
                )?
                else {
                    continue;
                };
                select_earlier_transition(
                    &mut selected,
                    PlacementTransition {
                        fraction: entry_fraction,
                        target_cell: Some(target_cell),
                    },
                );
            }
        }
        Ok(selected)
    }

    /// Resolves an EnvCell reached directly across a coincident or overlapping outdoor junction,
    /// when unique.
    ///
    /// Retail adds outdoor land cells to the same `CELLARRAY` and continues expanding them into
    /// building entries, committing the first EnvCell whose volume contains the destination point
    /// regardless of whether the two buildings' outdoor portals coincide or overlap (retail data
    /// includes overlapping abutting building doorways up to ~16cm deep, such as `0xec0e0110` /
    /// `0xec0e011c` at 1.76cm and `0xbd740178` / `0xbd740124` at 15.64cm). Our outdoor domain is
    /// implicit, so a just-beyond placement query supplies candidate geometry and admits any
    /// uniquely matching registered entrance whose plane was crossed on or before `fraction +
    /// minimum_advance` (covering coincident planes, earlier overlap crossings, and segments that
    /// start inside the overlap band). Body entry retains retail's source query frame; zero-radius
    /// rays follow geometric connectivity.
    fn adjacent_outdoor_target_after_crossing(
        &self,
        segment: PlacementMotionSegment<'_>,
        fraction: f32,
        minimum_advance: f32,
        source_cell: Guid,
        source_outward: Vector3,
    ) -> Option<Guid> {
        let probe_fraction = (fraction + minimum_advance).min(1.0);
        let probe = interpolate_point(segment.start, segment.end, probe_fraction);
        let entry_point = anchor_to_landblock(probe, segment.anchor, landblock_key(source_cell));
        let crossing_limit = fraction + minimum_advance;
        let placement = self.transit_cell_installed(
            CellTransitRequest {
                previous_cell: Some(source_cell),
                anchor: segment.anchor,
                center: probe,
                radius: segment.radius,
            },
            segment.touched,
        );
        let mut candidates = placement
            .reached_env_cells()
            .iter()
            .copied()
            .filter(|cell| *cell != source_cell)
            .filter(|cell| {
                let owner = landblock_key(*cell);
                let local = anchor_to_landblock(probe, segment.anchor, owner);
                let landblock_start = anchor_to_landblock(segment.start, segment.anchor, owner);
                let landblock_end = anchor_to_landblock(segment.end, segment.anchor, owner);
                self.landblock_asset(owner).is_some_and(|asset| {
                    asset
                        .static_geometry
                        .cell_volume((cell.0 & 0xffff) as u16)
                        .is_some_and(|volume| {
                            let local_start = volume.placement.to_local_space(landblock_start);
                            let local_end = volume.placement.to_local_space(landblock_end);
                            (segment.radius == 0.0
                                || retail_building_entry_reaches(
                                    volume,
                                    entry_point,
                                    segment.radius,
                                ))
                                && volume_reaches(volume, local, 0.0)
                                && volume.portals.iter().any(|portal| {
                                    outdoor_portal_entered_by_crossing(
                                        source_outward,
                                        volume,
                                        portal,
                                        local_start,
                                        local_end,
                                        crossing_limit,
                                    )
                                })
                        })
                })
            })
            .collect::<Vec<_>>();
        candidates.sort_unstable();
        candidates.dedup();
        match candidates.as_slice() {
            [target] => Some(*target),
            _ => None,
        }
    }

    /// Returns the fraction where `segment` enters `target_cell` across the crossed portal seam.
    ///
    /// Clips the remaining segment against `target_cell`'s convex containment planes rather than
    /// probing a single point `CELL_PLANE_TOLERANCE` past the source plane, so rotated EnvCell
    /// placements with sub-millimeter authored air gaps still transition cleanly at any angle.
    fn target_entry_after_crossing(
        &self,
        segment: PlacementMotionSegment<'_>,
        crossing: PortalPlaneCrossing,
        target_cell: Guid,
        portal_policy: PortalTraversalPolicy,
    ) -> Result<Option<f32>, CollisionQueryError> {
        let owner = landblock_key(target_cell);
        let target = self
            .landblocks
            .get(&owner)
            .map(|product| &product.asset)
            .and_then(|asset| {
                asset
                    .static_geometry
                    .cell_volume((target_cell.0 & 0xffff) as u16)
            })
            .ok_or(CollisionQueryError::UnknownMotionCell {
                cell: target_cell.0,
            })?;
        let landblock_start = anchor_to_landblock(segment.start, segment.anchor, owner);
        let landblock_end = anchor_to_landblock(segment.end, segment.anchor, owner);
        // Reject crossings on the infinite portal plane outside the shared doorway before clipping.
        let crossing_point = interpolate_point(landblock_start, landblock_end, crossing.fraction);
        if !volume_reaches(target, crossing_point, PORTAL_SEAM_TOLERANCE) {
            return Ok(None);
        }
        let Some(entry) =
            segment_volume_entry(target, landblock_start, landblock_end, crossing.fraction)
        else {
            // A visibility ray that stopped on the source portal cap at fraction 1.0 has already
            // passed aperture containment and seam proximity above, so admit the crossing into
            // the adjacent cell even across a sub-millimeter gap.
            return Ok((portal_policy == PortalTraversalPolicy::VisibleSelection
                && crossing.fraction == 1.0)
                .then_some(1.0));
        };
        let normal_gap = (crossing.start_distance
            + (crossing.end_distance - crossing.start_distance) * entry.entry_fraction)
            .abs();
        if normal_gap > PORTAL_SEAM_TOLERANCE {
            return Ok(None);
        }
        let probe_fraction = (entry.entry_fraction + crossing.minimum_advance).min(1.0);
        if entry.exit_fraction < probe_fraction {
            return Ok(None);
        }
        Ok(Some(entry.entry_fraction))
    }

    fn contacts(&self, request: StaticContactRequest<'_>) -> Vec<StaticContact> {
        self.contacts_on_surface(request, TerrainCollisionSurfaceKind::Immersed)
    }

    fn contacts_on_surface(
        &self,
        request: StaticContactRequest<'_>,
        terrain_surface: TerrainCollisionSurfaceKind,
    ) -> Vec<StaticContact> {
        let mut contacts = Vec::new();
        for owner in request.touched {
            let Some(asset) = self.landblock_asset(*owner) else {
                continue;
            };
            let local_center = anchor_to_landblock(request.center, request.anchor, *owner);
            if request.placement.reaches_outdoors {
                for cell in overlapped_terrain_cells(&asset.terrain, local_center, request.radius) {
                    for triangle in cell.triangles(terrain_surface) {
                        let contact = match terrain_surface {
                            TerrainCollisionSurfaceKind::Immersed => {
                                terrain_contact(triangle, local_center, request.radius)
                            }
                            TerrainCollisionSurfaceKind::Authored => {
                                terrain_clearance_contact(triangle, local_center, request.radius)
                            }
                        };
                        if let Some(contact) = contact
                            && request
                                .movement
                                .is_none_or(|delta| delta.dot(&contact.normal) < 0.0)
                        {
                            contacts.push(StaticContact {
                                normal: contact.normal,
                                depth: contact.depth,
                            });
                        }
                    }
                }
            }
        }
        let _ = self.visit_static_collider_contacts(
            request.anchor,
            request.placement,
            request.center,
            request.radius,
            |contact| {
                if request
                    .movement
                    .is_none_or(|delta| delta.dot(&contact.normal) < 0.0)
                {
                    contacts.push(StaticContact {
                        normal: contact.normal,
                        depth: contact.depth,
                    });
                }
                std::ops::ControlFlow::Continue(())
            },
        );
        contacts
    }

    /// Synthesizes retail's whole-landblock water restriction as center-based boundary
    /// contacts.
    ///
    /// Retail env collisions query rejects an `ENTIRELY_WATER` landblock before ordinary
    /// terrain response for bodies without the viewer or missile exemptions. The sphere radius
    /// intentionally does not move this boundary.
    fn entirely_water_contacts(
        &self,
        touched: &[Guid],
        anchor: Guid,
        center: Vector3,
        movement: Option<Vector3>,
    ) -> Vec<StaticContact> {
        let mut contacts = Vec::new();
        for owner in touched {
            let Some(asset) = self.landblock_asset(*owner) else {
                continue;
            };
            if !asset.terrain.entirely_water {
                continue;
            }
            let end = anchor_to_landblock(center, anchor, *owner);
            if !inside_landblock_xy(end) {
                continue;
            }
            let start = movement.map_or(end, |delta| end - delta);
            let mut entered = false;
            if start.x < 0.0 {
                contacts.push(StaticContact {
                    normal: Vector3::new(-1.0, 0.0, 0.0),
                    depth: end.x.max(0.0),
                });
                entered = true;
            } else if start.x >= METERS_PER_LANDBLOCK {
                contacts.push(StaticContact {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    depth: (METERS_PER_LANDBLOCK - end.x).max(0.0),
                });
                entered = true;
            }
            if start.y < 0.0 {
                contacts.push(StaticContact {
                    normal: Vector3::new(0.0, -1.0, 0.0),
                    depth: end.y.max(0.0),
                });
                entered = true;
            } else if start.y >= METERS_PER_LANDBLOCK {
                contacts.push(StaticContact {
                    normal: Vector3::new(0.0, 1.0, 0.0),
                    depth: (METERS_PER_LANDBLOCK - end.y).max(0.0),
                });
                entered = true;
            }
            if !entered {
                contacts.push(nearest_landblock_exit(end));
            }
        }
        contacts
    }

    fn selected_colliders_with<'a>(
        &'a self,
        query_cells: GlobalCellRange,
        placement: &'a SpatialMembership,
        scratch: &'a mut Vec<ColliderReference>,
    ) -> impl Iterator<Item = SelectedCollider<'a>> + 'a {
        // Shadow selection owns ordering/deduplication; stream geometry without another buffer.
        self.static_index
            .select_colliders(query_cells, placement, scratch)
            .iter()
            .copied()
            .map(move |reference| {
                let product = &self.landblocks[&reference.owner];
                let collider = &product.asset.static_geometry.colliders[reference.collider_index];
                // Retail keeps a reached building in the cell array but disables its BSP
                // center-solid test after any retained sphere reaches an EnvCell. Authored
                // polygons remain eligible for walls and walkable support (`bldg_check` and
                // `hits_interior_cell`).
                let center_solid = !matches!(
                    collider.source_placement,
                    StaticColliderPlacement::BuildingShell { .. }
                ) || !placement.reaches_interior_in(reference.owner);
                SelectedCollider {
                    reference,
                    collider,
                    support: &product.support[reference.collider_index],
                    center_solid,
                }
            })
    }
}

/// Returns every 24-meter outdoor land cell shadowed by one multipart static as one rectangle.
fn outdoor_cell_bounds(
    owner: Guid,
    collider_indices: &[usize],
    colliders: &[PlacedCollider],
) -> GlobalCellRange {
    part_cell_bounds(
        owner,
        collider_indices
            .iter()
            .map(|&index| &colliders[index].geometry),
    )
    .expect("a collidable static placement has at least one part box")
}

/// Outdoor cells touched by the combined planar bounds of a multipart object.
fn part_cell_bounds<'a>(
    owner: Guid,
    parts: impl Iterator<Item = &'a PlacedCollisionShape>,
) -> Option<GlobalCellRange> {
    parts
        .map(|part| {
            GlobalCellRange::from_local_extent(owner, part.bounds.minimum(), part.bounds.maximum())
        })
        .reduce(|left, right| GlobalCellRange {
            minimum: (
                left.minimum.0.min(right.minimum.0),
                left.minimum.1.min(right.minimum.1),
            ),
            maximum: (
                left.maximum.0.max(right.maximum.0),
                left.maximum.1.max(right.maximum.1),
            ),
        })
}

fn outdoor_cell_coordinates(owner: Guid, point: Vector3) -> (i32, i32) {
    let range = GlobalCellRange::from_local_extent(owner, point, point);
    range.minimum
}

fn point_between_landblocks(point: Vector3, source_owner: u32, target_owner: u32) -> Vector3 {
    Vector3::new(
        point.x
            + ((((source_owner >> 24) & 0xff) as i32 - ((target_owner >> 24) & 0xff) as i32)
                as f32
                * METERS_PER_LANDBLOCK),
        point.y
            + ((((source_owner >> 16) & 0xff) as i32 - ((target_owner >> 16) & 0xff) as i32)
                as f32
                * METERS_PER_LANDBLOCK),
        point.z,
    )
}

/// Applies retail's reverse portal-side test when a building admits an outdoor static.
fn part_reaches_building_portal(
    collider: &PlacedCollisionShape,
    collider_owner: u32,
    target: &CellVolume,
    target_owner: u32,
    portal: &CellCollisionPortal,
) -> bool {
    let bounds_radius = collider.bounds.circumradius();
    let sphere_center = target.placement.to_local_space(point_between_landblocks(
        collider.bounds.center(),
        collider_owner,
        target_owner,
    ));
    let sphere_distance = portal.plane.distance_to_point(&sphere_center);
    if portal.positive_side {
        if sphere_distance > bounds_radius + CELL_PLANE_TOLERANCE {
            return false;
        }
    } else if sphere_distance < -bounds_radius - CELL_PLANE_TOLERANCE {
        return false;
    }
    let distances = part_box_in_cell(collider, collider_owner, target, target_owner)
        .map(|corner| portal.plane.distance_to_point(&corner));
    if portal.positive_side {
        distances
            .into_iter()
            .any(|distance| distance >= -CELL_PLANE_TOLERANCE)
    } else {
        distances
            .into_iter()
            .any(|distance| distance <= CELL_PLANE_TOLERANCE)
    }
}

/// Derives retail-style per-cell shadow membership for every part of one indoor static placement.
fn static_reached_cells(
    cell_owner: u32,
    source_cell: u32,
    collider_owner: u32,
    collider_indices: &[usize],
    colliders: &[PlacedCollider],
    geometry: &LandblockColliders,
) -> Result<Vec<u16>, CollisionSceneUpdateError> {
    let source_selector = source_cell as u16;
    if geometry.cell_volume(source_selector).is_none() {
        return Err(CollisionSceneUpdateError::MissingSourceCell {
            owner: cell_owner,
            cell: source_cell,
        });
    }

    let mut reached = vec![source_selector];
    let mut index = 0;
    while index < reached.len() {
        let current_selector = reached[index];
        index += 1;
        let source = geometry
            .cell_volume(current_selector)
            .expect("reached cells are validated before insertion");
        for portal in &source.portals {
            let CellCollisionPortalTarget::EnvCell(target_selector) = portal.target else {
                continue;
            };
            if reached.contains(&target_selector) {
                continue;
            }
            let target = geometry.cell_volume(target_selector).ok_or(
                CollisionSceneUpdateError::MissingTargetCell {
                    owner: cell_owner,
                    cell: (cell_owner & 0xffff_0000) | u32::from(target_selector),
                },
            )?;
            if collider_indices.iter().copied().any(|collider_index| {
                let collider = &colliders[collider_index];
                part_reaches_portal(collider, collider_owner, source, cell_owner, portal)
                    && part_box_intersects_volume(collider, collider_owner, target, cell_owner)
            }) {
                reached.push(target_selector);
            }
        }
    }
    Ok(reached)
}

/// Mirrors retail's sphere broad phase followed by its authored part-box portal-side test.
fn part_reaches_portal(
    collider: &PlacedCollisionShape,
    collider_owner: u32,
    source: &CellVolume,
    cell_owner: u32,
    portal: &CellCollisionPortal,
) -> bool {
    let bounds_radius = collider.bounds.circumradius();
    let sphere_center = source.placement.to_local_space(point_between_landblocks(
        collider.bounds.center(),
        collider_owner,
        cell_owner,
    ));
    let sphere_distance = portal.plane.distance_to_point(&sphere_center);
    if portal.positive_side {
        if sphere_distance < -bounds_radius - CELL_PLANE_TOLERANCE {
            return false;
        }
    } else if sphere_distance > bounds_radius + CELL_PLANE_TOLERANCE {
        return false;
    }

    let distances = part_box_in_cell(collider, collider_owner, source, cell_owner)
        .map(|corner| portal.plane.distance_to_point(&corner));
    if portal.positive_side {
        distances
            .into_iter()
            .any(|distance| distance >= -CELL_PLANE_TOLERANCE)
    } else {
        distances
            .into_iter()
            .any(|distance| distance <= CELL_PLANE_TOLERANCE)
    }
}

fn part_box_intersects_volume(
    collider: &PlacedCollisionShape,
    collider_owner: u32,
    volume: &CellVolume,
    cell_owner: u32,
) -> bool {
    let bounds = part_box_in_cell(collider, collider_owner, volume, cell_owner);
    volume.planes.iter().all(|plane| {
        bounds
            .iter()
            .any(|corner| plane.distance_to_point(corner) >= -CELL_PLANE_TOLERANCE)
    })
}

/// Returns the cell-local axis-aligned bounds of one transformed part.
fn part_box_in_cell(
    collider: &PlacedCollisionShape,
    collider_owner: u32,
    volume: &CellVolume,
    cell_owner: u32,
) -> [Vector3; 8] {
    let transformed = collider.placed_box_corners().map(|corner| {
        volume.placement.to_local_space(point_between_landblocks(
            corner,
            collider_owner,
            cell_owner,
        ))
    });
    axis_box_corners(transformed)
}

fn axis_box_corners(points: [Vector3; 8]) -> [Vector3; 8] {
    let mut minimum = points[0];
    let mut maximum = points[0];
    for point in points.into_iter().skip(1) {
        minimum.x = minimum.x.min(point.x);
        minimum.y = minimum.y.min(point.y);
        minimum.z = minimum.z.min(point.z);
        maximum.x = maximum.x.max(point.x);
        maximum.y = maximum.y.max(point.y);
        maximum.z = maximum.z.max(point.z);
    }
    [
        Vector3::new(minimum.x, minimum.y, minimum.z),
        Vector3::new(minimum.x, minimum.y, maximum.z),
        Vector3::new(minimum.x, maximum.y, minimum.z),
        Vector3::new(minimum.x, maximum.y, maximum.z),
        Vector3::new(maximum.x, minimum.y, minimum.z),
        Vector3::new(maximum.x, minimum.y, maximum.z),
        Vector3::new(maximum.x, maximum.y, minimum.z),
        Vector3::new(maximum.x, maximum.y, maximum.z),
    ]
}

fn expand_reached_cells(
    asset: &LandblockCollisionAsset,
    owner: Guid,
    landblock_point: Vector3,
    radius: f32,
    placement: &mut SpatialMembership,
) {
    let mut index = 0;
    while index < placement.reached_env_cells.len() {
        let source_cell = placement.reached_env_cells[index];
        index += 1;
        if landblock_key(source_cell) != owner {
            continue;
        }
        let Some(source) = asset
            .static_geometry
            .cell_volume((source_cell.0 & 0xffff) as u16)
        else {
            continue;
        };
        let source_local = source.placement.to_local_space(landblock_point);
        for portal in &source.portals {
            match portal.target {
                CellCollisionPortalTarget::Outdoor => {
                    let distance = portal.plane.distance_to_point(&source_local);
                    if distance.abs() < radius + CELL_PLANE_TOLERANCE {
                        placement.reaches_outdoors = true;
                    }
                }
                CellCollisionPortalTarget::EnvCell(selector) => {
                    let Some(target) = asset.static_geometry.cell_volume(selector) else {
                        continue;
                    };
                    let target_cell =
                        Guid((owner.0 & 0xffff_0000) | u32::from(target.cell_selector));
                    if volume_reaches(target, landblock_point, radius)
                        && !placement.reached_env_cells.contains(&target_cell)
                    {
                        placement.reached_env_cells.push(target_cell);
                    }
                }
            }
        }
    }
}

fn containing_reached_cell(
    asset: &LandblockCollisionAsset,
    landblock_point: Vector3,
    placement: &SpatialMembership,
) -> Option<Guid> {
    placement
        .reached_env_cells
        .iter()
        .copied()
        // Selectors are owner-local; a reached neighbor can reuse this asset's selector.
        .filter(|cell| landblock_key(*cell).0 == asset.landblock_id)
        .find(|cell| {
            asset
                .static_geometry
                .cell_volume((cell.0 & 0xffff) as u16)
                .is_some_and(|volume| volume_reaches(volume, landblock_point, 0.0))
        })
}

/// Resolves a point resting inside a sub-millimeter authored seam crack between two or more
/// portal-reached EnvCells without widening single-cell wall containment.
fn seam_reached_cell(
    asset: &LandblockCollisionAsset,
    landblock_point: Vector3,
    placement: &SpatialMembership,
) -> Option<Guid> {
    let mut best: Option<(Guid, f32)> = None;
    let mut seam_candidates = 0usize;
    for cell in placement
        .reached_env_cells
        .iter()
        .copied()
        .filter(|cell| landblock_key(*cell).0 == asset.landblock_id)
    {
        let Some(volume) = asset.static_geometry.cell_volume((cell.0 & 0xffff) as u16) else {
            continue;
        };
        let local = volume.placement.to_local_space(landblock_point);
        let min_distance = volume
            .planes
            .iter()
            .map(|plane| plane.distance_to_point(&local))
            .fold(f32::INFINITY, f32::min);
        if min_distance >= -(CELL_PLANE_TOLERANCE + PORTAL_SEAM_TOLERANCE) {
            seam_candidates += 1;
            if best.is_none_or(|(_, best_distance)| min_distance > best_distance) {
                best = Some((cell, min_distance));
            }
        }
    }
    (seam_candidates >= 2).then_some(best?.0)
}

/// Portal-plane crossing facts shared between plane intersection and target-volume entry.
#[derive(Clone, Copy)]
struct PortalPlaneCrossing {
    /// Signed distance from the crossed portal plane at segment start.
    start_distance: f32,
    /// Signed distance from the crossed portal plane at segment end.
    end_distance: f32,
    /// Normalized crossing fraction on the source portal plane.
    fraction: f32,
    /// Minimum normalized advance required to reject zero-thickness corner grazes.
    minimum_advance: f32,
}

/// Clipped interval where a segment enters and remains within a convex `CellVolume`.
#[derive(Clone, Copy)]
struct VolumeEntry {
    /// Earliest fraction in `[start_fraction, exit_fraction]` reaching the non-negative interior
    /// of every entered containment plane (clamped to `exit_fraction` when only the tolerance
    /// band is grazed).
    entry_fraction: f32,
    /// Latest fraction in `[start_fraction, 1.0]` staying within `CELL_PLANE_TOLERANCE` of every
    /// containment plane.
    exit_fraction: f32,
}

/// Clips `[start_fraction, 1.0]` of a segment against `volume`'s convex containment planes.
fn segment_volume_entry(
    volume: &holtburger_content::CellVolume,
    landblock_start: Vector3,
    landblock_end: Vector3,
    start_fraction: f32,
) -> Option<VolumeEntry> {
    let local_start = volume.placement.to_local_space(landblock_start);
    let local_end = volume.placement.to_local_space(landblock_end);
    let mut enter_tol = start_fraction;
    let mut enter_exact = start_fraction;
    let mut exit_tol = 1.0_f32;
    for plane in &volume.planes {
        let start_distance = plane.distance_to_point(&local_start);
        let end_distance = plane.distance_to_point(&local_end);
        let delta = end_distance - start_distance;
        if delta.abs() <= f32::EPSILON {
            if start_distance < -CELL_PLANE_TOLERANCE {
                return None;
            }
            continue;
        }
        let tol_boundary = (-CELL_PLANE_TOLERANCE - start_distance) / delta;
        if delta > 0.0 {
            enter_tol = enter_tol.max(tol_boundary);
            enter_exact = enter_exact.max(-start_distance / delta);
        } else {
            exit_tol = exit_tol.min(tol_boundary);
        }
        if enter_tol > exit_tol {
            return None;
        }
    }
    // `enter_exact >= enter_tol` always holds for positive `delta` and `CELL_PLANE_TOLERANCE`.
    Some(VolumeEntry {
        entry_fraction: enter_exact.min(exit_tol),
        exit_fraction: exit_tol,
    })
}

/// Retains, in order, the tail elements from `start` that satisfy the predicate.
fn retain_from<T: Copy>(items: &mut Vec<T>, start: usize, mut keep: impl FnMut(&T) -> bool) {
    let mut kept = start;
    for index in start..items.len() {
        if keep(&items[index]) {
            items.swap(kept, index);
            kept += 1;
        }
    }
    items.truncate(kept);
}

/// Maps a volume separation contact onto the grounded obstruction contract; a volume's authored
/// surface is the solid its separation came from, so the normals coincide.
fn volume_obstruction(contact: super::bsp_query::ShapeContact) -> GroundedObstruction {
    GroundedObstruction {
        separation_normal: contact.normal,
        response_normal: contact.normal,
        depth: contact.depth,
    }
}

/// Terrain cells whose 24m footprint overlaps a sphere's contact-reachable extent, in storage
/// order.
///
/// `TerrainCollisionSurface.cells` is row-major over the authored 8x8 grid (row = Y cell,
/// column = X cell), so overlap resolves to direct index arithmetic instead of a scan.
fn overlapped_terrain_cells(
    terrain: &holtburger_content::TerrainCollisionSurface,
    center: Vector3,
    reach: f32,
) -> impl Iterator<Item = &holtburger_content::TerrainCollisionCell> {
    let side = holtburger_content::TERRAIN_GRID_CELLS as i32;
    let clamped_range = move |minimum: f32, maximum: f32| {
        let low = (minimum / OUTDOOR_CELL_METERS).floor().max(0.0) as i32;
        let high = (maximum / OUTDOOR_CELL_METERS)
            .floor()
            .min((side - 1) as f32) as i32;
        low..=high
    };
    // Authored surfaces always carry the full row-major grid, which direct indexing requires.
    // Synthetic surfaces may carry any subset with no coordinate meaning, so they keep the
    // exhaustive scan.
    let indexed = terrain.cells.len() == (side * side) as usize;
    let columns = clamped_range(center.x - reach, center.x + reach);
    let indexed_cells = indexed.then(move || {
        clamped_range(center.y - reach, center.y + reach).flat_map(move |row| {
            columns
                .clone()
                .map(move |column| &terrain.cells[(row * side + column) as usize])
        })
    });
    let scan = if indexed {
        0..0
    } else {
        0..terrain.cells.len()
    };
    scan.map(|index| &terrain.cells[index])
        .chain(indexed_cells.into_iter().flatten())
}

fn terrain_contact(
    triangle: &TerrainCollisionTriangle,
    center: Vector3,
    radius: f32,
) -> Option<StaticContact> {
    let plane_d = -triangle.normal.dot(&triangle.vertices[0]);
    polygon_sphere_contact(&triangle.vertices, triangle.normal, plane_d, center, radius)
        // Terrain is an upward-facing surface, like the one-sided authored BSP contacts.
        // Plane sidedness selects facing only; finite overlap establishes penetration.
        .filter(|contact| triangle.normal.dot(&contact.normal) > 0.0)
        .map(|contact| StaticContact {
            normal: contact.normal,
            depth: contact.depth,
        })
}

/// Camera seeds can lie completely beneath water. Treat authored terrain as a height field
/// during recovery so finite sphere/triangle overlap cannot falsely prove such a seed clear.
fn terrain_clearance_contact(
    triangle: &TerrainCollisionTriangle,
    center: Vector3,
    radius: f32,
) -> Option<StaticContact> {
    let support = (SupportProbe::Column {
        maximum_drop: 0.0,
        maximum_rise: f32::MAX,
    })
    .on_polygon(
        || triangle.vertices.iter().copied(),
        triangle.normal,
        -triangle.normal.dot(&triangle.vertices[0]),
        center,
        radius,
    )?;
    let depth = support.height_delta * triangle.normal.z;
    (depth > super::bsp_query::CONTACT_EPSILON).then_some(StaticContact {
        normal: triangle.normal,
        depth,
    })
}

/// RETAIL QUIRK: Building entry transforms a sphere in its current query-owner frame through
/// the destination cell frame without an owner offset. Only selecting outdoors rebases that
/// query. Correcting the entry coordinates collapses the outdoor pose needed by unmodified ACE.
/// The 13-owner regional survey found two castle junctions; 72 dynamic-body cases reproduce the
/// skip, with 42 same-owner reference controls. Geometry reach remains owner-correct; this
/// predicate owns only body entry permission.
fn retail_building_entry_reaches(volume: &CellVolume, query_point: Vector3, radius: f32) -> bool {
    let local = volume.placement.to_local_space(query_point);
    volume
        .planes
        .iter()
        .all(|plane| plane.distance_to_point(&local) > -(radius + BUILDING_ENTRY_SPHERE_TOLERANCE))
}

pub(super) fn portal_centroid(volume: &CellVolume, portal: &CellCollisionPortal) -> Vector3 {
    if portal.aperture_vertices.is_empty() {
        return volume.placement.origin;
    }
    let sum = portal
        .aperture_vertices
        .iter()
        .fold(Vector3::zero(), |acc, &v| {
            acc + volume.placement.origin + volume.placement.orientation.rotate_vector(v)
        });
    sum * (1.0 / (portal.aperture_vertices.len() as f32))
}

pub(super) fn volume_reaches(
    volume: &holtburger_content::CellVolume,
    landblock_point: Vector3,
    radius: f32,
) -> bool {
    let local = volume.placement.to_local_space(landblock_point);
    volume
        .planes
        .iter()
        .all(|plane| plane.distance_to_point(&local) >= -(CELL_PLANE_TOLERANCE + radius.max(0.0)))
}

fn validate_motion_waypoints(waypoints: &[MotionWaypoint]) -> Result<(), CollisionQueryError> {
    if waypoints.is_empty() {
        return Err(CollisionQueryError::EmptyMotionPath);
    }
    let mut previous = None;
    for waypoint in waypoints {
        if !waypoint.end_fraction.is_finite() {
            return Err(CollisionQueryError::NonFiniteMotionFraction);
        }
        if waypoint.end_fraction < 0.0 || waypoint.end_fraction > 1.0 {
            return Err(CollisionQueryError::MotionFractionOutOfRange);
        }
        if previous.is_some_and(|previous| waypoint.end_fraction <= previous) {
            return Err(CollisionQueryError::NonIncreasingMotionFraction);
        }
        previous = Some(waypoint.end_fraction);
    }
    if previous != Some(1.0) {
        return Err(CollisionQueryError::IncompleteMotionPath);
    }
    Ok(())
}

/// Returns the unclamped fraction where a segment enters the `target_is_positive` half-space of a
/// plane, admitting endpoints within `CELL_PLANE_TOLERANCE` at fraction `1.0`.
///
/// Negative fractions indicate `start` already lies on the target side while moving deeper in.
fn plane_entry_fraction(
    start_distance: f32,
    end_distance: f32,
    target_is_positive: bool,
) -> Option<f32> {
    let (oriented_start, oriented_end) = if target_is_positive {
        (start_distance, end_distance)
    } else {
        (-start_distance, -end_distance)
    };
    let delta = oriented_end - oriented_start;
    if delta <= f32::EPSILON {
        return None;
    }
    let fraction = -oriented_start / delta;
    if fraction > 1.0 {
        // A prior placement pass may emit this exact portal boundary as a waypoint. Transforming
        // that world point back into authored local space can leave it a few float ULPs short of
        // the plane. Commit the endpoint crossing inside the same tolerance used by cell reach.
        if oriented_end < -CELL_PLANE_TOLERANCE {
            return None;
        }
        return Some(1.0);
    }
    Some(fraction)
}

fn directed_plane_crossing_fraction(
    start_distance: f32,
    end_distance: f32,
    target_is_positive: bool,
    cursor: Option<f32>,
    minimum_advance: f32,
) -> Option<f32> {
    let fraction = plane_entry_fraction(start_distance, end_distance, target_is_positive)?;
    let (oriented_start, oriented_end) = if target_is_positive {
        (start_distance, end_distance)
    } else {
        (-start_distance, -end_distance)
    };
    // Containment retains the source within this plane tolerance. When travel leaves that
    // boundary into the target, consume the initial crossing even if transforms put it just
    // behind the start. Subsequent crossings still require progress to prevent cycling.
    if cursor.is_none()
        && oriented_start.abs() <= CELL_PLANE_TOLERANCE
        && oriented_end > CELL_PLANE_TOLERANCE
    {
        return Some(fraction.max(0.0));
    }
    if fraction <= cursor.unwrap_or(0.0) + minimum_advance {
        return None;
    }
    Some(fraction.clamp(0.0, 1.0))
}

/// Returns the portal's outward normal toward its `target` domain in landblock/world axes.
pub(in crate::spatial::collision) fn portal_target_direction(
    volume: &CellVolume,
    portal: &CellCollisionPortal,
) -> Vector3 {
    let local = if portal.positive_side {
        portal.plane.normal
    } else {
        portal.plane.normal * -1.0
    };
    volume.placement.orientation.rotate_vector(local)
}

/// Returns `(a, b, horizontal_length)` for the widest 2D horizontal vertex pair in `vertices`,
/// or `None` when the polygon has no non-degenerate horizontal span (`<= 1e-4m`).
pub(in crate::spatial::collision) fn widest_horizontal_span(
    vertices: &[Vector3],
) -> Option<(Vector3, Vector3, f32)> {
    let mut best_a = Vector3::default();
    let mut best_b = Vector3::default();
    let mut best_len_sq = 0.0_f32;
    for (i, &a) in vertices.iter().enumerate() {
        for &b in &vertices[i + 1..] {
            let len_sq = (b.x - a.x).powi(2) + (b.y - a.y).powi(2);
            if len_sq > best_len_sq {
                best_len_sq = len_sq;
                best_a = a;
                best_b = b;
            }
        }
    }
    let len = best_len_sq.sqrt();
    (len > 1e-4).then_some((best_a, best_b, len))
}

/// Returns whether a segment exiting an outdoor portal has already entered `portal` on or before
/// `crossing_limit` (covering coincident planes, overlapping doorways, and overlap-zone starts).
///
/// The threshold `crossing_limit` (`fraction + minimum_advance`) forms an exact partition with
/// `directed_plane_crossing_fraction`: portals strictly beyond `crossing_limit` are discovered on
/// the subsequent outdoor iteration, while portals at or behind it must hand off directly here.
fn outdoor_portal_entered_by_crossing(
    source_outward: Vector3,
    volume: &CellVolume,
    portal: &CellCollisionPortal,
    local_start: Vector3,
    local_end: Vector3,
    crossing_limit: f32,
) -> bool {
    portal.target == CellCollisionPortalTarget::Outdoor
        && portal.outdoor_building.is_some()
        // Opposing outdoor portals have opposite outward normals (dot < 0); reject side/back walls.
        && source_outward.dot(&portal_target_direction(volume, portal)) < 0.0
        && plane_entry_fraction(
            portal.plane.distance_to_point(&local_start),
            portal.plane.distance_to_point(&local_end),
            !portal.positive_side,
        )
        .is_some_and(|crossing| crossing <= crossing_limit)
}

/// Admit selection crossings only inside the effective visibility opening.
fn portal_aperture_contains_point(portal: &CellCollisionPortal, point: Vector3) -> bool {
    polygon_contains_projected_point(&portal.aperture_vertices, portal.plane.normal, point)
        && portal
            .reciprocal_visibility_vertices
            .as_ref()
            .is_none_or(|vertices| {
                // Renderer visibility for a non-exact reciprocal is the intersection of its two
                // authored polygons. Testing both polygons gives the same point membership without
                // materializing a second triangulation in the selection hot path.
                polygon_contains_projected_point(vertices, portal.plane.normal, point)
            })
}

fn polygon_contains_projected_point(vertices: &[Vector3], normal: Vector3, point: Vector3) -> bool {
    if vertices.len() < 3 {
        return false;
    }
    let project = |vertex: Vector3| {
        if normal.x.abs() >= normal.y.abs() && normal.x.abs() >= normal.z.abs() {
            (vertex.y, vertex.z)
        } else if normal.y.abs() >= normal.z.abs() {
            (vertex.x, vertex.z)
        } else {
            (vertex.x, vertex.y)
        }
    };
    let (px, py) = project(point);
    let mut inside = false;
    for index in 0..vertices.len() {
        let (ax, ay) = project(vertices[index]);
        let (bx, by) = project(vertices[(index + 1) % vertices.len()]);
        let dx = bx - ax;
        let dy = by - ay;
        let length = dx.hypot(dy);
        // Repeated corners have no edge extent and must not accept every queried point.
        if length == 0.0 {
            continue;
        }
        let cross = (px - ax) * dy - (py - ay) * dx;
        let along = (px - ax) * dx + (py - ay) * dy;
        if cross.abs() <= CELL_PLANE_TOLERANCE * length
            && along >= -CELL_PLANE_TOLERANCE * length
            && along <= length * length + CELL_PLANE_TOLERANCE * length
        {
            return true;
        }
        if (ay > py) != (by > py) && px < ax + (py - ay) * dx / dy {
            inside = !inside;
        }
    }
    inside
}

fn interpolate_point(start: Vector3, end: Vector3, fraction: f32) -> Vector3 {
    start + (end - start) * fraction
}

fn select_earlier_transition(
    selected: &mut Option<PlacementTransition>,
    candidate: PlacementTransition,
) {
    if selected
        .as_ref()
        .is_none_or(|current| candidate.fraction < current.fraction - f32::EPSILON)
    {
        *selected = Some(candidate);
    }
}

fn append_motion_leg(path: &mut PlacedMotionPath, end_fraction: f32, mut end: PlacedMotionPoint) {
    if let Some(last) = path.legs.last_mut()
        && (last.end_fraction - end_fraction).abs() <= f32::EPSILON
    {
        // Multiple zero-duration topology boundaries collapse to the final authoritative placement
        // at that instant. A non-zero-width intermediate cell still receives its own leg.
        if end.recovery.is_none() {
            end.recovery = last.end.recovery.take();
        }
        last.end = end;
        return;
    }
    debug_assert!(
        path.legs
            .last()
            .is_none_or(|last| end_fraction > last.end_fraction)
    );
    path.legs.push(PlacedMotionLeg { end_fraction, end });
}

fn validate_sweep(request: SphereSweep) -> Result<(), CollisionQueryError> {
    validate_sweep_radius(request, false)
}

fn validate_point_sweep(request: SphereSweep) -> Result<(), CollisionQueryError> {
    validate_sweep_radius(request, true)
}

fn validate_sweep_radius(
    request: SphereSweep,
    allow_zero_radius: bool,
) -> Result<(), CollisionQueryError> {
    if !request.start.x.is_finite()
        || !request.start.y.is_finite()
        || !request.start.z.is_finite()
        || !request.end.x.is_finite()
        || !request.end.y.is_finite()
        || !request.end.z.is_finite()
    {
        return Err(CollisionQueryError::NonFiniteCenter);
    }
    if !request.radius.is_finite()
        || request.radius < 0.0
        || (!allow_zero_radius && request.radius == 0.0)
    {
        return Err(CollisionQueryError::InvalidRadius);
    }
    Ok(())
}

fn validate_probe(
    request: PlacementRequest,
    maximum_drop: f32,
    maximum_rise: f32,
) -> Result<(), CollisionQueryError> {
    validate_sweep(SphereSweep {
        anchor: request.anchor,
        start: request.center,
        end: request.center,
        radius: request.radius,
    })?;
    if !maximum_drop.is_finite()
        || maximum_drop < 0.0
        || !maximum_rise.is_finite()
        || maximum_rise < 0.0
    {
        return Err(CollisionQueryError::InvalidDistance);
    }
    Ok(())
}

/// Outdoor landblock IDs touched by one extent, kept on the stack for ordinary sweeps.
#[derive(Debug, Clone)]
pub(super) enum TouchedLandblocks {
    Inline { items: [Guid; 4], len: u8 },
    Heap(Vec<Guid>),
}

impl std::ops::Deref for TouchedLandblocks {
    type Target = [Guid];

    fn deref(&self) -> &[Guid] {
        match self {
            Self::Inline { items, len } => &items[..usize::from(*len)],
            Self::Heap(items) => items,
        }
    }
}

impl AsRef<[Guid]> for TouchedLandblocks {
    fn as_ref(&self) -> &[Guid] {
        self
    }
}

pub(super) enum TouchedLandblocksIntoIter {
    Inline {
        items: [Guid; 4],
        index: u8,
        len: u8,
    },
    Heap(std::vec::IntoIter<Guid>),
}

impl Iterator for TouchedLandblocksIntoIter {
    type Item = Guid;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Inline { items, index, len } => {
                if *index >= *len {
                    return None;
                }
                let item = items[usize::from(*index)];
                *index += 1;
                Some(item)
            }
            Self::Heap(iter) => iter.next(),
        }
    }
}

impl IntoIterator for TouchedLandblocks {
    type Item = Guid;
    type IntoIter = TouchedLandblocksIntoIter;

    fn into_iter(self) -> Self::IntoIter {
        match self {
            Self::Inline { items, len } => Self::IntoIter::Inline {
                items,
                index: 0,
                len,
            },
            Self::Heap(items) => Self::IntoIter::Heap(items.into_iter()),
        }
    }
}

impl<'a> IntoIterator for &'a TouchedLandblocks {
    type Item = &'a Guid;
    type IntoIter = std::slice::Iter<'a, Guid>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

fn touched_landblocks(request: SphereSweep) -> TouchedLandblocks {
    let minimum = Vector3::new(
        request.start.x.min(request.end.x) - request.radius,
        request.start.y.min(request.end.y) - request.radius,
        0.0,
    );
    let maximum = Vector3::new(
        request.start.x.max(request.end.x) + request.radius,
        request.start.y.max(request.end.y) + request.radius,
        0.0,
    );
    touched_landblocks_for_extent(request.anchor, minimum, maximum)
}

/// Returns valid outdoor owners touched by one axis-aligned extent in the anchor frame.
fn touched_landblocks_for_extent(
    anchor: Guid,
    minimum: Vector3,
    maximum: Vector3,
) -> TouchedLandblocks {
    let anchor = landblock_key(anchor);
    let anchor_x = i64::from((anchor.0 >> 24) & 0xff);
    let anchor_y = i64::from((anchor.0 >> 16) & 0xff);
    let min_x = anchor_x.saturating_add((minimum.x / METERS_PER_LANDBLOCK).floor() as i64);
    let min_y = anchor_y.saturating_add((minimum.y / METERS_PER_LANDBLOCK).floor() as i64);
    let max_x = anchor_x.saturating_add((maximum.x / METERS_PER_LANDBLOCK).floor() as i64);
    let max_y = anchor_y.saturating_add((maximum.y / METERS_PER_LANDBLOCK).floor() as i64);
    let maximum_axis = i64::from(MAX_OUTDOOR_LANDBLOCK_AXIS);
    let first_x = min_x.max(0);
    let first_y = min_y.max(0);
    let last_x = max_x.min(maximum_axis);
    let last_y = max_y.min(maximum_axis);
    if first_x > last_x || first_y > last_y {
        return TouchedLandblocks::Inline {
            items: [Guid(0); 4],
            len: 0,
        };
    }
    let width = (last_x - first_x + 1) as u64;
    let height = (last_y - first_y + 1) as u64;
    let count = width.saturating_mul(height);
    if count <= 4 {
        let mut items = [Guid(0); 4];
        let mut len = 0_u8;
        for x in first_x..=last_x {
            for y in first_y..=last_y {
                items[usize::from(len)] = Guid(((x as u32) << 24) | ((y as u32) << 16) | 0xffff);
                len += 1;
            }
        }
        return TouchedLandblocks::Inline { items, len };
    }
    let mut touched = Vec::with_capacity(usize::try_from(count).unwrap_or(0));
    for x in first_x..=last_x {
        for y in first_y..=last_y {
            touched.push(Guid(((x as u32) << 24) | ((y as u32) << 16) | 0xffff));
        }
    }
    TouchedLandblocks::Heap(touched)
}

pub(super) fn landblock_key(landblock_id: Guid) -> Guid {
    Guid((landblock_id.0 & 0xffff_0000) | 0xffff)
}

fn inside_landblock_xy(point: Vector3) -> bool {
    (0.0..METERS_PER_LANDBLOCK).contains(&point.x) && (0.0..METERS_PER_LANDBLOCK).contains(&point.y)
}

fn entirely_water_restriction_participates(
    placement: &SpatialMembership,
    filter: PhysicalCollisionFilter,
) -> bool {
    placement.reaches_outdoors
        && !filter.excludes(PhysicalCollisionExclusions::ENTIRELY_WATER_BARRIER)
}

fn nearest_landblock_exit(point: Vector3) -> StaticContact {
    let candidates = [
        (point.x, Vector3::new(-1.0, 0.0, 0.0)),
        (METERS_PER_LANDBLOCK - point.x, Vector3::new(1.0, 0.0, 0.0)),
        (point.y, Vector3::new(0.0, -1.0, 0.0)),
        (METERS_PER_LANDBLOCK - point.y, Vector3::new(0.0, 1.0, 0.0)),
    ];
    let (depth, normal) = candidates
        .into_iter()
        .min_by(|left, right| left.0.total_cmp(&right.0))
        .expect("a landblock always has four boundary faces");
    StaticContact { normal, depth }
}

/// Collapses parallel contacts and returns the finite displacement that clears all of them.
pub(super) fn separating_displacement(contacts: &[StaticContact], epsilon: f32) -> Vector3 {
    let mut constraints: Vec<(Vector3, f32)> = Vec::new();
    for contact in contacts {
        if let Some((_, depth)) = constraints
            .iter_mut()
            .find(|(normal, _)| normal.dot(&contact.normal) > 0.999)
        {
            *depth = depth.max(contact.depth);
        } else {
            constraints.push((contact.normal, contact.depth));
        }
    }
    constraints
        .into_iter()
        .fold(Vector3::zero(), |offset, (normal, depth)| {
            offset + normal * (depth + epsilon)
        })
}

/// Shifts `point` into `landblock`-local coordinates; collision integration solves in
/// anchor-landblock local space because accumulating large absolute-world `f32` coordinates introduces centimeter-scale precision drift.
fn anchor_to_landblock(point: Vector3, anchor: Guid, landblock: Guid) -> Vector3 {
    let anchor = landblock_key(anchor);
    Vector3::new(
        point.x
            + ((((anchor.0 >> 24) & 0xff) as i32 - ((landblock.0 >> 24) & 0xff) as i32) as f32
                * METERS_PER_LANDBLOCK),
        point.y
            + ((((anchor.0 >> 16) & 0xff) as i32 - ((landblock.0 >> 16) & 0xff) as i32) as f32
                * METERS_PER_LANDBLOCK),
        point.z,
    )
}

/// Converts an anchor-local point into the authored frame of a committed EnvCell.
pub(super) fn anchor_point_to_cell_position(
    anchor: Guid,
    point: Vector3,
    cell: Guid,
    rotation: holtburger_common::Quaternion,
) -> WorldPosition {
    WorldPosition {
        landblock_id: cell,
        coords: anchor_to_landblock(point, anchor, cell),
        rotation,
    }
}

/// Converts an anchor-local point into an outdoor pose without large absolute f32 coordinates.
pub(super) fn anchor_point_to_outdoor_position(
    anchor: Guid,
    point: Vector3,
    rotation: holtburger_common::Quaternion,
) -> WorldPosition {
    let Some(owner) = outdoor_landblock_owner_at(anchor, point) else {
        return WorldPosition::from_outdoor_frame(anchor, point, rotation);
    };
    WorldPosition::from_outdoor_frame(owner, anchor_to_landblock(point, anchor, owner), rotation)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use holtburger_common::{Plane, Quaternion, Sphere};
    use holtburger_content::{
        BspSolid, ColliderScale, CollisionBall, CollisionBox, CollisionCylinder, CollisionPolygon,
        CollisionShape, LandblockColliders, LandblockPlacement, OutdoorBuildingTransit,
        StaticColliderPlacement, TerrainCollisionSurface,
    };
    use holtburger_dat::physics::{BspLeaf, BspNode};

    use super::*;

    #[test]
    fn outdoor_pose_construction_keeps_region_zero_valid_inside_and_beyond_the_landscape() {
        let rotation = Quaternion::identity();
        for point in [
            Vector3::new(66.25, 189.75, 1.35),
            Vector3::new(-2.25, 189.75, 1.35),
        ] {
            let pose = anchor_point_to_outdoor_position(Guid(0x0000_ffff), point, rotation);
            assert_ne!(pose.landblock_id, Guid::NULL);
            assert_eq!(pose.landblock_coords(), (0, 0));
            assert_eq!(pose.coords, point);
            assert_eq!(pose.rotation, rotation);
        }
    }

    #[test]
    fn aperture_membership_ignores_repeated_corners() {
        let vertices = [
            Vector3::new(0.0, 0.0, 0.0),
            Vector3::new(0.0, 0.0, 0.0),
            Vector3::new(0.0, 2.0, 0.0),
            Vector3::new(0.0, 2.0, 2.0),
            Vector3::new(0.0, 0.0, 2.0),
        ];
        let normal = Vector3::new(1.0, 0.0, 0.0);
        for (point, expected) in [
            (Vector3::new(0.0, 1.0, 1.0), true),
            (Vector3::new(0.0, 0.0, 1.0), true),
            (Vector3::new(0.0, 3.0, 1.0), false),
        ] {
            assert_eq!(
                polygon_contains_projected_point(&vertices, normal, point),
                expected
            );
        }
    }

    fn collider_at(x: f32, source_placement: StaticColliderPlacement) -> PlacedCollider {
        let center = Vector3::new(x, 0.0, 0.0);
        let bounds = Sphere {
            center: Vector3::zero(),
            radius: 1.0,
        };
        PlacedCollider {
            geometry: holtburger_content::PlacedCollisionShape {
                shape: Arc::new(CollisionShape::Bsp(BspSolid {
                    bsp: BspNode::Leaf(BspLeaf {
                        index: 0,
                        solid: 0,
                        sphere: Some(bounds),
                        poly_ids: Vec::new(),
                    }),
                    bounds,
                    box_bounds: CollisionBox::from_points([
                        Vector3::new(-1.0, -1.0, -1.0),
                        Vector3::new(1.0, 1.0, 1.0),
                    ])
                    .unwrap(),
                    polygons: HashMap::new(),
                })),
                placement: LandblockPlacement {
                    origin: center,
                    orientation: Quaternion::identity(),
                },
                scale: ColliderScale::uniform(1.0).unwrap(),
                bounds: CollisionBox::from_points([
                    center - Vector3::new(1.0, 1.0, 1.0),
                    center + Vector3::new(1.0, 1.0, 1.0),
                ])
                .unwrap(),
            },
            source_placement,
        }
    }

    fn owner_cells(owner: Guid) -> GlobalCellRange {
        GlobalCellRange::from_local_extent(
            owner,
            Vector3::new(0.0, 0.0, 0.0),
            Vector3::new(191.9, 191.9, 0.0),
        )
    }

    fn outdoor_asset(owner: Guid, colliders: Vec<PlacedCollider>) -> LandblockCollisionAsset {
        LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(colliders, Vec::new()),
        }
    }

    fn sweep(
        scene: &CollisionScene,
        owner: Guid,
        start: Vector3,
        end: Vector3,
        radius: f32,
    ) -> StaticSphereSweepHit {
        scene
            .sweep_static_sphere(StaticSphereSweepRequest {
                anchor: owner,
                start,
                displacement: end - start,
                previous_cell: None,
                radius,
                filter: PhysicalCollisionFilter::ALL,
            })
            .unwrap()
            .expect("fixture sweep must hit")
    }

    #[test]
    fn indoor_floor_sweep_does_not_require_outdoors_beyond_the_floor() {
        let cell = Guid(0xda55_0100);
        let center = Vector3::new(390.0, -270.0, 0.0);
        let floor = PlacedCollider::new(
            Arc::new(CollisionShape::Cylinder(CollisionCylinder {
                low_point: Vector3::new(0.0, 0.0, -1.0),
                radius: 10.0,
                height: 1.0,
            })),
            LandblockPlacement {
                origin: center,
                orientation: Quaternion::identity(),
            },
            ColliderScale::uniform(1.0).unwrap(),
            StaticColliderPlacement::EnvCellShell { cell_id: cell.0 },
        )
        .unwrap();
        let mut room = volume(0x0100, Vec::new());
        // A floor half-space suffices to distinguish valid initial containment from the
        // proposed endpoint below the floor, independently of portal or wall geometry.
        room.planes.push(Plane {
            normal: Vector3::new(0.0, 0.0, 1.0),
            d: 0.0,
        });
        let mut scene = scene(vec![floor], vec![room]);
        let request = StaticSphereSweepRequest {
            anchor: Guid(0xda55_ffff),
            start: center + Vector3::new(0.0, 0.0, 1.0),
            displacement: Vector3::new(0.0, 0.0, -2.0),
            previous_cell: Some(cell),
            radius: 0.5,
            filter: PhysicalCollisionFilter::ALL,
        };
        let without_outdoors = scene.sweep_static_sphere(request);
        let unrelated = outdoor_landblock_owner_at(request.anchor, center).unwrap();
        scene.insert(outdoor_asset(unrelated, Vec::new())).unwrap();
        let with_outdoors = scene.sweep_static_sphere(request);
        let hit = with_outdoors.unwrap().expect("the floor blocks this probe");
        assert!(hit.time_of_impact > 0.0 && hit.time_of_impact < 1.0);
        assert_eq!(hit.normal, Vector3::new(0.0, 0.0, 1.0));
        assert_eq!(without_outdoors, Ok(Some(hit)));
    }

    #[test]
    fn sphere_sweep_requires_coverage_before_a_blocker_but_not_after_it() {
        let owner = Guid(0xda55_ffff);
        let missing = Guid(0xdb55_ffff);
        let request = StaticSphereSweepRequest {
            anchor: owner,
            start: Vector3::new(20.0, 20.0, 10.0),
            displacement: Vector3::new(280.0, 0.0, 0.0),
            previous_cell: None,
            radius: 0.5,
            filter: PhysicalCollisionFilter::ALL,
        };
        let blocker = |x| {
            PlacedCollider::new(
                Arc::new(CollisionShape::Ball(CollisionBall {
                    center: Vector3::zero(),
                    radius: 1.0,
                })),
                LandblockPlacement {
                    origin: Vector3::new(x, 20.0, 10.0),
                    orientation: Quaternion::identity(),
                },
                ColliderScale::uniform(1.0).unwrap(),
                StaticColliderPlacement::OutdoorExplicit { source_index: 0 },
            )
            .unwrap()
        };
        let before = scene(vec![blocker(50.0)], Vec::new());
        let hit = before.sweep_static_sphere(request).unwrap().unwrap();
        let accepted = request.start + request.displacement * hit.time_of_impact;
        assert!(accepted.x < METERS_PER_LANDBLOCK);

        let after = scene(vec![blocker(250.0)], Vec::new());
        assert_eq!(
            after.sweep_static_sphere(request),
            Err(CollisionQueryError::UnavailableOwner { owner: missing.0 })
        );

        // A hard entity is an equally valid earlier stop. Static preparation must not reject
        // its unaccepted suffix before entity hits have participated in the minimum.
        let empty = scene(Vec::new(), Vec::new());
        let entity = blocker(50.0);
        let membership = SpatialMembership::outdoor();
        let hit = empty
            .sweep_hard_sphere(
                request,
                [HardEntityShape {
                    body_id: crate::SpatialBodyId::Entity(Guid(42)),
                    shape: &entity,
                    membership: &membership,
                }],
            )
            .unwrap();
        assert!(matches!(hit.hit, Some(HardSphereSweepHit::Entity { .. })));
        assert!(hit.path.final_point().center().x < METERS_PER_LANDBLOCK);
        assert_eq!(
            empty.sweep_hard_sphere(request, []),
            Err(CollisionQueryError::UnavailableOwner { owner: missing.0 })
        );
    }

    #[test]
    fn indoor_travel_to_a_distant_exit_does_not_require_terrain_under_the_rooms() {
        let boundary = METERS_PER_LANDBLOCK * 2.0 + 10.0;
        let mut room = volume(
            0x0100,
            vec![CellCollisionPortal {
                plane: Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: -boundary,
                },
                aperture_vertices: Vec::new(),
                reciprocal_visibility_vertices: None,
                positive_side: true,
                target: CellCollisionPortalTarget::Outdoor,
                outdoor_building: None,
            }],
        );
        room.planes.push(Plane {
            normal: Vector3::new(-1.0, 0.0, 0.0),
            d: boundary,
        });
        let mut collision = scene(Vec::new(), vec![room]);
        collision
            .insert(outdoor_asset(Guid(0xdc55_ffff), Vec::new()))
            .unwrap();
        let result = collision
            .sweep_hard_sphere(
                StaticSphereSweepRequest {
                    anchor: Guid(0xda55_ffff),
                    start: Vector3::new(20.0, 20.0, 10.0),
                    displacement: Vector3::new(boundary + 1.0 - 20.0, 0.0, 0.0),
                    previous_cell: Some(Guid(0xda55_0100)),
                    radius: 0.5,
                    filter: PhysicalCollisionFilter::ALL,
                },
                [],
            )
            .unwrap();
        assert_eq!(result.path.final_point().placement().committed_cell(), None);
    }

    #[test]
    fn outdoor_portal_overlap_requires_neighbor_before_center_crossing() {
        let owner = Guid(0xda55_ffff);
        let neighbor = Guid(0xdb55_ffff);
        let cell = Guid(0xda55_0100);
        let boundary = METERS_PER_LANDBLOCK;
        let mut room = volume(
            0x0100,
            vec![CellCollisionPortal {
                plane: Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: -boundary,
                },
                aperture_vertices: Vec::new(),
                reciprocal_visibility_vertices: None,
                positive_side: true,
                target: CellCollisionPortalTarget::Outdoor,
                outdoor_building: Some(holtburger_content::OutdoorBuildingTransit {
                    building_index: 0,
                    building_origin: Vector3::new(boundary - 1.0, 20.0, 0.0),
                }),
            }],
        );
        room.planes.push(Plane {
            normal: Vector3::new(-1.0, 0.0, 0.0),
            d: boundary,
        });
        let mut collision = scene(Vec::new(), vec![room]);
        let request = |x| StaticSphereSweepRequest {
            anchor: owner,
            start: Vector3::new(boundary - 2.0, 20.0, 10.0),
            displacement: Vector3::new(x - (boundary - 2.0), 0.0, 0.0),
            previous_cell: Some(cell),
            radius: 0.5,
            filter: PhysicalCollisionFilter::ALL,
        };
        assert!(
            collision
                .sweep_hard_sphere(request(boundary - 1.0), [])
                .unwrap()
                .hit
                .is_none()
        );
        // The sphere reaches outside before its center leaves the room. Both this overlap
        // and the full exit require the neighbor; endpoint-center ownership alone is insufficient.
        for end in [boundary - 0.25, boundary + 1.0] {
            assert_eq!(
                collision.sweep_hard_sphere(request(end), []),
                Err(CollisionQueryError::UnavailableOwner { owner: neighbor.0 })
            );
        }
        collision
            .insert(outdoor_asset(neighbor, Vec::new()))
            .unwrap();
        let overlap = collision
            .sweep_hard_sphere(request(boundary - 0.25), [])
            .unwrap();
        assert_eq!(
            overlap.path.final_point().placement().committed_cell(),
            Some(cell)
        );
        assert!(overlap.path.final_point().placement().reaches_outdoors());
        let exit = collision
            .sweep_hard_sphere(request(boundary + 1.0), [])
            .unwrap();
        assert_eq!(exit.path.final_point().placement().committed_cell(), None);
        assert!(!exit.path.has_recovery());
        let entry = collision
            .sweep_hard_sphere(
                StaticSphereSweepRequest {
                    start: exit.path.final_point().center(),
                    displacement: request(boundary - 2.0).end() - exit.path.final_point().center(),
                    previous_cell: None,
                    ..request(boundary - 2.0)
                },
                [],
            )
            .unwrap();
        assert_eq!(
            entry.path.final_point().placement().committed_cell(),
            Some(cell)
        );
        assert!(!entry.path.final_point().placement().reaches_outdoors());
        assert!(!entry.path.has_recovery());
    }

    #[test]
    fn prepared_static_support_retires_with_its_owner_product() {
        let owner = Guid(0xda55_ffff);
        let asset = |height| {
            let vertices = vec![
                Vector3::new(18.0, 18.0, height),
                Vector3::new(22.0, 18.0, height),
                Vector3::new(22.0, 22.0, height),
                Vector3::new(18.0, 22.0, height),
            ];
            let bounds = Sphere {
                center: Vector3::new(20.0, 20.0, height),
                radius: 3.0,
            };
            let solid = BspSolid {
                bsp: BspNode::Leaf(BspLeaf {
                    index: 0,
                    solid: 0,
                    sphere: Some(bounds),
                    poly_ids: vec![1],
                }),
                bounds,
                box_bounds: CollisionBox::from_points(vertices.iter().copied()).unwrap(),
                polygons: HashMap::from([(
                    1,
                    CollisionPolygon {
                        vertices,
                        normal: Vector3::new(0.0, 0.0, 1.0),
                        d: -height,
                    },
                )]),
            };
            outdoor_asset(
                owner,
                vec![
                    PlacedCollider::new(
                        Arc::new(CollisionShape::Bsp(solid)),
                        LandblockPlacement {
                            origin: Vector3::zero(),
                            orientation: Quaternion::identity(),
                        },
                        ColliderScale::uniform(1.0).unwrap(),
                        StaticColliderPlacement::OutdoorExplicit { source_index: 0 },
                    )
                    .unwrap(),
                ],
            )
        };
        let mut original = CollisionScene::new();
        original.insert(asset(0.0)).unwrap();
        let placement = SpatialMembership::outdoor();
        let request = SupportRequest {
            anchor: owner,
            center: Vector3::new(20.0, 20.0, 0.5),
            radius: 0.5,
            maximum_drop: 2.0,
            maximum_rise: 2.0,
            placement: &placement,
        };
        let mut replaced = original
            .staged_residency_change(vec![asset(1.0)], &[])
            .unwrap();
        let supports = |scene: &CollisionScene| scene.support_contacts(request).unwrap();
        assert_eq!(supports(&original)[0].height_delta, 0.0);
        assert_eq!(supports(&replaced)[0].height_delta, 1.0);
        assert_ne!(supports(&original)[0].source, supports(&replaced)[0].source);
        assert!(replaced.remove(owner));
        assert_eq!(
            replaced.support_contacts(request),
            Err(CollisionQueryError::UnavailableOwner { owner: owner.0 })
        );
        assert_eq!(supports(&original)[0].height_delta, 0.0);
    }

    #[test]
    fn static_sphere_sweep_reports_explicit_uncovered_policy() {
        let owner = Guid(0xda55_ffff);
        let request = StaticSphereSweepRequest {
            anchor: owner,
            start: Vector3::new(20.0, 20.0, 1.0),
            displacement: Vector3::new(1.0, 0.0, 0.0),
            previous_cell: None,
            radius: 0.25,
            filter: PhysicalCollisionFilter::ALL,
        };
        let scene = CollisionScene::new();

        assert_eq!(
            scene.sweep_static_sphere(request),
            Err(CollisionQueryError::UnavailableOwner { owner: owner.0 })
        );
        assert_eq!(
            scene
                .sweep_static_sphere_with_policy(
                    request,
                    CollisionQueryPolicy::AllowUncoveredQuery,
                )
                .unwrap(),
            UncoveredCollisionQuery {
                value: None,
                unavailable_owner: Some(owner),
            }
        );
    }

    #[test]
    fn static_sphere_sweep_finds_ball_and_cylinder_time_of_impact() {
        let owner = Guid(0xda55_ffff);
        for shape in [
            Arc::new(CollisionShape::Ball(CollisionBall {
                center: Vector3::zero(),
                radius: 1.0,
            })),
            Arc::new(CollisionShape::Cylinder(CollisionCylinder {
                low_point: Vector3::new(0.0, 0.0, -2.0),
                radius: 1.0,
                height: 4.0,
            })),
        ] {
            let collider = PlacedCollider::new(
                shape,
                LandblockPlacement {
                    origin: Vector3::new(5.0, 10.0, 10.0),
                    orientation: Quaternion::identity(),
                },
                ColliderScale::uniform(1.0).unwrap(),
                StaticColliderPlacement::OutdoorExplicit { source_index: 0 },
            )
            .unwrap();
            let mut scene = CollisionScene::new();
            scene.insert(outdoor_asset(owner, vec![collider])).unwrap();
            scene
                .insert(outdoor_asset(Guid(0xd955_ffff), Vec::new()))
                .unwrap();

            let hit = sweep(
                &scene,
                owner,
                Vector3::new(0.0, 10.0, 10.0),
                Vector3::new(10.0, 10.0, 10.0),
                0.5,
            );
            assert!((hit.time_of_impact - 0.35).abs() < 0.000_1, "{hit:?}");
            assert!(hit.normal.x < -0.99, "{hit:?}");
        }
    }

    #[test]
    fn hard_sphere_sweep_selects_entity_before_world_obstruction() {
        let owner = Guid(0xda55_ffff);
        let shape = Arc::new(CollisionShape::Ball(CollisionBall {
            center: Vector3::zero(),
            radius: 1.0,
        }));
        let placement = |x| LandblockPlacement {
            origin: Vector3::new(x, 10.0, 10.0),
            orientation: Quaternion::identity(),
        };
        let wall = PlacedCollider::new(
            shape.clone(),
            placement(5.0),
            ColliderScale::uniform(1.0).unwrap(),
            StaticColliderPlacement::OutdoorExplicit { source_index: 0 },
        )
        .unwrap();
        let entity =
            PlacedCollisionShape::new(shape, placement(3.0), ColliderScale::uniform(1.0).unwrap())
                .unwrap();
        let mut scene = CollisionScene::new();
        scene.insert(outdoor_asset(owner, vec![wall])).unwrap();
        scene
            .insert(outdoor_asset(Guid(0xd955_ffff), Vec::new()))
            .unwrap();
        let membership = SpatialMembership::outdoor();
        let body_id = crate::SpatialBodyId::Entity(Guid(42));
        let request = StaticSphereSweepRequest {
            anchor: owner,
            start: Vector3::new(0.0, 10.0, 10.0),
            displacement: Vector3::new(10.0, 0.0, 0.0),
            previous_cell: None,
            radius: 0.5,
            filter: PhysicalCollisionFilter::ALL,
        };
        let hit = scene
            .sweep_hard_sphere(
                request,
                [HardEntityShape {
                    body_id,
                    shape: &entity,
                    membership: &membership,
                }],
            )
            .unwrap()
            .hit
            .unwrap();
        let HardSphereSweepHit::Entity {
            body_id: actual_id,
            hit,
        } = hit
        else {
            panic!("nearer hard entity did not supply the obstruction");
        };
        assert_eq!(actual_id, body_id);
        assert!((hit.time_of_impact - 0.15).abs() < 0.0001);
        assert!(hit.normal.x < -0.99);
        let world = scene.sweep_hard_sphere(request, []).unwrap().hit.unwrap();
        assert!(matches!(world, HardSphereSweepHit::World(_)));
        assert!((world.contact().time_of_impact - 0.35).abs() < 0.0001);
    }

    #[test]
    fn hard_sphere_sweep_allows_tangent_and_separating_motion_on_entity_support() {
        let owner = Guid(0xda55_ffff);
        let support = PlacedCollisionShape::new(
            Arc::new(CollisionShape::Cylinder(CollisionCylinder {
                low_point: Vector3::zero(),
                radius: 3.0,
                height: 1.0,
            })),
            LandblockPlacement {
                origin: Vector3::new(10.0, 10.0, 0.0),
                orientation: Quaternion::identity(),
            },
            ColliderScale::uniform(1.0).unwrap(),
        )
        .unwrap();
        let mut scene = CollisionScene::new();
        scene.insert(outdoor_asset(owner, Vec::new())).unwrap();
        let membership = SpatialMembership::outdoor();
        let body_id = crate::SpatialBodyId::Entity(Guid(42));
        let start = Vector3::new(10.0, 10.0, 1.5);
        let request = |end| StaticSphereSweepRequest {
            anchor: owner,
            start,
            displacement: end - start,
            previous_cell: None,
            radius: 0.5,
            filter: PhysicalCollisionFilter::ALL,
        };
        for end in [
            start + Vector3::new(1.0, 0.0, 0.0),
            start + Vector3::new(0.0, 0.0, 1.0),
        ] {
            let hit = scene
                .sweep_hard_sphere(
                    request(end),
                    [HardEntityShape {
                        body_id,
                        shape: &support,
                        membership: &membership,
                    }],
                )
                .unwrap();
            assert!(
                hit.hit.is_none(),
                "permitted support motion was blocked: {hit:?}"
            );
        }
        let hit = scene
            .sweep_hard_sphere(
                request(start - Vector3::new(0.0, 0.0, 0.1)),
                [HardEntityShape {
                    body_id,
                    shape: &support,
                    membership: &membership,
                }],
            )
            .unwrap()
            .hit
            .unwrap();
        assert!(
            (hit.contact().time_of_impact * 0.1 - crate::spatial::bsp_query::CONTACT_EPSILON).abs()
                < 1e-6
        );
        assert!(hit.contact().normal.z > 0.99, "{hit:?}");
    }

    #[test]
    fn static_sphere_sweep_finds_a_thin_bsp_polygon_without_endpoint_overlap() {
        let owner = Guid(0xda55_ffff);
        let vertices = vec![
            Vector3::new(5.0, 8.0, 8.0),
            Vector3::new(5.0, 8.0, 12.0),
            Vector3::new(5.0, 12.0, 12.0),
            Vector3::new(5.0, 12.0, 8.0),
        ];
        let bounds = Sphere {
            center: Vector3::new(5.0, 10.0, 10.0),
            radius: 3.0,
        };
        let collider = PlacedCollider::new(
            Arc::new(CollisionShape::Bsp(BspSolid {
                bsp: BspNode::Leaf(BspLeaf {
                    index: 0,
                    solid: 0,
                    sphere: Some(bounds),
                    poly_ids: vec![1],
                }),
                bounds,
                box_bounds: CollisionBox::from_points(vertices.iter().copied()).unwrap(),
                polygons: HashMap::from([(
                    1,
                    CollisionPolygon {
                        vertices,
                        normal: Vector3::new(-1.0, 0.0, 0.0),
                        d: 5.0,
                    },
                )]),
            })),
            LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            ColliderScale::uniform(1.0).unwrap(),
            StaticColliderPlacement::OutdoorExplicit { source_index: 0 },
        )
        .unwrap();
        let mut scene = CollisionScene::new();
        scene.insert(outdoor_asset(owner, vec![collider])).unwrap();
        scene
            .insert(outdoor_asset(Guid(0xd955_ffff), Vec::new()))
            .unwrap();

        let hit = sweep(
            &scene,
            owner,
            Vector3::new(0.0, 10.0, 10.0),
            Vector3::new(10.0, 10.0, 10.0),
            0.5,
        );
        assert!((hit.time_of_impact - 0.45).abs() < 0.000_1, "{hit:?}");
        assert_eq!(hit.normal, Vector3::new(-1.0, 0.0, 0.0));
    }

    #[test]
    fn static_sphere_sweep_finds_terrain_time_of_impact() {
        let owner = Guid(0xda55_ffff);
        let terrain =
            TerrainCollisionSurface::from_terrain(&holtburger_content::LandblockTerrain {
                grid_size: 9,
                tile_size: 24.0,
                height_indices: vec![0; 81],
                heights: vec![0.0; 81],
                terrain_samples: vec![0; 81],
                cell_diagonals: holtburger_content::TerrainCellDiagonals::for_landblock(owner.0),
            })
            .unwrap();
        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain,
                static_geometry: LandblockColliders::default(),
            })
            .unwrap();

        let hit = sweep(
            &scene,
            owner,
            Vector3::new(96.0, 96.0, 5.0),
            Vector3::new(96.0, 96.0, -5.0),
            0.5,
        );
        assert!((hit.time_of_impact - 0.45).abs() < 0.000_1, "{hit:?}");
        assert_eq!(hit.normal, Vector3::new(0.0, 0.0, 1.0));
    }

    #[test]
    fn static_sphere_sweep_finds_an_entirely_water_boundary() {
        let west = Guid(0xda55_ffff);
        let east = Guid(0xdb55_ffff);
        let mut scene = CollisionScene::new();
        scene.insert(outdoor_asset(west, Vec::new())).unwrap();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: east.0,
                terrain: TerrainCollisionSurface {
                    cells: Vec::new(),
                    entirely_water: true,
                },
                static_geometry: LandblockColliders::default(),
            })
            .unwrap();

        let hit = sweep(
            &scene,
            west,
            Vector3::new(190.0, 96.0, 10.0),
            Vector3::new(194.0, 96.0, 10.0),
            0.5,
        );
        assert!((hit.time_of_impact - 0.5).abs() < f32::EPSILON, "{hit:?}");
        assert_eq!(hit.normal, Vector3::new(-1.0, 0.0, 0.0));
    }

    /// Test-only full-scan oracle: every resident collider and terrain triangle, no selection.
    ///
    /// Shares the narrow phase with production on purpose — this differential proves the cell
    /// index selects a superset of everything that can contact, never that the narrow phase is
    /// correct (the retail differentials own that).
    fn full_scan_contacts(
        scene: &CollisionScene,
        anchor: Guid,
        center: Vector3,
        radius: f32,
        placement: &SpatialMembership,
    ) -> Vec<(u32, u32, u32, u32)> {
        let mut contacts = Vec::new();
        for (owner, product) in &scene.landblocks {
            let asset = &product.asset;
            let local_center = anchor_to_landblock(center, anchor, *owner);
            if placement.reaches_outdoors {
                for cell in &asset.terrain.cells {
                    for triangle in &cell.immersed_triangles {
                        if let Some(contact) = terrain_contact(triangle, local_center, radius) {
                            contacts.push(contact_bits(contact.normal, contact.depth));
                        }
                    }
                }
            }
            for collider in &asset.static_geometry.colliders {
                let selectable = match collider.source_placement {
                    StaticColliderPlacement::OutdoorExplicit { .. }
                    | StaticColliderPlacement::OutdoorGenerated { .. }
                    | StaticColliderPlacement::BuildingShell { .. } => placement.reaches_outdoors,
                    StaticColliderPlacement::EnvCellShell { cell_id } => placement
                        .reached_env_cells
                        .contains(&Guid((owner.0 & 0xffff_0000) | (cell_id & 0xffff))),
                    // Indoor statics shadow through reached-cell traversal; the seam cases this
                    // differential covers are outdoor, so restrict the oracle to outdoor kinds.
                    StaticColliderPlacement::IndoorStatic { .. } => false,
                };
                if !selectable {
                    continue;
                }
                let center_solid = !matches!(
                    collider.source_placement,
                    StaticColliderPlacement::BuildingShell { .. }
                ) || !placement.reaches_interior_in(*owner);
                let shape_contacts: Vec<_> = match &*collider.shape {
                    CollisionShape::Bsp(solid) => {
                        placed_solid_contacts(collider, solid, local_center, radius, center_solid)
                            .into_iter()
                            .chain(placed_polygon_contacts(
                                collider,
                                solid,
                                local_center,
                                radius,
                            ))
                            .collect()
                    }
                    CollisionShape::Cylinder(cylinder) => {
                        placed_cylinder_contact(collider, cylinder, local_center, radius)
                            .into_iter()
                            .collect()
                    }
                    CollisionShape::Ball(ball) => {
                        placed_ball_contact(collider, ball, local_center, radius)
                            .into_iter()
                            .collect()
                    }
                };
                for contact in shape_contacts {
                    contacts.push(contact_bits(contact.normal, contact.depth));
                }
            }
        }
        contacts.sort_unstable();
        contacts
    }

    /// Indexed selection must retain finite contacts at cell interiors and shared seams.
    #[test]
    fn indexed_terrain_selection_reproduces_finite_contacts() {
        let owner = Guid(0xda55_ffff);
        // A steep west-to-east ramp: heights rise 4m per 24m column.
        let heights: Vec<f32> = (0..81).map(|index| (index / 9) as f32 * 4.0).collect();
        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: TerrainCollisionSurface::from_terrain(
                    &holtburger_content::LandblockTerrain {
                        grid_size: 9,
                        tile_size: 24.0,
                        height_indices: vec![0; 81],
                        heights,
                        terrain_samples: vec![0; 81],
                        cell_diagonals: holtburger_content::TerrainCellDiagonals::for_landblock(
                            owner.0,
                        ),
                    },
                )
                .unwrap(),
                static_geometry: LandblockColliders::default(),
            })
            .unwrap();

        let placement = SpatialMembership::outdoor();
        let mut total_contacts = 0usize;
        for (x, y, z) in [
            (96.0, 96.0, 16.25),
            (150.0, 40.0, 25.25),
            (60.0, 120.0, 10.25),
            (180.0, 96.0, 30.25),
        ] {
            let center = Vector3::new(x, y, z);
            let mut indexed: Vec<_> = scene
                .placement_contacts(PlacementRequest {
                    anchor: owner,
                    center,
                    radius: 0.5,
                    placement: &placement,
                })
                .unwrap()
                .into_iter()
                .map(|contact| contact_bits(contact.normal, contact.depth))
                .collect();
            indexed.sort_unstable();
            let full = full_scan_contacts(&scene, owner, center, 0.5, &placement);
            assert_eq!(
                indexed, full,
                "finite terrain selection diverged at ({x}, {y}, {z})"
            );
            total_contacts += indexed.len();
        }
        assert!(
            total_contacts >= 4,
            "finite contact parity ran vacuously: {total_contacts} contacts"
        );
    }

    fn contact_bits(normal: Vector3, depth: f32) -> (u32, u32, u32, u32) {
        (
            normal.x.to_bits(),
            normal.y.to_bits(),
            normal.z.to_bits(),
            depth.to_bits(),
        )
    }

    /// Bit-exact contact parity between the cell-indexed selection and a full scan, sampled over
    /// a two-owner scene whose colliders straddle the shared seam.
    #[test]
    fn indexed_selection_reproduces_full_scan_contacts_across_a_landblock_seam() {
        let west = Guid(0xda55_ffff);
        let east = Guid(0xdb55_ffff);
        let mut scene = CollisionScene::new();
        for (owner, xs) in [(west, [20.0, 190.5]), (east, [1.5, 100.0])] {
            let colliders = xs
                .into_iter()
                .enumerate()
                .map(|(index, x)| {
                    // Cylinders guarantee real contact geometry; the hollow BSP fixture used by
                    // the selection tests never produces contacts.
                    PlacedCollider::new(
                        Arc::new(CollisionShape::Cylinder(
                            holtburger_content::CollisionCylinder {
                                low_point: Vector3::zero(),
                                radius: 1.0,
                                height: 4.0,
                            },
                        )),
                        LandblockPlacement {
                            // Vary y so seam probes cross multiple cells.
                            origin: Vector3::new(x, 12.0 * (index as f32 + 1.0), -2.0),
                            orientation: Quaternion::identity(),
                        },
                        ColliderScale::uniform(1.0).unwrap(),
                        StaticColliderPlacement::OutdoorExplicit {
                            source_index: index,
                        },
                    )
                    .unwrap()
                })
                .collect();
            scene
                .insert(LandblockCollisionAsset {
                    landblock_id: owner.0,
                    terrain: TerrainCollisionSurface::empty(),
                    static_geometry: LandblockColliders::new(colliders, Vec::new()),
                })
                .unwrap();
        }

        let placement = SpatialMembership::outdoor();
        let mut total_contacts = 0usize;
        // Anchor-west probes spanning both owners, including straight over the seam and points
        // near the varied collider rows.
        for (x, y) in [
            (19.5, 12.0),
            (190.4, 24.0),
            (191.9, 12.0),
            (193.4, 24.0),
            (292.0, 24.0),
            (96.0, 96.0),
        ] {
            let center = Vector3::new(x, y, 0.0);
            let mut indexed: Vec<_> = scene
                .placement_contacts(PlacementRequest {
                    anchor: west,
                    center,
                    radius: 1.2,
                    placement: &placement,
                })
                .unwrap()
                .into_iter()
                .map(|contact| contact_bits(contact.normal, contact.depth))
                .collect();
            indexed.sort_unstable();
            let full = full_scan_contacts(&scene, west, center, 1.2, &placement);
            assert_eq!(
                indexed, full,
                "indexed selection diverged from the full scan at ({x}, {y})"
            );
            total_contacts += indexed.len();
        }
        assert!(
            total_contacts >= 3,
            "parity ran vacuously: only {total_contacts} contacts across all probes"
        );
    }

    fn volume(selector: u16, portals: Vec<CellCollisionPortal>) -> CellVolume {
        CellVolume {
            visibility: holtburger_content::CellVisibility {
                visible_cell_selectors: Vec::new(),
                seen_outside: false,
            },
            cell_selector: selector,
            placement: LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            planes: Vec::new(),
            portals,
        }
    }

    fn scene(colliders: Vec<PlacedCollider>, cell_volumes: Vec<CellVolume>) -> CollisionScene {
        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: 0xda55_ffff,
                terrain: TerrainCollisionSurface::empty(),
                static_geometry: LandblockColliders::new(colliders, cell_volumes),
            })
            .unwrap();
        scene
    }

    fn placement_scene(cell_volumes: Vec<CellVolume>) -> CollisionScene {
        let mut center_volumes = Some(cell_volumes);
        let mut scene = CollisionScene::new();
        for x in 0xd8..=0xdc {
            for y in 0x53..=0x57 {
                let center = x == 0xda && y == 0x55;
                scene
                    .insert(LandblockCollisionAsset {
                        landblock_id: (x << 24) | (y << 16) | 0xffff,
                        terrain: TerrainCollisionSurface::empty(),
                        static_geometry: LandblockColliders::new(
                            Vec::new(),
                            if center {
                                center_volumes.take().unwrap()
                            } else {
                                Vec::new()
                            },
                        ),
                    })
                    .unwrap();
            }
        }
        scene
    }

    fn entirely_water_boundary_scene() -> CollisionScene {
        let mut scene = placement_scene(Vec::new());
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: 0xdb55_ffff,
                terrain: TerrainCollisionSurface {
                    entirely_water: true,
                    ..TerrainCollisionSurface::empty()
                },
                static_geometry: LandblockColliders::default(),
            })
            .unwrap();
        scene
    }

    fn portal(normal_x: f32, d: f32, target: CellCollisionPortalTarget) -> CellCollisionPortal {
        CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(normal_x, 0.0, 0.0),
                d,
            },
            aperture_vertices: Vec::new(),
            reciprocal_visibility_vertices: None,
            positive_side: true,
            target,
            outdoor_building: None,
        }
    }

    /// An explicitly registered entrance for fixtures that admit outdoor queries.
    fn registered_portal(normal_x: f32, d: f32, origin: Vector3) -> CellCollisionPortal {
        let mut portal = portal(normal_x, d, CellCollisionPortalTarget::Outdoor);
        portal.outdoor_building = Some(OutdoorBuildingTransit {
            building_index: 0,
            building_origin: origin,
        });
        portal
    }

    fn planar_bsp_part(origin_x: f32, local_x: f32) -> PlacedCollisionShape {
        let bounds = Sphere {
            center: Vector3::new(local_x, 0.0, 0.0),
            radius: 1.5,
        };
        PlacedCollisionShape::new(
            Arc::new(CollisionShape::Bsp(BspSolid {
                bsp: BspNode::Leaf(BspLeaf {
                    index: 0,
                    solid: 0,
                    sphere: Some(bounds),
                    poly_ids: Vec::new(),
                }),
                bounds,
                box_bounds: CollisionBox::from_points([
                    Vector3::new(local_x, -1.0, -1.0),
                    Vector3::new(local_x, 1.0, 1.0),
                ])
                .unwrap(),
                polygons: HashMap::new(),
            })),
            LandblockPlacement {
                origin: Vector3::new(origin_x, 0.0, 0.0),
                orientation: Quaternion::identity(),
            },
            ColliderScale::uniform(1.0).unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn planar_bsp_part_reaches_portal_that_origin_sphere_misses() {
        let source_cell = Guid(0xda55_010a);
        let scene = placement_scene(vec![volume(
            0x010a,
            vec![portal(1.0, 0.0, CellCollisionPortalTarget::Outdoor)],
        )]);
        let origin_x = -0.2;
        let sphere_membership = scene
            .transit_cell(CellTransitRequest {
                previous_cell: Some(source_cell),
                anchor: Guid(0xda55_ffff),
                center: Vector3::new(origin_x, 0.0, 0.0),
                radius: 0.1,
            })
            .unwrap();
        assert!(!sphere_membership.reaches_outdoors());

        let part = planar_bsp_part(origin_x, 0.2);
        let part_membership = scene
            .part_box_membership(Guid(0xda55_ffff), &[part], Some(source_cell))
            .unwrap();

        assert!(part_membership.reaches_outdoors());
        assert_eq!(part_membership.reached_env_cells(), &[source_cell]);
    }

    #[test]
    fn part_box_membership_reports_missing_outdoor_coverage() {
        let scene = scene(Vec::new(), Vec::new());
        let part = planar_bsp_part(METERS_PER_LANDBLOCK, 0.0);

        assert_eq!(
            scene.part_box_membership(Guid(0xda55_ffff), &[part], None),
            Err(CollisionQueryError::UnavailableOwner { owner: 0xdb54_ffff })
        );
    }

    fn coincident_outdoor_cells() -> Vec<CellVolume> {
        vec![
            CellVolume {
                visibility: holtburger_content::CellVisibility {
                    visible_cell_selectors: Vec::new(),
                    seen_outside: false,
                },
                cell_selector: 0x010a,
                placement: LandblockPlacement {
                    origin: Vector3::zero(),
                    orientation: Quaternion::identity(),
                },
                planes: vec![Plane {
                    normal: Vector3::new(-1.0, 0.0, 0.0),
                    d: 100.0,
                }],
                portals: vec![registered_portal(
                    1.0,
                    -100.0,
                    Vector3::new(100.0, 10.0, 0.0),
                )],
            },
            CellVolume {
                visibility: holtburger_content::CellVisibility {
                    visible_cell_selectors: Vec::new(),
                    seen_outside: false,
                },
                cell_selector: 0x010b,
                placement: LandblockPlacement {
                    origin: Vector3::zero(),
                    orientation: Quaternion::identity(),
                },
                planes: vec![Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: -100.0,
                }],
                portals: vec![registered_portal(
                    -1.0,
                    100.0,
                    Vector3::new(100.0, 10.0, 0.0),
                )],
            },
        ]
    }

    #[test]
    fn multipart_entry_requires_coverage_between_separated_parts() {
        let mut scene = placement_scene(Vec::new());
        let missing = Guid(0xdb55_ffff);
        scene.remove(missing);
        let parts = [planar_bsp_part(100.0, 0.0), planar_bsp_part(500.0, 0.0)];
        assert_eq!(
            scene.part_box_membership(Guid(0xda55_ffff), &parts, None),
            Err(CollisionQueryError::UnavailableOwner { owner: missing.0 }),
        );
    }

    #[test]
    fn outdoor_entry_requires_registration_for_bodies_parts_and_selection() {
        let owner = Guid(0xda55_ffff);
        let cell = Guid(0xda55_010b);
        let mut room = coincident_outdoor_cells().remove(1);
        room.portals[0].aperture_vertices = vec![
            Vector3::new(100.0, 0.0, 0.0),
            Vector3::new(100.0, 24.0, 0.0),
            Vector3::new(100.0, 24.0, 30.0),
            Vector3::new(100.0, 0.0, 30.0),
        ];
        for registered in [false, true] {
            let mut volume = room.clone();
            if !registered {
                volume.portals[0].outdoor_building = None;
            }
            let scene = placement_scene(vec![volume]);
            let placement = scene
                .transit_cell(CellTransitRequest {
                    previous_cell: None,
                    anchor: owner,
                    center: Vector3::new(100.1, 10.0, 20.0),
                    radius: 0.3,
                })
                .unwrap();
            assert_eq!(placement.committed_cell(), registered.then_some(cell));
            let part = planar_bsp_part(100.0, 0.0);
            let membership = scene.part_box_membership(owner, &[part], None).unwrap();
            assert_eq!(membership.reached_env_cells().contains(&cell), registered);
            for policy in [
                PortalTraversalPolicy::Physical,
                PortalTraversalPolicy::VisibleSelection,
            ] {
                let transition = scene
                    .next_placement_transition(
                        PlacementMotionSegment {
                            anchor: owner,
                            start: Vector3::new(99.8, 10.0, 20.0),
                            end: Vector3::new(100.2, 10.0, 20.0),
                            radius: 0.0,
                            touched: &[owner],
                        },
                        None,
                        None,
                        policy,
                    )
                    .unwrap();
                assert_eq!(
                    transition.map(|entry| entry.target_cell),
                    registered.then_some(Some(cell))
                );
            }
            // An explicitly supplied interior identity remains valid even without an entrance.
            let inside = scene
                .transit_cell(CellTransitRequest {
                    previous_cell: Some(cell),
                    anchor: owner,
                    center: Vector3::new(101.0, 10.0, 20.0),
                    radius: 0.3,
                })
                .unwrap();
            assert_eq!(inside.committed_cell(), Some(cell));
        }
    }

    #[test]
    fn outdoor_entry_uses_the_registered_terrain_cell_and_exact_portal() {
        let owner = Guid(0xda55_ffff);
        let mut room = coincident_outdoor_cells().remove(1);
        room.planes.push(Plane {
            normal: Vector3::new(-1.0, 0.0, 0.0),
            d: 110.0,
        });
        room.portals
            .push(portal(1.0, -110.0, CellCollisionPortalTarget::Outdoor));
        let mut scene = placement_scene(vec![room.clone()]);
        // The same cell volume contains these centers, but only one query touches its building.
        for (y, admitted) in [(10.0, true), (OUTDOOR_CELL_METERS + 1.0, false)] {
            let placement = scene
                .transit_cell(CellTransitRequest {
                    previous_cell: None,
                    anchor: owner,
                    center: Vector3::new(101.0, y, 20.0),
                    radius: 0.3,
                })
                .unwrap();
            assert_eq!(placement.committed_cell().is_some(), admitted);
        }
        // A claimed entrance in this volume must not activate its separate, unclaimed exit.
        let transition = scene
            .next_placement_transition(
                PlacementMotionSegment {
                    anchor: owner,
                    start: Vector3::new(111.0, 10.0, 20.0),
                    end: Vector3::new(109.0, 10.0, 20.0),
                    radius: 0.3,
                    touched: &[owner],
                },
                None,
                None,
                PortalTraversalPolicy::Physical,
            )
            .unwrap();
        assert_eq!(transition, None);
        // Residency owns the index: replacement and eviction retire old entrance references.
        scene.insert(outdoor_asset(owner, Vec::new())).unwrap();
        assert_eq!(
            scene
                .outdoor_entrances(GlobalCellRange::from_sphere(
                    owner,
                    Vector3::new(101.0, 10.0, 20.0),
                    0.3
                ))
                .count(),
            0
        );
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: TerrainCollisionSurface::empty(),
                static_geometry: LandblockColliders::new(Vec::new(), vec![room]),
            })
            .unwrap();
        assert!(!scene.static_index.outdoor_entrances.is_empty());
        scene.remove(owner);
        assert!(scene.static_index.outdoor_entrances.is_empty());
    }

    fn references(indices: impl IntoIterator<Item = usize>) -> Vec<ColliderReference> {
        indices
            .into_iter()
            .map(|collider_index| ColliderReference {
                owner: Guid(0xda55_ffff),
                collider_index,
            })
            .collect()
    }

    #[test]
    fn terrain_contacts_resolve_finite_faces_edges_and_vertices() {
        let triangle = TerrainCollisionTriangle {
            vertices: [
                Vector3::zero(),
                Vector3::new(4.0, 0.0, 0.0),
                Vector3::new(0.0, 4.0, 0.0),
            ],
            normal: Vector3::new(0.0, 0.0, 1.0),
        };
        let radius = 0.5;
        for (center, closest) in [
            (Vector3::new(1.0, 1.0, 0.25), Vector3::new(1.0, 1.0, 0.0)),
            (Vector3::new(1.0, -0.2, 0.25), Vector3::new(1.0, 0.0, 0.0)),
            (Vector3::new(-0.2, -0.2, 0.25), Vector3::zero()),
        ] {
            let contact = terrain_contact(&triangle, center, radius).unwrap();
            let delta = center - closest;
            assert!((contact.depth - (radius - delta.length())).abs() < CELL_PLANE_TOLERANCE);
            assert!((contact.normal - delta / delta.length()).length() < CELL_PLANE_TOLERANCE);
        }
        for center in [
            Vector3::new(1.0, 1.0, radius),
            Vector3::new(1.0, -1.0, 0.25),
            Vector3::new(1.0, 1.0, -10.0),
            Vector3::new(1.0, 1.0, -0.25),
        ] {
            assert!(terrain_contact(&triangle, center, radius).is_none());
        }
    }

    #[test]
    fn terrain_tangency_tolerance_does_not_reject_settled_support() {
        let triangle = TerrainCollisionTriangle {
            vertices: [
                Vector3::new(0.0, 0.0, 0.0),
                Vector3::new(10.0, 0.0, 0.0),
                Vector3::new(0.0, 10.0, 0.0),
            ],
            normal: Vector3::new(0.0, 0.0, 1.0),
        };
        assert!(
            terrain_contact(&triangle, Vector3::new(1.0, 1.0, 0.999_9), 1.0).is_none(),
            "sub-tolerance float drift became placement penetration"
        );
        assert!(
            terrain_contact(&triangle, Vector3::new(1.0, 1.0, 0.999), 1.0).is_some(),
            "meaningful terrain penetration was hidden by tolerance"
        );
    }

    #[test]
    fn entirely_water_boundary_obstructs_ordinary_bodies_but_honors_explicit_exclusion() {
        let scene = entirely_water_boundary_scene();
        let sweep = SphereSweep {
            anchor: Guid(0xda55_ffff),
            start: Vector3::new(191.9, 96.0, 50.0),
            end: Vector3::new(192.1, 96.0, 50.0),
            radius: 0.25,
        };
        let placement = SpatialMembership::outdoor();
        let contacts = scene
            .movement_restrictions(MovementRestrictionRequest {
                sweep,
                placement: &placement,
                filter: PhysicalCollisionFilter::ALL,
            })
            .unwrap();
        assert_eq!(contacts.len(), 1);
        assert_eq!(contacts[0].normal, Vector3::new(-1.0, 0.0, 0.0));
        assert!((contacts[0].depth - (sweep.end.x - METERS_PER_LANDBLOCK)).abs() < f32::EPSILON);

        let barrier_exempt =
            PhysicalCollisionFilter::excluding(PhysicalCollisionExclusions::ENTIRELY_WATER_BARRIER);
        let exempt_contacts = scene
            .movement_restrictions(MovementRestrictionRequest {
                sweep,
                placement: &placement,
                filter: barrier_exempt,
            })
            .unwrap();
        assert!(exempt_contacts.is_empty());

        let placement_contacts = scene
            .placement_restrictions(PlacementRestrictionRequest {
                anchor: sweep.anchor,
                center: sweep.end,
                radius: sweep.radius,
                placement: &placement,
                filter: PhysicalCollisionFilter::ALL,
            })
            .unwrap();
        assert_eq!(placement_contacts.len(), 1);
        assert_eq!(placement_contacts[0].normal, Vector3::new(-1.0, 0.0, 0.0));
    }

    #[test]
    fn direct_queries_reject_invalid_geometry() {
        let scene = CollisionScene::new();
        let request = SphereSweep {
            anchor: Guid(0xda55_ffff),
            start: Vector3::zero(),
            end: Vector3::zero(),
            radius: 0.0,
        };
        assert_eq!(
            scene.movement_obstructions(MovementObstructionRequest {
                sweep: request,
                placement: &SpatialMembership::outdoor(),
            }),
            Err(CollisionQueryError::InvalidRadius)
        );
        assert_eq!(
            scene.movement_obstructions(MovementObstructionRequest {
                sweep: SphereSweep {
                    start: Vector3::new(f32::NAN, 0.0, 0.0),
                    radius: 1.0,
                    ..request
                },
                placement: &SpatialMembership::outdoor(),
            }),
            Err(CollisionQueryError::NonFiniteCenter)
        );
        assert_eq!(
            scene.support_contacts(SupportRequest {
                anchor: request.anchor,
                center: request.start,
                radius: 1.0,
                maximum_drop: -1.0,
                maximum_rise: 0.0,
                placement: &SpatialMembership::outdoor(),
            }),
            Err(CollisionQueryError::InvalidDistance)
        );
        assert_eq!(
            scene.support_contacts(SupportRequest {
                anchor: request.anchor,
                center: request.start,
                radius: 1.0,
                maximum_drop: 0.0,
                maximum_rise: f32::NAN,
                placement: &SpatialMembership::outdoor(),
            }),
            Err(CollisionQueryError::InvalidDistance)
        );
    }

    #[test]
    fn extreme_finite_sweep_outside_the_landscape_is_empty_space() {
        let scene = CollisionScene::new();
        let contacts = scene
            .movement_obstructions(MovementObstructionRequest {
                sweep: SphereSweep {
                    anchor: Guid(0xda55_ffff),
                    start: Vector3::new(f32::MAX, f32::MIN, 20.0),
                    end: Vector3::new(f32::MAX, f32::MIN, 20.0),
                    radius: 0.25,
                },
                placement: &SpatialMembership::outdoor(),
            })
            .unwrap();

        assert!(contacts.is_empty());
    }

    #[test]
    fn placed_motion_validation_names_each_invalid_timing_shape() {
        let scene = CollisionScene::new();
        fn request(waypoints: &[MotionWaypoint]) -> PlacedMotionPathRequest<'_> {
            PlacedMotionPathRequest {
                previous_cell: None,
                anchor: Guid(0xda55_ffff),
                start: Vector3::zero(),
                radius: 0.3,
                waypoints,
            }
        }

        assert_eq!(
            scene.transit_motion_path(request(&[])),
            Err(CollisionQueryError::EmptyMotionPath)
        );
        assert_eq!(
            scene.transit_motion_path(request(&[MotionWaypoint {
                center: Vector3::zero(),
                end_fraction: f32::NAN,
                placement: MotionWaypointPlacement::Traverse,
            }])),
            Err(CollisionQueryError::NonFiniteMotionFraction)
        );
        assert_eq!(
            scene.transit_motion_path(request(&[MotionWaypoint {
                center: Vector3::zero(),
                end_fraction: 1.1,
                placement: MotionWaypointPlacement::Traverse,
            }])),
            Err(CollisionQueryError::MotionFractionOutOfRange)
        );
        assert_eq!(
            scene.transit_motion_path(request(&[
                MotionWaypoint {
                    center: Vector3::zero(),
                    end_fraction: 0.5,
                    placement: MotionWaypointPlacement::Traverse,
                },
                MotionWaypoint {
                    center: Vector3::zero(),
                    end_fraction: 0.5,
                    placement: MotionWaypointPlacement::Traverse,
                },
            ])),
            Err(CollisionQueryError::NonIncreasingMotionFraction)
        );
        assert_eq!(
            scene.transit_motion_path(request(&[MotionWaypoint {
                center: Vector3::zero(),
                end_fraction: 0.5,
                placement: MotionWaypointPlacement::Traverse,
            }])),
            Err(CollisionQueryError::IncompleteMotionPath)
        );
    }

    #[test]
    fn stationary_transit_rejects_an_absent_prior_env_cell() {
        let scene = CollisionScene::new();

        assert_eq!(
            scene.transit_cell(CellTransitRequest {
                previous_cell: Some(Guid(0xda55_0100)),
                anchor: Guid(0xda55_ffff),
                center: Vector3::zero(),
                radius: 0.3,
            }),
            Err(CollisionQueryError::UnknownMotionCell { cell: 0xda55_0100 })
        );
    }

    #[test]
    fn committed_cell_pose_reanchors_from_the_comparison_anchor() {
        let pose = anchor_point_to_cell_position(
            Guid(0xda55_ffff),
            Vector3::new(20.0, -40.0, 2.0),
            Guid(0xdb56_0100),
            Quaternion::identity(),
        );

        assert_eq!(pose.landblock_id, Guid(0xdb56_0100));
        assert_eq!(pose.coords, Vector3::new(-172.0, -232.0, 2.0));
    }

    #[test]
    fn child_spatial_body_starts_from_authoritative_deep_env_cell() {
        use crate::spatial::{
            ChildSpatialBody, ChildSpatialBodyDefinition, ChildSpatialBodyWaypoint,
        };

        let cell = Guid(0xda55_0100);
        let scene = placement_scene(vec![volume(0x0100, Vec::new())]);
        let parent = WorldPosition {
            landblock_id: cell,
            coords: Vector3::new(20.0, 30.0, 4.0),
            rotation: Quaternion::identity(),
        };
        let mut child = ChildSpatialBody::new(
            ChildSpatialBodyDefinition::new(Vector3::new(0.0, 0.0, 1.5), 0.3).unwrap(),
            parent,
        );

        let path = child
            .reconcile_parent_path(
                &scene,
                parent,
                &[ChildSpatialBodyWaypoint {
                    parent_pose: parent,
                    end_fraction: 1.0,
                }],
            )
            .unwrap();

        assert_eq!(path.initial().placement().committed_cell(), Some(cell));
        assert_eq!(path.final_point().placement().committed_cell(), Some(cell));
        assert_eq!(child.committed_cell(), Some(cell));
    }

    #[test]
    fn stationary_child_stays_in_a_portal_connected_env_cell_in_a_mixed_landblock() {
        use crate::spatial::{
            ChildSpatialBody, ChildSpatialBodyDefinition, ChildSpatialBodyWaypoint,
        };

        let source_cell = Guid(0xda55_010a);
        let target_cell = Guid(0xda55_010b);
        let source_to_target = CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(0.0, 0.0, 1.0),
                d: 11.0,
            },
            aperture_vertices: Vec::new(),
            reciprocal_visibility_vertices: None,
            positive_side: true,
            target: CellCollisionPortalTarget::EnvCell(0x010b),
            outdoor_building: None,
        };
        let scene = placement_scene(vec![
            CellVolume {
                visibility: holtburger_content::CellVisibility {
                    visible_cell_selectors: Vec::new(),
                    seen_outside: false,
                },
                cell_selector: 0x010a,
                placement: LandblockPlacement {
                    origin: Vector3::zero(),
                    orientation: Quaternion::identity(),
                },
                planes: vec![Plane {
                    normal: Vector3::new(0.0, 0.0, -1.0),
                    d: -11.0,
                }],
                portals: vec![source_to_target],
            },
            CellVolume {
                visibility: holtburger_content::CellVisibility {
                    visible_cell_selectors: Vec::new(),
                    seen_outside: false,
                },
                cell_selector: 0x010b,
                placement: LandblockPlacement {
                    origin: Vector3::zero(),
                    orientation: Quaternion::identity(),
                },
                planes: vec![Plane {
                    normal: Vector3::new(0.0, 0.0, 1.0),
                    d: 11.0,
                }],
                portals: Vec::new(),
            },
        ]);
        assert!(scene.contains_landblock(Guid(0xda55_ffff)));
        let parent = WorldPosition {
            landblock_id: source_cell,
            // Negative dungeon-local coordinates are authored interior space. Coordinate-wide
            // recovery would instead search the adjacent outdoor landblock to the south.
            coords: Vector3::new(90.0, -20.0, -11.995),
            rotation: Quaternion::identity(),
        };
        let mut child = ChildSpatialBody::new(
            ChildSpatialBodyDefinition::new(Vector3::new(0.0, 0.0, 1.35), 0.48).unwrap(),
            parent,
        );

        let path = child
            .reconcile_parent_path(
                &scene,
                parent,
                &[ChildSpatialBodyWaypoint {
                    parent_pose: parent,
                    end_fraction: 1.0,
                }],
            )
            .unwrap();

        assert_eq!(
            path.initial().placement().committed_cell(),
            Some(target_cell)
        );
        assert_eq!(path.initial().recovery(), None);
        assert_eq!(
            path.final_point().placement().committed_cell(),
            Some(target_cell)
        );
        assert_eq!(child.committed_cell(), Some(target_cell));
    }

    #[test]
    fn non_camera_sphere_path_keeps_thin_cell_entry_and_exit_with_matching_end_domains() {
        let thin_cell = Guid(0xda55_010b);
        let scene = placement_scene(vec![CellVolume {
            visibility: holtburger_content::CellVisibility {
                visible_cell_selectors: Vec::new(),
                seen_outside: false,
            },
            cell_selector: 0x010b,
            placement: LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            planes: vec![
                Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: -100.0,
                },
                Plane {
                    normal: Vector3::new(-1.0, 0.0, 0.0),
                    d: 100.2,
                },
            ],
            portals: vec![
                registered_portal(-1.0, 100.0, Vector3::new(100.0, 10.0, 0.0)),
                registered_portal(1.0, -100.2, Vector3::new(100.0, 10.0, 0.0)),
            ],
        }]);

        let path = scene
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: None,
                anchor: Guid(0xda55_ffff),
                start: Vector3::new(99.8, 10.0, 20.0),
                radius: 0.3,
                waypoints: &[MotionWaypoint {
                    center: Vector3::new(100.4, 10.0, 20.0),
                    end_fraction: 1.0,
                    placement: MotionWaypointPlacement::Traverse,
                }],
            })
            .unwrap();

        assert_eq!(path.anchor(), Guid(0xda55_ffff));
        assert_eq!(path.initial().placement().committed_cell(), None);
        assert_eq!(path.legs().len(), 3);
        assert!((path.legs()[0].end_fraction() - 1.0 / 3.0).abs() < 0.000_1);
        assert_eq!(
            path.legs()[0].end().placement().committed_cell(),
            Some(thin_cell),
            "the target placement becomes authoritative at the exact entry boundary"
        );
        assert!((path.legs()[1].end_fraction() - 2.0 / 3.0).abs() < 0.000_1);
        assert_eq!(path.legs()[1].end().placement().committed_cell(), None);
        assert_eq!(path.legs()[2].end_fraction(), 1.0);
        assert_eq!(path.final_point().center(), Vector3::new(100.4, 10.0, 20.0));
        assert_eq!(path.final_point().placement().committed_cell(), None);
        assert!(path.legs().iter().all(|leg| leg.end().recovery().is_none()));
    }

    #[test]
    fn prior_cell_reach_continues_through_outdoors_into_a_coincident_cell() {
        let source_cell = Guid(0xda55_010a);
        let target_cell = Guid(0xda55_010b);
        let scene = placement_scene(coincident_outdoor_cells());

        let placement = scene
            .transit_cell(CellTransitRequest {
                previous_cell: Some(source_cell),
                anchor: Guid(0xda55_ffff),
                center: Vector3::new(100.2, 10.0, 20.0),
                radius: 0.3,
            })
            .unwrap();

        assert_eq!(placement.committed_cell(), Some(target_cell));
        assert!(placement.reaches_outdoors());
        assert_eq!(placement.reached_env_cells(), &[source_cell, target_cell]);
    }

    #[test]
    fn cross_owner_junction_preserves_body_entry_order_and_ray_connectivity() {
        let west = Guid(0xda55_ffff);
        let east = Guid(0xdb55_ffff);
        let west_cell = Guid(0xda55_010a);
        // Adjacent owners may reuse the same local cell selector.
        for east_cell in [Guid(0xdb55_010b), Guid(0xdb55_010a)] {
            let chamber = |selector, origin, inward| CellVolume {
                visibility: holtburger_content::CellVisibility {
                    visible_cell_selectors: Vec::new(),
                    seen_outside: false,
                },
                cell_selector: selector,
                placement: LandblockPlacement {
                    origin: Vector3::new(origin, 0.0, 0.0),
                    orientation: Quaternion::identity(),
                },
                planes: vec![
                    Plane {
                        normal: Vector3::new(inward, 0.0, 0.0),
                        d: 0.0,
                    },
                    Plane {
                        normal: Vector3::new(-inward, 0.0, 0.0),
                        d: OUTDOOR_CELL_METERS,
                    },
                ],
                portals: vec![registered_portal(
                    -inward,
                    0.0,
                    Vector3::new(origin + inward, OUTDOOR_CELL_METERS * 2.0, 0.0),
                )],
            };
            let mut scene = placement_scene(vec![chamber(0x010a, METERS_PER_LANDBLOCK, -1.0)]);
            scene
                .insert(LandblockCollisionAsset {
                    landblock_id: east.0,
                    terrain: TerrainCollisionSurface::empty(),
                    static_geometry: LandblockColliders::new(
                        Vec::new(),
                        vec![chamber((east_cell.0 & 0xffff) as u16, 0.0, 1.0)],
                    ),
                })
                .unwrap();
            let radius = 0.3;
            let advance = radius * 0.5;
            for (anchor, source, target, boundary, direction, next_anchor, next_x) in [
                (
                    west,
                    west_cell,
                    east_cell,
                    METERS_PER_LANDBLOCK,
                    1.0,
                    east,
                    advance,
                ),
                (
                    east,
                    east_cell,
                    west_cell,
                    0.0,
                    -1.0,
                    west,
                    METERS_PER_LANDBLOCK - advance,
                ),
            ] {
                let point = |x| Vector3::new(x, OUTDOOR_CELL_METERS * 2.0, 10.0);
                let ray = scene
                    .traverse_surface_ray(
                        StaticSurfaceRayRequest {
                            anchor,
                            start: point(boundary - direction * advance),
                            direction: Vector3::new(direction, 0.0, 0.0),
                            maximum_distance: advance * 2.0,
                            previous_cell: Some(source),
                            filter: PhysicalCollisionFilter::ALL,
                        },
                        CollisionQueryPolicy::RequireCollisionCoverage,
                        PortalTraversalPolicy::Physical,
                        |_, _| false,
                        |interval, placement| {
                            // A surface in the destination domain must remain reachable by rays.
                            Ok::<_, CollisionQueryError>(
                                (placement.committed_cell() == Some(target))
                                    .then_some((interval.maximum_distance * 0.5, ())),
                            )
                        },
                    )
                    .unwrap();
                assert_eq!(
                    ray.value.hit.unwrap().placement.committed_cell(),
                    Some(target)
                );
                let first = scene
                    .transit_motion_path(PlacedMotionPathRequest {
                        anchor,
                        previous_cell: Some(source),
                        start: point(boundary - direction * advance),
                        radius,
                        waypoints: &[MotionWaypoint {
                            center: point(boundary + direction * advance),
                            end_fraction: 1.0,
                            placement: MotionWaypointPlacement::Traverse,
                        }],
                    })
                    .unwrap();
                assert_eq!(first.final_point().placement().committed_cell(), None);
                assert!(first.final_point().placement().reaches_outdoors());
                let next = scene
                    .transit_motion_path(PlacedMotionPathRequest {
                        anchor: next_anchor,
                        previous_cell: None,
                        start: point(next_x),
                        radius,
                        waypoints: &[MotionWaypoint {
                            center: point(next_x + direction * advance),
                            end_fraction: 1.0,
                            placement: MotionWaypointPlacement::Traverse,
                        }],
                    })
                    .unwrap();
                assert_eq!(next.initial().placement().committed_cell(), Some(target));
                assert_eq!(
                    next.final_point().placement().committed_cell(),
                    Some(target)
                );
            }
        }
    }

    #[test]
    fn placed_motion_collapses_a_coincident_outdoor_junction() {
        let source_cell = Guid(0xda55_010a);
        let target_cell = Guid(0xda55_010b);
        let scene = placement_scene(coincident_outdoor_cells());

        let path = scene
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: Some(source_cell),
                anchor: Guid(0xda55_ffff),
                start: Vector3::new(99.8, 10.0, 20.0),
                radius: 0.3,
                waypoints: &[MotionWaypoint {
                    center: Vector3::new(100.2, 10.0, 20.0),
                    end_fraction: 1.0,
                    placement: MotionWaypointPlacement::Traverse,
                }],
            })
            .unwrap();

        assert_eq!(
            path.initial().placement().committed_cell(),
            Some(source_cell)
        );
        assert_eq!(path.legs().len(), 2);
        assert_eq!(
            path.legs()[0].end().placement().committed_cell(),
            Some(target_cell)
        );
        assert_eq!(
            path.final_point().placement().committed_cell(),
            Some(target_cell)
        );
        assert!(
            path.legs()
                .iter()
                .all(|leg| leg.end().placement().committed_cell().is_some()),
            "a zero-thickness junction exposed a synthetic outdoor placement"
        );
    }

    #[test]
    fn placed_motion_keeps_an_unpaired_outdoor_exit() {
        let source_cell = Guid(0xda55_010a);
        let mut cells = coincident_outdoor_cells();
        cells.pop();
        cells[0].portals[0].outdoor_building = None;
        let scene = placement_scene(cells);

        let path = scene
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: Some(source_cell),
                anchor: Guid(0xda55_ffff),
                start: Vector3::new(99.8, 10.0, 20.0),
                radius: 0.3,
                waypoints: &[MotionWaypoint {
                    center: Vector3::new(100.2, 10.0, 20.0),
                    end_fraction: 1.0,
                    placement: MotionWaypointPlacement::Traverse,
                }],
            })
            .unwrap();

        assert_eq!(
            path.initial().placement().committed_cell(),
            Some(source_cell)
        );
        assert_eq!(path.legs()[0].end().placement().committed_cell(), None);
        assert_eq!(path.final_point().placement().committed_cell(), None);
    }

    #[test]
    fn placed_motion_does_not_choose_an_ambiguous_coincident_target() {
        let source_cell = Guid(0xda55_010a);
        let mut cells = coincident_outdoor_cells();
        cells.push(CellVolume {
            visibility: holtburger_content::CellVisibility {
                visible_cell_selectors: Vec::new(),
                seen_outside: false,
            },
            cell_selector: 0x010c,
            placement: LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            planes: vec![Plane {
                normal: Vector3::new(1.0, 0.0, 0.0),
                d: -100.0,
            }],
            portals: vec![registered_portal(
                -1.0,
                100.0,
                Vector3::new(100.0, 10.0, 0.0),
            )],
        });
        let scene = placement_scene(cells);

        let path = scene
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: Some(source_cell),
                anchor: Guid(0xda55_ffff),
                start: Vector3::new(99.8, 10.0, 20.0),
                radius: 0.3,
                waypoints: &[MotionWaypoint {
                    center: Vector3::new(100.2, 10.0, 20.0),
                    end_fraction: 1.0,
                    placement: MotionWaypointPlacement::Traverse,
                }],
            })
            .unwrap();

        let boundary = path.legs()[0].end().placement();
        assert_eq!(boundary.committed_cell(), None);
        assert!(
            boundary.reached_env_cells().contains(&Guid(0xda55_010b))
                && boundary.reached_env_cells().contains(&Guid(0xda55_010c))
        );
        assert_eq!(path.final_point().placement().committed_cell(), None);
    }

    fn shifted_outdoor_cells(target_x_offset: f32) -> Vec<CellVolume> {
        let mut cells = coincident_outdoor_cells();
        let target_x = 100.0 + target_x_offset;
        cells[1].planes[0].d = -target_x;
        cells[1].portals[0].plane.d = target_x;
        cells
    }

    #[test]
    fn placed_motion_and_rays_collapse_an_overlapping_outdoor_junction() {
        let anchor = Guid(0xda55_ffff);
        let west_cell = Guid(0xda55_010a);
        let east_cell = Guid(0xda55_010b);
        let overlap = 0.02;
        let scene = placement_scene(shifted_outdoor_cells(-overlap));

        // Traverse in both directions, starting both outside and inside the overlap band.
        for (source, target, start_x, end_x) in [
            (west_cell, east_cell, 99.8, 100.2),
            (east_cell, west_cell, 100.2, 99.8),
            (west_cell, east_cell, 100.0 - overlap * 0.5, 100.2),
            (east_cell, west_cell, 100.0 - overlap * 0.5, 99.8),
        ] {
            let path = scene
                .transit_motion_path(PlacedMotionPathRequest {
                    previous_cell: Some(source),
                    anchor,
                    start: Vector3::new(start_x, 10.0, 20.0),
                    radius: 0.3,
                    waypoints: &[MotionWaypoint {
                        center: Vector3::new(end_x, 10.0, 20.0),
                        end_fraction: 1.0,
                        placement: MotionWaypointPlacement::Traverse,
                    }],
                })
                .unwrap();

            assert_eq!(path.initial().placement().committed_cell(), Some(source));
            assert_eq!(
                path.final_point().placement().committed_cell(),
                Some(target)
            );
            assert!(
                path.legs()
                    .iter()
                    .all(|leg| leg.end().placement().committed_cell().is_some()),
                "overlapping outdoor junction exposed a synthetic outdoor placement"
            );
        }

        // Zero-radius rays (such as camera booms) must also enter the overlapping building.
        let ray = scene
            .traverse_surface_ray(
                StaticSurfaceRayRequest {
                    anchor,
                    start: Vector3::new(99.5, 10.0, 20.0),
                    direction: Vector3::new(1.0, 0.0, 0.0),
                    maximum_distance: 1.0,
                    previous_cell: Some(west_cell),
                    filter: PhysicalCollisionFilter::ALL,
                },
                CollisionQueryPolicy::RequireCollisionCoverage,
                PortalTraversalPolicy::Physical,
                |_, _| false,
                |interval, placement| {
                    Ok::<_, CollisionQueryError>(
                        (placement.committed_cell() == Some(east_cell))
                            .then_some((interval.maximum_distance * 0.5, ())),
                    )
                },
            )
            .unwrap();
        assert_eq!(
            ray.value.hit.unwrap().placement.committed_cell(),
            Some(east_cell)
        );
    }

    #[test]
    fn placed_motion_rejects_overlapping_building_without_facing_outdoor_portal() {
        let anchor = Guid(0xda55_ffff);
        let source_cell = Guid(0xda55_010a);
        let mut cells = shifted_outdoor_cells(-0.02);
        // Move the second building's outdoor doorway onto a perpendicular north wall so the
        // overlap across x = 100.0 is a solid side wall rather than a facing doorway.
        cells[1].portals[0].plane = Plane {
            normal: Vector3::new(0.0, 1.0, 0.0),
            d: -20.0,
        };
        let scene = placement_scene(cells);

        let path = scene
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: Some(source_cell),
                anchor,
                start: Vector3::new(99.8, 10.0, 20.0),
                radius: 0.3,
                waypoints: &[MotionWaypoint {
                    center: Vector3::new(100.2, 10.2, 20.0),
                    end_fraction: 1.0,
                    placement: MotionWaypointPlacement::Traverse,
                }],
            })
            .unwrap();

        assert_eq!(path.final_point().placement().committed_cell(), None);
    }

    #[test]
    fn placed_motion_crosses_a_small_outdoor_gap_beyond_plane_tolerance() {
        let anchor = Guid(0xda55_ffff);
        let west_cell = Guid(0xda55_010a);
        let east_cell = Guid(0xda55_010b);
        let gap = CELL_PLANE_TOLERANCE * 2.5;
        let scene = placement_scene(shifted_outdoor_cells(gap));

        let path = scene
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: Some(west_cell),
                anchor,
                start: Vector3::new(99.8, 10.0, 20.0),
                radius: 0.3,
                waypoints: &[MotionWaypoint {
                    center: Vector3::new(100.2, 10.0, 20.0),
                    end_fraction: 1.0,
                    placement: MotionWaypointPlacement::Traverse,
                }],
            })
            .unwrap();

        assert_eq!(path.legs().len(), 3);
        assert_eq!(path.legs()[0].end().placement().committed_cell(), None);
        assert_eq!(
            path.legs()[1].end().placement().committed_cell(),
            Some(east_cell)
        );
        assert_eq!(
            path.final_point().placement().committed_cell(),
            Some(east_cell)
        );
    }

    #[test]
    fn placed_motion_repairs_an_escaped_cell_to_outdoors() {
        let source_cell = Guid(0xda55_010a);
        let scene = placement_scene(vec![CellVolume {
            visibility: holtburger_content::CellVisibility {
                visible_cell_selectors: Vec::new(),
                seen_outside: false,
            },
            cell_selector: 0x010a,
            placement: LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            planes: vec![Plane {
                normal: Vector3::new(-1.0, 0.0, 0.0),
                d: 100.0,
            }],
            portals: Vec::new(),
        }]);

        let path = scene
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: Some(source_cell),
                anchor: Guid(0xda55_ffff),
                start: Vector3::new(99.8, 10.0, 20.0),
                radius: 0.3,
                waypoints: &[MotionWaypoint {
                    center: Vector3::new(100.2, 10.0, 20.0),
                    end_fraction: 1.0,
                    placement: MotionWaypointPlacement::Traverse,
                }],
            })
            .unwrap();

        assert_eq!(path.final_point().placement().committed_cell(), None);
        assert_eq!(
            path.final_point().recovery(),
            Some(&PlacementRecovery::Recovered {
                previous_cell: source_cell,
                recovered_cell: None,
            })
        );
    }

    #[test]
    fn placed_motion_repairs_an_escaped_cell_to_one_unique_cell() {
        let source_cell = Guid(0xda55_010a);
        let target_cell = Guid(0xda55_010b);
        let scene = placement_scene(vec![
            CellVolume {
                visibility: holtburger_content::CellVisibility {
                    visible_cell_selectors: Vec::new(),
                    seen_outside: false,
                },
                cell_selector: 0x010a,
                placement: LandblockPlacement {
                    origin: Vector3::zero(),
                    orientation: Quaternion::identity(),
                },
                planes: vec![Plane {
                    normal: Vector3::new(-1.0, 0.0, 0.0),
                    d: 100.0,
                }],
                portals: Vec::new(),
            },
            CellVolume {
                visibility: holtburger_content::CellVisibility {
                    visible_cell_selectors: Vec::new(),
                    seen_outside: false,
                },
                cell_selector: 0x010b,
                placement: LandblockPlacement {
                    origin: Vector3::zero(),
                    orientation: Quaternion::identity(),
                },
                planes: vec![Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: -100.0,
                }],
                portals: Vec::new(),
            },
        ]);

        let path = scene
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: Some(source_cell),
                anchor: Guid(0xda55_ffff),
                start: Vector3::new(99.8, 10.0, 20.0),
                radius: 0.3,
                waypoints: &[MotionWaypoint {
                    center: Vector3::new(100.2, 10.0, 20.0),
                    end_fraction: 1.0,
                    placement: MotionWaypointPlacement::Traverse,
                }],
            })
            .unwrap();

        assert_eq!(
            path.final_point().placement().committed_cell(),
            Some(target_cell)
        );
        assert_eq!(
            path.final_point().recovery(),
            Some(&PlacementRecovery::Recovered {
                previous_cell: source_cell,
                recovered_cell: Some(target_cell),
            })
        );
    }

    #[test]
    fn ambiguous_placement_recovery_reports_candidates_without_iteration_order_selection() {
        let source_cell = Guid(0xda55_010a);
        let first_candidate = Guid(0xda55_010b);
        let second_candidate = Guid(0xda55_010c);
        let open_candidate = |cell_selector| CellVolume {
            visibility: holtburger_content::CellVisibility {
                visible_cell_selectors: Vec::new(),
                seen_outside: false,
            },
            cell_selector,
            placement: LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            planes: Vec::new(),
            portals: Vec::new(),
        };
        let scene = placement_scene(vec![
            CellVolume {
                visibility: holtburger_content::CellVisibility {
                    visible_cell_selectors: Vec::new(),
                    seen_outside: false,
                },
                cell_selector: 0x010a,
                placement: LandblockPlacement {
                    origin: Vector3::zero(),
                    orientation: Quaternion::identity(),
                },
                planes: vec![Plane {
                    normal: Vector3::new(-1.0, 0.0, 0.0),
                    d: 100.0,
                }],
                portals: Vec::new(),
            },
            open_candidate(0x010c),
            open_candidate(0x010b),
        ]);

        let path = scene
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: Some(source_cell),
                anchor: Guid(0xda55_ffff),
                start: Vector3::new(99.8, 10.0, 20.0),
                radius: 0.3,
                waypoints: &[MotionWaypoint {
                    center: Vector3::new(100.2, 10.0, 20.0),
                    end_fraction: 1.0,
                    placement: MotionWaypointPlacement::Traverse,
                }],
            })
            .unwrap();

        assert_eq!(path.final_point().placement().committed_cell(), None);
        assert_eq!(
            path.final_point().recovery(),
            Some(&PlacementRecovery::Ambiguous {
                previous_cell: source_cell,
                candidates: vec![first_candidate, second_candidate],
                selected_cell: None,
            })
        );
    }

    #[test]
    fn initial_portal_crossings_require_directed_travel_and_cannot_repeat() {
        let near = CELL_PLANE_TOLERANCE * 0.5;
        for positive_side in [false, true] {
            let sign = if positive_side { 1.0 } else { -1.0 };
            let crossing = |start, end, cursor| {
                directed_plane_crossing_fraction(
                    start * sign,
                    end * sign,
                    positive_side,
                    cursor,
                    CELL_PLANE_TOLERANCE,
                )
            };
            assert_eq!(crossing(0.0, 1.0, None), Some(0.0));
            assert_eq!(crossing(near, 1.0, None), Some(0.0));
            assert!(crossing(-near, 1.0, None).is_some());
            assert_eq!(crossing(0.0, -1.0, None), None);
            assert_eq!(crossing(near, near, None), None);
            assert_eq!(crossing(0.0, 1.0, Some(0.0)), None);
            assert_eq!(crossing(near, 1.0, Some(0.0)), None);
            assert_eq!(crossing(-near, 1.0, Some(0.0)), None);
        }
    }

    #[test]
    fn doorway_start_follows_connected_cells_without_recovery() {
        let portal = |normal, d, positive_side, target| CellCollisionPortal {
            plane: Plane { normal, d },
            aperture_vertices: Vec::new(),
            reciprocal_visibility_vertices: None,
            positive_side,
            target: CellCollisionPortalTarget::EnvCell(target),
            outdoor_building: None,
        };
        let cell = |cell_selector, planes, portals| CellVolume {
            visibility: holtburger_content::CellVisibility {
                visible_cell_selectors: Vec::new(),
                seen_outside: false,
            },
            cell_selector,
            placement: LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            planes,
            portals,
        };
        // A -> B crosses x=0 at the start; B -> C crosses y=-1 later. The endpoint
        // cannot be found by inspecting A's immediate neighbors alone.
        let scene = placement_scene(vec![
            cell(
                0x100,
                vec![Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: 0.0,
                }],
                vec![portal(Vector3::new(1.0, 0.0, 0.0), 0.0, false, 0x101)],
            ),
            cell(
                0x101,
                vec![
                    Plane {
                        normal: Vector3::new(-1.0, 0.0, 0.0),
                        d: 0.0,
                    },
                    Plane {
                        normal: Vector3::new(0.0, 1.0, 0.0),
                        d: 1.0,
                    },
                ],
                vec![
                    portal(Vector3::new(1.0, 0.0, 0.0), 0.0, true, 0x100),
                    portal(Vector3::new(0.0, 1.0, 0.0), 1.0, false, 0x102),
                ],
            ),
            cell(
                0x102,
                vec![Plane {
                    normal: Vector3::new(0.0, -1.0, 0.0),
                    d: -1.0,
                }],
                vec![portal(Vector3::new(0.0, 1.0, 0.0), 1.0, true, 0x101)],
            ),
        ]);
        for offset in [-4.0, -0.5, 0.0, 0.5, 4.0] {
            let path = scene
                .transit_motion_path(PlacedMotionPathRequest {
                    previous_cell: Some(Guid(0xda55_0100)),
                    anchor: Guid(0xda55_ffff),
                    start: Vector3::new(offset * CELL_PLANE_TOLERANCE, -0.5, 1.0),
                    radius: 0.1,
                    waypoints: &[MotionWaypoint {
                        center: Vector3::new(-1.0, -2.0, 1.0),
                        end_fraction: 1.0,
                        placement: MotionWaypointPlacement::Traverse,
                    }],
                })
                .unwrap();
            assert!(!path.has_recovery(), "offset={offset}: {path:?}");
            assert_eq!(
                path.final_point().placement().committed_cell(),
                Some(Guid(0xda55_0102))
            );
        }
    }

    #[test]
    fn retransiting_transformed_portal_boundary_preserves_the_crossing() {
        let source_cell = Guid(0xda55_010a);
        let target_cell = Guid(0xda55_010b);
        let scene = placement_scene(vec![
            CellVolume {
                visibility: holtburger_content::CellVisibility {
                    visible_cell_selectors: Vec::new(),
                    seen_outside: false,
                },
                cell_selector: 0x010a,
                // CE95-style decimal translations make the world-space boundary a few float ULPs
                // short when transformed back to local space on a second placement pass.
                placement: LandblockPlacement {
                    origin: Vector3::new(78.26, 40.68, 20.0),
                    orientation: Quaternion::identity(),
                },
                planes: vec![Plane {
                    normal: Vector3::new(0.0, -1.0, 0.0),
                    d: 5.6,
                }],
                portals: vec![CellCollisionPortal {
                    plane: Plane {
                        normal: Vector3::new(0.0, 1.0, 0.0),
                        d: -5.6,
                    },
                    aperture_vertices: Vec::new(),
                    reciprocal_visibility_vertices: None,
                    positive_side: true,
                    target: CellCollisionPortalTarget::EnvCell(0x010b),
                    outdoor_building: None,
                }],
            },
            CellVolume {
                visibility: holtburger_content::CellVisibility {
                    visible_cell_selectors: Vec::new(),
                    seen_outside: false,
                },
                cell_selector: 0x010b,
                placement: LandblockPlacement {
                    origin: Vector3::zero(),
                    orientation: Quaternion::identity(),
                },
                planes: vec![Plane {
                    normal: Vector3::new(0.0, 1.0, 0.0),
                    d: -46.28,
                }],
                portals: Vec::new(),
            },
        ]);
        let first = scene
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: Some(source_cell),
                anchor: Guid(0xda55_ffff),
                start: Vector3::new(78.26, 46.23, 21.25),
                radius: 0.25,
                waypoints: &[MotionWaypoint {
                    center: Vector3::new(78.26, 46.33, 21.25),
                    end_fraction: 1.0,
                    placement: MotionWaypointPlacement::Traverse,
                }],
            })
            .unwrap();
        let split_waypoints = first
            .legs()
            .iter()
            .map(|leg| MotionWaypoint {
                center: leg.end().center(),
                end_fraction: leg.end_fraction(),
                placement: MotionWaypointPlacement::Traverse,
            })
            .collect::<Vec<_>>();

        let second = scene
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: Some(source_cell),
                anchor: Guid(0xda55_ffff),
                start: first.initial().center(),
                radius: 0.3,
                waypoints: &split_waypoints,
            })
            .unwrap();
        let placements = second
            .legs()
            .iter()
            .map(|leg| leg.end().placement().committed_cell())
            .collect::<Vec<_>>();

        assert!(placements.contains(&Some(target_cell)));
        assert_eq!(
            second.final_point().placement().committed_cell(),
            Some(target_cell)
        );
    }

    #[test]
    fn committed_endpoint_rejects_a_rounded_cell_portal_graze() {
        const ROUNDED_DAT_QUARTER_TURN_COMPONENT: f32 = 707_107.0 / 1_000_000.0;
        let source_cell = Guid(0xda55_0126);
        let target_cell = Guid(0xda55_011a);
        let scene = placement_scene(vec![
            CellVolume {
                visibility: holtburger_content::CellVisibility {
                    visible_cell_selectors: Vec::new(),
                    seen_outside: false,
                },
                cell_selector: 0x0126,
                placement: LandblockPlacement {
                    origin: Vector3::new(92.0, 83.0, -43.6),
                    // DAT-authored quarter turns use rounded components. Quaternion magnitude
                    // must not tilt the transformed portal plane into tangential motion.
                    orientation: Quaternion {
                        w: ROUNDED_DAT_QUARTER_TURN_COMPONENT,
                        x: 0.0,
                        y: 0.0,
                        z: -ROUNDED_DAT_QUARTER_TURN_COMPONENT,
                    },
                },
                planes: Vec::new(),
                portals: vec![CellCollisionPortal {
                    plane: Plane {
                        normal: Vector3::new(0.0, 1.0, 0.0),
                        d: 5.0,
                    },
                    aperture_vertices: Vec::new(),
                    reciprocal_visibility_vertices: None,
                    positive_side: false,
                    target: CellCollisionPortalTarget::EnvCell(0x011a),
                    outdoor_building: None,
                }],
            },
            CellVolume {
                visibility: holtburger_content::CellVisibility {
                    visible_cell_selectors: Vec::new(),
                    seen_outside: false,
                },
                cell_selector: 0x011a,
                placement: LandblockPlacement {
                    origin: Vector3::zero(),
                    orientation: Quaternion::identity(),
                },
                planes: Vec::new(),
                portals: Vec::new(),
            },
        ]);

        let path = scene
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: Some(source_cell),
                anchor: Guid(0xda55_ffff),
                start: Vector3::new(87.000_1, 81.813_83, -43.12),
                radius: 0.48,
                waypoints: &[MotionWaypoint {
                    center: Vector3::new(87.000_1, 81.877_45, -43.12),
                    end_fraction: 1.0,
                    placement: MotionWaypointPlacement::Committed(Some(source_cell)),
                }],
            })
            .unwrap();

        assert_eq!(
            path.final_point().placement().committed_cell(),
            Some(source_cell)
        );
        assert_eq!(path.legs().len(), 1);
        assert_ne!(
            path.initial().placement().committed_cell(),
            Some(target_cell)
        );
    }

    #[test]
    fn placed_motion_path_preserves_accepted_bends_before_adding_portal_splits() {
        let scene = placement_scene(Vec::new());
        let path = scene
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: None,
                anchor: Guid(0xda55_ffff),
                start: Vector3::new(96.0, 96.0, 20.0),
                radius: 0.3,
                waypoints: &[
                    MotionWaypoint {
                        center: Vector3::new(97.0, 96.0, 20.0),
                        end_fraction: 0.25,
                        placement: MotionWaypointPlacement::Traverse,
                    },
                    MotionWaypoint {
                        center: Vector3::new(97.0, 98.0, 20.0),
                        end_fraction: 1.0,
                        placement: MotionWaypointPlacement::Traverse,
                    },
                ],
            })
            .unwrap();

        assert_eq!(path.legs().len(), 2);
        assert_eq!(path.legs()[0].end_fraction(), 0.25);
        assert_eq!(
            path.legs()[0].end().center(),
            Vector3::new(97.0, 96.0, 20.0)
        );
        assert_eq!(path.legs()[1].end_fraction(), 1.0);
    }

    #[test]
    fn placed_motion_path_uses_portal_history_when_cell_volumes_overlap() {
        let source_cell = Guid(0xda55_010a);
        let target_cell = Guid(0xda55_010b);
        let scene = placement_scene(vec![
            CellVolume {
                visibility: holtburger_content::CellVisibility {
                    visible_cell_selectors: Vec::new(),
                    seen_outside: false,
                },
                cell_selector: 0x010a,
                placement: LandblockPlacement {
                    origin: Vector3::zero(),
                    orientation: Quaternion::identity(),
                },
                // The source deliberately contains the entire path, so endpoint containment alone
                // cannot select the target cell.
                planes: Vec::new(),
                portals: vec![portal(
                    1.0,
                    -100.0,
                    CellCollisionPortalTarget::EnvCell(0x010b),
                )],
            },
            CellVolume {
                visibility: holtburger_content::CellVisibility {
                    visible_cell_selectors: Vec::new(),
                    seen_outside: false,
                },
                cell_selector: 0x010b,
                placement: LandblockPlacement {
                    origin: Vector3::zero(),
                    orientation: Quaternion::identity(),
                },
                planes: vec![Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: -100.0,
                }],
                portals: vec![portal(
                    -1.0,
                    100.0,
                    CellCollisionPortalTarget::EnvCell(0x010a),
                )],
            },
        ]);

        let path = scene
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: Some(source_cell),
                anchor: Guid(0xda55_ffff),
                start: Vector3::new(99.8, 10.0, 20.0),
                radius: 0.3,
                waypoints: &[MotionWaypoint {
                    center: Vector3::new(100.2, 10.0, 20.0),
                    end_fraction: 1.0,
                    placement: MotionWaypointPlacement::Traverse,
                }],
            })
            .unwrap();

        assert_eq!(
            path.initial().placement().committed_cell(),
            Some(source_cell)
        );
        assert_eq!(path.legs().len(), 2);
        assert_eq!(
            path.legs()[0].end().placement().committed_cell(),
            Some(target_cell)
        );
        assert_eq!(
            path.final_point().placement().committed_cell(),
            Some(target_cell),
            "overlapping source containment overrode directed portal history"
        );
    }

    fn two_cell_portal_gap_scene(gap: f32) -> CollisionScene {
        placement_scene(vec![
            CellVolume {
                visibility: holtburger_content::CellVisibility {
                    visible_cell_selectors: Vec::new(),
                    seen_outside: false,
                },
                cell_selector: 0x010a,
                placement: LandblockPlacement {
                    origin: Vector3::zero(),
                    orientation: Quaternion::identity(),
                },
                planes: vec![Plane {
                    normal: Vector3::new(-1.0, 0.0, 0.0),
                    d: 100.0,
                }],
                portals: vec![portal(
                    1.0,
                    -100.0,
                    CellCollisionPortalTarget::EnvCell(0x010b),
                )],
            },
            CellVolume {
                visibility: holtburger_content::CellVisibility {
                    visible_cell_selectors: Vec::new(),
                    seen_outside: false,
                },
                cell_selector: 0x010b,
                placement: LandblockPlacement {
                    origin: Vector3::zero(),
                    orientation: Quaternion::identity(),
                },
                planes: vec![Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: -(100.0 + gap),
                }],
                portals: vec![portal(
                    -1.0,
                    100.0 + gap,
                    CellCollisionPortalTarget::EnvCell(0x010a),
                )],
            },
        ])
    }

    #[test]
    fn placed_motion_path_crosses_submillimeter_portal_seam_without_recovery() {
        let source_cell = Guid(0xda55_010a);
        let target_cell = Guid(0xda55_010b);
        // Wider than 2 * CELL_PLANE_TOLERANCE so a fixed CELL_PLANE_TOLERANCE probe past the
        // source plane lands in the empty seam, yet within PORTAL_SEAM_TOLERANCE.
        let seam_gap = (CELL_PLANE_TOLERANCE * 3.0).min(PORTAL_SEAM_TOLERANCE * 0.5);
        assert!(seam_gap > CELL_PLANE_TOLERANCE * 2.0);
        let scene = two_cell_portal_gap_scene(seam_gap);

        // Cross obliquely so perpendicular progress per unit segment length is small.
        let first = scene
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: Some(source_cell),
                anchor: Guid(0xda55_ffff),
                start: Vector3::new(99.8, 10.0, 20.0),
                radius: 0.3,
                waypoints: &[MotionWaypoint {
                    center: Vector3::new(100.2, 12.0, 20.0),
                    end_fraction: 1.0,
                    placement: MotionWaypointPlacement::Traverse,
                }],
            })
            .unwrap();
        assert!(!first.has_recovery(), "{first:?}");
        assert_eq!(first.legs().len(), 2);
        assert_eq!(
            first.legs()[0].end().placement().committed_cell(),
            Some(target_cell)
        );
        assert_eq!(
            first.final_point().placement().committed_cell(),
            Some(target_cell)
        );

        // Next tick starting from the committed endpoint must agree on initial cell identity.
        let second = scene
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: first.final_point().placement().committed_cell(),
                anchor: Guid(0xda55_ffff),
                start: first.final_point().center(),
                radius: 0.3,
                waypoints: &[MotionWaypoint {
                    center: Vector3::new(100.6, 14.0, 20.0),
                    end_fraction: 1.0,
                    placement: MotionWaypointPlacement::Traverse,
                }],
            })
            .unwrap();
        assert!(!second.has_recovery(), "{second:?}");
        assert_eq!(
            second.initial().placement().committed_cell(),
            first.final_point().placement().committed_cell()
        );
    }

    #[test]
    fn portal_crossing_rejects_target_beyond_seam_tolerance_or_sideways_of_doorway() {
        let source_cell = Guid(0xda55_010a);
        let distant_gap = PORTAL_SEAM_TOLERANCE * 5.0;
        let scene = placement_scene(vec![
            CellVolume {
                visibility: holtburger_content::CellVisibility {
                    visible_cell_selectors: Vec::new(),
                    seen_outside: false,
                },
                cell_selector: 0x010a,
                placement: LandblockPlacement {
                    origin: Vector3::zero(),
                    orientation: Quaternion::identity(),
                },
                planes: vec![Plane {
                    normal: Vector3::new(-1.0, 0.0, 0.0),
                    d: 100.0,
                }],
                portals: vec![
                    portal(1.0, -100.0, CellCollisionPortalTarget::EnvCell(0x010b)),
                    portal(1.0, -100.0, CellCollisionPortalTarget::EnvCell(0x010c)),
                ],
            },
            // Distant along portal normal (> PORTAL_SEAM_TOLERANCE).
            CellVolume {
                visibility: holtburger_content::CellVisibility {
                    visible_cell_selectors: Vec::new(),
                    seen_outside: false,
                },
                cell_selector: 0x010b,
                placement: LandblockPlacement {
                    origin: Vector3::zero(),
                    orientation: Quaternion::identity(),
                },
                planes: vec![Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: -(100.0 + distant_gap),
                }],
                portals: Vec::new(),
            },
            // Flush in X, but starts sideways at y >= 15.0, far from the crossing at y = 10.0.
            CellVolume {
                visibility: holtburger_content::CellVisibility {
                    visible_cell_selectors: Vec::new(),
                    seen_outside: false,
                },
                cell_selector: 0x010c,
                placement: LandblockPlacement {
                    origin: Vector3::zero(),
                    orientation: Quaternion::identity(),
                },
                planes: vec![
                    Plane {
                        normal: Vector3::new(1.0, 0.0, 0.0),
                        d: -100.0,
                    },
                    Plane {
                        normal: Vector3::new(0.0, 1.0, 0.0),
                        d: -15.0,
                    },
                ],
                portals: Vec::new(),
            },
        ]);

        let owner = Guid(0xda55_ffff);
        // Crosses x = 100.0 at fraction 0.5 with y = 13.0 (2m outside 0x010c's y >= 15.0 side
        // plane), then later enters both 0x010b (beyond PORTAL_SEAM_TOLERANCE) and 0x010c.
        let transition = scene
            .next_placement_transition(
                PlacementMotionSegment {
                    anchor: owner,
                    start: Vector3::new(99.8, 10.0, 20.0),
                    end: Vector3::new(100.2, 16.0, 20.0),
                    radius: 0.3,
                    touched: &[owner],
                },
                None,
                Some(source_cell),
                PortalTraversalPolicy::Physical,
            )
            .unwrap();
        assert_eq!(transition, None);
    }

    #[test]
    fn transit_cell_preserves_interior_placement_inside_portal_seam_crack() {
        let source_cell = Guid(0xda55_010a);
        let target_cell = Guid(0xda55_010b);
        let seam_gap = (CELL_PLANE_TOLERANCE * 3.0).min(PORTAL_SEAM_TOLERANCE * 0.5);
        let scene = two_cell_portal_gap_scene(seam_gap);

        // Midpoint of the seam crack lies strictly outside CELL_PLANE_TOLERANCE for both cells.
        let seam_midpoint = Vector3::new(100.0 + seam_gap * 0.5, 10.0, 20.0);
        let path = scene
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: Some(source_cell),
                anchor: Guid(0xda55_ffff),
                start: Vector3::new(99.8, 10.0, 20.0),
                radius: 0.3,
                waypoints: &[MotionWaypoint {
                    center: seam_midpoint,
                    end_fraction: 1.0,
                    placement: MotionWaypointPlacement::Traverse,
                }],
            })
            .unwrap();
        assert!(!path.has_recovery(), "{path:?}");
        assert!(
            matches!(
                path.final_point().placement().committed_cell(),
                Some(cell) if cell == source_cell || cell == target_cell
            ),
            "point in portal seam crack should remain indoors: {path:?}"
        );
    }

    #[test]
    fn placed_motion_path_keeps_inferred_neighbor_when_previous_cell_no_longer_contains_endpoint() {
        let source_cell = Guid(0xda55_010a);
        let target_cell = Guid(0xda55_010b);
        // Gap larger than PORTAL_SEAM_TOLERANCE forces append_portal_transitions to skip the
        // crossing while still within sphere radius so portal expansion reaches target_cell.
        let wide_gap = PORTAL_SEAM_TOLERANCE * 5.0;
        let scene = two_cell_portal_gap_scene(wide_gap);

        let end = Vector3::new(100.2, 10.0, 20.0);
        let first = scene
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: Some(source_cell),
                anchor: Guid(0xda55_ffff),
                start: Vector3::new(99.8, 10.0, 20.0),
                radius: 0.3,
                waypoints: &[MotionWaypoint {
                    center: end,
                    end_fraction: 1.0,
                    placement: MotionWaypointPlacement::Traverse,
                }],
            })
            .unwrap();
        assert_eq!(
            first.final_point().placement().committed_cell(),
            Some(target_cell)
        );

        let second = scene
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: first.final_point().placement().committed_cell(),
                anchor: Guid(0xda55_ffff),
                start: end,
                radius: 0.3,
                waypoints: &[MotionWaypoint {
                    center: Vector3::new(100.4, 10.0, 20.0),
                    end_fraction: 1.0,
                    placement: MotionWaypointPlacement::Traverse,
                }],
            })
            .unwrap();
        assert_eq!(
            second.initial().placement().committed_cell(),
            first.final_point().placement().committed_cell()
        );
    }

    #[test]
    fn outdoor_placed_motion_path_keeps_one_anchor_across_a_landblock_boundary() {
        let scene = placement_scene(Vec::new());
        let path = scene
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: None,
                anchor: Guid(0xda55_ffff),
                start: Vector3::new(191.8, 96.0, 20.0),
                radius: 0.3,
                waypoints: &[MotionWaypoint {
                    center: Vector3::new(192.2, 96.0, 20.0),
                    end_fraction: 1.0,
                    placement: MotionWaypointPlacement::Traverse,
                }],
            })
            .unwrap();

        assert_eq!(path.anchor(), Guid(0xda55_ffff));
        assert_eq!(path.legs().len(), 1);
        assert_eq!(path.final_point().center().x, 192.2);
        assert_eq!(path.final_point().placement().committed_cell(), None);
    }

    #[test]
    fn placed_motion_path_crosses_an_empty_scene_as_open_space() {
        let scene = CollisionScene::new();
        let path = scene
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: None,
                anchor: Guid(0xda55_ffff),
                start: Vector3::new(96.0, 96.0, 20.0),
                radius: 0.3,
                waypoints: &[MotionWaypoint {
                    center: Vector3::new(97.0, 96.0, 20.0),
                    end_fraction: 1.0,
                    placement: MotionWaypointPlacement::Traverse,
                }],
            })
            .unwrap();

        assert_eq!(path.anchor(), Guid(0xda55_ffff));
        assert_eq!(path.legs().len(), 1);
        assert_eq!(path.final_point().center(), Vector3::new(97.0, 96.0, 20.0));
        assert_eq!(path.final_point().placement().committed_cell(), None);
    }

    #[test]
    fn scene_index_selects_exact_static_collision_domains() {
        let owner = Guid(0xda55_ffff);
        let cell = Guid(0xda55_0100);
        let sibling = Guid(0xda55_0101);
        let scene = scene(
            vec![
                collider_at(
                    0.0,
                    StaticColliderPlacement::OutdoorExplicit { source_index: 0 },
                ),
                collider_at(
                    0.0,
                    StaticColliderPlacement::BuildingShell { source_index: 0 },
                ),
                collider_at(
                    0.0,
                    StaticColliderPlacement::EnvCellShell { cell_id: cell.0 },
                ),
                collider_at(
                    0.0,
                    StaticColliderPlacement::IndoorStatic {
                        source_cell_id: cell.0,
                        source_index: 0,
                    },
                ),
                collider_at(
                    0.0,
                    StaticColliderPlacement::IndoorStatic {
                        source_cell_id: sibling.0,
                        source_index: 0,
                    },
                ),
            ],
            vec![volume(0x0100, Vec::new()), volume(0x0101, Vec::new())],
        );

        let outdoors = SpatialMembership::outdoor();
        assert_eq!(
            scene
                .static_index
                .selected_colliders(owner_cells(owner), &outdoors),
            references([0, 1])
        );

        let interior = SpatialMembership::interior(cell);
        assert_eq!(
            scene
                .static_index
                .selected_colliders(owner_cells(owner), &interior),
            references([2, 3])
        );

        let straddling = SpatialMembership::outdoor().merge_reached(interior);
        assert_eq!(
            scene
                .static_index
                .selected_colliders(owner_cells(owner), &straddling),
            references([0, 1, 2, 3])
        );
        let mut scratch = Vec::new();
        assert_eq!(
            scene
                .selected_colliders_with(owner_cells(owner), &straddling, &mut scratch)
                .map(|selected| (selected.reference, selected.center_solid))
                .collect::<Vec<_>>(),
            references([0, 1, 2, 3])
                .into_iter()
                .zip([true, false, true, true])
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn multipart_indoor_static_is_indexed_into_every_cell_reached_by_any_part() {
        let owner = Guid(0xda55_ffff);
        let source = Guid(0xda55_0100);
        let target = Guid(0xda55_0101);
        let placement = StaticColliderPlacement::IndoorStatic {
            source_cell_id: source.0,
            source_index: 7,
        };
        let scene = scene(
            vec![collider_at(-10.0, placement), collider_at(0.5, placement)],
            vec![
                volume(
                    0x0100,
                    vec![CellCollisionPortal {
                        plane: Plane {
                            normal: Vector3::new(1.0, 0.0, 0.0),
                            d: 0.0,
                        },
                        aperture_vertices: Vec::new(),
                        reciprocal_visibility_vertices: None,
                        positive_side: true,
                        target: CellCollisionPortalTarget::EnvCell(0x0101),
                        outdoor_building: None,
                    }],
                ),
                volume(0x0101, Vec::new()),
            ],
        );

        assert_eq!(
            scene
                .static_index
                .selected_colliders(owner_cells(owner), &SpatialMembership::interior(source)),
            references([0, 1])
        );
        assert_eq!(
            scene
                .static_index
                .selected_colliders(owner_cells(owner), &SpatialMembership::interior(target)),
            references([0, 1]),
            "every part follows the authored placement's union membership"
        );
    }

    #[test]
    fn outdoor_static_shadows_into_a_neighbor_owned_env_cell_and_expires_with_its_source() {
        let target_owner = Guid(0xda55_ffff);
        let source_owner = Guid(0xdb55_ffff);
        let target_cell = Guid(0xda55_0100);
        let source_collider = PlacedCollider::new(
            Arc::new(CollisionShape::Ball(CollisionBall {
                center: Vector3::zero(),
                radius: 1.0,
            })),
            LandblockPlacement {
                origin: Vector3::new(-1.0, 0.0, 0.0),
                orientation: Quaternion::identity(),
            },
            ColliderScale::uniform(1.0).unwrap(),
            StaticColliderPlacement::OutdoorGenerated { source_index: 56 },
        )
        .unwrap();
        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: source_owner.0,
                terrain: TerrainCollisionSurface::empty(),
                static_geometry: LandblockColliders::new(vec![source_collider], Vec::new()),
            })
            .unwrap();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: target_owner.0,
                terrain: TerrainCollisionSurface::empty(),
                static_geometry: LandblockColliders::new(
                    Vec::new(),
                    vec![volume(
                        0x0100,
                        vec![CellCollisionPortal {
                            plane: Plane {
                                normal: Vector3::new(1.0, 0.0, 0.0),
                                d: -192.0,
                            },
                            aperture_vertices: Vec::new(),
                            reciprocal_visibility_vertices: None,
                            positive_side: true,
                            target: CellCollisionPortalTarget::Outdoor,
                            outdoor_building: Some(OutdoorBuildingTransit {
                                building_index: 0,
                                building_origin: Vector3::new(180.0, 12.0, 0.0),
                            }),
                        }],
                    )],
                ),
            })
            .unwrap();

        assert_eq!(
            scene.static_index.selected_colliders(
                owner_cells(target_owner),
                &SpatialMembership::interior(target_cell)
            ),
            [ColliderReference {
                owner: source_owner,
                collider_index: 0,
            }]
        );
        let supports = scene
            .support_contacts(SupportRequest {
                anchor: target_owner,
                center: Vector3::new(191.0, 0.0, 2.0),
                radius: 0.5,
                maximum_drop: 1.0,
                maximum_rise: 0.0,
                placement: &SpatialMembership::interior(target_cell),
            })
            .unwrap();
        assert_eq!(supports.len(), 1);
        assert_eq!(
            supports[0].source,
            SupportSource::World(scene.owner_proof(source_owner).unwrap())
        );

        scene.remove(source_owner);
        assert!(
            scene
                .static_index
                .selected_colliders(
                    owner_cells(target_owner),
                    &SpatialMembership::interior(target_cell)
                )
                .is_empty(),
            "eviction retained a dangling cross-owner static shadow"
        );
    }

    #[test]
    fn failed_residency_batch_restores_assets_and_shadow_index_atomically() {
        let original_owner = Guid(0xda55_ffff);
        let invalid_owner = Guid(0xdb55_ffff);
        let mut scene = scene(
            vec![collider_at(
                0.0,
                StaticColliderPlacement::OutdoorExplicit { source_index: 0 },
            )],
            Vec::new(),
        );
        let error = scene
            .apply_residency_change(
                vec![LandblockCollisionAsset {
                    landblock_id: invalid_owner.0,
                    terrain: TerrainCollisionSurface::empty(),
                    static_geometry: LandblockColliders::new(
                        vec![collider_at(
                            0.0,
                            StaticColliderPlacement::IndoorStatic {
                                source_cell_id: 0xdb55_0100,
                                source_index: 0,
                            },
                        )],
                        Vec::new(),
                    ),
                }],
                &[original_owner],
            )
            .unwrap_err();
        assert!(matches!(
            error,
            CollisionSceneUpdateError::MissingSourceCell {
                owner: 0xdb55_ffff,
                cell: 0xdb55_0100,
            }
        ));
        assert!(scene.landblocks.contains_key(&original_owner));
        assert!(!scene.landblocks.contains_key(&invalid_owner));
        assert_eq!(
            scene
                .static_index
                .selected_colliders(owner_cells(original_owner), &SpatialMembership::outdoor()),
            references([0]),
            "failed rebuild replaced the previously committed shadow index"
        );
    }

    #[test]
    fn staged_residency_shares_retained_products_without_mutating_the_live_scene() {
        let retained_owner = Guid(0xda55_ffff);
        let inserted_owner = Guid(0xdb55_ffff);
        let scene = scene(Vec::new(), Vec::new());
        let retained_product = Arc::clone(&scene.landblocks[&retained_owner]);

        let staged = scene
            .staged_residency_change(
                vec![LandblockCollisionAsset {
                    landblock_id: inserted_owner.0,
                    terrain: TerrainCollisionSurface::empty(),
                    static_geometry: LandblockColliders::default(),
                }],
                &[],
            )
            .unwrap();

        assert!(!scene.landblocks.contains_key(&inserted_owner));
        assert!(staged.landblocks.contains_key(&inserted_owner));
        assert!(Arc::ptr_eq(
            &retained_product,
            &staged.landblocks[&retained_owner]
        ));
    }

    #[test]
    fn owner_proof_is_not_valid_in_an_independent_scene_lineage() {
        let owner = Guid(0xda55_ffff);
        let original = scene(Vec::new(), Vec::new());
        let independent = scene(Vec::new(), Vec::new());
        let proof = original.owner_proof(owner).unwrap();

        assert_eq!(
            independent.owner_proof(owner).unwrap().revision(),
            proof.revision(),
            "fixture should exercise equal per-lineage revision numbers"
        );
        assert!(!independent.proves(proof));
    }
}
