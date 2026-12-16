//! One-shot `overlay` CLI subcommand for converting AC Asset Overlay v1 `.zip` packs to `.hba`.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use holtburger_content::{OverlayConversionLimits, convert_zip_pack_to_hba};

/// Parsed arguments for `holtburger-3d-host overlay convert-pack`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertPackArgs {
    /// Input `.zip` pack path.
    pub input_zip: PathBuf,
    /// Destination `.hba` path (published atomically).
    pub output_hba: PathBuf,
    /// Resource caps enforced while decompressing entries.
    pub limits: OverlayConversionLimits,
}

/// Parses arguments following `holtburger-3d-host overlay`.
pub fn parse_overlay_cli_args(args: &[String]) -> Result<ConvertPackArgs> {
    let Some(subcommand) = args.first().map(String::as_str) else {
        bail!("expected overlay subcommand (convert-pack)");
    };
    if subcommand != "convert-pack" {
        bail!("unsupported overlay subcommand {subcommand:?}; expected convert-pack");
    }

    let mut positionals: Vec<PathBuf> = Vec::new();
    let mut limits = OverlayConversionLimits::default();
    let mut index = 1usize;
    while index < args.len() {
        let arg = &args[index];
        let (flag, inline) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (arg.as_str(), None),
        };
        match flag {
            "--max-uncompressed-bytes" => {
                let raw = take_flag_value(flag, inline, args, &mut index)?;
                limits.max_uncompressed_bytes = raw
                    .parse::<u64>()
                    .with_context(|| format!("invalid --max-uncompressed-bytes value {raw:?}"))?;
            }
            "--max-entry-uncompressed-bytes" => {
                let raw = take_flag_value(flag, inline, args, &mut index)?;
                limits.max_entry_uncompressed_bytes = raw.parse::<u64>().with_context(|| {
                    format!("invalid --max-entry-uncompressed-bytes value {raw:?}")
                })?;
            }
            "--max-entries" => {
                let raw = take_flag_value(flag, inline, args, &mut index)?;
                limits.max_entries = raw
                    .parse::<usize>()
                    .with_context(|| format!("invalid --max-entries value {raw:?}"))?;
            }
            _ if arg.starts_with("--") => {
                bail!("unsupported convert-pack argument {arg:?}");
            }
            _ => {
                positionals.push(PathBuf::from(arg));
            }
        }
        index += 1;
    }

    if positionals.len() != 2 {
        bail!(
            "convert-pack requires <input.zip> <output.hba>, got {} positional argument(s)",
            positionals.len()
        );
    }

    Ok(ConvertPackArgs {
        input_zip: positionals.remove(0),
        output_hba: positionals.remove(0),
        limits,
    })
}

/// Runs `holtburger-3d-host overlay ...` and returns compact JSON output for stdout.
pub fn run_overlay_cli(args: &[String]) -> Result<String> {
    let parsed = parse_overlay_cli_args(args)?;
    let report = convert_zip_pack_to_hba(&parsed.input_zip, &parsed.output_hba, parsed.limits)?;
    Ok(format!("{}\n", serde_json::to_string(&report)?))
}

fn take_flag_value<'a>(
    flag: &str,
    inline: Option<&'a str>,
    args: &'a [String],
    index: &mut usize,
) -> Result<&'a str> {
    if let Some(value) = inline {
        if value.is_empty() {
            bail!("{flag} requires a value");
        }
        return Ok(value);
    }
    *index += 1;
    args.get(*index)
        .map(String::as_str)
        .filter(|value| !value.is_empty() && !value.starts_with("--"))
        .ok_or_else(|| anyhow::anyhow!("{flag} requires a value"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use holtburger_content::{
        MAX_ENTRIES_PER_PACK, MAX_ENTRY_UNCOMPRESSED_BYTES, MAX_PACK_UNCOMPRESSED_BYTES,
    };

    #[test]
    fn parses_convert_pack_arguments_and_custom_limits() {
        let args: Vec<String> = [
            "convert-pack",
            "/tmp/in.zip",
            "/tmp/out.hba",
            "--max-uncompressed-bytes",
            "1024",
            "--max-entry-uncompressed-bytes=256",
            "--max-entries",
            "10",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let parsed = parse_overlay_cli_args(&args).unwrap();
        assert_eq!(parsed.input_zip, PathBuf::from("/tmp/in.zip"));
        assert_eq!(parsed.output_hba, PathBuf::from("/tmp/out.hba"));
        assert_eq!(parsed.limits.max_uncompressed_bytes, 1024);
        assert_eq!(parsed.limits.max_entry_uncompressed_bytes, 256);
        assert_eq!(parsed.limits.max_entries, 10);

        let defaults: Vec<String> = ["convert-pack", "/tmp/a.zip", "/tmp/b.hba"]
            .into_iter()
            .map(String::from)
            .collect();
        let parsed_defaults = parse_overlay_cli_args(&defaults).unwrap();
        assert_eq!(
            parsed_defaults.limits.max_uncompressed_bytes,
            MAX_PACK_UNCOMPRESSED_BYTES
        );
        assert_eq!(
            parsed_defaults.limits.max_entry_uncompressed_bytes,
            MAX_ENTRY_UNCOMPRESSED_BYTES
        );
        assert_eq!(parsed_defaults.limits.max_entries, MAX_ENTRIES_PER_PACK);
    }

    #[test]
    fn rejects_invalid_convert_pack_arguments() {
        for bad in [
            vec![],
            vec!["unknown".to_owned()],
            vec!["convert-pack".to_owned(), "/tmp/only-one.zip".to_owned()],
            vec![
                "convert-pack".to_owned(),
                "/tmp/a.zip".to_owned(),
                "/tmp/b.hba".to_owned(),
                "--max-entries=abc".to_owned(),
            ],
            vec![
                "convert-pack".to_owned(),
                "/tmp/a.zip".to_owned(),
                "/tmp/b.hba".to_owned(),
                "--unknown-flag".to_owned(),
            ],
        ] {
            assert!(
                parse_overlay_cli_args(&bad).is_err(),
                "expected {bad:?} to fail"
            );
        }
    }
}
