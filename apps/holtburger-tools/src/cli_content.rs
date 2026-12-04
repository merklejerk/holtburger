//! Local generation and inspection of the distributable CLI content pair.

use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    fs::{self, File},
    io::Cursor,
    path::Path,
    sync::Arc,
};

use anyhow::{Context, Result, ensure};
use holtburger_content::navigation_bundle::{
    BOOTSTRAP_FILE, NAVIGATION_FILE, NavigationArchive, NavigationArchiveWriter,
    NavigationBlockKind, NavigationBuilding, NavigationBuildingPortal, NavigationCell,
    NavigationPortalConnection, NavigationPortalGeometry, NavigationRoomGeometry,
    NavigationSceneryCatalog, NavigationScenerySource, NavigationStaticObjectPlacement,
    NavigationTerrain,
};
use holtburger_content::{
    ActiveRegionData, ContentDecodeCache, ContentRepository, LandblockAsset,
    LandblockAssetAssembler, LandblockCellStructureRef, LandblockInteriorSystemAssembler,
    LandblockInteriorSystemAsset, LandblockObjectSourceFamily, LandblockPortalEndpoint,
    LandblockRoomShellAssembler, LandblockSceneClass, ResolvedContent, SceneryBoundary,
    SceneryTemplateParams, StaticColliderPlacement, StaticObjectColliderPart,
    extract_scenery_boundary, resolve_static_object_collision_parts,
};
use holtburger_dat::{
    EOR_CELL_NAMESPACE, EOR_PORTAL_NAMESPACE, HbaStreamWriter, ResourceKey,
    file_type::{Animation, DatFileType},
    manifest::StripperManifest,
};
use zip::{CompressionMethod, DateTime, ZipWriter, write::SimpleFileOptions};

/// Subset of CLI content archives to build when installing into a content directory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum ContentSelection {
    /// Build both `bootstrap.hba` and `navigation.hnav`.
    #[default]
    #[value(skip)]
    All,
    /// Build only `bootstrap.hba`.
    Bootstrap,
    /// Build only `navigation.hnav`.
    Navigation,
}

impl ContentSelection {
    fn includes_bootstrap(self) -> bool {
        matches!(self, Self::All | Self::Bootstrap)
    }

    fn includes_navigation(self) -> bool {
        matches!(self, Self::All | Self::Navigation)
    }
}

/// Summary statistics from building a navigation archive.
struct NavigationStats {
    owners: usize,
    cells: u64,
    room_structures: u64,
    static_object_shapes: u64,
    indoor_static_placements: u64,
    outdoor_explicit_placements: u64,
    outdoor_building_shells: u64,
    scenery_scenes: usize,
}

/// Prepared facts for one owner, ready for streaming cells and merging shared structures.
struct PreparedOwner {
    cells: Vec<NavigationCell>,
    structures: BTreeMap<LandblockCellStructureRef, NavigationRoomGeometry>,
}

/// Produces an unpublished output directory containing `content/` and `cli-content.zip`.
/// Existing outputs are refused, and a failure leaves no partial published pair.
pub fn generate(source: &Path, output: &Path) -> Result<()> {
    ensure!(
        !output.try_exists()?,
        "output already exists: {}",
        output.display()
    );
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let staging = tempfile::Builder::new()
        .prefix(".cli-content-")
        .tempdir_in(parent)?;
    let content_dir = staging.path().join("content");
    fs::create_dir(&content_dir)?;
    let content = open_source(source)?;
    let owners = landblock_owners(&content)?;
    build_bootstrap(&content, &content_dir.join(BOOTSTRAP_FILE))?;
    let stats = build_navigation(&content, &owners, &content_dir.join(NAVIGATION_FILE))?;
    write_zip(&content_dir, &staging.path().join("cli-content.zip"))?;
    fs::rename(staging.path(), output).context("publish complete generated output")?;
    log::info!(
        "Generated CLI content: {} owners, {} cells, {} shared room structures, {} shared object shapes ({} indoor, {} outdoor explicit, {} building shells, {} scenery scenes)",
        stats.owners,
        stats.cells,
        stats.room_structures,
        stats.static_object_shapes,
        stats.indoor_static_placements,
        stats.outdoor_explicit_placements,
        stats.outdoor_building_shells,
        stats.scenery_scenes
    );
    Ok(())
}

