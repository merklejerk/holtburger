use std::env::VarError;
use std::fs::File;
use std::io::{Read, Write};
use std::path::PathBuf;

use anyhow::{Context, Result, bail, ensure};
use clap::Parser;
use holtburger_tools::creature_weaknesses::{
    DEFAULT_CREATURE_WEAKNESSES_FILE, load_creatures_from_mysql, load_creatures_from_sql_path,
    project_creatures, serialize_artifact_json, write_atomic, write_pinned_zip_atomic,
};
use indicatif::{ProgressBar, ProgressStyle};

/// Conventional variable holding the ACE World connection URL when none is passed directly.
const DEFAULT_DATABASE_URL_ENV: &str = "ACE_WORLD_SQL_URL";

/// Generates the `creature-weaknesses.json` lookup artifact (and optional pinned ZIP)
/// from an ACE World MySQL database or SQL dump.
#[derive(Parser, Debug)]
#[command(author, version, about)]
struct Args {
    /// Destination JSON file path. Use '-' for stdout.
    #[arg(short, long, default_value = DEFAULT_CREATURE_WEAKNESSES_FILE)]
    output: String,

    /// Optional deterministic ZIP output path containing `creature-weaknesses.json` at its root.
    #[arg(long)]
    zip: Option<PathBuf>,

    /// Format JSON with indentation instead of compact minified JSON.
    #[arg(long)]
    pretty: bool,

    /// ACE World MySQL/MariaDB connection URL. Overrides `--database-url-env` and `--input`.
    #[arg(long)]
    database_url: Option<String>,

    /// Environment variable holding the ACE World MySQL URL when `--database-url` and `--input` are absent.
    #[arg(long, default_value = DEFAULT_DATABASE_URL_ENV)]
    database_url_env: String,

    /// Local ACE World `.sql` dump or `.zip` archive to parse instead of querying MySQL.
    #[arg(short, long)]
    input: Option<PathBuf>,

    /// Download the latest ACE-World-16PY-Patches SQL release ZIP when no local source is provided.
    #[arg(long)]
    download: bool,

