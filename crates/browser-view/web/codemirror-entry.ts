import { installCsv } from "./csv-grid.mjs";
import {
  history,
  historyKeymap,
  indentWithTab,
  redo,
  standardKeymap,
  undo,
} from "@codemirror/commands";
import {
  defaultHighlightStyle,
  foldGutter,
  indentOnInput,
  indentUnit,
  syntaxHighlighting,
} from "@codemirror/language";
import type { LanguageDescription, LanguageSupport } from "@codemirror/language";
import { languages } from "@codemirror/language-data";
import {
  SearchQuery,
  closeSearchPanel,
  findNext,
  findPrevious,
  openSearchPanel,
  search,
  setSearchQuery,
} from "@codemirror/search";
import { EditorState, StateEffect, Transaction, type Extension } from "@codemirror/state";
import {
  EditorView,
  highlightActiveLine,
  keymap,
  lineNumbers,
  rectangularSelection,
} from "@codemirror/view";

import { minimalChange } from "@chro-orig/codemirror/minimal-change";
import { changeMarkers, setChangeBase } from "@chro-orig/merge-diff/change-markers";
import {
  type MergeDiffLayout,
  type MergeDiffView,
  createMergeDiffView,
} from "@chro-orig/merge-diff/merge-diff-view";

interface EditorConfig {
  content: string;
  filePath: string;
  fileExtension?: string;
  csv?: any;
  documentUrl?: string;
  workspaceRoot?: string;
  lineWrapping: boolean;
  readOnly: boolean;
  dark: boolean;
  binaryUrl?: string;
  fontSize?: number;
  fontFamily?: string;
  lineHeight?: number;
  showLineNumbers?: boolean;
  tabSize?: number;
  indentWithSpaces?: boolean;
  /** Present for the Changes view: a diff whose working side is `content`. */
  diff?: { original: string; layout: MergeDiffLayout };
}

interface HostCommand {
  name: string;
  value?: any;
  anchor?: number;
  head?: number;
}

declare global {
  interface Window {
    ipc?: { postMessage: (message: string) => void };
    webkit?: { messageHandlers?: { ipc?: { postMessage: (message: string) => void } } };
    desktop?: { openExternalUrl?: (url: string) => Promise<void> };
    chroEditorCommand?: (command: HostCommand) => unknown;
  }
}

const send = (message: Record<string, unknown>) => {
  const body = JSON.stringify(message);
  if (window.ipc?.postMessage) window.ipc.postMessage(body);
  else window.webkit?.messageHandlers?.ipc?.postMessage(body);
};

const configElement = document.getElementById("chro-editor-config");
if (!configElement?.textContent) throw new Error("missing Chro editor configuration");
const config = JSON.parse(configElement.textContent) as EditorConfig;
if (config.csv) installCsv(config, send);
else bootCodeEditor(config);

