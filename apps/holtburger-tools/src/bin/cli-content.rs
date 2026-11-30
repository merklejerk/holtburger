//! Generate, install, or inspect the prepared CLI navigation/bootstrap pair locally.

use anyhow::Result;
use clap::{Parser, Subcommand};
use holtburger_tools::cli_content::{self, ContentSelection};
use std::path::PathBuf;

/// Default development content directory used by `npm run dev:cli`.
const DEFAULT_INSTALL_OUTPUT: &str = "local/content";

#[derive(Parser)]
#[command(
    about = "Generate, install, or inspect CLI navigation/bootstrap content without a server or frontend"
)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Generate content/ and cli-content.zip in a new output directory for release staging.
    Generate {
        /// Full source HBA file, HBA directory, or retail DAT directory.
        #[arg(long)]
        source: PathBuf,
        /// New output directory; existing outputs are never overwritten.
        #[arg(long)]
        output: PathBuf,
    },
    /// Generate and install bootstrap.hba and/or navigation.hnav into a content directory.
    Install {
        /// Full source HBA file, HBA directory, or retail DAT directory.
        #[arg(long)]
        source: PathBuf,
        /// Target content directory; created if absent, preserving sibling files.
        #[arg(long, default_value = DEFAULT_INSTALL_OUTPUT)]
        output: PathBuf,
        /// Rebuild only one archive instead of both.
        #[arg(long, value_enum)]
        only: Option<ContentSelection>,
    },
    /// Inspect the content/ archives and print navigation block counts.
    Info {
        /// Generated CLI content directory to inspect as an exact artifact.
        #[arg(long)]
        source: PathBuf,
    },
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    match Args::parse().command {
        Command::Generate { source, output } => cli_content::generate(&source, &output)?,
        Command::Install {
            source,
            output,
            only,
        } => cli_content::install(&source, &output, only.unwrap_or_default())?,
        Command::Info { source } => cli_content::inspect(&source)?,
    };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_defaults_to_local_content_and_all_parts() {
        let args = Args::try_parse_from(["cli-content", "install", "--source", "dats"]).unwrap();
        match args.command {
            Command::Install {
                source,
                output,
                only,
            } => {
                assert_eq!(source, PathBuf::from("dats"));
                assert_eq!(output, PathBuf::from(DEFAULT_INSTALL_OUTPUT));
                assert_eq!(only.unwrap_or_default(), ContentSelection::All);
            }
            _ => panic!("expected install subcommand"),
        }
    }

    #[test]
    fn install_parses_partial_selection_and_rejects_all_flag() {
        for (flag, expected) in [
            ("bootstrap", ContentSelection::Bootstrap),
            ("navigation", ContentSelection::Navigation),
        ] {
            let args = Args::try_parse_from([
                "cli-content",
                "install",
                "--source",
                "assets.hba",
                "--output",
                "custom-content",
                "--only",
                flag,
            ])
            .unwrap();
            match args.command {
                Command::Install {
                    source,
                    output,
                    only,
                } => {
                    assert_eq!(source, PathBuf::from("assets.hba"));
                    assert_eq!(output, PathBuf::from("custom-content"));
                    assert_eq!(only.unwrap_or_default(), expected);
                }
                _ => panic!("expected install subcommand"),
            }
        }
        assert!(
            Args::try_parse_from([
                "cli-content",
                "install",
                "--source",
                "assets.hba",
                "--only",
                "all",
            ])
            .is_err()
        );
    }
}