    /// Keep the downloaded SQL ZIP archive when `--download` is used.
    #[arg(short, long)]
    keep: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum SourceSelection {
    DatabaseUrl(String),
    SqlPath(PathBuf),
    Download,
}

impl Args {
    fn resolve_source(
        &self,
        read_environment: impl FnOnce(&str) -> Result<String, VarError>,
    ) -> Result<SourceSelection> {
        if let Some(url) = &self.database_url {
            ensure!(
                !url.trim().is_empty(),
                "the ACE World database URL from --database-url is empty"
            );
            return Ok(SourceSelection::DatabaseUrl(url.clone()));
        }
        if let Some(input) = &self.input {
            return Ok(SourceSelection::SqlPath(input.clone()));
        }
        if self.download {
            return Ok(SourceSelection::Download);
        }
        match read_environment(&self.database_url_env) {
            Ok(url) => {
                ensure!(
                    !url.trim().is_empty(),
                    "the ACE World database URL from environment variable {} is empty",
                    self.database_url_env
                );
                Ok(SourceSelection::DatabaseUrl(url))
            }
            Err(_) => bail!(
                "no ACE World source selected: pass --database-url, set {}, pass --input <sql|zip>, or pass --download",
                self.database_url_env
            ),
        }
    }
}

fn main() -> Result<()> {
    env_logger::init();
    let args = Args::parse();

    let raw_creatures = match args.resolve_source(|name| std::env::var(name))? {
        SourceSelection::DatabaseUrl(url) => {
            eprintln!("Querying ACE World MySQL database...");
            load_creatures_from_mysql(&url)?
        }
        SourceSelection::SqlPath(path) => {
            eprintln!("Parsing ACE World SQL source: {}", path.display());
            load_creatures_from_sql_path(&path)?
        }
        SourceSelection::Download => {
            let zip_path = download_latest_db()?;
            eprintln!(
                "Parsing downloaded ACE World SQL archive: {}",
                zip_path.display()
            );
            let creatures = load_creatures_from_sql_path(&zip_path)?;
            if !args.keep {
                std::fs::remove_file(&zip_path).ok();
            }
            creatures
        }
    };

    let (artifact, stats) = project_creatures(&raw_creatures);
    let json_bytes = serialize_artifact_json(&artifact, args.pretty)?;

    eprintln!(
        "Projected {} combat creatures (from {} creature weenies): {} types, {} profiles, {} phys overrides, {} nether entries, {} flagged ({} bytes)",
        stats.combat_creatures,
        stats.total_creatures,
        stats.creature_types,
        stats.unique_profiles,
        stats.phys_overrides,
        stats.nether_entries,
        stats.flagged_entries,
        json_bytes.len(),
    );

    if args.output == "-" {
        let mut stdout = std::io::stdout().lock();
        stdout.write_all(&json_bytes)?;
        stdout.flush()?;
    } else {
        let out_path = PathBuf::from(&args.output);
        write_atomic(&out_path, &json_bytes)?;
        eprintln!("Wrote {}", out_path.display());
    }

    if let Some(zip_path) = &args.zip {
        write_pinned_zip_atomic(zip_path, &json_bytes)?;
        eprintln!("Wrote pinned ZIP {}", zip_path.display());
    }

    Ok(())
}

fn download_latest_db() -> Result<PathBuf> {
    eprintln!("Looking up latest release from ACEmulator/ACE-World-16PY-Patches...");
    let client = reqwest::blocking::Client::builder()
        .user_agent("holtburger-tools")
        .build()?;

    let release_info: serde_json::Value = client
        .get("https://api.github.com/repos/ACEmulator/ACE-World-16PY-Patches/releases/latest")
        .send()?
        .json()?;

    let asset = &release_info["assets"][0];
    let download_url = asset["browser_download_url"]
        .as_str()
        .context("No download URL found in latest ACE-World release")?;
    let file_name = asset["name"]
        .as_str()
        .context("No asset name found in latest ACE-World release")?;

    eprintln!("Downloading {file_name}...");
    let mut response = client.get(download_url).send()?;
    let total_size = response
        .content_length()
        .context("Failed to get download content length")?;

    let pb = ProgressBar::new(total_size);
    pb.set_style(
        ProgressStyle::default_bar()
            .template(
                "{spinner:.green} [{elapsed_precise}] [{wide_bar:.cyan/blue}] {bytes}/{total_bytes} ({eta})",
            )?
            .progress_chars("#>-"),
    );

    let dest_path = std::env::current_dir()?.join(file_name);
    let mut dest_file = File::create(&dest_path)?;

    let mut buffer = [0; 8192];
    loop {
        let n = response.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        dest_file.write_all(&buffer[..n])?;
        pb.inc(n as u64);
    }
    pb.finish_with_message("Download complete");

    Ok(dest_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(extra: &[&str]) -> Args {
        let mut argv = vec!["weenie-resists"];
        argv.extend_from_slice(extra);
        Args::try_parse_from(argv).unwrap()
    }

    #[test]
    fn source_precedence_prefers_direct_database_url_then_input_then_download_then_env() {
        let args = parse(&["--database-url", "mysql://a/b", "--input", "dump.sql"]);
        assert_eq!(
            args.resolve_source(|_| Ok("mysql://env/db".to_owned()))
                .unwrap(),
            SourceSelection::DatabaseUrl("mysql://a/b".to_owned())
        );

        let args = parse(&["--input", "dump.sql"]);
        assert_eq!(
            args.resolve_source(|_| Ok("mysql://env/db".to_owned()))
                .unwrap(),
            SourceSelection::SqlPath(PathBuf::from("dump.sql"))
        );

        let args = parse(&["--download"]);
        assert_eq!(
            args.resolve_source(|_| Err(VarError::NotPresent)).unwrap(),
            SourceSelection::Download
        );

        let args = parse(&[]);
        assert_eq!(
            args.resolve_source(|_| Ok("mysql://env/db".to_owned()))
                .unwrap(),
            SourceSelection::DatabaseUrl("mysql://env/db".to_owned())
        );
    }

    #[test]
    fn missing_or_blank_source_fails_loudly() {
        assert!(
            parse(&[])
                .resolve_source(|_| Err(VarError::NotPresent))
                .is_err()
        );
        assert!(
            parse(&["--database-url", "   "])
                .resolve_source(|_| Err(VarError::NotPresent))
                .is_err()
        );
    }
}
