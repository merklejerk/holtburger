//! Filesystem archive selection and mounting shared by runtime content consumers.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use holtburger_dat::{DatDatabase, DatFileType, HbaReader, ResourceSource, RetailDatKind};
use thiserror::Error;

use super::{ContentRepository, MountedContentSource};
use crate::RepositoryResourceIndexEntry;

#[cfg(test)]
#[path = "mounting_tests.rs"]
mod tests;

/// Selection failures remain distinguishable from resource failures after mounting.
#[derive(Debug, Error)]
pub enum ContentSelectionError {
    /// An installation selection cannot be an individual archive.
    #[error("Content location must be a directory: {}", path.display())]
    NotDirectory {
        /// Invalid installation path.
        path: PathBuf,
    },
    /// An installation is readable but lacks the consuming application's requirements.
    #[error("Content directory lacks required resources: {}", path.display())]
    Unsuitable {
        /// Directory rejected by the consumer.
        path: PathBuf,
    },
    /// Automatic candidates were absent, empty, or rejected by the consumer's admission rule.
    #[error("No suitable content archives found in discovery locations: {paths:?}")]
    NotDiscovered {
        /// Locations inspected in priority order.
        paths: Vec<PathBuf>,
    },
    /// A selected location could not be inspected, including a missing path.
    #[error("Could not inspect content location {}", path.display())]
    Unavailable {
        /// User-selected or automatically discovered location.
        path: PathBuf,
        /// Filesystem failure; discovery can distinguish absence from denied access.
        #[source]
        source: std::io::Error,
    },
    /// A directory contains no archives of the selected family.
    #[error("No content archives found under {}", path.display())]
    Empty {
        /// Directory inspected for content.
        path: PathBuf,
    },
    /// The exact selected file must have a supported extension.
    #[error("Expected an HBA or DAT archive at {}", path.display())]
    UnsupportedPath {
        /// Unsupported explicit file path.
        path: PathBuf,
    },
    /// A selected archive cannot provide readable, identified resources.
    #[error("Could not mount content archive {}", path.display())]
    Archive {
        /// Archive that failed initialization.
        path: PathBuf,
        /// Header, directory, inventory, or provenance failure.
        #[source]
        source: anyhow::Error,
    },
    /// One directory cannot contain two installations of the same retail archive role.
    #[error("Multiple DAT archives have role {kind}: {} and {}", first.display(), second.display())]
    DuplicateDatKind {
        /// Validated dataset/subset role shared by both files.
        kind: RetailDatKind,
        /// First provider in sorted path order.
        first: PathBuf,
        /// Conflicting provider.
        second: PathBuf,
    },
}

/// A repository and its canonical selection identity, resolved together for host startup.
#[derive(Debug)]
pub struct ResolvedContent {
    /// Exact selected directory or archive, used for saved-location identity.
    pub location: PathBuf,
    /// Open resources, inventory, and source provenance for this selection.
    pub repository: ContentRepository,
}

impl ResolvedContent {
    /// Resolves a user-selected location without environment or sibling-file overrides.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        Self::open_preferred(path, |_| true)
    }

    /// Prefer a directory's HBA installation when admitted by the consumer, otherwise try
    /// its DAT installation. Families never mix; unreadable archives remain errors. An exact
    /// file never falls back. The returned repository still requires consumer admission:
    /// retaining a rejected candidate lets the application report its missing resource.
    pub fn open_preferred(
        path: impl Into<PathBuf>,
        accepts: impl Fn(&ContentRepository) -> bool,
    ) -> Result<Self> {
        let path = path.into();
        let mut repository = open_selection(path.clone(), None)?;
        if path.is_dir() && !accepts(&repository) {
            match open_selection(path.clone(), Some(ArchiveFamily::Dat)) {
                Ok(retail) => repository = retail,
                Err(error)
                    if matches!(
                        error.downcast_ref::<ContentSelectionError>(),
                        Some(ContentSelectionError::Empty { .. })
                    ) => {}
                Err(error) => return Err(error),
            }
        }
        let location = fs::canonicalize(&path)
            .map_err(|source| ContentSelectionError::Unavailable { path, source })?;
        Ok(Self {
            location,
            repository,
        })
    }

    /// Tries each mountable installation until the consuming application admits its content.
    /// Rejection permits another candidate; malformed or unreadable archives remain errors.
    pub fn discover(
        default_root: PathBuf,
        accepts: impl Fn(&ContentRepository) -> bool,
    ) -> Result<Self> {
        crate::installation::discover_content_directories(Some(default_root), |path| {
            let selection = Self::open_directory(path, &accepts)?;
            Ok(accepts(&selection.repository).then_some(selection))
        })
    }

    /// Open an installation directory while retaining exact-file APIs for artifact consumers.
    pub fn open_directory(
        path: &Path,
        accepts: impl Fn(&ContentRepository) -> bool,
    ) -> Result<Self> {
        crate::installation::require_directory(path)?;
        Self::open_preferred(path.to_path_buf(), accepts)
    }

    /// Layers ordered HBA overlay archives ahead of the admitted base installation.
    ///
    /// `overlay_paths` must be ordered highest-precedence first; `self.location` stays bound to
    /// the base installation directory.
    pub fn with_hba_overlays(mut self, overlay_paths: &[PathBuf]) -> Result<Self> {
        self.repository = self.repository.with_hba_overlays(overlay_paths)?;
        Ok(self)
    }
}

