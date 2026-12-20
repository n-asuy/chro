#!/usr/bin/env python3
"""Build lossless native parser table blobs without modifying dependency sources."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib


def run_compiler(command):
    result = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                            text=True, errors="replace")
    if result.returncode:
        # cl.exe writes diagnostics to stdout; preserve those on build failures.
        sys.stderr.write(result.stdout)
        result.check_returncode()


def lex_layout_checks(types, namespace):
    """Only flatten structs proven to be consecutive uint16 fields on both ABIs."""
    checks = []
    for dtype in sorted(types & {"TSLexMode", "TSLexerMode"}):
        fields = ["lex_state", "external_lex_state"]
        if dtype == "TSLexerMode":
            fields.append("reserved_word_set_id")
        conditions = [f"sizeof({dtype}) == {2 * len(fields)}"]
        for index, field in enumerate(fields):
            conditions.extend([
                f"sizeof((({dtype} *)0)->{field}) == 2",
                f"offsetof({dtype}, {field}) == {index * 2}",
            ])
        checks.append(f"typedef char {namespace}_{dtype}_layout[({' && '.join(conditions)}) ? 1 : -1];\n")
    return "".join(checks)


def transform(source, raw, spans, function, offsets, packed):
    """Keep the generated parser's ABI/code; change only integer-array storage."""
    namespace = "chro_compact_" + function.removeprefix("tree_sitter_")
    edits = []
    for match, end in spans:
        dtype, name, dimensions = match.group(1, 2, 3)
        dims = re.findall(r"\[([^]]*)\]", dimensions)
        pointer = dtype + " *" if len(dims) == 1 else dtype + " (*)" + "".join("[" + d + "]" for d in dims[1:])
        replacement = f"#define {name} ((const {pointer})({namespace}_tables + {offsets[name]}))\n"
        edits.append((match.start(), end, replacement))
    for start, end, replacement in reversed(edits):
        source = source[:start] + replacement + source[end:]
    source = f"static const unsigned char *{namespace}_tables;\n" + source
    pattern = re.compile(r"TS_PUBLIC const TSLanguage \*" + function + r"\(void\)\s*\{\s*static const TSLanguage language = \{")
    source, count = pattern.subn(
        f"static const void *{namespace}_initialize(const unsigned char *tables) {{\n"
        f"  {namespace}_tables = tables;\n  static TSLanguage language;\n  language = (TSLanguage) {{", source
    )
    if count != 1:
        raise ValueError("Expected one language initializer: " + function)
    source += f'''\nstruct ChroPackedLanguage {{
  const unsigned char *packed;
  size_t packed_len;
  size_t raw_len;
  const void *(*initialize)(const unsigned char *);
}};
extern const void *chro_load_syntax(const struct ChroPackedLanguage *);
static const unsigned char {namespace}_bytes[] = {{
'''
    source += "\n".join(",".join(str(v) for v in packed[i:i+32]) + "," for i in range(0, len(packed), 32))
    source += f'''\n}};
static const struct ChroPackedLanguage {namespace}_descriptor = {{
  {namespace}_bytes, {len(packed)}, {len(raw)}, {namespace}_initialize
}};
const void *{namespace}(void) {{
  return chro_load_syntax(&{namespace}_descriptor);
}}\n'''
    return source, namespace


def snapshot_sources(manifest, directory, scanner_only):
    """Resolve locked packages with Cargo and stage inputs before running any extractors."""
    # Cargo exports flags for the outer target, but metadata probes the build host.
    env = os.environ.copy()
    env.pop("CARGO_ENCODED_RUSTFLAGS", None)
    metadata = json.loads(subprocess.check_output([
        os.environ["CARGO"], "metadata", "--format-version=1", "--locked",
        "--filter-platform", os.environ["HOST"],
    ], env=env))
    packages = {(p["name"], p["version"]): Path(p["manifest_path"]).parent
                for p in metadata["packages"] if (p["source"] or "").startswith("registry+")}
    for row in manifest:
        package = row["package"]
        if not row["compressed"] or (scanner_only and package != "arborium-cmake"):
            continue
        root = packages[package, row["version"]]
        target = directory / package
        headers = Path(row["parser"]).parent / "tree_sitter"
        shutil.copytree(root / headers, target / headers)
        if not scanner_only:
            shutil.copyfile(root / row["parser"], target / row["parser"])
        if package == "arborium-cmake":
            shutil.copyfile(root / row["scanner"], target / row["scanner"])


def verified_source(path, expected):
    data = path.read_bytes()
    if hashlib.sha256(data).hexdigest() != expected:
        raise RuntimeError(f"SHA-256 mismatch for {path}")
    return data.decode("utf-8").replace("\r\n", "\n")


