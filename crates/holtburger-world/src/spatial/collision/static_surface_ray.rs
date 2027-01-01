//! Finite rays against resident static collision geometry.

use holtburger_common::{Guid, Vector3};
use holtburger_content::{
    CellCollisionPortalTarget, CollisionPolygon, CollisionShape, PlacedCollisionShape,
    StaticColliderPlacement,
};
use parry3d::math::{Pose, Vector as ParryVector};
use parry3d::query::{Ray, RayCast};
use parry3d::shape::{Ball, Cylinder, Triangle};

use super::static_sphere_sweep::{landblock_entry_hit, placed_anchor_point, swept_query_cells};
use super::{
    CollisionOwnerProof, CollisionQueryError, CollisionQueryPolicy, CollisionScene,
    PhysicalCollisionExclusions, PhysicalCollisionFilter, PortalTraversalPolicy, SpatialMembership,
    SphereSweep, UncoveredCollisionQuery, anchor_to_landblock, touched_landblocks,
    validate_point_sweep, volume_reaches,
};

const DIRECTION_LENGTH_TOLERANCE: f32 = 0.000_1;

pub(super) fn parry_vector(value: Vector3) -> ParryVector {
    ParryVector::new(value.x, value.y, value.z)
}

pub(super) fn world_vector(value: ParryVector) -> Vector3 {
    Vector3::new(value.x, value.y, value.z)
}

/// One finite ray against resident static collision geometry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StaticSurfaceRayRequest {
    /// Normalized outdoor landblock frame containing the ray origin.
    pub anchor: Guid,
    /// Ray origin in `anchor`-local coordinates.
    pub start: Vector3,
    /// Finite unit direction in world axes.
    pub direction: Vector3,
    /// Non-negative maximum distance in meters.
    pub maximum_distance: f32,
    /// Previously committed EnvCell, or `None` outdoors.
    pub previous_cell: Option<Guid>,
    /// Optional collision-domain exclusions owned by the querying body.
    pub filter: PhysicalCollisionFilter,
}

/// Earliest collidable static surface reached by a finite ray.
#[derive(Debug, Clone, PartialEq)]
pub struct StaticSurfaceRayHit {
    /// Hit point in the request's anchor-local coordinates.
    pub point: Vector3,
    /// Distance from the ray origin in meters.
    pub distance: f32,
    /// Authored or primitive outward-facing unit normal.
    pub normal: Vector3,
    /// Exact spatial domains reached at the hit point.
    pub placement: SpatialMembership,
    /// Exact installed collision product that supplied the surface.
    pub proof: CollisionOwnerProof,
}

/// Portal traversal and static clipping shared by selection without changing nearest-surface API.
#[derive(Debug, Clone)]
pub(crate) struct StaticSelectionRayTrace {
    pub(crate) static_hit: Option<StaticSurfaceRayHit>,
    pub(crate) reached: SpatialMembership,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct SurfaceCandidate {
    pub(super) distance: f32,
    pub(super) normal: Vector3,
    pub(super) owner: Guid,
    /// Collider provenance used only by selection to distinguish shell caps from obstructions.
    pub(super) source_placement: Option<StaticColliderPlacement>,
}

impl CollisionScene {
    /// Returns the earliest static surface along a completely covered finite ray.
    pub fn cast_static_surface_ray(
        &self,
        request: StaticSurfaceRayRequest,
    ) -> Result<Option<StaticSurfaceRayHit>, CollisionQueryError> {
        Ok(self
            .trace_static_surface_ray_with_policy(
                request,
                CollisionQueryPolicy::RequireCollisionCoverage,
                PortalTraversalPolicy::Physical,
            )?
            .value
            .static_hit)
    }

    /// Returns the earliest installed surface under one explicit coverage policy.
    pub fn cast_static_surface_ray_with_policy(
        &self,
        request: StaticSurfaceRayRequest,
        policy: CollisionQueryPolicy,
    ) -> Result<UncoveredCollisionQuery<Option<StaticSurfaceRayHit>>, CollisionQueryError> {
        let traced = self.trace_static_surface_ray_with_policy(
            request,
            policy,
            PortalTraversalPolicy::Physical,
        )?;
        Ok(UncoveredCollisionQuery {
            value: traced.value.static_hit,
            unavailable_owner: traced.unavailable_owner,
        })
    }

    /// Traces the exact portal domains reached before the first covered static obstruction.
    pub(crate) fn trace_selection_ray(
        &self,
        request: StaticSurfaceRayRequest,
    ) -> Result<StaticSelectionRayTrace, CollisionQueryError> {
        Ok(self
            .trace_static_surface_ray_with_policy(
                request,
                CollisionQueryPolicy::RequireCollisionCoverage,
                PortalTraversalPolicy::VisibleSelection,
            )?
            .value)
    }

    fn trace_static_surface_ray_with_policy(
        &self,
        request: StaticSurfaceRayRequest,
        policy: CollisionQueryPolicy,
        portal_policy: PortalTraversalPolicy,
    ) -> Result<UncoveredCollisionQuery<StaticSelectionRayTrace>, CollisionQueryError> {
        let traced = self.traverse_surface_ray(
            request,
            policy,
            portal_policy,
            |candidate: &SurfaceCandidate, current_cell| match candidate.source_placement {
                Some(StaticColliderPlacement::EnvCellShell { cell_id }) => {
                    current_cell == Some(Guid(cell_id))
                }
                Some(StaticColliderPlacement::BuildingShell { .. }) => current_cell.is_none(),
                _ => false,
            },
            |interval, placement| {
                Ok::<_, CollisionQueryError>(
                    self.cast_static_ray_in_domain(interval, placement, portal_policy)
                        .map(|candidate| (candidate.distance, candidate)),
                )
            },
        )?;
        Ok(UncoveredCollisionQuery {
            value: StaticSelectionRayTrace {
                static_hit: traced.value.hit.map(|hit| StaticSurfaceRayHit {
                    point: hit.point,
                    distance: hit.distance,
                    normal: hit.candidate.normal,
                    placement: hit.placement,
                    proof: self
                        .owner_proof(hit.candidate.owner)
                        .expect("installed candidate retains its owner proof"),
                }),
                reached: traced.value.reached,
            },
            unavailable_owner: traced.unavailable_owner,
        })
    }

