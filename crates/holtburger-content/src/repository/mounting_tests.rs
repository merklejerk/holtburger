//! Synthetic archives exercise the actual directory and sector readers without retail files.

use std::fs;
use std::path::Path;

use holtburger_dat::{
    DAT_CELL_BLOCK_SIZE, DAT_HEADER_OFFSET, DAT_HIGHRES_SUBSET, DAT_MAGIC, DAT_PORTAL_BLOCK_SIZE,
    DIRECTORY_NODE_SIZE, DatFileType, EOR_CELL_NAMESPACE, EOR_PORTAL_NAMESPACE, HbaWriter,
    ResourceKey,
};
use tempfile::tempdir;

use super::{ContentRepository, ContentSelectionError, ResolvedContent};

#[test]
fn discovery_skips_absence_but_stops_at_a_broken_installation() {
    let root = tempdir().unwrap();
    let empty = root.path().join("empty");
    let valid = root.path().join("valid");
    fs::create_dir(&empty).unwrap();
    fs::create_dir(&valid).unwrap();
    write_hba(
        &valid.join("assets.hba"),
        EOR_PORTAL_NAMESPACE,
        0x0100_0001,
        b"resource",
        false,
    );
    let candidates = vec![root.path().join("absent"), empty.clone(), valid.clone()];
    let selection = discover_candidates(candidates.clone(), |_| true).unwrap();
    assert_eq!(selection.location, fs::canonicalize(valid).unwrap());
    fs::write(empty.join("broken.hba"), b"broken").unwrap();
    let error = discover_candidates(candidates, |_| true).unwrap_err();
    assert!(matches!(
        error.downcast_ref::<ContentSelectionError>(),
        Some(ContentSelectionError::Archive { .. })
    ));
}

#[test]
fn discovery_continues_after_application_rejection_and_reports_exhaustion() {
    let root = tempdir().unwrap();
    let rejected = root.path().join("small");
    let accepted = root.path().join("suitable");
    fs::create_dir(&rejected).unwrap();
    fs::create_dir(&accepted).unwrap();
    let key = ResourceKey::new(EOR_PORTAL_NAMESPACE, 0x0100_0001);
    write_hba(
        &rejected.join("small.hba"),
        EOR_PORTAL_NAMESPACE,
        key.file_id + 1,
        b"small",
        false,
    );
    write_hba(
        &accepted.join("suitable.hba"),
        key.namespace,
        key.file_id,
        b"suitable",
        false,
    );
    let selection = discover_candidates(vec![rejected.clone(), accepted.clone()], |repository| {
        repository.resource_metadata(key).is_some()
    })
    .unwrap();
    assert_eq!(selection.location, fs::canonicalize(accepted).unwrap());
    let error = discover_candidates(vec![rejected], |_| false).unwrap_err();
    assert!(matches!(
        error.downcast_ref::<ContentSelectionError>(),
        Some(ContentSelectionError::NotDiscovered { .. })
    ));
}

/// A DAT directory has 62 child addresses followed by a count and up to 61 entries.
const DIRECTORY_BRANCH_COUNT: usize = 62;
/// Every sector starts with the next-sector address, followed by payload bytes.
const SECTOR_LINK_BYTES: usize = size_of::<u32>();

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + size_of::<u32>()].copy_from_slice(&value.to_le_bytes());
}

fn write_sectors(bytes: &mut [u8], offset: usize, block_size: usize, payload: &[u8]) {
    let capacity = block_size - SECTOR_LINK_BYTES;
    let count = payload.len().div_ceil(capacity);
    for (index, chunk) in payload.chunks(capacity).enumerate() {
        let sector = offset + index * block_size;
        let next = if index + 1 == count {
            0
        } else {
            sector + block_size
        };
        put_u32(bytes, sector, next as u32);
        bytes[sector + SECTOR_LINK_BYTES..sector + SECTOR_LINK_BYTES + chunk.len()]
            .copy_from_slice(chunk);
    }
}

