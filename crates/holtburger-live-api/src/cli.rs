//! Shared CLI discovery and offline guide commands for `holtburger-cli` and `holtburger-3d`.
//!
//! Reads PID-scoped discovery records written by active Live API servers, probes each loopback
//! endpoint's `GET /v1/info` with a short timeout to verify cross-platform liveness and enrich
//! live session metadata, and renders concise text or structured JSON for AI agents and scripts.

use std::fmt::Write as _;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use futures::future::join_all;
use holtburger_common::Guid;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::server::discovery::{DiscoveryRecord, default_instances_dir};
use crate::server::{
    AGENT_GUIDE_BODY, build_openapi, list_openapi_schema_names, lookup_openapi_schema,
    openapi_schema_hash,
};
use crate::types::{ApiInfo, LIVE_API_VERSION, LifecyclePhase};

/// Schema version for `api instances --json` and `api guide --json` payloads.
pub const API_CLI_SCHEMA_VERSION: u32 = 1;

/// Overall per-instance loopback probe timeout (`connect` + `GET /v1/info` response).
pub const INSTANCE_PROBE_TIMEOUT: Duration = Duration::from_millis(250);

/// Maximum response bytes accepted when probing a candidate localhost `/v1/info` endpoint.
const MAX_PROBE_RESPONSE_BYTES: usize = 256 * 1024;

/// Executable `api` CLI discovery command shared across client entrypoints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiCliCommand {
    /// List live local client instances with active Live API servers.
    Instances { json: bool },
    /// Print the offline Live API agent guide and entrypoint summary.
    Guide { json: bool },
    /// List OpenAPI component schema names or print one schema by name without a running client.
    Schema { name: Option<String>, json: bool },
}

/// Result of parsing raw arguments following the leading `api` token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedApiCli {
    /// Print CLI usage help for the `api` subcommand.
    Help,
    /// Execute a concrete `api` subcommand.
    Run(ApiCliCommand),
}

/// Verified live instance returned by `api instances`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredInstance {
    pub pid: u32,
    pub client: String,
    pub api_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_hash: Option<String>,
    pub base_url: String,
    pub guide_url: String,
    pub ws_url: String,
    pub open_api_url: String,
    pub world: Option<String>,
    pub account: String,
    pub character: Option<String>,
    pub character_guid: Option<Guid>,
    pub lifecycle: LifecyclePhase,
    pub automation_paused: bool,
    pub capabilities: Vec<String>,
    pub latest_event_seq: u64,
    pub started_at_ms: u64,
}

/// Machine-readable JSON output for `api instances --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstancesDiscoveryOutput {
    pub schema_version: u32,
    pub api_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_hash: Option<String>,
    pub discovery_dir: String,
    pub instances: Vec<DiscoveredInstance>,
}

/// Relative Live API endpoints exposed on every running client instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiGuideEntrypoints {
    pub guide: String,
    pub info: String,
    pub open_api: String,
    pub ws: String,
}

/// Machine-readable JSON output for `api guide --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiGuideOutput {
    pub schema_version: u32,
    pub api_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_hash: Option<String>,
    pub discovery_dir: String,
    pub entrypoints: ApiGuideEntrypoints,
    pub guide_markdown: String,
}

