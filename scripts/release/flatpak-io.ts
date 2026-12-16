import { copyFileSync, mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { commandLine, scalarChoice, runCli } from "../cli.ts";
import { z } from "zod";
import { ROOT, readJson, run, type Runner } from "../io.ts";

/** Electron v44's FileChooser implementation requires portal version 3. */
export const MIN_FILE_CHOOSER_PORTAL_VERSION = 3;

/** Always revoke the document grant after checking the 3D application's sandbox. */
export function probe3dPortal(
  root: string,
  inputs: string,
  command: Runner,
): void {
  const { id } = z
    .object({ id: z.string() })
    .parse(
      readJson(
        join(root, ".github/flatpak/io.github.merklejerk.holtburger-3d.json"),
      ),
    );
  const { data: version } = z
    .object({ data: z.number().int() })
    .parse(
      JSON.parse(
        command(
          "busctl",
          [
            "--user",
            "--json=short",
            "get-property",
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.FileChooser",
            "version",
          ],
          root,
        ),
      ),
    );
  if (version < MIN_FILE_CHOOSER_PORTAL_VERSION)
    throw new Error(
      `FileChooser portal version ${version} is below Electron's required version`,
    );
  const portal = command(
    "flatpak",
    ["document-export", "--unique", "--allow-read", `--app=${id}`, inputs],
    root,
  ).trim();
  if (portal.length === 0)
    throw new Error("Document export returned no portal path");
  try {
    command(
      "flatpak",
      [
        "run",
        "--user",
        "--command=sh",
        id,
        "-c",
        'test ! -r "$1/client_portal.dat" && test -r "$2/client_portal.dat" && test ! -w "$2/client_portal.dat"',
        "portal-probe",
        inputs,
        portal,
      ],
      root,
    );
    console.log(
      JSON.stringify({
        probe: "flatpak-3d-portal-io",
        portalReadOnly: true,
        fileChooserVersion: version,
      }),
    );
  } finally {
    command(
      "flatpak",
      ["document-unexport", "--doc-id", basename(dirname(portal))],
      root,
    );
  }
}

if (import.meta.main) {
  await runCli(
    commandLine("npm run probe:flatpak-io --").command(
      "$0",
      "Probe installed 3D Flatpak file portal I/O contract",
      (builder) =>
        builder.option("product", {
          ...scalarChoice(["3d"] as const),
          demandOption: true,
          describe: "Installed product to probe",
        }),
      () => {
        const temporary = mkdtempSync(join(tmpdir(), "holtburger-flatpak-io-"));
        try {
          const inputs = join(temporary, "retail inputs 雪");
          mkdirSync(inputs);
          copyFileSync(
            join(ROOT, "scripts/fixtures/content/minimal-content.dat.fixture"),
            join(inputs, "client_portal.dat"),
          );
          probe3dPortal(ROOT, inputs, run);
        } finally {
          rmSync(temporary, { recursive: true, force: true });
        }
      },
    ),
  );
}
