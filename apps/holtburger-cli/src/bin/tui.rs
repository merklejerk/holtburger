use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use crossterm::{
    event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use holtburger_cli::live_api::{
    TuiLiveApiEnableOutcome, TuiLiveApiEvent, TuiLiveApiMount, mount_tui_live_api,
};
use holtburger_cli::pages;
use holtburger_cli::pages::selection::SelectionState;
use holtburger_cli::scripting::ScriptDirectories;
use holtburger_cli::state::{AppState, NetStats, QueuedScriptStartup};
use holtburger_cli::types::{
    AppAction, AppEvent, ChatMessageTags, Interaction, Page, RedrawPriority, UpdateResult,
};
use holtburger_cli::window_title::TerminalTitleGuard;
use holtburger_content::CharacterGenCatalog;
use holtburger_core::errors::format_action_result_message;
use holtburger_core::errors::is_actually_weenie_error;
use holtburger_core::{
    ActionResultReason, ClientCommand, ClientRuntime, ClientRuntimeBuilder, ClientState,
    ClientViewEvent,
};
use holtburger_live_api::{ApiCliCommand, StaticReferenceCatalogs, render_default_api_cli_command};
use holtburger_protocol::errors::CharacterError;
use holtburger_scripting::{ScriptFetchAllowedHost, ScriptFetchPolicy, ScriptHostConfig};
use holtburger_world::RuntimeBodyResetCause;
use ratatui::{Terminal, backend::CrosstermBackend};
use std::fs::File;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const PRE_WORLD_RETRY_DELAY: Duration = Duration::from_secs(3);
const DEFAULT_SCRIPT_FETCH_ALLOWED_HOST: &str = "localhost:9999";

struct BootstrappedClient {
    runtime_handle: holtburger_core::ClientRuntimeHandle,
    server_event_rx: tokio::sync::broadcast::Receiver<ClientViewEvent>,
    client_task_handle: tokio::task::JoinHandle<ClientTaskResult>,
    initial_events: Vec<ClientViewEvent>,
    character_gen_catalog: Arc<CharacterGenCatalog>,
    catalogs: StaticReferenceCatalogs,
    content_directory: PathBuf,
}

/// The authority's retained terminal value survives the spawned runtime's destruction.
struct ClientTaskResult {
    /// Operational completion; normal server rejections still resolve through `outcome`.
    result: Result<()>,
    /// Core's final retained result, captured before authority is dropped.
    outcome: Option<holtburger_core::ClientExitOutcome>,
}

impl ClientTaskResult {
    fn into_bootstrap_failure(self) -> BootstrapFailure {
        if let Some(outcome) = &self.outcome
            && outcome.failure.is_some()
        {
            return classify_terminal_outcome(outcome);
        }
        match self.result {
            Err(error) => BootstrapFailure {
                retry: false,
                message: format!("{error:#}"),
            },
            Ok(()) => self.outcome.as_ref().map_or_else(
                || BootstrapFailure {
                    retry: false,
                    message: "Disconnected before receiving character list.".into(),
                },
                classify_terminal_outcome,
            ),
        }
    }

    fn into_result(self) -> Result<()> {
        if let Some(outcome) = self.outcome
            && outcome.failure.is_some()
        {
            anyhow::bail!(outcome.diagnostic());
        }
        self.result
    }
}

async fn run_client_attempt(mut client: ClientRuntime) -> ClientTaskResult {
    let result = client.run().await;
    ClientTaskResult {
        result,
        outcome: client.exit_outcome().cloned(),
    }
}

/// Frontend-owned retry policy applied only after core resolves an attempt.
struct BootstrapFailure {
    /// Existing TUI policy; permission to start another attempt after retirement.
    retry: bool,
    /// Shared explanation, enriched only when task retirement itself fails.
    message: String,
}

fn classify_terminal_outcome(outcome: &holtburger_core::ClientExitOutcome) -> BootstrapFailure {
    BootstrapFailure {
        message: outcome.diagnostic(),
        retry: outcome.failure.as_ref().is_some_and(|failure| matches!(failure.cause,
            holtburger_core::ConnectionFailureCause::Character(holtburger_core::CharacterErrorCode::Known(error)) if is_retryable_pre_world_character_error(error))),
    }
}

enum BootstrapOutcome {
    Ready(BootstrappedClient),
    Failed(BootstrapFailure),
}

enum BootstrapEventOutcome {
    Ready {
        initial_events: Vec<ClientViewEvent>,
    },
    Failed(BootstrapFailure),
}

/// Failure may be reported while authority still runs; cancellation must join before retry.
async fn retire_bootstrap_attempt(
    handle: tokio::task::JoinHandle<ClientTaskResult>,
    failure: BootstrapFailure,
) -> BootstrapFailure {
    handle.abort();
    match handle.await {
        Ok(completed) => match (completed.outcome, completed.result) {
            (Some(outcome), _) if outcome.failure.is_some() => classify_terminal_outcome(&outcome),
            (_, Ok(())) => failure,
            (_, Err(error)) => BootstrapFailure {
                retry: false,
                message: format!(
                    "{} Client task failed while retiring: {error:#}",
                    failure.message
                ),
            },
        },
        Err(error) if error.is_cancelled() => failure,
        Err(error) => BootstrapFailure {
            retry: false,
            message: format!(
                "{} Client task failed while retiring: {error}",
                failure.message
            ),
        },
    }
}

struct CapturedLog {
    chat_tags: ChatMessageTags,
    text: String,
}

struct TuiLogger {
    tx: mpsc::UnboundedSender<CapturedLog>,
    file: Option<Mutex<File>>,
    file_level: log::LevelFilter,
    verbosity: u8,
}

fn tui_level_filter(verbosity: u8) -> log::LevelFilter {
    match verbosity {
        0 => log::LevelFilter::Error,
        1 => log::LevelFilter::Warn,
        2 => log::LevelFilter::Info,
        3 => log::LevelFilter::Debug,
        _ => log::LevelFilter::Trace,
    }
}

fn debug_file_level_filter(verbosity: u8) -> log::LevelFilter {
    tui_level_filter(verbosity)
}

fn level_enabled(filter: log::LevelFilter, level: log::Level) -> bool {
    match filter {
        log::LevelFilter::Off => false,
        log::LevelFilter::Error => matches!(level, log::Level::Error),
        log::LevelFilter::Warn => matches!(level, log::Level::Error | log::Level::Warn),
        log::LevelFilter::Info => {
            matches!(
                level,
                log::Level::Error | log::Level::Warn | log::Level::Info
            )
        }
        log::LevelFilter::Debug => !matches!(level, log::Level::Trace),
        log::LevelFilter::Trace => true,
    }
}

fn max_level_filter(a: log::LevelFilter, b: log::LevelFilter) -> log::LevelFilter {
    use log::LevelFilter;

    fn rank(level: LevelFilter) -> u8 {
        match level {
            LevelFilter::Off => 0,
            LevelFilter::Error => 1,
            LevelFilter::Warn => 2,
            LevelFilter::Info => 3,
            LevelFilter::Debug => 4,
            LevelFilter::Trace => 5,
        }
    }

    if rank(a) >= rank(b) { a } else { b }
}

impl log::Log for TuiLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        let level = metadata.level();
        let should_send_to_tui = level_enabled(tui_level_filter(self.verbosity), level);
        let should_write_to_file = self.file.is_some() && level_enabled(self.file_level, level);
        should_send_to_tui || should_write_to_file
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            let log_msg = format!("[{}] {}", record.level(), record.args());

            if self.file.is_some()
                && level_enabled(self.file_level, record.level())
                && let Some(file_mutex) = &self.file
                && let Ok(mut file) = file_mutex.lock()
            {
                let _ = writeln!(file, "{}", log_msg);
                let _ = file.flush();
            }

            // Only send to TUI if verbose is high enough or it's a high level message
            let should_send = level_enabled(tui_level_filter(self.verbosity), record.level());

            if should_send {
                let _ = self.tx.send(CapturedLog {
                    chat_tags: ChatMessageTags::system(),
                    text: log_msg,
                });
            }
        }
    }

    fn flush(&self) {
        if let Some(file_mutex) = &self.file
            && let Ok(mut file) = file_mutex.lock()
        {
            let _ = file.flush();
        }
    }
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
enum CliSubcommand {
    /// Discover running Holtburger Live API instances and inspect the agent guide.
    Api(ApiCliArgs),
}

