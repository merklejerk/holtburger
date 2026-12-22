//! Read-only preview evaluators (item use, salvage, vendor, spell, spatial ray/sweep/path/jump).

use std::sync::Arc;

use holtburger_common::position::WorldPosition;
use holtburger_common::properties::{EquipMask, WorldObjectExt as _};
use holtburger_common::{Guid, Quaternion, Vector3};
use holtburger_core::client::housing_payment::{HousingPaymentDraft, HousingPreviewRequest};
use holtburger_core::client::salvage::SalvageToolSelection;
use holtburger_core::client::spell_inspection::{SpellFormulaResult, SpellInspectionOutcome};
use holtburger_core::{ClientLifecycleState, JumpExtent, TargetedJumpTarget};
use holtburger_protocol::messages::combat::CombatMode;
use holtburger_world::context::WorldContext as _;
use holtburger_world::item_use::{ItemUseIntent, evaluate_item_use};
use holtburger_world::stats::VitalType;
use holtburger_world::vendor::VendorDraft;

use super::projections::{
    default_equipment_storage_policy, project_outdoor_coords, project_spell_inspection,
};
use super::{
    LiveApiEngine, SPELL_COMPONENTS_CAPABILITY, local_player_pose, map_rejection,
    run_targeted_jump_solver, spatial_anchor_and_cell, validate_finite_half_open_range,
    validate_finite_range, validate_optional_jump_power,
};
use crate::event_log::{project_salvage_evaluation, project_vendor_preview_result};
use crate::hooks::{ApiError, ApiErrorCode, ApiResult, parse_outdoor_coords_or_position};
use crate::housing_views::HousingPaymentPreviewView;
use crate::sheet_views::{
    MAX_PROGRESSION_PREVIEW_INTENTS, ProgressionEvaluationView, ProgressionPreview,
    ProgressionQuoteOutcomeView,
};
use crate::types::{
    ApiPreviewRequest, ApiPreviewResponse, DEFAULT_SPHERE_SWEEP_RADIUS, IndoorPathPreview,
    InventoryPreviewView, ItemUseTargetPreview, JumpToPreview, MAX_INDOOR_PATH_CELL_FILTER_IDS,
    MAX_RAYCAST_BATCH, MissingSpellComponentView, OutdoorAvoidZoneSpec, OutdoorCoordsPreview,
    OutdoorPathPreview, RaycastHitView, RaycastPreview, RaycastSpec, SpellCastReadinessView,
    SphereSweepPreview, WalkableSurfaceJumpView, WalkableSurfaceView, WalkableSurfacesPreview,
};

