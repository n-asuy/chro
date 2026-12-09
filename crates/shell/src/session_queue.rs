//! Pure rules of a session's message queue: what the composer does with a
//! message, how a dropped order holds until the stream confirms it, and how a
//! queued message splits into its text and what travels with it.

use uuid::Uuid;

use crate::user_content::parse_context_from_content;

/// What the composer does with a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposerSubmitIntent {
    Send,
    Queue,
    Hold,
}

/// A session takes one turn at a time, so a message written while a turn runs,
/// or while earlier messages still wait, joins the queue instead of starting a
/// turn. A new session has no queue until its first turn creates it, so the
/// composer holds until then.
pub fn composer_submit_intent(
    has_task: bool,
    turn_in_flight: bool,
    waiting: usize,
) -> ComposerSubmitIntent {
    if !turn_in_flight && waiting == 0 {
        ComposerSubmitIntent::Send
    } else if has_task {
        ComposerSubmitIntent::Queue
    } else {
        ComposerSubmitIntent::Hold
    }
}

/// A queued message as its list row shows it: the text the person wrote, and
/// how many images, references and skills travel with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedMessagePreview {
    pub text: String,
    pub images: usize,
    pub references: usize,
    pub skills: usize,
}

pub fn queued_message_preview(prompt: &str) -> QueuedMessagePreview {
    let parsed = parse_context_from_content(prompt);
    QueuedMessagePreview {
        text: parsed.text.trim().to_string(),
        images: parsed.image_entries.len(),
        references: parsed.context_entries.len(),
        skills: parsed.skill_entries.len(),
    }
}

/// A dropped order, shown at once while the server applies it. It holds only
/// while the stream still shows the same messages in another order: `None`
/// once the stream confirms it or the queue changed under it, so the stream is
/// the truth again.
pub fn pending_queue_order<'a>(streamed: &[Uuid], order: Option<&'a [Uuid]>) -> Option<&'a [Uuid]> {
    let order = order?;
    if order.len() != streamed.len() || order == streamed {
        return None;
    }
    order
        .iter()
        .all(|id| streamed.contains(id))
        .then_some(order)
}

/// The queue order after dropping `from` onto `to`'s place, or `None` when
/// nothing moves.
pub fn move_queue_item(ids: &[Uuid], from: Uuid, to: Uuid) -> Option<Vec<Uuid>> {
    let from_index = ids.iter().position(|id| *id == from)?;
    let to_index = ids.iter().position(|id| *id == to)?;
    if from_index == to_index {
        return None;
    }
    let mut next = ids.to_vec();
    next.remove(from_index);
    next.insert(to_index, from);
    Some(next)
}

/// A queued message split into the markup the composer put in front (context,
/// skills, images) and the text the person wrote, which is what an edit
/// changes. When markup sits inside the text (a message written elsewhere),
/// the whole message is the text.
pub fn split_queued_message(prompt: &str) -> (&str, &str) {
    let text = parse_context_from_content(prompt).text;
    if text.is_empty() {
        return (prompt, "");
    }
    match prompt.strip_suffix(text.as_str()) {
        Some(prefix) => (prefix, &prompt[prefix.len()..]),
        None => ("", prompt),
    }
}

