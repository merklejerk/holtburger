//! Static walkable landing-pad extraction from resident BSP polygons and cylinder top caps.
//!
//! Reads authored upward-facing collision geometry directly from [`CollisionScene`]'s
//! `StaticSceneIndex` (avoiding blind raycast grids that miss narrow perimeter ledges), clusters
//! connected coplanar faces into distinct landing pads, and verifies standing clearance at each
//! representative landing point.

use std::collections::{HashMap, HashSet};

use holtburger_common::position::WorldPosition;
use holtburger_common::{Guid, Quaternion, Vector3};
use holtburger_content::{CellCollisionPortalTarget, CollisionShape};

use super::super::SpatialMembership;
use super::super::cell_index::GlobalCellRange;
use super::{
    ColliderReference, CollisionQueryPolicy, CollisionScene, PhysicalCollisionFilter,
    StaticSurfaceRayRequest, anchor_to_landblock, landblock_key, portal_target_direction,
    volume_reaches,
};
use crate::RETAIL_WALKABLE_NORMAL_Z;

/// Minimum individual polygon XY area (m^2) admitted before clustering.
const MIN_RAW_POLYGON_AREA_M2: f32 = 1e-3;
/// Minimum clustered pad XY area (m^2) emitted after merging faces.
const MIN_CLUSTER_AREA_M2: f32 = 0.08;
/// Maximum raw faces clustered in one query so wide outdoor queries stay bounded.
const MAX_RAW_FACES: usize = 4_096;
/// Minimum normal dot product (~23 deg) for two touching faces to merge into one pad.
const CLUSTER_MIN_NORMAL_DOT: f32 = 0.92;
/// Maximum XY gap (meters) between touching face AABBs in the same pad.
const CLUSTER_XY_STITCH_M: f32 = 0.25;
/// Maximum Z overlap tolerance (meters) between touching face AABBs in the same pad.
const CLUSTER_Z_STITCH_M: f32 = 0.35;
/// Maximum mean-Z separation (meters) for flat-pad stitching.
const CLUSTER_MAX_MEAN_Z_DIFF_M: f32 = 0.75;
/// Vertical lift (meters) for chest-height standing clearance verification.
const CHEST_CLEARANCE_LIFT_M: f32 = 1.0;
/// Maximum chest clearance radius (meters) checked alongside waist clearance.
const MAX_CHEST_CLEARANCE_RADIUS_M: f32 = 0.35;
/// Standing headroom (meters) checked for indoor cell containment above a landing point.
const STANDING_HEADROOM_M: f32 = 1.6;
/// 3D distance (meters) within which duplicate pads (e.g. shared cross-cell ledges) collapse.
const DEDUPE_PAD_DISTANCE_M: f32 = 0.35;
/// Maximum iterative lateral wall-depenetration steps when a candidate centroid sits close to a
/// dungeon wall (common for wall-embedded ledges and wooden jump planks).
const MAX_WALL_DEPENETRATION_STEPS: usize = 2;
/// Extra horizontal clearance margin (meters) added when sliding a candidate point away from a
/// lateral wall contact so the resulting landing pad sits cleanly inside the open walkable area.
const WALL_DEPENETRATION_MARGIN_M: f32 = 0.05;
/// Minimum horizontal normal length for a static contact to be treated as a lateral wall rather
/// than a ceiling or steep overhang.
const LATERAL_WALL_MIN_NORMAL_XY: f32 = 0.5;

/// Query parameters for [`CollisionScene::extract_walkable_surfaces`].
#[derive(Debug, Clone)]
pub struct WalkableSurfacesRequest<'a> {
    /// Reference origin (outdoor or indoor cell `WorldPosition`) used for radial/vertical
    /// windowing and distance-based sorting.
    pub center: WorldPosition,
    /// Optional explicit indoor EnvCell GUIDs (`1..=64`, same landblock as `center`) to scan
    /// directly. When `None`, scans resident geometry within `radius` (planar) and the optional
    /// `[min_z_offset, max_z_offset]` vertical window around `center`.
    pub cell_ids: Option<&'a [Guid]>,
    /// Planar search radius (meters) when `cell_ids` is `None`.
    pub radius: f32,
    /// Optional minimum Z offset relative to `center.coords.z` (meters).
    pub min_z_offset: Option<f32>,
    /// Optional maximum Z offset relative to `center.coords.z` (meters).
    pub max_z_offset: Option<f32>,
    /// Horizontal standing clearance radius (meters) verified above each landing pad.
    pub clearance_radius: f32,
    /// Maximum number of clustered landing pads to return.
    pub limit: usize,
}

impl WalkableSurfacesRequest<'_> {
    /// Default planar search radius (meters) when `cell_ids` is omitted.
    pub const DEFAULT_RADIUS_M: f32 = 15.0;
    /// Minimum admitted planar search radius (meters).
    pub const MIN_RADIUS_M: f32 = 1.0;
    /// Maximum admitted planar search radius (meters).
    pub const MAX_RADIUS_M: f32 = 48.0;
    /// Default horizontal standing clearance radius (meters).
    pub const DEFAULT_CLEARANCE_RADIUS_M: f32 = 0.35;
    /// Minimum admitted horizontal standing clearance radius (meters).
    pub const MIN_CLEARANCE_RADIUS_M: f32 = 0.15;
    /// Maximum admitted horizontal standing clearance radius (meters).
    pub const MAX_CLEARANCE_RADIUS_M: f32 = 1.0;
    /// Default maximum pads returned.
    pub const DEFAULT_LIMIT: usize = 64;
    /// Maximum admitted `limit`.
    pub const MAX_LIMIT: usize = 256;
    /// Maximum explicit indoor cell IDs admitted in `cell_ids`.
    pub const MAX_CELL_IDS: usize = 64;
}

/// One clearance-verified walkable landing pad extracted from static collision geometry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WalkableSurfacePad {
    /// Representative clearance-verified standing point on the pad (ready for `jump-to`).
    pub position: WorldPosition,
    /// Average unit upward surface normal of the pad (`normal.z >= RETAIL_WALKABLE_NORMAL_Z`).
    pub normal: Vector3,
    /// Approximate planar (XY) area of the clustered pad in square meters.
    pub area: f32,
    /// Minimum AABB corner of the pad in `position.landblock_id`'s landblock coordinate frame.
    pub bounds_min: Vector3,
    /// Maximum AABB corner of the pad in `position.landblock_id`'s landblock coordinate frame.
    pub bounds_max: Vector3,
}

/// Result of [`CollisionScene::extract_walkable_surfaces`].
#[derive(Debug, Clone, PartialEq)]
pub struct WalkableSurfacesResult {
    /// Clustered landing pads sorted by ascending 3D distance from `center`.
    pub surfaces: Vec<WalkableSurfacePad>,
    /// `true` when more valid pads were discovered than `request.limit`.
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy)]
struct SurfaceQueryWindow {
    owner: Guid,
    is_indoor: bool,
    center: Vector3,
    radial_limit: Option<f32>,
    z_min: f32,
    z_max: f32,
    clearance_radius: f32,
}

impl SurfaceQueryWindow {
    fn accepts_aabb(self, bmin: Vector3, bmax: Vector3) -> bool {
        if bmax.z < self.z_min || bmin.z > self.z_max {
            return false;
        }
        if let Some(radius) = self.radial_limit
            && (bmax.x < self.center.x - radius
                || bmin.x > self.center.x + radius
                || bmax.y < self.center.y - radius
                || bmin.y > self.center.y + radius)
        {
            return false;
        }
        true
    }

