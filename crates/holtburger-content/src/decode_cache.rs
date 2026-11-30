use crate::record_cache::RecordCache;
use once_cell::sync::OnceCell;
use std::io::Cursor;
use std::sync::Arc;

use anyhow::{Context, Result};
use holtburger_dat::file_type::{
    Animation, EnvCell, Environment, GfxObj, Palette, REGION_DESC_FILE_ID, RegionDesc, Scene,
    SetupModel,
};
use holtburger_dat::landblock::{CellLandblock, LandblockInfo};
use holtburger_dat::{EOR_CELL_NAMESPACE, EOR_PORTAL_NAMESPACE, ResourceKey};

use crate::{ActiveRegionData, ContentRepository};

/// Sized to hold every table-reachable animation at once — 1,938 of them — because warming an
/// entity's motion table acquires a whole closure and evicting inside one would re-decode records
/// the same closure is still staging.
const ANIMATION_CAPACITY: usize = 2_048;
const CELL_LANDBLOCK_CAPACITY: usize = 512;
const LANDBLOCK_INFO_CAPACITY: usize = 512;
const ENV_CELL_CAPACITY: usize = 8_192;
const ENVIRONMENT_CAPACITY: usize = 1_024;
const SCENE_CAPACITY: usize = 512;
const SETUP_MODEL_CAPACITY: usize = 4_096;
const GFX_OBJ_CAPACITY: usize = 8_192;

const GFX_OBJ_FAMILY: u32 = 0x01;
const SETUP_MODEL_FAMILY: u32 = 0x02;
const ANIMATION_FAMILY: u32 = 0x03;
const SCENE_FAMILY: u32 = 0x12;

fn ensure_portal_family(label: &str, file_id: u32, expected_family: u32) -> Result<()> {
    let actual_family = file_id >> 24;
    if actual_family != expected_family {
        anyhow::bail!(
            "{label} ID 0x{file_id:08X} has unexpected DAT family 0x{actual_family:02X} (expected 0x{expected_family:02X})"
        );
    }
    Ok(())
}

impl ContentRepository {
    /// Reads and decodes a `Scene` (`0x12xxxxxx`) from `eor/portal`.
    ///
    /// Rejects non-`0x12` IDs before reading so a wrong-family caller error is never
    /// misclassified as a corrupt archive record.
    pub fn read_scene(&self, scene_id: u32) -> Result<Scene> {
        ensure_portal_family("Scene", scene_id, SCENE_FAMILY)?;
        let resource = self
            .read_resource(ResourceKey::new(EOR_PORTAL_NAMESPACE, scene_id))
            .with_context(|| {
                format!(
                    "Could not read {}:0x{scene_id:08X} from content repository",
                    EOR_PORTAL_NAMESPACE
                )
            })?;
        resource
            .decode(|bytes| Ok(Scene::unpack(&bytes)?))
            .with_context(|| format!("Could not decode Scene 0x{scene_id:08X}"))
    }

    /// Reads and decodes a `GfxObj` (`0x01xxxxxx`) from `eor/portal`.
    ///
    /// Rejects non-`0x01` IDs before reading so a wrong-family caller error is never
    /// misclassified as a corrupt archive record.
    pub fn read_gfx_obj(&self, gfx_obj_id: u32) -> Result<GfxObj> {
        ensure_portal_family("GfxObj", gfx_obj_id, GFX_OBJ_FAMILY)?;
        let resource = self
            .read_resource(ResourceKey::new(EOR_PORTAL_NAMESPACE, gfx_obj_id))
            .with_context(|| {
                format!(
                    "Could not read {}:0x{gfx_obj_id:08X} from content repository",
                    EOR_PORTAL_NAMESPACE
                )
            })?;
        resource
            .decode(|bytes| Ok(GfxObj::unpack(&mut Cursor::new(bytes))?))
            .with_context(|| format!("Could not decode GfxObj 0x{gfx_obj_id:08X}"))
    }