/// Parses arguments following the leading `api` token into a [`ParsedApiCli`].
///
/// Bare `api` (and `api --json`) defaults to `instances`.
pub fn parse_api_cli_args<I, S>(args: I) -> Result<ParsedApiCli>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Subcommand {
        Instances,
        Guide,
        Schema,
    }

    let mut subcommand: Option<Subcommand> = None;
    let mut schema_name: Option<String> = None;
    let mut json = false;

    for raw in args {
        let arg = raw.as_ref();
        match arg {
            "-h" | "--help" | "help" => return Ok(ParsedApiCli::Help),
            "--json" => {
                if json {
                    bail!("--json was specified more than once");
                }
                json = true;
            }
            "instances" if subcommand.is_none() => {
                subcommand = Some(Subcommand::Instances);
            }
            "guide" if subcommand.is_none() => {
                subcommand = Some(Subcommand::Guide);
            }
            "schema" if subcommand.is_none() => {
                subcommand = Some(Subcommand::Schema);
            }
            other if other.starts_with("--json=") => {
                bail!("--json does not accept a value");
            }
            other if other.starts_with('-') => {
                bail!("unknown api option {other:?} (expected --json or --help)");
            }
            other if subcommand == Some(Subcommand::Schema) && schema_name.is_none() => {
                schema_name = Some(other.to_string());
            }
            other if subcommand.is_some() => {
                bail!("unexpected extra api argument {other:?}");
            }
            other => {
                bail!(
                    "unknown api subcommand {other:?} (expected 'instances', 'guide', or 'schema')"
                );
            }
        }
    }

    let command = match subcommand.unwrap_or(Subcommand::Instances) {
        Subcommand::Instances => ApiCliCommand::Instances { json },
        Subcommand::Guide => ApiCliCommand::Guide { json },
        Subcommand::Schema => ApiCliCommand::Schema {
            name: schema_name,
            json,
        },
    };
    Ok(ParsedApiCli::Run(command))
}

/// Usage help text for `api [instances|guide|schema [Name]] [--json]`.
pub fn format_api_cli_help(program: &str) -> String {
    format!(
        "Discover running Holtburger Live API instances and inspect the agent guide or schemas.\n\n\
         Usage:\n  {program} api [instances|guide|schema [Name]] [--json]\n\n\
         Subcommands:\n  instances       List live local Live API instances (default when omitted)\n  guide           Print the offline Live API agent guide\n  schema [Name]   List OpenAPI schema names or print one schema JSON definition\n\n\
         Options:\n  --json      Emit machine-readable JSON\n  -h, --help  Show this help message\n"
    )
}

/// Executes an [`ApiCliCommand`] against the platform's default instances directory and returns
/// the rendered stdout string (including trailing newline).
pub async fn render_default_api_cli_command(command: ApiCliCommand) -> Result<String> {
    let dir = default_instances_dir()?;
    render_api_cli_command(command, &dir).await
}

/// Executes an [`ApiCliCommand`] against an explicit discovery directory and returns the rendered
/// stdout string (including trailing newline).
pub async fn render_api_cli_command(
    command: ApiCliCommand,
    discovery_dir: &Path,
) -> Result<String> {
    match command {
        ApiCliCommand::Instances { json } => {
            let output = discover_live_instances_in(discovery_dir).await?;
            if json {
                let mut rendered = serde_json::to_string_pretty(&output)
                    .context("failed to serialize discovered Live API instances")?;
                rendered.push('\n');
                Ok(rendered)
            } else {
                Ok(format_instances_text(&output))
            }
        }
        ApiCliCommand::Guide { json } => {
            let output = build_offline_guide_output(discovery_dir);
            if json {
                let mut rendered = serde_json::to_string_pretty(&output)
                    .context("failed to serialize Live API agent guide")?;
                rendered.push('\n');
                Ok(rendered)
            } else {
                Ok(output.guide_markdown)
            }
        }
        ApiCliCommand::Schema { name, json } => {
            let api = build_openapi();
            match name {
                None => {
                    let names = list_openapi_schema_names(&api);
                    if json {
                        let mut rendered = serde_json::to_string_pretty(&names)
                            .context("failed to serialize OpenAPI schema names")?;
                        rendered.push('\n');
                        Ok(rendered)
                    } else {
                        let mut out = names.join("\n");
                        out.push('\n');
                        Ok(out)
                    }
                }
                Some(query) => {
                    let (_, schema) = lookup_openapi_schema(&api, &query).ok_or_else(|| {
                        anyhow::anyhow!(
                            "unknown OpenAPI schema {query:?}; run `api schema` to list available schemas"
                        )
                    })?;
                    let mut rendered = serde_json::to_string_pretty(&schema)
                        .context("failed to serialize OpenAPI schema")?;
                    rendered.push('\n');
                    Ok(rendered)
                }
            }
        }
    }
}

