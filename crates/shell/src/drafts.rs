//! Versioned prompt-draft wire model used by the pinned desktop client.
//! Drafts are scoped to a tab id and stored in the backend `/rpc/ui-state`
//! document so switching projects, closing windows, and restarting the app do
//! not merge or discard independent composers.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use server_contract::util::escape_xml_attr;
use workspace::TabId;

use backend_protocol::ContextRefRequest;

pub const DRAFT_VERSION: u32 = 1;
const STORAGE_KEY_PREFIX: &str = "session:prompt-draft";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum PromptPart {
    Annotations {
        content: String,
        start: usize,
        end: usize,
        #[serde(flatten)]
        page: PageAnnotations,
    },
    Text {
        content: String,
        start: usize,
        end: usize,
    },
    File {
        content: String,
        start: usize,
        end: usize,
        path: String,
        #[serde(rename = "isFile")]
        is_file: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
    },
    Session {
        content: String,
        start: usize,
        end: usize,
        #[serde(rename = "taskId")]
        task_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
    },
    Skill {
        content: String,
        start: usize,
        end: usize,
        id: String,
        name: String,
    },
}

impl PromptPart {
    pub fn content(&self) -> &str {
        match self {
            Self::Text { content, .. }
            | Self::File { content, .. }
            | Self::Session { content, .. }
            | Self::Skill { content, .. }
            | Self::Annotations { content, .. } => content,
        }
    }