#[derive(clap::Args, Debug, PartialEq, Eq)]
struct ApiCliArgs {
    #[command(subcommand)]
    action: Option<ApiCliAction>,
    /// Emit machine-readable JSON.
    #[arg(long, global = true)]
    json: bool,
    /// Print help.
    #[arg(id = "api_help", short = 'h', long = "help", action = clap::ArgAction::Help, global = true)]
    api_help: Option<bool>,
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
enum ApiCliAction {
    /// List live local Live API instances (default when omitted).
    Instances,
    /// Print the offline Live API agent guide.
    Guide,
}

impl From<&ApiCliArgs> for ApiCliCommand {
    fn from(args: &ApiCliArgs) -> Self {
        match args.action {
            None | Some(ApiCliAction::Instances) => Self::Instances { json: args.json },
            Some(ApiCliAction::Guide) => Self::Guide { json: args.json },
        }
    }
}

#[derive(Parser, Debug)]
#[command(
    author,
    version = holtburger_cli::version::BUILD_VERSION,
    about,
    long_about = None,
    disable_help_flag = true,
    disable_version_flag = true
)]
struct Args {
    #[command(subcommand)]
    command: Option<CliSubcommand>,
    #[arg(short, long)]
    server: Option<String>,
    #[arg(short = 'h', long, default_value = "127.0.0.1")]
    host: String,
    #[arg(short, long, default_value_t = 9000)]
    port: u16,
    #[arg(short, long)]
    account: Option<String>,
    #[arg(short = 'P', long, default_value = "")]
    password: String,
    #[arg(short, long)]
    character: Option<String>,
    #[arg(
        long,
        value_name = "SCRIPT_NAME",
        help = "Queue a script to start as soon as the client is ready"
    )]
    run: Option<String>,
    #[arg(
        long = "run-args",
        value_name = "SCRIPT_ARGS",
        requires = "run",
        help = "Arguments passed to the queued script's Started lifecycle event"
    )]
    run_args: Option<String>,
    #[arg(long)]
    capture: Option<String>,
    #[arg(short, long, help = "Write chat and in-game system messages to a file")]
    log: Option<String>,
    #[arg(long, help = "Write Rust log output to a debug log file")]
    debug_log: Option<String>,
    #[arg(short, long, action = clap::ArgAction::Count, help = "Increase log messages shown inside the TUI (-v warn, -vv info, -vvv debug, -vvvv trace)")]
    verbose: u8,
    #[arg(short = 'V', long = "debug-verbose", action = clap::ArgAction::Count, requires = "debug_log", help = "Increase log messages written to --debug-log (-V warn, -VV info, -VVV debug, -VVVV trace)")]
    debug_verbosity: u8,
    #[arg(
        long,
        value_name = "DIR",
        help = "Content directory containing bootstrap.hba or assets.hba, plus navigation.hnav (overrides automatic discovery)"
    )]
    content: Option<std::path::PathBuf>,
    /// Personal script and preference root; CLI overrides SCRIPT_DIR.
    #[arg(
        long,
        value_name = "DIR",
        help = "Writable personal script directory (overrides SCRIPT_DIR)"
    )]
    script_dir: Option<std::path::PathBuf>,
    /// Shipped script root; CLI overrides SCRIPT_BUNDLE_DIR.
    #[arg(
        long,
        value_name = "DIR",
        help = "Bundled script directory (overrides SCRIPT_BUNDLE_DIR)"
    )]
    script_bundle_dir: Option<std::path::PathBuf>,
    #[arg(
        short = 'Q',
        long = "auto-quit",
        help = "Exit the TUI immediately when the client disconnects"
    )]
    quit_on_disconnect: bool,
    #[arg(
        long = "script-fetch-allow-host",
        value_name = "HOST:PORT|http(s)://HOST[:PORT]",
        value_parser = parse_script_fetch_allowed_host,
        help = "Allow HB.postJson to call an exact host and port; repeat to allow multiple hosts. Accepts HOST:PORT or http(s)://HOST[:PORT]."
    )]
    script_fetch_allow_host: Vec<ScriptFetchAllowedHost>,
    #[arg(
        long = "script-fetch-timeout-ms",
        value_name = "MILLISECONDS",
        default_value_t = ScriptFetchPolicy::DEFAULT_TIMEOUT_MS,
        value_parser = parse_script_fetch_timeout_ms,
        help = "Default timeout for HB.postJson requests in milliseconds"
    )]
    script_fetch_timeout_ms: u64,
    #[arg(
        long = "script-fetch-max-response-bytes",
        value_name = "BYTES",
        default_value_t = ScriptFetchPolicy::DEFAULT_MAX_RESPONSE_BYTES,
        value_parser = parse_script_fetch_max_response_bytes,
        help = "Maximum HB.postJson response body size in bytes"
    )]
    script_fetch_max_response_bytes: usize,
    #[arg(
        long = "api",
        help = "Enable the localhost-only Live Automation API server (REST + WebSocket + OpenAPI)"
    )]
    api: bool,
    #[arg(
        long = "api-port",
        value_name = "PORT",
        help = "Localhost port for the Live Automation API server (0 = ephemeral; implies --api)"
    )]
    api_port: Option<u16>,
    #[arg(long, action = clap::ArgAction::Help)]
    help: Option<bool>,
    #[arg(long, action = clap::ArgAction::Version)]
    version: Option<bool>,
}

fn live_api_server_port_from_args(args: &Args) -> Option<u16> {
    if !args.api && args.api_port.is_none() {
        return None;
    }
    Some(args.api_port.unwrap_or(0))
}

