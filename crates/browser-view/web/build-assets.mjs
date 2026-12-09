import { execFileSync, spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

// The editor source the bundle is generated from. Keep it immutable between
// deliberate upgrades, independent of the wider parity baseline.
const EDITOR_SOURCE_COMMIT = "1e8a5171e780a897f294b8a19db8d04ce09abff8";
const scriptDir = dirname(fileURLToPath(import.meta.url));
const originalRoot = resolve(process.argv[2] ?? resolve(scriptDir, "../../.."));
const editorOnly = process.argv.includes("--editor-only");
const outputRoot = resolve(scriptDir, "../assets");
const extracted = mkdtempSync(join(tmpdir(), "chro-codemirror-source-"));

try {
  const archive = execFileSync(
    "git",
    ["-C", originalRoot, "archive", EDITOR_SOURCE_COMMIT],
    { maxBuffer: 256 * 1024 * 1024 },
  );
  const unpacked = spawnSync("tar", ["-x", "-C", extracted], { input: archive });
  if (unpacked.status !== 0) {
    throw new Error(unpacked.stderr?.toString() || "could not extract editor source archive");
  }

  const esbuildPath = join(originalRoot, "node_modules/esbuild/lib/main.js");
  const { build } = await import(pathToFileURL(esbuildPath).href);
  const editorRoot = join(
    extracted,
    "apps/desktop/src/files/components/editor/codemirror",
  );
  const sourceRoot = join(extracted, "apps/desktop/src");

  await build({
    entryPoints: [join(scriptDir, "codemirror-entry.ts")],
    outfile: join(outputRoot, "codemirror.js"),
    bundle: true,
    minify: true,
    format: "iife",
    platform: "browser",
    target: ["safari15"],
    nodePaths: [join(originalRoot, "node_modules")],
    alias: {
      "@chro-orig/codemirror/minimal-change": join(
        editorRoot,
        "utility/minimal-change.ts",
      ),
      "@chro-orig/merge-diff/change-markers": join(
        editorRoot,
        "../merge-diff/change-markers.ts",
      ),
      "@chro-orig/merge-diff/merge-diff-view": join(
        editorRoot,
        "../merge-diff/merge-diff-view.ts",
      ),
      "@": sourceRoot,
    },
    loader: {
      ".woff": "dataurl",
      ".woff2": "dataurl",
      ".ttf": "dataurl",
      ".svg": "dataurl",
      ".png": "dataurl",
    },
    logLevel: "info",
  });

  if (!editorOnly) {
  await build({
    entryPoints: [join(scriptDir, "excalidraw-entry.jsx")],
    outdir: outputRoot,
    entryNames: "excalidraw",
    bundle: true,
    minify: true,
    format: "iife",
    platform: "browser",
    target: ["safari15"],
    jsx: "automatic",
    conditions: ["production"],
    define: { "process.env.NODE_ENV": '"production"' },
    nodePaths: [join(originalRoot, "node_modules")],
    loader: {
      ".woff": "dataurl",
      ".woff2": "dataurl",
      ".ttf": "dataurl",
      ".svg": "dataurl",
      ".png": "dataurl",
    },
    logLevel: "info",
  });

  await build({
    entryPoints: [join(scriptDir, "pdf-entry.ts")], outfile: join(outputRoot, "pdf.js"),
    bundle: true, minify: true, format: "iife", platform: "browser", target: ["safari16"],
    nodePaths: [join(originalRoot, "node_modules")], logLevel: "info",
  });
  writeFileSync(join(outputRoot, "pdf-worker.js"), readFileSync(join(originalRoot, "node_modules/pdfjs-dist/build/pdf.worker.min.mjs")));

  }

  writeFileSync(join(outputRoot, "codemirror.css"), readFileSync(join(scriptDir, "code-editor.css")));
} finally {
  rmSync(extracted, { recursive: true, force: true });
}