/// The queued message with its written text replaced; attachments stay.
pub fn rewrite_queued_text(prompt: &str, text: &str) -> String {
    let (prefix, _) = split_queued_message(prompt);
    if prefix.is_empty() || prefix.ends_with('\n') {
        format!("{prefix}{text}")
    } else {
        format!("{prefix}\n{text}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids<const N: usize>() -> [Uuid; N] {
        std::array::from_fn(|index| Uuid::from_u128(index as u128 + 1))
    }

    #[test]
    fn an_idle_session_with_nothing_waiting_sends() {
        assert_eq!(
            composer_submit_intent(true, false, 0),
            ComposerSubmitIntent::Send
        );
    }

    #[test]
    fn a_message_queues_behind_a_running_turn() {
        assert_eq!(
            composer_submit_intent(true, true, 0),
            ComposerSubmitIntent::Queue
        );
    }

    #[test]
    fn a_message_queues_behind_waiting_messages_so_nothing_jumps_the_line() {
        assert_eq!(
            composer_submit_intent(true, false, 2),
            ComposerSubmitIntent::Queue
        );
    }

    #[test]
    fn the_composer_holds_while_a_new_sessions_first_turn_is_being_created() {
        assert_eq!(
            composer_submit_intent(false, true, 0),
            ComposerSubmitIntent::Hold
        );
    }

    #[test]
    fn the_first_message_of_a_new_session_sends() {
        assert_eq!(
            composer_submit_intent(false, false, 0),
            ComposerSubmitIntent::Send
        );
    }

    #[test]
    fn the_preview_shows_the_written_text_not_the_composer_markup() {
        let prompt = [
            "<context>\n<file path=\"src/a.ts\" />\n</context>",
            "<skills_context>\n<skill id=\"s1\" name=\"review\" />\n</skills_context>",
            "![red.png](.chro-context/a.png)![blue.png](.chro-context/b.png)",
            "Describe the images",
        ]
        .join("\n");
        assert_eq!(
            queued_message_preview(&prompt),
            QueuedMessagePreview {
                text: "Describe the images".into(),
                images: 2,
                references: 1,
                skills: 1,
            }
        );
    }

    #[test]
    fn the_preview_of_a_plain_message_is_its_text() {
        assert_eq!(
            queued_message_preview("Run the tests"),
            QueuedMessagePreview {
                text: "Run the tests".into(),
                images: 0,
                references: 0,
                skills: 0,
            }
        );
    }

    #[test]
    fn a_message_moves_onto_anothers_place_in_either_direction() {
        let [a, b, c] = ids();
        assert_eq!(move_queue_item(&[a, b, c], a, c), Some(vec![b, c, a]));
        assert_eq!(move_queue_item(&[a, b, c], c, a), Some(vec![c, a, b]));
    }

    #[test]
    fn the_order_stays_when_the_target_is_itself_or_unknown() {
        let [a, b, unknown] = ids();
        assert_eq!(move_queue_item(&[a, b], a, a), None);
        assert_eq!(move_queue_item(&[a, b], a, unknown), None);
        assert_eq!(move_queue_item(&[a, b], unknown, a), None);
    }

    fn attached_prompt() -> String {
        [
            "<context>\n<file path=\"src/a.ts\" />\n</context>",
            "![red.png](.chro-context/a.png)",
            "Describe the image",
        ]
        .join("\n")
    }

    #[test]
    fn splitting_separates_what_was_written_from_what_travels_with_it() {
        assert_eq!(
            split_queued_message(&attached_prompt()).1,
            "Describe the image"
        );
    }

    #[test]
    fn rewriting_replaces_the_text_and_keeps_the_attachments() {
        let prompt = attached_prompt();
        let rewritten = rewrite_queued_text(&prompt, "Describe it in one word");
        assert_eq!(
            rewritten,
            prompt.replace("Describe the image", "Describe it in one word")
        );
        assert_eq!(
            queued_message_preview(&rewritten),
            QueuedMessagePreview {
                text: "Describe it in one word".into(),
                images: 1,
                references: 1,
                skills: 0,
            }
        );
    }

    #[test]
    fn text_can_be_added_to_a_message_that_had_only_attachments() {
        let image_only = "![red.png](.chro-context/a.png)";
        assert_eq!(split_queued_message(image_only).1, "");
        assert_eq!(
            rewrite_queued_text(image_only, "What is this?"),
            format!("{image_only}\nWhat is this?")
        );
    }

    #[test]
    fn the_whole_message_is_edited_when_markup_sits_inside_the_text() {
        let mixed = "Compare ![a.png](x/a.png) with the spec";
        assert_eq!(split_queued_message(mixed), ("", mixed));
        assert_eq!(rewrite_queued_text(mixed, "Just the spec"), "Just the spec");
    }

    #[test]
    fn a_dropped_order_holds_until_the_stream_shows_it() {
        let [a, b] = ids();
        assert_eq!(
            pending_queue_order(&[a, b], Some(&[b, a])),
            Some(&[b, a][..])
        );
        assert_eq!(pending_queue_order(&[a, b], Some(&[a, b])), None);
    }

    #[test]
    fn a_dropped_order_lets_go_when_the_queue_changed_under_it() {
        let [a, b] = ids();
        assert_eq!(pending_queue_order(&[a], Some(&[b, a])), None);
        assert_eq!(pending_queue_order(&[a, b], None), None);
    }
}