    fn accepts_face(
        self,
        centroid: Vector3,
        area: f32,
        cell_vol: Option<&holtburger_content::CellVolume>,
    ) -> bool {
        if centroid.z < self.z_min || centroid.z > self.z_max {
            return false;
        }
        if let Some(radius) = self.radial_limit {
            let dx = centroid.x - self.center.x;
            let dy = centroid.y - self.center.y;
            if dx * dx + dy * dy > radius * radius {
                return false;
            }
        }
        if !area.is_finite() || area < MIN_RAW_POLYGON_AREA_M2 {
            return false;
        }
        if let Some(vol) = cell_vol
            && !volume_reaches(
                vol,
                Vector3::new(centroid.x, centroid.y, centroid.z + 0.05),
                0.1,
            )
        {
            return false;
        }
        true
    }
}

#[derive(Debug, Clone)]
struct RawFacePatch {
    /// Owning indoor EnvCell GUID (`None` for outdoor static geometry).
    cell_id: Option<Guid>,
    /// Centroid in query-anchor coordinates.
    centroid: Vector3,
    /// Outward unit normal (`z >= RETAIL_WALKABLE_NORMAL_Z`).
    normal: Vector3,
    /// Planar XY area (m^2).
    area: f32,
    /// AABB min/max in query-anchor coordinates.
    bounds_min: Vector3,
    bounds_max: Vector3,
}

enum StandingClearance {
    Clear,
    Blocked,
    PushLateral(f32, f32),
}

struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn new(len: usize) -> Self {
        Self {
            parent: (0..len).collect(),
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra != rb {
            self.parent[rb] = ra;
        }
    }
}

impl CollisionScene {
    /// Extracts clearance-verified walkable static surfaces (BSP ledges, bridges, pillars, wall
    /// tops) from resident collision geometry within the requested cells or 3D window.
    ///
    /// Returns `None` only when `request.center`'s landblock is not resident in this scene.
    pub fn extract_walkable_surfaces(
        &self,
        request: &WalkableSurfacesRequest<'_>,
    ) -> Option<WalkableSurfacesResult> {
        if request.center.landblock_id.is_null()
            || !request.center.coords.x.is_finite()
            || !request.center.coords.y.is_finite()
            || !request.center.coords.z.is_finite()
        {
            return None;
        }
        let is_indoor = request.center.is_indoors() || request.cell_ids.is_some();
        let center_norm = if is_indoor {
            request.center
        } else {
            request.center.normalize_outdoor_landblock_frame().ok()?
        };
        let owner = landblock_key(center_norm.landblock_id);
        self.landblock_asset(owner)?;

        let radius = request.radius.clamp(
            WalkableSurfacesRequest::MIN_RADIUS_M,
            WalkableSurfacesRequest::MAX_RADIUS_M,
        );
        let clearance_radius = request.clearance_radius.clamp(
            WalkableSurfacesRequest::MIN_CLEARANCE_RADIUS_M,
            WalkableSurfacesRequest::MAX_CLEARANCE_RADIUS_M,
        );
        let limit = request.limit.clamp(1, WalkableSurfacesRequest::MAX_LIMIT);
        let z_min = request
            .min_z_offset
            .filter(|v| v.is_finite())
            .map(|off| center_norm.coords.z + off)
            .unwrap_or(f32::NEG_INFINITY);
        let z_max = request
            .max_z_offset
            .filter(|v| v.is_finite())
            .map(|off| center_norm.coords.z + off)
            .unwrap_or(f32::INFINITY);
        if z_min > z_max {
            return Some(WalkableSurfacesResult {
                surfaces: Vec::new(),
                truncated: false,
            });
        }

        let window = SurfaceQueryWindow {
            owner,
            is_indoor,
            center: center_norm.coords,
            radial_limit: request.cell_ids.is_none().then_some(radius),
            z_min,
            z_max,
            clearance_radius,
        };

        let faces = if is_indoor {
            self.collect_indoor_walkable_faces(window, request.cell_ids)
        } else {
            self.collect_outdoor_walkable_faces(window)
        };

        let mut pads = self.cluster_and_verify_faces(window, &faces);

        // Sort deterministically by ascending 3D distance from `center`.
        let center_global = center_norm.global_coords();
        pads.sort_by(|a, b| {
            let da = a.position.global_coords().distance(&center_global);
            let db = b.position.global_coords().distance(&center_global);
            da.total_cmp(&db)
                .then_with(|| a.position.coords.z.total_cmp(&b.position.coords.z))
                .then_with(|| a.position.coords.x.total_cmp(&b.position.coords.x))
                .then_with(|| a.position.coords.y.total_cmp(&b.position.coords.y))
        });

        let truncated = pads.len() > limit;
        pads.truncate(limit);
        Some(WalkableSurfacesResult {
            surfaces: pads,
            truncated,
        })
    }

    /// Fallback used by `resolve_cell_floor_point` when `origin` and portal-inward probes find no
    /// floor in a cell (for example, shaft cells with narrow perimeter wall-mounted ledges).
    pub(super) fn best_cell_ledge_floor_point(
        &self,
        cell_id: Guid,
        ref_origin: Vector3,
    ) -> Option<Vector3> {
        let cells = [cell_id];
        let res = self.extract_walkable_surfaces(&WalkableSurfacesRequest {
            center: WorldPosition {
                landblock_id: cell_id,
                coords: ref_origin,
                rotation: Quaternion::identity(),
            },
            cell_ids: Some(&cells),
            radius: WalkableSurfacesRequest::DEFAULT_RADIUS_M,
            min_z_offset: None,
            max_z_offset: None,
            clearance_radius: WalkableSurfacesRequest::DEFAULT_CLEARANCE_RADIUS_M,
            limit: 8,
        })?;
        res.surfaces
            .into_iter()
            .max_by(|a, b| {
                a.area.total_cmp(&b.area).then_with(|| {
                    let da = a.position.coords.distance(&ref_origin);
                    let db = b.position.coords.distance(&ref_origin);
                    db.total_cmp(&da)
                })
            })
            .map(|pad| pad.position.coords)
    }

