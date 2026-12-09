//! The AskUserQuestions card's steps: one question at a time, single-select
//! answers on tap, multi-select on Continue/Finish, an "Other" field, Back and
//! Skip (SwiftUI app: ChroDomain/QuestionFlow.swift; desktop: ask-user-questions.tsx).
use crate::services::conversation::{AnswerPair, ApprovalResponse, Question};
use std::collections::HashMap;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Answer {
    labels: Vec<String>,
    skipped: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionFlow {
    pub questions: Vec<Question>,
    index: usize,
    answers: HashMap<usize, Answer>,
    others: HashMap<usize, String>,
}

impl QuestionFlow {
    pub fn new(questions: Vec<Question>) -> Self {
        Self {
            questions,
            index: 0,
            answers: HashMap::new(),
            others: HashMap::new(),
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

    /// `{header} • {n} of {total}`, or `Question {n} of {total}` without a header.
    pub fn header_parts(&self) -> Vec<String> {
        let current = self.current();
        let n = self.index + 1;
        if current.header.is_empty() {
            return vec![format!("Question {n} of {}", self.total())];
        }
        if self.total() > 1 {
            vec![current.header.clone(), format!("{n} of {}", self.total())]
        } else {
            vec![current.header.clone()]
        }
    }

    /// The free text typed into "Other" for the current question.
    pub fn other_text(&self) -> &str {
        self.others
            .get(&self.index)
            .map(String::as_str)
            .unwrap_or_default()
    }

    pub fn set_other_text(&mut self, text: impl Into<String>) {
        self.others.insert(self.index, text.into());
    }

    pub fn selected_labels(&self) -> &[String] {
        match self.answers.get(&self.index) {
            Some(answer) if !answer.skipped => &answer.labels,
            _ => &[],
        }
    }

    pub fn is_selected(&self, option: usize) -> bool {
        let label = &self.current().options[option].label;
        self.selected_labels().contains(label)
    }

    /// A single-select answer that is none of the options was typed into Other.
    fn recorded_other(&self) -> Option<&str> {
        let current = self.current();
        match self.selected_labels() {
            [label]
                if !current.multi_select && !current.options.iter().any(|o| &o.label == label) =>
            {
                Some(label)
            }
            _ => None,
        }
    }

    /// What the Other field shows: the typed text, or a recorded free answer.
    pub fn other_field_text(&self) -> &str {
        let typed = self.other_text();
        if typed.is_empty() {
            self.recorded_other().unwrap_or_default()
        } else {
            typed
        }
    }

    pub fn is_other_selected(&self) -> bool {
        !self.other_field_text().trim().is_empty()
    }

    /// Single-select only: the arrow that submits the Other text.
    pub fn shows_submit_arrow(&self) -> bool {
        !self.current().multi_select && !self.other_field_text().trim().is_empty()
    }

    pub fn can_continue(&self) -> bool {
        !self.selected_labels().is_empty() || !self.other_text().trim().is_empty()
    }

    pub fn shows_back(&self) -> bool {
        self.total() > 1 && self.index > 0
    }

    pub fn shows_continue(&self) -> bool {
        self.current().multi_select
    }

    pub fn continue_title(&self) -> &'static str {
        if self.index + 1 == self.total() {
            "Finish"
        } else {
            "Continue"
        }
    }

    /// Single-select records and advances; multi-select toggles.
    pub fn pick(&mut self, option: usize) -> Option<ApprovalResponse> {
        let label = self.current().options[option].label.clone();
        if self.current().multi_select {
            let mut labels = self.selected_labels().to_vec();
            match labels.iter().position(|l| *l == label) {
                Some(at) => {
                    labels.remove(at);
                }
                None => labels.push(label),
            }
            self.answers.insert(
                self.index,
                Answer {
                    labels,
                    skipped: false,
                },
            );
            return None;
        }
        self.record(Answer {
            labels: vec![label],
            skipped: false,
        })
    }

    pub fn submit_other(&mut self) -> Option<ApprovalResponse> {
        let text = self.other_field_text().trim().to_owned();
        if text.is_empty() {
            return None;
        }
        self.record(Answer {
            labels: vec![text],
            skipped: false,
        })
    }

    pub fn continue_multi(&mut self) -> Option<ApprovalResponse> {
        let mut labels = self.selected_labels().to_vec();
        let other = self.other_text().trim().to_owned();
        if !other.is_empty() {
            labels.push(other);
        }
        if labels.is_empty() {
            return None;
        }
        self.record(Answer {
            labels,
            skipped: false,
        })
    }

    pub fn skip(&mut self) -> Option<ApprovalResponse> {
        self.record(Answer {
            labels: Vec::new(),
            skipped: true,
        })
    }

    pub fn back(&mut self) {
        self.index = self.index.saturating_sub(1);
    }

    fn record(&mut self, answer: Answer) -> Option<ApprovalResponse> {
        self.answers.insert(self.index, answer);
        if self.index + 1 < self.total() {
            self.index += 1;
            return None;
        }
        let pairs: Vec<AnswerPair> = self
            .questions
            .iter()
            .enumerate()
            .filter_map(|(at, question)| {
                let answer = self.answers.get(&at)?;
                (!answer.skipped && !answer.labels.is_empty()).then(|| AnswerPair {
                    question: question.question.clone(),
                    answer: answer.labels.join(", "),
                })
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

    #[test]
    fn single_select_advances_and_the_last_answer_responds() {
        let mut flow = QuestionFlow::new(vec![
            question("Which file?", "File", &["a.rs", "b.rs"], false),
            question("Which tests?", "", &["unit", "ui"], true),
        ]);
        assert_eq!(flow.header_parts(), ["File", "1 of 2"]);
        assert!(!flow.shows_back());
        assert_eq!(flow.pick(1), None);
        assert_eq!(flow.header_parts(), ["Question 2 of 2"]);
        assert!(flow.shows_back() && flow.shows_continue());
        assert_eq!(flow.continue_title(), "Finish");
        assert!(!flow.can_continue());
        assert_eq!(flow.pick(0), None);
        assert_eq!(flow.pick(1), None);
        assert_eq!(flow.pick(0), None, "a second tap deselects");
        flow.set_other_text("e2e");
        assert_eq!(
            flow.continue_multi(),
            Some(ApprovalResponse::Answered(vec![
                AnswerPair {
                    question: "Which file?".into(),
                    answer: "b.rs".into()
                },
                AnswerPair {
                    question: "Which tests?".into(),
                    answer: "ui, e2e".into()
                },
            ]))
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
        assert_eq!(flow.submit_other(), None);
        flow.back();
        assert_eq!(flow.index(), 0);
        flow.set_other_text("");
        assert_eq!(
            flow.other_field_text(),
            "Ada",
            "the recorded free answer shows again"
        );
        assert_eq!(flow.skip(), None);
        assert_eq!(flow.skip(), Some(ApprovalResponse::Skipped));
    }
}