def cmake_scanner(sources, output, manifest):
    """Initialize the pinned scanner's full state, including empty resets."""
    row = next(row for row in manifest if row["package"] == "arborium-cmake")
    original = sources / row["package"] / row["scanner"]
    source = verified_source(original, row["scanner_sha256"])
    replacements = [
        ("  LINE_COMMENT,\n", "  LINE_COMMENT,\n  TOKEN_NONE,\n"),
        ("  return ts_malloc(sizeof(struct TreeSitterCMakeState));",
         "  struct TreeSitterCMakeState *state = ts_malloc(sizeof(*state));\n"
         "  state->level = 0;\n  state->token = TOKEN_NONE;\n  return state;"),
        ("    state->level = 0;\n  }\n}",
         "    state->level = 0;\n    state->token = TOKEN_NONE;\n  }\n}"),
    ]
    for before, after in replacements:
        if source.count(before) != 1:
            raise RuntimeError("Unexpected pinned CMake scanner initialization")
        source = source.replace(before, after)
    source = source.replace("tree_sitter_cmake_external_scanner_", "chro_cmake_external_scanner_")
    directory = output / "cmake-scanner"
    directory.mkdir(parents=True, exist_ok=True)
    shutil.copytree(original.parent / "src/tree_sitter", directory / "tree_sitter", dirs_exist_ok=True)
    generated = directory / "scanner.c"
    generated.write_text(source)
    return generated


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--compiler", required=True)
    parser.add_argument("--msvc-host", action="store_true")
    parser.add_argument("--scanner-only", action="store_true")
    parser.add_argument("--target-endian", choices=["little", "big"], required=True)
    args = parser.parse_args()
    manifest = json.loads(Path(__file__).with_name("grammars.json").read_text())
    with tempfile.TemporaryDirectory(dir=args.output) as directory:
        sources = Path(directory)
        snapshot_sources(manifest, sources, args.scanner_only)
        compile_tables(args, manifest, sources)


def compile_tables(args, manifest, sources):
    compiler = json.loads(args.compiler)
    report, files, wrappers = [], [str(cmake_scanner(sources, args.output, manifest))], []
    if args.scanner_only:
        (args.output / "files.json").write_text(json.dumps(files))
        return
    for row in manifest:
        if not row["compressed"]:
            continue
        original = sources / row["package"] / row["parser"]
        source = verified_source(original, row["sha256"])
        spans = []
        for match in re.finditer(r"^static const (uint16_t|uint32_t|TSLexMode|TSLexerMode) (ts_\w+)((?:\[[^]\n]*\])+)\s*=\s*\{", source, re.M):
            end = source.index("\n};", match.end()) + 3
            spans.append((match, end))
        if not spans:
            raise RuntimeError("No integral parser tables: " + row["package"])
        output = args.output / row["function"]
        output.mkdir(parents=True, exist_ok=True)
        shutil.copytree(original.parent / "tree_sitter", output / "tree_sitter", dirs_exist_ok=True)
        prefix = source[:source.index("static const")]
        layout_checks = lex_layout_checks({match.group(1) for match, _ in spans}, row["function"])
        extractor = prefix + "\n#include <stdio.h>\n#include <stddef.h>\n" + layout_checks
        if args.msvc_host:
            extractor += "#include <fcntl.h>\n#include <io.h>\n"
        for match, end in spans:
            extractor += source[match.start():end] + "\n"
        extractor += "int main(void) {\n"
        if args.msvc_host:
            extractor += "_setmode(_fileno(stdout), _O_BINARY);\n"
        for match, _ in spans:
            name = match.group(2)
            extractor += f"{{ uint64_t n = sizeof({name}); if (fwrite(&n, 8, 1, stdout) != 1 || fwrite({name}, 1, n, stdout) != n) return 1; }}\n"
        extractor += "return 0; }\n"
        extract_source = output / "extract.c"
        extract_source.write_text(extractor)
        executable = output / ("extract.exe" if args.msvc_host else "extract")
        command = compiler + (["/nologo", str(extract_source), "/Fe" + str(executable)] if args.msvc_host else [str(extract_source), "-o", str(executable)])
        run_compiler(command)
        extracted = subprocess.check_output([str(executable)])
        executable.unlink()
        extract_source.unlink()
        raw, offsets, cursor = bytearray(), {}, 0
        for match, _ in spans:
            length = int.from_bytes(extracted[cursor:cursor+8], sys.byteorder)
            cursor += 8
            array = extracted[cursor:cursor+length]
            if len(array) != length:
                raise RuntimeError("Truncated extractor output")
            cursor += length
            width = 4 if match.group(1) == "uint32_t" else 2
            if sys.byteorder != args.target_endian:
                array = b"".join(array[i:i+width][::-1] for i in range(0, len(array), width))
            raw.extend(bytes((-len(raw)) % 8))
            offsets[match.group(2)] = len(raw)
            raw.extend(array)
        if cursor != len(extracted):
            raise RuntimeError("Unexpected extractor output")
        packed = zlib.compress(raw, 9)
        assert zlib.decompress(packed) == raw
        transformed, namespace = transform(source, raw, spans, row["function"], offsets, packed)
        transformed += "\n#include <stddef.h>\n" + layout_checks
        generated = output / "parser.c"
        generated.write_text(transformed)
        files.append(str(generated))
        function = row["function"]
        wrappers.append(f'''unsafe extern "C" {{ fn {namespace}() -> *const std::ffi::c_void; }}
#[no_mangle]
unsafe extern "C" fn {function}() -> *const std::ffi::c_void {{ unsafe {{ {namespace}() }} }}
''')
        report.append({**row, "raw_bytes":len(raw), "compressed_bytes":len(packed), "raw_sha256":hashlib.sha256(raw).hexdigest(), "arrays":list(offsets)})
        print(f"packed {row['package']}: {len(raw)} -> {len(packed)} bytes", file=sys.stderr, flush=True)
    wrappers.append("const GETTERS: &[unsafe extern \"C\" fn() -> *const std::ffi::c_void] = &[" + ",".join(r["function"] for r in report) + "];\n")
    (args.output / "wrappers.rs").write_text("\n".join(wrappers))
    (args.output / "files.json").write_text(json.dumps(files))
    (args.output / "table-sizes.json").write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()
