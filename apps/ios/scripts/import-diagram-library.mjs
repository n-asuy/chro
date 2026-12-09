#!/usr/bin/env node
// Copies the root's direct diagram dependency into ChroKit, at the version
// bun.lock resolves, with the licence of everything its browser build contains
// (read from the build's own source map). The copy is committed, so building the app
// needs no node_modules.
//
//   node apps/ios/scripts/import-diagram-library.mjs            write the copy
//   node apps/ios/scripts/import-diagram-library.mjs --check    fail unless the copy is current
//   --modules <dir>    node_modules to read (default: the repo's)
import { existsSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repo = fileURLToPath(new URL("../../..", import.meta.url));
const option = process.argv.indexOf("--modules");
const modules =
  option > 0
    ? path.resolve(process.argv[option + 1])
    : path.join(repo, "node_modules");
const resources = path.join(
  repo,
  "apps/ios/ChroKit/Sources/ChroDiagrams/Resources",
);
const bundledLicences = fileURLToPath(new URL("assets/bundled-licenses/", import.meta.url));

const library = path.join(modules, "mermaid");
// The app redistributes this library, so the root pins it exactly as a
// production dependency, where the licence audit covers it. A transitive
// install can disappear when an unrelated workspace is removed.
const manifest = JSON.parse(readFileSync(path.join(repo, "package.json"), "utf8"));
const pinned = manifest.dependencies?.mermaid;
if (!/^\d+\.\d+\.\d+$/.test(pinned ?? "")) {
  throw new Error('Root package.json must pin dependencies.mermaid to "11.12.2" (the committed bundle); run bun install after changing it.');
}
const { version, license } = JSON.parse(
  readFileSync(path.join(library, "package.json"), "utf8"),
);
const locked = /^\s*"mermaid": \["mermaid@([^"]+)"/m.exec(
  readFileSync(path.join(repo, "bun.lock"), "utf8"),
)?.[1];
if (version !== locked || version !== pinned) {
  throw new Error(
    `node_modules has mermaid ${version}, root pins ${pinned}, bun.lock resolves ${locked}: run bun install`,
  );
}

const script = readFileSync(path.join(library, "dist/mermaid.min.js"), "utf8");
const map = JSON.parse(
  readFileSync(path.join(library, "dist/mermaid.min.js.map"), "utf8"),
);

/** Every package the build contains: its name, the versions, and one of its sources. */
const packages = new Map();
map.sources.forEach((source, index) => {
  const name = [
    ...source.matchAll(/node_modules\/(?!\.pnpm\/)((?:@[^/]+\/)?[^/]+)\//g),
  ].at(-1)?.[1];
  if (!name) return;
  const found = packages.get(name) ?? { versions: new Set(), sources: [] };
  const pinned = /\.pnpm\/([^/]+?)(?:_[^/]*)?\/node_modules/.exec(source)?.[1];
  if (pinned) found.versions.add(pinned.slice(pinned.lastIndexOf("@") + 1));
  found.sources.push(map.sourcesContent?.[index] ?? "");
  packages.set(name, found);
});

/** The licence beside the package: the library's own, what it installs for itself, then the hoisted ones. */
function licenceText(name, versions, sources) {
  // This dependency is inside the published browser bundle but is absent
  // from Mermaid's install graph. Its pinned upstream notice is committed
  // here so the import needs only the root's direct diagram dependency.
  if (name === "js-yaml") {
    if (versions.size !== 1 || !versions.has("4.1.0")) {
      throw new Error("Review the bundled js-yaml notice for the new source-map version");
    }
    return readFileSync(path.join(bundledLicences, "yaml-parser-license.txt"), "utf8").trim();
  }
  const homes = [
    path.join(library, "node_modules", name),
    path.join(modules, name),
  ];
  for (const home of homes.filter(existsSync)) {
    const file = readdirSync(home).find((entry) =>
      /^licen[cs]e(\.(md|txt))?$/i.test(entry),
    );
    if (file) return readFileSync(path.join(home, file), "utf8").trim();
  }
  // A package that is bundled without being installed carries its licence in its source.
  const notice = sources
    .flatMap((source) => source.match(/(?:^\/\/[^\n]*\n)+/gm) ?? [])
    .find((comment) => /copyright[\s\S]*permission/i.test(comment));
  if (!notice) throw new Error(`no licence text found for ${name}`);
  return notice.replace(/^\/\/ ?/gm, "").trim();
}

const rule = "=".repeat(72);
packages.set("mermaid", { versions: new Set([version]), sources: [] });
const licences = [...packages]
  .sort(([a], [b]) => (a < b ? -1 : 1))
  .map(([name, { versions, sources }]) =>
    [
      rule,
      [name, ...[...versions].sort()].join(" "),
      rule,
      "",
      licenceText(name, versions, sources),
    ].join("\n"),
  );
licences.unshift(
  `The diagram library (mermaid ${version}, ${license}) and the packages its browser build contains.`,
);

const outputs = {
  "mermaid.min.js": script,
  "mermaid-licenses.txt": `${licences.join("\n\n")}\n`,
};
const stale = Object.entries(outputs).filter(([name, content]) => {
  const file = path.join(resources, name);
  return !existsSync(file) || readFileSync(file, "utf8") !== content;
});

if (process.argv.includes("--check")) {
  if (stale.length > 0) {
    console.error(
      `${stale.map(([name]) => name).join(", ")} differ from mermaid ${version}: run apps/ios/scripts/import-diagram-library.mjs`,
    );
    process.exit(1);
  }
  console.log(
    `The bundled diagram library is mermaid ${version}, as bun.lock resolves it.`,
  );
} else {
  for (const [name, content] of stale)
    writeFileSync(path.join(resources, name), content);
  console.log(
    `mermaid ${version} with ${packages.size - 1} bundled packages: ${stale.length} file(s) written`,
  );
}