    /// Returns the indoor cell containing `point`, searching `base_cell` and its 1- and 2-hop
    /// indoor portal neighbors (supporting multi-story staircases and thin transition wafers).
    pub(super) fn indoor_cell_containing_point(
        &self,
        owner: Guid,
        base_cell: Guid,
        point: Vector3,
    ) -> Option<Guid> {
        let asset = self.landblock_asset(owner)?;
        let prefix = owner.0 & 0xffff_0000;
        let base_selector = (base_cell.0 & 0xffff) as u16;
        let base_vol = asset.static_geometry.cell_volume(base_selector)?;
        if volume_reaches(base_vol, point, 0.0) {
            return Some(base_cell);
        }
        for portal in &base_vol.portals {
            let CellCollisionPortalTarget::EnvCell(selector) = portal.target else {
                continue;
            };
            if let Some(nvol) = asset.static_geometry.cell_volume(selector)
                && volume_reaches(nvol, point, 0.0)
            {
                return Some(Guid(prefix | u32::from(selector)));
            }
        }
        for portal in &base_vol.portals {
            let CellCollisionPortalTarget::EnvCell(selector) = portal.target else {
                continue;
            };
            let Some(nvol) = asset.static_geometry.cell_volume(selector) else {
                continue;
            };
            for portal2 in &nvol.portals {
                let CellCollisionPortalTarget::EnvCell(selector2) = portal2.target else {
                    continue;
                };
                if selector2 == base_selector {
                    continue;
                }
                if let Some(nvol2) = asset.static_geometry.cell_volume(selector2)
                    && volume_reaches(nvol2, point, 0.0)
                {
                    return Some(Guid(prefix | u32::from(selector2)));
                }
            }
        }
        None
    }

    /// Resolves the spatial membership (`Interior` or `Outdoor`) for an elevated body probe
    /// (`waist`, `chest`, or `head`) above an indoor `foot_point` in `base_cell`.
    ///
    /// Fast-paths indoor containment (`base_cell` plus 1–2 portal hops) with zero raycasts. When
    /// `probe_point` rises outside those indoor volumes in an outdoor-capable landblock (for
    /// example, climbing a watchtower stairwell through a thin horizontal rooftop hatch), traces a
    /// physical upward ray from `foot_point` to `probe_point` and returns
    /// `Some(SpatialMembership::outdoor())` only if the ray exits cleanly through an unobstructed
    /// `Outdoor` portal without hitting a ceiling or roof overhang.
    pub(super) fn resolve_indoor_body_probe_membership(
        &self,
        owner: Guid,
        base_cell: Guid,
        foot_point: Vector3,
        probe_point: Vector3,
    ) -> Option<SpatialMembership> {
        if let Some(cell) = self.indoor_cell_containing_point(owner, base_cell, probe_point) {
            return Some(SpatialMembership::interior(cell));
        }
        let asset = self.landblock_asset(owner)?;
        if asset.terrain.cells.is_empty() {
            return None;
        }
        let delta = probe_point - foot_point;
        let distance = delta.length();
        if !distance.is_finite() || distance <= 1e-4 {
            return None;
        }
        let traced = self
            .trace_static_surface_ray_with_policy(
                StaticSurfaceRayRequest {
                    anchor: owner,
                    start: foot_point,
                    direction: delta * (1.0 / distance),
                    maximum_distance: distance,
                    previous_cell: Some(base_cell),
                    filter: PhysicalCollisionFilter::ALL,
                },
                CollisionQueryPolicy::AllowUncoveredQuery,
                PortalTraversalPolicy::Physical,
            )
            .ok()?;
        (traced.value.static_hit.is_none() && traced.value.reached.reaches_outdoors)
            .then(SpatialMembership::outdoor)
    }

