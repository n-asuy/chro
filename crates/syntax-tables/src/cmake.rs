//! Strong entry points select the initialized scanner for both table modes.
//! All five are provided so the original archive's scanner object is never
//! extracted alongside this one, including under MSVC's native linker.

use std::ffi::{c_char, c_uint, c_void};

unsafe extern "C" {
    fn chro_cmake_external_scanner_create() -> *mut c_void;
    fn chro_cmake_external_scanner_destroy(state: *mut c_void);
    fn chro_cmake_external_scanner_serialize(state: *mut c_void, buffer: *mut c_char) -> c_uint;
    fn chro_cmake_external_scanner_deserialize(
        state: *mut c_void,
        buffer: *const c_char,
        length: c_uint,
    );
    fn chro_cmake_external_scanner_scan(
        state: *mut c_void,
        lexer: *mut c_void,
        valid_symbols: *const bool,
    ) -> bool;
}

#[no_mangle]
unsafe extern "C" fn tree_sitter_cmake_external_scanner_create() -> *mut c_void {
    unsafe { chro_cmake_external_scanner_create() }
}

#[no_mangle]
unsafe extern "C" fn tree_sitter_cmake_external_scanner_destroy(state: *mut c_void) {
    unsafe { chro_cmake_external_scanner_destroy(state) }
}

#[no_mangle]
unsafe extern "C" fn tree_sitter_cmake_external_scanner_serialize(
    state: *mut c_void,
    buffer: *mut c_char,
) -> c_uint {
    unsafe { chro_cmake_external_scanner_serialize(state, buffer) }
}

#[no_mangle]
unsafe extern "C" fn tree_sitter_cmake_external_scanner_deserialize(
    state: *mut c_void,
    buffer: *const c_char,
    length: c_uint,
) {
    unsafe { chro_cmake_external_scanner_deserialize(state, buffer, length) }
}

#[no_mangle]
unsafe extern "C" fn tree_sitter_cmake_external_scanner_scan(
    state: *mut c_void,
    lexer: *mut c_void,
    valid_symbols: *const bool,
) -> bool {
    unsafe { chro_cmake_external_scanner_scan(state, lexer, valid_symbols) }
}

pub(super) fn ensure_linked() {
    std::hint::black_box([
        tree_sitter_cmake_external_scanner_create as *const (),
        tree_sitter_cmake_external_scanner_destroy as *const (),
        tree_sitter_cmake_external_scanner_serialize as *const (),
        tree_sitter_cmake_external_scanner_deserialize as *const (),
        tree_sitter_cmake_external_scanner_scan as *const (),
    ]);
}