impl LiveApiEngine {
    /// Evaluates pure read-only world previews synchronously via `handle.read(...)`.
    pub async fn preview(&self, request: ApiPreviewRequest) -> ApiResult<ApiPreviewResponse> {
        match request {
            ApiPreviewRequest::ItemUseTarget { source, target } => {
                let preview = self
                    .read_runtime(move |ctx| {
                        if !matches!(ctx.lifecycle(), ClientLifecycleState::InWorld) {
                            return ItemUseTargetPreview {
                                eligible: false,
                                reason: Some("Character is not in the world.".into()),
                                lockpick_success_percent: None,
                            };
                        }
                        match evaluate_item_use(
                            ctx.world(),
                            &ItemUseIntent::Targeted { source, target },
                        ) {
                            Ok(_) => ItemUseTargetPreview {
                                eligible: true,
                                reason: None,
                                lockpick_success_percent: ctx
                                    .world()
                                    .estimate_lockpick_success_percent(source, target),
                            },
                            Err(reason) => ItemUseTargetPreview {
                                eligible: false,
                                reason: Some(reason),
                                lockpick_success_percent: None,
                            },
                        }
                    })
                    .await?;
                Ok(ApiPreviewResponse::ItemUseTarget(preview))
            }
            ApiPreviewRequest::Salvage { tool, items } => {
                let selection = match tool {
                    Some(guid) => SalvageToolSelection::Exact { guid },
                    None => SalvageToolSelection::Discover { preferred: None },
                };
                let eval = self
                    .read_runtime(move |ctx| ctx.preview_salvage(selection, &items))
                    .await?;
                Ok(ApiPreviewResponse::Salvage {
                    outcome: project_salvage_evaluation(&eval),
                })
            }
            ApiPreviewRequest::Vendor { trade, fill } => {
                let draft = VendorDraft::from(trade);
                let vendor = draft.vendor;
                let fill = fill
                    .map(|options| {
                        let catalog = self
                            .inner
                            .catalogs
                            .as_ref()
                            .map(|catalogs| Arc::clone(&catalogs.spell_components))
                            .ok_or_else(|| ApiError::unsupported(SPELL_COMPONENTS_CAPABILITY))?;
                        Ok::<_, ApiError>((catalog, options))
                    })
                    .transpose()?;
                let outcome = self
                    .read_runtime(move |ctx| {
                        ctx.preview_vendor_trade(
                            draft,
                            fill.as_ref()
                                .map(|(catalog, options)| (catalog.as_ref(), options)),
                        )
                    })
                    .await?;
                Ok(ApiPreviewResponse::Vendor(project_vendor_preview_result(
                    vendor, outcome,
                )))
            }
            ApiPreviewRequest::SpellInspection { spell_id } => {
                let catalog_base_mana = self
                    .inner
                    .catalogs
                    .as_ref()
                    .and_then(|c| c.spells.get(spell_id))
                    .map(|s| s.base_mana);
                let component_catalog = self
                    .inner
                    .catalogs
                    .as_ref()
                    .map(|c| Arc::clone(&c.spell_components));
                let (outcome, readiness) = self
                    .read_runtime(move |ctx| {
                        let outcome = ctx.inspect_spell(spell_id);
                        let world = ctx.world();
                        let player_guid = world.player.guid;
                        let known = ctx.known_spells().map(|ids| ids.contains(&spell_id));
                        let has_caster_equipped = !player_guid.is_null()
                            && world.iter_visible_entities().any(|entity| {
                                world.equipment_mask(entity.guid).is_some_and(|mask| {
                                    mask.intersects(EquipMask::CASTER)
                                        && entity.wielder_id() == Some(player_guid)
                                })
                            });
                        let in_magic_mode = world.player_combat_mode() == CombatMode::Magic;
                        let base_mana = catalog_base_mana
                            .or_else(|| world.spell_catalog.get(spell_id).map(|s| s.base_mana));
                        let current_mana =
                            world.player.vitals.get(&VitalType::Mana).map(|v| v.current);
                        let sufficient_mana =
                            base_mana.zip(current_mana).map(|(cost, mana)| mana >= cost);
                        let (has_components, missing_components) = if !world
                            .spell_components_required()
                        {
                            (Some(true), None)
                        } else {
                            match (&outcome, component_catalog.as_deref()) {
                                (
                                    SpellInspectionOutcome::Ready {
                                        formula: SpellFormulaResult::Ready { components },
                                        ..
                                    },
                                    Some(catalog),
                                ) => {
                                    match holtburger_world::spell::formula::evaluate_component_availability(
                                        world,
                                        *components,
                                        |id| catalog.get(&id).and_then(|c| c.wcid),
                                    ) {
                                        holtburger_world::spell::formula::SpellComponentAvailability::Pending => {
                                            (None, None)
                                        }
                                        holtburger_world::spell::formula::SpellComponentAvailability::Evaluated {
                                            missing,
                                        } if missing.is_empty() => (Some(true), None),
                                        holtburger_world::spell::formula::SpellComponentAvailability::Evaluated {
                                            missing,
                                        } => {
                                            let views = missing
                                                .into_iter()
                                                .map(|item| MissingSpellComponentView {
                                                    component_id: item.component_id,
                                                    name: catalog
                                                        .get(&item.component_id)
                                                        .map(|c| c.name.clone()),
                                                    wcid: item.wcid,
                                                    required: item.required,
                                                    available: item.available,
                                                })
                                                .collect();
                                            (Some(false), Some(views))
                                        }
                                    }
                                }
                                _ => (None, None),
                            }
                        };
                        (
                            outcome,
                            SpellCastReadinessView {
                                known,
                                has_caster_equipped,
                                in_magic_mode,
                                sufficient_mana,
                                has_components,
                                missing_components,
                            },
                        )
                    })
                    .await?;
                Ok(ApiPreviewResponse::SpellInspection {
                    outcome: project_spell_inspection(
                        outcome,
                        readiness,
                        self.inner
                            .catalogs
                            .as_ref()
                            .map(|catalogs| catalogs.spell_components.as_ref()),
                    ),
                })
            }
            ApiPreviewRequest::Progression { intents } => {
                if intents.is_empty() || intents.len() > MAX_PROGRESSION_PREVIEW_INTENTS {
                    return Err(ApiError::invalid(format!(
                        "progression preview batch size must be in 1..={MAX_PROGRESSION_PREVIEW_INTENTS}"
                    )));
                }
                let evaluations = self
                    .read_runtime(move |ctx| {
                        intents
                            .into_iter()
                            .map(|intent| {
                                let outcome = ProgressionQuoteOutcomeView::from(
                                    ctx.evaluate_progression(intent.into()),
                                );
                                ProgressionEvaluationView { intent, outcome }
                            })
                            .collect()
                    })
                    .await?;
                Ok(ApiPreviewResponse::Progression(ProgressionPreview {
                    evaluations,
                }))
            }
            ApiPreviewRequest::Inventory { intent } => {
                let preview = self
                    .read_runtime(move |ctx| {
                        let storage = default_equipment_storage_policy(ctx.world());
                        InventoryPreviewView::from(ctx.preview_inventory(intent, &storage))
                    })
                    .await?;
                Ok(ApiPreviewResponse::Inventory { outcome: preview })
            }
            ApiPreviewRequest::HousingPayment {
                crystal,
                purpose,
                items,
                operation,
            } => {
                let request = HousingPreviewRequest {
                    sequence: 0,
                    draft: HousingPaymentDraft {
                        crystal,
                        purpose,
                        items,
                    },
                    operation,
                };
                let outcome = self
                    .read_runtime(move |ctx| {
                        ctx.preview_housing_payment(&request)
                            .unwrap_or_else(|reason| HousingPaymentPreviewView::Rejected { reason })
                    })
                    .await?;
                Ok(ApiPreviewResponse::HousingPayment { outcome })
            }
            ApiPreviewRequest::Raycast {
                rays,
                include_dynamic_doors,
            } => {
                if rays.is_empty() || rays.len() > MAX_RAYCAST_BATCH {
                    return Err(ApiError::invalid(format!(
                        "raycast batch size must be in 1..={MAX_RAYCAST_BATCH}"
                    )));
                }
                self.read_runtime(move |ctx| -> ApiResult<ApiPreviewResponse> {
                    let Some(scene) = ctx.collision_scene() else {
                        return Err(ApiError::unsupported("world.spatial"));
                    };
                    let default_origin = local_player_pose(ctx.world()).map(|mut p| {
                        p.coords.z += 1.5;
                        p
                    });
                    let entity_snapshot = if include_dynamic_doors {
                        ctx.world().scene.entity_collision_snapshot().ok()
                    } else {
                        None
                    };
                    let door_partition = if include_dynamic_doors {
                        ctx.world().collect_solid_doors(entity_snapshot.as_deref())
                    } else {
                        holtburger_world::SolidDoorPartition::default()
                    };
                    let snapshot_door_guids = door_partition.snapshot_guids;
                    let fallback_doors = door_partition.fallback;
                    let mut results = Vec::with_capacity(rays.len());
                    for RaycastSpec { from, to } in rays {
                        let origin = from
                            .map(crate::types::RaycastPoint::to_world_position)
                            .or(default_origin)
                            .ok_or_else(|| {
                                ApiError::invalid(
                                    "raycast `from` omitted and local player position is unavailable",
                                )
                            })?;
                        let to = to.to_world_position();
                        if origin.landblock_id.is_null() || to.landblock_id.is_null() {
                            return Err(ApiError::invalid(
                                "raycast `from` and `to` require non-null landblockId",
                            ));
                        }
                        let origin_global = origin.global_coords();
                        let displacement = to.global_coords() - origin_global;
                        let distance = displacement.length();
                        if !distance.is_finite() {
                            return Err(ApiError::invalid("raycast coordinates must be finite"));
                        }
                        let (anchor, previous_cell) = spatial_anchor_and_cell(origin.landblock_id);
                        if distance <= 1e-5 {
                            results.push(raycast_miss(false));
                            continue;
                        }
                        let direction = displacement * (1.0 / distance);
                        let req = holtburger_world::StaticSurfaceRayRequest {
                            anchor,
                            start: origin.coords,
                            direction,
                            maximum_distance: distance,
                            previous_cell,
                            filter: holtburger_world::PhysicalCollisionFilter::ALL,
                        };
                        let mut entry = if !snapshot_door_guids.is_empty()
                            && let Some(entities) = entity_snapshot.as_ref()
                        {
                            let query = scene
                                .cast_surface_ray_with_policy(
                                    entities,
                                    req,
                                    holtburger_world::CollisionQueryPolicy::AllowUncoveredQuery,
                                    |body_id| {
                                        matches!(
                                            body_id,
                                            holtburger_world::SpatialBodyId::Entity(guid)
                                                if snapshot_door_guids.contains(&guid)
                                        )
                                    },
                                )
                                .map_err(|e| ApiError::invalid(e.to_string()))?;
                            let uncovered = query.unavailable_owner.is_some();
                            match query.value {
                                Some(holtburger_world::CollisionSurfaceRayHit::Environment(
                                    hit,
                                )) => raycast_hit(
                                    anchor,
                                    hit.distance,
                                    hit.point,
                                    hit.normal,
                                    hit.placement.committed_cell(),
                                    None,
                                    uncovered,
                                ),
                                Some(holtburger_world::CollisionSurfaceRayHit::Entity(hit)) => {
                                    let entity_guid = match hit.proof.body_id() {
                                        holtburger_world::SpatialBodyId::Entity(guid) => Some(guid),
                                        _ => None,
                                    };
                                    raycast_hit(
                                        anchor,
                                        hit.distance,
                                        hit.point,
                                        hit.normal,
                                        hit.placement.committed_cell(),
                                        entity_guid,
                                        uncovered,
                                    )
                                }
                                None => raycast_miss(uncovered),
                            }
                        } else {
                            let query = scene
                                .cast_static_surface_ray_with_policy(
                                    req,
                                    holtburger_world::CollisionQueryPolicy::AllowUncoveredQuery,
                                )
                                .map_err(|e| ApiError::invalid(e.to_string()))?;
                            let uncovered = query.unavailable_owner.is_some();
                            match query.value {
                                Some(hit) => raycast_hit(
                                    anchor,
                                    hit.distance,
                                    hit.point,
                                    hit.normal,
                                    hit.placement.committed_cell(),
                                    None,
                                    uncovered,
                                ),
                                None => raycast_miss(uncovered),
                            }
                        };
                        if include_dynamic_doors && !fallback_doors.is_empty() {
                            let max_door_dist = entry.distance.unwrap_or(distance);
                            let mut closest_door: Option<(f32, Vector3, Guid, Guid)> = None;
                            for door in &fallback_doors {
                                if let Some((hit_t, normal)) =
                                    holtburger_world::ray_intersects_vertical_cylinder(
                                        origin_global,
                                        direction,
                                        max_door_dist,
                                        door.position.global_coords(),
                                        holtburger_world::DYNAMIC_DOOR_RAY_RADIUS * door.scale,
                                        holtburger_world::DYNAMIC_DOOR_RAY_HEIGHT * door.scale,
                                    )
                                    && closest_door.is_none_or(|(best_t, ..)| hit_t < best_t)
                                {
                                    closest_door = Some((
                                        hit_t,
                                        normal,
                                        door.guid,
                                        door.position.landblock_id,
                                    ));
                                }
                            }
                            if let Some((hit_t, normal, door_guid, door_cell)) = closest_door {
                                entry = raycast_hit(
                                    anchor,
                                    hit_t,
                                    origin.coords + direction * hit_t,
                                    normal,
                                    WorldPosition::is_indoor_cell_id(door_cell)
                                        .then_some(door_cell),
                                    Some(door_guid),
                                    false,
                                );
                            }
                        }
                        results.push(entry);
                    }
                    Ok(ApiPreviewResponse::Raycast(RaycastPreview { results }))
                })
                .await?
            }
            ApiPreviewRequest::SphereSweep {
                from,
                to,
                radius,
                height_offset,
            } => {
                let radius = validate_finite_half_open_range(
                    radius.unwrap_or(DEFAULT_SPHERE_SWEEP_RADIUS),
                    0.01,
                    5.0,
                    "sphere-sweep radius",
                )?;
                if let Some(offset) = height_offset {
                    validate_finite_range(offset, -5.0, 10.0, "sphere-sweep heightOffset")?;
                }
                self.read_runtime(move |ctx| -> ApiResult<ApiPreviewResponse> {
                    let Some(scene) = ctx.collision_scene() else {
                        return Err(ApiError::unsupported("world.spatial"));
                    };
                    let mut origin = match from {
                        Some(explicit) => explicit,
                        None => {
                            let mut p = local_player_pose(ctx.world()).ok_or_else(|| {
                                ApiError::invalid(
                                    "sphere-sweep `from` omitted and local player position is unavailable",
                                )
                            })?;
                            if height_offset.is_none() {
                                p.coords.z += 0.5;
                            }
                            p
                        }
                    };
                    let mut target = to;
                    if let Some(offset) = height_offset {
                        origin.coords.z += offset;
                        target.coords.z += offset;
                    }
                    if origin.landblock_id.is_null() || target.landblock_id.is_null() {
                        return Err(ApiError::invalid(
                            "sphere-sweep `from` and `to` require non-null landblockId",
                        ));
                    }
                    let displacement = target.global_coords() - origin.global_coords();
                    if !displacement.length().is_finite() {
                        return Err(ApiError::invalid("sphere-sweep coordinates must be finite"));
                    }
                    let (anchor, previous_cell) = spatial_anchor_and_cell(origin.landblock_id);
                    let req = holtburger_world::StaticSphereSweepRequest {
                        anchor,
                        start: origin.coords,
                        displacement,
                        previous_cell,
                        radius,
                        filter: holtburger_world::PhysicalCollisionFilter::ALL,
                    };
                    let query = scene
                        .sweep_static_sphere_with_policy(
                            req,
                            holtburger_world::CollisionQueryPolicy::AllowUncoveredQuery,
                        )
                        .map_err(|e| ApiError::invalid(e.to_string()))?;
                    let (blocked, fraction, normal) = match query.value {
                        Some(hit) => (true, hit.time_of_impact, Some(hit.normal)),
                        None => (false, 1.0, None),
                    };
                    let point = origin.coords + displacement * fraction;
                    Ok(ApiPreviewResponse::SphereSweep(SphereSweepPreview {
                        blocked,
                        anchor,
                        fraction,
                        point,
                        normal,
                        uncovered: query.unavailable_owner.is_some(),
                    }))
                })
                .await?
            }
            ApiPreviewRequest::OutdoorCoords { coords, position } => {
                let mut target_pos = parse_outdoor_coords_or_position(
                    coords.as_deref(),
                    position,
                    "outdoor-coords",
                )?;
                let sample_terrain = position.is_none();
                self.read_runtime(move |ctx| -> ApiResult<ApiPreviewResponse> {
                    let mut terrain_resident = false;
                    if sample_terrain && let Some(scene) = ctx.collision_scene() {
                        let (anchor, previous_cell) =
                            spatial_anchor_and_cell(target_pos.landblock_id);
                        let req = holtburger_world::StaticSurfaceRayRequest {
                            anchor,
                            start: Vector3::new(target_pos.coords.x, target_pos.coords.y, 1000.0),
                            direction: Vector3::new(0.0, 0.0, -1.0),
                            maximum_distance: 2000.0,
                            previous_cell,
                            filter: holtburger_world::PhysicalCollisionFilter::ALL,
                        };
                        if let Ok(query) = scene.cast_static_surface_ray_with_policy(
                            req,
                            holtburger_world::CollisionQueryPolicy::AllowUncoveredQuery,
                        ) && query.unavailable_owner.is_none()
                            && let Some(hit) = query.value
                        {
                            terrain_resident = true;
                            target_pos.coords.z = hit.point.z;
                        }
                    }
                    let outdoor_coords = project_outdoor_coords(target_pos).ok_or_else(|| {
                        ApiError::invalid("position could not be converted to outdoor coords")
                    })?;
                    Ok(ApiPreviewResponse::OutdoorCoords(OutdoorCoordsPreview {
                        position: target_pos,
                        outdoor_coords,
                        terrain_resident,
                    }))
                })
                .await?
            }
            ApiPreviewRequest::JumpTo {
                from,
                target,
                normal,
                power,
                include_trajectory,
            } => {
                let jump_target =
                    TargetedJumpTarget::new(target, normal).map_err(ApiError::invalid)?;
                let jump_power = validate_optional_jump_power(power)?;
                let base_snapshot = self
                    .read_runtime(|ctx| -> ApiResult<holtburger_core::TargetedJumpSnapshot> {
                        if ctx.collision_scene().is_none() {
                            return Err(ApiError::unsupported("world.spatial"));
                        }
                        ctx.targeted_jump_snapshot().map_err(map_rejection)
                    })
                    .await??;
                let snapshot = match from {
                    Some(takeoff) => base_snapshot
                        .with_takeoff_position(takeoff)
                        .map_err(ApiError::invalid)?,
                    None => base_snapshot,
                };
                let solution =
                    run_targeted_jump_solver(snapshot, jump_target, jump_power, include_trajectory)
                        .await?;
                Ok(ApiPreviewResponse::JumpTo(JumpToPreview {
                    reachable: solution.reachable,
                    power: solution.power.map(JumpExtent::get),
                    landed_position: solution.landed_position,
                    apex_z: solution.apex_z,
                    flight_duration_ms: solution.flight_duration_ms,
                    reason: solution.reason,
                    attempts: solution.attempts,
                    trajectory: include_trajectory.then_some(solution.trajectory),
                }))
            }
            ApiPreviewRequest::WalkableSurfaces {
                center,
                cell_ids,
                radius,
                min_z_offset,
                max_z_offset,
                clearance_radius,
                limit,
                check_jump_reachable,
                from,
            } => {
                self.preview_walkable_surfaces(WalkableSurfacesQuery {
                    center,
                    cell_ids,
                    radius,
                    min_z_offset,
                    max_z_offset,
                    clearance_radius,
                    limit,
                    check_jump_reachable,
                    from,
                })
                .await
            }
            ApiPreviewRequest::OutdoorPath {
                from,
                to,
                avoid_positions,
                clearance_radius,
                arrival_radius,
                spacing,
                min_slope_normal_z,
                include_dynamic_doors,
                avoid_portals,
            } => {
                use holtburger_world::{OutdoorAvoidZone, OutdoorPathRequest};

                if !to.coords.x.is_finite()
                    || !to.coords.y.is_finite()
                    || !to.coords.z.is_finite()
                    || to.landblock_id.is_null()
                    || !to.is_outdoor_frame()
                {
                    return Err(ApiError::invalid(
                        "outdoor-path `to` must be a finite outdoor WorldPosition (use `kind: \"indoor-path\"` indoors)",
                    ));
                }
                let to = to
                    .normalize_outdoor_landblock_frame()
                    .map_err(|_| ApiError::invalid("outdoor-path `to` is outside Dereth bounds"))?;
                let spacing = validate_finite_range(
                    spacing.unwrap_or(OutdoorPathRequest::DEFAULT_SPACING_M),
                    OutdoorPathRequest::MIN_SPACING_M,
                    OutdoorPathRequest::MAX_SPACING_M,
                    "outdoor-path spacing",
                )?;
                let clearance_radius = validate_finite_range(
                    clearance_radius.unwrap_or(OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M),
                    OutdoorPathRequest::MIN_CLEARANCE_RADIUS_M,
                    OutdoorPathRequest::MAX_CLEARANCE_RADIUS_M,
                    "outdoor-path clearanceRadius",
                )?;
                let arrival_radius = validate_finite_range(
                    arrival_radius.unwrap_or(OutdoorPathRequest::DEFAULT_ARRIVAL_RADIUS_M),
                    0.0,
                    OutdoorPathRequest::MAX_ARRIVAL_RADIUS_M,
                    "outdoor-path arrivalRadius",
                )?;
                let min_slope_normal_z = validate_finite_half_open_range(
                    min_slope_normal_z.unwrap_or(holtburger_world::RETAIL_WALKABLE_NORMAL_Z),
                    0.0,
                    1.0,
                    "outdoor-path minSlopeNormalZ",
                )?;
                let raw_avoids = avoid_positions.unwrap_or_default();
                if raw_avoids.len() > OutdoorPathRequest::MAX_AVOID_ZONES {
                    return Err(ApiError::invalid(format!(
                        "outdoor-path `avoidPositions` exceeds max {} entries",
                        OutdoorPathRequest::MAX_AVOID_ZONES
                    )));
                }
                let mut avoid_zones = Vec::with_capacity(raw_avoids.len());
                for OutdoorAvoidZoneSpec { position, radius } in raw_avoids {
                    if !position.coords.x.is_finite()
                        || !position.coords.y.is_finite()
                        || !position.coords.z.is_finite()
                        || position.landblock_id.is_null()
                        || !position.is_outdoor_frame()
                    {
                        return Err(ApiError::invalid(
                            "outdoor-path `avoidPositions` entries must have finite outdoor WorldPositions",
                        ));
                    }
                    let radius = validate_finite_range(
                        radius.unwrap_or(OutdoorAvoidZone::DEFAULT_RADIUS_M),
                        OutdoorAvoidZone::MIN_RADIUS_M,
                        OutdoorAvoidZone::MAX_RADIUS_M,
                        "outdoor-path avoidPositions radius",
                    )?;
                    avoid_zones.push(OutdoorAvoidZone { position, radius });
                }
                let terrain_source = self
                    .inner
                    .catalogs
                    .as_ref()
                    .and_then(|catalogs| catalogs.terrain.as_ref())
                    .map(Arc::clone);
                let (scene, from_pos, blocking_doors, solid_obstacles, portal_hazards) = self
                    .read_runtime(move |ctx| -> ApiResult<_> {
                        let Some(scene) = ctx.collision_scene() else {
                            return Err(ApiError::unsupported("world.spatial"));
                        };
                        let resolved_from = from
                            .or_else(|| local_player_pose(ctx.world()))
                            .ok_or_else(|| {
                                ApiError::invalid(
                                    "outdoor-path `from` omitted and local player position is unavailable",
                                )
                            })?;
                        let doors = if include_dynamic_doors {
                            ctx.world()
                                .collect_path_door_obstacles(|pos| pos.is_outdoor_frame())
                        } else {
                            Vec::new()
                        };
                        let solids = ctx
                            .world()
                            .collect_path_solid_obstacles(|pos| pos.is_outdoor_frame());
                        let portal_hazards = if avoid_portals {
                            ctx.world()
                                .collect_path_portal_hazards(|pos| pos.is_outdoor_frame())
                        } else {
                            Vec::new()
                        };
                        Ok((scene, resolved_from, doors, solids, portal_hazards))
                    })
                    .await??;
                if !from_pos.coords.x.is_finite()
                    || !from_pos.coords.y.is_finite()
                    || !from_pos.coords.z.is_finite()
                    || from_pos.landblock_id.is_null()
                    || !from_pos.is_outdoor_frame()
                {
                    return Err(ApiError::invalid(
                        "outdoor-path `from` must be a finite outdoor WorldPosition (use `kind: \"indoor-path\"` indoors)",
                    ));
                }
                let from_pos = from_pos.normalize_outdoor_landblock_frame().map_err(|_| {
                    ApiError::invalid("outdoor-path `from` is outside Dereth bounds")
                })?;
                let from_global = from_pos.global_coords();
                let to_global = to.global_coords();
                append_outdoor_portal_avoid_zones(
                    &mut avoid_zones,
                    portal_hazards,
                    to_global,
                    clearance_radius,
                );
                let planar_dist = (to_global.x - from_global.x).hypot(to_global.y - from_global.y);
                if planar_dist > OutdoorPathRequest::MAX_MACRO_RANGE_M {
                    return Err(ApiError::invalid(format!(
                        "outdoor-path distance ({planar_dist:.0}m) exceeds max macro range {}m",
                        OutdoorPathRequest::MAX_MACRO_RANGE_M
                    )));
                }
                let result = tokio::task::spawn_blocking(move || {
                    scene.find_outdoor_path(&OutdoorPathRequest {
                        from: from_pos,
                        to,
                        min_slope_normal_z,
                        spacing,
                        clearance_radius,
                        arrival_radius,
                        avoid_zones: &avoid_zones,
                        blocking_doors: &blocking_doors,
                        solid_obstacles: &solid_obstacles,
                        macro_terrain: terrain_source.as_deref(),
                    })
                })
                .await
                .map_err(|e| {
                    ApiError::new(
                        ApiErrorCode::Internal,
                        format!("outdoor-path worker failed: {e}"),
                    )
                })?
                .ok_or_else(|| {
                    ApiError::invalid(
                        "outdoor-path `from` landblock is not resident in the collision scene",
                    )
                })?;
                Ok(ApiPreviewResponse::OutdoorPath(OutdoorPathPreview {
                    reachable: result.reachable,
                    reached_goal: result.reached_goal,
                    waypoints: result.waypoints,
                    total_distance: result.total_distance,
                    macro_remaining_distance: result.macro_remaining_distance,
                    blocked_by_door: result.blocked_by_door,
                    failure_reason: result.failure_reason,
                }))
            }
            ApiPreviewRequest::IndoorPath {
                from,
                to,
                corridor_cell_ids,
                avoid_cell_ids,
                max_drop_height,
                spacing,
                clearance_radius,
                arrival_radius,
                include_dynamic_doors,
                avoid_portals,
            } => {
                use holtburger_world::IndoorPathRequest;

                let max_drop_height = validate_finite_range(
                    max_drop_height.unwrap_or(holtburger_world::RETAIL_GROUNDED_STEP_DOWN_M),
                    IndoorPathRequest::MIN_DROP_HEIGHT_M,
                    IndoorPathRequest::MAX_DROP_HEIGHT_M,
                    "indoor-path maxDropHeight",
                )?;
                let spacing = validate_finite_range(
                    spacing.unwrap_or(IndoorPathRequest::DEFAULT_SPACING_M),
                    IndoorPathRequest::MIN_SPACING_M,
                    IndoorPathRequest::MAX_SPACING_M,
                    "indoor-path spacing",
                )?;
                let clearance_radius = validate_finite_range(
                    clearance_radius.unwrap_or(IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M),
                    IndoorPathRequest::MIN_CLEARANCE_RADIUS_M,
                    IndoorPathRequest::MAX_CLEARANCE_RADIUS_M,
                    "indoor-path clearanceRadius",
                )?;
                let arrival_radius = validate_finite_range(
                    arrival_radius.unwrap_or(IndoorPathRequest::DEFAULT_ARRIVAL_RADIUS_M),
                    0.0,
                    IndoorPathRequest::MAX_ARRIVAL_RADIUS_M,
                    "indoor-path arrivalRadius",
                )?;
                if !to.coords.x.is_finite()
                    || !to.coords.y.is_finite()
                    || !to.coords.z.is_finite()
                    || !to.is_indoors()
                {
                    return Err(ApiError::invalid(
                        "indoor-path `to` must be a finite indoor EnvCell WorldPosition",
                    ));
                }
                let to_prefix = to.landblock_id.0 & 0xffff_0000;
                if let Some(ids) = corridor_cell_ids.as_ref() {
                    if ids.is_empty() || ids.len() > MAX_INDOOR_PATH_CELL_FILTER_IDS {
                        return Err(ApiError::invalid(format!(
                            "indoor-path `corridorCellIds` must contain 1..={MAX_INDOOR_PATH_CELL_FILTER_IDS} indoor cell GUIDs"
                        )));
                    }
                    if ids.iter().any(|id| {
                        (id.0 & 0xffff_0000) != to_prefix || !WorldPosition::is_indoor_cell_id(*id)
                    }) {
                        return Err(ApiError::invalid(
                            "indoor-path `corridorCellIds` must all be indoor EnvCell GUIDs in the same landblock as `to`",
                        ));
                    }
                }
                let avoid_ids = avoid_cell_ids.unwrap_or_default();
                if avoid_ids.len() > MAX_INDOOR_PATH_CELL_FILTER_IDS {
                    return Err(ApiError::invalid(format!(
                        "indoor-path `avoidCellIds` must contain at most {MAX_INDOOR_PATH_CELL_FILTER_IDS} indoor cell GUIDs"
                    )));
                }
                if avoid_ids.iter().any(|id| {
                    (id.0 & 0xffff_0000) != to_prefix || !WorldPosition::is_indoor_cell_id(*id)
                }) {
                    return Err(ApiError::invalid(
                        "indoor-path `avoidCellIds` must all be indoor EnvCell GUIDs in the same landblock as `to`",
                    ));
                }
                let (scene, from_pos, blocking_doors, solid_obstacles, avoid_positions) = self
                    .read_runtime(move |ctx| -> ApiResult<_> {
                        let Some(scene) = ctx.collision_scene() else {
                            return Err(ApiError::unsupported("world.spatial"));
                        };
                        let resolved_from = from
                            .or_else(|| local_player_pose(ctx.world()))
                            .ok_or_else(|| {
                                ApiError::invalid(
                                    "indoor-path `from` omitted and local player position is unavailable",
                                )
                            })?;
                        let doors = if include_dynamic_doors {
                            ctx.world().collect_path_door_obstacles(|pos| {
                                (pos.landblock_id.0 & 0xffff_0000) == to_prefix
                            })
                        } else {
                            Vec::new()
                        };
                        let solids = ctx.world().collect_path_solid_obstacles(|pos| {
                            (pos.landblock_id.0 & 0xffff_0000) == to_prefix
                        });
                        let portal_hazards = if avoid_portals {
                            ctx.world().collect_path_portal_hazards(|pos| {
                                (pos.landblock_id.0 & 0xffff_0000) == to_prefix
                            })
                        } else {
                            Vec::new()
                        };
                        Ok((scene, resolved_from, doors, solids, portal_hazards))
                    })
                    .await??;
                if !from_pos.coords.x.is_finite()
                    || !from_pos.coords.y.is_finite()
                    || !from_pos.coords.z.is_finite()
                    || !from_pos.is_indoors()
                {
                    return Err(ApiError::invalid(
                        "indoor-path `from` must be a finite indoor EnvCell WorldPosition",
                    ));
                }
                if (from_pos.landblock_id.0 & 0xffff_0000) != to_prefix {
                    return Err(ApiError::invalid(
                        "indoor-path `from` and `to` must belong to the same dungeon landblock",
                    ));
                }
                let result = tokio::task::spawn_blocking(move || {
                    scene.find_indoor_path(&IndoorPathRequest {
                        from: from_pos,
                        to,
                        corridor_cell_ids: corridor_cell_ids.as_deref(),
                        avoid_cell_ids: &avoid_ids,
                        avoid_positions: &avoid_positions,
                        max_drop_height,
                        spacing,
                        clearance_radius,
                        arrival_radius,
                        blocking_doors: &blocking_doors,
                        solid_obstacles: &solid_obstacles,
                    })
                })
                .await
                .map_err(|e| {
                    ApiError::new(
                        ApiErrorCode::Internal,
                        format!("indoor-path worker failed: {e}"),
                    )
                })?
                .ok_or_else(|| {
                    ApiError::invalid(
                        "indoor-path dungeon landblock is not currently resident in the collision scene",
                    )
                })?;
                Ok(ApiPreviewResponse::IndoorPath(IndoorPathPreview {
                    reachable: result.reachable,
                    waypoints: result.waypoints,
                    visited_cell_ids: result.visited_cell_ids,
                    total_distance: result.total_distance,
                    blocked_by_door: result.blocked_by_door,
                    drop_waypoint_indices: result.drop_waypoint_indices,
                    failure_reason: result.failure_reason,
                }))
            }
        }
    }