/// Returns whether a directory entry has a canonical retail Asheron's Call DAT filename
/// (matched case-insensitively): `client_portal.dat`, `client_highres.dat`,
/// `client_cell_1.dat`, or `client_local_<locale>.dat`.
///
/// Directory scanning admits only these names so backup or third-party `.dat` files sitting in
/// a retail or ACE installation folder are ignored while binary header inspection still
/// validates each admitted archive's role and integrity.
pub fn is_retail_dat_filename(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "client_portal.dat" | "client_highres.dat" | "client_cell_1.dat"
    ) || lower
        .strip_prefix("client_local_")
        .and_then(|rest| rest.strip_suffix(".dat"))
        .is_some_and(|locale| !locale.is_empty())
}

/// Archive format controls directory family selection, never resource semantics.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ArchiveFamily {
    Hba,
    Dat,
}

impl ArchiveFamily {
    fn for_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?;
        if extension.eq_ignore_ascii_case("hba") {
            Some(Self::Hba)
        } else if extension.eq_ignore_ascii_case("dat") {
            Some(Self::Dat)
        } else {
            None
        }
    }
}

/// Format-specific identity needed for mounting precedence and duplicate detection.
#[derive(Clone, Copy)]
enum ArchiveScope {
    /// HBA namespace breadth preserves the established bundle precedence.
    Hba { namespace_count: usize },
    /// Retail base portal and highres are distinct roles in the same resource namespace.
    Retail(RetailDatKind),
}

/// One opened archive, retaining its identity until directory ordering is resolved.
struct OpenedArchive {
    /// Immutable namespaced resource reads.
    source: Arc<dyn ResourceSource>,
    /// Revision captured from the opened handle, for cache invalidation.
    revision: MountedContentSource,
    /// Source identity controls precedence without relying on its filename.
    scope: ArchiveScope,
    /// Entry inventory consumed by content discovery and motion projection.
    entries: Vec<RepositoryResourceIndexEntry>,
}

fn open_archive(path: &Path, family: ArchiveFamily) -> Result<OpenedArchive> {
    let description = path.display().to_string();
    let (source, metadata, scope, entries): (
        Arc<dyn ResourceSource>,
        fs::Metadata,
        ArchiveScope,
        Vec<RepositoryResourceIndexEntry>,
    ) = match family {
        ArchiveFamily::Hba => {
            let archive = HbaReader::open(path)?;
            let namespaces = archive
                .namespaces()
                .map(|namespace| namespace.to_string())
                .collect::<Vec<_>>();
            ensure!(!namespaces.is_empty(), "archive exposes no namespaces");
            let mut entries = Vec::new();
            for entry in archive.entries() {
                let entry = entry.context("could not read HBA index entry")?;
                entries.push(RepositoryResourceIndexEntry {
                    namespace: entry.namespace_id()?.to_string(),
                    file_id: entry.file_id,
                    type_id: entry.type_id,
                    size: entry.size,
                    is_pruned: entry.is_pruned(),
                    source_description: description.clone(),
                });
            }
            let metadata = archive.source_metadata()?;
            (
                Arc::new(archive),
                metadata,
                ArchiveScope::Hba {
                    namespace_count: namespaces.len(),
                },
                entries,
            )
        }
        ArchiveFamily::Dat => {
            let retail = DatDatabase::open_retail(path)?;
            let namespace = retail.kind.namespace();
            let archive = retail.database;
            let entries = archive
                .files
                .values()
                .map(|entry| RepositoryResourceIndexEntry {
                    namespace: namespace.to_owned(),
                    file_id: entry.id,
                    type_id: DatFileType::from_namespaced_id(namespace, entry.id) as u32,
                    // DAT directory sizes describe stored bytes; reads handle decompression.
                    size: entry.size,
                    is_pruned: false,
                    source_description: description.clone(),
                })
                .collect();
            let metadata = archive.source_metadata()?;
            (
                Arc::new(archive),
                metadata,
                ArchiveScope::Retail(retail.kind),
                entries,
            )
        }
    };
    ensure!(!entries.is_empty(), "archive contains no resources");
    Ok(OpenedArchive {
        source,
        revision: MountedContentSource {
            path: fs::canonicalize(path)?,
            size: metadata.len(),
            modified: metadata.modified()?,
        },
        scope,
        entries,
    })
}

