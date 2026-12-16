import assert from "node:assert/strict";
import { test } from "node:test";
import { ROOT, type Runner } from "../io.ts";
import {
  MIN_FILE_CHOOSER_PORTAL_VERSION,
  probe3dPortal,
} from "./flatpak-io.ts";

test("3D document grant checks the app sandbox and is revoked even when its probe fails", () => {
  for (const failure of [false, true]) {
    const calls: string[][] = [];
    const command: Runner = (program, args) => {
      calls.push([program, ...args]);
      if (program === "busctl")
        return JSON.stringify({ data: MIN_FILE_CHOOSER_PORTAL_VERSION });
      if (args[0] === "document-export")
        return "/run/user/1000/doc/document-id/retail inputs 雪";
      if (args[0] === "run" && failure) throw new Error("sandbox failure");
      return "";
    };
    if (failure)
      assert.throws(
        () => probe3dPortal(ROOT, "/retail inputs 雪", command),
        /sandbox failure/,
      );
    else probe3dPortal(ROOT, "/retail inputs 雪", command);
    assert.deepEqual(calls.at(-1), [
      "flatpak",
      "document-unexport",
      "--doc-id",
      "document-id",
    ]);
    assert.ok(calls[2].includes("io.github.merklejerk.holtburger-3d"));
    assert.ok(
      calls[2].some((arg) => arg.includes('test ! -r "$1/client_portal.dat"')),
    );
  }
  let exports = 0;
  assert.throws(
    () =>
      probe3dPortal(ROOT, "/inputs", (program) => {
        if (program !== "busctl") exports++;
        return JSON.stringify({ data: MIN_FILE_CHOOSER_PORTAL_VERSION - 1 });
      }),
    /below Electron/,
  );
  assert.equal(exports, 0);
});