async fn apply_live_api_toggle(
    live_api: &mut TuiLiveApiMount,
    app_state: &mut AppState,
    pending_redraw: &mut PendingRedraw,
    toggle: holtburger_cli::types::LiveApiServerToggle,
) {
    match toggle {
        holtburger_cli::types::LiveApiServerToggle::Enable { port } => {
            match live_api.enable_server(port).await {
                Ok(TuiLiveApiEnableOutcome::Started { endpoint }) => {
                    log::info!("Live API listening on {endpoint}");
                    app_state.set_live_api_endpoint(Some(endpoint.clone()));
                    app_state.log(
                        ChatMessageTags::system(),
                        format!("Live API listening on {endpoint}."),
                    );
                }
                Ok(TuiLiveApiEnableOutcome::AlreadyActive {
                    endpoint,
                    requested_different_port,
                }) => {
                    let message = if requested_different_port {
                        format!(
                            "Live API is already active ({endpoint}). Run /api off first to change ports."
                        )
                    } else {
                        format!("Live API is already active ({endpoint}).")
                    };
                    app_state.log(ChatMessageTags::system(), message);
                }
                Err(error) => {
                    app_state.log(
                        ChatMessageTags::error(),
                        format!("Failed to start Live API: {error:#}"),
                    );
                }
            }
        }
        holtburger_cli::types::LiveApiServerToggle::Disable => {
            if live_api.disable_server() {
                log::info!("Live API stopped");
                app_state.set_live_api_endpoint(None);
                app_state.log(ChatMessageTags::system(), "Live API stopped.".to_string());
            } else {
                app_state.log(
                    ChatMessageTags::system(),
                    "Live API is already inactive.".to_string(),
                );
            }
        }
    }
    pending_redraw.request(RedrawPriority::Immediate);
}

fn is_retryable_pre_world_character_error(error: CharacterError) -> bool {
    matches!(
        error,
        CharacterError::Logon
            | CharacterError::ServerDown1
            | CharacterError::ServerCrash1
            | CharacterError::ServerCrash2
            | CharacterError::EnterGameCharacterInWorld
            | CharacterError::EnterGameCharacterInWorldServer
            | CharacterError::EnterGameStartServerDown
            | CharacterError::EnterGameCharacterLocked
            | CharacterError::LogonServerFull
    )
}

fn classify_pre_world_action_result(reason: &ActionResultReason) -> Option<BootstrapEventOutcome> {
    let message = format_action_result_message(reason);

    match reason {
        ActionResultReason::Character(_)
        | ActionResultReason::General(_)
        | ActionResultReason::Locked { .. } => {
            Some(BootstrapEventOutcome::Failed(BootstrapFailure {
                retry: false,
                message,
            }))
        }
        ActionResultReason::InventoryServerSaveFailed { .. } => {
            Some(BootstrapEventOutcome::Failed(BootstrapFailure {
                retry: false,
                message,
            }))
        }
        ActionResultReason::Weenie(error, _) if is_actually_weenie_error(*error) => {
            Some(BootstrapEventOutcome::Failed(BootstrapFailure {
                retry: false,
                message,
            }))
        }
        ActionResultReason::Weenie(_, _)
        | ActionResultReason::EquipmentSet { .. }
        | ActionResultReason::ContainerCloseUnconfirmed => None,
        ActionResultReason::Transport(_) => Some(BootstrapEventOutcome::Failed(BootstrapFailure {
            retry: false,
            message,
        })),
    }
}

fn clear_captured_logs(local_log_rx: &mut mpsc::UnboundedReceiver<CapturedLog>) {
    while local_log_rx.try_recv().is_ok() {}
}

fn parse_script_fetch_allowed_host(
    raw: &str,
) -> std::result::Result<ScriptFetchAllowedHost, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("script fetch host cannot be empty".to_string());
    }

    if trimmed.contains("://") {
        let parsed = reqwest::Url::parse(trimmed).map_err(|_| {
            "script fetch host must be HOST:PORT or http(s)://HOST[:PORT]".to_string()
        })?;
        let default_port = match parsed.scheme() {
            "http" => 80,
            "https" => 443,
            _ => {
                return Err(
                    "script fetch host must use http or https when a scheme is present".to_string(),
                );
            }
        };

        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err("script fetch host must not include user info".to_string());
        }

        let host = parsed
            .host_str()
            .ok_or_else(|| "script fetch host must include a hostname".to_string())?;
        let port = parsed.port().unwrap_or(default_port);

        return Ok(ScriptFetchAllowedHost::new(host, port));
    }

    let (host, port) = trimmed
        .rsplit_once(':')
        .ok_or_else(|| "script fetch host must be in HOST:PORT form".to_string())?;
    if host.trim().is_empty() {
        return Err("script fetch host must include a hostname".to_string());
    }

    let port = port
        .parse::<u16>()
        .map_err(|_| format!("invalid script fetch port in {trimmed}"))?;

    Ok(ScriptFetchAllowedHost::new(host, port))
}

fn parse_script_fetch_timeout_ms(raw: &str) -> std::result::Result<u64, String> {
    let value = raw
        .parse::<u64>()
        .map_err(|_| format!("invalid script fetch timeout: {raw}"))?;
    if value == 0 {
        return Err("script fetch timeout must be greater than zero".to_string());
    }

    Ok(value)
}

fn parse_script_fetch_max_response_bytes(raw: &str) -> std::result::Result<usize, String> {
    let value = raw
        .parse::<usize>()
        .map_err(|_| format!("invalid script fetch max response size: {raw}"))?;
    if value == 0 {
        return Err("script fetch max response size must be greater than zero".to_string());
    }

    Ok(value)
}

fn default_script_fetch_allowed_hosts() -> Vec<ScriptFetchAllowedHost> {
    vec![
        parse_script_fetch_allowed_host(DEFAULT_SCRIPT_FETCH_ALLOWED_HOST)
            .expect("default script fetch host should parse"),
    ]
}

fn script_host_config_from_args(args: &Args) -> ScriptHostConfig {
    let allowed_hosts = if args.script_fetch_allow_host.is_empty() {
        default_script_fetch_allowed_hosts()
    } else {
        args.script_fetch_allow_host.clone()
    };

    ScriptHostConfig {
        fetch_policy: ScriptFetchPolicy {
            allowed_hosts,
            timeout_ms: args.script_fetch_timeout_ms,
            max_response_bytes: args.script_fetch_max_response_bytes,
        },
    }
}

fn queued_script_startup_from_args(args: &Args) -> Option<QueuedScriptStartup> {
    let basename = args.run.as_ref()?;
    let script_args = args
        .run_args
        .as_deref()
        .unwrap_or_default()
        .trim_start()
        .to_string();

    Some(QueuedScriptStartup::new(basename.clone(), script_args))
}

#[derive(Default)]
struct PendingRedraw {
    immediate: bool,
    motion: bool,
}

impl PendingRedraw {
    fn request(&mut self, priority: RedrawPriority) {
        match priority {
            RedrawPriority::None => {}
            RedrawPriority::Motion => self.motion = true,
            RedrawPriority::Immediate => self.immediate = true,
        }
    }

    fn any(&self) -> bool {
        self.immediate || self.motion
    }

    fn priority(&self) -> RedrawPriority {
        if self.immediate {
            RedrawPriority::Immediate
        } else if self.motion {
            RedrawPriority::Motion
        } else {
            RedrawPriority::None
        }
    }

    fn clear(&mut self) {
        self.immediate = false;
        self.motion = false;
    }
}

fn apply_capture_path(client: &mut ClientRuntime, capture: Option<&String>) {
    let Some(mut capture_path) = capture.cloned() else {
        return;
    };

    let caps_dir = std::path::Path::new("caps");
    if !caps_dir.exists() {
        let _ = std::fs::create_dir_all(caps_dir);
    }

    let path = std::path::Path::new(&capture_path);
    if path.parent() == Some(std::path::Path::new("")) {
        capture_path = format!("caps/{}", capture_path);
    }

    let _ = client.session.set_capture(&capture_path);
}

