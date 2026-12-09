import React, { useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { Excalidraw } from "@excalidraw/excalidraw";
import "@excalidraw/excalidraw/index.css";
import { parseScene, sceneSignature, serializeScene } from "./excalidraw-scene.mjs";

// Edits arrive once per pointer move while drawing. Serializing on a short
// trailing delay keeps that off the frame budget.
const SERIALIZE_DELAY_MS = 300;

const raw = document.getElementById("chro-excalidraw-initial")?.textContent || "{}";
const scene = parseScene(raw);
let viewOnly = false;
let language = "en";
try {
  viewOnly = JSON.parse(raw).viewOnly === true;
  language = JSON.parse(raw).language === "ja" ? "ja-JP" : "en";
} catch {
  viewOnly = false;
}

const initialData = {
  elements: scene.elements,
  appState: { ...scene.appState, theme: "light" },
  files: scene.files,
  scrollToContent: true,
};

function Editor() {
  const [locale, setLocale] = useState(language);
  useEffect(() => {
    window.chroSetLanguage = value => setLocale(value === "ja" ? "ja-JP" : "en");
    return () => { delete window.chroSetLanguage; };
  }, []);
  // The first callback reports the scene as loaded; it becomes the baseline.
  const lastSignature = useRef(null);
  const latest = useRef(null);
  const timer = useRef(null);

  const flush = () => {
    if (timer.current === null) return;
    window.clearTimeout(timer.current);
    timer.current = null;
    window.ipc?.postMessage(
      JSON.stringify({
        type: "excalidraw-change",
        document: serializeScene({
          source: scene.source,
          fileRefs: scene.fileRefs,
          ...latest.current,
        }),
      }),
    );
  };

  useEffect(() => {
    // Focus leaving the canvas is how a tab closes here: the page itself goes
    // away with its native view, so the pending edit has to leave before that.
    window.addEventListener("blur", flush);
    window.addEventListener("beforeunload", flush);
    return () => {
      window.removeEventListener("blur", flush);
      window.removeEventListener("beforeunload", flush);
    };
  }, []);

  const onChange = (elements, appState, files) => {
    if (viewOnly) return;
    const signature = sceneSignature(elements, appState, files);
    if (lastSignature.current === null) {
      lastSignature.current = signature;
      return;
    }
    if (signature === lastSignature.current) return;
    lastSignature.current = signature;
    latest.current = { elements: [...elements], appState, files };
    if (timer.current !== null) window.clearTimeout(timer.current);
    timer.current = window.setTimeout(flush, SERIALIZE_DELAY_MS);
  };

  return (
    <Excalidraw
      initialData={initialData}
      onChange={onChange}
      viewModeEnabled={viewOnly}
      langCode={locale}
      UIOptions={{
        canvasActions: {
          loadScene: false,
          export: false,
          saveAsImage: true,
        },
      }}
    />
  );
}

createRoot(document.getElementById("root")).render(<Editor />);
