// Run with: node --test crates/browser-view/web/excalidraw-scene.test.mjs
import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { parseScene, sceneSignature, serializeScene } from "./excalidraw-scene.mjs";

const element = (id, version, overrides = {}) => ({
  id,
  type: "rectangle",
  version,
  isDeleted: false,
  ...overrides,
});

const image = (id) => ({
  id,
  mimeType: "image/png",
  dataURL: `data:image/png;base64,${id}`,
  created: 1,
});

const appState = { viewBackgroundColor: "#ffffff", gridSize: null };

describe("parseScene", () => {
  it("returns an empty scene for blank content", () => {
    const scene = parseScene("  ");
    assert.deepEqual(scene.elements, []);
    assert.deepEqual(scene.files, {});
    assert.deepEqual(scene.fileRefs, {});
  });

  it("returns an empty scene for content that is not a drawing", () => {
    assert.deepEqual(parseScene('{"type":"other"}').elements, []);
    assert.deepEqual(parseScene("not json").elements, []);
  });

  it("keeps the authoring tool recorded in the file", () => {
    const scene = parseScene(
      JSON.stringify({
        type: "excalidraw",
        version: 2,
        source: "https://example.com/drawing-tool",
        elements: [element("a", 1)],
      }),
    );
    assert.equal(scene.source, "https://example.com/drawing-tool");
    assert.equal(scene.elements.length, 1);
  });
});

describe("sceneSignature", () => {
  const elements = [element("a", 1), element("b", 3)];
  const signature = sceneSignature(elements, appState, {});

  it("is stable when nothing persisted changed", () => {
    assert.equal(sceneSignature([...elements], { ...appState }, {}), signature);
  });

  it("ignores view-only state such as scroll and zoom", () => {
    const view = { ...appState, scrollX: 100, zoom: { value: 2 } };
    assert.equal(sceneSignature(elements, view, {}), signature);
  });

  it("changes when an element is edited", () => {
    const edited = [element("a", 2), element("b", 3)];
    assert.notEqual(sceneSignature(edited, appState, {}), signature);
  });

  it("changes when an element is added or removed", () => {
    assert.notEqual(sceneSignature(elements.slice(1), appState, {}), signature);
  });

  it("changes when a persisted canvas setting changes", () => {
    const dark = { ...appState, viewBackgroundColor: "#000000" };
    const grid = { ...appState, gridSize: 20 };
    assert.notEqual(sceneSignature(elements, dark, {}), signature);
    assert.notEqual(sceneSignature(elements, grid, {}), signature);
  });

  it("changes when an image is added", () => {
    assert.notEqual(sceneSignature(elements, appState, { a: image("a") }), signature);
  });
});

describe("serializeScene", () => {
  const document = (overrides) =>
    JSON.parse(
      serializeScene({
        source: "chro",
        elements: [],
        appState,
        files: {},
        fileRefs: {},
        ...overrides,
      }),
    );

  it("drops deleted elements", () => {
    const saved = document({
      elements: [element("a", 1), element("b", 1, { isDeleted: true })],
    });
    assert.deepEqual(saved.elements.map((el) => el.id), ["a"]);
  });

  it("stores externalized images by reference only", () => {
    const saved = document({
      files: { a: image("a"), b: image("b") },
      fileRefs: { a: { path: "x.images/a.png", mimeType: "image/png" } },
    });
    assert.deepEqual(Object.keys(saved.files), ["b"]);
    assert.equal(saved.fileRefs.a.path, "x.images/a.png");
  });

  it("keeps the authoring tool it was given", () => {
    assert.equal(document({ source: "other" }).source, "other");
  });

  it("persists only the canvas settings, not the view", () => {
    const saved = document({ appState: { ...appState, scrollX: 100 } });
    assert.deepEqual(saved.appState, appState);
  });
});