/// Opens one exact path or a directory, optionally constraining legacy HBA constructors.
pub(super) fn open_selection(
    path: PathBuf,
    family: Option<ArchiveFamily>,
) -> Result<ContentRepository> {
    let metadata = fs::metadata(&path).map_err(|source| ContentSelectionError::Unavailable {
        path: path.clone(),
        source,
    })?;
    let mut candidates = Vec::new();
    if metadata.is_dir() {
        let read_paths = || -> std::io::Result<Vec<PathBuf>> {
            fs::read_dir(&path)?
                .map(|entry| entry.map(|entry| entry.path()))
                .collect()
        };
        let paths = read_paths().map_err(|source| ContentSelectionError::Unavailable {
            path: path.clone(),
            source,
        })?;
        let selected_family = family.unwrap_or_else(|| {
            if paths
                .iter()
                .any(|path| ArchiveFamily::for_path(path) == Some(ArchiveFamily::Hba))
            {
                ArchiveFamily::Hba
            } else {
                ArchiveFamily::Dat
            }
        });
        candidates.extend(paths.into_iter().filter_map(|path| {
            let admitted = match selected_family {
                ArchiveFamily::Hba => ArchiveFamily::for_path(&path) == Some(ArchiveFamily::Hba),
                ArchiveFamily::Dat => is_retail_dat_filename(&path),
            };
            admitted.then_some((path, selected_family))
        }));
    } else {
        let selected_family = ArchiveFamily::for_path(&path)
            .filter(|selected| family.is_none_or(|family| family == *selected))
            .ok_or_else(|| ContentSelectionError::UnsupportedPath { path: path.clone() })?;
        candidates.push((path.clone(), selected_family));
    }
    if candidates.is_empty() {
        return Err(ContentSelectionError::Empty { path }.into());
    }
    candidates.sort_by(|left, right| left.0.cmp(&right.0));
    let mut archives = Vec::new();
    let mut dat_roles = BTreeMap::new();
    for (candidate, family) in candidates {
        let archive =
            open_archive(&candidate, family).map_err(|source| ContentSelectionError::Archive {
                path: candidate.clone(),
                source,
            })?;
        if let ArchiveScope::Retail(kind) = archive.scope
            && let Some(first) = dat_roles.insert(kind, candidate.clone())
        {
            return Err(ContentSelectionError::DuplicateDatKind {
                kind,
                first,
                second: candidate,
            }
            .into());
        }
        archives.push(archive);
    }
    // Families never mix. HBA breadth wins; retail highres wins over base portal on
    // membership, matching retail disk controller query. Stable sorting preserves lexical path
    // order for otherwise equal sources.
    archives.sort_by_key(|archive| {
        std::cmp::Reverse(match archive.scope {
            ArchiveScope::Hba { namespace_count } => namespace_count,
            ArchiveScope::Retail(kind) => usize::from(kind == RetailDatKind::HighResolutionPortal),
        })
    });
    let mut repository = ContentRepository::from_mounts(Vec::new());
    repository.source_description = Some(path.display().to_string());
    for mut archive in archives {
        archive.entries.sort_by(|left, right| {
            (&left.namespace, left.file_id).cmp(&(&right.namespace, right.file_id))
        });
        repository.mounts.push(archive.source);
        repository.mounted_sources.push(archive.revision);
        repository.resource_index.extend(archive.entries);
    }
    rebuild_env_cells_index(&mut repository);
    Ok(repository)
}

/// Prepends ordered HBA overlay archives (highest-precedence first) onto an existing repository.
pub(super) fn prepend_hba_overlays(
    mut base: ContentRepository,
    overlay_paths: &[PathBuf],
) -> Result<ContentRepository> {
    if overlay_paths.is_empty() {
        return Ok(base);
    }
    let mut overlay_mounts = Vec::with_capacity(overlay_paths.len() + base.mounts.len());
    let mut overlay_sources = Vec::with_capacity(overlay_paths.len() + base.mounted_sources.len());
    let mut overlay_entries = Vec::new();
    for path in overlay_paths {
        let mut archive = open_archive(path, ArchiveFamily::Hba).map_err(|source| {
            ContentSelectionError::Archive {
                path: path.clone(),
                source,
            }
        })?;
        archive.entries.sort_by(|left, right| {
            (&left.namespace, left.file_id).cmp(&(&right.namespace, right.file_id))
        });
        overlay_mounts.push(archive.source);
        overlay_sources.push(archive.revision);
        overlay_entries.extend(archive.entries);
    }
    overlay_mounts.extend(base.mounts);
    overlay_sources.extend(base.mounted_sources);
    overlay_entries.extend(base.resource_index);
    base.mounts = overlay_mounts;
    base.mounted_sources = overlay_sources;
    base.resource_index = overlay_entries;
    // Reset cached material facts so overlaid textures, surfaces, or palettes take effect cleanly.
    base.material_facts = crate::material_graph::MaterialFacts::default();
    rebuild_env_cells_index(&mut base);
    Ok(base)
}

fn rebuild_env_cells_index(repository: &mut ContentRepository) {
    repository.env_cells_by_landblock.clear();
    for entry in &repository.resource_index {
        if entry.namespace == holtburger_dat::EOR_CELL_NAMESPACE
            && (0x0100..0xfffe).contains(&(entry.file_id & 0xffff))
        {
            repository
                .env_cells_by_landblock
                .entry(crate::normalize_landblock_id(entry.file_id))
                .or_default()
                .push(entry.file_id);
        }
    }
    for cells in repository.env_cells_by_landblock.values_mut() {
        cells.sort_unstable();
        cells.dedup();
    }
}