    /// Resolves a setup model for an entity or static object ID, matching retail part-array
    /// initialization:
    /// - `0x02xxxxxx`: decodes a `SetupModel` record from `eor/portal`.
    /// - `0x01xxxxxx`: loads the `GfxObj` and synthesizes a single-part simple `SetupModel`.
    /// - `0x00xxxxxx` (nonzero): resolves the anim-object shorthand (`id | 0x0200_0000`) while
    ///   retaining `setup.id = setup_model_id` for caller identity checks.
    ///
    /// Rejects `0` and unsupported DAT families before reading so wrong-family IDs never
    /// surface as corrupt archive records.
    pub fn read_setup_model(&self, setup_model_id: u32) -> Result<SetupModel> {
        match setup_model_id >> 24 {
            GFX_OBJ_FAMILY => {
                let gfx_obj = self.read_gfx_obj(setup_model_id)?;
                Ok(SetupModel::from_simple_gfx_obj(&gfx_obj))
            }
            SETUP_MODEL_FAMILY => self.read_setup_model_record(setup_model_id, setup_model_id),
            0x00 if setup_model_id != 0 => {
                self.read_setup_model_record(setup_model_id | 0x0200_0000, setup_model_id)
            }
            family => anyhow::bail!(
                "SetupModel ID 0x{setup_model_id:08X} has unsupported DAT family 0x{family:02X}"
            ),
        }
    }

    fn read_setup_model_record(&self, resource_id: u32, logical_id: u32) -> Result<SetupModel> {
        let resource = self
            .read_resource(ResourceKey::new(EOR_PORTAL_NAMESPACE, resource_id))
            .with_context(|| {
                format!(
                    "Could not read {}:0x{resource_id:08X} from content repository",
                    EOR_PORTAL_NAMESPACE
                )
            })?;
        let mut setup = resource
            .decode(|bytes| Ok(SetupModel::unpack(&mut Cursor::new(bytes))?))
            .with_context(|| format!("Could not decode SetupModel 0x{resource_id:08X}"))?;
        setup.id = logical_id;
        Ok(setup)
    }
}

#[derive(Debug, Default)]
pub struct ContentDecodeCache {
    pinned: PinnedContentCache,
    records: DecodedRecordCaches,
}

#[derive(Debug, Default)]
struct PinnedContentCache {
    region_desc: OnceCell<Arc<RegionDesc>>,
}

#[derive(Debug)]
struct DecodedRecordCaches {
    animations: RecordCache<Animation>,
    cell_landblocks: RecordCache<CellLandblock>,
    landblock_infos: RecordCache<LandblockInfo>,
    env_cells: RecordCache<EnvCell>,
    environments: RecordCache<Environment>,
    scenes: RecordCache<Scene>,
    setup_models: RecordCache<SetupModel>,
    gfx_objs: RecordCache<GfxObj>,
}

impl Default for DecodedRecordCaches {
    fn default() -> Self {
        Self {
            animations: RecordCache::new(ANIMATION_CAPACITY),
            cell_landblocks: RecordCache::new(CELL_LANDBLOCK_CAPACITY),
            landblock_infos: RecordCache::new(LANDBLOCK_INFO_CAPACITY),
            env_cells: RecordCache::new(ENV_CELL_CAPACITY),
            environments: RecordCache::new(ENVIRONMENT_CAPACITY),
            scenes: RecordCache::new(SCENE_CAPACITY),
            setup_models: RecordCache::new(SETUP_MODEL_CAPACITY),
            gfx_objs: RecordCache::new(GFX_OBJ_CAPACITY),
        }
    }
}

