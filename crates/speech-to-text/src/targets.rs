//! Composer registration for keyboard dictation. Card targets require focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposerKind {
    Window,
    Card,
}

#[derive(Default)]
pub struct Composers(Vec<(String, ComposerKind, usize)>);

impl Composers {
    pub fn register(&mut self, id: &str, kind: ComposerKind) {
        if let Some((_, k, copies)) = self.0.iter_mut().find(|(scope, _, _)| scope == id) {
            *k = kind;
            *copies += 1;
        } else {
            self.0.push((id.into(), kind, 1));
        }
    }
    /// True when the final copy has gone; callers finish into the original draft.
    pub fn unregister(&mut self, id: &str) -> bool {
        let Some(i) = self.0.iter().position(|(scope, _, _)| scope == id) else {
            return true;
        };
        self.0[i].2 -= 1;
        if self.0[i].2 == 0 {
            self.0.remove(i);
            true
        } else {
            false
        }
    }
    pub fn target(&self, focused: Option<&str>, active: Option<&str>) -> Option<&str> {
        if let Some(found) = focused.and_then(|id| self.0.iter().find(|(scope, _, _)| scope == id))
        {
            return Some(&found.0);
        }
        let own = |entry: &&(String, ComposerKind, usize)| entry.1 == ComposerKind::Window;
        active
            .and_then(|id| self.0.iter().filter(own).find(|(scope, _, _)| scope == id))
            .or_else(|| self.0.iter().find(own))
            .map(|(scope, _, _)| scope.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shortcut_prefers_focus_then_last_window_then_first_window() {
        let mut c = Composers::default();
        c.register("main", ComposerKind::Window);
        c.register("card:x", ComposerKind::Card);
        assert_eq!(c.target(Some("card:x"), None), Some("card:x"));
        assert_eq!(c.target(None, Some("card:x")), Some("main"));
        assert_eq!(c.target(None, None), Some("main"));
        c.unregister("main");
        assert_eq!(c.target(None, None), None);
    }
    #[test]
    fn overlapping_card_mounts_keep_the_target_registered() {
        let mut c = Composers::default();
        c.register("x", ComposerKind::Card);
        c.register("x", ComposerKind::Card);
        c.unregister("x");
        assert_eq!(c.target(Some("x"), None), Some("x"));
        c.unregister("x");
        assert_eq!(c.target(Some("x"), None), None);
    }
}
