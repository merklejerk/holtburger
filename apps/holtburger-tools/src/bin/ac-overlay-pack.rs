//! CLI for building and verifying AC Asset Overlay v1 delta packs and manifests.

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};
use holtburger_tools::overlay_pack::{
    DiffPackOptions, ManifestTarget, diff_to_pack, verify_manifest,
};

#[derive(Parser, Debug)]
#[command(
    author,
    version,
    about = "Build and verify AC Asset Overlay v1 delta packs and manifests"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Build a single standalone v1 .zip pack from --base to --custom (creates or replaces --manifest).
    Build {
        /// Base installation directory (retail DATs or HBA) or exact archive file.
        #[arg(long)]
        base: PathBuf,
        /// Custom server installation directory (retail DATs or HBA) or exact archive file.
        #[arg(long)]
        custom: PathBuf,
        /// Output path for the emitted .zip pack.
        #[arg(long)]
        out_pack: PathBuf,
        /// Optional manifest.json path to create or squash to this single pack.
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Pack URL recorded in manifest.json (requires --manifest; defaults to relative path).
        #[arg(long, requires = "manifest")]
        pack_url: Option<String>,
    },
    /// Append a new delta pack on top of every pack currently listed in --manifest.
    Append {
        /// Base installation directory (retail DATs or HBA) or exact archive file.
        #[arg(long)]
        base: PathBuf,
        /// Custom server installation directory (retail DATs or HBA) or exact archive file.
        #[arg(long)]
        custom: PathBuf,
        /// Output path for the emitted .zip pack.
        #[arg(long)]
        out_pack: PathBuf,
        /// Existing manifest.json to read the current stack from and update.
        #[arg(long)]
        manifest: PathBuf,
        /// Pack URL recorded in manifest.json (defaults to --out-pack relative to --manifest).
        #[arg(long)]
        pack_url: Option<String>,
        /// Local directory containing existing .zip packs (matched by sha256 when manifest uses remote URLs).
        #[arg(long)]
        packs_dir: Option<PathBuf>,
    },
    /// Keep every pack before the last entry in --manifest and replace the top rollup pack.
    Rollup {
        /// Base installation directory (retail DATs or HBA) or exact archive file.
        #[arg(long)]
        base: PathBuf,
        /// Custom server installation directory (retail DATs or HBA) or exact archive file.
        #[arg(long)]
        custom: PathBuf,
        /// Output path for the emitted .zip pack.
        #[arg(long)]
        out_pack: PathBuf,
        /// Existing manifest.json (with at least 2 packs) whose last pack will be replaced.
        #[arg(long)]
        manifest: PathBuf,
        /// Pack URL recorded in manifest.json (defaults to --out-pack relative to --manifest).
        #[arg(long)]
        pack_url: Option<String>,
        /// Local directory containing existing .zip packs (matched by sha256 when manifest uses remote URLs).
        #[arg(long)]
        packs_dir: Option<PathBuf>,
    },
    /// Verify a local manifest.json and every referenced .zip pack.
    Verify {
        /// Path to manifest.json.
        #[arg(long)]
        manifest: PathBuf,
        /// Local directory containing .zip packs (matched by sha256 when manifest uses remote URLs).
        #[arg(long)]
        packs_dir: Option<PathBuf>,
    },
}

fn print_diff_report(
    out_pack: &std::path::Path,
    manifest: Option<&std::path::Path>,
    report: &holtburger_tools::overlay_pack::DiffPackReport,
) {
    println!(
        "Wrote {} ({} entries, {} bytes, sha256={})",
        out_pack.display(),
        report.entry_count,
        report.bytes,
        report.sha256
    );
    if let (Some(manifest), Some(url)) = (manifest, &report.pack_url) {
        println!("Updated {} with pack {:?}", manifest.display(), url);
    }
}

fn main() -> Result<()> {
    env_logger::init();
    match Cli::parse().command {
        Command::Build {
            base,
            custom,
            out_pack,
            manifest,
            pack_url,
        } => {
            let target = match manifest.clone() {
                Some(manifest) => ManifestTarget::Build { manifest, pack_url },
                None => ManifestTarget::None,
            };
            let report = diff_to_pack(&DiffPackOptions {
                base,
                custom,
                out_pack: out_pack.clone(),
                manifest: target,
            })?;
            print_diff_report(&out_pack, manifest.as_deref(), &report);
        }
        Command::Append {
            base,
            custom,
            out_pack,
            manifest,
            pack_url,
            packs_dir,
        } => {
            let report = diff_to_pack(&DiffPackOptions {
                base,
                custom,
                out_pack: out_pack.clone(),
                manifest: ManifestTarget::Append {
                    manifest: manifest.clone(),
                    pack_url,
                    packs_dir,
                },
            })?;
            print_diff_report(&out_pack, Some(&manifest), &report);
        }
        Command::Rollup {
            base,
            custom,
            out_pack,
            manifest,
            pack_url,
            packs_dir,
        } => {
            let report = diff_to_pack(&DiffPackOptions {
                base,
                custom,
                out_pack: out_pack.clone(),
                manifest: ManifestTarget::Rollup {
                    manifest: manifest.clone(),
                    pack_url,
                    packs_dir,
                },
            })?;
            print_diff_report(&out_pack, Some(&manifest), &report);
        }
        Command::Verify {
            manifest,
            packs_dir,
        } => {
            let report = verify_manifest(&manifest, packs_dir.as_deref())?;
            println!(
                "Verified {}: {} pack(s), {} total entries, {} compressed bytes",
                manifest.display(),
                report.pack_count,
                report.total_entries,
                report.total_compressed_bytes
            );
        }
    }
    Ok(())
}
