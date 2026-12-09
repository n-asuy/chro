# Bundled font provenance

`InterVariable.ttf` and `InterVariable-Italic.ttf` are the lossless SFNT
expansions of the matching WOFF2 assets in
`apps/desktop/src/app/fonts/` from the pinned reference commit
`chro-orig@0583d857c6b83a24d577270741de523ae943e15c`.

- Reference WOFF2 SHA-256: `3100e775e8616cd2611beecfa23a4263d7037586789b43f035236a2e6fbd4c62`
- Embedded SFNT SHA-256: `03492ce7cbb5ca54283b27bc7fd32b91e7f086cdf127d471670ed1d782784300`
- Reference italic WOFF2 SHA-256: `7291b5970da2237441273c03b424a504b70b18f09791473fab99687dcc314720`
- Embedded italic SFNT SHA-256: `7b756fc90351b78736e94b5214f1b0172c825dc35571055bc7f21bb55284a923`
- Conversion: `fonttools ttLib.woff2 decompress`
- Verification: recompressing and decompressing the SFNT produces the same
  SFNT SHA-256.

The format conversion changes no font tables; it is required because GPUI's
in-memory font source consumes SFNT bytes directly.

GPUI's macOS text system matches loaded faces by their `OS/2` weight and does
not instantiate variable weight axes. Registering only the two variable defaults
made 500/600/700 resolve to 400. `Inter-{Regular,Medium,SemiBold,Bold}*.ttf` are
static instances of those same pinned sources (wght 400/500/600/700),
for both roman and italic. They retain the Inter typographic family, with distinct
style and PostScript names. The variable originals remain as reproducible sources.

Reproduce and verify with the fontTools scripts in
`docs/parity/captures/20261110-smoke-findings/fixtures/`.

## Symbols and code

Every client bundles the same four families, so no text depends on a
system font: Inter for UI text, Lilex for code, DejaVu Sans for the
symbols Inter lacks, and Noto Sans JP for Japanese.

- `DejaVuSans.ttf` and `DejaVuSans-Bold.ttf` are unmodified files from the
  DejaVu fonts 2.37 release (`dejavu-fonts-ttf-2.37.zip`,
  github.com/dejavu-fonts/dejavu-fonts); the license is
  `DejaVu-LICENSE.txt` (Bitstream Vera license, DejaVu changes public
  domain). SHA-256: regular
  `7da195a74c55bef988d0d48f9508bd5d849425c1770dba5d7bfc6ce9ed848954`, bold
  `e6476c1b80502924294eed40894c5b18e06c181444ca953e5334262df9c27724`.
  `TYPOGRAPHY.symbol_family` names it second in every fallback chain. It is
  the one widely licensed family that covers every symbol the UI draws
  (arrows, ⌘ ⌥ ⌃ ⇧ ⏎ ⎇, ☐ ☑, ✓ ✦ ☤, 𝕏); each Noto symbol family covers
  only part of them. The shell test
  `every_symbol_the_ui_draws_is_in_a_bundled_font` fails when the UI starts
  drawing a symbol no bundled font has.
- Lilex (`Lilex-Regular.ttf`, `Lilex-Bold.ttf`, license `Lilex-OFL.txt`) is the
  monospace family (`MONO_FONT`) on every platform; the desktop embeds the
  same files the web bundle ships.
- Noto Sans JP (`NotoSansJP-Variable.ttf`, OFL,
  license `NotoSansJP-OFL.txt`; one variable face, `wght` 100 to 900,
  default instance Thin) is `TYPOGRAPHY.japanese_family`, third in every
  fallback chain, before the system CJK families (which then only draw Han
  characters it lacks). The desktop embeds the file the web bundle ships;
  macOS draws Japanese in it instead of Hiragino (decision of 2026-12-05).
  SHA-256 `c2f3b4d463500a2ddcd3849cded1fceeb9fd6d1c32e6cbecd568453ba50fc68f`.
  `crates/editor-view/tests/bundled_fonts.rs` draws 語 at Thin, Regular and
  Bold on the platform's own text system and requires the weights to
  differ (CoreText on macOS, the shared shaper on Linux with vorpal
  77269c4c).