    /// Narrow phase for one ray restricted to a single traversed domain.
    pub(super) fn cast_static_ray_in_domain(
        &self,
        request: StaticSurfaceRayRequest,
        swept_placement: &SpatialMembership,
        portal_policy: PortalTraversalPolicy,
    ) -> Option<SurfaceCandidate> {
        let end = request.start + request.direction * request.maximum_distance;
        let full_sweep = ray_sweep(request, end);
        let full_touched = touched_landblocks(full_sweep);
        let ray = Ray::new(parry_vector(request.start), parry_vector(request.direction));
        let mut earliest = None;

        if swept_placement.reaches_outdoors() {
            for owner in &full_touched {
                let Some(asset) = self.landblock_asset(*owner) else {
                    continue;
                };
                for cell in &asset.terrain.cells {
                    for triangle in &cell.immersed_triangles {
                        let vertices = triangle.vertices.map(|vertex| {
                            super::point_between_landblocks(vertex, owner.0, request.anchor.0)
                        });
                        update_triangle_hit(
                            &ray,
                            request.maximum_distance,
                            vertices,
                            triangle.normal,
                            *owner,
                            &mut earliest,
                        );
                    }
                }
            }
        }

        let mut collider_scratch = Vec::new();
        for selected in self.selected_colliders_with(
            swept_query_cells(full_sweep),
            swept_placement,
            &mut collider_scratch,
        ) {
            let collider = selected.collider;
            if let Some(mut candidate) = cast_placed_collision_shape(
                &ray,
                request.maximum_distance,
                collider,
                selected.reference.owner,
                request.anchor,
            ) {
                candidate.source_placement = Some(collider.source_placement);
                update_domain_hit(&mut earliest, candidate, portal_policy);
            }
        }

        if swept_placement.reaches_outdoors()
            && !request
                .filter
                .excludes(PhysicalCollisionExclusions::ENTIRELY_WATER_BARRIER)
        {
            for owner in &full_touched {
                let Some(asset) = self.landblock_asset(*owner) else {
                    continue;
                };
                if !asset.terrain.entirely_water {
                    continue;
                }
                let local_start = anchor_to_landblock(request.start, request.anchor, *owner);
                if let Some(hit) =
                    landblock_entry_hit(local_start, request.direction * request.maximum_distance)
                {
                    update_domain_hit(
                        &mut earliest,
                        SurfaceCandidate {
                            distance: hit.time_of_impact * request.maximum_distance,
                            normal: hit.normal,
                            owner: *owner,
                            source_placement: None,
                        },
                        portal_policy,
                    );
                }
            }
        }

        earliest
    }
}

pub(super) fn validate_ray(request: StaticSurfaceRayRequest) -> Result<(), CollisionQueryError> {
    if !request.direction.x.is_finite()
        || !request.direction.y.is_finite()
        || !request.direction.z.is_finite()
    {
        return Err(CollisionQueryError::NonFiniteDirection);
    }
    if (request.direction.length_squared() - 1.0).abs() > DIRECTION_LENGTH_TOLERANCE {
        return Err(CollisionQueryError::UnnormalizedDirection);
    }
    if !request.maximum_distance.is_finite() || request.maximum_distance < 0.0 {
        return Err(CollisionQueryError::InvalidDistance);
    }
    let end = request.start + request.direction * request.maximum_distance;
    validate_point_sweep(ray_sweep(request, end))
}

pub(super) fn ray_sweep(request: StaticSurfaceRayRequest, end: Vector3) -> SphereSweep {
    SphereSweep {
        anchor: request.anchor,
        start: request.start,
        end,
        radius: 0.0,
    }
}

fn cast_polygon(
    ray: &Ray,
    maximum_distance: f32,
    collider: &PlacedCollisionShape,
    owner: Guid,
    anchor: Guid,
    polygon: &CollisionPolygon,
    earliest: &mut Option<SurfaceCandidate>,
) {
    if polygon.vertices.len() < 3 {
        return;
    }
    let normal = collider.normal_to_landblock_space(polygon.normal);
    if world_vector(ray.dir).dot(&normal) >= 0.0 {
        return;
    }
    let first = placed_anchor_point(collider, polygon.vertices[0], owner, anchor);
    for edge in polygon.vertices[1..].windows(2) {
        update_triangle_hit(
            ray,
            maximum_distance,
            [
                first,
                placed_anchor_point(collider, edge[0], owner, anchor),
                placed_anchor_point(collider, edge[1], owner, anchor),
            ],
            normal,
            owner,
            earliest,
        );
    }
}

/// Casts one already-placed authored or primitive shape in the caller's anchor frame.
pub(super) fn cast_placed_collision_shape(
    ray: &Ray,
    maximum_distance: f32,
    collider: &PlacedCollisionShape,
    owner: Guid,
    anchor: Guid,
) -> Option<SurfaceCandidate> {
    let mut earliest = None;
    match &*collider.shape {
        CollisionShape::Bsp(solid) => {
            let mut polygon_ids = solid.polygons.keys().copied().collect::<Vec<_>>();
            polygon_ids.sort_unstable();
            for polygon_id in polygon_ids {
                cast_polygon(
                    ray,
                    maximum_distance,
                    collider,
                    owner,
                    anchor,
                    &solid.polygons[&polygon_id],
                    &mut earliest,
                );
            }
        }
        CollisionShape::Ball(ball) => {
            let scale = collider
                .scale
                .as_uniform()
                .expect("placed collision balls have validated uniform scale");
            let center = collider.point_to_landblock_space(ball.center);
            let center = super::point_between_landblocks(center, owner.0, anchor.0);
            update_shape_hit(
                ray,
                maximum_distance,
                &Ball::new(ball.radius * scale),
                Pose::from_translation(parry_vector(center)),
                owner,
                &mut earliest,
            );
        }
        CollisionShape::Cylinder(cylinder) => {
            let scale = collider
                .scale
                .as_uniform()
                .expect("placed collision cylinders have validated uniform scale");
            let height = cylinder.height * scale;
            let low = collider.point_to_landblock_space(cylinder.low_point);
            let center = super::point_between_landblocks(
                low + Vector3::new(0.0, 0.0, height * 0.5),
                owner.0,
                anchor.0,
            );
            let pose = Pose::from_parts(
                parry_vector(center),
                parry3d::math::Rotation::from_rotation_x(std::f32::consts::FRAC_PI_2),
            );
            update_shape_hit(
                ray,
                maximum_distance,
                &Cylinder::new(height * 0.5, cylinder.radius * scale),
                pose,
                owner,
                &mut earliest,
            );
        }
    }
    earliest
}

fn update_triangle_hit(
    ray: &Ray,
    maximum_distance: f32,
    vertices: [Vector3; 3],
    normal: Vector3,
    owner: Guid,
    earliest: &mut Option<SurfaceCandidate>,
) {
    if world_vector(ray.dir).dot(&normal) >= 0.0 {
        return;
    }
    let triangle = Triangle::new(
        parry_vector(vertices[0]),
        parry_vector(vertices[1]),
        parry_vector(vertices[2]),
    );
    if let Some(hit) =
        triangle.cast_ray_and_get_normal(&Pose::IDENTITY, ray, maximum_distance, false)
    {
        update_earliest(
            earliest,
            SurfaceCandidate {
                distance: hit.time_of_impact,
                normal,
                owner,
                source_placement: None,
            },
        );
    }
}

fn update_shape_hit(
    ray: &Ray,
    maximum_distance: f32,
    shape: &dyn parry3d::shape::Shape,
    pose: Pose,
    owner: Guid,
    earliest: &mut Option<SurfaceCandidate>,
) {
    if let Some(hit) = shape.cast_ray_and_get_normal(&pose, ray, maximum_distance, false) {
        update_earliest(
            earliest,
            SurfaceCandidate {
                distance: hit.time_of_impact,
                normal: world_vector(hit.normal),
                owner,
                source_placement: None,
            },
        );
    }
}

fn update_earliest(earliest: &mut Option<SurfaceCandidate>, candidate: SurfaceCandidate) {
    if earliest.is_none_or(|current| {
        candidate.distance < current.distance
            || (candidate.distance == current.distance && candidate.owner < current.owner)
    }) {
        *earliest = Some(candidate);
    }
}

/// Selection prioritizes a real obstruction over a coincident cap; physical hit ordering is stable.
fn update_domain_hit(
    earliest: &mut Option<SurfaceCandidate>,
    candidate: SurfaceCandidate,
    portal_policy: PortalTraversalPolicy,
) {
    if portal_policy == PortalTraversalPolicy::VisibleSelection
        && let Some(current) = *earliest
        && candidate.distance == current.distance
    {
        let candidate_is_shell = is_portal_shell(&candidate.source_placement);
        let current_is_shell = is_portal_shell(&current.source_placement);
        if candidate_is_shell != current_is_shell {
            // A coincident door or other object must still block selection through a portal cap.
            if !candidate_is_shell {
                *earliest = Some(candidate);
            }
            return;
        }
    }
    update_earliest(earliest, candidate);
}

fn is_portal_shell(source: &Option<StaticColliderPlacement>) -> bool {
    matches!(
        source,
        Some(
            StaticColliderPlacement::EnvCellShell { .. }
                | StaticColliderPlacement::BuildingShell { .. }
        )
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use holtburger_common::{Plane, Quaternion};
    use holtburger_content::{
        BspSolid, CellCollisionPortal, CellCollisionPortalTarget, CellVolume, ColliderScale,
        CollisionBall, CollisionBox, CollisionCylinder, CollisionPolygon, LandblockColliders,
        LandblockCollisionAsset, LandblockPlacement, PlacedCollider, StaticColliderPlacement,
        TerrainCollisionSurface,
    };
    use holtburger_dat::physics::{BspLeaf, BspNode};

    use super::*;

    const OWNER: Guid = Guid(0xda55_ffff);

    fn request(
        start: Vector3,
        direction: Vector3,
        maximum_distance: f32,
    ) -> StaticSurfaceRayRequest {
        StaticSurfaceRayRequest {
            anchor: OWNER,
            start,
            direction,
            maximum_distance,
            previous_cell: None,
            filter: PhysicalCollisionFilter::ALL,
        }
    }

    fn asset(
        owner: Guid,
        terrain: TerrainCollisionSurface,
        colliders: Vec<PlacedCollider>,
        cell_volumes: Vec<CellVolume>,
    ) -> LandblockCollisionAsset {
        LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain,
            static_geometry: LandblockColliders::new(colliders, cell_volumes),
        }
    }

    fn ball_collider(
        origin: Vector3,
        radius: f32,
        source_placement: StaticColliderPlacement,
    ) -> PlacedCollider {
        PlacedCollider::new(
            Arc::new(CollisionShape::Ball(CollisionBall {
                center: Vector3::zero(),
                radius,
            })),
            LandblockPlacement {
                origin,
                orientation: Quaternion::identity(),
            },
            ColliderScale::uniform(1.0).unwrap(),
            source_placement,
        )
        .unwrap()
    }

    fn outdoor_ball(origin: Vector3, radius: f32, source_index: usize) -> PlacedCollider {
        ball_collider(
            origin,
            radius,
            StaticColliderPlacement::OutdoorExplicit { source_index },
        )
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

    #[test]
    fn ray_selects_the_nearest_installed_surface_and_retains_its_proof() {
        let mut scene = CollisionScene::new();
        scene
            .insert(asset(
                OWNER,
                TerrainCollisionSurface::empty(),
                vec![
                    outdoor_ball(Vector3::new(8.0, 10.0, 10.0), 1.0, 0),
                    outdoor_ball(Vector3::new(4.0, 10.0, 10.0), 1.0, 1),
                ],
                Vec::new(),
            ))
            .unwrap();

        let hit = scene
            .cast_static_surface_ray(request(
                Vector3::new(0.0, 10.0, 10.0),
                Vector3::new(1.0, 0.0, 0.0),
                10.0,
            ))
            .unwrap()
            .unwrap();

        assert!((hit.distance - 3.0).abs() < 0.000_1, "{hit:?}");
        assert_eq!(hit.point, Vector3::new(3.0, 10.0, 10.0));
        assert_eq!(hit.normal, Vector3::new(-1.0, 0.0, 0.0));
        assert!(scene.proves(hit.proof));
    }

    #[test]
    fn ray_hits_each_authored_static_shape_family() {
        let primitive_placement = StaticColliderPlacement::OutdoorExplicit { source_index: 0 };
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
                primitive_placement,
            )
            .unwrap();
            let mut scene = CollisionScene::new();
            scene
                .insert(asset(
                    OWNER,
                    TerrainCollisionSurface::empty(),
                    vec![collider],
                    Vec::new(),
                ))
                .unwrap();

            let hit = scene
                .cast_static_surface_ray(request(
                    Vector3::new(0.0, 10.0, 10.0),
                    Vector3::new(1.0, 0.0, 0.0),
                    10.0,
                ))
                .unwrap()
                .unwrap();
            assert!((hit.distance - 4.0).abs() < 0.000_1, "{hit:?}");
            assert!(
                hit.normal.distance(&Vector3::new(-1.0, 0.0, 0.0)) < 0.000_1,
                "{hit:?}"
            );
        }

        let vertices = vec![
            Vector3::new(5.0, 8.0, 8.0),
            Vector3::new(5.0, 8.0, 12.0),
            Vector3::new(5.0, 12.0, 12.0),
            Vector3::new(5.0, 12.0, 8.0),
        ];
        let bounds = holtburger_common::Sphere {
            center: Vector3::new(5.0, 10.0, 10.0),
            radius: 3.0,
        };
        let bsp = PlacedCollider::new(
            Arc::new(CollisionShape::Bsp(BspSolid {
                bsp: BspNode::Leaf(BspLeaf {
                    index: 0,
                    solid: 0,
                    sphere: Some(bounds),
                    poly_ids: vec![1],
                }),
                bounds,
                box_bounds: CollisionBox::from_points(vertices.iter().copied()).unwrap(),
                polygons: std::collections::HashMap::from([(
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
        scene
            .insert(asset(
                OWNER,
                TerrainCollisionSurface::empty(),
                vec![bsp],
                Vec::new(),
            ))
            .unwrap();
        let hit = scene
            .cast_static_surface_ray(request(
                Vector3::new(0.0, 10.0, 10.0),
                Vector3::new(1.0, 0.0, 0.0),
                10.0,
            ))
            .unwrap()
            .unwrap();
        assert!((hit.distance - 5.0).abs() < 0.000_1, "{hit:?}");
        assert_eq!(hit.normal, Vector3::new(-1.0, 0.0, 0.0));
    }

    #[test]
    fn ray_hits_terrain_and_preserves_a_non_walkable_surface_normal() {
        let terrain =
            TerrainCollisionSurface::from_terrain(&holtburger_content::LandblockTerrain {
                grid_size: 9,
                tile_size: 24.0,
                height_indices: vec![0; 81],
                heights: vec![0.0; 81],
                terrain_samples: vec![0; 81],
                cell_diagonals: holtburger_content::TerrainCellDiagonals::for_landblock(OWNER.0),
            })
            .unwrap();
        let mut scene = CollisionScene::new();
        scene
            .insert(asset(OWNER, terrain, Vec::new(), Vec::new()))
            .unwrap();

        let hit = scene
            .cast_static_surface_ray(request(
                Vector3::new(96.0, 96.0, 5.0),
                Vector3::new(0.0, 0.0, -1.0),
                10.0,
            ))
            .unwrap()
            .unwrap();

        assert!((hit.distance - 5.0).abs() < 0.000_1, "{hit:?}");
        assert_eq!(hit.normal, Vector3::new(0.0, 0.0, 1.0));

        let mut vertical_scene = CollisionScene::new();
        vertical_scene
            .insert(asset(
                OWNER,
                TerrainCollisionSurface::empty(),
                vec![outdoor_ball(Vector3::new(5.0, 10.0, 10.0), 1.0, 0)],
                Vec::new(),
            ))
            .unwrap();
        let vertical = vertical_scene
            .cast_static_surface_ray(request(
                Vector3::new(0.0, 10.0, 10.0),
                Vector3::new(1.0, 0.0, 0.0),
                10.0,
            ))
            .unwrap()
            .unwrap();
        assert_eq!(vertical.normal.z, 0.0, "{vertical:?}");
    }

    #[test]
    fn early_hit_does_not_require_unloaded_coverage_behind_it() {
        let mut scene = CollisionScene::new();
        scene
            .insert(asset(
                OWNER,
                TerrainCollisionSurface::empty(),
                vec![outdoor_ball(Vector3::new(188.0, 96.0, 10.0), 1.0, 0)],
                Vec::new(),
            ))
            .unwrap();

        let hit = scene
            .cast_static_surface_ray(request(
                Vector3::new(180.0, 96.0, 10.0),
                Vector3::new(1.0, 0.0, 0.0),
                30.0,
            ))
            .unwrap()
            .unwrap();

        assert!((hit.distance - 7.0).abs() < 0.000_1, "{hit:?}");
    }

    #[test]
    fn clear_ray_reports_missing_coverage_under_the_selected_policy() {
        let scene = CollisionScene::new();
        let ray = request(
            Vector3::new(20.0, 20.0, 10.0),
            Vector3::new(1.0, 0.0, 0.0),
            10.0,
        );

        assert_eq!(
            scene.cast_static_surface_ray(ray),
            Err(CollisionQueryError::UnavailableOwner { owner: OWNER.0 })
        );
        assert_eq!(
            scene
                .cast_static_surface_ray_with_policy(
                    ray,
                    CollisionQueryPolicy::AllowUncoveredQuery,
                )
                .unwrap(),
            UncoveredCollisionQuery {
                value: None,
                unavailable_owner: Some(OWNER),
            }
        );
    }

    #[test]
    fn ray_crosses_landblock_frames_before_hitting_neighbor_geometry() {
        let east = Guid(0xdb55_ffff);
        let mut scene = CollisionScene::new();
        scene
            .insert(asset(
                OWNER,
                TerrainCollisionSurface::empty(),
                Vec::new(),
                Vec::new(),
            ))
            .unwrap();
        scene
            .insert(asset(
                east,
                TerrainCollisionSurface::empty(),
                vec![outdoor_ball(Vector3::new(2.0, 96.0, 10.0), 1.0, 0)],
                Vec::new(),
            ))
            .unwrap();

        let hit = scene
            .cast_static_surface_ray(request(
                Vector3::new(190.0, 96.0, 10.0),
                Vector3::new(1.0, 0.0, 0.0),
                10.0,
            ))
            .unwrap()
            .unwrap();

        assert!((hit.distance - 3.0).abs() < 0.000_1, "{hit:?}");
        assert_eq!(hit.proof.owner(), east);
    }

    #[test]
    fn ray_observes_water_barrier_exclusions() {
        let east = Guid(0xdb55_ffff);
        let mut scene = CollisionScene::new();
        scene
            .insert(asset(
                OWNER,
                TerrainCollisionSurface::empty(),
                Vec::new(),
                Vec::new(),
            ))
            .unwrap();
        scene
            .insert(asset(
                east,
                TerrainCollisionSurface {
                    entirely_water: true,
                    ..TerrainCollisionSurface::empty()
                },
                Vec::new(),
                Vec::new(),
            ))
            .unwrap();
        let ray = request(
            Vector3::new(190.0, 96.0, 10.0),
            Vector3::new(1.0, 0.0, 0.0),
            4.0,
        );

        let hit = scene.cast_static_surface_ray(ray).unwrap().unwrap();
        assert!((hit.distance - 2.0).abs() < f32::EPSILON, "{hit:?}");
        assert_eq!(hit.normal, Vector3::new(-1.0, 0.0, 0.0));

        let excluded = StaticSurfaceRayRequest {
            filter: PhysicalCollisionFilter::excluding(
                PhysicalCollisionExclusions::ENTIRELY_WATER_BARRIER,
            ),
            ..ray
        };
        assert_eq!(scene.cast_static_surface_ray(excluded).unwrap(), None);
    }

    #[test]
    fn ray_traverses_only_authored_env_cell_portals() {
        let source = Guid(0xda55_010a);
        let target = Guid(0xda55_010b);
        let target_collider = || {
            ball_collider(
                Vector3::new(13.0, 10.0, 10.0),
                1.0,
                StaticColliderPlacement::IndoorStatic {
                    source_cell_id: target.0,
                    source_index: 0,
                },
            )
        };
        let target_volume = volume(0x010b, Vec::new());
        let mut open_scene = CollisionScene::new();
        open_scene
            .insert(asset(
                OWNER,
                TerrainCollisionSurface::empty(),
                vec![target_collider()],
                vec![
                    volume(
                        0x010a,
                        vec![CellCollisionPortal {
                            plane: Plane {
                                normal: Vector3::new(1.0, 0.0, 0.0),
                                d: -10.0,
                            },
                            aperture_vertices: Vec::new(),
                            reciprocal_visibility_vertices: None,
                            positive_side: true,
                            target: CellCollisionPortalTarget::EnvCell(0x010b),
                            outdoor_building: None,
                        }],
                    ),
                    target_volume.clone(),
                ],
            ))
            .unwrap();
        let indoor_ray = StaticSurfaceRayRequest {
            previous_cell: Some(source),
            ..request(
                Vector3::new(5.0, 10.0, 10.0),
                Vector3::new(1.0, 0.0, 0.0),
                10.0,
            )
        };

        let hit = open_scene
            .cast_static_surface_ray(indoor_ray)
            .unwrap()
            .unwrap();
        assert!((hit.distance - 7.0).abs() < 0.000_1, "{hit:?}");
        assert_eq!(hit.placement.committed_cell(), Some(target));

        let mut sealed_scene = CollisionScene::new();
        sealed_scene
            .insert(asset(
                OWNER,
                TerrainCollisionSurface::empty(),
                vec![target_collider()],
                vec![volume(0x010a, Vec::new()), target_volume],
            ))
            .unwrap();
        assert_eq!(
            sealed_scene.cast_static_surface_ray(indoor_ray).unwrap(),
            None
        );
    }

    #[test]
    fn selection_crosses_only_the_effective_portal_aperture() {
        let source = Guid(0xda55_010a);
        let target = Guid(0xda55_010b);
        let vertices = vec![
            Vector3::new(10.0, 8.0, 8.0),
            Vector3::new(10.0, 8.0, 12.0),
            Vector3::new(10.0, 12.0, 12.0),
            Vector3::new(10.0, 12.0, 8.0),
        ];
        let bounds = holtburger_common::Sphere {
            center: Vector3::new(10.0, 10.0, 10.0),
            radius: 3.0,
        };
        let cap = PlacedCollider::new(
            Arc::new(CollisionShape::Bsp(BspSolid {
                bsp: BspNode::Leaf(BspLeaf {
                    index: 0,
                    solid: 0,
                    sphere: Some(bounds),
                    poly_ids: vec![1],
                }),
                bounds,
                box_bounds: CollisionBox::from_points(vertices.iter().copied()).unwrap(),
                polygons: std::collections::HashMap::from([(
                    1,
                    CollisionPolygon {
                        vertices,
                        normal: Vector3::new(-1.0, 0.0, 0.0),
                        d: 10.0,
                    },
                )]),
            })),
            LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            ColliderScale::uniform(1.0).unwrap(),
            StaticColliderPlacement::EnvCellShell { cell_id: source.0 },
        )
        .unwrap();
        let aperture_vertices = vec![
            Vector3::new(10.0, 9.0, 9.0),
            Vector3::new(10.0, 9.0, 11.0),
            Vector3::new(10.0, 11.0, 11.0),
            Vector3::new(10.0, 11.0, 9.0),
        ];
        let mut target_volume = volume(0x010b, Vec::new());
        target_volume.planes.push(Plane {
            normal: Vector3::new(1.0, 0.0, 0.0),
            d: -10.0,
        });
        let collision_asset = asset(
            OWNER,
            TerrainCollisionSurface::empty(),
            vec![cap],
            vec![
                volume(
                    0x010a,
                    vec![CellCollisionPortal {
                        plane: Plane {
                            normal: Vector3::new(1.0, 0.0, 0.0),
                            d: -10.0,
                        },
                        aperture_vertices,
                        reciprocal_visibility_vertices: None,
                        positive_side: true,
                        target: CellCollisionPortalTarget::EnvCell(0x010b),
                        outdoor_building: None,
                    }],
                ),
                target_volume,
            ],
        );
        let mut scene = CollisionScene::new();
        scene.insert(collision_asset.clone()).unwrap();

        for (y, reaches_target) in [(10.0, true), (11.5, false)] {
            let ray = StaticSurfaceRayRequest {
                previous_cell: Some(source),
                ..request(
                    Vector3::new(5.0, y, 10.0),
                    Vector3::new(1.0, 0.0, 0.0),
                    10.0,
                )
            };
            let physical_hit = scene.cast_static_surface_ray(ray).unwrap().unwrap();
            assert!((physical_hit.distance - 5.0).abs() < 0.000_1);
            let selection = scene.trace_selection_ray(ray).unwrap();
            assert_eq!(
                selection.reached.reached_env_cells().contains(&target),
                reaches_target,
            );
            assert_eq!(selection.static_hit.is_none(), reaches_target);
        }

        let mut narrowed_volumes = collision_asset.static_geometry.cell_volumes().to_vec();
        narrowed_volumes[0].portals[0].reciprocal_visibility_vertices = Some(vec![
            Vector3::new(10.0, 9.0, 9.0),
            Vector3::new(10.0, 9.0, 11.0),
            Vector3::new(10.0, 10.0, 11.0),
            Vector3::new(10.0, 10.0, 9.0),
        ]);
        let mut open_scene = CollisionScene::new();
        open_scene
            .insert(asset(
                OWNER,
                TerrainCollisionSurface::empty(),
                Vec::new(),
                narrowed_volumes.clone(),
            ))
            .unwrap();
        let mut narrowed_scene = CollisionScene::new();
        narrowed_scene
            .insert(asset(
                OWNER,
                TerrainCollisionSurface::empty(),
                collision_asset.static_geometry.colliders.clone(),
                narrowed_volumes,
            ))
            .unwrap();
        for (y, reaches_target) in [(9.5, true), (10.5, false)] {
            let ray = StaticSurfaceRayRequest {
                previous_cell: Some(source),
                ..request(
                    Vector3::new(5.0, y, 10.0),
                    Vector3::new(1.0, 0.0, 0.0),
                    10.0,
                )
            };
            let selection = narrowed_scene.trace_selection_ray(ray).unwrap();
            assert_eq!(
                selection.reached.reached_env_cells().contains(&target),
                reaches_target,
            );
            let open_selection = open_scene.trace_selection_ray(ray).unwrap();
            assert_eq!(
                open_selection.reached.reached_env_cells().contains(&target),
                reaches_target,
            );
        }

        let mut obstructed_asset = collision_asset;
        obstructed_asset
            .static_geometry
            .colliders
            .push(ball_collider(
                Vector3::new(11.0, 10.0, 10.0),
                1.0,
                StaticColliderPlacement::IndoorStatic {
                    source_cell_id: source.0,
                    source_index: 0,
                },
            ));
        let mut obstructed_scene = CollisionScene::new();
        obstructed_scene.insert(obstructed_asset).unwrap();
        let ray = StaticSurfaceRayRequest {
            previous_cell: Some(source),
            ..request(
                Vector3::new(5.0, 10.0, 10.0),
                Vector3::new(1.0, 0.0, 0.0),
                10.0,
            )
        };
        let physical = obstructed_scene
            .cast_static_ray_in_domain(
                ray,
                &SpatialMembership::interior(source),
                PortalTraversalPolicy::Physical,
            )
            .unwrap();
        assert_eq!(
            physical.source_placement,
            Some(StaticColliderPlacement::EnvCellShell { cell_id: source.0 }),
        );
        let selection = obstructed_scene.trace_selection_ray(ray).unwrap();
        assert!(!selection.reached.reached_env_cells().contains(&target));
        assert!((selection.static_hit.unwrap().distance - 5.0).abs() < 0.000_1);
    }

    #[test]
    fn distant_endpoint_cannot_admit_outdoor_geometry_before_an_indoor_hit() {
        let cell = Guid(0xda55_0100);
        let mut room = volume(0x0100, Vec::new());
        room.planes.push(Plane {
            normal: Vector3::new(0.0, 0.0, 1.0),
            d: 0.0,
        });
        let floor = ball_collider(
            Vector3::new(10.0, 10.0, -1.0),
            1.0,
            StaticColliderPlacement::EnvCellShell { cell_id: cell.0 },
        );
        let mut scene = CollisionScene::new();
        scene
            .insert(asset(
                OWNER,
                TerrainCollisionSurface::empty(),
                vec![floor, outdoor_ball(Vector3::new(10.0, 10.0, 2.0), 0.5, 0)],
                vec![room],
            ))
            .unwrap();
        let ray = StaticSurfaceRayRequest {
            previous_cell: Some(cell),
            ..request(
                Vector3::new(10.0, 10.0, 4.0),
                Vector3::new(0.0, 0.0, -1.0),
                20.0,
            )
        };
        let hit = scene.cast_static_surface_ray(ray).unwrap().unwrap();
        assert_eq!(hit.point, Vector3::new(10.0, 10.0, 0.0));
        assert_eq!(hit.placement.committed_cell(), Some(cell));
    }

    #[test]
    fn real_exit_admits_only_the_outdoor_suffix_and_entry_admits_the_indoor_suffix() {
        let cell = Guid(0xda55_0100);
        let mut room = volume(
            0x0100,
            vec![CellCollisionPortal {
                plane: Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: -10.0,
                },
                aperture_vertices: Vec::new(),
                reciprocal_visibility_vertices: None,
                positive_side: true,
                target: CellCollisionPortalTarget::Outdoor,
                outdoor_building: Some(holtburger_content::OutdoorBuildingTransit {
                    building_index: 0,
                    building_origin: Vector3::new(10.0, 10.0, 0.0),
                }),
            }],
        );
        room.planes.push(Plane {
            normal: Vector3::new(-1.0, 0.0, 0.0),
            d: 10.0,
        });
        let mut scene = CollisionScene::new();
        scene
            .insert(asset(
                OWNER,
                TerrainCollisionSurface::empty(),
                vec![
                    outdoor_ball(Vector3::new(7.0, 10.0, 10.0), 1.0, 0),
                    outdoor_ball(Vector3::new(15.0, 10.0, 10.0), 1.0, 1),
                    ball_collider(
                        Vector3::new(6.0, 10.0, 10.0),
                        0.5,
                        StaticColliderPlacement::IndoorStatic {
                            source_cell_id: cell.0,
                            source_index: 0,
                        },
                    ),
                ],
                vec![room],
            ))
            .unwrap();
        let exit = StaticSurfaceRayRequest {
            previous_cell: Some(cell),
            ..request(
                Vector3::new(8.0, 10.0, 10.0),
                Vector3::new(1.0, 0.0, 0.0),
                20.0,
            )
        };
        let hit = scene.cast_static_surface_ray(exit).unwrap().unwrap();
        assert_eq!(hit.point.x, 14.0);
        assert!(hit.placement.reaches_outdoors());
        let on_exit = StaticSurfaceRayRequest {
            start: Vector3::new(10.0, 10.0, 10.0),
            ..exit
        };
        assert_eq!(
            scene
                .cast_static_surface_ray(on_exit)
                .unwrap()
                .unwrap()
                .point
                .x,
            14.0
        );
        let on_entry = StaticSurfaceRayRequest {
            previous_cell: None,
            direction: Vector3::new(-1.0, 0.0, 0.0),
            ..on_exit
        };
        assert_eq!(
            scene
                .cast_static_surface_ray(on_entry)
                .unwrap()
                .unwrap()
                .point
                .x,
            6.5
        );
        let entry = request(
            Vector3::new(12.0, 10.0, 10.0),
            Vector3::new(-1.0, 0.0, 0.0),
            10.0,
        );
        let hit = scene.cast_static_surface_ray(entry).unwrap().unwrap();
        assert_eq!(hit.point.x, 6.5);
        assert_eq!(hit.placement.committed_cell(), Some(cell));
    }

    #[test]
    fn indoor_blocker_precedes_missing_portal_target_but_clear_prefix_requires_it() {
        let cell = Guid(0xda55_0100);
        let room = volume(
            0x0100,
            vec![CellCollisionPortal {
                plane: Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: -10.0,
                },
                aperture_vertices: Vec::new(),
                reciprocal_visibility_vertices: None,
                positive_side: true,
                target: CellCollisionPortalTarget::EnvCell(0x0101),
                outdoor_building: None,
            }],
        );
        let ray = StaticSurfaceRayRequest {
            previous_cell: Some(cell),
            ..request(
                Vector3::new(5.0, 10.0, 10.0),
                Vector3::new(1.0, 0.0, 0.0),
                20.0,
            )
        };
        for blocked in [true, false] {
            let mut scene = CollisionScene::new();
            let colliders = if blocked {
                vec![ball_collider(
                    Vector3::new(8.0, 10.0, 10.0),
                    1.0,
                    StaticColliderPlacement::EnvCellShell { cell_id: cell.0 },
                )]
            } else {
                Vec::new()
            };
            scene
                .insert(asset(
                    OWNER,
                    TerrainCollisionSurface::empty(),
                    colliders,
                    vec![room.clone()],
                ))
                .unwrap();
            if blocked {
                assert_eq!(
                    scene.cast_static_surface_ray(ray).unwrap().unwrap().point.x,
                    7.0
                );
            } else {
                assert_eq!(
                    scene.cast_static_surface_ray(ray),
                    Err(CollisionQueryError::UnknownMotionCell { cell: 0xda55_0101 })
                );
            }
        }
    }

    #[test]
    fn indoor_crossing_of_a_water_owner_boundary_is_not_an_outdoor_entry() {
        let cell = Guid(0xda55_0100);
        let mut room = volume(
            0x0100,
            vec![CellCollisionPortal {
                plane: Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: -210.0,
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
            d: 210.0,
        });
        let mut scene = CollisionScene::new();
        scene
            .insert(asset(
                OWNER,
                TerrainCollisionSurface::empty(),
                Vec::new(),
                vec![room],
            ))
            .unwrap();
        scene
            .insert(asset(
                Guid(0xdb55_ffff),
                TerrainCollisionSurface {
                    entirely_water: true,
                    ..TerrainCollisionSurface::empty()
                },
                Vec::new(),
                Vec::new(),
            ))
            .unwrap();
        let ray = StaticSurfaceRayRequest {
            previous_cell: Some(cell),
            ..request(
                Vector3::new(190.0, 96.0, 10.0),
                Vector3::new(1.0, 0.0, 0.0),
                30.0,
            )
        };
        assert_eq!(scene.cast_static_surface_ray(ray).unwrap(), None);
        let outdoor_ray = StaticSurfaceRayRequest {
            previous_cell: None,
            ..ray
        };
        assert_eq!(
            scene
                .cast_static_surface_ray(outdoor_ray)
                .unwrap()
                .unwrap()
                .point
                .x,
            192.0
        );
    }

    #[test]
    fn ray_rejects_non_finite_or_non_normalized_inputs() {
        let scene = CollisionScene::new();
        assert_eq!(
            scene.cast_static_surface_ray(request(
                Vector3::zero(),
                Vector3::new(f32::NAN, 0.0, 0.0),
                1.0,
            )),
            Err(CollisionQueryError::NonFiniteDirection)
        );
        assert_eq!(
            scene.cast_static_surface_ray(request(
                Vector3::zero(),
                Vector3::new(2.0, 0.0, 0.0),
                1.0,
            )),
            Err(CollisionQueryError::UnnormalizedDirection)
        );
        assert_eq!(
            scene.cast_static_surface_ray(request(
                Vector3::zero(),
                Vector3::new(1.0, 0.0, 0.0),
                f32::INFINITY,
            )),
            Err(CollisionQueryError::InvalidDistance)
        );
        assert_eq!(
            scene.cast_static_surface_ray(request(
                Vector3::new(f32::NAN, 0.0, 0.0),
                Vector3::new(1.0, 0.0, 0.0),
                1.0,
            )),
            Err(CollisionQueryError::NonFiniteCenter)
        );
    }

    #[test]
    fn dungeon_only_ray_origin_outside_cell_volume_does_not_demote_to_outdoor() {
        // Reproduces Tusker Barracks LVL -2 (0x5A480126): a dungeon-only landblock with negative
        // Y coordinates (which touch neighboring outdoor key 0x5A47FFFF if demoted to Outdoor).
        let owner = Guid(0x5A48_FFFF);
        let cell_id = Guid(0x5A48_0126);
        let floor_collider = PlacedCollider::new(
            Arc::new(CollisionShape::Cylinder(CollisionCylinder {
                low_point: Vector3::new(80.0, -10.0, -13.0),
                radius: 10.0,
                height: 1.0,
            })),
            LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            ColliderScale::uniform(1.0).unwrap(),
            StaticColliderPlacement::EnvCellShell { cell_id: cell_id.0 },
        )
        .unwrap();
        // Cell volume sits in x >= 77.2; origin at x = 77.047 is outside the volume.
        let mut cell_volume = volume(0x0126, Vec::new());
        cell_volume.planes = vec![
            Plane {
                normal: Vector3::new(1.0, 0.0, 0.0),
                d: -77.2,
            },
            Plane {
                normal: Vector3::new(-1.0, 0.0, 0.0),
                d: 85.0,
            },
            Plane {
                normal: Vector3::new(0.0, 1.0, 0.0),
                d: 15.0,
            },
            Plane {
                normal: Vector3::new(0.0, -1.0, 0.0),
                d: -5.0,
            },
            Plane {
                normal: Vector3::new(0.0, 0.0, 1.0),
                d: 12.0,
            },
            Plane {
                normal: Vector3::new(0.0, 0.0, -1.0),
                d: -7.0,
            },
        ];
        let mut scene = CollisionScene::new();
        scene
            .insert(asset(
                owner,
                TerrainCollisionSurface::empty(),
                vec![floor_collider],
                vec![cell_volume],
            ))
            .unwrap();

        let query = scene
            .cast_static_surface_ray_with_policy(
                StaticSurfaceRayRequest {
                    anchor: owner,
                    start: Vector3::new(77.047, -7.064, -10.726),
                    direction: Vector3::new(0.0, 0.0, -1.0),
                    maximum_distance: 5.0,
                    previous_cell: Some(cell_id),
                    filter: PhysicalCollisionFilter::ALL,
                },
                CollisionQueryPolicy::AllowUncoveredQuery,
            )
            .unwrap();

        assert_eq!(
            query.unavailable_owner, None,
            "dungeon-only ray must not probe unloaded outdoor neighbor 0x5A47FFFF"
        );
        let hit = query
            .value
            .expect("downward ray in dungeon cell must still hit floor shell");
        assert!((hit.point.z - (-12.0)).abs() < 1e-3);
        assert_eq!(hit.placement.committed_cell(), Some(cell_id));
    }
}
