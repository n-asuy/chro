//! The steps through an agent's AskUserQuestion: a tab per question,
//! single-select answers on tap, multi-select on Continue/Submit, an "Other"
//! field and Skip. The tabs go back to an earlier question. The answer is ready once every question has been
//! answered or skipped.
use crate::services::conversation::{AnswerPair, ApprovalResponse, Question};

pub mod view;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Answered,
    Skipped,
}

/// What is entered for one question; `outcome` is set once the user moved on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Draft {
    /// The chosen options, in the order they were chosen.
    picked: Vec<usize>,
    /// The free text typed into "Other".
    other: String,
    outcome: Option<Outcome>,
}

impl Draft {
    fn is_empty(&self) -> bool {
        self.picked.is_empty() && self.other.trim().is_empty()
    }
}

/// One question's tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionTab {
    pub label: String,
    pub is_current: bool,
    pub is_answered: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionFlow {
    questions: Vec<Question>,
    drafts: Vec<Draft>,
    index: usize,
}

impl QuestionFlow {
    pub fn new(questions: Vec<Question>) -> Self {
        Self {
            drafts: vec![Draft::default(); questions.len()],
            questions,
            index: 0,
        }
    }

    pub fn index(&self) -> usize {
        self.index
    }

    pub fn current(&self) -> &Question {
        &self.questions[self.index]
    }

    pub fn total(&self) -> usize {
        self.questions.len()
    }

    /// `3 questions`, or `Question` for a single one.
    pub fn heading(&self) -> String {
        match self.total() {
            1 => "Question".to_owned(),
            total => format!("{total} questions"),
        }
    }

    /// The heading with the question shown: `2 questions · 1 / 2`.
    pub fn position_heading(&self) -> String {
        match self.total() {
            1 => self.heading(),
            total => format!("{} · {} / {total}", self.heading(), self.index + 1),
        }
    }

    /// One question whose options need no explanation: they are shown as
    /// buttons, and a list may offer them in place.
    pub fn is_plain(&self) -> bool {
        self.total() == 1
            && self
                .current()
                .options
                .iter()
                .all(|option| option.description.is_empty())
    }

    /// The questions' tabs; a single question has none.
    pub fn tabs(&self) -> Vec<QuestionTab> {
        if self.total() < 2 {
            return Vec::new();
        }
        self.questions
            .iter()
            .zip(&self.drafts)
            .enumerate()
            .map(|(n, (question, draft))| QuestionTab {
                label: if question.header.is_empty() {
                    format!("Question {}", n + 1)
                } else {
                    question.header.clone()
                },
                is_current: n == self.index,
                is_answered: draft.outcome == Some(Outcome::Answered),
            })
            .collect()
    }

    fn draft(&self) -> &Draft {
        &self.drafts[self.index]
    }

    /// The free text typed into "Other" for the current question.
    pub fn other_text(&self) -> &str {
        &self.draft().other
    }

    /// Typing reopens the question, and in a single-select replaces the option.
    pub fn set_other_text(&mut self, text: impl Into<String>) {
        let multi_select = self.current().multi_select;
        let draft = &mut self.drafts[self.index];
        draft.other = text.into();
        draft.outcome = None;
        if !multi_select && !draft.other.trim().is_empty() {
            draft.picked.clear();
        }
    }

    pub fn is_selected(&self, option: usize) -> bool {
        self.draft().picked.contains(&option)
    }

    pub fn is_other_selected(&self) -> bool {
        !self.other_text().trim().is_empty()
    }

    /// Single-select only: the arrow that submits the Other text.
    pub fn shows_submit_arrow(&self) -> bool {
        !self.current().multi_select && self.is_other_selected()
    }

    pub fn can_confirm(&self) -> bool {
        !self.draft().is_empty()
    }

    pub fn shows_confirm(&self) -> bool {
        self.current().multi_select
    }

    /// How many answers the current question has: the options picked and a typed one.
    pub fn answer_count(&self) -> usize {
        self.draft().picked.len() + usize::from(self.is_other_selected())
    }

    /// `Submit (2)` on the last open question, `Continue (1)` before it.
    pub fn confirm_title(&self) -> String {
        let verb = match self.next_open() {
            None => "Submit",
            Some(_) => "Continue",
        };
        match self.answer_count() {
            0 => verb.to_owned(),
            count => format!("{verb} ({count})"),
        }
    }