#[test]
fn consumer_admission_selects_one_suitable_family_with_hba_precedence() {
    let key = ResourceKey::new(EOR_PORTAL_NAMESPACE, 0x0500_000c);
    // Bootstrap is always present; its readable inventory cannot satisfy the consumer.
    for (full_hba, retail, expected) in [
        (false, false, None),
        (false, true, Some(b"retail".as_slice())),
        (true, false, Some(b"full".as_slice())),
        (true, true, Some(b"full".as_slice())),
    ] {
        let root = tempdir().unwrap();
        write_hba(
            &root.path().join("bootstrap.hba"),
            key.namespace,
            0x0100_0001,
            b"bootstrap",
            false,
        );
        if full_hba {
            write_hba(
                &root.path().join("assets.hba"),
                key.namespace,
                key.file_id,
                b"full",
                false,
            );
        }
        if retail {
            write_dat(
                &root.path().join("client_portal.dat"),
                1,
                key.file_id,
                b"retail",
            );
        }
        let admits = |repository: &ContentRepository| repository.resource_metadata(key).is_some();
        let selected = ResolvedContent::open_preferred(root.path(), admits).unwrap();
        assert_eq!(admits(&selected.repository), expected.is_some());
        if let Some(payload) = expected {
            assert_eq!(
                selected.repository.read_resource(key).unwrap().bytes,
                payload
            );
            // Mounting only one family means no bootstrap resource leaks into the DAT selection.
            assert_eq!(
                selected
                    .repository
                    .resource_metadata(ResourceKey::new(key.namespace, 0x0100_0001))
                    .is_some(),
                full_hba
            );
        }
        let discovered = discover_candidates(vec![root.path().to_path_buf()], admits);
        assert_eq!(discovered.is_ok(), expected.is_some());
    }
}

#[test]
fn admission_keeps_exact_files_and_archive_failures_visible() {
    let root = tempdir().unwrap();
    let key = ResourceKey::new(EOR_PORTAL_NAMESPACE, 0x0500_000c);
    let bootstrap = root.path().join("bootstrap.hba");
    write_hba(&bootstrap, key.namespace, 0x0100_0001, b"bootstrap", false);
    write_dat(
        &root.path().join("client_portal.dat"),
        1,
        key.file_id,
        b"retail",
    );
    let admits = |repository: &ContentRepository| repository.resource_metadata(key).is_some();
    let exact = ResolvedContent::open_preferred(&bootstrap, admits).unwrap();
    assert!(!admits(&exact.repository));
    // DAT-only directories remain suitable.
    fs::remove_file(&bootstrap).unwrap();
    assert!(admits(
        &ResolvedContent::open_preferred(root.path(), admits)
            .unwrap()
            .repository
    ));
    fs::write(&bootstrap, b"broken").unwrap();
    let error = ResolvedContent::open_preferred(root.path(), admits).unwrap_err();
    assert!(matches!(
        error.downcast_ref::<ContentSelectionError>(),
        Some(ContentSelectionError::Archive { .. })
    ));
}

/// Encodes the header fields and one leaf exactly as `DatDatabase` reads them.
fn write_dat(path: &Path, dataset: u32, id: u32, payload: &[u8]) {
    write_dat_subset(path, dataset, 0, id, payload);
}

/// Subset is encoded in the header so role selection is independent of filenames.
fn write_dat_subset(path: &Path, dataset: u32, subset: u32, id: u32, payload: &[u8]) {
    let block_size = if dataset == 2 {
        DAT_CELL_BLOCK_SIZE
    } else {
        DAT_PORTAL_BLOCK_SIZE
    } as usize;
    let capacity = block_size - SECTOR_LINK_BYTES;
    // Leave a full sector after the header start; never use an in-memory struct size on disk.
    let root = (DAT_HEADER_OFFSET as usize).div_ceil(block_size) * block_size + block_size;
    let data_offset = root + DIRECTORY_NODE_SIZE.div_ceil(capacity) * block_size;
    let length = data_offset + payload.len().div_ceil(capacity) * block_size;
    let mut bytes = vec![0; length];
    let header = [
        DAT_MAGIC,
        block_size as u32,
        length as u32,
        dataset,
        subset,
        0,
        0,
        0,
        root as u32,
        0,
        0,
        0,
        0,
        0,
        0,
    ];
    for (index, value) in header.into_iter().enumerate() {
        put_u32(
            &mut bytes,
            DAT_HEADER_OFFSET as usize + index * size_of::<u32>(),
            value,
        );
    }
    let mut directory = vec![0; DIRECTORY_NODE_SIZE];
    let count_offset = DIRECTORY_BRANCH_COUNT * size_of::<u32>();
    put_u32(&mut directory, count_offset, 1);
    // DatFileEntry: flags, id, first sector, stored length, timestamp, version.
    for (index, value) in [0, id, data_offset as u32, payload.len() as u32, 0, 0]
        .into_iter()
        .enumerate()
    {
        put_u32(
            &mut directory,
            count_offset + (index + 1) * size_of::<u32>(),
            value,
        );
    }
    write_sectors(&mut bytes, root, block_size, &directory);
    write_sectors(&mut bytes, data_offset, block_size, payload);
    fs::write(path, bytes).unwrap();
}

