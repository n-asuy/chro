//! The search box's suggestion list.
//!
//! One list answers whatever the end of the query is asking for:
//!
//! - after `path:`, folders ranked against the typed part;
//! - on a plain word (or nothing), the operators that start with it, plus the
//!   search history while the query is still empty;
//! - anywhere else (inside another operator, an open quote, a regex, a
//!   `line:(…)` group), nothing.
//!
//! Choosing an item rewrites only the trailing token, so the rest of the
//! query is never touched.

/// Search operators offered in the list, in display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchOperator {
    Path,
    File,
    Tag,
    Line,
}

impl SearchOperator {
    pub const ALL: [Self; 4] = [Self::Path, Self::File, Self::Tag, Self::Line];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Path => "path:",
            Self::File => "file:",
            Self::Tag => "tag:",
            Self::Line => "line:",
        }
    }

    /// Text inserted when the operator is chosen. `line:` opens its group so
    /// the keywords typed next land inside it.
    const fn insertion(self) -> &'static str {
        match self {
            Self::Line => "line:(",
            other => other.name(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchSuggestion {
    /// Section title above the operators.
    OptionsHeader,
    /// Section title above the history, with a clear action.
    HistoryHeader,
    Operator(SearchOperator),
    Folder(String),
    History(String),
}

impl SearchSuggestion {
    pub fn is_selectable(&self) -> bool {
        !matches!(self, Self::OptionsHeader | Self::HistoryHeader)
    }
}

/// Folders ranked by the backend for one `path:` operand.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FolderSuggestions {
    pub partial: String,
    pub folders: Vec<String>,
}

/// How many folders one `path:` request asks for.
pub const FOLDER_SUGGESTION_LIMIT: usize = 100;

#[derive(Debug, PartialEq, Eq)]
enum TrailingToken<'a> {
    /// The operand of a trailing `path:`; `start` is its byte offset.
    PathOperand { start: usize, partial: &'a str },
    /// A plain word (possibly empty) starting at `start`, after any `-`.
    Word { start: usize, text: &'a str },
    /// Inside a construct that takes no suggestions.
    Closed,
}

fn trailing_token(query: &str) -> TrailingToken<'_> {
    // Track open quotes and open groups up to the end of the query.
    let mut in_quote = false;
    let mut groups: Vec<bool> = Vec::new();
    let mut token_start = 0;
    let mut previous = None;
    for (index, character) in query.char_indices() {
        match character {
            '"' if previous != Some('\\') => in_quote = !in_quote,
            '(' if !in_quote => {
                groups.push(query[token_start..index].ends_with(':'));
                token_start = index + 1;
            }
            ')' if !in_quote => {
                groups.pop();
                token_start = index + 1;
            }
            character if character.is_whitespace() && !in_quote => {
                token_start = index + character.len_utf8();
            }
            _ => {}
        }
        previous = Some(character);
    }
    if in_quote {
        return TrailingToken::Closed;
    }
    let token = &query[token_start..];
    let negation = usize::from(token.starts_with('-'));
    let token = &token[negation..];
    let start = token_start + negation;
    if let Some(partial) = token.strip_prefix(SearchOperator::Path.name()) {
        if partial.contains('"') {
            return TrailingToken::Closed;
        }
        return TrailingToken::PathOperand {
            start: start + SearchOperator::Path.name().len(),
            partial,
        };
    }
    if groups.iter().any(|operator_group| *operator_group)
        || token.contains([':', '"'])
        || token.starts_with('/')
    {
        return TrailingToken::Closed;
    }
    TrailingToken::Word { start, text: token }
}

/// The `path:` operand to rank folders for, when the query ends in one.
pub fn folder_request(query: &str) -> Option<&str> {
    match trailing_token(query) {
        TrailingToken::PathOperand { partial, .. } => Some(partial),
        TrailingToken::Word { .. } | TrailingToken::Closed => None,
    }
}

/// The list for `query`. `folders` is the latest backend answer; while a
/// newer request is in flight it still shows the previous folders instead of
/// emptying the list on every keystroke.
pub fn search_suggestions(
    query: &str,
    folders: Option<&FolderSuggestions>,
    history: &[String],
) -> Vec<SearchSuggestion> {
    match trailing_token(query) {
        TrailingToken::PathOperand { .. } => folders
            .map(|folders| {
                folders
                    .folders
                    .iter()
                    .cloned()
                    .map(SearchSuggestion::Folder)
                    .collect()
            })
            .unwrap_or_default(),
        TrailingToken::Word { text, .. } => {
            let prefix = text.to_lowercase();
            let operators = SearchOperator::ALL
                .into_iter()
                .filter(|operator| operator.name().starts_with(&prefix))
                .map(SearchSuggestion::Operator)
                .collect::<Vec<_>>();
            let mut items = Vec::new();
            if !operators.is_empty() {
                items.push(SearchSuggestion::OptionsHeader);
                items.extend(operators);
            }
            if query.is_empty() && !history.is_empty() {
                items.push(SearchSuggestion::HistoryHeader);
                items.extend(history.iter().cloned().map(SearchSuggestion::History));
            }
            items
        }
        TrailingToken::Closed => Vec::new(),
    }
}

/// The query after choosing `suggestion`, or `None` for a section title.
pub fn apply_search_suggestion(query: &str, suggestion: &SearchSuggestion) -> Option<String> {
    match (suggestion, trailing_token(query)) {
        (SearchSuggestion::History(entry), _) => Some(entry.clone()),
        (SearchSuggestion::Operator(operator), TrailingToken::Word { start, .. }) => {
            Some(format!("{}{}", &query[..start], operator.insertion()))
        }
        (SearchSuggestion::Folder(folder), TrailingToken::PathOperand { start, .. }) => {
            Some(format!("{}{} ", &query[..start], quote_operand(folder)))
        }
        _ => None,
    }
}

/// Quote a value that the query grammar would otherwise split or misread.
fn quote_operand(value: &str) -> String {
    if value.chars().any(|character| {
        matches!(character, '[' | ']' | '(' | ')' | ':') || character.is_whitespace()
    }) {
        format!("\"{value}\"")
    } else {
        value.to_string()
    }
}

/// The first selectable item, which is selected whenever the list changes.
pub fn first_selectable(items: &[SearchSuggestion]) -> Option<usize> {
    items.iter().position(SearchSuggestion::is_selectable)
}

/// The selectable item `delta` steps from `current`, wrapping around and
/// skipping section titles.
pub fn step_selection(
    items: &[SearchSuggestion],
    current: Option<usize>,
    delta: isize,
) -> Option<usize> {
    let selectable = items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.is_selectable())
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    if selectable.is_empty() {
        return None;
    }
    let count = selectable.len() as isize;
    let position = current
        .and_then(|current| selectable.iter().position(|index| *index == current))
        .map_or(if delta < 0 { 0 } else { -1 }, |position| position as isize);
    let next = (position + delta).rem_euclid(count);
    Some(selectable[next as usize])
}