fn bootstrap_ready_events(
    latest_status: &Option<ClientState>,
    latest_world_name: &Option<String>,
    latest_server_time: &Option<f64>,
    characters: Vec<holtburger_protocol::messages::CharacterEntry>,
) -> Vec<ClientViewEvent> {
    let mut initial_events = Vec::new();

    if let Some(state) = latest_status.clone() {
        initial_events.push(ClientViewEvent::StatusUpdate { state });
    }

    if let Some(name) = latest_world_name.clone() {
        initial_events.push(ClientViewEvent::WorldNameUpdated(name));
    }

    if let Some(time) = latest_server_time {
        initial_events.push(ClientViewEvent::ServerTimeUpdated { time: *time });
    }

    initial_events.push(ClientViewEvent::CharacterList(characters));
    initial_events
}

fn process_bootstrap_event(
    event: ClientViewEvent,
    latest_status: &mut Option<ClientState>,
    latest_world_name: &mut Option<String>,
    latest_server_time: &mut Option<f64>,
) -> Option<BootstrapEventOutcome> {
    match event {
        ClientViewEvent::StatusUpdate { state } => {
            *latest_status = Some(state);
            None
        }
        ClientViewEvent::WorldNameUpdated(name) => {
            *latest_world_name = Some(name);
            None
        }
        ClientViewEvent::ServerTimeUpdated { time } => {
            *latest_server_time = Some(time);
            None
        }
        ClientViewEvent::CharacterList(characters) => Some(BootstrapEventOutcome::Ready {
            initial_events: bootstrap_ready_events(
                latest_status,
                latest_world_name,
                latest_server_time,
                characters,
            ),
        }),
        ClientViewEvent::ActionResult { reason, .. } => classify_pre_world_action_result(&reason),
        ClientViewEvent::LifecycleChanged(holtburger_core::ClientLifecycleState::Exiting {
            outcome,
        }) => Some(BootstrapEventOutcome::Failed(classify_terminal_outcome(
            &outcome,
        ))),
        ClientViewEvent::ApplicationSnapshot(snapshot) => match &snapshot.lifecycle {
            holtburger_core::ClientLifecycleState::Exiting { outcome } => Some(
                BootstrapEventOutcome::Failed(classify_terminal_outcome(outcome)),
            ),
            holtburger_core::ClientLifecycleState::CharacterSelection {
                characters,
                rejection: None,
                ..
            } => {
                *latest_status = Some(ClientState::CharacterSelection);
                Some(BootstrapEventOutcome::Ready {
                    initial_events: bootstrap_ready_events(
                        latest_status,
                        latest_world_name,
                        latest_server_time,
                        characters
                            .iter()
                            .map(|character| holtburger_protocol::messages::CharacterEntry {
                                guid: character.guid,
                                name: character.name.clone(),
                                delete_time: character.delete_time,
                            })
                            .collect(),
                    ),
                })
            }
            _ => None,
        },
        _ => None,
    }
}

async fn finalize_bootstrap_outcome(
    outcome: BootstrapEventOutcome,
    runtime_handle: holtburger_core::ClientRuntimeHandle,
    server_event_rx: tokio::sync::broadcast::Receiver<ClientViewEvent>,
    client_task_handle: tokio::task::JoinHandle<ClientTaskResult>,
    character_gen_catalog: Arc<CharacterGenCatalog>,
    catalogs: StaticReferenceCatalogs,
    content_directory: PathBuf,
) -> BootstrapOutcome {
    match outcome {
        BootstrapEventOutcome::Ready { initial_events } => {
            BootstrapOutcome::Ready(BootstrappedClient {
                runtime_handle,
                server_event_rx,
                client_task_handle,
                initial_events,
                character_gen_catalog,
                catalogs,
                content_directory,
            })
        }
        BootstrapEventOutcome::Failed(failure) => {
            BootstrapOutcome::Failed(retire_bootstrap_attempt(client_task_handle, failure).await)
        }
    }
}