fn write_hba(path: &Path, namespace: &str, id: u32, payload: &[u8], pruned: bool) {
    let mut writer = HbaWriter::new();
    let type_id = DatFileType::from_namespaced_id(namespace, id) as u32;
    if pruned {
        writer
            .add_pruned(namespace, id, type_id, payload.to_vec())
            .unwrap();
    } else {
        writer
            .add(namespace, id, type_id, payload.to_vec())
            .unwrap();
    }
    writer.write(path).unwrap();
}

#[test]
fn dat_and_hba_supply_equivalent_payloads_inventory_and_provenance() {
    let root = tempdir().unwrap();
    let payload = vec![0x42; DIRECTORY_NODE_SIZE];
    for (dataset, namespace, id, expected_type) in [
        (1, EOR_PORTAL_NAMESPACE, 0x0100_0001, DatFileType::Model),
        (2, EOR_CELL_NAMESPACE, 0x0007_0219, DatFileType::IndoorCell),
        (
            3,
            holtburger_dat::EOR_LANGUAGE_NAMESPACE,
            0x2300_0001,
            DatFileType::StringTable,
        ),
    ] {
        let dat = root.path().join(format!("{dataset}.DAT"));
        let hba = root.path().join(format!("{dataset}.HBA"));
        write_dat(&dat, dataset, id, &payload);
        write_hba(&hba, namespace, id, &payload, false);
        for path in [&dat, &hba] {
            let repository = ContentRepository::open_selected(path).unwrap();
            assert_eq!(
                repository
                    .read_resource(ResourceKey::new(namespace, id))
                    .unwrap()
                    .bytes,
                payload
            );
            let index = repository.resource_index();
            assert_eq!(index.len(), 1);
            assert_eq!(
                (&*index[0].namespace, index[0].file_id, index[0].type_id),
                (namespace, id, expected_type as u32)
            );
            assert!(!index[0].is_pruned);
            if namespace == EOR_CELL_NAMESPACE && (0x0100..0xfffe).contains(&(id & 0xffff)) {
                assert_eq!(repository.archived_env_cells(id), &[id]);
            } else {
                assert!(repository.archived_env_cells(id).is_empty());
            }
            let revisions = repository.mounted_sources();
            assert_eq!(revisions.len(), 1);
            assert_eq!(revisions[0].path, fs::canonicalize(path).unwrap());
            assert_eq!(revisions[0].size, fs::metadata(path).unwrap().len());
            assert_eq!(
                revisions[0].modified,
                fs::metadata(path).unwrap().modified().unwrap()
            );
        }
    }
}

#[test]
fn archived_env_cells_are_unique_sorted_and_scoped_to_the_cell_namespace_and_owner() {
    let root = tempdir().unwrap();
    let ids = [
        0x0007_0219,
        0x0007_0100,
        0x0008_0100,
        0x0007_0001,
        0x0007_fffe,
        0x0007_ffff,
    ];
    let mut writer = HbaWriter::new();
    for id in ids {
        writer.add(EOR_CELL_NAMESPACE, id, 0, vec![0]).unwrap();
    }
    writer
        .add(EOR_PORTAL_NAMESPACE, 0x0007_0300, 0, vec![0])
        .unwrap();
    writer.write(root.path().join("cells.hba")).unwrap();
    // Duplicate mounted entries must not become duplicate interior cells.
    write_hba(
        &root.path().join("duplicate.hba"),
        EOR_CELL_NAMESPACE,
        ids[0],
        &[0],
        false,
    );
    let repository = ContentRepository::open_selected(root.path()).unwrap();
    assert_eq!(
        repository.archived_env_cells(0x0007_ffff),
        &[0x0007_0100, 0x0007_0219]
    );
    assert_eq!(repository.archived_env_cells(0x0008_ffff), &[0x0008_0100]);
    assert!(repository.archived_env_cells(0x0009_ffff).is_empty());
}

