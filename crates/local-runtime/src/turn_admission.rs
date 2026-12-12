//! The supervisor's admission gate. Its mutex also serializes registration
//! with the quiesce snapshot, so a run is either refused or counted.
#[derive(Default)]
pub(crate) struct TurnAdmission {
    closed: bool,
    generation: u64,
}

impl TurnAdmission {
    pub(crate) fn check(&self) -> Result<(), &'static str> {
        if self.closed {
            Err("instance is quiesced")
        } else {
            Ok(())
        }
    }

    pub(crate) fn quiesce(&mut self) -> u64 {
        if !self.closed {
            self.generation = self
                .generation
                .checked_add(1)
                .expect("admission generation exhausted");
            self.closed = true;
        }
        self.generation
    }

    pub(crate) fn resume(&mut self) -> u64 {
        self.closed = false;
        self.generation
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiesce_closes_admission_and_resume_starts_a_new_generation() {
        let mut admission = TurnAdmission::default();
        assert!(admission.check().is_ok());
        let first = admission.quiesce();
        assert!(first > 0);
        assert!(admission.check().is_err());
        assert_eq!(admission.quiesce(), first);
        assert_eq!(admission.resume(), first);
        assert!(admission.check().is_ok());
        assert!(admission.quiesce() > first);
    }
}
