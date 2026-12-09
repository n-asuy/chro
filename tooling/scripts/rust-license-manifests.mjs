import { existsSync, readdirSync } from "node:fs";
import path from "node:path";

// Audit the unified native workspace once. The API deliberately remains an
// isolated workspace and must be audited even when member lockfiles remain.
export function discoverAuditManifests(root) {
  if (existsSync(path.join(root, "Cargo.toml"))) {
    return ["Cargo.toml", "apps/api/Cargo.toml"].filter((manifest) =>
      existsSync(path.join(root, manifest)),
    );
  }
  // The migration branch may still contain the pre-workspace source tree.
  const manifests = [];
  function walk(directory) {
    if (!existsSync(directory)) return;
    if (
      existsSync(path.join(directory, "Cargo.toml")) &&
      existsSync(path.join(directory, "Cargo.lock"))
    ) {
      manifests.push(path.relative(root, path.join(directory, "Cargo.toml")));
    }
    for (const entry of readdirSync(directory, { withFileTypes: true })) {
      if (
        entry.isDirectory() &&
        !["target", "node_modules", ".git"].includes(entry.name)
      ) {
        walk(path.join(directory, entry.name));
      }
    }
  }
  for (const directory of ["apps", "crates"]) walk(path.join(root, directory));
  if (manifests.length === 0)
    throw new Error("No Rust manifests found for audit");
  return manifests.sort();
}
