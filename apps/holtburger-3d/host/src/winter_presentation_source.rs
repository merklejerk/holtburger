//! Closed presentation rules record for optional Winter seasonal mode.
//!
//! Loaded lazily only when Winter presentation is active. Mirrors `sky_source.rs` (`HBSK`) using
//! the `HBWN` binary envelope to ship the active region's winter scenery classification once:
//! authentic pre-snowy tree setups (excluded from double-frosting), non-collider summer ground
//! cover hidden on `Generated` snow terrain, foliage `SurfaceTexture` DIDs eligible for snow
//! dusting, and the authentic DAT falling-snow `PhysicsScript`.

use std::collections::BTreeSet;

use anyhow::{Context, Result};
use holtburger_common::properties::GfxObjFlags;
use holtburger_content::{
    ActiveRegionData, ContentRepository, ResolvedMaterialSource,
    render_surface_pixels::decode_direct_color,
};
use holtburger_core::{ContentAsset, ContentAssetRequest, ContentAssetRuntime};
use holtburger_dat::file_type::{GfxObj, PixelFormatId, RenderSurface, SetupModel, SurfaceType};
use holtburger_dat::{EOR_PORTAL_NAMESPACE, ResourceKey};
use serde::Serialize;

use crate::source_projection::dat_id;

pub(crate) const WINTER_PRESENTATION_BINARY_MAGIC: &[u8; 4] = b"HBWN";
const WINTER_PRESENTATION_BINARY_HEADER_LEN: usize = 12;

/// Permanent snow and ice terrain codes in EoR (`Ice`, `Snow`, `BlueIce`).
const SNOW_TERRAIN_CODES: &[usize] = &[2, 15, 27];

/// Temperate terrain codes whose `Scene` records supply hideable non-collider summer ground cover.
const TEMPERATE_TERRAIN_CODES: &[usize] = &[0, 1, 3, 4, 5, 7, 8, 9, 14, 21, 28, 29];

/// Optional frosted pine setups present in EoR `client_portal.dat` from the Dec 2005 winter patch
/// that are already authored snowy and should never be double-frosted.
const OPTIONAL_FROSTED_PINE_SETUPS: &[u32] = &[0x0200_13DE, 0x0200_13DF];

/// Authentic DAT falling-snow `PhysicsScript` (`0x33000113` -> `0x32000142` -> `0x060037EA`).
const SNOW_WEATHER_SCRIPT_ID: u32 = 0x3300_0113;

/// Minimum fraction of green-dominant opaque pixels required for a non-DXT5 texture to classify as
/// leafy foliage.
const MIN_GREEN_FOLIAGE_RATIO: f32 = 0.15;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WinterPresentationManifest {
    transport: &'static str,
    snow_weather_script_id: Option<String>,
    snowy_setup_ids: Vec<String>,
    hide_in_generated: Vec<String>,
    frost_texture_ids: Vec<String>,
}

/// Build the closed winter presentation rules record shared by the app host and dev content host.
pub async fn load_winter_presentation_source_bytes(
    runtime: &ContentAssetRuntime,
    repository: &ContentRepository,
) -> Result<Vec<u8>> {
    let asset = runtime
        .load(ContentAssetRequest::ActiveRegionData)
        .await
        .context("Could not load active-region static data for winter presentation")?;
    let ContentAsset::ActiveRegionData(region) = asset else {
        unreachable!("active-region request must return active-region data")
    };

    let snow_candidate_ids = collect_snowy_tree_candidate_ids(&region, repository)?;
    let snowy_id_set =
        collect_authored_snowy_tree_ids(&snow_candidate_ids, runtime, repository).await?;

    let temperate_setup_ids =
        collect_terrain_setup_ids(&region, TEMPERATE_TERRAIN_CODES, repository)?;
    let all_non_snow_setup_ids = collect_non_snow_setup_ids(&region, repository)?;

    let mut hide_in_generated = Vec::new();
    let mut frost_texture_id_set = BTreeSet::new();

    for setup_id in all_non_snow_setup_ids {
        if snowy_id_set.contains(&setup_id) {
            continue;
        }
        let setup = repository
            .read_setup_model(setup_id)
            .with_context(|| format!("Could not decode terrain SetupModel 0x{setup_id:08X}"))?;
        let parts = load_setup_gfx_parts(&setup, repository)?;
        let has_physics_bsp = parts
            .iter()
            .any(|part| part.flags.intersects(GfxObjFlags::HAS_PHYSICS));

        if temperate_setup_ids.contains(&setup_id)
            && is_hideable_non_collider(&setup, has_physics_bsp)
        {
            hide_in_generated.push(dat_id(setup_id));
        }

        if parts.is_empty() {
            continue;
        }
        let (has_foliage_art, foliage_textures) =
            inspect_setup_foliage(&parts, runtime, repository).await?;
        if has_foliage_art {
            // Record foliage SurfaceTexture IDs for every leafy setup — including hideable bushes
            // (which stay visible when hand-placed in `Objects` town layers) and non-temperate
            // flora — so town-only variants sharing the same foliage art receive snow dusting too.
            frost_texture_id_set.extend(foliage_textures);
        }
    }

    let snowy_setup_ids: Vec<String> = snowy_id_set.into_iter().map(dat_id).collect();
    let frost_texture_ids: Vec<String> = frost_texture_id_set.into_iter().map(dat_id).collect();

    let snow_weather_script_id = repository
        .resource_metadata(ResourceKey::new(
            EOR_PORTAL_NAMESPACE,
            SNOW_WEATHER_SCRIPT_ID,
        ))
        .is_some()
        .then(|| dat_id(SNOW_WEATHER_SCRIPT_ID));

    let manifest = WinterPresentationManifest {
        transport: "holtburger-winter-presentation-record",
        snow_weather_script_id,
        snowy_setup_ids,
        hide_in_generated,
        frost_texture_ids,
    };
    serialize_winter_presentation_binary(&manifest)
}