impl ContentDecodeCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cell_landblock(
        &self,
        content: &ContentRepository,
        landblock_id: u32,
    ) -> Result<Arc<CellLandblock>> {
        self.records.cell_landblocks.load(landblock_id, || {
            let resource = content
                .read_resource(ResourceKey::new(EOR_CELL_NAMESPACE, landblock_id))
                .with_context(|| {
                    format!(
                        "Could not read {}:0x{landblock_id:08X} from content repository",
                        EOR_CELL_NAMESPACE
                    )
                })?;
            resource
                .decode(|bytes| Ok(CellLandblock::unpack(&bytes)?))
                .with_context(|| format!("Could not decode CellLandblock 0x{landblock_id:08X}"))
        })
    }

    pub fn landblock_info(
        &self,
        content: &ContentRepository,
        landblock_info_id: u32,
    ) -> Result<Arc<LandblockInfo>> {
        self.records.landblock_infos.load(landblock_info_id, || {
            let resource = content
                .read_resource(ResourceKey::new(EOR_CELL_NAMESPACE, landblock_info_id))
                .with_context(|| {
                    format!(
                        "Could not read {}:0x{landblock_info_id:08X} from content repository",
                        EOR_CELL_NAMESPACE
                    )
                })?;
            resource
                .decode(|bytes| Ok(LandblockInfo::unpack(&bytes)?))
                .with_context(|| {
                    format!("Could not decode LandblockInfo 0x{landblock_info_id:08X}")
                })
        })
    }

    pub fn env_cell(&self, content: &ContentRepository, env_cell_id: u32) -> Result<Arc<EnvCell>> {
        self.records.env_cells.load(env_cell_id, || {
            let resource = content
                .read_resource(ResourceKey::new(EOR_CELL_NAMESPACE, env_cell_id))
                .with_context(|| {
                    format!(
                        "Could not read {}:0x{env_cell_id:08X} from content repository",
                        EOR_CELL_NAMESPACE
                    )
                })?;
            resource
                .decode(|bytes| Ok(EnvCell::unpack(&mut Cursor::new(bytes))?))
                .with_context(|| format!("Could not decode EnvCell 0x{env_cell_id:08X}"))
        })
    }

    pub fn environment(
        &self,
        content: &ContentRepository,
        environment_id: u32,
    ) -> Result<Arc<Environment>> {
        self.records.environments.load(environment_id, || {
            let resource = content
                .read_resource(ResourceKey::new(EOR_PORTAL_NAMESPACE, environment_id))
                .with_context(|| {
                    format!(
                        "Could not read {}:0x{environment_id:08X} from content repository",
                        EOR_PORTAL_NAMESPACE
                    )
                })?;
            resource
                .decode(|bytes| Ok(Environment::unpack(&mut Cursor::new(bytes))?))
                .with_context(|| format!("Could not decode Environment 0x{environment_id:08X}"))
        })
    }

    pub fn region_desc(&self, content: &ContentRepository) -> Result<Arc<RegionDesc>> {
        self.pinned.region_desc.get_or_try_init(|| {
            let resource = content.read_resource(ResourceKey::new(EOR_PORTAL_NAMESPACE, REGION_DESC_FILE_ID))
                .with_context(|| format!("Could not read {EOR_PORTAL_NAMESPACE}:0x{REGION_DESC_FILE_ID:08X} from content repository"))?;
            resource.decode(|bytes| Ok(RegionDesc::unpack(&bytes)?))
                .map(Arc::new)
                .with_context(|| format!("Could not decode RegionDesc 0x{REGION_DESC_FILE_ID:08X}"))
        }).map(Arc::clone)
    }

    /// Loads the complete static record for the repository-selected active region.
    pub fn active_region_data(&self, content: &ContentRepository) -> Result<Arc<ActiveRegionData>> {
        Ok(Arc::new(ActiveRegionData::new(self.region_desc(content)?)))
    }

    pub fn scene(&self, content: &ContentRepository, scene_id: u32) -> Result<Arc<Scene>> {
        ensure_portal_family("Scene", scene_id, SCENE_FAMILY)?;
        self.records
            .scenes
            .load(scene_id, || content.read_scene(scene_id))
    }

    /// Decodes one animation once and shares it.
    ///
    /// Warming a character's motion table acquires 321 animations, and tables overlap 9.2x, so two
    /// entities on related tables would otherwise re-read and re-decode the same records from the
    /// archive. Capacity is counted in records rather than bytes; the failure mode is a re-decode,
    /// not a leak.
    pub fn animation(
        &self,
        content: &ContentRepository,
        animation_id: u32,
    ) -> Result<Arc<Animation>> {
        ensure_portal_family("Animation", animation_id, ANIMATION_FAMILY)?;
        self.records.animations.load(animation_id, || {
            let resource = content
                .read_resource(ResourceKey::new(EOR_PORTAL_NAMESPACE, animation_id))
                .with_context(|| {
                    format!(
                        "Could not read {}:0x{animation_id:08X} from content repository",
                        EOR_PORTAL_NAMESPACE
                    )
                })?;
            resource
                .decode(|bytes| Ok(Animation::read(&mut Cursor::new(bytes))?))
                .with_context(|| format!("Could not decode Animation 0x{animation_id:08X}"))
        })
    }

    pub fn setup_model(
        &self,
        content: &ContentRepository,
        setup_model_id: u32,
    ) -> Result<Arc<SetupModel>> {
        self.records
            .setup_models
            .load(setup_model_id, || match setup_model_id >> 24 {
                GFX_OBJ_FAMILY => {
                    let gfx_obj = self.gfx_obj(content, setup_model_id)?;
                    Ok(SetupModel::from_simple_gfx_obj(&gfx_obj))
                }
                _ => content.read_setup_model(setup_model_id),
            })
    }

    pub fn gfx_obj(&self, content: &ContentRepository, gfx_obj_id: u32) -> Result<Arc<GfxObj>> {
        ensure_portal_family("GfxObj", gfx_obj_id, GFX_OBJ_FAMILY)?;
        self.records
            .gfx_objs
            .load(gfx_obj_id, || content.read_gfx_obj(gfx_obj_id))
    }

    /// Material and pixel consumers share the repository's validated palette pool.
    pub fn palette(&self, content: &ContentRepository, palette_id: u32) -> Result<Arc<Palette>> {
        content.read_palette(palette_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Arc;

    use crate::test_support::CountingSource;

    fn minimal_cell_landblock_bytes(landblock_id: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&landblock_id.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        for _ in 0..81 {
            bytes.extend_from_slice(&0u16.to_le_bytes());
        }
        bytes.extend(std::iter::repeat_n(0u8, 81));
        bytes.push(0);
        bytes
    }

    fn minimal_palette_bytes(palette_id: u32, colors_argb: &[u32]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&palette_id.to_le_bytes());
        bytes.extend_from_slice(&(colors_argb.len() as u32).to_le_bytes());
        for color in colors_argb {
            bytes.extend_from_slice(&color.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn decode_cache_reuses_decoded_records_across_loads() {
        let landblock_id = 0x0102ffff;
        let source = Arc::new(CountingSource::new(HashMap::from([(
            (EOR_CELL_NAMESPACE.to_string(), landblock_id),
            minimal_cell_landblock_bytes(landblock_id),
        )])));
        let repository = ContentRepository::from_mounts(vec![source.clone()]);
        let cache = ContentDecodeCache::new();

        let first = cache
            .cell_landblock(&repository, landblock_id)
            .expect("first cell landblock load should decode");
        let second = cache
            .cell_landblock(&repository, landblock_id)
            .expect("second cell landblock load should reuse cache");

        assert_eq!(first.id, landblock_id);
        assert_eq!(second.id, landblock_id);
        assert_eq!(source.read_count(EOR_CELL_NAMESPACE, landblock_id), 1);
    }

    #[test]
    fn decode_cache_reuses_palettes_across_loads() {
        let palette_id = 0x0400_0001;
        let source = Arc::new(CountingSource::new(HashMap::from([(
            (EOR_PORTAL_NAMESPACE.to_string(), palette_id),
            minimal_palette_bytes(palette_id, &[0xff11_2233, 0x8044_5566]),
        )])));
        let repository = ContentRepository::from_mounts(vec![source.clone()]);
        let cache = ContentDecodeCache::new();

        let first = cache
            .palette(&repository, palette_id)
            .expect("first palette load should decode");
        let second = cache
            .palette(&repository, palette_id)
            .expect("second palette load should reuse cache");

        assert_eq!(first.id, palette_id);
        assert_eq!(second.id, palette_id);
        assert_eq!(second.colors_argb, vec![0xff11_2233, 0x8044_5566]);
        assert_eq!(source.read_count(EOR_PORTAL_NAMESPACE, palette_id), 1);
    }

    fn minimal_gfx_obj_bytes(gfx_obj_id: u32) -> Vec<u8> {
        use holtburger_common::{Vector3, properties::GfxObjFlags};
        use holtburger_dat::graphics::CVertexArray;
        let gfx_obj = GfxObj {
            id: gfx_obj_id,
            flags: GfxObjFlags::empty(),
            surfaces: Vec::new(),
            vertex_array: CVertexArray {
                vertex_type: 1,
                vertices: HashMap::new(),
            },
            physics_polygons: HashMap::new(),
            physics_bsp: None,
            sort_center: Vector3::default(),
            polygons: HashMap::new(),
            drawing_bsp: None,
            did_degrade: None,
        };
        let mut cursor = Cursor::new(Vec::new());
        gfx_obj.pack(&mut cursor).unwrap();
        cursor.into_inner()
    }

    fn minimal_setup_model_bytes(setup_id: u32, parts: &[u32]) -> Vec<u8> {
        use holtburger_common::{Sphere, Vector3};
        let zero_sphere = Sphere {
            center: Vector3::default(),
            radius: 0.0,
        };
        let setup = SetupModel {
            id: setup_id,
            flags: 0,
            parts: parts.to_vec(),
            parent_index: Vec::new(),
            default_scale: Vec::new(),
            holding_locations: HashMap::new(),
            connection_points: HashMap::new(),
            placement_frames: HashMap::new(),
            cyl_spheres: Vec::new(),
            spheres: Vec::new(),
            height: 0.0,
            radius: 0.0,
            step_up: 0.0,
            step_down: 0.0,
            sorting_sphere: zero_sphere,
            selection_sphere: zero_sphere,
            lights: Vec::new(),
            default_animation: None,
            default_script_did: None,
            default_motion_table: None,
            default_sound_table: None,
            default_script_table: None,
        };
        let mut cursor = Cursor::new(Vec::new());
        setup.pack(&mut cursor).unwrap();
        cursor.into_inner()
    }

    #[test]
    fn setup_model_synthesizes_simple_setup_for_gfx_obj_ids_and_shares_cache() {
        let gfx_obj_id = 0x0100_28F6;
        let source = Arc::new(CountingSource::new(HashMap::from([(
            (EOR_PORTAL_NAMESPACE.to_string(), gfx_obj_id),
            minimal_gfx_obj_bytes(gfx_obj_id),
        )])));
        let repository = ContentRepository::from_mounts(vec![source.clone()]);
        let cache = ContentDecodeCache::new();

        let setup = cache
            .setup_model(&repository, gfx_obj_id)
            .expect("0x01 GfxObj ID should synthesize a simple SetupModel");
        assert_eq!(setup.id, gfx_obj_id);
        assert_eq!(setup.parts, vec![gfx_obj_id]);
        assert!(
            setup
                .placement_frames
                .contains_key(&holtburger_common::Placement::Default)
        );

        let gfx_obj = cache
            .gfx_obj(&repository, gfx_obj_id)
            .expect("subsequent GfxObj load should hit the shared cache");
        assert_eq!(gfx_obj.id, gfx_obj_id);
        assert_eq!(source.read_count(EOR_PORTAL_NAMESPACE, gfx_obj_id), 1);

        let appearance = repository
            .resolve_setup_appearance(gfx_obj_id, crate::MaterialAppearanceInput::default())
            .expect("setup appearance should resolve for 0x01 simple setup");
        assert_eq!(appearance.setup_model_id, gfx_obj_id);
        assert_eq!(appearance.parts.len(), 1);
        assert_eq!(appearance.parts[0].gfx_obj_id, gfx_obj_id);
    }

    #[test]
    fn setup_model_resolves_nonzero_zero_family_shorthand() {
        let shorthand_id = 0x0000_0042;
        let resolved_id = 0x0200_0042;
        let source = Arc::new(CountingSource::new(HashMap::from([(
            (EOR_PORTAL_NAMESPACE.to_string(), resolved_id),
            minimal_setup_model_bytes(resolved_id, &[0x0100_0001]),
        )])));
        let repository = ContentRepository::from_mounts(vec![source.clone()]);
        let cache = ContentDecodeCache::new();

        let setup = cache
            .setup_model(&repository, shorthand_id)
            .expect("nonzero 0x00 shorthand should resolve against 0x02 setup");
        assert_eq!(setup.id, shorthand_id);
        assert_eq!(setup.parts, vec![0x0100_0001]);
        assert_eq!(source.read_count(EOR_PORTAL_NAMESPACE, resolved_id), 1);
    }

    #[test]
    fn family_guards_reject_wrong_families_without_reading_or_marking_resource_corrupt() {
        let wrong_setup_id = 0x0500_0001;
        let wrong_gfx_id = 0x0200_0001;
        let source = Arc::new(CountingSource::new(HashMap::from([
            (
                (EOR_PORTAL_NAMESPACE.to_string(), wrong_setup_id),
                vec![0u8; 4],
            ),
            (
                (EOR_PORTAL_NAMESPACE.to_string(), wrong_gfx_id),
                vec![0u8; 4],
            ),
        ])));
        let repository = ContentRepository::from_mounts(vec![source.clone()]);
        let cache = ContentDecodeCache::new();

        let setup_err = cache
            .setup_model(&repository, wrong_setup_id)
            .expect_err("0x05 ID should be rejected before reading");
        assert!(
            setup_err
                .downcast_ref::<crate::ContentResourceError>()
                .is_none()
        );
        assert_eq!(source.read_count(EOR_PORTAL_NAMESPACE, wrong_setup_id), 0);

        let zero_err = cache
            .setup_model(&repository, 0)
            .expect_err("zero setup ID should be rejected");
        assert!(
            zero_err
                .downcast_ref::<crate::ContentResourceError>()
                .is_none()
        );

        let gfx_err = cache
            .gfx_obj(&repository, wrong_gfx_id)
            .expect_err("0x02 ID should be rejected before reading as GfxObj");
        assert!(
            gfx_err
                .downcast_ref::<crate::ContentResourceError>()
                .is_none()
        );
        assert_eq!(source.read_count(EOR_PORTAL_NAMESPACE, wrong_gfx_id), 0);
    }
}