    async fn preview_walkable_surfaces(
        &self,
        query: WalkableSurfacesQuery,
    ) -> ApiResult<ApiPreviewResponse> {
        use holtburger_world::WalkableSurfacesRequest;

        let WalkableSurfacesQuery {
            center,
            cell_ids,
            radius,
            min_z_offset,
            max_z_offset,
            clearance_radius,
            limit,
            check_jump_reachable,
            from,
        } = query;

        let radius = validate_finite_range(
            radius.unwrap_or(WalkableSurfacesRequest::DEFAULT_RADIUS_M),
            WalkableSurfacesRequest::MIN_RADIUS_M,
            WalkableSurfacesRequest::MAX_RADIUS_M,
            "walkable-surfaces radius",
        )?;
        let clearance_radius = validate_finite_range(
            clearance_radius.unwrap_or(WalkableSurfacesRequest::DEFAULT_CLEARANCE_RADIUS_M),
            WalkableSurfacesRequest::MIN_CLEARANCE_RADIUS_M,
            WalkableSurfacesRequest::MAX_CLEARANCE_RADIUS_M,
            "walkable-surfaces clearanceRadius",
        )?;
        let limit = limit.unwrap_or(WalkableSurfacesRequest::DEFAULT_LIMIT);
        if limit == 0 || limit > WalkableSurfacesRequest::MAX_LIMIT {
            return Err(ApiError::invalid(format!(
                "walkable-surfaces limit must be in 1..={}",
                WalkableSurfacesRequest::MAX_LIMIT
            )));
        }
        if let Some(v) = min_z_offset
            && !v.is_finite()
        {
            return Err(ApiError::invalid(
                "walkable-surfaces minZOffset must be finite",
            ));
        }
        if let Some(v) = max_z_offset
            && !v.is_finite()
        {
            return Err(ApiError::invalid(
                "walkable-surfaces maxZOffset must be finite",
            ));
        }
        if let (Some(lo), Some(hi)) = (min_z_offset, max_z_offset)
            && lo > hi
        {
            return Err(ApiError::invalid(
                "walkable-surfaces minZOffset must be <= maxZOffset",
            ));
        }
        if let Some(ids) = cell_ids.as_ref() {
            if ids.is_empty() || ids.len() > WalkableSurfacesRequest::MAX_CELL_IDS {
                return Err(ApiError::invalid(format!(
                    "walkable-surfaces `cellIds` must contain 1..={} indoor EnvCell GUIDs",
                    WalkableSurfacesRequest::MAX_CELL_IDS
                )));
            }
            if ids.iter().any(|id| !WorldPosition::is_indoor_cell_id(*id)) {
                return Err(ApiError::invalid(
                    "walkable-surfaces `cellIds` must all be indoor EnvCell GUIDs",
                ));
            }
            let first_prefix = ids[0].0 & 0xffff_0000;
            if ids.iter().any(|id| (id.0 & 0xffff_0000) != first_prefix) {
                return Err(ApiError::invalid(
                    "walkable-surfaces `cellIds` must all belong to the same dungeon landblock",
                ));
            }
        }

        let (scene, resolved_center, jump_snapshot) = self
            .read_runtime(move |ctx| -> ApiResult<_> {
                let Some(scene) = ctx.collision_scene() else {
                    return Err(ApiError::unsupported("world.spatial"));
                };
                let resolved = center
                    .or_else(|| local_player_pose(ctx.world()))
                    .ok_or_else(|| {
                        ApiError::invalid(
                            "walkable-surfaces `center` omitted and local player position is unavailable",
                        )
                    })?;
                let snapshot = if check_jump_reachable {
                    Some(ctx.targeted_jump_snapshot().map_err(map_rejection)?)
                } else {
                    None
                };
                Ok((scene, resolved, snapshot))
            })
            .await??;

        if resolved_center.landblock_id.is_null()
            || !resolved_center.coords.x.is_finite()
            || !resolved_center.coords.y.is_finite()
            || !resolved_center.coords.z.is_finite()
        {
            return Err(ApiError::invalid(
                "walkable-surfaces `center` must be a finite, non-null WorldPosition",
            ));
        }
        if let Some(ids) = cell_ids.as_ref()
            && (resolved_center.landblock_id.0 & 0xffff_0000) != (ids[0].0 & 0xffff_0000)
        {
            return Err(ApiError::invalid(
                "walkable-surfaces `center` and `cellIds` must belong to the same dungeon landblock",
            ));
        }
        let effective_snapshot = match (jump_snapshot, from) {
            (Some(base), Some(takeoff)) => Some(
                base.with_takeoff_position(takeoff)
                    .map_err(ApiError::invalid)?,
            ),
            (Some(base), None) => Some(base),
            (None, _) => None,
        };

        let (extracted, jump_evals) = tokio::task::spawn_blocking(move || -> ApiResult<_> {
            let result = scene
                .extract_walkable_surfaces(&WalkableSurfacesRequest {
                    center: resolved_center,
                    cell_ids: cell_ids.as_deref(),
                    radius,
                    min_z_offset,
                    max_z_offset,
                    clearance_radius,
                    limit,
                })
                .ok_or_else(|| {
                    ApiError::invalid(
                        "walkable-surfaces `center` landblock is not currently resident in the collision scene",
                    )
                })?;
            let evals = match effective_snapshot {
                Some(snap) => {
                    let cancelled = std::sync::atomic::AtomicBool::new(false);
                    Some(
                        holtburger_core::evaluate_walkable_surface_jumps(
                            &snap,
                            &result.surfaces,
                            &cancelled,
                        )
                        .map_err(|e| {
                            ApiError::runtime(format!(
                                "walkable-surfaces jump evaluation failed: {e}"
                            ))
                        })?,
                    )
                }
                None => None,
            };
            Ok((result, evals))
        })
        .await
        .map_err(|e| {
            ApiError::new(
                ApiErrorCode::Internal,
                format!("walkable-surfaces worker failed: {e}"),
            )
        })??;

        let surfaces = extracted
            .surfaces
            .into_iter()
            .enumerate()
            .map(|(idx, pad)| WalkableSurfaceView {
                position: pad.position,
                normal: pad.normal,
                area: pad.area,
                bounds_min: pad.bounds_min,
                bounds_max: pad.bounds_max,
                jump: jump_evals.as_ref().and_then(|evals| {
                    evals.get(idx).map(|ev| WalkableSurfaceJumpView {
                        reachable: ev.reachable,
                        power: ev.power.map(JumpExtent::get),
                        landed_position: ev.landed_position,
                        apex_z: ev.apex_z,
                        reason: ev.reason,
                    })
                }),
            })
            .collect();

        Ok(ApiPreviewResponse::WalkableSurfaces(
            WalkableSurfacesPreview {
                surfaces,
                truncated: extracted.truncated,
            },
        ))
    }
}

