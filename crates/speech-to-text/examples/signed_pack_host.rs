//! A host for testing signed native pack admission; never shipped. It runs
//! the speech worker exactly as the app does, except that the pack inventory
//! trust (public key, version and target) comes from the test instead of the
//! release build:
//!
//! `CHRO_TEST_PACK_PUBLIC_KEY=<minisign public key> CHRO_TEST_PACK_VERSION=…
//! CHRO_TEST_PACK_TARGET=… signed_pack_host --speech-worker <model dir> <pack cache>`
//!
//! Signed with the publisher identity and hardened runtime, it must admit an
//! engine signed with the same certificate and reject every other one.
fn main() {
    let packs = |cache: &std::path::Path| {
        let setting =
            |name: &str| std::env::var(name).map_err(|_| anyhow::anyhow!("{name} is required"));
        native_packs::Config::new(
            "https://packs.invalid/",
            cache,
            &setting("CHRO_TEST_PACK_VERSION")?,
            &setting("CHRO_TEST_PACK_TARGET")?,
            &setting("CHRO_TEST_PACK_PUBLIC_KEY")?,
        )
    };
    if !speech_to_text::worker::run_if_requested(packs) {
        eprintln!("usage: signed_pack_host --speech-worker <model dir> <pack cache>");
        std::process::exit(2);
    }
}
