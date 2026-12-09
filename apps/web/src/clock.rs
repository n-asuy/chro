//! Browser clock: ticks from `performance.now()` relative to the moment the
//! host view started, wall time from `Date.now()`, timers from `setTimeout`,
//! and the locale, time zone and motion preference the browser reports.
//!
//! Background tabs throttle timers, so a sleep may resolve late; it never
//! resolves early, because it compares against the monotonic clock rather
//! than counting timer firings.

use std::cell::RefCell;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use js_sys::{Array, Intl, Object, Reflect};
use ui_core::host::{Clock, Environment, HostError, HostFuture, Platform, Tick};
use wasm_bindgen::JsCast as _;

use crate::js::{Timeout, ready};

/// `setTimeout` takes a signed 32-bit delay; longer sleeps re-arm.
const LONGEST_TIMER_MILLISECONDS: f64 = i32::MAX as f64;

pub struct WebClock {
    origin_milliseconds: f64,
}

impl WebClock {
    /// A clock whose tick zero is now.
    pub fn new() -> Self {
        Self {
            origin_milliseconds: now_milliseconds(),
        }
    }
}

impl Default for WebClock {
    fn default() -> Self {
        Self::new()
    }
}

fn now_milliseconds() -> f64 {
    web_sys::window()
        .and_then(|window| window.performance())
        .map_or_else(js_sys::Date::now, |performance| performance.now())
}

impl Clock for WebClock {
    fn monotonic(&self) -> Tick {
        let elapsed = (now_milliseconds() - self.origin_milliseconds).max(0.0);
        // Saturating float-to-integer conversion.
        Tick((elapsed * 1000.0) as u64)
    }

    fn unix_millis(&self) -> i64 {
        js_sys::Date::now() as i64
    }

    fn sleep_until(&self, deadline: Tick) -> HostFuture<()> {
        if deadline <= self.monotonic() {
            return ready(Ok(()));
        }
        Box::pin(Sleep {
            origin_milliseconds: self.origin_milliseconds,
            deadline,
            timer: None,
            fired: Rc::default(),
        })
    }

    fn environment(&self) -> Environment {
        Environment {
            locale: locale(),
            timezone: timezone(),
            reduced_motion: reduced_motion(),
            platform: Platform::Web,
        }
    }

    fn timezone_name(&self, iana: String, locale: String) -> HostFuture<Option<String>> {
        ready(Ok(generic_zone_name(&iana, &locale)))
    }
}

/// The browser's preferred language as a BCP 47 tag, `en-US` when it
/// reports none.
pub(crate) fn locale() -> String {
    web_sys::window()
        .and_then(|window| window.navigator().language())
        .filter(|language| !language.is_empty())
        .unwrap_or_else(|| "en-US".to_owned())
}

/// The IANA zone the browser resolves for this user, UTC when it has none.
pub(crate) fn timezone() -> String {
    let options = Intl::DateTimeFormat::new(&Array::new(), &Object::new()).resolved_options();
    Reflect::get(&options, &"timeZone".into())
        .ok()
        .and_then(|zone| zone.as_string())
        .filter(|zone| !zone.is_empty())
        .unwrap_or_else(|| "UTC".to_owned())
}

pub(crate) const REDUCED_MOTION_QUERY: &str = "(prefers-reduced-motion: reduce)";

pub(crate) fn reduced_motion() -> bool {
    web_sys::window()
        .and_then(|window| window.match_media(REDUCED_MOTION_QUERY).ok().flatten())
        .is_some_and(|query| query.matches())
}

/// The localized generic name of a zone ("Pacific Time"), or `None` when the
/// browser does not know the zone or the locale.
fn generic_zone_name(iana: &str, locale: &str) -> Option<String> {
    let options = Object::new();
    Reflect::set(&options, &"timeZone".into(), &iana.into()).ok()?;
    Reflect::set(&options, &"timeZoneName".into(), &"longGeneric".into()).ok()?;
    let intl = Reflect::get(&js_sys::global(), &"Intl".into()).ok()?;
    let constructor = Reflect::get(&intl, &"DateTimeFormat".into()).ok()?;
    // Constructed through Reflect so the RangeError an unknown zone or
    // locale throws comes back as an error instead of unwinding.
    let arguments = Array::of2(&Array::of1(&locale.into()), &options);
    let format: Intl::DateTimeFormat =
        Reflect::construct(constructor.unchecked_ref::<js_sys::Function>(), &arguments)
            .ok()?
            .unchecked_into();
    format
        .format_to_parts(&js_sys::Date::new_0())
        .iter()
        .find_map(|part| {
            let kind = Reflect::get(&part, &"type".into()).ok()?.as_string()?;
            if kind != "timeZoneName" {
                return None;
            }
            Reflect::get(&part, &"value".into()).ok()?.as_string()
        })
}

struct Sleep {
    origin_milliseconds: f64,
    deadline: Tick,
    timer: Option<Timeout>,
    fired: Rc<RefCell<(bool, Option<Waker>)>>,
}

impl Future for Sleep {
    type Output = Result<(), HostError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let elapsed = (now_milliseconds() - self.origin_milliseconds).max(0.0);
        let remaining = self.deadline.0 as f64 / 1000.0 - elapsed;
        if remaining <= 0.0 {
            self.timer = None;
            return Poll::Ready(Ok(()));
        }
        let fired = std::mem::replace(&mut self.fired.borrow_mut().0, false);
        if fired {
            // Timers round; one that fired a little early is re-armed.
            self.timer = None;
        }
        self.fired.borrow_mut().1 = Some(cx.waker().clone());
        if self.timer.is_none() {
            let state = self.fired.clone();
            let delay = remaining.ceil().min(LONGEST_TIMER_MILLISECONDS) as i32;
            match Timeout::new(delay, move || {
                let mut state = state.borrow_mut();
                state.0 = true;
                if let Some(waker) = state.1.take() {
                    waker.wake();
                }
            }) {
                Ok(timer) => self.timer = Some(timer),
                Err(error) => return Poll::Ready(Err(error)),
            }
        }
        Poll::Pending
    }
}

#[cfg(test)]
mod tests;
