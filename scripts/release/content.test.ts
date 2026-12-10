import assert from "node:assert/strict";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test, type TestContext } from "node:test";
import { sha256 } from "../io.ts";
import {
  archiveBundle,
  extractBundle,
  readZip,
  writeZip,
  type ArchiveEntry,
} from "./archives.ts";
import {
  archiveComponents,
  CONTENT_FILES,
  CONTENT_RELEASE_TAG,
  contentDescriptor,
  CREATURE_WEAKNESSES_FILES,
  CREATURE_WEAKNESSES_SCHEMA_VERSION,
  creatureWeaknessesArchiveComponents,
  EXPLORER_CONTENT_FILES,
  explorerArchiveComponents,
  fetchContent,
  fetchCreatureWeaknessesContent,
  fetchExplorerContent,
  NAVIGATION_FORMAT_VERSION,
  NAVIGATION_HEADER_SIZE,
  publishContent,
  unpackContent,
  unpackCreatureWeaknessesContent,
  unpackExplorerContent,
  updateContentPin,
  validateComponents,
  validateCreatureWeaknessesComponents,
  validateExplorerComponents,
  verifyStagedContent,
  verifyStagedCreatureWeaknessesContent,
  verifyStagedExplorerContent,
  WEENIE_CATALOG_FORMAT_VERSION,
  WEENIE_CATALOG_HEADER_SIZE,
  WEENIE_CATALOG_MAGIC,
  type ContentComponents,
  type CreatureWeaknessesComponents,
  type ExplorerContentComponents,
} from "./content.ts";

/** Synthetic content shares only its runtime header constants with the staging code. */
function components(): ContentComponents {
  const navigation = Buffer.alloc(NAVIGATION_HEADER_SIZE);
  navigation.write("HLTBNAV\0");
  navigation.writeUInt32LE(NAVIGATION_FORMAT_VERSION, 8);
  navigation.writeBigUInt64LE(BigInt(NAVIGATION_HEADER_SIZE), 16);
  return {
    "bootstrap.hba": Buffer.from("HBA\0synthetic bootstrap"),
    "navigation.hnav": navigation,
  };
}

/** Synthetic Explorer catalog matches only the checked header invariants. */
function explorerComponents(): ExplorerContentComponents {
  const catalog = Buffer.alloc(WEENIE_CATALOG_HEADER_SIZE);
  WEENIE_CATALOG_MAGIC.copy(catalog, 0);
  catalog.writeUInt32LE(WEENIE_CATALOG_FORMAT_VERSION, 8);
  catalog.writeUInt32LE(WEENIE_CATALOG_HEADER_SIZE, 12);
  return { "weenies.hwc": catalog };
}

