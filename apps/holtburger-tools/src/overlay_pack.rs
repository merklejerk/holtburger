//! Authoring and verification library for AC Asset Overlay v1 packs (`ac-overlay-pack`).

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use holtburger_content::{
    ContentRepository, OVERLAY_SCHEMA_VERSION, OverlayConversionLimits, OverlayManifest,
    OverlayNamespace, OverlayPackEntry, convert_zip_pack_to_hba, format_pack_entry_path,
    is_retail_dat_filename, parse_pack_entry_path,
};
use holtburger_dat::{
    DatDatabase, DatFileType, EOR_CELL_NAMESPACE, EOR_LANGUAGE_NAMESPACE, EOR_PORTAL_NAMESPACE,
    ResourceKey, RetailDatKind,
};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

/// Controls how `diff_to_pack` reads prior layers and updates `manifest.json`.
#[derive(Debug, Clone)]
pub enum ManifestTarget {
    /// Emit a standalone `.zip` pack without reading or writing a manifest.
    None,
    /// Build a single standalone pack and create or replace `manifest` with `[out_pack]`.
    Build {
        /// Destination `manifest.json` path.
        manifest: PathBuf,
        /// Optional pack URL recorded in `manifest.json` (defaults to `out_pack` relative to `manifest`).
        pack_url: Option<String>,
    },
    /// Layer the new pack on top of every pack currently listed in `manifest`.
    Append {
        /// Existing `manifest.json` path.
        manifest: PathBuf,
        /// Optional pack URL recorded in `manifest.json` (defaults to `out_pack` relative to `manifest`).
        pack_url: Option<String>,
        /// Optional local directory containing existing `.zip` packs (matched by `sha256` for remote URLs).
        packs_dir: Option<PathBuf>,
    },
    /// Keep all packs in `manifest` before the last entry and replace the top rollup pack.
    Rollup {
        /// Existing `manifest.json` path (must contain at least 2 packs).
        manifest: PathBuf,
        /// Optional pack URL recorded in `manifest.json` (defaults to `out_pack` relative to `manifest`).
        pack_url: Option<String>,
        /// Optional local directory containing existing `.zip` packs (matched by `sha256` for remote URLs).
        packs_dir: Option<PathBuf>,
    },
}

/// Options for generating a delta `.zip` overlay pack (and optional manifest update).
#[derive(Debug, Clone)]
pub struct DiffPackOptions {
    /// Vanilla/base content directory (retail DATs or HBA) or exact `.hba` file.
    pub base: PathBuf,
    /// Modified server content directory (retail DATs or HBA) or exact `.hba` file.
    pub custom: PathBuf,
    /// Destination path for the emitted `.zip` overlay pack.
    pub out_pack: PathBuf,
    /// Manifest behavior (`None`, `Build`, `Append`, or `Rollup`).
    pub manifest: ManifestTarget,
}

/// Summary of an emitted overlay pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffPackReport {
    /// Number of added or modified records written into `out_pack`.
    pub entry_count: usize,
    /// Exact compressed `.zip` size in bytes.
    pub bytes: u64,
    /// Lowercase 64-hex SHA-256 digest of the emitted `.zip`.
    pub sha256: String,
    /// Resolved pack URL written to the manifest when `--manifest` was supplied.
    pub pack_url: Option<String>,
}

/// Verification summary for a local `manifest.json` and its packs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyManifestReport {
    /// Total packs declared in the manifest.
    pub pack_count: usize,
    /// Total valid resource entries checked across all verified packs.
    pub total_entries: usize,
    /// Total compressed bytes verified across all packs.
    pub total_compressed_bytes: u64,
}