fn collect_snowy_tree_candidate_ids(
    region: &ActiveRegionData,
    repository: &ContentRepository,
) -> Result<BTreeSet<u32>> {
    let mut ids = collect_terrain_setup_ids(region, SNOW_TERRAIN_CODES, repository)?;
    for &optional_id in OPTIONAL_FROSTED_PINE_SETUPS {
        if repository
            .resource_metadata(ResourceKey::new(EOR_PORTAL_NAMESPACE, optional_id))
            .is_some()
        {
            ids.insert(optional_id);
        }
    }
    Ok(ids)
}

/// Filter snow-terrain candidate setups down to real pre-snowy trees so bare rocks and dead logs
/// (`0x020007E4`) that also appear in snow scenes remain eligible for upward-normal snow caps.
async fn collect_authored_snowy_tree_ids(
    candidate_ids: &BTreeSet<u32>,
    runtime: &ContentAssetRuntime,
    repository: &ContentRepository,
) -> Result<BTreeSet<u32>> {
    let mut snowy_ids = BTreeSet::new();
    for &setup_id in candidate_ids {
        let setup = repository
            .read_setup_model(setup_id)
            .with_context(|| format!("Could not decode snowy SetupModel 0x{setup_id:08X}"))?;
        if setup.parts.len() < 2 {
            continue;
        }
        let parts = load_setup_gfx_parts(&setup, repository)?;
        if inspect_setup_foliage(&parts, runtime, repository).await?.0 {
            snowy_ids.insert(setup_id);
        }
    }
    Ok(snowy_ids)
}

fn collect_non_snow_setup_ids(
    region: &ActiveRegionData,
    repository: &ContentRepository,
) -> Result<BTreeSet<u32>> {
    let Some(terrain_info) = region.descriptor.terrain_info.as_ref() else {
        return Ok(BTreeSet::new());
    };
    let non_snow_codes: Vec<usize> = (0..terrain_info.terrain_types.len())
        .filter(|code| !SNOW_TERRAIN_CODES.contains(code))
        .collect();
    collect_terrain_setup_ids(region, &non_snow_codes, repository)
}

fn collect_terrain_setup_ids(
    region: &ActiveRegionData,
    terrain_codes: &[usize],
    repository: &ContentRepository,
) -> Result<BTreeSet<u32>> {
    let (Some(terrain_info), Some(scene_info)) = (
        region.descriptor.terrain_info.as_ref(),
        region.descriptor.scene_info.as_ref(),
    ) else {
        return Ok(BTreeSet::new());
    };

    let mut scene_ids = BTreeSet::new();
    for &terrain_code in terrain_codes {
        let Some(terrain_type) = terrain_info.terrain_types.get(terrain_code) else {
            continue;
        };
        for &scene_type_idx in &terrain_type.scene_types {
            let Some(scene_type) = scene_info.scene_types.get(scene_type_idx as usize) else {
                continue;
            };
            for &scene_id in &scene_type.scenes {
                if scene_id != 0 {
                    scene_ids.insert(scene_id);
                }
            }
        }
    }

    let mut setup_ids = BTreeSet::new();
    for scene_id in scene_ids {
        let scene = repository
            .read_scene(scene_id)
            .with_context(|| format!("Could not decode Scene 0x{scene_id:08X} for winter rules"))?;
        for template in scene.object_templates {
            if template.weenie_object_id != 0 {
                continue;
            }
            if (template.object_id >> 24) == 0x02 {
                setup_ids.insert(template.object_id);
            }
        }
    }
    Ok(setup_ids)
}