/// Builds selected CLI content archive(s) and replaces each target file atomically in `output`
/// after validation. Creates `output` if absent and preserves sibling files.
pub fn install(source: &Path, output: &Path, selection: ContentSelection) -> Result<()> {
    let output_exists = output.try_exists()?;
    if output_exists {
        ensure!(
            output.is_dir(),
            "output exists and is not a directory: {}",
            output.display()
        );
    }
    let content = open_source(source)?;
    let owners = if selection.includes_navigation() {
        Some(landblock_owners(&content)?)
    } else {
        None
    };
    if !output_exists {
        fs::create_dir_all(output)
            .with_context(|| format!("create output directory {}", output.display()))?;
    }
    let staging = tempfile::Builder::new()
        .prefix(".cli-content-")
        .tempdir_in(output)?;
    let mut staged_files = Vec::new();
    if selection.includes_bootstrap() {
        let bootstrap = staging.path().join(BOOTSTRAP_FILE);
        build_bootstrap(&content, &bootstrap)?;
        staged_files.push(BOOTSTRAP_FILE);
    }
    let nav_stats = if let Some(owners) = owners {
        let navigation = staging.path().join(NAVIGATION_FILE);
        let stats = build_navigation(&content, &owners, &navigation)?;
        staged_files.push(NAVIGATION_FILE);
        Some(stats)
    } else {
        None
    };
    for name in &staged_files {
        let destination = output.join(name);
        fs::rename(staging.path().join(name), &destination)
            .with_context(|| format!("install {}", destination.display()))?;
    }
    match nav_stats {
        Some(stats) => log::info!(
            "Installed CLI content ({}) into {}: {} owners, {} cells, {} shared room structures, {} shared object shapes ({} indoor, {} outdoor explicit, {} building shells, {} scenery scenes)",
            staged_files.join(", "),
            output.display(),
            stats.owners,
            stats.cells,
            stats.room_structures,
            stats.static_object_shapes,
            stats.indoor_static_placements,
            stats.outdoor_explicit_placements,
            stats.outdoor_building_shells,
            stats.scenery_scenes
        ),
        None => log::info!(
            "Installed CLI content ({}) into {}",
            staged_files.join(", "),
            output.display()
        ),
    }
    Ok(())
}

fn open_source(source: &Path) -> Result<ContentRepository> {
    ResolvedContent::open_preferred(source, |repo| landblock_entry_ids(repo).next().is_some())
        .map(|resolved| resolved.repository)
        .with_context(|| format!("open source content {}", source.display()))
}

fn landblock_entry_ids(content: &ContentRepository) -> impl Iterator<Item = u32> + '_ {
    content
        .resource_index()
        .iter()
        .filter(|entry| {
            entry.namespace == EOR_CELL_NAMESPACE && entry.type_id == DatFileType::Landblock as u32
        })
        .map(|entry| entry.file_id)
}

fn landblock_owners(content: &ContentRepository) -> Result<BTreeSet<u32>> {
    let owners = landblock_entry_ids(content).collect::<BTreeSet<_>>();
    ensure!(
        !owners.is_empty(),
        "source has no landblock records; provide a full content HBA or retail DAT directory"
    );
    Ok(owners)
}

fn build_bootstrap(content: &ContentRepository, output: &Path) -> Result<()> {
    generate_bootstrap(content, output)?;
    let parsed = ContentRepository::from_hba_path(output)?;
    parsed
        .read_character_gen_catalog()
        .context("validate complete character-creation catalog")?;
    parsed
        .read_motion_reference_data()
        .context("validate bootstrap motion closure")?;
    holtburger_content::spells::spell_components(&parsed)
        .context("validate bootstrap spell components and item templates")?;
    Ok(())
}