/// Builds the static offline agent guide payload without requiring a running client instance.
pub fn build_offline_guide_output(discovery_dir: &Path) -> ApiGuideOutput {
    let schema_hash = openapi_schema_hash();
    let guide_markdown = format!(
        "# Holtburger Live API — Agent Guide\n\n\
         - **API Version**: `{LIVE_API_VERSION}` | **Schema Hash**: `{schema_hash}`\n\
         - **Discovery**: Run `api instances --json` to locate live client endpoints (`baseUrl`, `wsUrl`, `openApiUrl`).\n\
         - **Live Entrypoints**: `GET /` (live guide + capabilities), `GET /v1/info` (live status), `GET /v1/openapi.json` (OpenAPI 3.1 contract), `WS /v1/ws` (multiplexed commands + events)\n\n\
         {AGENT_GUIDE_BODY}"
    );
    let guide_markdown = if guide_markdown.ends_with('\n') {
        guide_markdown
    } else {
        format!("{guide_markdown}\n")
    };

    ApiGuideOutput {
        schema_version: API_CLI_SCHEMA_VERSION,
        api_version: LIVE_API_VERSION.to_string(),
        schema_hash: Some(schema_hash.to_string()),
        discovery_dir: discovery_dir.display().to_string(),
        entrypoints: ApiGuideEntrypoints {
            guide: "/".to_string(),
            info: "/v1/info".to_string(),
            open_api: "/v1/openapi.json".to_string(),
            ws: "/v1/ws".to_string(),
        },
        guide_markdown,
    }
}

/// Reads discovery records from `discovery_dir` and concurrently probes each loopback `GET /v1/info`
/// endpoint to return only verified live instances enriched with fresh runtime metadata.
pub async fn discover_live_instances_in(discovery_dir: &Path) -> Result<InstancesDiscoveryOutput> {
    let records = read_discovery_records(discovery_dir)?;
    let probed = join_all(records.into_iter().map(|record| async move {
        let addr = parse_loopback_base_url(&record.base_url)?;
        let info = probe_instance_info(addr, INSTANCE_PROBE_TIMEOUT).await?;
        Some(merge_discovered_instance(record, info))
    }))
    .await;

    let mut instances: Vec<DiscoveredInstance> = probed.into_iter().flatten().collect();
    instances.sort_by_key(|instance| (instance.started_at_ms, instance.pid));

    Ok(InstancesDiscoveryOutput {
        schema_version: API_CLI_SCHEMA_VERSION,
        api_version: LIVE_API_VERSION.to_string(),
        schema_hash: Some(openapi_schema_hash().to_string()),
        discovery_dir: discovery_dir.display().to_string(),
        instances,
    })
}

fn read_discovery_records(discovery_dir: &Path) -> Result<Vec<DiscoveryRecord>> {
    let entries = match std::fs::read_dir(discovery_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(error).with_context(|| {
                format!(
                    "failed to read Live API discovery directory {}",
                    discovery_dir.display()
                )
            });
        }
    };

    let mut records = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        match serde_json::from_slice::<DiscoveryRecord>(&bytes) {
            Ok(record) => records.push(record),
            Err(error) => {
                log::warn!(
                    "ignoring unreadable Live API discovery file {}: {error}",
                    path.display()
                );
            }
        }
    }
    Ok(records)
}

fn merge_discovered_instance(record: DiscoveryRecord, info: ApiInfo) -> DiscoveredInstance {
    let base_url = record.base_url.trim_end_matches('/').to_string();
    let guide_url = format!("{base_url}/");
    DiscoveredInstance {
        pid: record.pid,
        client: info.client,
        api_version: info.api_version,
        schema_hash: info.schema_hash.or(record.schema_hash),
        base_url,
        guide_url,
        ws_url: record.ws_url,
        open_api_url: record.open_api_url,
        world: info.world_name.or(record.world),
        account: if info.account_name.is_empty() {
            record.account
        } else {
            info.account_name
        },
        character: info.character_name.or(record.character),
        character_guid: info.character_guid,
        lifecycle: info.lifecycle,
        automation_paused: info.automation_paused,
        capabilities: info.capabilities,
        latest_event_seq: info.latest_event_seq,
        started_at_ms: record.started_at_ms,
    }
}