/// The selected index, falling back to the first selectable item when the
/// stored one no longer points at a selectable item.
pub fn effective_selection(items: &[SearchSuggestion], selected: Option<usize>) -> Option<usize> {
    selected
        .filter(|index| {
            items
                .get(*index)
                .is_some_and(SearchSuggestion::is_selectable)
        })
        .or_else(|| first_selectable(items))
}

#[cfg(test)]
mod tests {
    use super::*;
    use SearchOperator::*;
    use SearchSuggestion::*;

    fn folders(partial: &str, folders: &[&str]) -> FolderSuggestions {
        FolderSuggestions {
            partial: partial.into(),
            folders: folders.iter().map(|folder| folder.to_string()).collect(),
        }
    }

    #[test]
    fn empty_query_lists_every_operator_then_history() {
        let history = vec!["foo".to_string()];
        assert_eq!(
            search_suggestions("", None, &history),
            vec![
                OptionsHeader,
                Operator(Path),
                Operator(File),
                Operator(Tag),
                Operator(Line),
                HistoryHeader,
                History("foo".into()),
            ]
        );
    }

    #[test]
    fn a_word_keeps_only_operators_it_prefixes_and_never_shows_history() {
        let history = vec!["foo".to_string()];
        assert_eq!(
            search_suggestions("readme Pa", None, &history),
            vec![OptionsHeader, Operator(Path)]
        );
        assert_eq!(search_suggestions("readme", None, &history), vec![]);
        assert_eq!(
            search_suggestions("readme ", None, &history),
            vec![
                OptionsHeader,
                Operator(Path),
                Operator(File),
                Operator(Tag),
                Operator(Line)
            ]
        );
        assert_eq!(
            search_suggestions("-f", None, &[]),
            vec![OptionsHeader, Operator(File)]
        );
    }

