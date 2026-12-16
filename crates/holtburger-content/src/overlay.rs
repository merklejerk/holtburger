//! AC Asset Overlay v1 format types, pack path codec, and bounded ZIP-to-HBA conversion.
//!
//! This module stays strictly network-free: transport, discovery, and cache policy belong
//! to frontend/host layers, while this module owns the canonical pack layout and conversion
//! into Holtburger's local HBA representation.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use holtburger_dat::{
    DatFileType, EOR_CELL_NAMESPACE, EOR_LANGUAGE_NAMESPACE, EOR_PORTAL_NAMESPACE, HbaStreamWriter,
};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use zip::ZipArchive;

/// Supported AC Asset Overlay specification schema version.
pub const OVERLAY_SCHEMA_VERSION: u32 = 1;
/// Maximum allowed `manifest.json` payload size in bytes.
pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
/// Maximum number of packs permitted in one manifest.
pub const MAX_PACKS_PER_MANIFEST: usize = 256;
/// Maximum compressed `.zip` size per pack in bytes.
pub const MAX_PACK_COMPRESSED_BYTES: u64 = 512 * 1024 * 1024;
/// Maximum cumulative compressed bytes across all packs in one manifest.
pub const MAX_TOTAL_MANIFEST_COMPRESSED_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Maximum cumulative decompressed bytes permitted per pack.
pub const MAX_PACK_UNCOMPRESSED_BYTES: u64 = 1024 * 1024 * 1024;
/// Maximum decompressed bytes permitted for a single DAT record entry.
pub const MAX_ENTRY_UNCOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum number of resource entries permitted in a single pack.
pub const MAX_ENTRIES_PER_PACK: usize = 100_000;

/// Canonical directory namespace inside an AC Asset Overlay v1 `.zip` pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum OverlayNamespace {
    /// Base portal archive records (`client_portal.dat`).
    Portal,
    /// High-resolution portal archive records (`client_highres.dat`); wins over `Portal` within one pack.
    HighRes,
    /// Cell archive records (`client_cell_1.dat`).
    Cell,
    /// Language archive records (`client_local_English.dat`).
    Language,
}

impl OverlayNamespace {
    /// Canonical directory prefix used inside `.zip` overlay packs.
    pub const fn pack_dir(self) -> &'static str {
        match self {
            Self::Portal => "portal",
            Self::HighRes => "highres",
            Self::Cell => "cell",
            Self::Language => "language",
        }
    }

    /// Parses a canonical `.zip` directory prefix.
    pub fn from_pack_dir(dir: &str) -> Option<Self> {
        match dir {
            "portal" => Some(Self::Portal),
            "highres" => Some(Self::HighRes),
            "cell" => Some(Self::Cell),
            "language" => Some(Self::Language),
            _ => None,
        }
    }

    /// Target HBA namespace for runtime layered resolution.
    pub const fn hba_namespace(self) -> &'static str {
        match self {
            Self::Portal | Self::HighRes => EOR_PORTAL_NAMESPACE,
            Self::Cell => EOR_CELL_NAMESPACE,
            Self::Language => EOR_LANGUAGE_NAMESPACE,
        }
    }

    /// Priority when two entries in the same pack target the same HBA `(namespace, file_id)`.
    pub const fn intra_pack_priority(self) -> u8 {
        match self {
            Self::HighRes => 1,
            Self::Portal | Self::Cell | Self::Language => 0,
        }
    }
}

/// One pack reference inside an AC Asset Overlay v1 `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayPackEntry {
    /// Pack URL resolved relative to the manifest URL (`http://` or `https://`).
    pub url: String,
    /// 64-character hexadecimal SHA-256 digest of the `.zip` file bytes.
    pub sha256: String,
    /// Exact compressed `.zip` size in bytes.
    pub bytes: u64,
}

/// Top-level AC Asset Overlay v1 manifest (`manifest.json`).
///
/// Unknown optional properties are intentionally accepted for forward-compatible extensions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayManifest {
    /// Specification version; must equal `OVERLAY_SCHEMA_VERSION`.
    pub schema: u32,
    /// Ordered list of delta packs, lowest-to-highest precedence (later packs override earlier ones).
    pub packs: Vec<OverlayPackEntry>,
}

