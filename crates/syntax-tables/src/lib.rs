//! Lossless storage for generated native grammar tables.
//!
//! The language ABI, lexer and highlight queries remain unchanged. The pinned
//! CMake scanner also receives a deterministic initial/empty state.
//! Integral table bytes are restored once, when that language is requested.

mod cmake;

#[cfg(feature = "compressed")]
mod packed {
    use std::{
        collections::HashMap,
        ffi::c_void,
        io::Read as _,
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc, Mutex, OnceLock,
        },
    };

    #[repr(C)]
    struct Descriptor {
        packed: *const u8,
        packed_len: usize,
        raw_len: usize,
        initialize: unsafe extern "C" fn(*const u8) -> *const c_void,
    }

    struct Loaded {
        // Native uint16/uint32 arrays need alignment; Vec<u8> does not promise it.
        // Retain the aligned allocation for the process lifetime of the grammar.
        _tables: Box<[u64]>,
        language: usize,
    }

    type Cell = Arc<OnceLock<Loaded>>;
    static LANGUAGES: OnceLock<Mutex<HashMap<usize, Cell>>> = OnceLock::new();
    static LOAD_COUNT: AtomicUsize = AtomicUsize::new(0);
    static RAW_BYTES: AtomicUsize = AtomicUsize::new(0);

    #[no_mangle]
    unsafe extern "C" fn chro_load_syntax(descriptor: *const Descriptor) -> *const c_void {
        // Descriptors are immutable generated C statics linked into this module.
        let descriptor_ref = unsafe { &*descriptor };
        let cell = {
            let mut languages = LANGUAGES
                .get_or_init(|| Mutex::new(HashMap::new()))
                .lock()
                .expect("grammar registry lock");
            Arc::clone(languages.entry(descriptor as usize).or_default())
        };
        let loaded = cell.get_or_init(|| {
            let packed = unsafe {
                std::slice::from_raw_parts(descriptor_ref.packed, descriptor_ref.packed_len)
            };
            let mut tables = vec![0_u64; descriptor_ref.raw_len.div_ceil(8)].into_boxed_slice();
            let bytes = unsafe {
                std::slice::from_raw_parts_mut(
                    tables.as_mut_ptr().cast::<u8>(),
                    descriptor_ref.raw_len,
                )
            };
            let mut decoder = flate2::read::ZlibDecoder::new(packed);
            decoder
                .read_exact(bytes)
                .expect("decode generated syntax tables");
            assert_eq!(
                decoder.read(&mut [0_u8]).expect("verify syntax checksum"),
                0
            );
            let language = unsafe { (descriptor_ref.initialize)(bytes.as_ptr()) };
            assert!(
                !language.is_null(),
                "generated grammar must return a language"
            );
            LOAD_COUNT.fetch_add(1, Ordering::Relaxed);
            RAW_BYTES.fetch_add(descriptor_ref.raw_len, Ordering::Relaxed);
            Loaded {
                _tables: tables,
                language: language as usize,
            }
        });
        loaded.language as *const c_void
    }

    include!(concat!(env!("OUT_DIR"), "/wrappers.rs"));

    pub(super) fn ensure_linked() {
        // The Rust definitions precede native archive extraction. Only the
        // original scanner members remain needed; original parser/table members
        // are not extracted. Taking addresses never requests a language.
        std::hint::black_box(GETTERS.as_ptr());
    }

    pub(super) fn statistics() -> (usize, usize) {
        (
            LOAD_COUNT.load(Ordering::Relaxed),
            RAW_BYTES.load(Ordering::Relaxed),
        )
    }
}

/// Keep the lazy grammar entry points in the final link, without loading data.
pub fn ensure_linked() {
    cmake::ensure_linked();
    #[cfg(feature = "compressed")]
    packed::ensure_linked();
}

/// Number of restored languages and their total uncompressed table bytes.
pub fn loaded_tables() -> (usize, usize) {
    #[cfg(feature = "compressed")]
    {
        packed::statistics()
    }
    #[cfg(not(feature = "compressed"))]
    {
        (0, 0)
    }
}

#[cfg(test)]
mod tests {
    use parser::code_syntax::{SyntaxDocument, SyntaxMode, SyntaxTag};

    #[test]
    fn cmake_scanner_empty_deserialize_clears_a_previous_bracket_token() {
        use std::ffi::{c_char, c_uint, c_void};
        unsafe extern "C" {
            fn tree_sitter_cmake_external_scanner_create() -> *mut c_void;
            fn tree_sitter_cmake_external_scanner_destroy(state: *mut c_void);
            fn tree_sitter_cmake_external_scanner_deserialize(
                state: *mut c_void,
                buffer: *const c_char,
                length: c_uint,
            );
            fn tree_sitter_cmake_external_scanner_serialize(
                state: *mut c_void,
                buffer: *mut c_char,
            ) -> c_uint;
        }
        // The checksum-pinned scanner serializes two native unsigned fields:
        // bracket level and token. Token 1 is BRACKET_ARGUMENT_CONTENT; neutral
        // token 7 must not match either an argument or comment bracket state.
        let previous: Vec<_> = [3_u32, 1].into_iter().flat_map(u32::to_ne_bytes).collect();
        let neutral: Vec<_> = [0_u32, 7].into_iter().flat_map(u32::to_ne_bytes).collect();
        let mut fresh = [0_u8; 1024];
        let mut round_trip = [0_u8; 1024];
        let mut reset = [0_u8; 1024];
        let (fresh_len, round_trip_len, reset_len) = unsafe {
            let state = tree_sitter_cmake_external_scanner_create();
            assert!(!state.is_null());
            let initial =
                tree_sitter_cmake_external_scanner_serialize(state, fresh.as_mut_ptr().cast());
            tree_sitter_cmake_external_scanner_deserialize(
                state,
                previous.as_ptr().cast(),
                previous.len() as c_uint,
            );
            let first =
                tree_sitter_cmake_external_scanner_serialize(state, round_trip.as_mut_ptr().cast());
            tree_sitter_cmake_external_scanner_deserialize(state, std::ptr::null(), 0);
            let second =
                tree_sitter_cmake_external_scanner_serialize(state, reset.as_mut_ptr().cast());
            tree_sitter_cmake_external_scanner_destroy(state);
            (initial as usize, first as usize, second as usize)
        };
        assert_eq!(&fresh[..fresh_len], neutral);
        assert_eq!(&round_trip[..round_trip_len], previous);
        assert_eq!(&reset[..reset_len], neutral);
    }

    #[test]
    fn standalone_harness_links_and_runs_original_external_scanners() {
        // The standalone lib-test binary must link the parser's native grammar
        // providers too. Otherwise MSVC retains our exported compact entry
        // points but cannot resolve their original external scanner symbols.
        super::ensure_linked();
        let source = "text = <<~TEXT\nnative scanner\nTEXT\n";
        let document = SyntaxDocument::parse(source, SyntaxMode::Code("ruby".into())).unwrap();
        assert!(document.tokens.iter().any(|token| {
            matches!(token.tag, SyntaxTag::String | SyntaxTag::SpecialString)
                && source[token.range.clone()].contains("native scanner")
        }));
        #[cfg(feature = "compressed")]
        assert!(super::loaded_tables().0 > 0);
    }
}