fn build_navigation(
    content: &ContentRepository,
    owners: &BTreeSet<u32>,
    output: &Path,
) -> Result<NavigationStats> {
    let cache = ContentDecodeCache::new();
    let region = cache.active_region_data(content)?;
    let mut writer = NavigationArchiveWriter::create(output)?;
    let mut shared: BTreeMap<u32, BTreeMap<u32, NavigationRoomGeometry>> = BTreeMap::new();
    // Cache resolved parts by source DID (including empty vectors for visual-only props).
    let mut object_parts_cache: BTreeMap<u32, Vec<StaticObjectColliderPart>> = BTreeMap::new();
    let mut cell_count = 0;
    let mut indoor_static_placements = 0;
    let mut outdoor_explicit_placements = 0;
    let mut outdoor_building_shells = 0;
    let scenery_catalog =
        prepare_scenery_catalog(content, &cache, &region, &mut object_parts_cache)?;
    let scenery_scenes = scenery_catalog.scenes.len();
    writer.add_scenery_catalog(&scenery_catalog)?;
    for (index, owner) in owners.iter().copied().enumerate() {
        let landblock = LandblockAssetAssembler
            .assemble(content, &cache, &region, owner)?
            .with_context(|| format!("missing source landblock 0x{owner:08X}"))?;
        let interior = LandblockInteriorSystemAssembler
            .assemble(content, &cache, &landblock)
            .with_context(|| format!("assemble source topology 0x{owner:08X}"))?;
        let prepared = prepare_owner(
            &landblock,
            &interior,
            &mut object_parts_cache,
            |source_did| resolve_static_object_collision_parts(content, &cache, source_did),
        )?;
        if !prepared.cells.is_empty() {
            indoor_static_placements += prepared
                .cells
                .iter()
                .map(|cell| cell.static_objects.len() as u64)
                .sum::<u64>();
            writer.add_cells(owner, &prepared.cells)?;
            cell_count += prepared.cells.len() as u64;
        }
        for (reference, geometry) in prepared.structures {
            let environment = shared.entry(reference.environment_id).or_default();
            match environment.entry(reference.local_selector) {
                Entry::Vacant(entry) => {
                    entry.insert(geometry);
                }
                Entry::Occupied(mut entry) => {
                    entry.get_mut().portals.extend(geometry.portals);
                }
            }
        }
        let terrain = prepare_terrain(&landblock, &mut object_parts_cache, |source_did| {
            resolve_static_object_collision_parts(content, &cache, source_did)
        })?;
        outdoor_explicit_placements += terrain.explicit_objects.len() as u64;
        outdoor_building_shells += terrain
            .buildings
            .iter()
            .filter(|building| building.source_did.is_some())
            .count() as u64;
        writer.add_terrain(owner, &terrain)?;
        if (index + 1) % 1000 == 0 {
            log::info!(
                "prepared {} / {} owners, {} cells",
                index + 1,
                owners.len(),
                cell_count
            );
        }
    }
    let room_structures: u64 = shared.values().map(|rooms| rooms.len() as u64).sum();
    for (environment, rooms) in shared {
        writer.add_room_geometry(environment, &rooms)?;
    }
    let mut static_object_shapes = 0;
    for (source_did, parts) in &object_parts_cache {
        if !parts.is_empty() {
            writer.add_object_geometry(*source_did, parts)?;
            static_object_shapes += 1;
        }
    }
    writer.finish()?;
    Ok(NavigationStats {
        owners: owners.len(),
        cells: cell_count,
        room_structures,
        static_object_shapes,
        indoor_static_placements,
        outdoor_explicit_placements,
        outdoor_building_shells,
        scenery_scenes,
    })
}

fn generate_bootstrap(content: &ContentRepository, output: &Path) -> Result<()> {
    let manifest = StripperManifest::micro();
    let mut writer = HbaStreamWriter::create(output)?;
    let mut entries = content.resource_index().iter().collect::<Vec<_>>();
    entries.sort_by(|a, b| (&a.namespace, a.file_id).cmp(&(&b.namespace, b.file_id)));
    // Multi-mount sources (such as retail highres + base portal DATs) list shared keys once per
    // mount; read_resource resolves mount precedence, so emit each key only once.
    entries.dedup_by(|a, b| a.namespace == b.namespace && a.file_id == b.file_id);
    for entry in entries {
        let kind = DatFileType::from_namespaced_id(&entry.namespace, entry.file_id);
        let keep = manifest.should_keep_entry(&entry.namespace, entry.file_id, kind)
            || (entry.namespace == EOR_PORTAL_NAMESPACE && kind == DatFileType::Clothing);
        if !keep {
            continue;
        }
        let resource = content.read_resource(ResourceKey::new(&entry.namespace, entry.file_id))?;
        if kind == DatFileType::Animation {
            let mut animation = Animation::read(&mut Cursor::new(resource.bytes))?;
            animation.prune_to_simulation_facts();
            let mut data = Cursor::new(Vec::new());
            animation.write(&mut data)?;
            writer.add_pruned(
                &entry.namespace,
                entry.file_id,
                entry.type_id,
                data.into_inner(),
            )?;
        } else if resource.metadata.is_pruned {
            writer.add_pruned(
                &entry.namespace,
                entry.file_id,
                entry.type_id,
                resource.bytes,
            )?;
        } else {
            // Intact setups retain model-free sphere/default-motion facts. Their small light
            // fields need no separate pruning path; no referenced visual resources are copied.
            writer.add(
                &entry.namespace,
                entry.file_id,
                entry.type_id,
                resource.bytes,
            )?;
        }
    }
    writer.finish()?;
    Ok(())
}

