import {
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { commandLine, requiredString, runCli, scalarChoice } from "../cli.ts";
import { z } from "zod";
import {
  ROOT,
  readJson,
  run,
  sha256,
  digestSchema,
  writeJson,
  type Runner,
} from "../io.ts";
import { github, REPOSITORY, type GitHub } from "../github.ts";
import { readZip } from "./archives.ts";
import { PRODUCTS } from "./contracts.ts";

/** The generated CLI installation admits exactly this pair of content files. */
export const CONTENT_FILES = ["bootstrap.hba", "navigation.hnav"] as const;
/** HNAV header contract checked during staging; the runtime owns complete decoding. */
export const NAVIGATION_FORMAT_VERSION = 6;
/** Eight-byte magic, two u32 values and a u64 payload location. */
export const NAVIGATION_HEADER_SIZE = 24;
/** Admitted pair, keeping filenames and payloads in one contract. */
export type ContentComponents = Record<(typeof CONTENT_FILES)[number], Buffer>;

/** The 3D Explorer release bundles exactly one compiled ACE weenie catalog. */
export const EXPLORER_CONTENT_FILES = ["weenies.hwc"] as const;
/** HWC header magic checked during staging; the runtime owns complete decoding. */
export const WEENIE_CATALOG_MAGIC = Buffer.from([
  0x48, 0x42, 0x57, 0x43, 0x41, 0x54, 0x00, 0x1a,
]);
/** HWC format version checked during staging; must match holtburger-weenie-catalog. */
export const WEENIE_CATALOG_FORMAT_VERSION = 11;
/** Fixed 64-byte HWC binary header size. */
export const WEENIE_CATALOG_HEADER_SIZE = 64;
/** Admitted Explorer catalog payload keyed by canonical filename. */
export type ExplorerContentComponents = Record<
  (typeof EXPLORER_CONTENT_FILES)[number],
  Buffer
>;

/** The creature weaknesses artifact bundles exactly one JSON lookup table. */
export const CREATURE_WEAKNESSES_FILES = ["creature-weaknesses.json"] as const;
/** Current schema version checked during staging; consumers validate detailed entries. */
export const CREATURE_WEAKNESSES_SCHEMA_VERSION = 1;
/** Admitted creature weaknesses payload keyed by canonical filename. */
export type CreatureWeaknessesComponents = Record<
  (typeof CREATURE_WEAKNESSES_FILES)[number],
  Buffer
>;
/** All pinned content artifact families supported by `content:fetch`, `content:stage`, `content:pin`, and `content:publish`. */
export const CONTENT_FAMILIES = [...PRODUCTS, "weaknesses"] as const;
export type ContentFamily = (typeof CONTENT_FAMILIES)[number];

/** Public, non-latest GitHub prerelease that stores immutable pinned content assets. */
export const CONTENT_RELEASE_TAG = "content-alpha-df24573f24e4ca46";

/** Descriptor path relative to repository root for each pinned content family. */
export const CONTENT_DESCRIPTOR_PATHS: Readonly<Record<ContentFamily, string>> =
  {
    cli: ".github/cli-content.json",
    "3d": ".github/explorer-content.json",
    weaknesses: ".github/creature-weaknesses.json",
  };

/** Minimal GitHub release metadata needed to upload and verify frozen content assets. */
const contentReleaseSchema = z.object({
  draft: z.boolean(),
  assets: z.array(
    z.object({
      name: z.string(),
      url: z.string(),
      digest: z.string().nullable(),
    }),
  ),
});

/** Only this repository's pinned GitHub asset endpoints may receive credentials. */
export const contentDescriptor = z.object({
  url: z.string().refine((url) => {
    const prefix = `https://api.github.com/repos/${REPOSITORY}/releases/assets/`;
    return url.startsWith(prefix) && /^[0-9]+$/.test(url.slice(prefix.length));
  }),
  sha256: digestSchema,
});

/** Check CLI format admission facts without duplicating runtime content codecs. */
export function validateComponents(parts: ContentComponents): void {
  if (!parts["bootstrap.hba"].subarray(0, 4).equals(Buffer.from("HBA\0")))
    throw new Error("CLI bootstrap payload has no HBA header");
  const nav = parts["navigation.hnav"];
  if (nav.length < NAVIGATION_HEADER_SIZE)
    throw new Error("CLI navigation header is truncated");
  if (!nav.subarray(0, 8).equals(Buffer.from("HLTBNAV\0")))
    throw new Error("CLI navigation payload has no navigation header");
  if (nav.readUInt32LE(8) !== NAVIGATION_FORMAT_VERSION)
    throw new Error(
      `Unsupported CLI navigation format: ${nav.readUInt32LE(8)}`,
    );
}

/** Check Explorer weenie catalog header invariants without duplicating the Rust codec. */
export function validateExplorerComponents(
  parts: ExplorerContentComponents,
): void {
  const catalog = parts["weenies.hwc"];
  if (catalog.length < WEENIE_CATALOG_HEADER_SIZE)
    throw new Error("Explorer weenie catalog header is truncated");
  if (!catalog.subarray(0, 8).equals(WEENIE_CATALOG_MAGIC))
    throw new Error("Explorer weenie catalog payload has no HBWCAT header");
  const version = catalog.readUInt32LE(8);
  if (version !== WEENIE_CATALOG_FORMAT_VERSION)
    throw new Error(`Unsupported Explorer weenie catalog format: ${version}`);
  const headerLength = catalog.readUInt32LE(12);
  if (headerLength !== WEENIE_CATALOG_HEADER_SIZE)
    throw new Error(
      `Unsupported Explorer weenie catalog header length: ${headerLength}`,
    );
  if (
    !catalog.subarray(20, 24).equals(Buffer.alloc(4)) ||
    !catalog.subarray(56, 64).equals(Buffer.alloc(8))
  )
    throw new Error(
      "Explorer weenie catalog reserved header bytes are nonzero",
    );
}

/** Check creature weaknesses JSON top-level contract without duplicating full runtime validation. */
export function validateCreatureWeaknessesComponents(
  parts: CreatureWeaknessesComponents,
): void {
  let parsed: unknown;
  try {
    parsed = JSON.parse(parts["creature-weaknesses.json"].toString("utf8"));
  } catch (error) {
    throw new Error(
      `Creature weaknesses payload is not valid JSON: ${error instanceof Error ? error.message : String(error)}`,
      { cause: error },
    );
  }
  const envelope = z
    .object({
      schemaVersion: z.number().int(),
      profiles: z.array(z.unknown()),
      types: z.record(z.string(), z.unknown()),
      wcids: z.record(z.string(), z.unknown()),
    })
    .safeParse(parsed);
  if (!envelope.success)
    throw new Error("Creature weaknesses payload is missing required sections");
  if (envelope.data.schemaVersion !== CREATURE_WEAKNESSES_SCHEMA_VERSION)
    throw new Error(
      `Unsupported creature weaknesses schema version: ${envelope.data.schemaVersion}`,
    );
  if (envelope.data.profiles.length === 0)
    throw new Error("Creature weaknesses payload has no damage profiles");
  if (Object.keys(envelope.data.wcids).length === 0)
    throw new Error("Creature weaknesses payload has no WCID entries");
}

/** Verify pinned ZIP bytes and admit exact regular-file members before format checks. */
async function extractExactArchive<Name extends string>(
  label: string,
  expectedNames: readonly Name[],
  data: Buffer,
  expectedSha256: string,
): Promise<Record<Name, Buffer>> {
  if (sha256(data) !== expectedSha256)
    throw new Error(`${label} content ZIP SHA-256 mismatch`);
  const entries = await readZip(data);
  const names = entries.map((entry) => entry.name);
  if (
    names.length !== expectedNames.length ||
    new Set(names).size !== expectedNames.length ||
    expectedNames.some((name) => !names.includes(name)) ||
    entries.some((entry) => entry.kind !== "file")
  )
    throw new Error(
      `${label} content must contain exactly ${expectedNames.join(" and ")}`,
    );
  const entriesByName = new Map(
    entries.flatMap((entry) =>
      entry.kind === "file" ? [[entry.name, entry.data] as const] : [],
    ),
  );
  return Object.fromEntries(
    expectedNames.map((name) => [name, entriesByName.get(name)]),
  ) as Record<Name, Buffer>;
}

/** Write verified payloads and their pinned archive receipt without replacing existing files or symlinks. */
function stageFiles(
  label: string,
  files: Readonly<Record<string, Buffer>>,
  output: string,
): void {
  for (const name of Object.keys(files))
    if (lstatSync(join(output, name), { throwIfNoEntry: false }) !== undefined)
      throw new Error(`Refusing to replace existing ${label} content: ${name}`);
  mkdirSync(output, { recursive: true });
  for (const [name, bytes] of Object.entries(files))
    writeFileSync(join(output, name), bytes, { flag: "wx" });
}

/** Compare extracted files against the pinned ZIP retained during staging. */
async function verifyStagedArchive<Name extends string>(
  label: string,
  archiveName: string,
  expectedNames: readonly Name[],
  readArchive: (
    data: Buffer,
    expected: string,
  ) => Promise<Record<Name, Buffer>>,
  directory: string,
  expected: string,
): Promise<void> {
  const parts = await readArchive(
    readFileSync(join(directory, archiveName)),
    expected,
  );
  for (const name of expectedNames)
    if (!readFileSync(join(directory, name)).equals(parts[name]))
      throw new Error(`Staged ${label} ${name} differs from the pinned ZIP`);
}

/** Fetch only after admitting the complete descriptor, keeping auth in GitHub CLI. */
async function fetchPinnedContent(
  label: string,
  unpack: (data: Buffer, expected: string, output: string) => Promise<void>,
  descriptor: unknown,
  output: string,
  api: GitHub,
): Promise<void> {
  const pinned = contentDescriptor.parse(descriptor);
  const bytes = api([
    pinned.url,
    "--header",
    "Accept: application/octet-stream",
  ]);
  await unpack(bytes, pinned.sha256, output);
  console.log(`Verified ${label} content: ${pinned.sha256}`);
}

/** Verify pinned CLI bytes before decoding exact regular-file members, including duplicate checks. */
export async function archiveComponents(
  data: Buffer,
  expected: string,
): Promise<ContentComponents> {
  const components = await extractExactArchive(
    "CLI",
    CONTENT_FILES,
    data,
    expected,
  );
  validateComponents(components);
  return components;
}

/** Verify pinned Explorer bytes before admitting the exact compiled weenie catalog member. */
export async function explorerArchiveComponents(
  data: Buffer,
  expected: string,
): Promise<ExplorerContentComponents> {
  const components = await extractExactArchive(
    "Explorer",
    EXPLORER_CONTENT_FILES,
    data,
    expected,
  );
  validateExplorerComponents(components);
  return components;
}

/** Verify pinned creature weaknesses bytes before admitting the exact JSON member. */
export async function creatureWeaknessesArchiveComponents(
  data: Buffer,
  expected: string,
): Promise<CreatureWeaknessesComponents> {
  const components = await extractExactArchive(
    "Creature weaknesses",
    CREATURE_WEAKNESSES_FILES,
    data,
    expected,
  );
  validateCreatureWeaknessesComponents(components);
  return components;
}

/** Stage the CLI pair and original receipt without overwriting files or broken symlinks. */
export async function unpackContent(
  data: Buffer,
  expected: string,
  output: string,
): Promise<void> {
  const components = await archiveComponents(data, expected);
  stageFiles("CLI", { ...components, "cli-content.zip": data }, output);
}

/** Stage the Explorer catalog and original receipt without overwriting files or broken symlinks. */
export async function unpackExplorerContent(
  data: Buffer,
  expected: string,
  output: string,
): Promise<void> {
  const components = await explorerArchiveComponents(data, expected);
  stageFiles(
    "Explorer",
    { ...components, "explorer-content.zip": data },
    output,
  );
}

/** Stage the creature weaknesses JSON and original receipt without overwriting files or broken symlinks. */
export async function unpackCreatureWeaknessesContent(
  data: Buffer,
  expected: string,
  output: string,
): Promise<void> {
  const components = await creatureWeaknessesArchiveComponents(data, expected);
  stageFiles(
    "Creature weaknesses",
    { ...components, "creature-weaknesses.zip": data },
    output,
  );
}

/** Bind extracted CLI files to the original pinned ZIP retained during staging. */
export async function verifyStagedContent(
  directory: string,
  expected: string,
): Promise<void> {
  await verifyStagedArchive(
    "CLI",
    "cli-content.zip",
    CONTENT_FILES,
    archiveComponents,
    directory,
    expected,
  );
}

/** Bind extracted Explorer catalog bytes to the original pinned ZIP retained during staging. */
export async function verifyStagedExplorerContent(
  directory: string,
  expected: string,
): Promise<void> {
  await verifyStagedArchive(
    "Explorer",
    "explorer-content.zip",
    EXPLORER_CONTENT_FILES,
    explorerArchiveComponents,
    directory,
    expected,
  );
}

/** Bind extracted creature weaknesses JSON bytes to the original pinned ZIP retained during staging. */
export async function verifyStagedCreatureWeaknessesContent(
  directory: string,
  expected: string,
): Promise<void> {
  await verifyStagedArchive(
    "Creature weaknesses",
    "creature-weaknesses.zip",
    CREATURE_WEAKNESSES_FILES,
    creatureWeaknessesArchiveComponents,
    directory,
    expected,
  );
}

/** Fetch only after admitting the complete CLI descriptor, keeping auth in GitHub CLI. */
export async function fetchContent(
  descriptor: unknown,
  output: string,
  api: GitHub,
): Promise<void> {
  await fetchPinnedContent("CLI", unpackContent, descriptor, output, api);
}

/** Fetch only after admitting the complete Explorer descriptor, keeping auth in GitHub CLI. */
export async function fetchExplorerContent(
  descriptor: unknown,
  output: string,
  api: GitHub,
): Promise<void> {
  await fetchPinnedContent(
    "Explorer",
    unpackExplorerContent,
    descriptor,
    output,
    api,
  );
}

/** Fetch only after admitting the complete creature weaknesses descriptor, keeping auth in GitHub CLI. */
export async function fetchCreatureWeaknessesContent(
  descriptor: unknown,
  output: string,
  api: GitHub,
): Promise<void> {
  await fetchPinnedContent(
    "Creature weaknesses",
    unpackCreatureWeaknessesContent,
    descriptor,
    output,
    api,
  );
}

/** One dispatch table binds each pinned content family to its descriptor, validator, and stager. */
const CONTENT_FAMILY_HANDLERS: Readonly<
  Record<
    ContentFamily,
    {
      readonly label: string;
      readonly assetPrefix: string;
      readonly descriptorPath: string;
      readonly verifyArchive: (
        data: Buffer,
        expected: string,
      ) => Promise<unknown>;
      readonly unpack: (
        data: Buffer,
        expected: string,
        output: string,
      ) => Promise<void>;
      readonly fetch: (
        descriptor: unknown,
        output: string,
        api: GitHub,
      ) => Promise<void>;
    }
  >
> = {
  cli: {
    label: "CLI",
    assetPrefix: "cli-content",
    descriptorPath: CONTENT_DESCRIPTOR_PATHS.cli,
    verifyArchive: archiveComponents,
    unpack: unpackContent,
    fetch: fetchContent,
  },
  "3d": {
    label: "Explorer",
    assetPrefix: "explorer-content",
    descriptorPath: CONTENT_DESCRIPTOR_PATHS["3d"],
    verifyArchive: explorerArchiveComponents,
    unpack: unpackExplorerContent,
    fetch: fetchExplorerContent,
  },
  weaknesses: {
    label: "Creature weaknesses",
    assetPrefix: "creature-weaknesses",
    descriptorPath: CONTENT_DESCRIPTOR_PATHS.weaknesses,
    verifyArchive: creatureWeaknessesArchiveComponents,
    unpack: unpackCreatureWeaknessesContent,
    fetch: fetchCreatureWeaknessesContent,
  },
};

/** Validate and persist a pinned content descriptor for the selected family. */
function writeContentPin(
  root: string,
  family: ContentFamily,
  url: string,
  digestHex: string,
): { path: string; url: string; sha256: string } {
  const descriptor = contentDescriptor.parse({ url, sha256: digestHex });
  const descriptorPath = join(root, CONTENT_DESCRIPTOR_PATHS[family]);
  writeJson(descriptorPath, descriptor);
  return { path: descriptorPath, ...descriptor };
}

/** Read the public content prerelease metadata and refuse draft releases unreadable by CI. */
function readContentRelease(tag: string, api: GitHub) {
  const release = contentReleaseSchema.parse(
    JSON.parse(
      api([`repos/${REPOSITORY}/releases/tags/${tag}`]).toString("utf8"),
    ),
  );
  if (release.draft)
    throw new Error(
      `Content release ${tag} is a draft; CI tokens require a published prerelease`,
    );
  return release;
}

/** Verify a local ZIP archive against its content family contract and update its pinned descriptor. */
export async function updateContentPin(
  root: string,
  family: ContentFamily,
  archivePath: string,
  url: string,
): Promise<{ path: string; url: string; sha256: string }> {
  const handler = CONTENT_FAMILY_HANDLERS[family];
  const bytes = readFileSync(archivePath);
  const digestHex = sha256(bytes);
  await handler.verifyArchive(bytes, digestHex);
  return writeContentPin(root, family, url, digestHex);
}

/** Validate a generated content ZIP, upload it under a content-hashed name, and update its pin. */
export async function publishContent(
  root: string,
  family: ContentFamily,
  archivePath: string,
  api: GitHub,
  command: Runner,
  tag: string = CONTENT_RELEASE_TAG,
): Promise<{
  path: string;
  url: string;
  sha256: string;
  assetName: string;
  uploaded: boolean;
}> {
  const handler = CONTENT_FAMILY_HANDLERS[family];
  const bytes = readFileSync(archivePath);
  const digestHex = sha256(bytes);
  await handler.verifyArchive(bytes, digestHex);

  const assetName = `${handler.assetPrefix}-${digestHex.slice(0, 16)}.zip`;
  const expectedDigest = `sha256:${digestHex}`;
  const existing = readContentRelease(tag, api).assets.find(
    (asset) => asset.name === assetName,
  );
  if (existing !== undefined) {
    if (existing.digest !== expectedDigest)
      throw new Error(
        `Refusing to overwrite existing content asset with different bytes: ${assetName}`,
      );
    const pinned = writeContentPin(root, family, existing.url, digestHex);
    return { ...pinned, assetName, uploaded: false };
  }

  const stageDir = mkdtempSync(join(tmpdir(), "holtburger-content-upload-"));
  try {
    const stagedArchive = join(stageDir, assetName);
    writeFileSync(stagedArchive, bytes, { flag: "wx" });
    command(
      "gh",
      ["release", "upload", tag, stagedArchive, "--repo", REPOSITORY],
      root,
    );
  } finally {
    rmSync(stageDir, { recursive: true, force: true });
  }

  const uploadedAsset = readContentRelease(tag, api).assets.find(
    (asset) => asset.name === assetName,
  );
  if (uploadedAsset === undefined)
    throw new Error(
      `Uploaded content asset ${assetName} was not found on release ${tag}`,
    );
  if (uploadedAsset.digest !== expectedDigest)
    throw new Error(
      `Uploaded content asset ${assetName} digest mismatch: expected ${expectedDigest}, got ${uploadedAsset.digest ?? "none"}`,
    );
  const pinned = writeContentPin(root, family, uploadedAsset.url, digestHex);
  return { ...pinned, assetName, uploaded: true };
}

if (import.meta.main) {
  await runCli(
    commandLine("node scripts/release/content.ts")
      .command(
        "fetch <output>",
        "Download and verify a pinned content archive",
        (builder) =>
          builder
            .usage("npm run content:fetch -- <output>")
            .positional("output", {
              ...requiredString,
              describe: "New content destination directory",
            })
            .option("product", {
              ...scalarChoice(CONTENT_FAMILIES),
              default: "cli" as const,
              describe: "Content descriptor family to fetch",
            }),
        async (args) => {
          const handler = CONTENT_FAMILY_HANDLERS[args.product];
          await handler.fetch(
            readJson(join(ROOT, handler.descriptorPath)),
            args.output,
            github,
          );
        },
      )
      .command(
        "stage <archive>",
        "Verify and unpack an explicit content archive",
        (builder) =>
          builder
            .usage("npm run content:stage -- <archive>")
            .positional("archive", {
              ...requiredString,
              describe: "Input ZIP archive",
            })
            .option("product", {
              ...scalarChoice(CONTENT_FAMILIES),
              default: "cli" as const,
              describe: "Content family contract to verify",
            })
            .option("sha256", {
              ...requiredString,
              describe: "Expected archive SHA-256",
              coerce: (value) => digestSchema.parse(value),
            })
            .option("output", {
              ...requiredString,
              describe: "New content destination directory",
            }),
        async (args) => {
          const handler = CONTENT_FAMILY_HANDLERS[args.product];
          await handler.unpack(
            readFileSync(args.archive),
            args.sha256,
            args.output,
          );
          console.log(`Verified ${handler.label} content: ${args.sha256}`);
        },
      )
      .command(
        "pin <archive>",
        "Validate a generated content ZIP and update its pinned GitHub asset descriptor",
        (builder) =>
          builder
            .usage(
              "npm run content:pin -- --product <family> --url <asset-url> <archive>",
            )
            .positional("archive", {
              ...requiredString,
              describe: "Generated ZIP archive to verify and hash",
            })
            .option("product", {
              ...scalarChoice(CONTENT_FAMILIES),
              demandOption: true,
              describe: "Content family descriptor to update",
            })
            .option("url", {
              ...requiredString,
              describe: "Approved GitHub release asset API URL",
            }),
        async (args) => {
          const updated = await updateContentPin(
            ROOT,
            args.product,
            args.archive,
            args.url,
          );
          console.log(
            `Pinned ${args.product} content (${updated.sha256}) in ${CONTENT_DESCRIPTOR_PATHS[args.product]}`,
          );
        },
      )
      .command(
        "publish <archive>",
        "Validate a generated content ZIP, upload it to the content prerelease, and update its pin",
        (builder) =>
          builder
            .usage("npm run content:publish -- --product <family> <archive>")
            .positional("archive", {
              ...requiredString,
              describe: "Generated ZIP archive to validate, upload, and pin",
            })
            .option("product", {
              ...scalarChoice(CONTENT_FAMILIES),
              demandOption: true,
              describe: "Content family to publish and pin",
            })
            .option("tag", {
              ...requiredString,
              default: CONTENT_RELEASE_TAG,
              describe: "Published GitHub content prerelease tag",
            }),
        async (args) => {
          const result = await publishContent(
            ROOT,
            args.product,
            args.archive,
            github,
            run,
            args.tag,
          );
          const action = result.uploaded
            ? "Uploaded and pinned"
            : "Reused and pinned";
          console.log(
            `${action} ${result.assetName} (${result.sha256}) in ${CONTENT_DESCRIPTOR_PATHS[args.product]}`,
          );
        },
      )
      .demandCommand(1),
  );
}