    fn collect_indoor_walkable_faces(
        &self,
        window: SurfaceQueryWindow,
        cell_ids: Option<&[Guid]>,
    ) -> Vec<RawFacePatch> {
        let prefix = window.owner.0 & 0xffff_0000;
        let target_cells: Vec<Guid> = match cell_ids {
            Some(ids) => {
                let mut unique = Vec::with_capacity(ids.len());
                let mut seen = HashSet::with_capacity(ids.len());
                for &id in ids {
                    if (id.0 & 0xffff_0000) == prefix
                        && WorldPosition::is_indoor_cell_id(id)
                        && seen.insert(id)
                    {
                        unique.push(id);
                    }
                }
                unique
            }
            None => {
                let mut all: Vec<Guid> = self
                    .static_index
                    .interior_colliders
                    .keys()
                    .copied()
                    .filter(|&id| (id.0 & 0xffff_0000) == prefix)
                    .collect();
                if let Some(asset) = self.landblock_asset(window.owner) {
                    all.extend(
                        asset
                            .static_geometry
                            .cell_volumes()
                            .iter()
                            .map(|vol| Guid(prefix | u32::from(vol.cell_selector))),
                    );
                }
                all.sort_unstable();
                all.dedup();
                all
            }
        };

        let mut faces = Vec::new();
        let mut seen_cell_collider: HashSet<(Guid, ColliderReference)> = HashSet::new();
        for cell_id in target_cells {
            if faces.len() >= MAX_RAW_FACES {
                break;
            }
            let cell_vol = self.landblock_asset(window.owner).and_then(|asset| {
                asset
                    .static_geometry
                    .cell_volume((cell_id.0 & 0xffff) as u16)
            });
            // Elevated bridge/platform cells (e.g., Tenkarrdun Foundry bridges and domes) often
            // have no upward floor faces of their own; their walkable deck lives on the lower
            // cell's EnvCellShell across a downward horizontal portal. Scan `cell_id` plus any
            // downward portal neighbors against `cell_vol` so deck polygons at the seam are
            // captured while deeper pit floors below remain excluded by `accepts_face`.
            let mut collider_cells = vec![cell_id];
            if let Some(vol) = cell_vol {
                for portal in &vol.portals {
                    let CellCollisionPortalTarget::EnvCell(selector) = portal.target else {
                        continue;
                    };
                    if portal_target_direction(vol, portal).z < -1e-3 {
                        let neighbor = Guid(prefix | u32::from(selector));
                        if !collider_cells.contains(&neighbor) {
                            collider_cells.push(neighbor);
                        }
                    }
                }
            }
            for src_cell in collider_cells {
                if faces.len() >= MAX_RAW_FACES {
                    break;
                }
                let Some(refs) = self.static_index.interior_colliders.get(&src_cell) else {
                    continue;
                };
                for &reference in refs {
                    if faces.len() >= MAX_RAW_FACES {
                        break;
                    }
                    if !seen_cell_collider.insert((cell_id, reference)) {
                        continue;
                    }
                    let Some(collider) = self.resolve_collider(reference) else {
                        continue;
                    };
                    let bmin = anchor_to_landblock(
                        collider.bounds.minimum(),
                        reference.owner,
                        window.owner,
                    );
                    let bmax = anchor_to_landblock(
                        collider.bounds.maximum(),
                        reference.owner,
                        window.owner,
                    );
                    if !window.accepts_aabb(bmin, bmax) {
                        continue;
                    }
                    self.extract_collider_faces(
                        window,
                        collider,
                        reference.owner,
                        Some(cell_id),
                        cell_vol,
                        &mut faces,
                    );
                }
            }
        }
        faces
    }

    fn collect_outdoor_walkable_faces(&self, window: SurfaceQueryWindow) -> Vec<RawFacePatch> {
        let radius = window
            .radial_limit
            .unwrap_or(WalkableSurfacesRequest::DEFAULT_RADIUS_M);
        let query_min = Vector3::new(
            window.center.x - radius,
            window.center.y - radius,
            window.z_min,
        );
        let query_max = Vector3::new(
            window.center.x + radius,
            window.center.y + radius,
            window.z_max,
        );
        let cell_range = GlobalCellRange::from_local_extent(window.owner, query_min, query_max);

        let mut seen: HashSet<ColliderReference> = HashSet::new();
        let mut refs = Vec::new();
        for cell in cell_range.cells() {
            if let Some(list) = self.static_index.outdoor_cells.get(&cell) {
                for &reference in list {
                    if seen.insert(reference) {
                        refs.push(reference);
                    }
                }
            }
        }
        refs.sort_unstable();

        let mut faces = Vec::new();
        for reference in refs {
            if faces.len() >= MAX_RAW_FACES {
                break;
            }
            let Some(collider) = self.resolve_collider(reference) else {
                continue;
            };
            let bmin =
                anchor_to_landblock(collider.bounds.minimum(), reference.owner, window.owner);
            let bmax =
                anchor_to_landblock(collider.bounds.maximum(), reference.owner, window.owner);
            if !window.accepts_aabb(bmin, bmax) {
                continue;
            }
            self.extract_collider_faces(window, collider, reference.owner, None, None, &mut faces);
        }
        faces
    }