#[test]
fn directories_prefer_hba_and_preserve_full_over_pruned_resolution() {
    let root = tempdir().unwrap();
    let id = 0x0100_0001;
    write_dat(&root.path().join("client_portal.dat"), 1, id, b"DAT");
    write_hba(
        &root.path().join("a.hba"),
        EOR_PORTAL_NAMESPACE,
        id,
        b"pruned",
        true,
    );
    write_hba(
        &root.path().join("b.hba"),
        EOR_PORTAL_NAMESPACE,
        id,
        b"full",
        false,
    );
    let repository = ContentRepository::open_selected(root.path()).unwrap();
    assert_eq!(repository.mounted_sources().len(), 2);
    assert_eq!(
        repository
            .read_resource(ResourceKey::new(EOR_PORTAL_NAMESPACE, id))
            .unwrap()
            .bytes,
        b"full"
    );
    assert!(repository.mounted_sources()[0].path.ends_with("a.hba"));
}

#[test]
fn dat_directories_mount_distinct_namespaces_ignore_stray_dats_and_reject_duplicates() {
    let root = tempdir().unwrap();
    let id = 0x0100_0001;
    write_dat(&root.path().join("client_portal.dat"), 1, id, b"portal");
    write_dat(&root.path().join("client_cell_1.dat"), 2, id, b"cell");
    write_dat(
        &root.path().join("client_local_English.dat"),
        3,
        0x2300_0001,
        b"english",
    );
    // Unrelated/backup DATs (including corrupt non-AC files) must be ignored in directory scans.
    write_dat(
        &root.path().join("client_portal_backup.dat"),
        1,
        id,
        b"backup",
    );
    fs::write(root.path().join("plugin.dat"), b"not an ac dat").unwrap();

    let repository = ContentRepository::open_selected(root.path()).unwrap();
    assert_eq!(repository.resource_index().len(), 3);
    assert_eq!(
        repository
            .read_resource(ResourceKey::new(EOR_CELL_NAMESPACE, id))
            .unwrap()
            .bytes,
        b"cell"
    );
    assert_eq!(
        repository
            .read_resource(ResourceKey::new(
                holtburger_dat::EOR_LANGUAGE_NAMESPACE,
                0x2300_0001
            ))
            .unwrap()
            .bytes,
        b"english"
    );
    // Two admitted retail language DATs in the same directory still fail loudly.
    write_dat(
        &root.path().join("client_local_French.dat"),
        3,
        0x2300_0001,
        b"french",
    );
    let error = ContentRepository::open_selected(root.path()).unwrap_err();
    assert!(matches!(
        error.downcast_ref::<ContentSelectionError>(),
        Some(ContentSelectionError::DuplicateDatKind {
            kind: holtburger_dat::RetailDatKind::Language,
            ..
        })
    ));
}

#[test]
fn retail_dat_filename_allowlist_matches_case_insensitively_and_rejects_non_retail_names() {
    use super::is_retail_dat_filename;
    for accepted in [
        "client_portal.dat",
        "Client_Portal.DAT",
        "client_highres.dat",
        "client_cell_1.dat",
        "client_local_English.dat",
        "CLIENT_LOCAL_GERMAN.DAT",
    ] {
        assert!(
            is_retail_dat_filename(Path::new(accepted)),
            "expected {accepted} to be admitted"
        );
    }
    for rejected in [
        "client_portal_backup.dat",
        "client_cell_2.dat",
        "client_local_.dat",
        "portal.dat",
        "plugin.dat",
        "assets.hba",
    ] {
        assert!(
            !is_retail_dat_filename(Path::new(rejected)),
            "expected {rejected} to be ignored"
        );
    }
}