function bootCodeEditor(config: EditorConfig) {
document.documentElement.dataset.theme = config.dark ? "dark" : "light";
const editorElement = document.getElementById("editor")!;
editorElement.classList.add("cm-code-mode");
editorElement.classList.toggle("cm-read-only",config.readOnly);
if (/\.(?:md|markdown|mdx)$/i.test(config.filePath)) throw new Error("Markdown requires the native editor");
// The diff scrolls as a page; both of its sides grow to their full height.
editorElement.classList.toggle("cm-editor-container", !config.diff);
editorElement.classList.toggle("merge-diff-editor", Boolean(config.diff));

const languageOverrides: Record<string, string> = { webvtt: "plain text" };
const findLanguage = (info: string): LanguageDescription | undefined => {
  const normalized = info.toLowerCase();
  const target = languageOverrides[normalized] ?? normalized;
  return languages.find(
    (language) =>
      language.name.toLowerCase() === target ||
      language.alias?.some((alias) => alias.toLowerCase() === target),
  );
};

const loadLanguage = async (info: string): Promise<LanguageSupport | undefined> => {
  const match = findLanguage(info) ?? findLanguage("plain text");
  if (!match) return undefined;
  return await match.load();
};

window.desktop = {
  openExternalUrl: async (url: string) => send({ type: "external-link", url }),
};

let view: EditorView;
let mergeDiff: MergeDiffView | null = null;
let suppressChanges = false;
const updateListener = EditorView.updateListener.of((update) => {
  const selection = update.state.selection.main;
  if (update.docChanged && !suppressChanges) {
    send({
      type: "editor-change",
      content: update.state.doc.toString(),
      anchor: selection.anchor,
      head: selection.head,
    });
  } else if (update.selectionSet) {
    send({ type: "editor-selection", anchor: selection.anchor, head: selection.head });
  }
});

const extensions: Extension[] = [
  config.lineWrapping ? EditorView.lineWrapping : [],
  EditorView.theme({
    ".cm-content": {
      fontSize: `${(config.fontSize ?? 14) - 1}px`,
      lineHeight: String(config.lineHeight ?? 1.6),
      fontFamily: config.fontFamily ?? '"SF Mono", Menlo, Monaco, Consolas, monospace',
    },
    ".cm-gutters": { fontSize: `${(config.fontSize ?? 14) - 1}px` },
  }),
  EditorState.tabSize.of(config.tabSize ?? 4),
  // Code follows the configured indentation default.
  indentUnit.of(
    config.indentWithSpaces !== false
      ? " ".repeat(config.tabSize ?? 4)
      : "\t",
  ),
  lineNumbers(),
  ...(config.readOnly ? [highlightActiveLine()] : []),
  history(),
  rectangularSelection(),
  indentOnInput(),
  foldGutter(),
  syntaxHighlighting(defaultHighlightStyle),
  search({ createPanel: () => ({ dom: document.createElement("div") }) }),
  keymap.of([
    {
      key: "Mod-f",
      preventDefault: true,
      run: () => {
        send({ type: "find-request" });
        return true;
      },
    },
    {
      key: "Mod-s",
      preventDefault: true,
      run: () => {
        send({ type: "save-request" });
        return true;
      },
    },
  ]),
  keymap.of([{ key: "Mod-y", run: redo, preventDefault: true }, ...standardKeymap, ...historyKeymap, indentWithTab]),
  EditorView.editable.of(!config.readOnly),
  EditorState.readOnly.of(config.readOnly),
  updateListener,
  changeMarkers(),
];

if (!config.diff) {
  void loadLanguage(config.fileExtension ?? "plain text").then((language) => {
    if (language) view.dispatch({ effects: StateEffect.appendConfig.of(language) });
  });
}

if (config.diff) {
  mergeDiff = createMergeDiffView({
    parent: editorElement,
    original: config.diff.original,
    text: config.content,
    layout: config.diff.layout,
    editable: !config.readOnly,
    dark: config.dark,
    onEdit: (content) => {
      const selection = view.state.selection.main;
      send({
        type: "editor-change",
        content,
        anchor: selection.anchor,
        head: selection.head,
      });
    },
    onSave: () => send({ type: "save-request" }),
    fontFamily:
      config.fontFamily ?? 'Inter, system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif',
    fontSize: config.fontSize,
    lineHeight: config.lineHeight,
  });
  view = mergeDiff.editor;
} else {
  view = new EditorView({
    state: EditorState.create({ doc: config.content, extensions }),
    parent: editorElement,
  });
}

window.chroEditorCommand = (command: HostCommand) => {
  switch (command.name) {
    case "focus":
      view.focus();
      return true;
    case "undo":
      return undo(view);
    case "redo":
      return redo(view);
    case "set-content": {
      const content = String(command.value ?? "");
      if (mergeDiff) {
        mergeDiff.replaceText(content);
        return true;
      }
      // The smallest replacement lets CodeMirror map the selection and keep
      // the viewport where the user left it.
      const change = minimalChange(view.state.doc.toString(), content);
      if (!change) return false;
      suppressChanges = true;
      view.dispatch({
        changes: change,
        annotations: Transaction.addToHistory.of(false),
      });
      suppressChanges = false;
      return true;
    }
    case "set-change-base":
      if (mergeDiff) return false;
      view.dispatch({
        effects: setChangeBase.of(command.value == null ? null : String(command.value)),
      });
      return true;
    case "set-original":
      mergeDiff?.replaceOriginal(String(command.value ?? ""));
      return mergeDiff !== null;
    case "selection": {
      const anchor = Math.max(0, Math.min(Number(command.anchor ?? 0), view.state.doc.length));
      const head = Math.max(0, Math.min(Number(command.head ?? anchor), view.state.doc.length));
      view.dispatch({
        selection: { anchor, head },
        effects: EditorView.scrollIntoView(head, { y: "center" }),
      });
      view.focus();
      return true;
    }
    case "find":
      view.dispatch({ effects: setSearchQuery.of(new SearchQuery({ search: String(command.value ?? "") })) });
      openSearchPanel(view);
      return true;
    case "find-next":
      return findNext(view);
    case "find-previous":
      return findPrevious(view);
    case "clear-find":
      view.dispatch({ effects: setSearchQuery.of(new SearchQuery({ search: "" })) });
      return closeSearchPanel(view);
    default:
      return false;
  }
};

requestAnimationFrame(() => {
  send({ type: "editor-ready", contentLength: view.state.doc.length });
});

}