/** Owned scratch space is removed even when an archive or native check fails. */
function scratch(t: TestContext): string {
  const root = mkdtempSync(join(tmpdir(), "holtburger-content-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  return root;
}

/** Construct input with a real ZIP library; no staging implementation is used as an oracle. */
async function contentZip(
  root: string,
  extra: readonly ArchiveEntry[] = [],
): Promise<Buffer> {
  const path = join(root, "input.zip");
  await writeZip(
    [
      ...Object.entries(components()).map(([name, data]) => ({
        name,
        data,
        kind: "file" as const,
        mode: 0o100644,
      })),
      ...extra,
    ],
    path,
  );
  return readFileSync(path);
}

test("content download credentials are confined to the pinned repository asset URL", () => {
  const sha256 = "a".repeat(64);
  contentDescriptor.parse({
    url: "https://api.github.com/repos/merklejerk/holtburger/releases/assets/123",
    sha256,
  });
  for (const url of [
    undefined,
    "https://example.invalid/releases/assets/123",
    "https://api.github.com/repos/another/repo/releases/assets/123",
    "https://api.github.com/repos/merklejerk/holtburger/releases/assets/123/extra",
  ])
    assert.throws(() => contentDescriptor.parse({ url, sha256 }));
});

test("pinned pair and original ZIP are preserved and later byte substitution is rejected", async (t) => {
  const root = scratch(t);
  const input = await contentZip(root);
  const hash = sha256(input);
  const output = join(root, "content");
  await unpackContent(input, hash, output);
  await verifyStagedContent(output, hash);
  assert.deepEqual(readFileSync(join(output, "cli-content.zip")), input);
  for (const name of CONTENT_FILES)
    assert.deepEqual(readFileSync(join(output, name)), components()[name]);
  writeFileSync(join(output, "navigation.hnav"), "substituted");
  await assert.rejects(
    verifyStagedContent(output, hash),
    /navigation.hnav differs/,
  );
});

test("bad digest and extra or duplicate members never create content output", async (t) => {
  const root = scratch(t);
  const input = await contentZip(root);
  const output = join(root, "content");
  await assert.rejects(
    unpackContent(input, "0".repeat(64), output),
    /ZIP SHA-256 mismatch/,
  );
  assert.equal(existsSync(output), false);
  for (const name of [
    "content/bootstrap.hba",
    "unneeded.hba",
    "bootstrap.hba",
  ]) {
    const bytes = await contentZip(root, [
      { kind: "file", name, mode: 0o100644, data: Buffer.from("extra") },
    ]);
    await assert.rejects(
      archiveComponents(bytes, sha256(bytes)),
      /must contain exactly/,
    );
  }
});

test("format admission rejects each malformed content header", () => {
  const invalidVersion = components()["navigation.hnav"];
  invalidVersion.writeUInt32LE(NAVIGATION_FORMAT_VERSION + 1, 8);
  for (const [name, payload, error] of [
    ["bootstrap.hba", Buffer.from("invalid"), /HBA header/],
    ["navigation.hnav", Buffer.alloc(0), /truncated/],
    [
      "navigation.hnav",
      Buffer.alloc(NAVIGATION_HEADER_SIZE),
      /navigation header/,
    ],
    ["navigation.hnav", invalidVersion, /Unsupported CLI navigation format/],
  ] as const) {
    const parts = components();
    parts[name] = payload;
    assert.throws(() => validateComponents(parts), error);
  }
});

test("staging refuses existing companions including broken symbolic links", async (t) => {
  const root = scratch(t);
  const input = await contentZip(root);
  const output = join(root, "content");
  mkdirSync(output);
  symlinkSync("missing", join(output, "bootstrap.hba"));
  await assert.rejects(
    unpackContent(input, sha256(input), output),
    /Refusing to replace/,
  );
  assert.equal(existsSync(join(output, "navigation.hnav")), false);
});

test("native ZIP framework links and TAR executable modes survive a round trip", async (t) => {
  const root = scratch(t);
  const source = join(root, "bundle");
  mkdirSync(join(source, "Versions/A"), { recursive: true });
  writeFileSync(join(source, "Versions/A/program"), "synthetic executable", {
    mode: 0o755,
  });
  symlinkSync("A", join(source, "Versions/Current"), "dir");
  for (const [platform, suffix] of [
    ["darwin", ".zip"],
    ["linux", ".tar.gz"],
  ] as const) {
    const archive = join(root, `bundle${suffix}`);
    await archiveBundle(source, archive, platform);
    const extracted = await extractBundle(archive, join(root, platform));
    assert.equal(
      readFileSync(join(extracted, "Versions/Current/program"), "utf8"),
      "synthetic executable",
    );
    assert.equal(
      statSync(join(extracted, "Versions/A/program")).mode & 0o777,
      0o755,
    );
    if (platform === "darwin") {
      const entries = await readZip(readFileSync(archive));
      assert.deepEqual(
        entries.find((entry) => entry.name === "bundle/Versions/Current"),
        {
          name: "bundle/Versions/Current",
          mode: 0o120777,
          kind: "symlink",
          target: "A",
        },
      );
    }
  }
});

test("ZIP extraction rejects escaping links and writes through archive links", async (t) => {
  const root = scratch(t);
  for (const target of ["../../outside", "/outside"]) {
    const archive = join(root, "bad.zip");
    await writeZip(
      [{ kind: "symlink", name: "bundle/link", target, mode: 0o120777 }],
      archive,
    );
    await assert.rejects(
      extractBundle(archive, join(root, "out")),
      /escapes installation/,
    );
  }
  const archive = join(root, "traversal.zip");
  await writeZip(
    [
      { kind: "symlink", name: "bundle/link", target: "real", mode: 0o120777 },
      {
        kind: "file",
        name: "bundle/link/file",
        data: Buffer.from("bad"),
        mode: 0o100644,
      },
    ],
    archive,
  );
  await assert.rejects(
    extractBundle(archive, join(root, "out")),
    /traverses a link/,
  );
});

test("pinned fetch passes exact authenticated download arguments and rejects foreign URLs before any request", async (t) => {
  const root = scratch(t),
    bytes = await contentZip(root),
    output = join(root, "downloaded");
  const descriptor = {
    url: "https://api.github.com/repos/merklejerk/holtburger/releases/assets/123",
    sha256: sha256(bytes),
  };
  let calls = 0;
  const api = (args: readonly string[]) => {
    calls++;
    assert.deepEqual(args, [
      descriptor.url,
      "--header",
      "Accept: application/octet-stream",
    ]);
    return bytes;
  };
  await fetchContent(descriptor, output, api);
  await verifyStagedContent(output, descriptor.sha256);
  for (const url of [
    undefined,
    "https://example.invalid/asset",
    "https://api.github.com/repos/foreign/project/releases/assets/123",
  ])
    await assert.rejects(
      fetchContent({ ...descriptor, url }, join(root, "foreign"), api),
    );
  assert.equal(calls, 1);
  assert.equal(existsSync(join(root, "foreign")), false);
});

test("ZIP creation propagates invalid member and unavailable source failures through its awaited operation", async (t) => {
  const root = scratch(t);
  await assert.rejects(
    writeZip(
      [
        {
          kind: "file",
          name: "../escape",
          data: Buffer.from("invalid"),
          mode: 0o100644,
        },
      ],
      join(root, "invalid.zip"),
    ),
    /invalid relative path/,
  );
  await assert.rejects(
    archiveBundle(join(root, "missing"), join(root, "missing.zip"), "darwin"),
    /ENOENT/,
  );
});

test("Explorer weenie catalog staging, fetch and header validation bind pinned bytes", async (t) => {
  const root = scratch(t);
  const archive = join(root, "explorer.zip");
  await writeZip(
    [
      {
        name: "weenies.hwc",
        data: explorerComponents()["weenies.hwc"],
        kind: "file",
        mode: 0o100644,
      },
    ],
    archive,
  );
  const bytes = readFileSync(archive);
  const hash = sha256(bytes);
  const staged = join(root, "explorer-staged");
  await unpackExplorerContent(bytes, hash, staged);
  await verifyStagedExplorerContent(staged, hash);
  assert.deepEqual(readFileSync(join(staged, "explorer-content.zip")), bytes);
  for (const name of EXPLORER_CONTENT_FILES)
    assert.deepEqual(
      readFileSync(join(staged, name)),
      explorerComponents()[name],
    );
  writeFileSync(join(staged, "weenies.hwc"), "substituted");
  await assert.rejects(
    verifyStagedExplorerContent(staged, hash),
    /weenies\.hwc differs/,
  );

  const extraArchive = join(root, "explorer-extra.zip");
  await writeZip(
    [
      {
        name: "weenies.hwc",
        data: explorerComponents()["weenies.hwc"],
        kind: "file",
        mode: 0o100644,
      },
      {
        name: "extra.hwc",
        data: Buffer.from("extra"),
        kind: "file",
        mode: 0o100644,
      },
    ],
    extraArchive,
  );
  const extraBytes = readFileSync(extraArchive);
  await assert.rejects(
    explorerArchiveComponents(extraBytes, sha256(extraBytes)),
    /must contain exactly weenies\.hwc/,
  );

  const descriptor = {
    url: "https://api.github.com/repos/merklejerk/holtburger/releases/assets/456",
    sha256: hash,
  };
  const fetched = join(root, "explorer-fetched");
  await fetchExplorerContent(descriptor, fetched, (args) => {
    assert.deepEqual(args, [
      descriptor.url,
      "--header",
      "Accept: application/octet-stream",
    ]);
    return bytes;
  });
  await verifyStagedExplorerContent(fetched, hash);

  const wrongVersion = Buffer.from(explorerComponents()["weenies.hwc"]);
  wrongVersion.writeUInt32LE(WEENIE_CATALOG_FORMAT_VERSION + 1, 8);
  const wrongHeaderLength = Buffer.from(explorerComponents()["weenies.hwc"]);
  wrongHeaderLength.writeUInt32LE(WEENIE_CATALOG_HEADER_SIZE + 8, 12);
  const nonzeroReserved = Buffer.from(explorerComponents()["weenies.hwc"]);
  nonzeroReserved.writeUInt32LE(1, 20);
  for (const [payload, error] of [
    [Buffer.alloc(16), /truncated/],
    [Buffer.alloc(WEENIE_CATALOG_HEADER_SIZE), /HBWCAT header/],
    [wrongVersion, /Unsupported Explorer weenie catalog format/],
    [wrongHeaderLength, /Unsupported Explorer weenie catalog header length/],
    [nonzeroReserved, /reserved header bytes are nonzero/],
  ] as const) {
    assert.throws(
      () => validateExplorerComponents({ "weenies.hwc": payload }),
      error,
    );
  }
});

function weaknessesComponents(): CreatureWeaknessesComponents {
  return {
    "creature-weaknesses.json": Buffer.from(
      JSON.stringify({
        schemaVersion: CREATURE_WEAKNESSES_SCHEMA_VERSION,
        profiles: [{ tiers: [["fire", "slash"]] }],
        types: { "14": { name: "Undead", magic: 0 } },
        wcids: { "204": { ct: 14, magic: 0 } },
      }),
    ),
  };
}

test("creature weaknesses archive admission validates schema, stages, detects tampering, and updates pins", async (t) => {
  const root = scratch(t);
  const archive = join(root, "creature-weaknesses.zip");
  await writeZip(
    [
      {
        name: "creature-weaknesses.json",
        data: weaknessesComponents()["creature-weaknesses.json"],
        kind: "file",
        mode: 0o100644,
      },
    ],
    archive,
  );
  const bytes = readFileSync(archive);
  const hash = sha256(bytes);
  const staged = join(root, "weaknesses-staged");
  await unpackCreatureWeaknessesContent(bytes, hash, staged);
  await verifyStagedCreatureWeaknessesContent(staged, hash);
  assert.deepEqual(
    readFileSync(join(staged, "creature-weaknesses.zip")),
    bytes,
  );
  for (const name of CREATURE_WEAKNESSES_FILES)
    assert.deepEqual(
      readFileSync(join(staged, name)),
      weaknessesComponents()[name],
    );

  writeFileSync(join(staged, "creature-weaknesses.json"), "substituted");
  await assert.rejects(
    verifyStagedCreatureWeaknessesContent(staged, hash),
    /creature-weaknesses\.json differs/,
  );

  const descriptor = {
    url: "https://api.github.com/repos/merklejerk/holtburger/releases/assets/789",
    sha256: hash,
  };
  const fetched = join(root, "weaknesses-fetched");
  await fetchCreatureWeaknessesContent(descriptor, fetched, (args) => {
    assert.deepEqual(args, [
      descriptor.url,
      "--header",
      "Accept: application/octet-stream",
    ]);
    return bytes;
  });
  await verifyStagedCreatureWeaknessesContent(fetched, hash);

  mkdirSync(join(root, ".github"), { recursive: true });
  const pinned = await updateContentPin(
    root,
    "weaknesses",
    archive,
    descriptor.url,
  );
  assert.equal(pinned.sha256, hash);
  assert.deepEqual(
    JSON.parse(
      readFileSync(join(root, ".github/creature-weaknesses.json"), "utf8"),
    ),
    descriptor,
  );

  const extraArchive = join(root, "weaknesses-extra.zip");
  await writeZip(
    [
      {
        name: "creature-weaknesses.json",
        data: weaknessesComponents()["creature-weaknesses.json"],
        kind: "file",
        mode: 0o100644,
      },
      {
        name: "extra.json",
        data: Buffer.from("{}"),
        kind: "file",
        mode: 0o100644,
      },
    ],
    extraArchive,
  );
  const extraBytes = readFileSync(extraArchive);
  await assert.rejects(
    creatureWeaknessesArchiveComponents(extraBytes, sha256(extraBytes)),
    /must contain exactly creature-weaknesses\.json/,
  );

  for (const [payload, error] of [
    [Buffer.from("not json"), /not valid JSON/],
    [Buffer.from(JSON.stringify({ schemaVersion: 1 })), /missing required/],
    [
      Buffer.from(
        JSON.stringify({
          schemaVersion: CREATURE_WEAKNESSES_SCHEMA_VERSION + 1,
          profiles: [{}],
          types: {},
          wcids: { "1": {} },
        }),
      ),
      /Unsupported creature weaknesses schema version/,
    ],
    [
      Buffer.from(
        JSON.stringify({
          schemaVersion: CREATURE_WEAKNESSES_SCHEMA_VERSION,
          profiles: [],
          types: {},
          wcids: { "1": {} },
        }),
      ),
      /no damage profiles/,
    ],
    [
      Buffer.from(
        JSON.stringify({
          schemaVersion: CREATURE_WEAKNESSES_SCHEMA_VERSION,
          profiles: [{}],
          types: {},
          wcids: {},
        }),
      ),
      /no WCID entries/,
    ],
  ] as const) {
    assert.throws(
      () =>
        validateCreatureWeaknessesComponents({
          "creature-weaknesses.json": payload,
        }),
      error,
    );
  }
});

test("content publish validates, uploads under a content-hashed name, and reuses identical frozen assets", async (t) => {
  const root = scratch(t);
  mkdirSync(join(root, ".github"), { recursive: true });
  const archive = join(root, "creature-weaknesses.zip");
  await writeZip(
    [
      {
        name: "creature-weaknesses.json",
        data: weaknessesComponents()["creature-weaknesses.json"],
        kind: "file",
        mode: 0o100644,
      },
    ],
    archive,
  );
  const bytes = readFileSync(archive);
  const hash = sha256(bytes);
  const expectedName = `creature-weaknesses-${hash.slice(0, 16)}.zip`;
  const expectedUrl =
    "https://api.github.com/repos/merklejerk/holtburger/releases/assets/9001";

  const releaseAssets: Array<{
    name: string;
    url: string;
    digest: string | null;
  }> = [];
  const uploads: string[][] = [];
  let stagedFileDuringUpload = "";

  const api = (args: readonly string[]) => {
    assert.deepEqual(args, [
      `repos/merklejerk/holtburger/releases/tags/${CONTENT_RELEASE_TAG}`,
    ]);
    return Buffer.from(JSON.stringify({ draft: false, assets: releaseAssets }));
  };
  const command = (cmd: string, args: readonly string[], cwd: string) => {
    assert.equal(cmd, "gh");
    assert.equal(cwd, root);
    uploads.push([...args]);
    const stagedPath = args[3];
    assert.ok(stagedPath !== undefined);
    stagedFileDuringUpload = stagedPath;
    assert.equal(stagedPath.endsWith(`/${expectedName}`), true);
    assert.deepEqual(readFileSync(stagedPath), bytes);
    assert.deepEqual(args.slice(0, 3), [
      "release",
      "upload",
      CONTENT_RELEASE_TAG,
    ]);
    assert.deepEqual(args.slice(4), ["--repo", "merklejerk/holtburger"]);
    releaseAssets.push({
      name: expectedName,
      url: expectedUrl,
      digest: `sha256:${hash}`,
    });
    return "";
  };

  const first = await publishContent(root, "weaknesses", archive, api, command);
  assert.equal(first.uploaded, true);
  assert.equal(first.assetName, expectedName);
  assert.equal(first.url, expectedUrl);
  assert.equal(first.sha256, hash);
  assert.equal(uploads.length, 1);
  assert.equal(existsSync(stagedFileDuringUpload), false);
  assert.deepEqual(
    JSON.parse(
      readFileSync(join(root, ".github/creature-weaknesses.json"), "utf8"),
    ),
    { url: expectedUrl, sha256: hash },
  );

  // Re-publishing the exact same archive reuses the existing frozen asset without uploading.
  const second = await publishContent(root, "weaknesses", archive, api, () => {
    throw new Error("should not upload an already-published identical asset");
  });
  assert.equal(second.uploaded, false);
  assert.equal(second.url, expectedUrl);
});

test("content publish rejects invalid archives, draft releases, and conflicting frozen assets", async (t) => {
  const root = scratch(t);
  mkdirSync(join(root, ".github"), { recursive: true });
  const badArchive = join(root, "bad.zip");
  writeFileSync(badArchive, "not a zip");
  await assert.rejects(
    publishContent(
      root,
      "weaknesses",
      badArchive,
      () => {
        throw new Error("must not query GitHub before validating archive");
      },
      () => {
        throw new Error("must not upload invalid archive");
      },
    ),
  );

  const archive = join(root, "creature-weaknesses.zip");
  await writeZip(
    [
      {
        name: "creature-weaknesses.json",
        data: weaknessesComponents()["creature-weaknesses.json"],
        kind: "file",
        mode: 0o100644,
      },
    ],
    archive,
  );
  const hash = sha256(readFileSync(archive));
  const expectedName = `creature-weaknesses-${hash.slice(0, 16)}.zip`;

  await assert.rejects(
    publishContent(
      root,
      "weaknesses",
      archive,
      () => Buffer.from(JSON.stringify({ draft: true, assets: [] })),
      () => "",
    ),
    /is a draft/,
  );

  await assert.rejects(
    publishContent(
      root,
      "weaknesses",
      archive,
      () =>
        Buffer.from(
          JSON.stringify({
            draft: false,
            assets: [
              {
                name: expectedName,
                url: "https://api.github.com/repos/merklejerk/holtburger/releases/assets/9002",
                digest: `sha256:${"0".repeat(64)}`,
              },
            ],
          }),
        ),
      () => {
        throw new Error("must not clobber conflicting asset");
      },
    ),
    /Refusing to overwrite existing content asset/,
  );

  let calls = 0;
  await assert.rejects(
    publishContent(
      root,
      "weaknesses",
      archive,
      () => {
        calls += 1;
        return Buffer.from(
          JSON.stringify({
            draft: false,
            assets:
              calls === 1
                ? []
                : [
                    {
                      name: expectedName,
                      url: "https://api.github.com/repos/merklejerk/holtburger/releases/assets/9003",
                      digest: `sha256:${"f".repeat(64)}`,
                    },
                  ],
          }),
        );
      },
      () => "",
    ),
    /digest mismatch/,
  );
});
