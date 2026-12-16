//! Framed stdio entry point for the Electron sidecar and one-shot Live API CLI discovery.

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("api") {
        let parsed = match holtburger_live_api::parse_api_cli_args(&args[1..]) {
            Ok(parsed) => parsed,
            Err(error) => {
                eprintln!("holtburger-3d api argument error: {error:#}");
                std::process::exit(2);
            }
        };
        let output = match parsed {
            holtburger_live_api::ParsedApiCli::Help => {
                holtburger_live_api::format_api_cli_help("holtburger-3d")
            }
            holtburger_live_api::ParsedApiCli::Run(command) => {
                match holtburger_live_api::render_default_api_cli_command(command).await {
                    Ok(output) => output,
                    Err(error) => {
                        eprintln!("holtburger-3d api failed: {error:#}");
                        std::process::exit(1);
                    }
                }
            }
        };
        print!("{output}");
        return;
    }

    if args.first().map(String::as_str) == Some("overlay") {
        match holtburger_3d_host::overlay_cli::run_overlay_cli(&args[1..]) {
            Ok(output) => {
                print!("{output}");
                return;
            }
            Err(error) => {
                eprintln!("holtburger-3d overlay failed: {error:#}");
                std::process::exit(1);
            }
        }
    }

    // The framed sidecar protocol owns stdout; runtime diagnostics belong on stderr.
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn"))
        .target(env_logger::Target::Stderr)
        .init();
    holtburger_3d_host::process_qos::disable_process_power_throttling();
    let launch = match holtburger_3d_host::host_mode::HostLaunch::parse(args) {
        Ok(mode) => mode,
        Err(error) => {
            eprintln!("holtburger-3d-host argument error: {error:#}");
            std::process::exit(2);
        }
    };
    if let Err(error) = holtburger_3d_host::protocol::run_stdio(launch).await {
        eprintln!("holtburger-3d-host failed: {error:#}");
        std::process::exit(1);
    }
}