#[test]
fn retail_highres_shares_portal_namespace_and_wins_by_membership() {
    let root = tempdir().unwrap();
    let shared_id = 0x0600_0001;
    let portal = root.path().join("client_portal.dat");
    let highres = root.path().join("client_highres.dat");
    write_dat(&portal, 1, shared_id, b"base texture");
    let base = ContentRepository::open_selected(root.path()).unwrap();
    assert_eq!(
        base.read_resource(ResourceKey::new(EOR_PORTAL_NAMESPACE, shared_id))
            .unwrap()
            .bytes,
        b"base texture"
    );

    write_dat_subset(
        &highres,
        1,
        DAT_HIGHRES_SUBSET,
        shared_id,
        b"highres texture",
    );
    let both = ContentRepository::open_selected(root.path()).unwrap();
    assert_eq!(both.mounted_sources().len(), 2);
    assert_eq!(
        both.read_resource(ResourceKey::new(EOR_PORTAL_NAMESPACE, shared_id))
            .unwrap()
            .bytes,
        b"highres texture"
    );
    assert_eq!(
        both.mounted_sources()[0].path,
        fs::canonicalize(&highres).unwrap()
    );

    // When highres has no matching member, the base archive still supplies it.
    write_dat_subset(
        &highres,
        1,
        DAT_HIGHRES_SUBSET,
        shared_id + 1,
        b"other texture",
    );
    let distinct = ContentRepository::open_selected(root.path()).unwrap();
    assert_eq!(
        distinct
            .read_resource(ResourceKey::new(EOR_PORTAL_NAMESPACE, shared_id))
            .unwrap()
            .bytes,
        b"base texture"
    );
    assert_eq!(
        distinct
            .read_resource(ResourceKey::new(EOR_PORTAL_NAMESPACE, shared_id + 1))
            .unwrap()
            .bytes,
        b"other texture"
    );

    // Two admitted retail filenames claiming the same header role remain a duplicate-kind error.
    write_dat_subset(
        &root.path().join("client_cell_1.dat"),
        1,
        DAT_HIGHRES_SUBSET,
        shared_id + 2,
        b"ambiguous",
    );
    assert!(matches!(
        ContentRepository::open_selected(root.path())
            .unwrap_err()
            .downcast_ref::<ContentSelectionError>(),
        Some(ContentSelectionError::DuplicateDatKind {
            kind: holtburger_dat::RetailDatKind::HighResolutionPortal,
            ..
        })
    ));
}

#[test]
fn layered_portal_inventory_projects_each_resolved_key_once() {
    use binrw::BinRead;
    let root = tempdir().unwrap();
    let id = 0x0300_0001;
    write_dat(
        &root.path().join("client_portal.dat"),
        1,
        id,
        &1u32.to_le_bytes(),
    );
    write_dat_subset(
        &root.path().join("client_highres.dat"),
        1,
        DAT_HIGHRES_SUBSET,
        id,
        &2u32.to_le_bytes(),
    );
    let repository = ContentRepository::open_selected(root.path()).unwrap();
    assert_eq!(repository.resource_index().len(), 2);
    let projected = repository
        .decode_portal_records(DatFileType::Animation, u32::read_le)
        .unwrap();
    assert_eq!(projected, vec![2]);
}

#[test]
fn explicit_selection_never_probes_a_sibling_or_hides_invalid_hba() {
    let root = tempdir().unwrap();
    let id = 0x0100_0001;
    write_dat(&root.path().join("assets.dat"), 1, id, b"DAT");
    let missing_hba = ContentRepository::open_selected(root.path().join("assets.hba")).unwrap_err();
    assert!(matches!(
        missing_hba.downcast_ref::<ContentSelectionError>(),
        Some(ContentSelectionError::Unavailable { .. })
    ));
    fs::write(root.path().join("assets.hba"), b"invalid").unwrap();
    assert!(matches!(
        ContentRepository::open_selected(root.path())
            .unwrap_err()
            .downcast_ref::<ContentSelectionError>(),
        Some(ContentSelectionError::Archive { .. })
    ));
    assert_eq!(
        ContentRepository::open_selected(root.path().join("assets.dat"))
            .unwrap()
            .mounted_sources()
            .len(),
        1
    );
}

#[test]
fn empty_and_unrecognized_selections_fail_explicitly() {
    let root = tempdir().unwrap();
    assert!(matches!(
        ContentRepository::open_selected(root.path())
            .unwrap_err()
            .downcast_ref::<ContentSelectionError>(),
        Some(ContentSelectionError::Empty { .. })
    ));
    let path = root.path().join("unknown.dat");
    write_dat(&path, 99, 0x0100_0001, b"unknown");
    assert!(matches!(
        ContentRepository::open_selected(path)
            .unwrap_err()
            .downcast_ref::<ContentSelectionError>(),
        Some(ContentSelectionError::Archive { .. })
    ));
}