impl OverlayManifest {
    /// Validates structural and safety bounds of a parsed manifest.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema == OVERLAY_SCHEMA_VERSION,
            "unsupported overlay manifest schema version {} (expected {})",
            self.schema,
            OVERLAY_SCHEMA_VERSION
        );
        ensure!(
            self.packs.len() <= MAX_PACKS_PER_MANIFEST,
            "overlay manifest lists {} packs, exceeding limit of {}",
            self.packs.len(),
            MAX_PACKS_PER_MANIFEST
        );
        let mut total_compressed_bytes: u64 = 0;
        for (index, pack) in self.packs.iter().enumerate() {
            ensure!(
                !pack.url.trim().is_empty(),
                "overlay manifest pack[{index}] has an empty URL"
            );
            ensure!(
                is_valid_sha256_hex(&pack.sha256),
                "overlay manifest pack[{index}] has an invalid sha256 digest {:?}",
                pack.sha256
            );
            ensure!(
                pack.bytes <= MAX_PACK_COMPRESSED_BYTES,
                "overlay manifest pack[{index}] declares {} bytes, exceeding limit of {}",
                pack.bytes,
                MAX_PACK_COMPRESSED_BYTES
            );
            total_compressed_bytes = total_compressed_bytes.saturating_add(pack.bytes);
            ensure!(
                total_compressed_bytes <= MAX_TOTAL_MANIFEST_COMPRESSED_BYTES,
                "overlay manifest total compressed size ({} bytes) exceeds limit of {} bytes",
                total_compressed_bytes,
                MAX_TOTAL_MANIFEST_COMPRESSED_BYTES
            );
        }
        Ok(())
    }
}

/// Returns true when `value` is a 64-character ASCII hexadecimal SHA-256 digest.
pub fn is_valid_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Formats a canonical `.zip` pack entry path (for example `portal/02009999.bin`).
pub fn format_pack_entry_path(namespace: OverlayNamespace, file_id: u32) -> String {
    format!("{}/{file_id:08X}.bin", namespace.pack_dir())
}

/// Parses and strictly validates a `.zip` pack entry path (`^(portal|highres|cell|language)/([0-9a-fA-F]{8})\.bin$`).
pub fn parse_pack_entry_path(raw: &str) -> Result<(OverlayNamespace, u32)> {
    ensure!(
        !raw.is_empty() && !raw.starts_with('/') && !raw.contains('\\') && !raw.contains(".."),
        "invalid overlay pack entry path {raw:?}"
    );
    let mut segments = raw.split('/');
    let dir = segments
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing namespace directory in {raw:?}"))?;
    let filename = segments
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing file segment in {raw:?}"))?;
    ensure!(
        segments.next().is_none(),
        "overlay pack entry path {raw:?} has unexpected nested directories"
    );
    let namespace = OverlayNamespace::from_pack_dir(dir)
        .ok_or_else(|| anyhow::anyhow!("unknown overlay namespace {dir:?} in {raw:?}"))?;
    let hex_stem = filename
        .strip_suffix(".bin")
        .ok_or_else(|| anyhow::anyhow!("overlay pack entry {raw:?} must end with .bin"))?;
    ensure!(
        hex_stem.len() == 8 && hex_stem.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "overlay pack entry {raw:?} must use an 8-digit hexadecimal file ID"
    );
    let file_id = u32::from_str_radix(hex_stem, 16)
        .with_context(|| format!("invalid hex file ID in overlay pack entry {raw:?}"))?;
    Ok((namespace, file_id))
}

/// Validates a pure directory entry inside a `.zip` pack.
fn validate_directory_entry_path(raw: &str) -> Result<()> {
    ensure!(
        !raw.starts_with('/') && !raw.contains('\\') && !raw.contains(".."),
        "invalid overlay pack directory path {raw:?}"
    );
    Ok(())
}

/// Safety caps enforced during ZIP-to-HBA conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayConversionLimits {
    /// Maximum cumulative decompressed bytes read from the pack.
    pub max_uncompressed_bytes: u64,
    /// Maximum decompressed bytes read from any single entry.
    pub max_entry_uncompressed_bytes: u64,
    /// Maximum number of resource entries permitted in the pack.
    pub max_entries: usize,
}

impl Default for OverlayConversionLimits {
    fn default() -> Self {
        Self {
            max_uncompressed_bytes: MAX_PACK_UNCOMPRESSED_BYTES,
            max_entry_uncompressed_bytes: MAX_ENTRY_UNCOMPRESSED_BYTES,
            max_entries: MAX_ENTRIES_PER_PACK,
        }
    }
}

/// Summary returned after converting an overlay `.zip` pack into an `.hba` file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayConversionReport {
    /// Total valid resource entries inspected in the source `.zip`.
    pub entry_count: usize,
    /// Unique entries written into the `.hba` after intra-pack `highres > portal` resolution.
    pub written_entry_count: usize,
    /// Actual decompressed bytes written from the source `.zip`.
    pub uncompressed_bytes: u64,
}