/// Diffs `custom` against `[base, retained_manifest_packs...]` and emits a deterministic v1 `.zip` pack.
pub fn diff_to_pack(options: &DiffPackOptions) -> Result<DiffPackReport> {
    let retained_packs = load_retained_manifest_packs(options)?;

    let base_records = load_installation_records(&options.base).with_context(|| {
        format!(
            "failed to read base content from {}",
            options.base.display()
        )
    })?;
    let custom_records = load_installation_records(&options.custom).with_context(|| {
        format!(
            "failed to read custom content from {}",
            options.custom.display()
        )
    })?;

    // Build effective baseline per HBA `(namespace, file_id)` matching runtime resolution order:
    // base (with retail highres > portal), then each retained manifest pack in order.
    let mut effective_base: BTreeMap<(&'static str, u32), Vec<u8>> = BTreeMap::new();
    apply_record_map(&mut effective_base, &base_records);
    for (_, pack_path) in &retained_packs {
        let pack_records = load_zip_pack_records(pack_path)
            .with_context(|| format!("failed to read existing pack {}", pack_path.display()))?;
        apply_record_map(&mut effective_base, &pack_records);
    }

    // Collect every custom entry whose bytes differ from the effective baseline.
    // When both retail portal and highres exist in `custom`, emit each changed role faithfully
    // while avoiding redundant emission when an entry matches the effective baseline.
    let mut emitted: BTreeMap<(OverlayNamespace, u32), Vec<u8>> = BTreeMap::new();
    let mut effective_custom: BTreeMap<(&'static str, u32), (OverlayNamespace, &Vec<u8>)> =
        BTreeMap::new();
    for (&(namespace, file_id), bytes) in &custom_records {
        let key = (namespace.hba_namespace(), file_id);
        match effective_custom.get(&key) {
            Some(&(existing_ns, _))
                if existing_ns.intra_pack_priority() >= namespace.intra_pack_priority() => {}
            _ => {
                effective_custom.insert(key, (namespace, bytes));
            }
        }
    }

    for (hba_key, (namespace, custom_bytes)) in effective_custom {
        let differs = match effective_base.get(&hba_key) {
            Some(base_bytes) => base_bytes != custom_bytes,
            None => true,
        };
        if differs {
            emitted.insert((namespace, hba_key.1), custom_bytes.clone());
        }
    }

    ensure!(
        !emitted.is_empty(),
        "no differences found between base and custom content; refusing to emit an empty pack"
    );

    let (bytes, sha256) = write_deterministic_pack_zip(&options.out_pack, &emitted)?;

    let pack_url = match &options.manifest {
        ManifestTarget::None => None,
        ManifestTarget::Build { manifest, pack_url }
        | ManifestTarget::Append {
            manifest, pack_url, ..
        }
        | ManifestTarget::Rollup {
            manifest, pack_url, ..
        } => {
            let url = resolve_manifest_pack_url(manifest, &options.out_pack, pack_url.as_deref())?;
            let mut packs: Vec<OverlayPackEntry> =
                retained_packs.into_iter().map(|(entry, _)| entry).collect();
            packs.push(OverlayPackEntry {
                url: url.clone(),
                sha256: sha256.clone(),
                bytes,
            });
            write_manifest_file(manifest, packs)?;
            Some(url)
        }
    };

    Ok(DiffPackReport {
        entry_count: emitted.len(),
        bytes,
        sha256,
        pack_url,
    })
}

/// Validates a local `manifest.json` and verifies every referenced `.zip` pack, optionally
/// locating remote-URL packs on disk by `sha256` inside `packs_dir`.
pub fn verify_manifest(
    manifest_path: &Path,
    packs_dir: Option<&Path>,
) -> Result<VerifyManifestReport> {
    let manifest = read_validated_manifest(manifest_path)?;
    let manifest_dir = manifest_parent_dir(manifest_path);
    let packs_index = packs_dir.map(index_packs_dir).transpose()?;
    let scratch_dir = tempfile::tempdir().context("could not create verification scratch dir")?;

    let mut total_entries = 0usize;
    let mut total_compressed_bytes = 0u64;

    for (index, pack) in manifest.packs.iter().enumerate() {
        let pack_path = resolve_verified_local_pack(
            index,
            pack,
            manifest_dir,
            packs_dir,
            packs_index.as_ref(),
        )?;
        let test_hba = scratch_dir.path().join(format!("pack-{index}.hba"));
        let report =
            convert_zip_pack_to_hba(&pack_path, &test_hba, OverlayConversionLimits::default())
                .with_context(|| format!("pack[{index}] ({}) failed conversion check", pack.url))?;
        total_entries += report.entry_count;
        total_compressed_bytes = total_compressed_bytes.saturating_add(pack.bytes);
    }

    Ok(VerifyManifestReport {
        pack_count: manifest.packs.len(),
        total_entries,
        total_compressed_bytes,
    })
}

fn apply_record_map(
    target: &mut BTreeMap<(&'static str, u32), Vec<u8>>,
    records: &BTreeMap<(OverlayNamespace, u32), Vec<u8>>,
) {
    // Apply lower-priority entries first (`Portal` before `HighRes`) so `HighRes` wins within one layer.
    for (&(namespace, file_id), bytes) in records {
        if namespace.intra_pack_priority() == 0 {
            target.insert((namespace.hba_namespace(), file_id), bytes.clone());
        }
    }
    for (&(namespace, file_id), bytes) in records {
        if namespace.intra_pack_priority() > 0 {
            target.insert((namespace.hba_namespace(), file_id), bytes.clone());
        }
    }
}

fn load_installation_records(path: &Path) -> Result<BTreeMap<(OverlayNamespace, u32), Vec<u8>>> {
    let metadata = fs::metadata(path)
        .with_context(|| format!("could not inspect content path {}", path.display()))?;
    if metadata.is_dir() {
        let mut dat_files = Vec::new();
        let mut hba_files = Vec::new();
        for entry in fs::read_dir(path)? {
            let entry_path = entry?.path();
            match entry_path.extension().and_then(|ext| ext.to_str()) {
                Some(ext) if ext.eq_ignore_ascii_case("hba") => hba_files.push(entry_path),
                Some(ext)
                    if ext.eq_ignore_ascii_case("dat") && is_retail_dat_filename(&entry_path) =>
                {
                    dat_files.push(entry_path);
                }
                _ => {}
            }
        }
        // Match ContentRepository directory precedence: HBA family if present, otherwise retail DATs.
        if !hba_files.is_empty() {
            return load_hba_repository_records(path);
        }
        ensure!(
            !dat_files.is_empty(),
            "directory {} contains neither HBA archives nor retail DAT files (client_portal.dat, client_highres.dat, client_cell_1.dat, client_local_*.dat)",
            path.display()
        );
        dat_files.sort();
        let mut records = BTreeMap::new();
        let mut seen_kinds: BTreeMap<RetailDatKind, PathBuf> = BTreeMap::new();
        for dat_path in dat_files {
            let retail = DatDatabase::open_retail(&dat_path)
                .with_context(|| format!("could not open retail DAT {}", dat_path.display()))?;
            if let Some(first) = seen_kinds.insert(retail.kind, dat_path.clone()) {
                bail!(
                    "multiple DAT archives in {} have role {}: {} and {}",
                    path.display(),
                    retail.kind,
                    first.display(),
                    dat_path.display()
                );
            }
            let overlay_ns = match retail.kind {
                RetailDatKind::Portal => OverlayNamespace::Portal,
                RetailDatKind::HighResolutionPortal => OverlayNamespace::HighRes,
                RetailDatKind::Cell => OverlayNamespace::Cell,
                RetailDatKind::Language => OverlayNamespace::Language,
            };
            let mut ids: Vec<u32> = retail.database.files.keys().copied().collect();
            ids.sort_unstable();
            for id in ids {
                if DatFileType::from_id(id) == DatFileType::Iteration {
                    continue;
                }
                let bytes = retail.database.get_file(id).with_context(|| {
                    format!("could not read 0x{id:08X} from {}", dat_path.display())
                })?;
                records.insert((overlay_ns, id), bytes);
            }
        }
        return Ok(records);
    }

    match path.extension().and_then(|ext| ext.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("hba") => load_hba_repository_records(path),
        Some(ext) if ext.eq_ignore_ascii_case("dat") => {
            let retail = DatDatabase::open_retail(path)?;
            let overlay_ns = match retail.kind {
                RetailDatKind::Portal => OverlayNamespace::Portal,
                RetailDatKind::HighResolutionPortal => OverlayNamespace::HighRes,
                RetailDatKind::Cell => OverlayNamespace::Cell,
                RetailDatKind::Language => OverlayNamespace::Language,
            };
            let mut records = BTreeMap::new();
            let mut ids: Vec<u32> = retail.database.files.keys().copied().collect();
            ids.sort_unstable();
            for id in ids {
                if DatFileType::from_id(id) == DatFileType::Iteration {
                    continue;
                }
                let bytes = retail.database.get_file(id)?;
                records.insert((overlay_ns, id), bytes);
            }
            Ok(records)
        }
        _ => bail!("unsupported content input {}", path.display()),
    }
}

fn load_hba_repository_records(path: &Path) -> Result<BTreeMap<(OverlayNamespace, u32), Vec<u8>>> {
    let repo = ContentRepository::open_selected(path)?;
    let mut records = BTreeMap::new();
    for entry in repo.resource_index() {
        if DatFileType::from_id(entry.file_id) == DatFileType::Iteration {
            continue;
        }
        let Some(overlay_ns) = (match entry.namespace.as_str() {
            EOR_PORTAL_NAMESPACE => Some(OverlayNamespace::Portal),
            EOR_CELL_NAMESPACE => Some(OverlayNamespace::Cell),
            EOR_LANGUAGE_NAMESPACE => Some(OverlayNamespace::Language),
            _ => None,
        }) else {
            continue;
        };
        if records.contains_key(&(overlay_ns, entry.file_id)) {
            continue;
        }
        let resource = repo.read_resource(ResourceKey::new(&entry.namespace, entry.file_id))?;
        records.insert((overlay_ns, entry.file_id), resource.bytes);
    }
    Ok(records)
}

fn load_zip_pack_records(zip_path: &Path) -> Result<BTreeMap<(OverlayNamespace, u32), Vec<u8>>> {
    let file = File::open(zip_path)?;
    let mut archive = ZipArchive::new(file)?;
    let mut records = BTreeMap::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        if entry.is_dir() {
            continue;
        }
        let (namespace, file_id) = parse_pack_entry_path(entry.name())?;
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes)?;
        ensure!(
            records.insert((namespace, file_id), bytes).is_none(),
            "duplicate entry {} in existing pack {}",
            entry.name(),
            zip_path.display()
        );
    }
    Ok(records)
}

fn write_deterministic_pack_zip(
    out_pack: &Path,
    entries: &BTreeMap<(OverlayNamespace, u32), Vec<u8>>,
) -> Result<(u64, String)> {
    let parent = out_pack
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("could not create output directory {}", parent.display()))?;
    let temp = NamedTempFile::new_in(parent)?;
    let temp_path = temp.into_temp_path();

    {
        let file = File::create(&temp_path)?;
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .last_modified_time(DateTime::default());
        for (&(namespace, file_id), bytes) in entries {
            let entry_path = format_pack_entry_path(namespace, file_id);
            zip.start_file(entry_path, options)?;
            zip.write_all(bytes)?;
        }
        zip.finish()?;
    }

    let bytes = fs::metadata(&temp_path)?.len();
    let sha256 = sha256_file(&temp_path)?;
    temp_path.persist(out_pack).map_err(|error| {
        anyhow::anyhow!(
            "could not publish overlay pack to {}: {}",
            out_pack.display(),
            error.error
        )
    })?;

    Ok((bytes, sha256))
}

