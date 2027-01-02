//! Main-thread feedback for discrete actions.
#[cfg(target_os = "ios")]
use objc2_ui_kit::{UIImpactFeedbackStyle as Style, UINotificationFeedbackType as Notice};

#[cfg(all(test, not(target_os = "ios")))]
thread_local! { static COUNTS: std::cell::Cell<[usize;6]> = const {std::cell::Cell::new([0;6])}; }

#[cfg(all(test, not(target_os = "ios")))]
pub(crate) fn take_counts() -> [usize; 6] {
    COUNTS.replace([0; 6])
}

macro_rules! feedback {
    ($name:ident,$index:literal,$mtm:ident,$body:expr) => {
        pub fn $name() {
            #[cfg(target_os = "ios")]
            if let Some($mtm) = objc2::MainThreadMarker::new() {
                $body;
            }
            #[cfg(all(test, not(target_os = "ios")))]
            COUNTS.with(|counts| {
                let mut current = counts.get();
                current[$index] += 1;
                counts.set(current);
            });
        }
    };
}

#[cfg(target_os = "ios")]
#[allow(deprecated)] // The view-independent initializer supports iOS 17.
fn impact(mtm: objc2::MainThreadMarker, style: Style) {
    use objc2::MainThreadOnly;
    use objc2_ui_kit::UIImpactFeedbackGenerator as Impact;
    Impact::initWithStyle(Impact::alloc(mtm), style).impactOccurred();
}

feedback!(light_impact, 0, m, impact(m, Style::Light));
feedback!(medium_impact, 1, m, impact(m, Style::Medium));
feedback!(soft_impact, 2, m, impact(m, Style::Soft));
feedback!(
    selection,
    3,
    m,
    objc2_ui_kit::UISelectionFeedbackGenerator::new(m).selectionChanged()
);
feedback!(
    success,
    4,
    m,
    objc2_ui_kit::UINotificationFeedbackGenerator::new(m).notificationOccurred(Notice::Success)
);
feedback!(
    warning,
    5,
    m,
    objc2_ui_kit::UINotificationFeedbackGenerator::new(m).notificationOccurred(Notice::Warning)
);

#[cfg(all(test, not(target_os = "ios")))]
#[test]
fn records_each_feedback_kind() {
    COUNTS.set([0; 6]);
    light_impact();
    medium_impact();
    soft_impact();
    selection();
    success();
    warning();
    assert_eq!(COUNTS.get(), [1; 6]);
}
