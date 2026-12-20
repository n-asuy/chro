# Native grammar table storage

This crate restores losslessly compressed integer tables only when a language
is requested. It preserves the generated language structure, lexer, scanners
and queries from the checksum-verified packages in `grammars.json`. Dependency
sources remain untouched. Python 3 and the native host C compiler are build
prerequisites; cross builds run extraction on the build host and compile parser
code for the target. Integer payloads are stored in the target byte order.

The generated Rust language entry points resolve references before native archive
extraction. The original scanner members are reused, and the original parser/table
members become unreachable. A linked-symbol audit must verify this in the release
artifact. Four language functions shared by distinct grammar providers (shell,
Python and both typed-script variants) retain their original archive selection;
this crate does not interpose on those ambiguous symbols.

The fixture inputs are the published packages' existing samples, attributed by
package, version and path in `tests/inputs.json`. Existing dependency licenses
continue to apply. `--no-default-features` leaves all original native grammar
entry points intact and is used to freeze the original highlighting output.
The golden test compares full HTML and application semantic token byte ranges
for every catalog name and alias, and checks concurrent first-use loading.

The build resolves the grammar packages in the workspace lockfile with
`cargo metadata --locked` for the build host. It copies the selected C files
and headers into a temporary directory under `OUT_DIR` before running the
first extractor. This keeps extraction independent of later registry cleanup
by concurrent jobs. Each parser and the CMake scanner are checked against
their SHA-256 in `grammars.json` before use. As with other Cargo inputs, the
sources must remain available while Cargo resolves them and the copy runs.