/// Converts a verified AC Asset Overlay v1 `.zip` pack into an atomic local `.hba` archive.
///
/// Actual decompressed bytes are counted while streaming so spoofed ZIP header sizes cannot
/// bypass memory or disk caps. If any check fails, no partial output file is left behind.
pub fn convert_zip_pack_to_hba(
    zip_path: &Path,
    output_hba: &Path,
    limits: OverlayConversionLimits,
) -> Result<OverlayConversionReport> {
    let file = File::open(zip_path)
        .with_context(|| format!("could not open overlay pack {}", zip_path.display()))?;
    let mut archive = ZipArchive::new(file)
        .with_context(|| format!("could not read ZIP archive {}", zip_path.display()))?;

    let mut seen_exact: HashSet<(OverlayNamespace, u32)> = HashSet::new();
    let mut winners: BTreeMap<(&'static str, u32), (usize, OverlayNamespace)> = BTreeMap::new();
    let mut entry_count: usize = 0;

    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .with_context(|| format!("could not inspect ZIP entry #{index}"))?;
        let name = entry.name().to_owned();
        if entry.is_dir() {
            validate_directory_entry_path(&name)?;
            continue;
        }
        let (namespace, file_id) = parse_pack_entry_path(&name)?;
        ensure!(
            seen_exact.insert((namespace, file_id)),
            "duplicate overlay pack entry {name:?}"
        );
        entry_count += 1;
        ensure!(
            entry_count <= limits.max_entries,
            "overlay pack exceeds maximum of {} entries",
            limits.max_entries
        );

        let key = (namespace.hba_namespace(), file_id);
        match winners.get(&key) {
            Some(&(_, existing_ns))
                if existing_ns.intra_pack_priority() >= namespace.intra_pack_priority() => {}
            _ => {
                winners.insert(key, (index, namespace));
            }
        }
    }

    ensure!(
        entry_count > 0,
        "overlay pack {} contains no resource entries",
        zip_path.display()
    );

    let parent = output_hba
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("could not create directory {}", parent.display()))?;
    let temp = NamedTempFile::new_in(parent).with_context(|| {
        format!(
            "could not create temporary HBA file in {}",
            parent.display()
        )
    })?;
    let temp_path = temp.into_temp_path();

    let mut writer = HbaStreamWriter::create(&temp_path)
        .with_context(|| format!("could not initialize HBA writer at {}", temp_path.display()))?;
    let mut uncompressed_bytes: u64 = 0;

    for ((hba_namespace, file_id), (zip_index, _overlay_ns)) in &winners {
        let entry = archive
            .by_index(*zip_index)
            .with_context(|| format!("could not open ZIP entry #{zip_index}"))?;
        let remaining_total = limits
            .max_uncompressed_bytes
            .saturating_sub(uncompressed_bytes);
        let entry_cap = limits.max_entry_uncompressed_bytes.min(remaining_total);
        let mut bytes = Vec::new();
        // Read at most entry_cap + 1 bytes so oversized payloads fail immediately without OOM.
        entry
            .take(entry_cap.saturating_add(1))
            .read_to_end(&mut bytes)
            .with_context(|| {
                format!("could not decompress overlay record {hba_namespace}:0x{file_id:08X}")
            })?;
        let read_len = bytes.len() as u64;
        if read_len > limits.max_entry_uncompressed_bytes {
            bail!(
                "overlay record {hba_namespace}:0x{file_id:08X} exceeds single-entry limit of {} bytes",
                limits.max_entry_uncompressed_bytes
            );
        }
        uncompressed_bytes = uncompressed_bytes.saturating_add(read_len);
        if uncompressed_bytes > limits.max_uncompressed_bytes {
            bail!(
                "overlay pack exceeds uncompressed limit of {} bytes",
                limits.max_uncompressed_bytes
            );
        }
        let type_id = DatFileType::from_namespaced_id(hba_namespace, *file_id) as u32;
        writer
            .add(hba_namespace, *file_id, type_id, bytes)
            .with_context(|| {
                format!("could not write overlay record {hba_namespace}:0x{file_id:08X} to HBA")
            })?;
    }

    writer
        .finish()
        .with_context(|| format!("could not finalize HBA at {}", temp_path.display()))?;
    temp_path.persist(output_hba).map_err(|error| {
        anyhow::anyhow!(
            "could not publish overlay HBA to {}: {}",
            output_hba.display(),
            error.error
        )
    })?;

    Ok(OverlayConversionReport {
        entry_count,
        written_entry_count: winners.len(),
        uncompressed_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use holtburger_dat::{HbaReader, ResourceKey, ResourceSource};
    use std::io::Write;
    use tempfile::tempdir;
    use zip::write::SimpleFileOptions;

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = SimpleFileOptions::default();
        for (name, bytes) in entries {
            if name.ends_with('/') {
                zip.add_directory(*name, options).unwrap();
            } else {
                zip.start_file(*name, options).unwrap();
                zip.write_all(bytes).unwrap();
            }
        }
        zip.finish().unwrap();
    }

    #[test]
    fn parses_valid_pack_entry_paths_case_insensitively() {
        assert_eq!(
            parse_pack_entry_path("portal/02009999.bin").unwrap(),
            (OverlayNamespace::Portal, 0x0200_9999)
        );
        assert_eq!(
            parse_pack_entry_path("highres/0600abcd.bin").unwrap(),
            (OverlayNamespace::HighRes, 0x0600_ABCD)
        );
        assert_eq!(
            parse_pack_entry_path("cell/A1B2FFFF.bin").unwrap(),
            (OverlayNamespace::Cell, 0xA1B2_FFFF)
        );
        assert_eq!(
            parse_pack_entry_path("language/23000001.bin").unwrap(),
            (OverlayNamespace::Language, 0x2300_0001)
        );
        assert_eq!(
            format_pack_entry_path(OverlayNamespace::Cell, 0xA1B2_FFFF),
            "cell/A1B2FFFF.bin"
        );
    }

    #[test]
    fn rejects_invalid_and_traversal_pack_entry_paths() {
        for bad in [
            "",
            "/portal/02000001.bin",
            "../portal/02000001.bin",
            "portal/../02000001.bin",
            "portal\\02000001.bin",
            "portal/nested/02000001.bin",
            "unknown/02000001.bin",
            "portal/0200001.bin",
            "portal/020000001.bin",
            "portal/0200000G.bin",
            "portal/02000001.dat",
            "portal/02000001",
        ] {
            assert!(
                parse_pack_entry_path(bad).is_err(),
                "expected {bad:?} to be rejected"
            );
        }
    }

    #[test]
    fn converts_zip_pack_with_highres_precedence_and_ignores_clean_dirs() {
        let dir = tempdir().unwrap();
        let zip_path = dir.path().join("pack.zip");
        let hba_path = dir.path().join("out/pack.hba");
        write_zip(
            &zip_path,
            &[
                ("portal/", b""),
                ("portal/06001234.bin", b"portal-low"),
                ("highres/06001234.bin", b"highres-wins"),
                ("portal/02000001.bin", b"setup-bytes"),
                ("cell/A1B2FFFF.bin", b"cell-bytes"),
                ("language/23000001.bin", b"lang-bytes"),
            ],
        );

        let report =
            convert_zip_pack_to_hba(&zip_path, &hba_path, OverlayConversionLimits::default())
                .unwrap();
        assert_eq!(report.entry_count, 5);
        assert_eq!(report.written_entry_count, 4);
        assert_eq!(
            report.uncompressed_bytes,
            (b"highres-wins".len()
                + b"setup-bytes".len()
                + b"cell-bytes".len()
                + b"lang-bytes".len()) as u64
        );

        let reader = HbaReader::open(&hba_path).unwrap();
        assert_eq!(
            reader
                .get_file_by_key(ResourceKey::new(EOR_PORTAL_NAMESPACE, 0x0600_1234))
                .unwrap(),
            b"highres-wins"
        );
        assert_eq!(
            reader
                .get_file_by_key(ResourceKey::new(EOR_PORTAL_NAMESPACE, 0x0200_0001))
                .unwrap(),
            b"setup-bytes"
        );
        assert_eq!(
            reader
                .get_file_by_key(ResourceKey::new(EOR_CELL_NAMESPACE, 0xA1B2_FFFF))
                .unwrap(),
            b"cell-bytes"
        );
        assert_eq!(
            reader
                .get_file_by_key(ResourceKey::new(EOR_LANGUAGE_NAMESPACE, 0x2300_0001))
                .unwrap(),
            b"lang-bytes"
        );
    }

    #[test]
    fn rejects_empty_duplicate_and_oversized_packs_without_leaving_output() {
        let dir = tempdir().unwrap();

        // Empty pack
        let empty_zip = dir.path().join("empty.zip");
        let empty_hba = dir.path().join("empty.hba");
        write_zip(&empty_zip, &[("portal/", b"")]);
        assert!(
            convert_zip_pack_to_hba(&empty_zip, &empty_hba, OverlayConversionLimits::default())
                .is_err()
        );
        assert!(!empty_hba.exists());

        // Duplicate identical entry (different case, same namespace + file_id)
        let dup_zip = dir.path().join("dup.zip");
        let dup_hba = dir.path().join("dup.hba");
        write_zip(
            &dup_zip,
            &[("portal/0600abcd.bin", b"a"), ("portal/0600ABCD.bin", b"b")],
        );
        assert!(
            convert_zip_pack_to_hba(&dup_zip, &dup_hba, OverlayConversionLimits::default())
                .is_err()
        );
        assert!(!dup_hba.exists());

        // Single-entry limit
        let big_entry_zip = dir.path().join("big_entry.zip");
        let big_entry_hba = dir.path().join("big_entry.hba");
        write_zip(&big_entry_zip, &[("portal/06000001.bin", &[0u8; 16])]);
        let limits = OverlayConversionLimits {
            max_uncompressed_bytes: 100,
            max_entry_uncompressed_bytes: 8,
            max_entries: 10,
        };
        assert!(convert_zip_pack_to_hba(&big_entry_zip, &big_entry_hba, limits).is_err());
        assert!(!big_entry_hba.exists());

        // Total uncompressed limit
        let big_total_zip = dir.path().join("big_total.zip");
        let big_total_hba = dir.path().join("big_total.hba");
        write_zip(
            &big_total_zip,
            &[
                ("portal/06000001.bin", &[1u8; 8]),
                ("portal/06000002.bin", &[2u8; 8]),
            ],
        );
        let limits = OverlayConversionLimits {
            max_uncompressed_bytes: 12,
            max_entry_uncompressed_bytes: 10,
            max_entries: 10,
        };
        assert!(convert_zip_pack_to_hba(&big_total_zip, &big_total_hba, limits).is_err());
        assert!(!big_total_hba.exists());

        // Max entries limit
        let many_zip = dir.path().join("many.zip");
        let many_hba = dir.path().join("many.hba");
        write_zip(
            &many_zip,
            &[("portal/06000001.bin", b"a"), ("portal/06000002.bin", b"b")],
        );
        let limits = OverlayConversionLimits {
            max_uncompressed_bytes: 100,
            max_entry_uncompressed_bytes: 100,
            max_entries: 1,
        };
        assert!(convert_zip_pack_to_hba(&many_zip, &many_hba, limits).is_err());
        assert!(!many_hba.exists());
    }

    #[test]
    fn validates_manifest_schema_and_pack_bounds() {
        let valid = OverlayManifest {
            schema: OVERLAY_SCHEMA_VERSION,
            packs: vec![OverlayPackEntry {
                url: "packs/core.zip".to_owned(),
                sha256: "a".repeat(64),
                bytes: 128,
            }],
        };
        valid.validate().unwrap();

        let empty_packs = OverlayManifest {
            schema: OVERLAY_SCHEMA_VERSION,
            packs: Vec::new(),
        };
        empty_packs.validate().unwrap();

        let wrong_schema = OverlayManifest {
            schema: OVERLAY_SCHEMA_VERSION + 1,
            packs: Vec::new(),
        };
        assert!(wrong_schema.validate().is_err());

        let bad_sha = OverlayManifest {
            schema: OVERLAY_SCHEMA_VERSION,
            packs: vec![OverlayPackEntry {
                url: "packs/core.zip".to_owned(),
                sha256: "not-a-sha".to_owned(),
                bytes: 128,
            }],
        };
        assert!(bad_sha.validate().is_err());

        let too_large = OverlayManifest {
            schema: OVERLAY_SCHEMA_VERSION,
            packs: vec![OverlayPackEntry {
                url: "packs/core.zip".to_owned(),
                sha256: "b".repeat(64),
                bytes: MAX_PACK_COMPRESSED_BYTES + 1,
            }],
        };
        assert!(too_large.validate().is_err());

        // Cumulative total compressed size across multiple packs must also stay within bounds.
        let pack_count =
            (MAX_TOTAL_MANIFEST_COMPRESSED_BYTES / MAX_PACK_COMPRESSED_BYTES) as usize + 1;
        let cumulative_too_large = OverlayManifest {
            schema: OVERLAY_SCHEMA_VERSION,
            packs: (0..pack_count)
                .map(|index| OverlayPackEntry {
                    url: format!("packs/part-{index}.zip"),
                    sha256: "c".repeat(64),
                    bytes: MAX_PACK_COMPRESSED_BYTES,
                })
                .collect(),
        };
        assert!(cumulative_too_large.validate().is_err());
    }
}