fn load_setup_gfx_parts(setup: &SetupModel, repository: &ContentRepository) -> Result<Vec<GfxObj>> {
    let mut unique_part_ids = BTreeSet::new();
    let mut parts = Vec::new();
    for &part_id in &setup.parts {
        if unique_part_ids.insert(part_id) {
            parts.push(repository.read_gfx_obj(part_id).with_context(|| {
                format!(
                    "Could not decode GfxObj 0x{part_id:08X} referenced by SetupModel 0x{:08X}",
                    setup.id
                )
            })?);
        }
    }
    Ok(parts)
}

fn is_static_setup(setup: &SetupModel) -> bool {
    setup.default_animation.is_none()
        && setup.default_script_did.is_none()
        && setup.default_script_table.is_none()
}

fn is_hideable_non_collider(setup: &SetupModel, has_physics_bsp: bool) -> bool {
    !has_physics_bsp
        && setup.cyl_spheres.is_empty()
        && setup.spheres.is_empty()
        && is_static_setup(setup)
}

/// Inspect a setup's surfaces for leafy foliage art (DXT5 alpha foliage canopy or a
/// green-dominant texture) and collect the `SurfaceTexture` IDs (`0x05xxxxxx`) of its
/// alpha-clipped / alpha-blended foliage cards when foliage art is present.
async fn inspect_setup_foliage(
    parts: &[GfxObj],
    runtime: &ContentAssetRuntime,
    repository: &ContentRepository,
) -> Result<(bool, Vec<u32>)> {
    let mut visited_surfaces = BTreeSet::new();
    let mut alpha_texture_ids = Vec::new();
    let mut has_foliage_art = false;
    for part in parts {
        for &surface_id in &part.surfaces {
            if !visited_surfaces.insert(surface_id) {
                continue;
            }
            let recipe = repository
                .resolve_material_recipe(surface_id)
                .with_context(|| format!("Could not resolve Surface 0x{surface_id:08X}"))?;
            let ResolvedMaterialSource::Texture(texture) = recipe.source else {
                continue;
            };
            let is_alpha_card = (recipe.surface_type.bits()
                & (SurfaceType::BASE1_CLIP_MAP.bits() | SurfaceType::ALPHA.bits()))
                != 0;
            if is_alpha_card {
                alpha_texture_ids.push(texture.surface_texture_id);
            }
            if has_foliage_art {
                continue;
            }
            let mut selected_surface = None;
            for &render_surface_id in &texture.render_surface_ids {
                if let Ok(ContentAsset::RenderSurface(surface)) = runtime
                    .load(ContentAssetRequest::RenderSurface(render_surface_id))
                    .await
                {
                    selected_surface = Some(surface);
                    break;
                }
            }
            let Some(render_surface) = selected_surface else {
                continue;
            };
            if render_surface_is_foliage(&render_surface, texture.palette_id, repository)? {
                has_foliage_art = true;
            }
        }
    }
    if has_foliage_art {
        Ok((true, alpha_texture_ids))
    } else {
        Ok((false, Vec::new()))
    }
}

fn render_surface_is_foliage(
    surface: &RenderSurface,
    palette_id: Option<u32>,
    repository: &ContentRepository,
) -> Result<bool> {
    if surface.format == PixelFormatId::Dxt5 {
        return Ok(true);
    }
    match surface.format {
        PixelFormatId::Dxt1
        | PixelFormatId::Dxt3
        | PixelFormatId::R8G8B8
        | PixelFormatId::A8R8G8B8
        | PixelFormatId::X8R8G8B8 => {
            let rgba = decode_direct_color(surface)?;
            Ok(rgba_green_ratio(&rgba) >= MIN_GREEN_FOLIAGE_RATIO)
        }
        PixelFormatId::Index16 | PixelFormatId::P8 => {
            let Some(pal_id) = palette_id else {
                return Ok(false);
            };
            let palette = repository.read_palette(pal_id)?;
            let bpp = if surface.format == PixelFormatId::Index16 {
                2usize
            } else {
                1usize
            };
            let mut green = 0usize;
            let mut total = 0usize;
            let pixel_count = surface.source_data.len() / bpp;
            let step = (pixel_count / 1024).max(1);
            for pixel_idx in (0..pixel_count).step_by(step) {
                let offset = pixel_idx * bpp;
                let color_index = if bpp == 2 {
                    u16::from_le_bytes([
                        surface.source_data[offset],
                        surface.source_data[offset + 1],
                    ]) as usize
                } else {
                    surface.source_data[offset] as usize
                };
                if color_index == 0 {
                    continue;
                }
                let Some(&argb) = palette.colors_argb.get(color_index) else {
                    continue;
                };
                let r = ((argb >> 16) & 0xff) as u8;
                let g = ((argb >> 8) & 0xff) as u8;
                let b = (argb & 0xff) as u8;
                total += 1;
                if is_green_dominant(r, g, b) {
                    green += 1;
                }
            }
            Ok(total > 0 && (green as f32 / total as f32) >= MIN_GREEN_FOLIAGE_RATIO)
        }
        _ => Ok(false),
    }
}