fn format_instances_text(output: &InstancesDiscoveryOutput) -> String {
    if output.instances.is_empty() {
        return format!(
            "No live Holtburger Live API instances found (checked {}).\n\
             Start a client with --api (or run /api on in-game) to enable the localhost API.\n",
            output.discovery_dir
        );
    }

    let mut text = String::new();
    let _ = writeln!(
        text,
        "Live Holtburger API instances ({}):",
        output.instances.len()
    );
    for instance in &output.instances {
        let actor = instance
            .character
            .as_deref()
            .filter(|name| !name.is_empty())
            .or_else(|| (!instance.account.is_empty()).then_some(instance.account.as_str()))
            .unwrap_or("<unnamed>");
        let location = match instance.world.as_deref().filter(|world| !world.is_empty()) {
            Some(world) => format!("{actor} @ {world}"),
            None => actor.to_string(),
        };
        let status = if instance.automation_paused {
            format!("{}, paused", instance.lifecycle)
        } else {
            instance.lifecycle.as_str().to_string()
        };
        let version_tag = match instance.schema_hash.as_deref() {
            Some(hash) => format!("api v{} ({hash})", instance.api_version),
            None => format!("api v{}", instance.api_version),
        };
        let _ = writeln!(
            text,
            "- {} | {} [{}] | {} ({}, pid {})",
            instance.client, location, status, instance.base_url, version_tag, instance.pid
        );
        let _ = writeln!(
            text,
            "  guide: {} | ws: {} | openapi: {}",
            instance.guide_url, instance.ws_url, instance.open_api_url
        );
        if !instance.capabilities.is_empty() {
            let _ = writeln!(text, "  capabilities: {}", instance.capabilities.join(", "));
        }
    }
    text
}

/// Parses a discovery record's `http://<loopback>:<port>` base URL into a loopback [`SocketAddr`].
fn parse_loopback_base_url(base_url: &str) -> Option<SocketAddr> {
    let authority = base_url.strip_prefix("http://")?.trim_end_matches('/');
    if authority.contains('/') {
        return None;
    }
    let addr: SocketAddr = authority.parse().ok()?;
    addr.ip().is_loopback().then_some(addr)
}

/// Performs a bounded plaintext HTTP/1.1 `GET /v1/info` probe strictly against a loopback socket.
async fn probe_instance_info(addr: SocketAddr, timeout: Duration) -> Option<ApiInfo> {
    if !addr.ip().is_loopback() {
        return None;
    }
    tokio::time::timeout(timeout, async move {
        let mut stream = TcpStream::connect(addr).await.ok()?;
        let host_header = match addr.ip() {
            IpAddr::V4(ip) => format!("{ip}:{}", addr.port()),
            IpAddr::V6(ip) => format!("[{ip}]:{}", addr.port()),
        };
        let request = format!(
            "GET /v1/info HTTP/1.1\r\n\
             Host: {host_header}\r\n\
             Accept: application/json\r\n\
             Connection: close\r\n\
             \r\n"
        );
        stream.write_all(request.as_bytes()).await.ok()?;

        let mut response = Vec::with_capacity(1024);
        stream
            .take((MAX_PROBE_RESPONSE_BYTES + 1) as u64)
            .read_to_end(&mut response)
            .await
            .ok()?;
        if response.len() > MAX_PROBE_RESPONSE_BYTES {
            return None;
        }
        let body = extract_http_ok_body(&response)?;
        serde_json::from_slice::<ApiInfo>(&body).ok()
    })
    .await
    .ok()
    .flatten()
}

