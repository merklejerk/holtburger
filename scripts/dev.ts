import { join } from "node:path";
import { constants } from "node:os";
import spawn from "cross-spawn";
import { commandLine, nonEmpty, runCli } from "./cli.ts";
import { ROOT } from "./io.ts";

/** Preserve terminal I/O, child exit status, and termination signals across platforms. */
async function launch(
  command: string,
  args: string[],
  env: NodeJS.ProcessEnv,
): Promise<void> {
  const child = spawn(command, args, {
    cwd: process.env.INIT_CWD ?? process.cwd(),
    env,
    stdio: "inherit",
  });
  const interrupt = () => {
    child.kill("SIGINT");
  };
  const terminate = () => {
    child.kill("SIGTERM");
  };
  process.on("SIGINT", interrupt);
  process.on("SIGTERM", terminate);
  try {
    await new Promise<void>((resolve, reject) => {
      child.once("error", reject);
      child.once("exit", (code, signal) => {
        if (signal !== null) {
          process.exitCode = 128 + constants.signals[signal];
        } else {
          process.exitCode = code ?? 1;
        }
        resolve();
      });
    });
  } finally {
    process.off("SIGINT", interrupt);
    process.off("SIGTERM", terminate);
  }
}

/** Development defaults preserve explicit environment values, including invalid empty values. */
function cliEnvironment(): NodeJS.ProcessEnv {
  return {
    ...process.env,
    HOLTBURGER_DEFAULT_CONTENT:
      process.env.HOLTBURGER_DEFAULT_CONTENT ?? join(ROOT, "local/content"),
    SCRIPT_DIR: process.env.SCRIPT_DIR ?? join(ROOT, "local/scripts"),
    SCRIPT_BUNDLE_DIR:
      process.env.SCRIPT_BUNDLE_DIR ??
      join(ROOT, "apps/holtburger-cli/scripts"),
  };
}

/** Consume leading/pre-separator --release for Rust launchers; forward everything else verbatim. */
function splitLauncherArgs(
  args: readonly string[],
  allowRelease: boolean,
): { release: boolean; forwarded: string[] } {
  let release = false;
  const forwarded: string[] = [];
  for (const [index, arg] of args.entries()) {
    if (arg === "--") {
      forwarded.push(...args.slice(index + 1));
      break;
    }
    if (allowRelease && arg === "--release") {
      release = true;
      continue;
    }
    forwarded.push(arg);
  }
  return { release, forwarded };
}

/** Mode-specific process assembly stays in the app package. */
async function launchElectron(
  mode: "client" | "explorer",
  release: boolean,
  args: string[],
): Promise<void> {
  await launch(
    "npm",
    [
      "--prefix",
      join(ROOT, "apps/holtburger-3d"),
      "run",
      `dev:${mode}${release ? ":release" : ""}`,
      "--",
      ...args,
    ],
    process.env,
  );
}

/** Dispatch known launcher targets directly so --help and app flags reach the target unchanged. */
async function dispatch(argv: readonly string[]): Promise<boolean> {
  const [command, ...rest] = argv;
  switch (command) {
    case "cli": {
      const { release, forwarded } = splitLauncherArgs(rest, true);
      await launch(
        "cargo",
        [
          "run",
          ...(release ? ["--release"] : []),
          "--manifest-path",
          join(ROOT, "Cargo.toml"),
          "-p",
          "holtburger-cli",
          "--bin",
          "tui",
          "--",
          ...forwarded,
        ],
        cliEnvironment(),
      );
      return true;
    }
    case "tool": {
      const [binary, ...toolArgs] = rest;
      if (binary === undefined || binary === "--help") return false;
      const { release, forwarded } = splitLauncherArgs(toolArgs, true);
      await launch(
        "cargo",
        [
          "run",
          ...(release ? ["--release"] : []),
          "--manifest-path",
          join(ROOT, "Cargo.toml"),
          "-p",
          "holtburger-tools",
          "--bin",
          nonEmpty(binary),
          "--",
          ...forwarded,
        ],
        process.env,
      );
      return true;
    }
    case "client":
    case "explorer": {
      const { release, forwarded } = splitLauncherArgs(rest, true);
      await launchElectron(command, release, forwarded);
      return true;
    }
    case "site": {
      const { forwarded } = splitLauncherArgs(rest, false);
      await launch(
        "npm",
        ["--prefix", join(ROOT, "site"), "run", "dev", "--", ...forwarded],
        process.env,
      );
      return true;
    }
    default:
      return false;
  }
}

try {
  const handled = await dispatch(process.argv.slice(2));
  if (!handled) {
    await runCli(
      commandLine("node scripts/dev.ts")
        .command("cli [args..]", "Build and launch the terminal client")
        .command(
          "tool <binary> [args..]",
          "Build and run a repository CLI tool",
          (builder) =>
            builder.positional("binary", {
              type: "string",
              coerce: nonEmpty,
              describe: "Binary name from the holtburger-tools Cargo package",
              demandOption: true,
            }),
        )
        .command("client [args..]", "Build and launch the 3D client")
        .command(
          "explorer [args..]",
          "Build and launch the offline 3D explorer",
        )
        .command("site [args..]", "Start the website development server")
        .demandCommand(1)
        .epilog(
          "Subcommand arguments (including --help) are forwarded unchanged to the target. Pass --release before -- for optimized Rust builds.",
        ),
    );
  }
} catch (error) {
  console.error(error instanceof Error ? error.message : String(error));
  process.exitCode = 1;
}