async fn bootstrap_once(
    args: &Args,
    account: &str,
    host: &str,
    port: u16,
) -> Result<BootstrapOutcome> {
    let content = holtburger_cli::installation::content(args.content.clone())?;
    let mut builder = ClientRuntimeBuilder::new(account.to_string())
        .server(host.to_string(), port)
        .navigation_movement_source(content.navigation.clone(), content.navigation.clone());
    builder.load_assets(&content.bootstrap)?;
    let character_gen_catalog = Arc::new(content.bootstrap.read_character_gen_catalog()?);
    let spell_components = Arc::new(content.spell_components()?);

    let mut client = builder.connect().await?;
    let catalogs = StaticReferenceCatalogs {
        spells: Arc::clone(&client.world.spell_catalog),
        skills: Arc::clone(&client.world.skill_table),
        spell_components,
        terrain: Some(
            Arc::clone(&content.navigation) as Arc<dyn holtburger_content::StaticTerrainSource>
        ),
    };

    apply_capture_path(&mut client, args.capture.as_ref());

    let runtime_handle = client.create_handle();
    let mut server_event_rx = runtime_handle.subscribe();
    let mut client_task_handle = tokio::spawn(run_client_attempt(client));

    let _ = runtime_handle.send_user(ClientCommand::RequestCurrentApplicationState);
    let _ = runtime_handle.send_user(ClientCommand::Login(args.password.clone()));

    let mut latest_status = Some(ClientState::Connected);
    let mut latest_world_name = None;
    let mut latest_server_time = None;
    let mut requested_initial_view_state = false;

    loop {
        tokio::select! {
            result = &mut client_task_handle => {
                // The handle is consumed here; do not pass it to finalization and poll it twice.
                let completed = result.map_err(|error| anyhow::anyhow!("Client task failed: {error}"))?;
                return Ok(BootstrapOutcome::Failed(completed.into_bootstrap_failure()));
            }
            event = server_event_rx.recv() => {
                match event {
                    Ok(event) => {
                        requested_initial_view_state = false;
                        if let Some(outcome) = process_bootstrap_event(
                            event,
                            &mut latest_status,
                            &mut latest_world_name,
                            &mut latest_server_time,
                        ) {
                            return Ok(finalize_bootstrap_outcome(
                                outcome,
                                runtime_handle,
                                server_event_rx,
                                client_task_handle,
                                Arc::clone(&character_gen_catalog),
                                catalogs,
                                content.directory,
                            ).await);
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        if !requested_initial_view_state {
                            requested_initial_view_state = true;
                            let _ = runtime_handle
                                .send_user(ClientCommand::RequestCurrentApplicationState);
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        // The sender closes as the task returns. Join it to recover its retained
                        // outcome instead of racing a generic channel-closed diagnostic.
                        let completed = client_task_handle.await.map_err(|error| anyhow::anyhow!("Client task failed: {error}"))?;
                        return Ok(BootstrapOutcome::Failed(completed.into_bootstrap_failure()));
                    }
                }
            }
        }
    }
}

async fn bootstrap_client(
    args: &Args,
    account: &str,
    host: &str,
    port: u16,
    local_log_rx: &mut mpsc::UnboundedReceiver<CapturedLog>,
) -> Result<BootstrappedClient> {
    let mut attempt = 1usize;

    loop {
        println!("Initializing HoltBurger client (parsing DAT files & connecting)...");

        match bootstrap_once(args, account, host, port).await? {
            BootstrapOutcome::Ready(ready) => return Ok(ready),
            BootstrapOutcome::Failed(BootstrapFailure {
                retry: true,
                message,
            }) => {
                eprintln!(
                    "{} Retrying in {} seconds (attempt {}).",
                    message,
                    PRE_WORLD_RETRY_DELAY.as_secs(),
                    attempt + 1
                );
                clear_captured_logs(local_log_rx);
                tokio::time::sleep(PRE_WORLD_RETRY_DELAY).await;
                attempt += 1;
            }
            BootstrapOutcome::Failed(BootstrapFailure {
                retry: false,
                message,
            }) => anyhow::bail!(message),
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

fn resolve_session_account(args: &Args) -> Result<&str> {
    args.account
        .as_deref()
        .filter(|account| !account.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "the following required arguments were not provided:\n  --account <ACCOUNT>\n\n\
                 For Live API discovery without connecting, run `holtburger-cli api [instances|guide] [--json]`."
            )
        })
}

async fn run() -> Result<()> {
    let args = Args::parse();
    if let Some(CliSubcommand::Api(api_args)) = &args.command {
        let output = render_default_api_cli_command(ApiCliCommand::from(api_args)).await?;
        print!("{output}");
        return Ok(());
    }
    let account = resolve_session_account(&args)?;
    let mut window_title = TerminalTitleGuard::new(account);
    let mut script_directories =
        ScriptDirectories::resolve(args.script_dir.clone(), args.script_bundle_dir.clone())?;

    let (host, port) = if let Some(server) = &args.server {
        if let Some((h, p)) = server.split_once(':') {
            (
                h.to_string(),
                p.parse::<u16>().unwrap_or_else(|_| {
                    eprintln!(
                        "Invalid port in server string, using default: {}",
                        args.port
                    );
                    args.port
                }),
            )
        } else {
            (server.clone(), args.port)
        }
    } else {
        (args.host.clone(), args.port)
    };

    let (local_log_tx, mut local_log_rx) = mpsc::unbounded_channel::<CapturedLog>();

    let chat_log = if let Some(path) = &args.log {
        match File::create(path) {
            Ok(f) => Some(Mutex::new(f)),
            Err(e) => {
                eprintln!("Failed to create chat log file: {}", e);
                None
            }
        }
    } else {
        None
    };

    if args.verbose > 0 || args.debug_log.is_some() {
        let file_level = if args.debug_log.is_some() {
            debug_file_level_filter(args.debug_verbosity)
        } else {
            log::LevelFilter::Off
        };
        let log_file = if let Some(path) = &args.debug_log {
            match File::create(path) {
                Ok(f) => Some(Mutex::new(f)),
                Err(e) => {
                    eprintln!("Failed to create debug log file: {}", e);
                    None
                }
            }
        } else {
            None
        };

        let logger = TuiLogger {
            tx: local_log_tx.clone(),
            file: log_file,
            file_level,
            verbosity: args.verbose,
        };
        log::set_boxed_logger(Box::new(logger)).ok();
        log::set_max_level(max_level_filter(tui_level_filter(args.verbose), file_level));
    }

    let BootstrappedClient {
        runtime_handle,
        mut server_event_rx,
        client_task_handle,
        initial_events,
        character_gen_catalog,
        catalogs,
        content_directory,
    } = bootstrap_client(&args, account, &host, port, &mut local_log_rx)
        .await
        .context("Failed to initialize client")?;
    script_directories.content = Some(content_directory);

    let live_api_port = live_api_server_port_from_args(&args);
    let mut live_api =
        mount_tui_live_api(runtime_handle.clone(), catalogs.clone(), live_api_port).await?;

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let initial_selection =
        SelectionState::new(args.character.clone(), Some(&character_gen_catalog));
    let mut app_state = AppState {
        account_name: account.to_string(),
        chat_log,
        page: Page::Selection(Box::new(initial_selection)),
        client_state: ClientState::Connected,
        verbosity: args.verbose,
        net_stats: NetStats::default(),
        world_name: String::new(),
        server_time: None,
        character_gen_catalog: Some(character_gen_catalog),
        spell_catalog: Some(catalogs.spells),
        skill_table: Some(catalogs.skills),
        quit_on_disconnect: args.quit_on_disconnect,
        disconnect_reason: None,
        pending_exit_message: None,
        exit_confirmation_open: false,
        queued_script_startup: queued_script_startup_from_args(&args),
        script_host_config: script_host_config_from_args(&args),
        script_directories,
        live_api_engine: Some(live_api.script_engine.clone()),
        live_api_endpoint: live_api.server.as_ref().map(|server| server.base_url()),
        tokio_handle: Some(tokio::runtime::Handle::current()),
    };

    if let Some(server) = &live_api.server {
        log::info!("Live API listening on {}", server.base_url());
    }

    if args.verbose > 0 {
        app_state.log(
            ChatMessageTags::system(),
            format!("Verbosity level {} enabled.", args.verbose),
        );
    }

    let mut client_task_handle = Some(client_task_handle);

    let mut last_tick = Instant::now();
    let tick_rate = std::time::Duration::from_millis(100);
    let immediate_frame_rate = std::time::Duration::from_millis(1000 / 24);
    let motion_frame_rate = std::time::Duration::from_millis(1000);
    let event_poll_interval = std::time::Duration::from_millis(1000 / 30);
    let mut last_draw = Instant::now();
    let mut pending_redraw = PendingRedraw {
        immediate: true,
        motion: false,
    };
    let mut requested_initial_view_state = false;

    let (component_requests, mut component_request_rx) =
        mpsc::unbounded_channel::<holtburger_cli::component_restock::ComponentRequest>();
    let (component_tx, mut component_rx) = mpsc::unbounded_channel();
    let component_catalog = catalogs.spell_components;
    let component_runtime = runtime_handle.clone();
    // Lists and fill previews must observe preceding acknowledged target updates.
    tokio::spawn(async move {
        while let Some(request) = component_request_rx.recv().await {
            let reply = request
                .execute(&component_runtime, &component_catalog)
                .await;
            if component_tx.send(reply).is_err() {
                break;
            }
        }
    });

    let update_state =
        |res: UpdateResult,
         pending_redraw: &mut PendingRedraw,
         runtime_handle: &holtburger_core::ClientRuntimeHandle,
         should_quit: &mut bool,
         pending_api_toggle: &mut Option<holtburger_cli::types::LiveApiServerToggle>| {
            pending_redraw.request(res.effective_redraw_priority());
            if let Some(toggle) = res.live_api_server_toggle {
                *pending_api_toggle = Some(toggle);
            }
            for request in res.component_requests {
                let _ = component_requests.send(request);
            }
            for cmd in res.commands {
                if let ClientCommand::Quit = cmd {
                    *should_quit = true;
                }
                let _ = runtime_handle.send_user(cmd);
            }
        };

    for event in initial_events {
        let res = app_state.handle_app_event(AppEvent::ReceivedViewEvent(Box::new(event)));
        let mut should_quit = false;
        let mut pending_api_toggle = None;
        update_state(
            res,
            &mut pending_redraw,
            &runtime_handle,
            &mut should_quit,
            &mut pending_api_toggle,
        );
        if should_quit {
            break;
        }
    }
    window_title.sync_app(&app_state);

    loop {
        let mut should_quit = false;
        let mut pending_api_toggle = None;

        if client_task_handle
            .as_ref()
            .is_some_and(|handle| handle.is_finished())
        {
            let handle = client_task_handle
                .take()
                .expect("finished client task should still be present");
            let client_result = match handle.await {
                Ok(result) => result.into_result(),
                Err(error) => Err(anyhow::anyhow!("Client task failed: {}", error)),
            };

            if let Err(error) = client_result {
                let message = error.to_string();
                if app_state.disconnect_reason.is_none() {
                    app_state.remember_disconnect_reason(message.clone());
                }

                app_state.log(ChatMessageTags::error(), format!("[!] {}", message));

                if app_state.should_exit_on_disconnect() {
                    app_state.request_disconnect_exit();
                    should_quit |= app_state.has_pending_exit();
                } else {
                    app_state.client_state = ClientState::Disconnected;
                    app_state.log(
                        ChatMessageTags::error(),
                        app_state.current_disconnect_chat_message(),
                    );
                    pending_redraw.request(RedrawPriority::Immediate);
                }
            }
        }

        // 1. Process Logger & Live API UI Hook Events
        while let Ok(log) = local_log_rx.try_recv() {
            app_state.capture_log(log.chat_tags, log.text);
            pending_redraw.request(RedrawPriority::Immediate);
        }

        while let Ok(api_event) = live_api.event_rx.try_recv() {
            match api_event {
                TuiLiveApiEvent::Print { chat_tags, message } => {
                    app_state.log(chat_tags, message);
                    pending_redraw.request(RedrawPriority::Immediate);
                }
                TuiLiveApiEvent::SelectEntity(guid) => {
                    if app_state.game_option().is_some() {
                        let action = match guid {
                            Some(target_guid) => AppAction::BeginInteraction {
                                interaction: Interaction::Targeting { target_guid },
                            },
                            None => AppAction::CancelInteraction,
                        };
                        let mut res = app_state.reduce_app_action(action);
                        app_state.drain_actions(&mut res);
                        update_state(
                            res,
                            &mut pending_redraw,
                            &runtime_handle,
                            &mut should_quit,
                            &mut pending_api_toggle,
                        );
                    }
                }
            }
        }

        // 2. Process Network Events (Drain batch)
        loop {
            match server_event_rx.try_recv() {
                Ok(event) => {
                    requested_initial_view_state = false;

                    let res =
                        app_state.handle_app_event(AppEvent::ReceivedViewEvent(Box::new(event)));
                    update_state(
                        res,
                        &mut pending_redraw,
                        &runtime_handle,
                        &mut should_quit,
                        &mut pending_api_toggle,
                    );
                    should_quit |= app_state.has_pending_exit();
                }
                Err(tokio::sync::broadcast::error::TryRecvError::Empty) => break,
                Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {
                    let reset = app_state.handle_app_event(AppEvent::ReceivedViewEvent(Box::new(
                        ClientViewEvent::RuntimeBodiesReset {
                            cause: RuntimeBodyResetCause::Resync,
                        },
                    )));
                    update_state(
                        reset,
                        &mut pending_redraw,
                        &runtime_handle,
                        &mut should_quit,
                        &mut pending_api_toggle,
                    );
                    if !requested_initial_view_state {
                        requested_initial_view_state = true;
                        let _ =
                            runtime_handle.send_user(ClientCommand::RequestCurrentApplicationState);
                    }
                    break;
                }
                Err(tokio::sync::broadcast::error::TryRecvError::Closed) => {
                    // Core ends its event stream after disconnecting; retain the game page
                    // unless frontend policy requests an exit.
                    should_quit |= app_state.should_exit_on_disconnect();
                    break;
                }
            }
        }

        while let Ok(reply) = component_rx.try_recv() {
            if let Some(game) = app_state.game_option_mut() {
                let result = game.handle_component_reply(reply);
                pending_redraw.request(result.effective_redraw_priority());
            }
        }

        // 3. Poll Input
        // Keep frontend-owned state updates responsive regardless of draw throttling.
        // Only the actual draw call is rate-limited.
        let poll_timeout = event_poll_interval.min(tick_rate.saturating_sub(last_tick.elapsed()));

        if event::poll(poll_timeout)? {
            while event::poll(std::time::Duration::from_millis(0))? {
                match event::read()? {
                    Event::Key(key) => {
                        if key.kind != KeyEventKind::Press {
                            continue;
                        }

                        let res = app_state.handle_app_event(AppEvent::KeyPress(key));
                        update_state(
                            res,
                            &mut pending_redraw,
                            &runtime_handle,
                            &mut should_quit,
                            &mut pending_api_toggle,
                        );
                    }
                    Event::Mouse(mouse) => {
                        let res = app_state.handle_app_event(AppEvent::Mouse(mouse));
                        update_state(
                            res,
                            &mut pending_redraw,
                            &runtime_handle,
                            &mut should_quit,
                            &mut pending_api_toggle,
                        );
                    }
                    _ => {}
                }
            }
        }
        if let Some(toggle) = pending_api_toggle.take() {
            apply_live_api_toggle(&mut live_api, &mut app_state, &mut pending_redraw, toggle).await;
        }
        if should_quit {
            break;
        }

        // 4. Tick
        let elapsed = last_tick.elapsed().as_secs_f64();
        if last_tick.elapsed() >= tick_rate {
            let res = app_state.handle_app_event(AppEvent::Tick(elapsed));
            update_state(
                res,
                &mut pending_redraw,
                &runtime_handle,
                &mut should_quit,
                &mut pending_api_toggle,
            );
            should_quit |= app_state.has_pending_exit();
            last_tick = Instant::now();
        }

        if should_quit {
            break;
        }

        let current_selection =
            app_state
                .game_option()
                .and_then(|game| match game.view.active_interaction {
                    Some(Interaction::Targeting { target_guid }) => Some(target_guid),
                    _ => None,
                });
        live_api.sync_selection(current_selection);
        window_title.sync_app(&app_state);

        // 4. Draw (If needed and frame budget allows)
        if pending_redraw.any() {
            let now = Instant::now();
            let frame_rate = match pending_redraw.priority() {
                RedrawPriority::Immediate => immediate_frame_rate,
                RedrawPriority::Motion => motion_frame_rate,
                RedrawPriority::None => event_poll_interval,
            };
            if now.duration_since(last_draw) >= frame_rate {
                let size = terminal.size()?;
                app_state.page.update_layout(size.into());
                terminal.draw(|f| pages::render_app(f, &mut app_state))?;
                last_draw = now;
                pending_redraw.clear();
            }
        }
    }

    drop(live_api);

    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture
    )?;
    terminal.show_cursor()?;

    let pending_exit_message = app_state.take_pending_exit_message();
    if let Some(message) = pending_exit_message {
        if let Some(handle) = client_task_handle.take() {
            handle.abort();
            let _ = handle.await;
        }
        anyhow::bail!(message);
    }

    if let Some(handle) = client_task_handle {
        let client_result = match handle.await {
            Ok(result) => result.into_result(),
            Err(error) => Err(anyhow::anyhow!("Client task failed: {}", error)),
        };

        client_result?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use clap::error::ErrorKind;

    #[test]
    fn bootstrap_retains_runtime_diagnostic_when_exit_has_no_specific_failure() {
        let failure = ClientTaskResult {
            result: Err(anyhow::anyhow!("invalid content record")),
            outcome: Some(holtburger_core::ClientExitOutcome {
                cause: holtburger_core::ClientExitCause::RuntimeFailure,
                failure: None,
            }),
        }
        .into_bootstrap_failure();
        assert_eq!(failure.message, "invalid content record");
        assert!(!failure.retry);
    }

    #[test]
    fn bootstrap_prefers_specific_failure_over_task_error() {
        let outcome = holtburger_core::ClientExitOutcome {
            cause: holtburger_core::ClientExitCause::ServerDisconnect,
            failure: Some(holtburger_core::ConnectionFailure {
                state: Some(ClientState::Connected),
                cause: holtburger_core::ConnectionFailureCause::AccountBoot(Some(
                    " during maintenance".into(),
                )),
            }),
        };
        let expected = outcome.diagnostic();
        let failure = ClientTaskResult {
            result: Err(anyhow::anyhow!("task stopped")),
            outcome: Some(outcome),
        }
        .into_bootstrap_failure();
        assert_eq!(failure.message, expected);
    }

    #[test]
    fn explicit_content_path_accepts_a_prepared_directory_or_hba_location() {
        let args = Args::try_parse_from([
            "tui",
            "--account",
            "fixture",
            "--content",
            "my content/full.hba",
        ])
        .unwrap();
        assert_eq!(
            args.content,
            Some(std::path::PathBuf::from("my content/full.hba"))
        );
    }

    #[test]
    fn debug_verbosity_requires_debug_log() {
        let result = Args::try_parse_from(["tui", "--account", "acct", "-V"]);

        assert!(result.is_err());
    }

    #[test]
    fn version_flag_parses_and_exits() {
        let error = Args::try_parse_from(["tui", "--version"])
            .expect_err("--version should short-circuit parsing");

        assert_eq!(error.kind(), ErrorKind::DisplayVersion);
    }

    #[test]
    fn debug_verbosity_parses_and_maps() {
        let args = Args::try_parse_from([
            "tui",
            "--account",
            "acct",
            "--debug-log",
            "debug.log",
            "-VV",
        ])
        .expect("debug log args should parse");

        assert_eq!(args.debug_verbosity, 2);
        assert_eq!(
            debug_file_level_filter(args.debug_verbosity),
            log::LevelFilter::Info
        );
    }

    #[test]
    fn global_max_level_keeps_file_and_tui_thresholds() {
        assert_eq!(
            max_level_filter(log::LevelFilter::Warn, log::LevelFilter::Debug),
            log::LevelFilter::Debug
        );
        assert_eq!(
            max_level_filter(log::LevelFilter::Trace, log::LevelFilter::Info),
            log::LevelFilter::Trace
        );
    }

    #[test]
    fn zero_verbosity_still_includes_errors() {
        assert_eq!(tui_level_filter(0), log::LevelFilter::Error);
        assert!(level_enabled(log::LevelFilter::Error, log::Level::Error));
        assert!(!level_enabled(log::LevelFilter::Error, log::Level::Warn));
    }

    #[test]
    fn quit_on_disconnect_flag_parses() {
        let args = Args::try_parse_from(["tui", "--account", "acct", "--auto-quit"])
            .expect("auto-quit args should parse");

        assert!(args.quit_on_disconnect);
    }

    #[test]
    fn live_api_flags_default_disabled_and_parse_port() {
        let disabled = Args::try_parse_from(["tui", "--account", "acct"]).unwrap();
        assert!(live_api_server_port_from_args(&disabled).is_none());

        let ephemeral = Args::try_parse_from(["tui", "--account", "acct", "--api"]).unwrap();
        assert_eq!(live_api_server_port_from_args(&ephemeral), Some(0));

        let fixed_port =
            Args::try_parse_from(["tui", "--account", "acct", "--api-port", "17440"]).unwrap();
        assert_eq!(live_api_server_port_from_args(&fixed_port), Some(17440));
    }

    #[test]
    fn script_directory_flags_parse_independent_roots() {
        let args = Args::try_parse_from([
            "tui",
            "--account",
            "acct",
            "--script-dir",
            "personal scripts 雪",
            "--script-bundle-dir",
            "shipped scripts",
        ])
        .expect("directory flags should parse");
        assert_eq!(
            args.script_dir,
            Some(std::path::PathBuf::from("personal scripts 雪"))
        );
        assert_eq!(
            args.script_bundle_dir,
            Some(std::path::PathBuf::from("shipped scripts"))
        );
    }

    #[test]
    fn run_flags_parse_and_seed_queued_script_startup() {
        let args = Args::try_parse_from([
            "tui",
            "--account",
            "acct",
            "--run",
            "fighter",
            "--run-args",
            "pick up loot",
        ])
        .expect("run args should parse");

        assert_eq!(args.run.as_deref(), Some("fighter"));
        assert_eq!(args.run_args.as_deref(), Some("pick up loot"));

        let queued = queued_script_startup_from_args(&args).expect("queued startup should exist");
        assert_eq!(queued.basename, "fighter");
        assert_eq!(queued.args, "pick up loot");
    }

    #[test]
    fn script_fetch_policy_defaults_to_localhost_9999() {
        let args = Args::try_parse_from(["tui", "--account", "acct"])
            .expect("default script fetch args should parse");

        let config = script_host_config_from_args(&args);

        assert_eq!(
            config.fetch_policy.allowed_hosts,
            vec![ScriptFetchAllowedHost::new("localhost", 9999)]
        );
        assert_eq!(
            config.fetch_policy.timeout_ms,
            ScriptFetchPolicy::DEFAULT_TIMEOUT_MS
        );
        assert_eq!(
            config.fetch_policy.max_response_bytes,
            ScriptFetchPolicy::DEFAULT_MAX_RESPONSE_BYTES
        );
    }

    #[test]
    fn script_fetch_policy_overrides_default_hosts_and_limits() {
        let args = Args::try_parse_from([
            "tui",
            "--account",
            "acct",
            "--script-fetch-allow-host",
            "https://example.com",
            "--script-fetch-allow-host",
            "localhost:8080",
            "--script-fetch-timeout-ms",
            "2500",
            "--script-fetch-max-response-bytes",
            "8192",
        ])
        .expect("script fetch override args should parse");

        let config = script_host_config_from_args(&args);

        assert_eq!(
            config.fetch_policy.allowed_hosts,
            vec![
                ScriptFetchAllowedHost::new("example.com", 443),
                ScriptFetchAllowedHost::new("localhost", 8080),
            ]
        );
        assert_eq!(config.fetch_policy.timeout_ms, 2500);
        assert_eq!(config.fetch_policy.max_response_bytes, 8192);
    }

    #[test]
    fn script_fetch_policy_accepts_http_scheme_with_default_port() {
        let args = Args::try_parse_from([
            "tui",
            "--account",
            "acct",
            "--script-fetch-allow-host",
            "http://example.org",
        ])
        .expect("http allow-host args should parse");

        let config = script_host_config_from_args(&args);

        assert_eq!(
            config.fetch_policy.allowed_hosts,
            vec![ScriptFetchAllowedHost::new("example.org", 80)]
        );
    }

    #[test]
    fn script_fetch_policy_accepts_https_ipv6_authority() {
        let args = Args::try_parse_from([
            "tui",
            "--account",
            "acct",
            "--script-fetch-allow-host",
            "https://[::1]:8443/path",
        ])
        .expect("ipv6 allow-host args should parse");

        let config = script_host_config_from_args(&args);

        assert_eq!(
            config.fetch_policy.allowed_hosts,
            vec![ScriptFetchAllowedHost::new("::1", 8443)]
        );
    }

    #[test]
    fn script_fetch_policy_rejects_url_user_info() {
        let args = Args::try_parse_from([
            "tui",
            "--account",
            "acct",
            "--script-fetch-allow-host",
            "https://user@example.org",
        ]);

        assert!(args.is_err());
    }

    #[test]
    fn retryable_pre_world_character_errors_are_classified_for_retry() {
        let outcome = process_bootstrap_event(
            ClientViewEvent::LifecycleChanged(holtburger_core::ClientLifecycleState::Exiting {
                outcome: holtburger_core::ClientExitOutcome {
                    cause: holtburger_core::ClientExitCause::ServerDisconnect,
                    failure: Some(holtburger_core::ConnectionFailure {
                        state: Some(ClientState::Connected),
                        cause: holtburger_core::ConnectionFailureCause::Character(
                            holtburger_core::CharacterErrorCode::Known(
                                CharacterError::LogonServerFull,
                            ),
                        ),
                    }),
                },
            }),
            &mut Some(ClientState::Connected),
            &mut None,
            &mut None,
        );

        assert!(matches!(
            outcome,
            Some(BootstrapEventOutcome::Failed(BootstrapFailure {
                retry: true,
                ..
            }))
        ));
    }

    #[test]
    fn fatal_pre_world_character_errors_do_not_retry() {
        let outcome = process_bootstrap_event(
            ClientViewEvent::LifecycleChanged(holtburger_core::ClientLifecycleState::Exiting {
                outcome: holtburger_core::ClientExitOutcome {
                    cause: holtburger_core::ClientExitCause::ServerDisconnect,
                    failure: Some(holtburger_core::ConnectionFailure {
                        state: Some(ClientState::Connected),
                        cause: holtburger_core::ConnectionFailureCause::Character(
                            holtburger_core::CharacterErrorCode::Known(
                                CharacterError::AccountInvalid,
                            ),
                        ),
                    }),
                },
            }),
            &mut Some(ClientState::Connected),
            &mut None,
            &mut None,
        );

        assert!(matches!(
            outcome,
            Some(BootstrapEventOutcome::Failed(BootstrapFailure {
                retry: false,
                ..
            }))
        ));
    }

    #[test]
    fn bootstrap_preserves_server_time_before_character_list() {
        let mut latest_status = Some(ClientState::Connected);
        let mut latest_world_name = Some("ACEmulator".to_string());
        let mut latest_server_time = None;

        let outcome = process_bootstrap_event(
            ClientViewEvent::ServerTimeUpdated { time: 1234.5 },
            &mut latest_status,
            &mut latest_world_name,
            &mut latest_server_time,
        );

        assert!(outcome.is_none());
        assert_eq!(latest_server_time, Some(1234.5));

        let outcome = process_bootstrap_event(
            ClientViewEvent::CharacterList(Vec::new()),
            &mut latest_status,
            &mut latest_world_name,
            &mut latest_server_time,
        );

        let Some(BootstrapEventOutcome::Ready { initial_events }) = outcome else {
            panic!("expected bootstrap ready outcome");
        };

        assert!(initial_events.iter().any(|event| matches!(
            event,
            ClientViewEvent::ServerTimeUpdated { time } if *time == 1234.5
        )));
    }

    #[tokio::test]
    async fn bootstrap_failure_joins_cancelled_authority_before_returning() {
        struct Retirement(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Retirement {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let retired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observer = retired.clone();
        let (started, ready) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let _retirement = Retirement(observer);
            started.send(()).unwrap();
            std::future::pending::<ClientTaskResult>().await
        });
        ready.await.unwrap();
        let failure = retire_bootstrap_attempt(
            task,
            BootstrapFailure {
                retry: true,
                message: "server full".into(),
            },
        )
        .await;
        assert!(failure.retry);
        assert!(retired.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn api_subcommand_parses_instances_guide_and_bare_default_without_account() {
        let bare = Args::try_parse_from(["tui", "api"]).unwrap();
        assert_eq!(
            bare.command
                .as_ref()
                .map(|CliSubcommand::Api(a)| ApiCliCommand::from(a)),
            Some(ApiCliCommand::Instances { json: false })
        );

        let bare_json = Args::try_parse_from(["tui", "api", "--json"]).unwrap();
        assert_eq!(
            bare_json
                .command
                .as_ref()
                .map(|CliSubcommand::Api(a)| ApiCliCommand::from(a)),
            Some(ApiCliCommand::Instances { json: true })
        );

        let instances_json = Args::try_parse_from(["tui", "api", "instances", "--json"]).unwrap();
        assert_eq!(
            instances_json
                .command
                .as_ref()
                .map(|CliSubcommand::Api(a)| ApiCliCommand::from(a)),
            Some(ApiCliCommand::Instances { json: true })
        );

        let json_before_subcommand =
            Args::try_parse_from(["tui", "api", "--json", "guide"]).unwrap();
        assert_eq!(
            json_before_subcommand
                .command
                .as_ref()
                .map(|CliSubcommand::Api(a)| ApiCliCommand::from(a)),
            Some(ApiCliCommand::Guide { json: true })
        );

        let guide = Args::try_parse_from(["tui", "api", "guide"]).unwrap();
        assert_eq!(
            guide
                .command
                .as_ref()
                .map(|CliSubcommand::Api(a)| ApiCliCommand::from(a)),
            Some(ApiCliCommand::Guide { json: false })
        );

        let help = Args::try_parse_from(["tui", "api", "--help"]).unwrap_err();
        assert_eq!(help.kind(), clap::error::ErrorKind::DisplayHelp);

        let missing_account = Args::try_parse_from(["tui"]).unwrap();
        assert!(resolve_session_account(&missing_account).is_err());
    }

    #[test]
    fn boot_ban_and_unknown_codes_do_not_enable_automatic_retry() {
        for cause in [
            holtburger_core::ConnectionFailureCause::AccountBoot(Some("password mismatch".into())),
            holtburger_core::ConnectionFailureCause::AccountBanned(
                holtburger_protocol::messages::AccountBannedData {
                    duration_seconds: 3600,
                    reason: None,
                },
            ),
            holtburger_core::ConnectionFailureCause::Character(
                holtburger_core::CharacterErrorCode::Unknown(0xfedc_ba98),
            ),
        ] {
            let outcome = holtburger_core::ClientExitOutcome {
                cause: holtburger_core::ClientExitCause::ServerDisconnect,
                failure: Some(holtburger_core::ConnectionFailure {
                    state: Some(ClientState::Connected),
                    cause,
                }),
            };
            let failure = classify_terminal_outcome(&outcome);
            assert!(!failure.retry);
            assert_eq!(failure.message, outcome.diagnostic());
        }
    }
}