fn prepare_owner(
    landblock: &LandblockAsset,
    interior: &LandblockInteriorSystemAsset,
    object_parts_cache: &mut BTreeMap<u32, Vec<StaticObjectColliderPart>>,
    mut resolve_object: impl FnMut(u32) -> Result<Vec<StaticObjectColliderPart>>,
) -> Result<PreparedOwner> {
    let rooms = LandblockRoomShellAssembler.assemble(landblock, interior)?;
    let shells = rooms
        .colliders
        .iter()
        .map(|collider| {
            let StaticColliderPlacement::EnvCellShell { cell_id } = collider.source_placement
            else {
                anyhow::bail!("room assembler included an object obstacle");
            };
            Ok((cell_id, Arc::clone(&collider.shape)))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    let portals = interior
        .topology
        .portals
        .iter()
        .map(|p| ((p.source.env_cell_id, p.source.portal_index), p))
        .collect::<BTreeMap<_, _>>();
    let mut prepared = PreparedOwner {
        cells: Vec::new(),
        structures: BTreeMap::new(),
    };
    for cell in &interior.cells {
        let selector = (cell.env_cell_id & 0xffff) as u16;
        let volume = rooms
            .cell_volume(selector)
            .context("room assembler omitted a cell volume")?;
        let geometry = prepared
            .structures
            .entry(cell.structure)
            .or_insert_with(|| NavigationRoomGeometry {
                planes: volume.planes.clone(),
                shell: shells.get(&cell.env_cell_id).cloned(),
                portals: BTreeMap::new(),
            });
        let mut connections = Vec::new();
        for (index, aperture) in volume.portals.iter().enumerate() {
            let source = portals
                .get(&(cell.env_cell_id, index))
                .context("portal source is missing")?;
            geometry.portals.insert(
                source.polygon_id,
                NavigationPortalGeometry {
                    plane: aperture.plane,
                    vertices: aperture.aperture_vertices.clone(),
                },
            );
            let other_cell_id = match source.endpoint {
                LandblockPortalEndpoint::Internal { other_cell_id, .. }
                | LandblockPortalEndpoint::Outside { other_cell_id, .. } => other_cell_id,
            };
            connections.push(NavigationPortalConnection {
                flags: source.flags & 0x06,
                polygon_id: source.polygon_id,
                other_cell_id,
            });
        }
        let mut static_objects = Vec::new();
        for object in &cell.static_objects {
            let has_collision = match object_parts_cache.entry(object.source_did) {
                Entry::Occupied(entry) => !entry.get().is_empty(),
                Entry::Vacant(entry) => {
                    let parts = resolve_object(object.source_did).with_context(|| {
                        format!(
                            "resolve indoor static object 0x{:08X} in cell 0x{:08X}",
                            object.source_did, cell.env_cell_id
                        )
                    })?;
                    let non_empty = !parts.is_empty();
                    entry.insert(parts);
                    non_empty
                }
            };
            if has_collision {
                static_objects.push(NavigationStaticObjectPlacement {
                    source_did: object.source_did,
                    source_index: object.source_index,
                    placement: object.placement,
                });
            }
        }
        prepared.cells.push(NavigationCell {
            visible_cell_selectors: volume.visibility.visible_cell_selectors.clone(),
            selector,
            seen_outside: volume.visibility.seen_outside,
            structure: cell.structure,
            placement: cell.placement,
            portals: connections,
            static_objects,
        });
    }
    prepared.cells.sort_by_key(|cell| cell.selector);
    Ok(prepared)
}

fn resolve_cached_object_solidity(
    object_parts_cache: &mut BTreeMap<u32, Vec<StaticObjectColliderPart>>,
    source_did: u32,
    resolve_object: &mut impl FnMut(u32) -> Result<Vec<StaticObjectColliderPart>>,
) -> Result<bool> {
    match object_parts_cache.entry(source_did) {
        Entry::Occupied(entry) => Ok(!entry.get().is_empty()),
        Entry::Vacant(entry) => {
            let parts = resolve_object(source_did)?;
            let non_empty = !parts.is_empty();
            entry.insert(parts);
            Ok(non_empty)
        }
    }
}

fn prepare_scenery_catalog(
    content: &ContentRepository,
    cache: &ContentDecodeCache,
    region: &ActiveRegionData,
    object_parts_cache: &mut BTreeMap<u32, Vec<StaticObjectColliderPart>>,
) -> Result<NavigationSceneryCatalog> {
    let terrain_info = region
        .descriptor
        .terrain_info
        .as_ref()
        .context("RegionDesc has no terrain payload required for generated scenery")?;
    let scene_info = region
        .descriptor
        .scene_info
        .as_ref()
        .context("RegionDesc has no scene payload required for generated scenery")?;
    let terrain_scene_types = terrain_info
        .terrain_types
        .iter()
        .map(|tt| tt.scene_types.clone())
        .collect::<Vec<_>>();
    let scene_types = scene_info
        .scene_types
        .iter()
        .map(|st| st.scenes.clone())
        .collect::<Vec<_>>();

    let mut scenes = BTreeMap::new();
    let mut sources = BTreeMap::new();
    for scene_list in &scene_types {
        for &scene_id in scene_list {
            if scenes.contains_key(&scene_id) {
                continue;
            }
            let scene = cache
                .scene(content, scene_id)
                .with_context(|| format!("decode Scene 0x{scene_id:08X} for scenery catalog"))?;
            let templates = scene
                .object_templates
                .iter()
                .map(SceneryTemplateParams::from)
                .collect::<Vec<_>>();
            for template in &templates {
                if template.is_weenie
                    || matches!(
                        LandblockObjectSourceFamily::from_did(template.object_id),
                        LandblockObjectSourceFamily::Other(_)
                    )
                    || sources.contains_key(&template.object_id)
                {
                    continue;
                }
                let boundary = extract_scenery_boundary(content, cache, template.object_id)
                    .with_context(|| {
                        format!(
                            "extract scenery boundary for DID 0x{:08X}",
                            template.object_id
                        )
                    })?;
                let has_collision = if matches!(boundary, SceneryBoundary::Missing) {
                    false
                } else {
                    resolve_cached_object_solidity(
                        object_parts_cache,
                        template.object_id,
                        &mut |did| resolve_static_object_collision_parts(content, cache, did),
                    )
                    .with_context(|| {
                        format!(
                            "resolve generated scenery object 0x{:08X}",
                            template.object_id
                        )
                    })?
                };
                sources.insert(
                    template.object_id,
                    NavigationScenerySource {
                        boundary,
                        has_collision,
                    },
                );
            }
            scenes.insert(scene_id, templates);
        }
    }

    Ok(NavigationSceneryCatalog {
        terrain_scene_types,
        scene_types,
        scenes,
        sources,
    })
}

fn prepare_terrain(
    landblock: &LandblockAsset,
    object_parts_cache: &mut BTreeMap<u32, Vec<StaticObjectColliderPart>>,
    mut resolve_object: impl FnMut(u32) -> Result<Vec<StaticObjectColliderPart>>,
) -> Result<NavigationTerrain> {
    let is_outdoor = landblock.scene_class != LandblockSceneClass::DungeonOnly;
    let mut buildings = Vec::with_capacity(landblock.buildings.len());
    for building in &landblock.buildings {
        let source_did = if is_outdoor
            && resolve_cached_object_solidity(
                object_parts_cache,
                building.source_did,
                &mut resolve_object,
            )
            .with_context(|| {
                format!(
                    "resolve outdoor building 0x{:08X} in owner 0x{:08X}",
                    building.source_did, landblock.landblock_id
                )
            })? {
            Some(building.source_did)
        } else {
            None
        };
        buildings.push(NavigationBuilding {
            source_did,
            source_index: building.source_index,
            placement: building.placement,
            portals: building
                .portals
                .iter()
                .map(|portal| NavigationBuildingPortal {
                    other_cell_id: portal.other_cell_id,
                    other_portal_id: portal.other_portal_id,
                })
                .collect(),
        });
    }

    let mut explicit_objects = Vec::new();
    let mut visual_explicit_points = Vec::new();
    if is_outdoor {
        for object in &landblock.explicit_objects {
            if resolve_cached_object_solidity(
                object_parts_cache,
                object.source_did,
                &mut resolve_object,
            )
            .with_context(|| {
                format!(
                    "resolve outdoor explicit object 0x{:08X} in owner 0x{:08X}",
                    object.source_did, landblock.landblock_id
                )
            })? {
                explicit_objects.push(NavigationStaticObjectPlacement {
                    source_did: object.source_did,
                    source_index: object.source_index,
                    placement: object.placement,
                });
            } else {
                visual_explicit_points.push([object.placement.origin.x, object.placement.origin.y]);
            }
        }
    }

    Ok(NavigationTerrain {
        scene_class: landblock.scene_class,
        grid_size: landblock.terrain.grid_size,
        tile_size: landblock.terrain.tile_size,
        heights: landblock.terrain.heights.clone(),
        terrain_samples: landblock.terrain.terrain_samples.clone(),
        cell_diagonals: landblock.terrain.cell_diagonals.clone(),
        buildings,
        explicit_objects,
        visual_explicit_points,
    })
}

fn write_zip(content: &Path, output: &Path) -> Result<()> {
    let mut zip = ZipWriter::new(File::create_new(output)?);
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .last_modified_time(DateTime::default())
        .unix_permissions(0o644);
    for name in [BOOTSTRAP_FILE, NAVIGATION_FILE] {
        zip.start_file(name, options)?;
        std::io::copy(&mut File::open(content.join(name))?, &mut zip)?;
    }
    zip.finish()?.sync_all()?;
    Ok(())
}

/// Opens the two archives and prints block counts without a separate metadata receipt.
pub fn inspect(content: &Path) -> Result<()> {
    holtburger_content::installation::require_directory(content)?;
    ContentRepository::from_hba_path(content.join(BOOTSTRAP_FILE))?;
    let archive = NavigationArchive::open(content.join(NAVIGATION_FILE))?;
    let mut terrain_superblocks = 0;
    let mut cell_blocks = 0;
    let mut shared_blocks = 0;
    let mut shared_object_blocks = 0;
    let mut dictionary_blocks = 0;
    let mut scenery_catalog_blocks = 0;
    for key in archive.keys() {
        match key.kind {
            NavigationBlockKind::Terrain => terrain_superblocks += 1,
            NavigationBlockKind::Cells => cell_blocks += 1,
            NavigationBlockKind::SharedGeometry => shared_blocks += 1,
            NavigationBlockKind::SharedObjectGeometry => shared_object_blocks += 1,
            NavigationBlockKind::CompressionDictionary => dictionary_blocks += 1,
            NavigationBlockKind::SceneryCatalog => scenery_catalog_blocks += 1,
        }
    }
    log::info!(
        "CLI content: {terrain_superblocks} terrain superblocks, {cell_blocks} cell blocks, {shared_blocks} shared room geometry blocks, {shared_object_blocks} shared object geometry blocks, {dictionary_blocks} dictionaries, {scenery_catalog_blocks} scenery catalogs"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn generation_failure_does_not_publish_a_partial_pair() {
        let dir = tempfile::TempDir::new().unwrap();
        let source = dir.path().join("empty.hba");
        HbaStreamWriter::create(&source).unwrap().finish().unwrap();
        let output = dir.path().join("generated");
        assert!(generate(&source, &output).is_err());
        assert!(!output.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn generation_refuses_an_existing_output_before_touching_it() {
        let dir = tempfile::TempDir::new().unwrap();
        let output = dir.path().join("generated");
        fs::create_dir(&output).unwrap();
        fs::write(output.join("preserved"), b"existing output").unwrap();
        assert!(generate(&dir.path().join("missing-source.hba"), &output).is_err());
        assert_eq!(
            fs::read(output.join("preserved")).unwrap(),
            b"existing output"
        );
    }

    #[test]
    fn install_refuses_a_file_output_path() {
        let dir = tempfile::TempDir::new().unwrap();
        let output = dir.path().join("not-a-dir");
        fs::write(&output, b"existing file").unwrap();
        let error = install(
            &dir.path().join("missing-source.hba"),
            &output,
            ContentSelection::All,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("not a directory"), "{error}");
        assert_eq!(fs::read(&output).unwrap(), b"existing file");
    }

    #[test]
    fn install_does_not_create_output_directory_when_source_is_invalid() {
        let dir = tempfile::TempDir::new().unwrap();
        let output = dir.path().join("new-content");
        assert!(
            install(
                &dir.path().join("missing-source.hba"),
                &output,
                ContentSelection::All,
            )
            .is_err()
        );
        assert!(!output.exists());
    }

    #[test]
    fn install_failure_leaves_existing_files_and_directory_clean() {
        let dir = tempfile::TempDir::new().unwrap();
        let source = dir.path().join("empty.hba");
        HbaStreamWriter::create(&source).unwrap().finish().unwrap();
        let output = dir.path().join("content");
        fs::create_dir(&output).unwrap();
        fs::write(output.join(BOOTSTRAP_FILE), b"old bootstrap").unwrap();
        fs::write(output.join(NAVIGATION_FILE), b"old navigation").unwrap();
        fs::write(output.join("assets.hba"), b"untouched sibling").unwrap();

        for selection in [
            ContentSelection::All,
            ContentSelection::Bootstrap,
            ContentSelection::Navigation,
        ] {
            assert!(install(&source, &output, selection).is_err());
        }

        assert_eq!(
            fs::read(output.join(BOOTSTRAP_FILE)).unwrap(),
            b"old bootstrap"
        );
        assert_eq!(
            fs::read(output.join(NAVIGATION_FILE)).unwrap(),
            b"old navigation"
        );
        assert_eq!(
            fs::read(output.join("assets.hba")).unwrap(),
            b"untouched sibling"
        );
        // Staging tempdirs must be cleaned up on failure.
        assert_eq!(fs::read_dir(&output).unwrap().count(), 3);
    }

    #[test]
    fn generate_bootstrap_deduplicates_multi_mount_keys() {
        let dir = tempfile::TempDir::new().unwrap();
        let source_dir = dir.path().join("multi-mount");
        fs::create_dir(&source_dir).unwrap();

        // Higher-precedence archive has two namespaces; lower-precedence archive has one.
        let mut wide = HbaStreamWriter::create(source_dir.join("wide.hba")).unwrap();
        wide.add(
            EOR_PORTAL_NAMESPACE,
            0x1000_0001,
            DatFileType::Clothing as u32,
            b"wide-clothing".to_vec(),
        )
        .unwrap();
        wide.add(
            EOR_CELL_NAMESPACE,
            0x0001_FFFF,
            DatFileType::Landblock as u32,
            b"landblock".to_vec(),
        )
        .unwrap();
        wide.finish().unwrap();

        let mut narrow = HbaStreamWriter::create(source_dir.join("narrow.hba")).unwrap();
        narrow
            .add(
                EOR_PORTAL_NAMESPACE,
                0x1000_0001,
                DatFileType::Clothing as u32,
                b"narrow-clothing".to_vec(),
            )
            .unwrap();
        narrow.finish().unwrap();

        let repo = open_source(&source_dir).unwrap();
        let bootstrap = dir.path().join(BOOTSTRAP_FILE);
        generate_bootstrap(&repo, &bootstrap).unwrap();

        let written = ContentRepository::from_hba_path(&bootstrap).unwrap();
        assert_eq!(written.resource_index().len(), 1);
        let clothing = written
            .read_resource(ResourceKey::new(EOR_PORTAL_NAMESPACE, 0x1000_0001))
            .unwrap();
        assert_eq!(clothing.bytes, b"wide-clothing");
    }

    #[test]
    fn approved_input_zip_has_stable_bytes_and_exact_companions() {
        let dir = tempfile::TempDir::new().unwrap();
        let content = dir.path().join("content");
        fs::create_dir(&content).unwrap();
        for name in [BOOTSTRAP_FILE, NAVIGATION_FILE] {
            fs::write(content.join(name), name.as_bytes()).unwrap();
        }
        let first = dir.path().join("first.zip");
        let second = dir.path().join("second.zip");
        write_zip(&content, &first).unwrap();
        write_zip(&content, &second).unwrap();
        assert_eq!(fs::read(&first).unwrap(), fs::read(&second).unwrap());
        let mut archive = zip::ZipArchive::new(File::open(first).unwrap()).unwrap();
        let expected = [BOOTSTRAP_FILE, NAVIGATION_FILE];
        assert_eq!(archive.len(), expected.len());
        for name in expected {
            let mut bytes = Vec::new();
            archive
                .by_name(name)
                .unwrap()
                .read_to_end(&mut bytes)
                .unwrap();
            assert_eq!(bytes, name.as_bytes());
        }
    }
}

#[cfg(test)]
#[path = "cli_content/geometry_tests.rs"]
mod geometry_tests;
