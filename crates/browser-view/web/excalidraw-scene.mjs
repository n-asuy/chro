// The `.excalidraw` document model: what is persisted and when a change is
// worth persisting. The canvas reports every scene and view change (scroll,
// zoom, selection, hover) through one callback, so anything done per callback
// runs per frame while the user pans. The editor gates all work on
// `sceneSignature`.

const DEFAULT_SOURCE = "chro";

const persistedAppState = (appState) => ({
  viewBackgroundColor: appState?.viewBackgroundColor ?? "#ffffff",
  gridSize: appState?.gridSize ?? null,
});

const emptyScene = () => ({
  source: DEFAULT_SOURCE,
  elements: [],
  appState: persistedAppState({}),
  files: {},
  fileRefs: {},
});

export const parseScene = (content) => {
  if (!content.trim()) return emptyScene();
  let parsed;
  try {
    parsed = JSON.parse(content);
  } catch {
    return emptyScene();
  }
  if (parsed?.type !== "excalidraw") return emptyScene();
  return {
    source: typeof parsed.source === "string" ? parsed.source : DEFAULT_SOURCE,
    elements: Array.isArray(parsed.elements) ? parsed.elements : [],
    appState: persistedAppState(parsed.appState),
    files: parsed.files ?? {},
    fileRefs: parsed.fileRefs ?? {},
  };
};

// Identity of everything `serializeScene` writes. Element versions increase on
// every edit (the same measure the canvas uses for its own scene version), so
// equal signatures mean the saved file would be byte-identical.
export const sceneSignature = (elements, appState, files) => {
  let versionSum = 0;
  for (const element of elements) versionSum += element.version;
  const { viewBackgroundColor, gridSize } = persistedAppState(appState);
  return [
    elements.length,
    versionSum,
    viewBackgroundColor,
    gridSize,
    Object.keys(files).sort().join(","),
  ].join("|");
};

export const serializeScene = ({ source, elements, appState, files, fileRefs }) => {
  const inlineFiles = {};
  for (const [id, file] of Object.entries(files)) {
    if (!fileRefs[id]) inlineFiles[id] = file;
  }
  return JSON.stringify(
    {
      type: "excalidraw",
      version: 2,
      source,
      elements: elements.filter((element) => !element.isDeleted),
      appState: persistedAppState(appState),
      files: inlineFiles,
      fileRefs,
    },
    null,
    2,
  );
};
