
# Third-party source notices

## Duration spring solver

The duration/bounce spring solver in `crates/ui-core/src/lib.rs` is adapted from framer-motion 11.15.0.

The MIT License (MIT)

Copyright (c) 2018 Framer B.V.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

## Browser protocol recipes

The provenance record supplied with the imported source attributes the browser protocol recipes to https://github.com/browser-use/browser-harness, under the MIT license. The Rust transport is an independent implementation.

The MIT License (MIT)

Copyright (c) 2026 Browser Use

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

## Native speech inference

The speech-to-text engine links llama.cpp through llama-cpp-2 0.1.161 (https://github.com/utilityai/llama-cpp-rs). The native library is distributed under the following license.

MIT License

Copyright (c) 2023-2026 The ggml authors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.


## Retained embedded editor and diagram assets

The generated browser text-editor bundle retains the Markdown parser and editor adaptations from https://github.com/Type-32/codemirror-rich-obsidian.

Copyright 2026 Wilson Su ("Type-32")
Copyright (c) 2023 Eric Rykwalder

The embedded diagram editor is distributed under the MIT license.

Copyright (c) 2020 Excalidraw

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

## File-type icons

The language and format marks in `apps/desktop/assets/icons/file-types/` are taken unmodified from Simple Icons 16.39.0 (https://github.com/simple-icons/simple-icons), released under CC0 1.0. The marks remain trademarks of their owners and are shown only to identify a file's type.

- TypeScript, Python, Go, Swift, HTML5, CSS, Markdown, JSON, TOML, YAML: CC0 1.0 per Simple Icons.
- JavaScript (`javascript.svg`) and GNU Bash (`gnubash.svg`): MIT, as recorded by Simple Icons.
- Rust (`rust.svg`): the Rust logo by the Rust Foundation, CC BY-SA 4.0 as recorded by Simple Icons (https://www.rust-lang.org/policies/media-guide).

## Agent marks

The executor marks in `apps/desktop/assets/icons/` identify which coding agent runs a session. They remain trademarks of their owners.

- Grok (`grok.svg`), Pi (`pi.svg`), Gemini (`gemini.svg`) and Antigravity (`antigravity.svg`): from LobeHub Icons 1.107.0 (https://github.com/lobehub/lobe-icons, package `@lobehub/icons-static-svg`), Copyright (c) 2023 LobeHub, MIT; only the root `width`, `height`, `style` and `<title>` were removed and internal ids shortened.
- Hermes (`hermes.svg`): the ACP registry icon of Hermes Agent (https://github.com/NousResearch/hermes-agent), Copyright (c) 2025 Nous Research, MIT, unmodified.

## Phone monospace font

`apps/ios/assets/fonts/JetBrainsMono-Regular.ttf` is JetBrains Mono (https://github.com/JetBrains/JetBrainsMono), Copyright 2020 The JetBrains Mono Project Authors, unmodified, under the SIL Open Font License 1.1; the license text is `apps/ios/assets/fonts/JetBrainsMono-OFL.txt`. The phone bundles it because GPUI cannot resolve the system's monospace faces on iOS.