struct WalkableSurfacesQuery {
    center: Option<WorldPosition>,
    cell_ids: Option<Vec<Guid>>,
    radius: Option<f32>,
    min_z_offset: Option<f32>,
    max_z_offset: Option<f32>,
    clearance_radius: Option<f32>,
    limit: Option<usize>,
    check_jump_reachable: bool,
    from: Option<WorldPosition>,
}

fn raycast_miss(uncovered: bool) -> RaycastHitView {
    RaycastHitView {
        hit: false,
        distance: None,
        position: None,
        normal: None,
        entity_guid: None,
        uncovered,
    }
}

fn raycast_hit(
    anchor: Guid,
    distance: f32,
    point: Vector3,
    normal: Vector3,
    cell_id: Option<Guid>,
    entity_guid: Option<Guid>,
    uncovered: bool,
) -> RaycastHitView {
    let raw = WorldPosition {
        landblock_id: anchor,
        coords: point,
        rotation: Quaternion::identity(),
    };
    let position = match cell_id {
        Some(cell) => {
            let target_owner = Guid((cell.0 & 0xffff_0000) | 0xffff);
            let mut rebased = raw.reanchor_to_landblock_owner(target_owner).unwrap_or(raw);
            rebased.landblock_id = cell;
            rebased
        }
        None => raw
            .normalize_outdoor_landblock_frame()
            .map(WorldPosition::normalize_outdoor_cell)
            .unwrap_or(raw),
    };
    RaycastHitView {
        hit: true,
        distance: Some(distance),
        position: Some(position),
        normal: Some(normal),
        entity_guid,
        uncovered,
    }
}