fn resolve_manifest_pack_url(
    manifest_path: &Path,
    out_pack: &Path,
    explicit_url: Option<&str>,
) -> Result<String> {
    if let Some(url) = explicit_url {
        ensure!(!url.trim().is_empty(), "--pack-url cannot be empty");
        return Ok(url.trim().to_owned());
    }
    let manifest_dir = manifest_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let rel = out_pack.strip_prefix(manifest_dir).unwrap_or(out_pack);
    Ok(rel
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/"))
}

fn manifest_parent_dir(manifest_path: &Path) -> &Path {
    manifest_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn read_validated_manifest(manifest_path: &Path) -> Result<OverlayManifest> {
    let raw = fs::read_to_string(manifest_path)
        .with_context(|| format!("could not read manifest {}", manifest_path.display()))?;
    let manifest: OverlayManifest = serde_json::from_str(&raw)
        .with_context(|| format!("could not parse manifest JSON {}", manifest_path.display()))?;
    manifest.validate()?;
    Ok(manifest)
}

fn index_packs_dir(packs_dir: &Path) -> Result<BTreeMap<String, PathBuf>> {
    let mut by_sha256 = BTreeMap::new();
    let entries = fs::read_dir(packs_dir)
        .with_context(|| format!("could not read --packs-dir {}", packs_dir.display()))?;
    let mut paths = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        {
            paths.push(path);
        }
    }
    paths.sort();
    for path in paths {
        let sha256 = sha256_file(&path)?;
        by_sha256.entry(sha256).or_insert(path);
    }
    Ok(by_sha256)
}

fn resolve_verified_local_pack(
    index: usize,
    pack: &OverlayPackEntry,
    manifest_dir: &Path,
    packs_dir: Option<&Path>,
    packs_index: Option<&BTreeMap<String, PathBuf>>,
) -> Result<PathBuf> {
    let is_remote = pack.url.starts_with("http://") || pack.url.starts_with("https://");
    let expected_sha = pack.sha256.to_ascii_lowercase();
    let pack_path = if is_remote {
        let Some(index_map) = packs_index else {
            bail!(
                "pack[{index}] uses remote URL {:?}; pass --packs-dir <dir> pointing to the local .zip directory so it can be located by sha256",
                pack.url
            );
        };
        index_map.get(&expected_sha).cloned().with_context(|| {
            format!(
                "pack[{index}] ({}) with sha256 {} not found in --packs-dir {}",
                pack.url,
                expected_sha,
                packs_dir
                    .map(|dir| dir.display().to_string())
                    .unwrap_or_default()
            )
        })?
    } else {
        let relative_path = manifest_dir.join(&pack.url);
        if relative_path.is_file() {
            relative_path
        } else if let Some(found) = packs_index.and_then(|map| map.get(&expected_sha)) {
            found.clone()
        } else {
            bail!(
                "pack[{index}] file not found at {}",
                relative_path.display()
            );
        }
    };

    let metadata = fs::metadata(&pack_path)
        .with_context(|| format!("pack[{index}] file not found at {}", pack_path.display()))?;
    ensure!(
        metadata.len() == pack.bytes,
        "pack[{index}] ({}) size mismatch: manifest declares {} bytes, file is {} bytes",
        pack.url,
        pack.bytes,
        metadata.len()
    );
    let actual_sha = sha256_file(&pack_path)?;
    ensure!(
        actual_sha.eq_ignore_ascii_case(&pack.sha256),
        "pack[{index}] ({}) sha256 mismatch: manifest declares {}, actual is {}",
        pack.url,
        pack.sha256,
        actual_sha
    );
    Ok(pack_path)
}

fn load_retained_manifest_packs(
    options: &DiffPackOptions,
) -> Result<Vec<(OverlayPackEntry, PathBuf)>> {
    let (manifest_path, packs_dir, replace_last) = match &options.manifest {
        ManifestTarget::None | ManifestTarget::Build { .. } => return Ok(Vec::new()),
        ManifestTarget::Append {
            manifest,
            packs_dir,
            ..
        } => (manifest.as_path(), packs_dir.as_deref(), false),
        ManifestTarget::Rollup {
            manifest,
            packs_dir,
            ..
        } => (manifest.as_path(), packs_dir.as_deref(), true),
    };

    ensure!(
        manifest_path.exists(),
        "manifest {} does not exist yet; run `build` first to create the initial pack and manifest",
        manifest_path.display()
    );

    let prior = read_validated_manifest(manifest_path)?;
    let retained_entries: &[OverlayPackEntry] = if replace_last {
        ensure!(
            prior.packs.len() >= 2,
            "manifest {} has only {} pack(s); use `append` to add the first rollup layer or `build` to replace it",
            manifest_path.display(),
            prior.packs.len()
        );
        &prior.packs[..prior.packs.len() - 1]
    } else {
        &prior.packs
    };

    let manifest_dir = manifest_parent_dir(manifest_path);
    let packs_index = packs_dir.map(index_packs_dir).transpose()?;
    let mut resolved = Vec::with_capacity(retained_entries.len());
    for (index, pack) in retained_entries.iter().enumerate() {
        let pack_path = resolve_verified_local_pack(
            index,
            pack,
            manifest_dir,
            packs_dir,
            packs_index.as_ref(),
        )?;
        resolved.push((pack.clone(), pack_path));
    }
    Ok(resolved)
}

fn write_manifest_file(manifest_path: &Path, packs: Vec<OverlayPackEntry>) -> Result<()> {
    let manifest = OverlayManifest {
        schema: OVERLAY_SCHEMA_VERSION,
        packs,
    };
    manifest.validate()?;

    let parent = manifest_parent_dir(manifest_path);
    fs::create_dir_all(parent)?;
    let mut temp = NamedTempFile::new_in(parent)?;
    let serialized = format!("{}\n", serde_json::to_string_pretty(&manifest)?);
    temp.write_all(serialized.as_bytes())?;
    temp.flush()?;
    temp.persist(manifest_path).map_err(|error| {
        anyhow::anyhow!(
            "could not write manifest {}: {}",
            manifest_path.display(),
            error.error
        )
    })?;
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(hex::encode(hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use holtburger_dat::HbaWriter;
    use tempfile::tempdir;

    fn write_hba_bundle(path: &Path, entries: &[(&str, u32, &[u8])]) {
        let mut writer = HbaWriter::new();
        for &(namespace, file_id, bytes) in entries {
            let type_id = DatFileType::from_namespaced_id(namespace, file_id) as u32;
            writer
                .add(namespace, file_id, type_id, bytes.to_vec())
                .unwrap();
        }
        writer.write(path).unwrap();
    }

    #[test]
    fn diff_emits_only_changed_and_added_entries_and_round_trips_through_content_repository() {
        let dir = tempdir().unwrap();
        let base_dir = dir.path().join("base");
        let custom_dir = dir.path().join("custom");
        fs::create_dir(&base_dir).unwrap();
        fs::create_dir(&custom_dir).unwrap();

        write_hba_bundle(
            &base_dir.join("assets.hba"),
            &[
                (EOR_PORTAL_NAMESPACE, 0x0600_0001, b"unchanged"),
                (EOR_PORTAL_NAMESPACE, 0x0600_0002, b"old-icon"),
                (EOR_CELL_NAMESPACE, 0xA1B2_0100, b"base-cell"),
            ],
        );
        write_hba_bundle(
            &custom_dir.join("assets.hba"),
            &[
                (EOR_PORTAL_NAMESPACE, 0x0600_0001, b"unchanged"),
                (EOR_PORTAL_NAMESPACE, 0x0600_0002, b"new-icon"),
                (EOR_PORTAL_NAMESPACE, 0x0600_9999, b"added-icon"),
                (EOR_CELL_NAMESPACE, 0xA1B2_0100, b"base-cell"),
                (EOR_CELL_NAMESPACE, 0xA1B2_0101, b"added-cell"),
            ],
        );

        let dist_dir = dir.path().join("dist");
        let pack_zip = dist_dir.join("packs/core-v1.zip");
        let manifest_path = dist_dir.join("manifest.json");

        let report = diff_to_pack(&DiffPackOptions {
            base: base_dir.clone(),
            custom: custom_dir,
            out_pack: pack_zip.clone(),
            manifest: ManifestTarget::Build {
                manifest: manifest_path.clone(),
                pack_url: Some("packs/core-v1.zip".to_owned()),
            },
        })
        .unwrap();

        assert_eq!(report.entry_count, 3);
        assert_eq!(report.pack_url.as_deref(), Some("packs/core-v1.zip"));

        let verified = verify_manifest(&manifest_path, None).unwrap();
        assert_eq!(verified.pack_count, 1);
        assert_eq!(verified.total_entries, 3);

        // Convert pack to HBA and mount over base.
        let overlay_hba = dir.path().join("cache/core-v1.hba");
        convert_zip_pack_to_hba(&pack_zip, &overlay_hba, OverlayConversionLimits::default())
            .unwrap();
        let repo = ContentRepository::open_selected(&base_dir)
            .unwrap()
            .with_hba_overlays(&[overlay_hba])
            .unwrap();

        assert_eq!(
            repo.read_resource(ResourceKey::new(EOR_PORTAL_NAMESPACE, 0x0600_0001))
                .unwrap()
                .bytes,
            b"unchanged"
        );
        assert_eq!(
            repo.read_resource(ResourceKey::new(EOR_PORTAL_NAMESPACE, 0x0600_0002))
                .unwrap()
                .bytes,
            b"new-icon"
        );
        assert_eq!(
            repo.read_resource(ResourceKey::new(EOR_PORTAL_NAMESPACE, 0x0600_9999))
                .unwrap()
                .bytes,
            b"added-icon"
        );
        assert_eq!(
            repo.read_resource(ResourceKey::new(EOR_CELL_NAMESPACE, 0xA1B2_0101))
                .unwrap()
                .bytes,
            b"added-cell"
        );
    }

    #[test]
    fn rolling_pack_emits_only_changes_since_existing_pack_including_reverts() {
        let dir = tempdir().unwrap();
        let base_hba = dir.path().join("base.hba");
        let custom_v1_hba = dir.path().join("custom_v1.hba");
        let custom_v2_hba = dir.path().join("custom_v2.hba");

        write_hba_bundle(
            &base_hba,
            &[
                (EOR_PORTAL_NAMESPACE, 0x0600_0001, b"base-1"),
                (EOR_PORTAL_NAMESPACE, 0x0600_0002, b"base-2"),
            ],
        );
        write_hba_bundle(
            &custom_v1_hba,
            &[
                (EOR_PORTAL_NAMESPACE, 0x0600_0001, b"v1-1"),
                (EOR_PORTAL_NAMESPACE, 0x0600_0002, b"v1-2"),
            ],
        );
        // v2 keeps 0x0600_0001 at v1-1, REVERTS 0x0600_0002 back to base-2, and adds 0x0600_0003.
        write_hba_bundle(
            &custom_v2_hba,
            &[
                (EOR_PORTAL_NAMESPACE, 0x0600_0001, b"v1-1"),
                (EOR_PORTAL_NAMESPACE, 0x0600_0002, b"base-2"),
                (EOR_PORTAL_NAMESPACE, 0x0600_0003, b"v2-3"),
            ],
        );

        let manifest_path = dir.path().join("dist/manifest.json");
        let core_zip = dir.path().join("dist/packs/core.zip");
        let rollup_zip = dir.path().join("dist/packs/rollup.zip");

        diff_to_pack(&DiffPackOptions {
            base: base_hba.clone(),
            custom: custom_v1_hba,
            out_pack: core_zip.clone(),
            manifest: ManifestTarget::Build {
                manifest: manifest_path.clone(),
                pack_url: Some("packs/core.zip".to_owned()),
            },
        })
        .unwrap();

        let rollup_report = diff_to_pack(&DiffPackOptions {
            base: base_hba.clone(),
            custom: custom_v2_hba,
            out_pack: rollup_zip.clone(),
            manifest: ManifestTarget::Append {
                manifest: manifest_path.clone(),
                pack_url: Some("packs/rollup.zip".to_owned()),
                packs_dir: None,
            },
        })
        .unwrap();
        // Only the reverted 0x0600_0002 and newly added 0x0600_0003 should be in rollup.zip.
        assert_eq!(rollup_report.entry_count, 2);

        let verified = verify_manifest(&manifest_path, None).unwrap();
        assert_eq!(verified.pack_count, 2);

        let core_hba = dir.path().join("cache/core.hba");
        let rollup_hba = dir.path().join("cache/rollup.hba");
        convert_zip_pack_to_hba(&core_zip, &core_hba, OverlayConversionLimits::default()).unwrap();
        convert_zip_pack_to_hba(&rollup_zip, &rollup_hba, OverlayConversionLimits::default())
            .unwrap();

        // Highest precedence first: [rollup, core, base].
        let repo = ContentRepository::open_selected(&base_hba)
            .unwrap()
            .with_hba_overlays(&[rollup_hba, core_hba])
            .unwrap();
        assert_eq!(
            repo.read_resource(ResourceKey::new(EOR_PORTAL_NAMESPACE, 0x0600_0001))
                .unwrap()
                .bytes,
            b"v1-1"
        );
        assert_eq!(
            repo.read_resource(ResourceKey::new(EOR_PORTAL_NAMESPACE, 0x0600_0002))
                .unwrap()
                .bytes,
            b"base-2"
        );
        assert_eq!(
            repo.read_resource(ResourceKey::new(EOR_PORTAL_NAMESPACE, 0x0600_0003))
                .unwrap()
                .bytes,
            b"v2-3"
        );
    }

    #[test]
    fn verify_rejects_tampered_pack_bytes() {
        let dir = tempdir().unwrap();
        let base_hba = dir.path().join("base.hba");
        let custom_hba = dir.path().join("custom.hba");
        write_hba_bundle(&base_hba, &[(EOR_PORTAL_NAMESPACE, 0x0600_0001, b"a")]);
        write_hba_bundle(&custom_hba, &[(EOR_PORTAL_NAMESPACE, 0x0600_0001, b"b")]);

        let manifest_path = dir.path().join("dist/manifest.json");
        let pack_zip = dir.path().join("dist/packs/core.zip");
        diff_to_pack(&DiffPackOptions {
            base: base_hba,
            custom: custom_hba,
            out_pack: pack_zip.clone(),
            manifest: ManifestTarget::Build {
                manifest: manifest_path.clone(),
                pack_url: None,
            },
        })
        .unwrap();

        // Corrupt one byte while preserving length to exercise sha256 mismatch.
        let mut raw = fs::read(&pack_zip).unwrap();
        raw[0] ^= 0xFF;
        fs::write(&pack_zip, raw).unwrap();
        assert!(verify_manifest(&manifest_path, None).is_err());
    }

    fn write_minimal_dat(path: &Path, dataset: u32, subset: u32, id: u32, payload: &[u8]) {
        use holtburger_dat::{
            DAT_CELL_BLOCK_SIZE, DAT_HEADER_OFFSET, DAT_MAGIC, DAT_PORTAL_BLOCK_SIZE,
            DIRECTORY_NODE_SIZE,
        };
        const DIRECTORY_BRANCH_COUNT: usize = 62;
        const SECTOR_LINK_BYTES: usize = size_of::<u32>();

        let put_u32 = |bytes: &mut [u8], offset: usize, value: u32| {
            bytes[offset..offset + size_of::<u32>()].copy_from_slice(&value.to_le_bytes());
        };
        let block_size = if dataset == 2 {
            DAT_CELL_BLOCK_SIZE
        } else {
            DAT_PORTAL_BLOCK_SIZE
        } as usize;
        let capacity = block_size - SECTOR_LINK_BYTES;
        let root = (DAT_HEADER_OFFSET as usize).div_ceil(block_size) * block_size + block_size;
        let data_offset = root + DIRECTORY_NODE_SIZE.div_ceil(capacity) * block_size;
        let length = data_offset + payload.len().div_ceil(capacity) * block_size;
        let mut bytes = vec![0; length];
        for (index, value) in [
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
        ]
        .into_iter()
        .enumerate()
        {
            put_u32(
                &mut bytes,
                DAT_HEADER_OFFSET as usize + index * size_of::<u32>(),
                value,
            );
        }
        let mut directory = vec![0; DIRECTORY_NODE_SIZE];
        let count_offset = DIRECTORY_BRANCH_COUNT * size_of::<u32>();
        put_u32(&mut directory, count_offset, 1);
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
        for (offset, data) in [(root, directory.as_slice()), (data_offset, payload)] {
            let count = data.len().div_ceil(capacity);
            for (index, chunk) in data.chunks(capacity).enumerate() {
                let sector = offset + index * block_size;
                let next = if index + 1 == count {
                    0
                } else {
                    sector + block_size
                };
                put_u32(&mut bytes, sector, next as u32);
                bytes[sector + SECTOR_LINK_BYTES..sector + SECTOR_LINK_BYTES + chunk.len()]
                    .copy_from_slice(chunk);
            }
        }
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn diff_on_dat_directories_ignores_stray_dats_and_rejects_duplicate_roles() {
        let dir = tempdir().unwrap();
        let base_dir = dir.path().join("base");
        let custom_dir = dir.path().join("custom");
        fs::create_dir(&base_dir).unwrap();
        fs::create_dir(&custom_dir).unwrap();

        write_minimal_dat(
            &base_dir.join("client_portal.dat"),
            1,
            0,
            0x0600_0001,
            b"old",
        );
        write_minimal_dat(
            &base_dir.join("client_local_English.dat"),
            3,
            1,
            0x2300_0001,
            b"en-old",
        );
        // Stray backups / third-party .dat files must not break directory diffing.
        write_minimal_dat(
            &base_dir.join("client_portal_backup.dat"),
            1,
            0,
            0x0600_0001,
            b"backup",
        );
        fs::write(base_dir.join("plugin.dat"), b"not an ac dat").unwrap();

        write_minimal_dat(
            &custom_dir.join("Client_Portal.DAT"),
            1,
            0,
            0x0600_0001,
            b"new",
        );
        write_minimal_dat(
            &custom_dir.join("client_local_English.dat"),
            3,
            1,
            0x2300_0001,
            b"en-new",
        );
        fs::write(custom_dir.join("client_portal_orig.dat"), b"broken backup").unwrap();

        let out_pack = dir.path().join("pack.zip");
        let report = diff_to_pack(&DiffPackOptions {
            base: base_dir.clone(),
            custom: custom_dir.clone(),
            out_pack: out_pack.clone(),
            manifest: ManifestTarget::None,
        })
        .unwrap();
        assert_eq!(report.entry_count, 2);

        // Two admitted retail language DATs in the same directory must fail loudly.
        write_minimal_dat(
            &custom_dir.join("client_local_French.dat"),
            3,
            2,
            0x2300_0001,
            b"fr-new",
        );
        let err = diff_to_pack(&DiffPackOptions {
            base: base_dir,
            custom: custom_dir,
            out_pack,
            manifest: ManifestTarget::None,
        })
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("multiple DAT archives"),
            "unexpected error: {err:#}"
        );
    }

    #[test]
    fn manifest_targets_handle_build_append_rollup_guards_and_remote_packs_dir() {
        let dir = tempdir().unwrap();
        let base_hba = dir.path().join("base.hba");
        let custom_v1 = dir.path().join("custom_v1.hba");
        let custom_v2 = dir.path().join("custom_v2.hba");
        let custom_v3 = dir.path().join("custom_v3.hba");

        write_hba_bundle(&base_hba, &[(EOR_PORTAL_NAMESPACE, 0x0600_0001, b"base")]);
        write_hba_bundle(&custom_v1, &[(EOR_PORTAL_NAMESPACE, 0x0600_0001, b"v1")]);
        write_hba_bundle(
            &custom_v2,
            &[
                (EOR_PORTAL_NAMESPACE, 0x0600_0001, b"v1"),
                (EOR_PORTAL_NAMESPACE, 0x0600_0002, b"v2-added"),
            ],
        );
        write_hba_bundle(
            &custom_v3,
            &[
                (EOR_PORTAL_NAMESPACE, 0x0600_0001, b"v1"),
                (EOR_PORTAL_NAMESPACE, 0x0600_0003, b"v3-added"),
            ],
        );

        let manifest_path = dir.path().join("dist/manifest.json");
        let packs_dir = dir.path().join("dist/packs");
        let core_zip = packs_dir.join("core-v1.zip");
        let rollup_v2 = packs_dir.join("rollup-v2.zip");
        let rollup_v3 = packs_dir.join("rollup-v3.zip");
        let squashed_zip = packs_dir.join("core-v2.zip");

        // Append before initial build must fail loudly.
        let missing_manifest = diff_to_pack(&DiffPackOptions {
            base: base_hba.clone(),
            custom: custom_v1.clone(),
            out_pack: core_zip.clone(),
            manifest: ManifestTarget::Append {
                manifest: manifest_path.clone(),
                pack_url: None,
                packs_dir: None,
            },
        })
        .unwrap_err();
        assert!(format!("{missing_manifest:#}").contains("does not exist yet"));

        let core_cdn_url = "https://cdn.example.com/packs/core-v1.zip";
        diff_to_pack(&DiffPackOptions {
            base: base_hba.clone(),
            custom: custom_v1,
            out_pack: core_zip,
            manifest: ManifestTarget::Build {
                manifest: manifest_path.clone(),
                pack_url: Some(core_cdn_url.to_owned()),
            },
        })
        .unwrap();

        // Rollup on a 1-pack manifest must fail loudly so the base pack isn't wiped.
        let rollup_single = diff_to_pack(&DiffPackOptions {
            base: base_hba.clone(),
            custom: custom_v2.clone(),
            out_pack: rollup_v2.clone(),
            manifest: ManifestTarget::Rollup {
                manifest: manifest_path.clone(),
                pack_url: Some("https://cdn.example.com/packs/rollup-v2.zip".to_owned()),
                packs_dir: Some(packs_dir.clone()),
            },
        })
        .unwrap_err();
        assert!(format!("{rollup_single:#}").contains("use `append`"));

        // Append adds rollup-v2 on top of core-v1, locating core-v1 in --packs-dir by sha256.
        diff_to_pack(&DiffPackOptions {
            base: base_hba.clone(),
            custom: custom_v2,
            out_pack: rollup_v2,
            manifest: ManifestTarget::Append {
                manifest: manifest_path.clone(),
                pack_url: Some("https://cdn.example.com/packs/rollup-v2.zip".to_owned()),
                packs_dir: Some(packs_dir.clone()),
            },
        })
        .unwrap();

        // Rollup replaces rollup-v2 with rollup-v3 while keeping core-v1 and its CDN URL.
        diff_to_pack(&DiffPackOptions {
            base: base_hba.clone(),
            custom: custom_v3.clone(),
            out_pack: rollup_v3,
            manifest: ManifestTarget::Rollup {
                manifest: manifest_path.clone(),
                pack_url: Some("https://cdn.example.com/packs/rollup-v3.zip".to_owned()),
                packs_dir: Some(packs_dir.clone()),
            },
        })
        .unwrap();

        let manifest_v3: OverlayManifest =
            serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
        let urls_v3: Vec<&str> = manifest_v3
            .packs
            .iter()
            .map(|pack| pack.url.as_str())
            .collect();
        assert_eq!(
            urls_v3,
            vec![core_cdn_url, "https://cdn.example.com/packs/rollup-v3.zip"]
        );

        // Local verify with --packs-dir verifies remote-URL manifests by sha256.
        assert!(verify_manifest(&manifest_path, None).is_err());
        let verified = verify_manifest(&manifest_path, Some(&packs_dir)).unwrap();
        assert_eq!(verified.pack_count, 2);

        // Build replaces the entire stack with one standalone pack (squash).
        diff_to_pack(&DiffPackOptions {
            base: base_hba,
            custom: custom_v3,
            out_pack: squashed_zip,
            manifest: ManifestTarget::Build {
                manifest: manifest_path.clone(),
                pack_url: Some("packs/core-v2.zip".to_owned()),
            },
        })
        .unwrap();
        let manifest_squashed: OverlayManifest =
            serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
        assert_eq!(manifest_squashed.packs.len(), 1);
        assert_eq!(manifest_squashed.packs[0].url, "packs/core-v2.zip");
    }
}
