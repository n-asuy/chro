use std::time::Duration;

use ui_core::host::{Platform, Tick, contract_tests};
use wasm_bindgen_test::wasm_bindgen_test;

use super::*;
use crate::test_support::sleep;

#[wasm_bindgen_test]
async fn the_clock_follows_the_host_contract() {
    let clock = WebClock::new();
    contract_tests::clock_reads(&clock).await;
    // A real clock: nothing to advance, time reaches the deadline itself.
    contract_tests::clock_sleep_until(&clock, |_| {}).await;
}

#[wasm_bindgen_test]
async fn sleeps_never_resolve_before_their_deadline() {
    let clock = WebClock::new();
    for milliseconds in [1, 16, 40] {
        let deadline = clock
            .monotonic()
            .saturating_add(Duration::from_millis(milliseconds));
        clock.sleep_until(deadline).await.unwrap();
        assert!(clock.monotonic() >= deadline, "{milliseconds} ms");
    }
}

#[wasm_bindgen_test]
async fn a_dropped_sleep_clears_its_timer() {
    let clock = WebClock::new();
    let mut sleep_future =
        clock.sleep_until(clock.monotonic().saturating_add(Duration::from_millis(20)));
    // Poll once so the timer is armed, then drop it before it fires.
    assert!(futures::FutureExt::now_or_never(&mut sleep_future).is_none());
    drop(sleep_future);
    // A fired callback of a dropped closure would throw; waiting past the
    // deadline shows the timer was cleared.
    sleep(60).await;
}

#[wasm_bindgen_test]
fn ticks_count_microseconds_from_the_clock_start() {
    let clock = WebClock::new();
    let first = clock.monotonic();
    assert!(
        first < Tick(1_000_000),
        "a new clock starts near zero: {first:?}"
    );
    let wall = clock.unix_millis();
    assert!((wall - js_sys::Date::now() as i64).abs() < 1_000);
}

#[wasm_bindgen_test]
fn the_environment_is_the_browser_s() {
    let environment = WebClock::new().environment();
    assert_eq!(environment.platform, Platform::Web);
    let navigator_language = web_sys::window().unwrap().navigator().language().unwrap();
    assert_eq!(environment.locale, navigator_language);
    assert!(environment.timezone.contains('/') || environment.timezone == "UTC");
}

#[wasm_bindgen_test]
fn zone_names_are_localized_generic_names() {
    let clock = WebClock::new();
    let name = |zone: &str, locale: &str| {
        futures::executor::block_on(clock.timezone_name(zone.into(), locale.into())).unwrap()
    };
    assert_eq!(
        name("America/Los_Angeles", "en").as_deref(),
        Some("Pacific Time")
    );
    assert_eq!(name("Not/AZone", "en"), None);
    let japanese = name("America/Los_Angeles", "ja").expect("a Japanese name");
    assert_ne!(japanese, "Pacific Time");
}
