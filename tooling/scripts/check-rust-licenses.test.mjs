import { expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { discoverAuditManifests } from "./rust-license-manifests.mjs";

test("the root graph and isolated API are audited, never stale member locks", () => {
  const root = mkdtempSync(path.join(tmpdir(), "license-workspace-"));
  try {
    for (const manifest of [
      "Cargo.toml",
      "apps/api/Cargo.toml",
      "crates/server/Cargo.toml",
    ]) {
      mkdirSync(path.dirname(path.join(root, manifest)), { recursive: true });
      writeFileSync(path.join(root, manifest), "[package]\n");
      writeFileSync(path.join(root, path.dirname(manifest), "Cargo.lock"), "");
    }
    expect(discoverAuditManifests(root)).toEqual([
      "Cargo.toml",
      "apps/api/Cargo.toml",
    ]);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