/// Appends engine-collected outdoor portal trigger hazards to `avoid_zones`, exempting any
/// portal whose clearance-padded trigger zone covers `to_global` so routing directly to an
/// intended outdoor portal (or adjacent target) still succeeds (parity with `indoor-path`).
fn append_outdoor_portal_avoid_zones(
    avoid_zones: &mut Vec<holtburger_world::OutdoorAvoidZone>,
    portal_hazards: Vec<(WorldPosition, f32)>,
    to_global: Vector3,
    clearance_radius: f32,
) {
    for (position, radius) in portal_hazards {
        let portal_global = position.global_coords();
        let dist_to_goal_xy = (portal_global.x - to_global.x).hypot(portal_global.y - to_global.y);
        if dist_to_goal_xy <= radius + clearance_radius + 0.5 {
            continue;
        }
        avoid_zones.push(holtburger_world::OutdoorAvoidZone { position, radius });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_outdoor_portal_avoid_zones_keeps_non_target_portals_and_exempts_goal_portal() {
        let lb = Guid(0x7F90_0001);
        let target_portal = WorldPosition::from_outdoor_frame(
            lb,
            Vector3::new(100.0, 100.0, 20.0),
            Default::default(),
        );
        let adjacent_goal = WorldPosition::from_outdoor_frame(
            lb,
            Vector3::new(100.0, 104.2, 20.0),
            Default::default(),
        );
        let side_portal = WorldPosition::from_outdoor_frame(
            lb,
            Vector3::new(60.0, 60.0, 20.0),
            Default::default(),
        );

        let mut zones = Vec::new();
        append_outdoor_portal_avoid_zones(
            &mut zones,
            vec![(target_portal, 3.5), (side_portal, 4.0)],
            adjacent_goal.global_coords(),
            holtburger_world::OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
        );

        assert_eq!(zones.len(), 1);
        assert_eq!(zones[0].position, side_portal);
        assert_eq!(zones[0].radius, 4.0);
    }

    #[test]
    fn raycast_hit_normalizes_outdoor_and_indoor_positions_and_omits_legacy_fields() {
        let outdoor_anchor = Guid(0x7F90_FFFF);
        let outdoor_hit = raycast_hit(
            outdoor_anchor,
            1.5,
            Vector3::new(96.0, 48.0, 24.5),
            Vector3::new(0.0, 0.0, 1.0),
            None,
            None,
            false,
        );
        let pos = outdoor_hit.position.expect("hit must populate position");
        assert!(!WorldPosition::is_indoor_cell_id(pos.landblock_id));
        assert_eq!(pos.landblock_id.0 & 0xffff_0000, 0x7F90_0000);
        assert_eq!(pos.coords, Vector3::new(96.0, 48.0, 24.5));
        let json = serde_json::to_value(&outdoor_hit).unwrap();
        assert!(json.get("position").is_some());
        assert!(json.get("anchor").is_none());
        assert!(json.get("point").is_none());
        assert!(json.get("cellId").is_none());

        // Cross-landblock indoor hit rebases coordinates into the hit cell's landblock frame.
        let indoor_cell = Guid(0x8090_02C0);
        let indoor_hit = raycast_hit(
            outdoor_anchor,
            10.0,
            Vector3::new(192.0 + 12.0, 5.0, 1.5),
            Vector3::new(-1.0, 0.0, 0.0),
            Some(indoor_cell),
            None,
            false,
        );
        let indoor_pos = indoor_hit
            .position
            .expect("indoor hit must populate position");
        assert_eq!(indoor_pos.landblock_id, indoor_cell);
        assert_eq!(indoor_pos.coords, Vector3::new(12.0, 5.0, 1.5));

        let miss = raycast_miss(false);
        assert!(!miss.hit);
        assert_eq!(miss.position, None);
    }
}
