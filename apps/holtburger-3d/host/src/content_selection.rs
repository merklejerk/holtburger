//! App-owned admission of visual content before host startup or saved-location acceptance.

use anyhow::{Context, Result};
use holtburger_content::{
    ContentRepository, ContentResourceError, ContentResourceErrorKind, ResolvedContent,
};
use holtburger_dat::{EOR_PORTAL_NAMESPACE, ResourceKey};

use crate::host_mode::HostContentSelection;

/// Surface texture retained by full conversion and omitted by both small archive profiles.
/// This is a cheap admission heuristic, not a claim that every runtime dependency is present.
pub const VISUAL_CONTENT_SENTINEL: ResourceKey<'static> =
    ResourceKey::new(EOR_PORTAL_NAMESPACE, 0x0500_000C);

const CONTENT_GUIDANCE: &str =
    "Select a retail DAT installation or a full HBA; TUI micro/pruned content cannot render 3D";

fn accepts(repository: &ContentRepository) -> bool {
    repository
        .resource_metadata(VISUAL_CONTENT_SENTINEL)
        .is_some()
}

/// Shared candidate ordering stays in content; the 3D application chooses its admission rule.
pub fn resolve(selection: HostContentSelection) -> Result<ResolvedContent> {
    match selection {
        HostContentSelection::Automatic(root) => {
            ResolvedContent::discover(root, accepts).context(CONTENT_GUIDANCE)
        }
        HostContentSelection::Explicit(path) => {
            let resolved = ResolvedContent::open_directory(&path, accepts)?;
            if !accepts(&resolved.repository) {
                return Err(ContentResourceError {
                    kind: ContentResourceErrorKind::Missing,
                    namespace: VISUAL_CONTENT_SENTINEL.namespace.into(),
                    file_id: VISUAL_CONTENT_SENTINEL.file_id,
                    source_description: resolved.repository.source_description().map(str::to_owned),
                    source: anyhow::anyhow!(CONTENT_GUIDANCE),
                }
                .into());
            }
            Ok(resolved)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use holtburger_dat::{HbaWriter, file_type::DatFileType};

    #[test]
    fn admission_reads_only_index_metadata() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("assets.hba");
        let mut writer = HbaWriter::new();
        writer
            .add(
                VISUAL_CONTENT_SENTINEL.namespace,
                VISUAL_CONTENT_SENTINEL.file_id,
                DatFileType::SurfaceTexture as u32,
                vec![0],
            )
            .unwrap();
        writer.write(&path).unwrap();
        let resolved = resolve(HostContentSelection::Explicit(directory.path().into())).unwrap();
        assert!(accepts(&resolved.repository));
        let bootstrap = directory.path().join("bootstrap.hba");
        let mut small = HbaWriter::new();
        small
            .add(
                EOR_PORTAL_NAMESPACE,
                0x0400_0001,
                DatFileType::Palette as u32,
                vec![0],
            )
            .unwrap();
        small.write(&bootstrap).unwrap();
        for selection in [
            HostContentSelection::Explicit(directory.path().to_path_buf()),
            HostContentSelection::Automatic(directory.path().to_path_buf()),
        ] {
            assert!(accepts(&resolve(selection).unwrap().repository));
        }
        let error = resolve(HostContentSelection::Explicit(bootstrap)).unwrap_err();
        assert!(matches!(
            crate::content_failure::ContentFailure::from_error(&error),
            Some(crate::content_failure::ContentFailure::Selection {
                reason: crate::content_failure::SelectionFailureReason::Invalid,
                ..
            })
        ));
    }

    #[test]
    fn missing_sentinel_is_a_recoverable_content_failure() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("assets.hba");
        let mut writer = HbaWriter::new();
        writer
            .add(
                EOR_PORTAL_NAMESPACE,
                0x0400_0001,
                DatFileType::Palette as u32,
                vec![0],
            )
            .unwrap();
        writer.write(&path).unwrap();
        let error = resolve(HostContentSelection::Explicit(directory.path().into())).unwrap_err();
        assert!(matches!(
            crate::content_failure::ContentFailure::from_error(&error),
            Some(crate::content_failure::ContentFailure::Resource { file_id, .. })
                if file_id == VISUAL_CONTENT_SENTINEL.file_id
        ));
        assert!(format!("{error:#}").contains(CONTENT_GUIDANCE));
    }

    #[test]
    fn base_admission_precedes_overlays_and_overlays_override_records_and_mount_identity() {
        let directory = tempfile::tempdir().unwrap();
        let base_dir = directory.path().join("base");
        std::fs::create_dir(&base_dir).unwrap();
        let mut base = HbaWriter::new();
        base.add(
            VISUAL_CONTENT_SENTINEL.namespace,
            VISUAL_CONTENT_SENTINEL.file_id,
            DatFileType::SurfaceTexture as u32,
            vec![1, 2, 3],
        )
        .unwrap();
        base.write(base_dir.join("assets.hba")).unwrap();

        let overlay_path = directory.path().join("overlay.hba");
        let mut overlay = HbaWriter::new();
        overlay
            .add(
                VISUAL_CONTENT_SENTINEL.namespace,
                VISUAL_CONTENT_SENTINEL.file_id,
                DatFileType::SurfaceTexture as u32,
                vec![9, 9, 9],
            )
            .unwrap();
        overlay.write(&overlay_path).unwrap();

        let base_only = resolve(HostContentSelection::Explicit(base_dir.clone())).unwrap();
        let overlaid = resolve(HostContentSelection::Explicit(base_dir))
            .unwrap()
            .with_hba_overlays(std::slice::from_ref(&overlay_path))
            .unwrap();

        assert_eq!(
            base_only
                .repository
                .read_resource(VISUAL_CONTENT_SENTINEL)
                .unwrap()
                .bytes,
            vec![1, 2, 3]
        );
        assert_eq!(
            overlaid
                .repository
                .read_resource(VISUAL_CONTENT_SENTINEL)
                .unwrap()
                .bytes,
            vec![9, 9, 9]
        );
        // Mounted source stamps differ so WorldMapService isolates cached tiles automatically.
        assert_ne!(
            base_only.repository.mounted_sources(),
            overlaid.repository.mounted_sources()
        );
        assert_eq!(overlaid.location, base_only.location);
    }
}