    #[test]
    fn path_operand_lists_the_ranked_folders() {
        let ranked = folders("src", &["src", "src/components"]);
        assert_eq!(folder_request("foo path:src"), Some("src"));
        assert_eq!(folder_request("path:"), Some(""));
        assert_eq!(
            search_suggestions("foo path:src", Some(&ranked), &[]),
            vec![Folder("src".into()), Folder("src/components".into())]
        );
        assert_eq!(search_suggestions("path:", None, &[]), vec![]);
    }

    #[test]
    fn other_operators_quotes_regexes_and_line_groups_take_no_suggestions() {
        for query in [
            "file:",
            "file:ma",
            "tag:wo",
            "line:(",
            "line:(foo ba",
            "\"open quo",
            "/rege",
            "path:\"my fo",
        ] {
            assert_eq!(search_suggestions(query, None, &[]), vec![], "{query}");
            assert_eq!(folder_request(query), None, "{query}");
        }
        assert_eq!(
            search_suggestions("(foo p", None, &[]),
            vec![OptionsHeader, Operator(Path)],
            "a plain group is not an operator's group"
        );
        assert_eq!(
            search_suggestions("line:(foo) ta", None, &[]),
            vec![OptionsHeader, Operator(Tag)],
            "a closed group ends its scope"
        );
    }

    #[test]
    fn choosing_rewrites_only_the_trailing_token() {
        assert_eq!(
            apply_search_suggestion("readme pa", &Operator(Path)).as_deref(),
            Some("readme path:")
        );
        assert_eq!(
            apply_search_suggestion("-f", &Operator(File)).as_deref(),
            Some("-file:")
        );
        assert_eq!(
            apply_search_suggestion("", &Operator(Line)).as_deref(),
            Some("line:(")
        );
        assert_eq!(
            apply_search_suggestion("foo path:co", &Folder("src/components".into())).as_deref(),
            Some("foo path:src/components ")
        );
        assert_eq!(
            apply_search_suggestion("path:my", &Folder("my notes".into())).as_deref(),
            Some("path:\"my notes\" ")
        );
        assert_eq!(
            apply_search_suggestion("", &History("old query".into())).as_deref(),
            Some("old query")
        );
        assert_eq!(apply_search_suggestion("", &OptionsHeader), None);
    }

    #[test]
    fn selection_starts_on_the_first_item_skips_titles_and_wraps() {
        let items = vec![
            OptionsHeader,
            Operator(Path),
            Operator(File),
            HistoryHeader,
            History("a".into()),
        ];
        assert_eq!(first_selectable(&items), Some(1));
        assert_eq!(step_selection(&items, Some(1), 1), Some(2));
        assert_eq!(step_selection(&items, Some(2), 1), Some(4));
        assert_eq!(step_selection(&items, Some(4), 1), Some(1));
        assert_eq!(step_selection(&items, Some(1), -1), Some(4));
        assert_eq!(step_selection(&items, None, 1), Some(1));
        assert_eq!(step_selection(&[OptionsHeader], None, 1), None);
        assert_eq!(effective_selection(&items, Some(0)), Some(1));
        assert_eq!(effective_selection(&items, Some(9)), Some(1));
        assert_eq!(effective_selection(&items, Some(4)), Some(4));
    }
}
