mod highlight_golden;
mod reference_tokens;
#[path = "../support/mod.rs"]
mod support;

#[test]
fn lossless_lazy_grammar_behavior() {
    highlight_golden::lazy_concurrent_loading_preserves_every_highlight_golden();
    reference_tokens::compressed_tables_keep_the_existing_script_reference_tokens();
    reference_tokens::compressed_nginx_keeps_comments_numbers_and_utf8_ranges();
    reference_tokens::cmake_aliases_preserve_function_and_comment_captures();
}