fn rgba_green_ratio(rgba: &[u8]) -> f32 {
    let pixel_count = rgba.len() / 4;
    let step = (pixel_count / 1024).max(1);
    let mut green = 0usize;
    let mut total = 0usize;
    for pixel_idx in (0..pixel_count).step_by(step) {
        let o = pixel_idx * 4;
        if rgba[o + 3] < 64 {
            continue;
        }
        total += 1;
        if is_green_dominant(rgba[o], rgba[o + 1], rgba[o + 2]) {
            green += 1;
        }
    }
    if total == 0 {
        0.0
    } else {
        green as f32 / total as f32
    }
}

fn is_green_dominant(r: u8, g: u8, b: u8) -> bool {
    g > r.saturating_add(10) && g > b.saturating_add(10)
}

fn serialize_winter_presentation_binary(manifest: &WinterPresentationManifest) -> Result<Vec<u8>> {
    let mut manifest_bytes = serde_json::to_vec(manifest)?;
    while !(WINTER_PRESENTATION_BINARY_HEADER_LEN + manifest_bytes.len()).is_multiple_of(4) {
        manifest_bytes.push(b' ');
    }
    let total_length = WINTER_PRESENTATION_BINARY_HEADER_LEN + manifest_bytes.len();
    let mut bytes = Vec::with_capacity(total_length);
    bytes.extend(WINTER_PRESENTATION_BINARY_MAGIC);
    bytes.extend(u32::try_from(manifest_bytes.len())?.to_le_bytes());
    bytes.extend(u32::try_from(total_length)?.to_le_bytes());
    bytes.extend(manifest_bytes);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use holtburger_common::{Sphere, Vector3};
    use holtburger_dat::file_type::setup_model::CylSphere;
    use holtburger_dat::graphics::CVertexArray;
    use std::collections::HashMap;

    fn synthetic_setup(
        cyl_spheres: Vec<CylSphere>,
        spheres: Vec<Sphere>,
        default_script_did: Option<u32>,
    ) -> SetupModel {
        let dummy_gfx = GfxObj {
            id: 0x0100_0001,
            flags: GfxObjFlags::HAS_DRAWING,
            surfaces: vec![],
            vertex_array: CVertexArray {
                vertex_type: 1,
                vertices: HashMap::new(),
            },
            physics_polygons: HashMap::new(),
            physics_bsp: None,
            sort_center: Vector3::new(0.0, 0.0, 0.0),
            polygons: HashMap::new(),
            drawing_bsp: None,
            did_degrade: None,
        };
        let mut setup = SetupModel::from_simple_gfx_obj(&dummy_gfx);
        setup.cyl_spheres = cyl_spheres;
        setup.spheres = spheres;
        setup.default_script_did = default_script_did;
        setup
    }

    #[test]
    fn hideable_non_collider_rejects_scripted_emitters_and_colliders() {
        let flower = synthetic_setup(vec![], vec![], None);
        assert!(is_hideable_non_collider(&flower, false));
        assert!(!is_hideable_non_collider(&flower, true));

        let snow_emitter = synthetic_setup(vec![], vec![], Some(0x3300_0113));
        assert!(!is_hideable_non_collider(&snow_emitter, false));

        let bush = synthetic_setup(
            vec![],
            vec![Sphere {
                center: Vector3::new(0.0, 0.0, 0.0),
                radius: 1.0,
            }],
            None,
        );
        assert!(!is_hideable_non_collider(&bush, false));
    }

    #[test]
    fn binary_header_is_four_byte_aligned_with_hbwn_magic() {
        let manifest = WinterPresentationManifest {
            transport: "holtburger-winter-presentation-record",
            snow_weather_script_id: Some("0x33000113".to_owned()),
            snowy_setup_ids: vec!["0x020003a7".to_owned()],
            hide_in_generated: vec!["0x020007a2".to_owned()],
            frost_texture_ids: vec!["0x05002b8b".to_owned()],
        };
        let bytes =
            serialize_winter_presentation_binary(&manifest).expect("serialization should succeed");
        assert_eq!(&bytes[0..4], WINTER_PRESENTATION_BINARY_MAGIC);
        let manifest_len = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        let total_len = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
        assert_eq!((12 + manifest_len) % 4, 0);
        assert_eq!(total_len, bytes.len());
    }
}