    fn extract_collider_faces(
        &self,
        window: SurfaceQueryWindow,
        collider: &holtburger_content::PlacedCollider,
        collider_owner: Guid,
        cell_id: Option<Guid>,
        cell_vol: Option<&holtburger_content::CellVolume>,
        out: &mut Vec<RawFacePatch>,
    ) {
        match &*collider.shape {
            CollisionShape::Bsp(solid) => {
                let mut poly_ids: Vec<u16> = solid.polygons.keys().copied().collect();
                poly_ids.sort_unstable();
                for poly_id in poly_ids {
                    if out.len() >= MAX_RAW_FACES {
                        break;
                    }
                    let poly = &solid.polygons[&poly_id];
                    let normal = collider.normal_to_landblock_space(poly.normal);
                    if !normal.z.is_finite() || normal.z < RETAIL_WALKABLE_NORMAL_Z {
                        continue;
                    }
                    if poly.vertices.len() < 3 {
                        continue;
                    }
                    let mut pmin = Vector3::new(f32::INFINITY, f32::INFINITY, f32::INFINITY);
                    let mut pmax =
                        Vector3::new(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
                    let mut sum = Vector3::zero();
                    let mut world_verts = Vec::with_capacity(poly.vertices.len());
                    for &v in &poly.vertices {
                        let w = anchor_to_landblock(
                            collider.point_to_landblock_space(v),
                            collider_owner,
                            window.owner,
                        );
                        pmin.x = pmin.x.min(w.x);
                        pmin.y = pmin.y.min(w.y);
                        pmin.z = pmin.z.min(w.z);
                        pmax.x = pmax.x.max(w.x);
                        pmax.y = pmax.y.max(w.y);
                        pmax.z = pmax.z.max(w.z);
                        sum = sum + w;
                        world_verts.push(w);
                    }
                    let centroid = sum * (1.0 / world_verts.len() as f32);
                    let area = polygon_planar_area_xy(&world_verts);
                    if !window.accepts_face(centroid, area, cell_vol) {
                        continue;
                    }
                    out.push(RawFacePatch {
                        cell_id,
                        centroid,
                        normal,
                        area,
                        bounds_min: pmin,
                        bounds_max: pmax,
                    });
                }
            }
            CollisionShape::Cylinder(cyl) => {
                if out.len() >= MAX_RAW_FACES {
                    return;
                }
                let scale = collider.scale.components().x.abs().max(1e-4);
                let low = anchor_to_landblock(
                    collider.point_to_landblock_space(cyl.low_point),
                    collider_owner,
                    window.owner,
                );
                let radius = cyl.radius * scale;
                let top_z = low.z + cyl.height * scale;
                let centroid = Vector3::new(low.x, low.y, top_z);
                let area = std::f32::consts::PI * radius * radius;
                if !window.accepts_face(centroid, area, cell_vol) {
                    return;
                }
                out.push(RawFacePatch {
                    cell_id,
                    centroid,
                    normal: Vector3::new(0.0, 0.0, 1.0),
                    area,
                    bounds_min: Vector3::new(low.x - radius, low.y - radius, top_z),
                    bounds_max: Vector3::new(low.x + radius, low.y + radius, top_z),
                });
            }
            CollisionShape::Ball(_) => {}
        }
    }

    fn resolve_collider(
        &self,
        reference: ColliderReference,
    ) -> Option<&holtburger_content::PlacedCollider> {
        self.landblocks.get(&reference.owner).and_then(|lb| {
            lb.asset
                .static_geometry
                .colliders
                .get(reference.collider_index)
        })
    }

    fn cluster_and_verify_faces(
        &self,
        window: SurfaceQueryWindow,
        faces: &[RawFacePatch],
    ) -> Vec<WalkableSurfacePad> {
        if faces.is_empty() {
            return Vec::new();
        }
        let mut uf = UnionFind::new(faces.len());
        for i in 0..faces.len() {
            let a = &faces[i];
            for (j, b) in faces.iter().enumerate().skip(i + 1) {
                if faces_belong_to_same_pad(a, b) {
                    uf.union(i, j);
                }
            }
        }

        let mut clusters: HashMap<usize, Vec<usize>> = HashMap::new();
        for i in 0..faces.len() {
            clusters.entry(uf.find(i)).or_default().push(i);
        }

        let mut pads: Vec<WalkableSurfacePad> = Vec::new();
        let mut roots: Vec<usize> = clusters.keys().copied().collect();
        roots.sort_unstable();
        for root in roots {
            let members = &clusters[&root];
            let mut total_area = 0.0_f32;
            let mut weighted_pos = Vector3::zero();
            let mut weighted_normal = Vector3::zero();
            let mut bmin = Vector3::new(f32::INFINITY, f32::INFINITY, f32::INFINITY);
            let mut bmax = Vector3::new(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
            let cell_id = faces[members[0]].cell_id;

            for &idx in members {
                let f = &faces[idx];
                total_area += f.area;
                weighted_pos = weighted_pos + f.centroid * f.area;
                weighted_normal = weighted_normal + f.normal * f.area;
                bmin.x = bmin.x.min(f.bounds_min.x);
                bmin.y = bmin.y.min(f.bounds_min.y);
                bmin.z = bmin.z.min(f.bounds_min.z);
                bmax.x = bmax.x.max(f.bounds_max.x);
                bmax.y = bmax.y.max(f.bounds_max.y);
                bmax.z = bmax.z.max(f.bounds_max.z);
            }
            if total_area < MIN_CLUSTER_AREA_M2 {
                continue;
            }
            let avg_centroid = weighted_pos * (1.0 / total_area);
            let avg_normal = weighted_normal.normalize();
            if !avg_normal.z.is_finite() || avg_normal.z < RETAIL_WALKABLE_NORMAL_Z {
                continue;
            }

            // Build candidate standing points: cluster centroid first, then up to 8 largest
            // member face centroids (handles concave/L-shaped platforms whose centroid is air).
            let mut sorted_members = members.clone();
            sorted_members.sort_by(|&a, &b| {
                faces[b]
                    .area
                    .total_cmp(&faces[a].area)
                    .then_with(|| a.cmp(&b))
            });
            let mut candidates = Vec::with_capacity(1 + sorted_members.len().min(8));
            candidates.push(avg_centroid);
            for &idx in sorted_members.iter().take(8) {
                candidates.push(faces[idx].centroid);
            }

            let verified = candidates
                .into_iter()
                .find_map(|pt| self.verify_pad_standing_point(window, cell_id, pt));
            let Some((landing_pt, landing_normal, landing_cell)) = verified else {
                continue;
            };

            let (position, out_min, out_max) = if window.is_indoor {
                let resolved_cell = landing_cell.or(cell_id).unwrap_or(window.owner);
                (
                    WorldPosition {
                        landblock_id: resolved_cell,
                        coords: landing_pt,
                        rotation: Quaternion::identity(),
                    },
                    bmin,
                    bmax,
                )
            } else {
                let raw = WorldPosition::from_outdoor_frame(
                    window.owner,
                    landing_pt,
                    Quaternion::identity(),
                );
                let Ok(norm) = raw.normalize_outdoor_landblock_frame() else {
                    continue;
                };
                let target_owner = landblock_key(norm.landblock_id);
                (
                    norm,
                    anchor_to_landblock(bmin, window.owner, target_owner),
                    anchor_to_landblock(bmax, window.owner, target_owner),
                )
            };

            // Suppress duplicate pads when two neighboring cells index the same overhanging ledge.
            let candidate_global = position.global_coords();
            if let Some(existing) = pads.iter_mut().find(|existing| {
                existing
                    .position
                    .global_coords()
                    .distance(&candidate_global)
                    <= DEDUPE_PAD_DISTANCE_M
            }) {
                if total_area > existing.area {
                    *existing = WalkableSurfacePad {
                        position,
                        normal: landing_normal,
                        area: total_area,
                        bounds_min: out_min,
                        bounds_max: out_max,
                    };
                }
                continue;
            }
            pads.push(WalkableSurfacePad {
                position,
                normal: landing_normal,
                area: total_area,
                bounds_min: out_min,
                bounds_max: out_max,
            });
        }
        pads
    }

    fn verify_pad_standing_point(
        &self,
        window: SurfaceQueryWindow,
        cell_id: Option<Guid>,
        candidate: Vector3,
    ) -> Option<(Vector3, Vector3, Option<Guid>)> {
        let max_drift = (window.clearance_radius * 2.5).max(1.0);
        let mut cur = candidate;

        for attempt in 0..=MAX_WALL_DEPENETRATION_STEPS {
            let req = StaticSurfaceRayRequest {
                anchor: window.owner,
                start: Vector3::new(cur.x, cur.y, cur.z + 0.55),
                direction: Vector3::new(0.0, 0.0, -1.0),
                maximum_distance: 1.15,
                previous_cell: cell_id,
                filter: PhysicalCollisionFilter::ALL,
            };
            let hit = self
                .cast_static_surface_ray_with_policy(req, CollisionQueryPolicy::AllowUncoveredQuery)
                .ok()?
                .value?;
            if hit.normal.z < RETAIL_WALKABLE_NORMAL_Z
                || hit.point.z < window.z_min
                || hit.point.z > window.z_max
                || (hit.point.z - candidate.z).abs() > 0.6
            {
                return None;
            }

            let waist_lift = (window.clearance_radius / hit.normal.z.max(0.55)) + 0.15;
            let waist_pt = Vector3::new(hit.point.x, hit.point.y, hit.point.z + waist_lift);
            let chest_pt = Vector3::new(
                hit.point.x,
                hit.point.y,
                hit.point.z + CHEST_CLEARANCE_LIFT_M,
            );
            let chest_radius = window.clearance_radius.min(MAX_CHEST_CLEARANCE_RADIUS_M);

            let (resolved_cell, waist_membership, chest_membership) = if window.is_indoor {
                let foot_pt = Vector3::new(hit.point.x, hit.point.y, hit.point.z + 0.05);
                let hit_cell = hit.placement.committed_cell();
                // When a bridge/platform deck belongs to a downward portal neighbor's shell, the
                // downward ray commits into the lower cell while the standing point sits inside
                // the upper cell. Prefer the cell containing `foot_pt` (checking the queried
                // `cell_id` first) so reported pads carry the standing cell's `landblock_id`.
                let base_cell = cell_id
                    .and_then(|cid| self.indoor_cell_containing_point(window.owner, cid, foot_pt))
                    .or_else(|| {
                        hit_cell.and_then(|hc| {
                            self.indoor_cell_containing_point(window.owner, hc, foot_pt)
                        })
                    })
                    .or(hit_cell)
                    .or(cell_id)?;
                let waist_membership = self.resolve_indoor_body_probe_membership(
                    window.owner,
                    base_cell,
                    foot_pt,
                    waist_pt,
                )?;
                let chest_membership = self.resolve_indoor_body_probe_membership(
                    window.owner,
                    base_cell,
                    foot_pt,
                    chest_pt,
                )?;
                let head_pt =
                    Vector3::new(hit.point.x, hit.point.y, hit.point.z + STANDING_HEADROOM_M);
                self.resolve_indoor_body_probe_membership(
                    window.owner,
                    base_cell,
                    foot_pt,
                    head_pt,
                )?;
                (Some(base_cell), waist_membership, chest_membership)
            } else {
                (
                    None,
                    SpatialMembership::outdoor(),
                    SpatialMembership::outdoor(),
                )
            };

            match self.evaluate_standing_clearance(
                window.owner,
                [
                    (&waist_membership, waist_pt, window.clearance_radius),
                    (&chest_membership, chest_pt, chest_radius),
                ],
            ) {
                StandingClearance::Clear => return Some((hit.point, hit.normal, resolved_cell)),
                StandingClearance::Blocked => return None,
                StandingClearance::PushLateral(push_x, push_y) => {
                    if attempt == MAX_WALL_DEPENETRATION_STEPS || push_x.hypot(push_y) < 1e-4 {
                        return None;
                    }
                    let next_x = hit.point.x + push_x;
                    let next_y = hit.point.y + push_y;
                    if (next_x - candidate.x).hypot(next_y - candidate.y) > max_drift {
                        return None;
                    }
                    cur = Vector3::new(next_x, next_y, hit.point.z);
                }
            }
        }

        None
    }

    fn evaluate_standing_clearance(
        &self,
        owner: Guid,
        probes: [(&SpatialMembership, Vector3, f32); 2],
    ) -> StandingClearance {
        let mut push_x = 0.0_f32;
        let mut push_y = 0.0_f32;
        let mut blocked_vertically = false;
        let mut any_contact = false;
        for (membership, center, radius) in probes {
            let _ =
                self.visit_static_collider_contacts(owner, membership, center, radius, |contact| {
                    any_contact = true;
                    let xy_len = contact.normal.x.hypot(contact.normal.y);
                    if xy_len <= LATERAL_WALL_MIN_NORMAL_XY {
                        blocked_vertically = true;
                        return std::ops::ControlFlow::Break(());
                    }
                    let nx = contact.normal.x / xy_len;
                    let ny = contact.normal.y / xy_len;
                    let need = contact.depth.max(0.0) + WALL_DEPENETRATION_MARGIN_M;
                    let already = push_x * nx + push_y * ny;
                    if need > already {
                        let delta = need - already;
                        push_x += nx * delta;
                        push_y += ny * delta;
                    }
                    std::ops::ControlFlow::Continue(())
                });
            if blocked_vertically {
                return StandingClearance::Blocked;
            }
        }
        if !any_contact {
            StandingClearance::Clear
        } else {
            StandingClearance::PushLateral(push_x, push_y)
        }
    }
}

fn faces_belong_to_same_pad(a: &RawFacePatch, b: &RawFacePatch) -> bool {
    if a.cell_id != b.cell_id {
        return false;
    }
    if a.normal.dot(&b.normal) < CLUSTER_MIN_NORMAL_DOT {
        return false;
    }
    if (a.centroid.z - b.centroid.z).abs() > CLUSTER_MAX_MEAN_Z_DIFF_M {
        return false;
    }
    a.bounds_min.x <= b.bounds_max.x + CLUSTER_XY_STITCH_M
        && b.bounds_min.x <= a.bounds_max.x + CLUSTER_XY_STITCH_M
        && a.bounds_min.y <= b.bounds_max.y + CLUSTER_XY_STITCH_M
        && b.bounds_min.y <= a.bounds_max.y + CLUSTER_XY_STITCH_M
        && a.bounds_min.z <= b.bounds_max.z + CLUSTER_Z_STITCH_M
        && b.bounds_min.z <= a.bounds_max.z + CLUSTER_Z_STITCH_M
}

fn polygon_planar_area_xy(verts: &[Vector3]) -> f32 {
    if verts.len() < 3 {
        return 0.0;
    }
    let v0 = verts[0];
    let mut area = 0.0_f32;
    for pair in verts[1..].windows(2) {
        let ax = pair[0].x - v0.x;
        let ay = pair[0].y - v0.y;
        let bx = pair[1].x - v0.x;
        let by = pair[1].y - v0.y;
        area += 0.5 * (ax * by - ay * bx).abs();
    }
    area
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use holtburger_common::{Guid, Plane, Quaternion, Sphere, Vector3, position::WorldPosition};
    use holtburger_content::{
        BspSolid, CellVisibility, CellVolume, ColliderScale, CollisionBox, CollisionCylinder,
        CollisionPolygon, CollisionShape, LandblockColliders, LandblockCollisionAsset,
        LandblockPlacement, PlacedCollider, StaticColliderPlacement, TerrainCellDiagonals,
        TerrainCollisionGrid, TerrainCollisionSurface,
    };
    use holtburger_dat::physics::{BspLeaf, BspNode};

    use super::*;

    fn flat_terrain(owner: u32) -> TerrainCollisionSurface {
        let heights = vec![0.0_f32; 81];
        let samples = vec![0_u16; 81];
        let diagonals = TerrainCellDiagonals::for_landblock(owner);
        TerrainCollisionSurface::from_grid(TerrainCollisionGrid {
            grid_size: 9,
            tile_size: 24.0,
            heights: &heights,
            terrain_samples: &samples,
            cell_diagonals: &diagonals,
        })
        .unwrap()
    }

    fn bsp_quad_collider(
        cell_id: Option<Guid>,
        verts: Vec<Vector3>,
        normal: Vector3,
    ) -> PlacedCollider {
        let d = -normal.dot(&verts[0]);
        let box_bounds = CollisionBox::from_points(verts.iter().copied()).unwrap();
        let center = (box_bounds.minimum() + box_bounds.maximum()) * 0.5;
        let radius = verts
            .iter()
            .map(|v| v.distance(&center))
            .fold(0.5_f32, f32::max);
        let sphere = Sphere { center, radius };
        let mut polygons = HashMap::new();
        polygons.insert(
            0,
            CollisionPolygon {
                vertices: verts,
                normal,
                d,
            },
        );
        let solid = BspSolid {
            bsp: BspNode::Leaf(BspLeaf {
                index: 0,
                solid: 0,
                sphere: Some(sphere),
                poly_ids: vec![0],
            }),
            bounds: sphere,
            box_bounds,
            polygons,
        };
        let placement = match cell_id {
            Some(id) => StaticColliderPlacement::EnvCellShell { cell_id: id.0 },
            None => StaticColliderPlacement::OutdoorExplicit { source_index: 0 },
        };
        PlacedCollider::new(
            Arc::new(CollisionShape::Bsp(solid)),
            LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            ColliderScale::uniform(1.0).unwrap(),
            placement,
        )
        .unwrap()
    }

    fn box_volume(
        selector: u16,
        x_range: (f32, f32),
        y_range: (f32, f32),
        z_range: (f32, f32),
    ) -> CellVolume {
        let (x_min, x_max) = x_range;
        let (y_min, y_max) = y_range;
        let (z_min, z_max) = z_range;
        let origin = Vector3::new(0.5 * (x_min + x_max), 0.5 * (y_min + y_max), z_min);
        CellVolume {
            visibility: CellVisibility {
                visible_cell_selectors: Vec::new(),
                seen_outside: false,
            },
            cell_selector: selector,
            placement: LandblockPlacement {
                origin,
                orientation: Quaternion::identity(),
            },
            planes: vec![
                Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: -(x_min - origin.x),
                },
                Plane {
                    normal: Vector3::new(-1.0, 0.0, 0.0),
                    d: x_max - origin.x,
                },
                Plane {
                    normal: Vector3::new(0.0, 1.0, 0.0),
                    d: -(y_min - origin.y),
                },
                Plane {
                    normal: Vector3::new(0.0, -1.0, 0.0),
                    d: y_max - origin.y,
                },
                Plane {
                    normal: Vector3::new(0.0, 0.0, 1.0),
                    d: -(z_min - origin.z),
                },
                Plane {
                    normal: Vector3::new(0.0, 0.0, -1.0),
                    d: z_max - origin.z,
                },
            ],
            portals: Vec::new(),
        }
    }

    #[test]
    fn extract_walkable_surfaces_finds_perimeter_shaft_ledges_and_filters_low_ceiling() {
        let owner = Guid(0x5860_ffff);
        let shaft = Guid(0x5860_0274);
        let up = Vector3::new(0.0, 0.0, 1.0);
        let down = Vector3::new(0.0, 0.0, -1.0);

        // Two adjacent triangles forming one perimeter wall-mounted ledge at x in [35.5, 37.5],
        // y in [-71, -69], z = 18.19 — far from the shaft center (40, -70).
        let ledge_a = bsp_quad_collider(
            Some(shaft),
            vec![
                Vector3::new(35.5, -71.0, 18.19),
                Vector3::new(37.5, -71.0, 18.19),
                Vector3::new(37.5, -69.0, 18.19),
            ],
            up,
        );
        let ledge_b = bsp_quad_collider(
            Some(shaft),
            vec![
                Vector3::new(35.5, -71.0, 18.19),
                Vector3::new(37.5, -69.0, 18.19),
                Vector3::new(35.5, -69.0, 18.19),
            ],
            up,
        );
        // Second ledge tucked 0.4m below a ceiling slab -> must be rejected by clearance.
        let blocked_ledge = bsp_quad_collider(
            Some(shaft),
            vec![
                Vector3::new(42.0, -71.0, 22.0),
                Vector3::new(44.0, -71.0, 22.0),
                Vector3::new(44.0, -69.0, 22.0),
                Vector3::new(42.0, -69.0, 22.0),
            ],
            up,
        );
        let low_ceiling = bsp_quad_collider(
            Some(shaft),
            vec![
                Vector3::new(42.0, -71.0, 22.6),
                Vector3::new(42.0, -69.0, 22.6),
                Vector3::new(44.0, -69.0, 22.6),
                Vector3::new(44.0, -71.0, 22.6),
            ],
            down,
        );

        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![ledge_a, ledge_b, blocked_ledge, low_ceiling],
                vec![box_volume(
                    0x0274,
                    (35.0, 45.0),
                    (-75.0, -65.0),
                    (15.0, 26.0),
                )],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        let cells = [shaft];
        let res = scene
            .extract_walkable_surfaces(&WalkableSurfacesRequest {
                center: WorldPosition {
                    landblock_id: shaft,
                    coords: Vector3::new(40.0, -70.0, 15.0),
                    rotation: Quaternion::identity(),
                },
                cell_ids: Some(&cells),
                radius: WalkableSurfacesRequest::DEFAULT_RADIUS_M,
                min_z_offset: Some(1.0),
                max_z_offset: Some(10.0),
                clearance_radius: WalkableSurfacesRequest::DEFAULT_CLEARANCE_RADIUS_M,
                limit: WalkableSurfacesRequest::DEFAULT_LIMIT,
            })
            .unwrap();

        assert_eq!(
            res.surfaces.len(),
            1,
            "two touching ledge triangles should merge into 1 pad and low-ceiling ledge should be filtered: {res:?}"
        );
        let pad = res.surfaces[0];
        assert_eq!(pad.position.landblock_id, shaft);
        assert!((pad.position.coords.x - 36.5).abs() < 0.1);
        assert!((pad.position.coords.y + 70.0).abs() < 0.1);
        assert!((pad.position.coords.z - 18.19).abs() < 0.05);
        assert!((pad.area - 4.0).abs() < 0.1);
        assert!((pad.bounds_min.x - 35.5).abs() < 0.05);
        assert!((pad.bounds_max.x - 37.5).abs() < 0.05);

        // `classified_cell_topology` should now also resolve `floor_point` on this shaft cell!
        let topo = scene.classified_cell_topology(owner).unwrap();
        let cell_topo = topo.iter().find(|c| c.cell_id == shaft).unwrap();
        let fp = cell_topo
            .floor_point
            .expect("perimeter shaft ledge should populate floor_point");
        assert!((fp.x - 36.5).abs() < 0.1 && (fp.z - 18.19).abs() < 0.05);
    }

    #[test]
    fn extract_walkable_surfaces_finds_outdoor_wall_top_and_cylinder_pillar() {
        let owner = Guid(0x828e_ffff);
        let up = Vector3::new(0.0, 0.0, 1.0);
        let wall_top = bsp_quad_collider(
            None,
            vec![
                Vector3::new(40.0, 40.0, 3.0),
                Vector3::new(46.0, 40.0, 3.0),
                Vector3::new(46.0, 42.0, 3.0),
                Vector3::new(40.0, 42.0, 3.0),
            ],
            up,
        );
        let pillar = PlacedCollider::new(
            Arc::new(CollisionShape::Cylinder(CollisionCylinder {
                low_point: Vector3::zero(),
                radius: 1.0,
                height: 4.5,
            })),
            LandblockPlacement {
                origin: Vector3::new(48.0, 44.0, 0.0),
                orientation: Quaternion::identity(),
            },
            ColliderScale::uniform(1.0).unwrap(),
            StaticColliderPlacement::OutdoorExplicit { source_index: 1 },
        )
        .unwrap();

        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: flat_terrain(owner.0),
            static_geometry: LandblockColliders::new(vec![wall_top, pillar], vec![]),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        let res = scene
            .extract_walkable_surfaces(&WalkableSurfacesRequest {
                center: WorldPosition::from_outdoor_frame(
                    owner,
                    Vector3::new(43.0, 38.0, 0.0),
                    Quaternion::identity(),
                ),
                cell_ids: None,
                radius: 15.0,
                min_z_offset: Some(0.5),
                max_z_offset: Some(10.0),
                clearance_radius: WalkableSurfacesRequest::DEFAULT_CLEARANCE_RADIUS_M,
                limit: WalkableSurfacesRequest::DEFAULT_LIMIT,
            })
            .unwrap();

        assert_eq!(
            res.surfaces.len(),
            2,
            "expected wall top + pillar cap: {res:?}"
        );
        assert!((res.surfaces[0].position.coords.z - 3.0).abs() < 0.05);
        assert!((res.surfaces[1].position.coords.z - 4.5).abs() < 0.05);
        assert!((res.surfaces[1].area - std::f32::consts::PI).abs() < 0.1);
    }

    #[test]
    fn extract_walkable_surfaces_depenetrates_wall_embedded_ledge_and_rejects_narrow_sliver() {
        // Mirrors Colton Reeyan's Sanctuary 0x58600216: a wide wooden jump plank embedded partly
        // behind a dungeon wall (x = 0) so its geometric centroid sits only 0.25m from the wall
        // (< 0.35m default clearance) while its exposed front half extends to x = 1.0m.
        // Depenetration must slide the landing point clear of the wall (>= 0.35m) while still
        // rejecting a genuinely unstandable 0.25m-wide sliver next to the same wall.
        let owner = Guid(0x5860_ffff);
        let cell = Guid(0x5860_0216);
        let up = Vector3::new(0.0, 0.0, 1.0);
        let east = Vector3::new(1.0, 0.0, 0.0);

        let wall = bsp_quad_collider(
            Some(cell),
            vec![
                Vector3::new(0.0, -6.0, 6.0),
                Vector3::new(0.0, 6.0, 6.0),
                Vector3::new(0.0, 6.0, 12.0),
                Vector3::new(0.0, -6.0, 12.0),
            ],
            east,
        );
        // Embedded ledge: x in [-0.5, 1.0], y in [-2.0, 2.0] -> centroid x = 0.25m (< 0.35m),
        // exposed walkable width = 1.0m -> valid after sliding to x >= 0.35m.
        let embedded_plank = bsp_quad_collider(
            Some(cell),
            vec![
                Vector3::new(-0.5, -2.0, 7.85),
                Vector3::new(1.0, -2.0, 7.85),
                Vector3::new(1.0, 2.0, 7.85),
                Vector3::new(-0.5, 2.0, 7.85),
            ],
            up,
        );
        // Unstandable sliver: x in [-0.1, 0.25], y in [3.0, 5.0] -> sliding past x = 0.35m falls
        // off the edge, so it must still be rejected.
        let narrow_sliver = bsp_quad_collider(
            Some(cell),
            vec![
                Vector3::new(-0.1, 3.0, 7.85),
                Vector3::new(0.25, 3.0, 7.85),
                Vector3::new(0.25, 5.0, 7.85),
                Vector3::new(-0.1, 5.0, 7.85),
            ],
            up,
        );

        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![wall, embedded_plank, narrow_sliver],
                vec![box_volume(0x0216, (0.0, 6.0), (-6.0, 6.0), (6.0, 12.0))],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        let cells = [cell];
        let res = scene
            .extract_walkable_surfaces(&WalkableSurfacesRequest {
                center: WorldPosition {
                    landblock_id: cell,
                    coords: Vector3::new(3.0, 0.0, 6.0),
                    rotation: Quaternion::identity(),
                },
                cell_ids: Some(&cells),
                radius: WalkableSurfacesRequest::DEFAULT_RADIUS_M,
                min_z_offset: Some(1.0),
                max_z_offset: Some(4.0),
                clearance_radius: WalkableSurfacesRequest::DEFAULT_CLEARANCE_RADIUS_M,
                limit: WalkableSurfacesRequest::DEFAULT_LIMIT,
            })
            .unwrap();

        assert_eq!(
            res.surfaces.len(),
            1,
            "embedded plank should survive via wall depenetration and narrow sliver must be rejected: {res:?}"
        );
        let pad = res.surfaces[0];
        assert!(
            pad.position.coords.x >= WalkableSurfacesRequest::DEFAULT_CLEARANCE_RADIUS_M,
            "depenetrated landing point must clear the wall by at least clearance_radius: {pad:?}"
        );
        assert!(pad.position.coords.x <= 1.0);
        assert!((pad.position.coords.z - 7.85).abs() < 0.05);
    }

    #[test]
    fn extract_walkable_surfaces_finds_bridge_deck_owned_by_downward_portal_neighbor() {
        // Mirrors Tenkarrdun Foundry bridge cells (0x0116018E..0x011601A1): the upper bridge cell
        // has no upward floor faces of its own; its walkable deck at z = -66.0 belongs to the
        // lower cell's EnvCellShell (0x01160124) across a downward horizontal portal, while a
        // neighboring pit cell (0x01160126) below the same portal plane has a floor at z = -72.0.
        use holtburger_content::CellCollisionPortal;

        let owner = Guid(0x0116_FFFF);
        let bridge_cell = Guid(0x0116_018E);
        let under_deck = Guid(0x0116_0124);
        let pit_below = Guid(0x0116_0126);
        let up = Vector3::new(0.0, 0.0, 1.0);
        let west = Vector3::new(-1.0, 0.0, 0.0);

        // Upper bridge cell only has a vertical wall face (0 upward faces).
        let bridge_wall = bsp_quad_collider(
            Some(bridge_cell),
            vec![
                Vector3::new(25.0, -75.0, -66.0),
                Vector3::new(25.0, -65.0, -66.0),
                Vector3::new(25.0, -65.0, -60.0),
                Vector3::new(25.0, -75.0, -60.0),
            ],
            west,
        );
        // Walkable bridge deck at z = -66.0 owned by lower cell `under_deck`.
        let bridge_deck = bsp_quad_collider(
            Some(under_deck),
            vec![
                Vector3::new(15.0, -75.0, -66.0),
                Vector3::new(25.0, -75.0, -66.0),
                Vector3::new(25.0, -65.0, -66.0),
                Vector3::new(15.0, -65.0, -66.0),
            ],
            up,
        );
        // Deeper pit floor at z = -72.0 owned by `pit_below` (must NOT leak into bridge_cell query).
        let pit_floor = bsp_quad_collider(
            Some(pit_below),
            vec![
                Vector3::new(15.0, -75.0, -72.0),
                Vector3::new(25.0, -75.0, -72.0),
                Vector3::new(25.0, -65.0, -72.0),
                Vector3::new(15.0, -65.0, -72.0),
            ],
            up,
        );

        let seam_verts = vec![
            Vector3::new(-5.0, -5.0, 0.0),
            Vector3::new(5.0, -5.0, 0.0),
            Vector3::new(5.0, 5.0, 0.0),
            Vector3::new(-5.0, 5.0, 0.0),
        ];
        let mut bridge_vol = box_volume(0x018E, (15.0, 25.0), (-75.0, -65.0), (-66.0, -60.0));
        bridge_vol.portals.push(CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(0.0, 0.0, 1.0),
                d: 0.0,
            },
            aperture_vertices: seam_verts.clone(),
            reciprocal_visibility_vertices: None,
            positive_side: false,
            target: CellCollisionPortalTarget::EnvCell(0x0124),
            outdoor_building: None,
        });
        bridge_vol.portals.push(CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(0.0, 0.0, 1.0),
                d: 0.0,
            },
            aperture_vertices: seam_verts.clone(),
            reciprocal_visibility_vertices: None,
            positive_side: false,
            target: CellCollisionPortalTarget::EnvCell(0x0126),
            outdoor_building: None,
        });

        let mut under_vol = box_volume(0x0124, (15.0, 25.0), (-75.0, -65.0), (-72.0, -66.0));
        under_vol.portals.push(CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(0.0, 0.0, -1.0),
                d: 6.0,
            },
            aperture_vertices: seam_verts
                .iter()
                .map(|v| Vector3::new(v.x, v.y, 6.0))
                .collect(),
            reciprocal_visibility_vertices: None,
            positive_side: false,
            target: CellCollisionPortalTarget::EnvCell(0x018E),
            outdoor_building: None,
        });
        let pit_vol = box_volume(0x0126, (15.0, 25.0), (-75.0, -65.0), (-72.0, -66.0));

        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![bridge_wall, bridge_deck, pit_floor],
                vec![bridge_vol, under_vol, pit_vol],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        let cells = [bridge_cell];
        let res = scene
            .extract_walkable_surfaces(&WalkableSurfacesRequest {
                center: WorldPosition {
                    landblock_id: bridge_cell,
                    coords: Vector3::new(20.0, -70.0, -66.0),
                    rotation: Quaternion::identity(),
                },
                cell_ids: Some(&cells),
                radius: WalkableSurfacesRequest::DEFAULT_RADIUS_M,
                min_z_offset: None,
                max_z_offset: None,
                clearance_radius: WalkableSurfacesRequest::DEFAULT_CLEARANCE_RADIUS_M,
                limit: WalkableSurfacesRequest::DEFAULT_LIMIT,
            })
            .unwrap();

        assert_eq!(
            res.surfaces.len(),
            1,
            "bridge cell should return the z=-66 deck owned by downward portal neighbor and exclude z=-72 pit floor: {res:?}"
        );
        let pad = res.surfaces[0];
        assert_eq!(
            pad.position.landblock_id, bridge_cell,
            "standing pad on lower-cell bridge deck must report upper standing cell ID"
        );
        assert!((pad.position.coords.z - (-66.0)).abs() < 0.05);
        assert!((pad.position.coords.x - 20.0).abs() < 0.1);
        assert!((pad.position.coords.y - (-70.0)).abs() < 0.1);
    }

    #[test]
    fn walkable_surfaces_admits_thin_rooftop_outdoor_hatch_and_rejects_solid_roof_cap() {
        // Mirrors a 0.4m-thick horizontal watchtower stair hatch (`z in [28.8, 29.2]`) whose top
        // portal opens to `Outdoor`: waist/chest/head rise cleanly into outdoor sky, whereas a
        // solid roof cap without an outdoor portal must still reject low headroom.
        use holtburger_content::{
            CellCollisionPortal, OutdoorBuildingTransit, TerrainCellDiagonals, TerrainCollisionGrid,
        };

        let owner = Guid(0x5B9C_FFFF);
        let hatch_cell = Guid(0x5B9C_0107);
        let up = Vector3::new(0.0, 0.0, 1.0);
        let down = Vector3::new(0.0, 0.0, -1.0);

        let heights = vec![14.0_f32; 81];
        let samples = vec![0_u16; 81];
        let diagonals = TerrainCellDiagonals::for_landblock(owner.0);
        let flat_terrain = TerrainCollisionSurface::from_grid(TerrainCollisionGrid {
            grid_size: 9,
            tile_size: 24.0,
            heights: &heights,
            terrain_samples: &samples,
            cell_diagonals: &diagonals,
        })
        .unwrap();

        let stair_top = bsp_quad_collider(
            Some(hatch_cell),
            vec![
                Vector3::new(80.0, 154.0, 29.0),
                Vector3::new(82.0, 154.0, 29.0),
                Vector3::new(82.0, 156.0, 29.0),
                Vector3::new(80.0, 156.0, 29.0),
            ],
            up,
        );

        let mut open_hatch_vol = box_volume(0x0107, (80.0, 86.0), (154.0, 158.0), (28.8, 29.2));
        open_hatch_vol.portals.push(CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(0.0, 0.0, -1.0),
                d: 0.4,
            },
            aperture_vertices: vec![
                Vector3::new(-3.0, -2.0, 0.4),
                Vector3::new(3.0, -2.0, 0.4),
                Vector3::new(3.0, 2.0, 0.4),
                Vector3::new(-3.0, 2.0, 0.4),
            ],
            reciprocal_visibility_vertices: None,
            positive_side: false,
            target: CellCollisionPortalTarget::Outdoor,
            outdoor_building: Some(OutdoorBuildingTransit {
                building_index: 0,
                building_origin: Vector3::new(83.0, 156.0, 14.0),
            }),
        });

        let mut open_scene = CollisionScene::new();
        open_scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: flat_terrain.clone(),
                static_geometry: LandblockColliders::new(
                    vec![stair_top.clone()],
                    vec![open_hatch_vol],
                ),
            })
            .unwrap();

        let cells = [hatch_cell];
        let open_res = open_scene
            .extract_walkable_surfaces(&WalkableSurfacesRequest {
                center: WorldPosition {
                    landblock_id: hatch_cell,
                    coords: Vector3::new(81.0, 155.0, 29.0),
                    rotation: Quaternion::identity(),
                },
                cell_ids: Some(&cells),
                radius: WalkableSurfacesRequest::DEFAULT_RADIUS_M,
                min_z_offset: None,
                max_z_offset: None,
                clearance_radius: 0.25,
                limit: WalkableSurfacesRequest::DEFAULT_LIMIT,
            })
            .unwrap();
        assert_eq!(
            open_res.surfaces.len(),
            1,
            "thin outdoor rooftop hatch must expose its walkable stair-top pad: {open_res:?}"
        );
        assert_eq!(open_res.surfaces[0].position.landblock_id, hatch_cell);
        assert!((open_res.surfaces[0].position.coords.z - 29.0).abs() < 0.05);

        // Same 0.4m volume capped by a solid ceiling with no outdoor portal -> must be rejected.
        let roof_cap = bsp_quad_collider(
            Some(hatch_cell),
            vec![
                Vector3::new(80.0, 154.0, 29.2),
                Vector3::new(80.0, 156.0, 29.2),
                Vector3::new(82.0, 156.0, 29.2),
                Vector3::new(82.0, 154.0, 29.2),
            ],
            down,
        );
        let closed_vol = box_volume(0x0107, (80.0, 86.0), (154.0, 158.0), (28.8, 29.2));
        let mut closed_scene = CollisionScene::new();
        closed_scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: flat_terrain,
                static_geometry: LandblockColliders::new(
                    vec![stair_top, roof_cap],
                    vec![closed_vol],
                ),
            })
            .unwrap();
        let closed_res = closed_scene
            .extract_walkable_surfaces(&WalkableSurfacesRequest {
                center: WorldPosition {
                    landblock_id: hatch_cell,
                    coords: Vector3::new(81.0, 155.0, 29.0),
                    rotation: Quaternion::identity(),
                },
                cell_ids: Some(&cells),
                radius: WalkableSurfacesRequest::DEFAULT_RADIUS_M,
                min_z_offset: None,
                max_z_offset: None,
                clearance_radius: 0.25,
                limit: WalkableSurfacesRequest::DEFAULT_LIMIT,
            })
            .unwrap();
        assert!(
            closed_res.surfaces.is_empty(),
            "solid 0.4m roof crawlspace without an outdoor portal must stay rejected: {closed_res:?}"
        );
    }
}