    fn set_offsets(&mut self, start: usize, end: usize) {
        match self {
            Self::Text {
                start: part_start,
                end: part_end,
                ..
            }
            | Self::File {
                start: part_start,
                end: part_end,
                ..
            }
            | Self::Session {
                start: part_start,
                end: part_end,
                ..
            }
            | Self::Skill {
                start: part_start,
                end: part_end,
                ..
            }
            | Self::Annotations {
                start: part_start,
                end: part_end,
                ..
            } => {
                *part_start = start;
                *part_end = end;
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreparedPromptPayload {
    pub prompt: String,
    pub context_refs: Vec<ContextRefRequest>,
    pub selected_skill_ids: Vec<String>,
}

/// CSS-pixel box of an annotated element, relative to the page viewport.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnotationRect {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnotationViewport {
    pub width: i64,
    pub height: i64,
}

/// One comment the user pinned on an element of a rendered page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageAnnotation {
    /// CSS selector that resolves to the element within the page.
    pub selector: String,
    /// Short human label, e.g. `button "Start trial"`.
    pub element: String,
    /// Visible text of the element, trimmed, when it has any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub rect: AnnotationRect,
    pub comment: String,
}

/// Every comment made on one rendered document in a single annotation pass.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageAnnotations {
    /// Path of the annotated document, as the editor names it.
    pub path: String,
    pub viewport: Option<AnnotationViewport>,
    pub notes: Vec<PageAnnotation>,
}

impl PageAnnotations {
    pub fn tooltip_content(&self) -> String {
        self.notes
            .iter()
            .enumerate()
            .map(|(index, note)| format!("{}. {}", index + 1, note.comment))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Label shown on the composer pill for an annotation pass.
    pub fn display_content(&self) -> String {
        let name = self.path.rsplit('/').next().unwrap_or(&self.path);
        let count = self.notes.len();
        format!(
            "{name} · {count} {}",
            if count == 1 { "note" } else { "notes" }
        )
    }

    fn context_tag(&self) -> String {
        const DESCRIPTION: &str = "Comments the user pinned on elements of the rendered page. selector is a CSS selector within that document; rect is x,y,width,height in CSS pixels of the viewport.";
        let viewport = self
            .viewport
            .map(|viewport| format!(" viewport=\"{}x{}\"", viewport.width, viewport.height))
            .unwrap_or_default();
        let mut lines = vec![
            format!(
                "<page_annotations path=\"{}\"{viewport}>",
                escape_xml_attr(&self.path)
            ),
            DESCRIPTION.to_string(),
        ];
        for (index, note) in self.notes.iter().enumerate() {
            let AnnotationRect {
                x,
                y,
                width,
                height,
            } = note.rect;
            lines.push(format!(
                "<annotation n=\"{}\" selector=\"{}\" rect=\"{x},{y},{width},{height}\">",
                index + 1,
                escape_xml_attr(&note.selector)
            ));
            lines.push(format!(
                "<element>{}</element>",
                escape_xml_attr(&note.element)
            ));
            if let Some(text) = &note.text {
                lines.push(format!("<text>{}</text>", escape_xml_attr(text)));
            }
            lines.push(format!(
                "<comment>{}</comment>",
                escape_xml_attr(&note.comment)
            ));
            lines.push("</annotation>".to_string());
        }
        lines.push("</page_annotations>".to_string());
        lines.join("\n")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredPromptDraft {
    pub version: u32,
    pub prompt: Vec<PromptPart>,
    pub updated_at: u64,
}

impl StoredPromptDraft {
    pub fn plain_text(text: impl Into<String>, updated_at: u64) -> Self {
        let content = text.into();
        // The original renderer records JavaScript string offsets, which are
        // UTF-16 code-unit positions rather than UTF-8 byte offsets.
        let end = content.encode_utf16().count();
        Self {
            version: DRAFT_VERSION,
            prompt: vec![PromptPart::Text {
                content,
                start: 0,
                end,
            }],
            updated_at,
        }
    }

    pub fn from_text_and_anchored_parts(
        text: impl Into<String>,
        parts: Vec<(usize, PromptPart)>,
        updated_at: u64,
    ) -> Self {
        let atoms = parts
            .into_iter()
            .filter(|(_, part)| !matches!(part, PromptPart::Text { .. }))
            .collect();
        let mut draft = Self {
            version: DRAFT_VERSION,
            prompt: rebuild_prompt(text.into(), atoms),
            updated_at,
        };
        draft.reindex();
        draft
    }

    pub fn from_value(value: &Value) -> Option<Self> {
        let draft: Self = serde_json::from_value(value.clone()).ok()?;
        (draft.version == DRAFT_VERSION).then_some(draft)
    }

    pub fn visible_text(&self) -> String {
        self.prompt.iter().map(PromptPart::content).collect()
    }

    /// Text rendered by the native text input. Attachment pills are separate
    /// native elements, so their display labels must not be inserted into the
    /// editable string when a persisted draft is restored.
    pub fn text_content(&self) -> String {
        self.prompt
            .iter()
            .filter_map(|part| match part {
                PromptPart::Text { content, .. } => Some(content.as_str()),
                _ => None,
            })
            .collect()
    }

    pub fn set_text_content(&mut self, text: impl Into<String>, updated_at: u64) {
        let text = text.into();
        let previous_text = self.text_content();
        let mut atoms = self.attachment_anchors();
        let prefix = common_prefix_bytes(&previous_text, &text);
        let suffix = common_suffix_bytes(&previous_text[prefix..], &text[prefix..]);
        let previous_change_end = previous_text.len().saturating_sub(suffix);
        let next_change_end = text.len().saturating_sub(suffix);
        for (anchor, _) in &mut atoms {
            *anchor = if *anchor <= prefix {
                *anchor
            } else if *anchor >= previous_change_end {
                next_change_end + (*anchor - previous_change_end)
            } else {
                prefix
            };
        }
        self.prompt = rebuild_prompt(text, atoms);
        self.updated_at = updated_at;
        self.reindex();
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn add_session(
        &mut self,
        task_id: impl Into<String>,
        branch: Option<String>,
        updated_at: u64,
    ) {
        self.add_session_at(0, task_id, branch, String::new(), updated_at);
    }

    pub fn add_session_at(
        &mut self,
        text_offset: usize,
        task_id: impl Into<String>,
        branch: Option<String>,
        title: String,
        updated_at: u64,
    ) {
        let task_id = task_id.into();
        let short_id: String = task_id.chars().take(8).collect();
        self.insert_atom_at(
            text_offset,
            PromptPart::Session {
                content: format!(
                    "@{}",
                    crate::session_label::session_mention_label(&title, &short_id)
                ),
                start: 0,
                end: 0,
                task_id,
                title: (!title.trim().is_empty()).then(|| title.trim().to_string()),
                branch,
            },
            updated_at,
        );
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn add_file(
        &mut self,
        path: impl Into<String>,
        is_file: bool,
        branch: Option<String>,
        updated_at: u64,
    ) {
        self.add_file_at(0, path, is_file, branch, updated_at);
    }

    pub fn add_file_at(
        &mut self,
        text_offset: usize,
        path: impl Into<String>,
        is_file: bool,
        branch: Option<String>,
        updated_at: u64,
    ) {
        let path = path.into();
        let display_name = path.rsplit('/').next().unwrap_or(&path);
        self.insert_atom_at(
            text_offset,
            PromptPart::File {
                content: format!("@{display_name}"),
                start: 0,
                end: 0,
                path,
                is_file,
                branch,
            },
            updated_at,
        );
    }

    pub fn add_annotations_at(
        &mut self,
        text_offset: usize,
        page: PageAnnotations,
        updated_at: u64,
    ) {
        self.insert_atom_at(
            text_offset,
            PromptPart::Annotations {
                content: page.display_content(),
                start: 0,
                end: 0,
                page,
            },
            updated_at,
        );
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn add_skill(&mut self, id: impl Into<String>, name: impl Into<String>, updated_at: u64) {
        self.add_skill_at(0, id, name, updated_at);
    }

    pub fn add_skill_at(
        &mut self,
        text_offset: usize,
        id: impl Into<String>,
        name: impl Into<String>,
        updated_at: u64,
    ) {
        let id = id.into();
        let name = name.into();
        self.insert_atom_at(
            text_offset,
            PromptPart::Skill {
                content: format!("#{name}"),
                start: 0,
                end: 0,
                id,
                name,
            },
            updated_at,
        );
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn remove_part(&mut self, index: usize, updated_at: u64) -> bool {
        if index >= self.prompt.len() || matches!(self.prompt[index], PromptPart::Text { .. }) {
            return false;
        }
        self.prompt.remove(index);
        let text = self.text_content();
        self.prompt = rebuild_prompt(text, self.attachment_anchors());
        self.updated_at = updated_at;
        self.reindex();
        true
    }

    pub fn is_empty(&self) -> bool {
        self.prompt.iter().all(|part| match part {
            PromptPart::Text { content, .. } => content.trim().is_empty(),
            _ => false,
        })
    }

    /// Report editor emptiness using the live native text value while keeping
    /// persisted inline atoms in the calculation. The pinned editor treats a
    /// file, session, or skill pill as content even when its text node is
    /// blank; image uploads live outside the editor and therefore do not make
    /// it non-empty.
    pub fn is_empty_with_text(&self, text: &str) -> bool {
        text.trim().is_empty()
            && self
                .prompt
                .iter()
                .all(|part| matches!(part, PromptPart::Text { .. }))
    }

    /// Reproduce the pinned renderer's `buildPromptPayload` without image
    /// uploads. Callers that own upload state use [`Self::prepare_with_images`].
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn prepare(&self) -> Option<PreparedPromptPayload> {
        self.prepare_with_images(&[])
    }

    /// Reproduce the pinned renderer's `buildPromptPayload`: context first,
    /// skills second, uploaded-image Markdown third, then trimmed user text,
    /// with matching structured API references alongside the self-describing
    /// prompt tags. Image names and paths deliberately remain unescaped to
    /// match the original `![filename](path)` implementation exactly.
    pub fn prepare_with_images(
        &self,
        uploaded_images: &[(String, String)],
    ) -> Option<PreparedPromptPayload> {
        let mut context_tags = Vec::new();
        let mut context_refs = Vec::new();
        let mut selected_skill_ids = Vec::new();
        let mut skill_tags = Vec::new();
        let mut seen_files = std::collections::HashSet::new();
        let mut seen_sessions = std::collections::HashSet::new();
        let mut seen_skills = std::collections::HashSet::new();

        for part in &self.prompt {
            match part {
                PromptPart::File {
                    path,
                    is_file,
                    branch,
                    ..
                } if seen_files.insert(path.clone()) => {
                    let kind = if *is_file { "file" } else { "directory" };
                    let branch_attr = branch
                        .as_deref()
                        .filter(|branch| !branch.is_empty())
                        .map(|branch| format!(" branch=\"{}\"", escape_xml_attr(branch)))
                        .unwrap_or_default();
                    context_tags.push(format!(
                        "<{kind} path=\"{}\"{branch_attr} />",
                        escape_xml_attr(path)
                    ));
                    context_refs.push(context_ref(
                        kind,
                        None,
                        Some(path.clone()),
                        branch.clone().filter(|branch| !branch.is_empty()),
                        "link",
                    ));
                }
                PromptPart::Session {
                    task_id, branch, ..
                } if seen_sessions.insert(task_id.clone()) => {
                    let branch_attr = branch
                        .as_deref()
                        .filter(|branch| !branch.is_empty())
                        .map(|branch| format!(" branch=\"{}\"", escape_xml_attr(branch)))
                        .unwrap_or_default();
                    context_tags.push(format!(
                        "<past_session task_id=\"{}\"{branch_attr}>\nReferenced session. A summary is injected at execution time; run `chro session read {task_id} --format markdown` for the full transcript.\n</past_session>",
                        escape_xml_attr(task_id)
                    ));
                    context_refs.push(context_ref(
                        "session",
                        Some(task_id.clone()),
                        None,
                        branch.clone().filter(|branch| !branch.is_empty()),
                        "transcript",
                    ));
                }
                // Each annotation pass is its own entry: two passes on the same
                // page carry different comments and must both reach the agent.
                PromptPart::Annotations { page, .. } => {
                    context_tags.push(page.context_tag());
                    // The annotated document is what the agent has to open.
                    context_refs.push(context_ref(
                        "file",
                        None,
                        Some(page.path.clone()),
                        None,
                        "link",
                    ));
                }
                PromptPart::Skill { id, name, .. } if seen_skills.insert(id.clone()) => {
                    selected_skill_ids.push(id.clone());
                    skill_tags.push(format!(
                        "<skill id=\"{}\" name=\"{}\" />",
                        escape_xml_attr(id),
                        escape_xml_attr(name)
                    ));
                }
                _ => {}
            }
        }

        let context = (!context_tags.is_empty())
            .then(|| format!("<context>\n{}\n</context>", context_tags.join("\n")));
        let skills = (!skill_tags.is_empty()).then(|| {
            format!(
                "<skills_context>\n{}\n</skills_context>",
                skill_tags.join("\n")
            )
        });
        let images = server_contract::image_lines(
            uploaded_images
                .iter()
                .map(|(name, path)| (name.as_str(), path.as_str())),
        );
        let text = self.text_content().trim().to_string();
        let prompt = [context, skills, images, (!text.is_empty()).then_some(text)]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_string();

        (!prompt.is_empty()).then_some(PreparedPromptPayload {
            prompt,
            context_refs,
            selected_skill_ids,
        })
    }

    fn reindex(&mut self) {
        let mut offset = 0;
        for part in &mut self.prompt {
            let end = offset + part.content().encode_utf16().count();
            part.set_offsets(offset, end);
            offset = end;
        }
    }

    fn attachment_anchors(&self) -> Vec<(usize, PromptPart)> {
        let mut text_offset = 0;
        self.prompt
            .iter()
            .filter_map(|part| match part {
                PromptPart::Text { content, .. } => {
                    text_offset += content.len();
                    None
                }
                _ => Some((text_offset, part.clone())),
            })
            .collect()
    }

    fn insert_atom_at(&mut self, text_offset: usize, atom: PromptPart, updated_at: u64) {
        let text = self.text_content();
        let mut anchor = text_offset.min(text.len());
        while anchor > 0 && !text.is_char_boundary(anchor) {
            anchor -= 1;
        }
        let mut atoms = self.attachment_anchors();
        atoms.push((anchor, atom));
        self.prompt = rebuild_prompt(text, atoms);
        self.updated_at = updated_at;
        self.reindex();
    }
}

fn rebuild_prompt(text: String, mut atoms: Vec<(usize, PromptPart)>) -> Vec<PromptPart> {
    atoms.sort_by_key(|(anchor, _)| *anchor);
    let mut prompt = Vec::with_capacity(atoms.len().saturating_mul(2).saturating_add(1));
    let mut text_start = 0;
    for (anchor, atom) in atoms {
        let mut anchor = anchor.min(text.len());
        while anchor > text_start && !text.is_char_boundary(anchor) {
            anchor -= 1;
        }
        if anchor > text_start {
            prompt.push(PromptPart::Text {
                content: text[text_start..anchor].to_string(),
                start: 0,
                end: 0,
            });
        }
        prompt.push(atom);
        text_start = anchor;
    }
    if text_start < text.len() || prompt.is_empty() {
        prompt.push(PromptPart::Text {
            content: text[text_start..].to_string(),
            start: 0,
            end: 0,
        });
    }
    prompt
}

fn common_prefix_bytes(left: &str, right: &str) -> usize {
    left.chars()
        .zip(right.chars())
        .take_while(|(left, right)| left == right)
        .map(|(ch, _)| ch.len_utf8())
        .sum()
}

fn common_suffix_bytes(left: &str, right: &str) -> usize {
    left.chars()
        .rev()
        .zip(right.chars().rev())
        .take_while(|(left, right)| left == right)
        .map(|(ch, _)| ch.len_utf8())
        .sum()
}

fn context_ref(
    kind: &str,
    task_id: Option<String>,
    path: Option<String>,
    branch: Option<String>,
    mode: &str,
) -> ContextRefRequest {
    ContextRefRequest {
        kind: kind.to_string(),
        task_id,
        target_task_id: None,
        session_id: None,
        target_session_id: None,
        path,
        branch,
        mode: Some(mode.to_string()),
        label: None,
        metadata: None,
    }
}

pub fn storage_key(tab_id: TabId) -> String {
    format!("{STORAGE_KEY_PREFIX}:v{DRAFT_VERSION}:tab:{tab_id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_and_json_match_the_original_v1_contract() {
        let tab_id = TabId(uuid::Uuid::nil());
        assert_eq!(
            storage_key(tab_id),
            "session:prompt-draft:v1:tab:00000000-0000-0000-0000-000000000000"
        );
        let draft = StoredPromptDraft::plain_text("A🤖", 42);
        assert_eq!(
            serde_json::to_value(&draft).unwrap(),
            serde_json::json!({
                "version": 1,
                "prompt": [{"type":"text", "content":"A🤖", "start":0, "end":3}],
                "updatedAt": 42
            })
        );
        assert_eq!(draft.visible_text(), "A🤖");
    }

    #[test]
    fn live_editor_emptiness_counts_inline_atoms_but_not_external_upload_state() {
        let plain = StoredPromptDraft::plain_text("persisted text", 1);
        assert!(plain.is_empty_with_text(" \n "));
        assert!(!plain.is_empty_with_text("live text"));

        let mut file = StoredPromptDraft::plain_text("", 1);
        file.add_file("src/main.rs", true, None, 2);
        assert!(!file.is_empty_with_text(""));

        let mut session = StoredPromptDraft::plain_text("", 1);
        session.add_session("bd7a332a-897c-4f4c-9f4b-b477c9bcf808", None, 2);
        assert!(!session.is_empty_with_text(" \t"));

        let mut skill = StoredPromptDraft::plain_text("", 1);
        skill.add_skill("workspace:review", "Review", 2);
        assert!(!skill.is_empty_with_text(""));
    }

    #[test]
    fn inline_atoms_are_inserted_at_the_live_caret_and_track_text_edits() {
        let mut draft = StoredPromptDraft::plain_text("alpha omega", 1);
        draft.add_file_at(6, "src/main.rs", true, None, 2);
        assert_eq!(
            serde_json::to_value(&draft).unwrap()["prompt"],
            serde_json::json!([
                {"type":"text", "content":"alpha ", "start":0, "end":6},
                {
                    "type":"file",
                    "content":"@main.rs",
                    "start":6,
                    "end":14,
                    "path":"src/main.rs",
                    "isFile":true
                },
                {"type":"text", "content":"omega", "start":14, "end":19}
            ])
        );

        draft.set_text_content("new alpha omega", 3);
        assert_eq!(draft.visible_text(), "new alpha @main.rsomega");
        assert_eq!(draft.text_content(), "new alpha omega");

        let file_index = draft
            .prompt
            .iter()
            .position(|part| matches!(part, PromptPart::File { .. }))
            .unwrap();
        assert!(draft.remove_part(file_index, 4));
        assert_eq!(draft.prompt.len(), 1);
        assert_eq!(draft.text_content(), "new alpha omega");
    }

    #[test]
    fn atom_anchor_clamps_to_a_unicode_boundary() {
        let mut draft = StoredPromptDraft::plain_text("A🤖B", 1);
        draft.add_skill_at(2, "skill:review", "Review", 2);
        assert_eq!(draft.visible_text(), "A#Review🤖B");
        assert_eq!(draft.text_content(), "A🤖B");
    }

    #[test]
    fn session_title_survives_draft_and_native_document_roundtrip() {
        let mut draft = StoredPromptDraft::plain_text("", 1);
        let title = "スマホ通話アプリの画面モックと機能対照表を作る 🤖";
        draft.add_session_at(0, "session-12345678", None, title.into(), 2);
        assert_eq!(
            draft.visible_text(),
            format!(
                "@{}",
                crate::session_label::session_mention_label(title, "session-")
            )
        );
        let restored =
            StoredPromptDraft::from_value(&serde_json::to_value(&draft).unwrap()).unwrap();
        assert_eq!(restored, draft);
        assert!(
            matches!(&restored.prompt[0], PromptPart::Session { title: Some(stored), .. } if stored == title)
        );
        assert_eq!(
            restored.prepare().unwrap().context_refs,
            draft.prepare().unwrap().context_refs
        );
    }

    #[test]
    fn legacy_session_drafts_need_no_title() {
        let part: PromptPart = serde_json::from_value(serde_json::json!({
            "type":"session", "content":"@12345678", "start":0, "end":9,
            "taskId":"12345678-1234-1234-1234-123456789abc"
        }))
        .unwrap();
        assert!(matches!(part, PromptPart::Session { title: None, .. }));
    }

    #[test]
    fn native_document_atoms_reconstruct_the_lossless_stored_prompt() {
        let part = PromptPart::Session {
            title: None,
            content: "@bd7a332a".into(),
            start: 99,
            end: 100,
            task_id: "bd7a332a-897c-4f4c-9f4b-b477c9bcf808".into(),
            branch: Some("feature/x".into()),
        };
        let draft =
            StoredPromptDraft::from_text_and_anchored_parts("before after", vec![(7, part)], 42);
        assert_eq!(draft.visible_text(), "before @bd7a332aafter");
        assert_eq!(draft.text_content(), "before after");
        assert_eq!(
            serde_json::to_value(&draft).unwrap()["prompt"],
            serde_json::json!([
                {"type":"text", "content":"before ", "start":0, "end":7},
                {
                    "type":"session",
                    "content":"@bd7a332a",
                    "start":7,
                    "end":16,
                    "taskId":"bd7a332a-897c-4f4c-9f4b-b477c9bcf808",
                    "branch":"feature/x"
                },
                {"type":"text", "content":"after", "start":16, "end":21}
            ])
        );
    }

    #[test]
    fn unknown_versions_and_invalid_parts_are_rejected() {
        assert!(StoredPromptDraft::from_value(&serde_json::json!({
            "version": 2,
            "prompt": [{"type":"text", "content":"x", "start":0, "end":1}],
            "updatedAt": 1
        }))
        .is_none());
        assert!(StoredPromptDraft::from_value(&serde_json::json!({
            "version": 1,
            "prompt": [{"type":"file", "content":"x", "start":0, "end":1}],
            "updatedAt": 1
        }))
        .is_none());
    }

    #[test]
    fn session_attachment_survives_text_edits_and_builds_exact_prompt_and_ref() {
        let task_id = "bd7a332a-897c-4f4c-9f4b-b477c9bcf808";
        let mut draft = StoredPromptDraft::plain_text("fix it", 1);
        draft.add_session(task_id, Some("feature/x".into()), 2);
        draft.set_text_content("ship it 🤖", 3);

        assert_eq!(draft.text_content(), "ship it 🤖");
        assert_eq!(draft.visible_text(), "@bd7a332aship it 🤖");
        assert_eq!(
            serde_json::to_value(&draft).unwrap()["prompt"],
            serde_json::json!([
                {
                    "type":"session",
                    "content":"@bd7a332a",
                    "start":0,
                    "end":9,
                    "taskId":task_id,
                    "branch":"feature/x"
                },
                {"type":"text", "content":"ship it 🤖", "start":9, "end":19}
            ])
        );

        let prepared = draft.prepare().unwrap();
        assert_eq!(
            prepared.prompt,
            format!(
                "<context>\n<past_session task_id=\"{task_id}\" branch=\"feature/x\">\nReferenced session. A summary is injected at execution time; run `chro session read {task_id} --format markdown` for the full transcript.\n</past_session>\n</context>\nship it 🤖"
            )
        );
        assert_eq!(prepared.context_refs.len(), 1);
        assert_eq!(prepared.context_refs[0].kind, "session");
        assert_eq!(prepared.context_refs[0].task_id.as_deref(), Some(task_id));
        assert_eq!(
            prepared.context_refs[0].branch.as_deref(),
            Some("feature/x")
        );
        assert_eq!(prepared.context_refs[0].mode.as_deref(), Some("transcript"));
    }

    #[test]
    fn refs_and_skills_dedupe_in_first_seen_order_and_escape_display_tags() {
        let mut draft = StoredPromptDraft {
            version: DRAFT_VERSION,
            prompt: vec![
                PromptPart::File {
                    content: "@a".into(),
                    start: 0,
                    end: 2,
                    path: "a&b.ts".into(),
                    is_file: true,
                    branch: None,
                },
                PromptPart::File {
                    content: "@a".into(),
                    start: 2,
                    end: 4,
                    path: "a&b.ts".into(),
                    is_file: true,
                    branch: None,
                },
                PromptPart::Skill {
                    content: "#docs".into(),
                    start: 4,
                    end: 9,
                    id: "user:a&b".into(),
                    name: "docs \"now\"".into(),
                },
                PromptPart::Text {
                    content: String::new(),
                    start: 9,
                    end: 9,
                },
            ],
            updated_at: 1,
        };
        draft.reindex();

        let prepared = draft.prepare().unwrap();
        assert_eq!(prepared.context_refs.len(), 1);
        assert_eq!(prepared.selected_skill_ids, ["user:a&b"]);
        assert!(prepared.prompt.contains("path=\"a&amp;b.ts\""));
        assert!(prepared
            .prompt
            .contains("id=\"user:a&amp;b\" name=\"docs &quot;now&quot;\""));
    }

    #[test]
    fn file_and_skill_attachments_use_original_labels_and_utf16_offsets() {
        let mut draft = StoredPromptDraft::plain_text(" ship 🤖", 1);
        draft.add_file("src/画面.rs", true, Some("feature/x".into()), 2);
        draft.add_skill("workspace:review", "Review 🤖", 3);

        assert_eq!(
            serde_json::to_value(&draft).unwrap()["prompt"],
            serde_json::json!([
                {
                    "type":"file",
                    "content":"@画面.rs",
                    "start":0,
                    "end":6,
                    "path":"src/画面.rs",
                    "isFile":true,
                    "branch":"feature/x"
                },
                {
                    "type":"skill",
                    "content":"#Review 🤖",
                    "start":6,
                    "end":16,
                    "id":"workspace:review",
                    "name":"Review 🤖"
                },
                {"type":"text", "content":" ship 🤖", "start":16, "end":24}
            ])
        );
        let prepared = draft.prepare().unwrap();
        assert_eq!(prepared.context_refs[0].kind, "file");
        assert_eq!(
            prepared.context_refs[0].path.as_deref(),
            Some("src/画面.rs")
        );
        assert_eq!(prepared.context_refs[0].mode.as_deref(), Some("link"));
        assert_eq!(prepared.selected_skill_ids, ["workspace:review"]);
        assert!(prepared
            .prompt
            .contains("<skill id=\"workspace:review\" name=\"Review 🤖\" />"));
    }

    #[test]
    fn uploaded_images_follow_context_and_skills_and_precede_text() {
        let mut draft = StoredPromptDraft::plain_text("  describe these  ", 1);
        draft.add_file("src/main.rs", true, None, 2);
        draft.add_skill("skill:vision", "vision", 3);

        let prepared = draft
            .prepare_with_images(&[
                ("first image.png".into(), "/uploads/a.png".into()),
                ("raw[2].jpg".into(), "/uploads/b.jpg".into()),
            ])
            .unwrap();

        assert_eq!(
            prepared.prompt,
            "<context>\n<file path=\"src/main.rs\" />\n</context>\n<skills_context>\n<skill id=\"skill:vision\" name=\"vision\" />\n</skills_context>\n![first image.png](/uploads/a.png)\n![raw[2].jpg](/uploads/b.jpg)\ndescribe these"
        );
        assert_eq!(prepared.selected_skill_ids, ["skill:vision"]);
        assert_eq!(prepared.context_refs.len(), 1);
    }

    fn annotated_page() -> PageAnnotations {
        PageAnnotations {
            path: "site/pricing.html".into(),
            viewport: Some(AnnotationViewport {
                width: 1280,
                height: 800,
            }),
            notes: vec![
                PageAnnotation {
                    selector: "section.plans > article:nth-of-type(2) > button".into(),
                    element: "button \"Start trial\"".into(),
                    text: Some("Start trial".into()),
                    rect: AnnotationRect {
                        x: 269,
                        y: 488,
                        width: 170,
                        height: 34,
                    },
                    comment: "Use the primary color".into(),
                },
                PageAnnotation {
                    selector: "#hero > h1".into(),
                    element: "h1".into(),
                    text: None,
                    rect: AnnotationRect {
                        x: 0,
                        y: 40,
                        width: 640,
                        height: 36,
                    },
                    comment: "One line on 375px\nkeep the size".into(),
                },
            ],
        }
    }

    #[test]
    fn annotation_tooltips_number_every_comment() {
        assert_eq!(
            annotated_page().tooltip_content(),
            "1. Use the primary color\n2. One line on 375px\nkeep the size"
        );
    }

    #[test]
    fn annotations_render_a_self_describing_block_and_link_the_document() {
        let mut draft = StoredPromptDraft::plain_text("fix these", 1);
        draft.add_annotations_at(0, annotated_page(), 2);
        let prepared = draft.prepare().unwrap();
        assert!(prepared.prompt.starts_with("<context>\n<page_annotations"));
        assert!(prepared
            .prompt
            .contains("<page_annotations path=\"site/pricing.html\" viewport=\"1280x800\">"));
        assert!(prepared.prompt.contains(
            "<annotation n=\"1\" selector=\"section.plans &gt; article:nth-of-type(2) &gt; button\" rect=\"269,488,170,34\">"
        ));
        assert!(prepared
            .prompt
            .contains("<element>button &quot;Start trial&quot;</element>"));
        assert!(prepared.prompt.contains("</page_annotations>\n</context>"));
        assert_eq!(prepared.context_refs.len(), 1);
        assert_eq!(prepared.context_refs[0].kind, "file");
    }

    #[test]
    fn annotations_round_trip_through_a_stored_draft_and_the_message_parser() {
        let page = annotated_page();
        let mut draft = StoredPromptDraft::plain_text("", 1);
        draft.add_annotations_at(0, page.clone(), 2);
        let stored = serde_json::to_value(&draft).unwrap();
        assert_eq!(StoredPromptDraft::from_value(&stored), Some(draft.clone()));

        let parsed =
            crate::user_content::parse_context_from_content(&draft.prepare().unwrap().prompt);
        assert_eq!(
            parsed.context_entries,
            vec![crate::user_content::ContextEntry::Annotations(page)]
        );
    }

    #[test]
    fn two_passes_on_one_page_are_two_entries() {
        let mut draft = StoredPromptDraft::plain_text("", 1);
        draft.add_annotations_at(0, annotated_page(), 2);
        draft.add_annotations_at(0, annotated_page(), 3);
        let prompt = draft.prepare().unwrap().prompt;
        assert_eq!(prompt.matches("<page_annotations").count(), 2);
    }

    #[test]
    fn the_pill_counts_notes_on_the_document() {
        let mut page = annotated_page();
        assert_eq!(page.display_content(), "pricing.html · 2 notes");
        page.notes.pop();
        assert_eq!(page.display_content(), "pricing.html · 1 note");
    }
}