/// Validates an HTTP/1.x `200` response and returns the decoded body bytes (handling chunked framing).
fn extract_http_ok_body(raw: &[u8]) -> Option<Vec<u8>> {
    let header_end = raw.windows(4).position(|window| window == b"\r\n\r\n")?;
    let headers_str = std::str::from_utf8(&raw[..header_end]).ok()?;
    let mut lines = headers_str.split("\r\n");
    let status_line = lines.next()?;
    let mut status_parts = status_line.split_whitespace();
    let version = status_parts.next()?;
    if !version.starts_with("HTTP/1.") {
        return None;
    }
    if status_parts.next()? != "200" {
        return None;
    }

    let is_chunked = lines.any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.trim().eq_ignore_ascii_case("transfer-encoding")
                && value
                    .split(',')
                    .any(|token| token.trim().eq_ignore_ascii_case("chunked"))
        })
    });

    let body = &raw[header_end + 4..];
    if is_chunked {
        decode_chunked_body(body)
    } else {
        Some(body.to_vec())
    }
}

fn decode_chunked_body(mut remaining: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let crlf = remaining.windows(2).position(|window| window == b"\r\n")?;
        let size_line = std::str::from_utf8(&remaining[..crlf]).ok()?;
        let size_hex = size_line.split(';').next()?.trim();
        let size = usize::from_str_radix(size_hex, 16).ok()?;
        remaining = &remaining[crlf + 2..];
        if size == 0 {
            return Some(out);
        }
        if remaining.len() < size + 2 || &remaining[size..size + 2] != b"\r\n" {
            return None;
        }
        out.extend_from_slice(&remaining[..size]);
        remaining = &remaining[size + 2..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::LifecyclePhaseView;
    use tokio::net::TcpListener;

    #[test]
    fn parses_api_cli_arguments_with_bare_default_and_strict_validation() {
        assert_eq!(
            parse_api_cli_args(Vec::<&str>::new()).unwrap(),
            ParsedApiCli::Run(ApiCliCommand::Instances { json: false })
        );
        assert_eq!(
            parse_api_cli_args(["--json"]).unwrap(),
            ParsedApiCli::Run(ApiCliCommand::Instances { json: true })
        );
        assert_eq!(
            parse_api_cli_args(["instances"]).unwrap(),
            ParsedApiCli::Run(ApiCliCommand::Instances { json: false })
        );
        assert_eq!(
            parse_api_cli_args(["instances", "--json"]).unwrap(),
            ParsedApiCli::Run(ApiCliCommand::Instances { json: true })
        );
        assert_eq!(
            parse_api_cli_args(["--json", "instances"]).unwrap(),
            ParsedApiCli::Run(ApiCliCommand::Instances { json: true })
        );
        assert_eq!(
            parse_api_cli_args(["guide"]).unwrap(),
            ParsedApiCli::Run(ApiCliCommand::Guide { json: false })
        );
        assert_eq!(
            parse_api_cli_args(["guide", "--json"]).unwrap(),
            ParsedApiCli::Run(ApiCliCommand::Guide { json: true })
        );
        assert_eq!(
            parse_api_cli_args(["schema"]).unwrap(),
            ParsedApiCli::Run(ApiCliCommand::Schema {
                name: None,
                json: false,
            })
        );
        assert_eq!(
            parse_api_cli_args(["schema", "ApiCommand"]).unwrap(),
            ParsedApiCli::Run(ApiCliCommand::Schema {
                name: Some("ApiCommand".into()),
                json: false,
            })
        );
        assert_eq!(
            parse_api_cli_args(["schema", "--json"]).unwrap(),
            ParsedApiCli::Run(ApiCliCommand::Schema {
                name: None,
                json: true,
            })
        );
        assert_eq!(parse_api_cli_args(["--help"]).unwrap(), ParsedApiCli::Help);
        assert_eq!(
            parse_api_cli_args(["guide", "-h"]).unwrap(),
            ParsedApiCli::Help
        );

        for invalid in [
            vec!["--json", "--json"],
            vec!["--json=true"],
            vec!["--unknown"],
            vec!["openapi"],
            vec!["instances", "guide"],
            vec!["instances", "extra"],
            vec!["schema", "ApiCommand", "extra"],
        ] {
            assert!(
                parse_api_cli_args(&invalid).is_err(),
                "expected error for {invalid:?}"
            );
        }
    }

    #[test]
    fn loopback_base_url_parser_accepts_loopback_and_rejects_remote_hosts() {
        assert_eq!(
            parse_loopback_base_url("http://127.0.0.1:41234"),
            Some("127.0.0.1:41234".parse().unwrap())
        );
        assert_eq!(
            parse_loopback_base_url("http://127.0.0.1:41234/"),
            Some("127.0.0.1:41234".parse().unwrap())
        );
        assert_eq!(
            parse_loopback_base_url("http://[::1]:41234"),
            Some("[::1]:41234".parse().unwrap())
        );
        assert_eq!(parse_loopback_base_url("http://192.168.1.10:41234"), None);
        assert_eq!(parse_loopback_base_url("https://127.0.0.1:41234"), None);
        assert_eq!(parse_loopback_base_url("http://127.0.0.1:41234/v1"), None);
    }

    #[test]
    fn extracts_plain_and_chunked_http_ok_bodies() {
        let plain = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"ok\":true}";
        assert_eq!(extract_http_ok_body(plain).unwrap(), b"{\"ok\":true}");

        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\n{\"ok\":\r\n5\r\ntrue}\r\n0\r\n\r\n";
        assert_eq!(extract_http_ok_body(chunked).unwrap(), b"{\"ok\":true}");

        let forbidden = b"HTTP/1.1 403 Forbidden\r\n\r\n{\"error\":\"no\"}";
        assert_eq!(extract_http_ok_body(forbidden), None);
    }

    #[tokio::test]
    async fn discovers_live_loopback_instance_and_filters_stale_or_corrupt_files() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let live_addr = listener.local_addr().unwrap();
        let live_info = ApiInfo {
            api_version: LIVE_API_VERSION.to_string(),
            schema_hash: Some(openapi_schema_hash().to_string()),
            client: "holtburger-3d".to_string(),
            capabilities: vec!["core.world".into(), "h3d.hud".into()],
            movement_policy: crate::types::MovementPolicyView::Physical,
            lifecycle: LifecyclePhase::InWorld,
            lifecycle_detail: LifecyclePhaseView::InWorld,
            world_generation: 2,
            world_name: Some("Coldeve".into()),
            account_name: "alice".into(),
            character_guid: Some(Guid(0x5000_0001)),
            character_name: Some("Ash".into()),
            automation_paused: true,
            entity_collision_enabled: true,
            latest_event_seq: 99,
        };
        let info_json = serde_json::to_string(&live_info).unwrap();

        let server_task = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut req_buf = [0u8; 512];
                let _ = socket.read(&mut req_buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    info_json.len(),
                    info_json
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });

        // Allocate and immediately drop a second listener so its port refuses connections.
        let dead_addr = {
            let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            dead_listener.local_addr().unwrap()
        };

        let temp = tempfile::tempdir().unwrap();
        let live_record = DiscoveryRecord {
            schema_version: 1,
            api_version: Some(LIVE_API_VERSION.into()),
            schema_hash: Some(openapi_schema_hash().to_string()),
            pid: 4242,
            client: "holtburger-3d".into(),
            base_url: format!("http://{live_addr}"),
            ws_url: format!("ws://{live_addr}/v1/ws"),
            open_api_url: format!("http://{live_addr}/v1/openapi.json"),
            world: None,
            account: String::new(),
            character: None,
            lifecycle: LifecyclePhase::Connecting,
            started_at_ms: 1_700_000_000_000,
        };
        let dead_record = DiscoveryRecord {
            schema_version: 1,
            api_version: None,
            schema_hash: None,
            pid: 9999,
            client: "holtburger-cli".into(),
            base_url: format!("http://{dead_addr}"),
            ws_url: format!("ws://{dead_addr}/v1/ws"),
            open_api_url: format!("http://{dead_addr}/v1/openapi.json"),
            world: Some("OldWorld".into()),
            account: "bob".into(),
            character: Some("Ghost".into()),
            lifecycle: LifecyclePhase::InWorld,
            started_at_ms: 1_600_000_000_000,
        };

        std::fs::write(
            temp.path().join("4242.json"),
            serde_json::to_vec(&live_record).unwrap(),
        )
        .unwrap();
        std::fs::write(
            temp.path().join("9999.json"),
            serde_json::to_vec(&dead_record).unwrap(),
        )
        .unwrap();
        std::fs::write(temp.path().join("broken.json"), b"{not valid json").unwrap();

        let json_rendered =
            render_api_cli_command(ApiCliCommand::Instances { json: true }, temp.path())
                .await
                .unwrap();
        let parsed: InstancesDiscoveryOutput = serde_json::from_str(&json_rendered).unwrap();
        assert_eq!(parsed.schema_version, API_CLI_SCHEMA_VERSION);
        assert_eq!(parsed.api_version, LIVE_API_VERSION);
        assert_eq!(parsed.instances.len(), 1);
        let found = &parsed.instances[0];
        assert_eq!(found.pid, 4242);
        assert_eq!(found.client, "holtburger-3d");
        assert_eq!(found.guide_url, format!("http://{live_addr}/"));
        assert_eq!(found.world.as_deref(), Some("Coldeve"));
        assert_eq!(found.account, "alice");
        assert_eq!(found.character.as_deref(), Some("Ash"));
        assert_eq!(found.character_guid, Some(Guid(0x5000_0001)));
        assert_eq!(found.lifecycle, LifecyclePhase::InWorld);
        assert!(found.automation_paused);
        assert_eq!(found.latest_event_seq, 99);
        assert_eq!(found.capabilities, vec!["core.world", "h3d.hud"]);

        let text_rendered =
            render_api_cli_command(ApiCliCommand::Instances { json: false }, temp.path())
                .await
                .unwrap();
        assert!(text_rendered.contains("Live Holtburger API instances (1):"));
        assert!(text_rendered.contains("holtburger-3d | Ash @ Coldeve [in-world, paused]"));
        assert!(text_rendered.contains(&format!("http://{live_addr}/")));

        server_task.await.unwrap();
    }

    #[tokio::test]
    async fn handles_missing_discovery_directory_and_offline_guide() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("does-not-exist");

        let empty_text = render_api_cli_command(ApiCliCommand::Instances { json: false }, &missing)
            .await
            .unwrap();
        assert!(empty_text.contains("No live Holtburger Live API instances found"));

        let empty_json = render_api_cli_command(ApiCliCommand::Instances { json: true }, &missing)
            .await
            .unwrap();
        let parsed: InstancesDiscoveryOutput = serde_json::from_str(&empty_json).unwrap();
        assert!(parsed.instances.is_empty());

        let guide_json = render_api_cli_command(ApiCliCommand::Guide { json: true }, &missing)
            .await
            .unwrap();
        let guide: ApiGuideOutput = serde_json::from_str(&guide_json).unwrap();
        assert_eq!(guide.schema_version, API_CLI_SCHEMA_VERSION);
        assert_eq!(guide.entrypoints.open_api, "/v1/openapi.json");
        assert!(
            guide
                .guide_markdown
                .contains("# Holtburger Live API — Agent Guide")
        );
        assert!(
            guide
                .guide_markdown
                .contains("Discovering the Exact Schema")
        );

        let guide_text = render_api_cli_command(ApiCliCommand::Guide { json: false }, &missing)
            .await
            .unwrap();
        assert_eq!(guide_text, guide.guide_markdown);

        let schema_list = render_api_cli_command(
            ApiCliCommand::Schema {
                name: None,
                json: true,
            },
            &missing,
        )
        .await
        .unwrap();
        let names: Vec<String> = serde_json::from_str(&schema_list).unwrap();
        assert!(names.contains(&"ApiCommand".to_string()));
        assert!(names.contains(&"CharacterSheetView".to_string()));

        let one_schema = render_api_cli_command(
            ApiCliCommand::Schema {
                name: Some("jumptopreview".into()),
                json: false,
            },
            &missing,
        )
        .await
        .unwrap();
        let parsed_schema: serde_json::Value = serde_json::from_str(&one_schema).unwrap();
        assert!(parsed_schema.get("properties").is_some());
    }
}