    /// What the footer tells the user about the current question.
    pub fn hint(&self, japanese: bool) -> &'static str {
        match (self.current().multi_select, japanese) {
            (true, true) => "複数選択できます",
            (false, true) => "タップすると回答が確定します",
            (true, false) => "Select all that apply",
            (false, false) => "Tap to answer",
        }
    }

    /// Chooses an option without moving on: a single-select replaces the
    /// earlier choice, a multi-select toggles it.
    pub fn choose(&mut self, option: usize) {
        let multi_select = self.current().multi_select;
        let draft = &mut self.drafts[self.index];
        draft.outcome = None;
        if !multi_select {
            draft.picked = vec![option];
            draft.other.clear();
        } else if draft.picked.contains(&option) {
            draft.picked.retain(|picked| *picked != option);
        } else {
            draft.picked.push(option);
        }
    }

    /// A tap on an option: single-select answers and advances; multi-select toggles.
    pub fn pick(&mut self, option: usize) -> Option<ApprovalResponse> {
        self.choose(option);
        if self.current().multi_select {
            return None;
        }
        self.confirm()
    }

    /// Answers the current question with what is entered.
    pub fn confirm(&mut self) -> Option<ApprovalResponse> {
        if !self.can_confirm() {
            return None;
        }
        self.settle(Outcome::Answered)
    }

    pub fn skip(&mut self) -> Option<ApprovalResponse> {
        self.drafts[self.index] = Draft::default();
        self.settle(Outcome::Skipped)
    }

    /// Shows question `index`, as a tap on its tab does.
    pub fn open(&mut self, index: usize) {
        self.index = index.min(self.total() - 1);
    }

    /// The next question after the current one, wrapping, that is still open.
    fn next_open(&self) -> Option<usize> {
        (1..self.total())
            .map(|step| (self.index + step) % self.total())
            .find(|n| self.drafts[*n].outcome.is_none())
    }

    fn settle(&mut self, outcome: Outcome) -> Option<ApprovalResponse> {
        self.drafts[self.index].outcome = Some(outcome);
        if let Some(next) = self.next_open() {
            self.index = next;
            return None;
        }
        let pairs: Vec<AnswerPair> = self
            .questions
            .iter()
            .zip(&self.drafts)
            .filter(|(_, draft)| draft.outcome == Some(Outcome::Answered))
            .map(|(question, draft)| {
                let other = draft.other.trim();
                let answers: Vec<&str> = draft
                    .picked
                    .iter()
                    .map(|n| question.options[*n].label.as_str())
                    .chain((!other.is_empty()).then_some(other))
                    .collect();
                AnswerPair {
                    question: question.question.clone(),
                    answer: answers.join(", "),
                }
            })
            .collect();
        Some(if pairs.is_empty() {
            ApprovalResponse::Skipped
        } else {
            ApprovalResponse::Answered(pairs)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::conversation::QuestionOption;

    fn question(text: &str, header: &str, options: &[&str], multi: bool) -> Question {
        Question {
            question: text.into(),
            header: header.into(),
            options: options
                .iter()
                .map(|l| QuestionOption {
                    label: (*l).into(),
                    description: String::new(),
                })
                .collect(),
            multi_select: multi,
        }
    }

    fn answered(pairs: &[(&str, &str)]) -> Option<ApprovalResponse> {
        Some(ApprovalResponse::Answered(
            pairs
                .iter()
                .map(|(question, answer)| AnswerPair {
                    question: (*question).into(),
                    answer: (*answer).into(),
                })
                .collect(),
        ))
    }

    /// Each tab as `label`, `[label]` when current, with `+` once answered.
    fn tabs(flow: &QuestionFlow) -> Vec<String> {
        flow.tabs()
            .into_iter()
            .map(|tab| {
                let mark = if tab.is_answered { "+" } else { "" };
                match tab.is_current {
                    true => format!("[{}]{mark}", tab.label),
                    false => format!("{}{mark}", tab.label),
                }
            })
            .collect()
    }

    #[test]
    fn single_select_advances_and_the_last_answer_responds() {
        let mut flow = QuestionFlow::new(vec![
            question("Which file?", "File", &["a.rs", "b.rs"], false),
            question("Which tests?", "", &["unit", "ui"], true),
        ]);
        assert_eq!(flow.heading(), "2 questions");
        assert_eq!(flow.position_heading(), "2 questions · 1 / 2");
        assert_eq!(flow.hint(false), "Tap to answer");
        assert_eq!(flow.hint(true), "タップすると回答が確定します");
        assert_eq!(tabs(&flow), ["[File]", "Question 2"]);
        assert_eq!(flow.pick(1), None);
        assert_eq!(tabs(&flow), ["File+", "[Question 2]"]);
        assert!(flow.shows_confirm());
        assert_eq!(flow.confirm_title(), "Submit");
        assert_eq!(flow.hint(false), "Select all that apply");
        assert!(!flow.can_confirm());
        assert_eq!(flow.confirm(), None, "nothing is entered yet");
        assert_eq!(flow.pick(0), None);
        assert_eq!(flow.pick(1), None);
        assert_eq!(flow.pick(0), None, "a second tap deselects");
        assert_eq!(flow.confirm_title(), "Submit (1)");
        flow.set_other_text("e2e");
        assert_eq!(
            flow.confirm_title(),
            "Submit (2)",
            "the typed answer counts"
        );
        assert_eq!(
            flow.confirm(),
            answered(&[("Which file?", "b.rs"), ("Which tests?", "ui, e2e")])
        );
    }

    #[test]
    fn other_answers_and_skips() {
        let mut flow = QuestionFlow::new(vec![
            question("Name?", "Name", &["x"], false),
            question("Color?", "Color", &["red"], false),
        ]);
        assert!(!flow.shows_submit_arrow());
        flow.set_other_text("  Ada ");
        assert!(flow.shows_submit_arrow() && flow.is_other_selected());
        assert_eq!(flow.confirm(), None);
        flow.open(0);
        assert_eq!(flow.other_text(), "  Ada ", "the free answer shows again");
        assert_eq!(flow.skip(), None);
        assert_eq!(tabs(&flow), ["Name", "[Color]"], "a skip is not a check");
        assert_eq!(flow.skip(), Some(ApprovalResponse::Skipped));
    }

    #[test]
    fn an_option_and_the_free_text_replace_each_other_in_a_single_select() {
        let mut flow = QuestionFlow::new(vec![question("Name?", "", &["x", "y"], false)]);
        flow.choose(0);
        flow.set_other_text("Ada");
        assert!(!flow.is_selected(0));
        flow.choose(1);
        assert!(flow.is_selected(1) && flow.other_text().is_empty());
        assert_eq!(flow.confirm(), answered(&[("Name?", "y")]));
    }

    #[test]
    fn a_changed_answer_returns_to_the_question_still_open() {
        let mut flow = QuestionFlow::new(vec![
            question("One?", "One", &["a", "b"], false),
            question("Two?", "Two", &["a", "b"], false),
            question("Three?", "Three", &["a", "b"], false),
        ]);
        flow.pick(0);
        flow.pick(0);
        assert_eq!(flow.index(), 2);
        flow.open(0);
        assert_eq!(flow.pick(1), None);
        assert_eq!(tabs(&flow), ["One+", "Two+", "[Three]"]);
        assert_eq!(
            flow.pick(1),
            answered(&[("One?", "b"), ("Two?", "a"), ("Three?", "b")])
        );
    }

    #[test]
    fn a_question_opened_out_of_order_does_not_respond_before_the_others() {
        let mut flow = QuestionFlow::new(vec![
            question("One?", "One", &["a"], false),
            question("Two?", "Two", &["a"], false),
        ]);
        flow.open(1);
        assert_eq!(flow.pick(0), None);
        assert_eq!(flow.index(), 0);
        assert_eq!(flow.pick(0), answered(&[("One?", "a"), ("Two?", "a")]));
    }

    #[test]
    fn the_answer_keeps_the_label_the_agent_wrote() {
        let mut flow = QuestionFlow::new(vec![question(
            "Format?",
            "",
            &["WebP (Recommended)", "PNG"],
            false,
        )]);
        assert_eq!(flow.heading(), "Question");
        assert_eq!(flow.position_heading(), "Question");
        assert!(flow.tabs().is_empty());
        assert_eq!(flow.pick(0), answered(&[("Format?", "WebP (Recommended)")]));
    }

    #[test]
    fn only_one_question_without_descriptions_is_plain() {
        let plain = question("One?", "", &["a", "b"], false);
        assert!(QuestionFlow::new(vec![plain.clone()]).is_plain());
        assert!(!QuestionFlow::new(vec![plain.clone(), plain.clone()]).is_plain());
        let mut described = plain;
        described.options[1].description = "Slower".into();
        assert!(!QuestionFlow::new(vec![described]).is_plain());
    }
}