// Inject candidate locations so these tests never inspect the machine's platform data.
fn discover_candidates(
    paths: Vec<std::path::PathBuf>,
    accepts: impl Fn(&ContentRepository) -> bool,
) -> anyhow::Result<ResolvedContent> {
    crate::installation::discover_candidates(paths, |path| {
        let selection = ResolvedContent::open_directory(path, &accepts)?;
        Ok(accepts(&selection.repository).then_some(selection))
    })
}

#[test]
fn hba_overlays_take_precedence_over_earlier_overlays_and_base_dats() {
    let root = tempdir().unwrap();
    let base_dir = root.path().join("base");
    fs::create_dir(&base_dir).unwrap();
    write_dat(
        &base_dir.join("client_portal.dat"),
        1,
        0x0600_0001,
        b"base-a",
    );
    write_dat_subset(
        &base_dir.join("client_highres.dat"),
        1,
        DAT_HIGHRES_SUBSET,
        0x0600_0001,
        b"base-highres-a",
    );
    write_dat(
        &base_dir.join("client_cell_1.dat"),
        2,
        0xA1B2_0100,
        b"base-cell-0",
    );

    let pack_core = root.path().join("core.hba");
    {
        let mut writer = HbaWriter::new();
        writer
            .add(
                EOR_PORTAL_NAMESPACE,
                0x0600_0001,
                DatFileType::Texture as u32,
                b"core-a".to_vec(),
            )
            .unwrap();
        writer
            .add(
                EOR_PORTAL_NAMESPACE,
                0x0600_0002,
                DatFileType::Texture as u32,
                b"core-b".to_vec(),
            )
            .unwrap();
        writer
            .add(
                EOR_CELL_NAMESPACE,
                0xA1B2_0101,
                DatFileType::EnvCell as u32,
                b"overlay-cell-1".to_vec(),
            )
            .unwrap();
        writer.write(&pack_core).unwrap();
    }

    let pack_rollup = root.path().join("rollup.hba");
    write_hba(
        &pack_rollup,
        EOR_PORTAL_NAMESPACE,
        0x0600_0001,
        b"rollup-a",
        false,
    );

    let base_canonical = fs::canonicalize(&base_dir).unwrap();
    // Highest-precedence first: rollup overrides core, core overrides base (including retail highres).
    let resolved = ResolvedContent::open(&base_dir)
        .unwrap()
        .with_hba_overlays(&[pack_rollup.clone(), pack_core.clone()])
        .unwrap();
    assert_eq!(resolved.location, base_canonical);

    let repo = resolved.repository;
    assert_eq!(
        repo.read_resource(ResourceKey::new(EOR_PORTAL_NAMESPACE, 0x0600_0001))
            .unwrap()
            .bytes,
        b"rollup-a"
    );
    assert_eq!(
        repo.read_resource(ResourceKey::new(EOR_PORTAL_NAMESPACE, 0x0600_0002))
            .unwrap()
            .bytes,
        b"core-b"
    );
    assert_eq!(
        repo.read_resource(ResourceKey::new(EOR_CELL_NAMESPACE, 0xA1B2_0100))
            .unwrap()
            .bytes,
        b"base-cell-0"
    );
    assert_eq!(
        repo.archived_env_cells(0xA1B2_FFFF),
        &[0xA1B2_0100, 0xA1B2_0101]
    );
    assert_eq!(repo.mounted_sources().len(), 5);
    assert_eq!(
        repo.mounted_sources()[0].path,
        fs::canonicalize(&pack_rollup).unwrap()
    );
    assert_eq!(
        repo.mounted_sources()[1].path,
        fs::canonicalize(&pack_core).unwrap()
    );
}

#[test]
fn corrupt_or_missing_hba_overlay_fails_as_archive_error() {
    let root = tempdir().unwrap();
    let base_dir = root.path().join("base");
    fs::create_dir(&base_dir).unwrap();
    write_hba(
        &base_dir.join("assets.hba"),
        EOR_PORTAL_NAMESPACE,
        0x0600_0001,
        b"base",
        false,
    );
    let broken = root.path().join("broken.hba");
    fs::write(&broken, b"not-an-hba").unwrap();
    let error = ContentRepository::open_selected(&base_dir)
        .unwrap()
        .with_hba_overlays(&[broken])
        .unwrap_err();
    assert!(matches!(
        error.downcast_ref::<ContentSelectionError>(),
        Some(ContentSelectionError::Archive { .. })
    ));
}
