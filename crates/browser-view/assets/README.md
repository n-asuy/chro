# Embedded Excalidraw surface

`excalidraw.js` and `excalidraw.css` are generated from
`web/excalidraw-entry.jsx` with Excalidraw 0.18.0, React 19.2.3, and React DOM
19.2.3. Its document model lives in `web/excalidraw-scene.mjs`; run its tests
with `node --test crates/browser-view/web/excalidraw-scene.test.mjs`.

The bundle is kept local so `.excalidraw` documents remain editable when the
machine is offline. Excalidraw is distributed under the MIT license; its
upstream license and notices are preserved by the repository dependency lock
and release attribution.

`codemirror.js` and `codemirror.css` are generated from the exact
`chro-orig@1e8a5171e780a897f294b8a19db8d04ce09abff8` editor source, including
its non-Markdown code editor, change markers and merge diff view. CSV uses
the same bundle. Markdown editing is native.

Rebuild all four files with the original repository's locked `node_modules`:

```sh
node crates/browser-view/web/build-assets.mjs /path/to/chro-orig
```

The Rust build script losslessly compresses these bundles into `OUT_DIR`.
Each surface decodes its own bundle only when constructing a WebView document.
The temporary decoded strings are freed after HTML construction; an unchanged
native view retains its loaded document through the existing content-key guard.
This avoids keeping another process-wide copy of every opened bundle. Keep the generated source bundles here as the rebuild
and byte-for-byte test reference; do not commit the build-time compressed copies.
