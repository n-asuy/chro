//! JSON editing decisions independent of native input dispatch.
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    Key,
    String,
    Number,
    Literal,
    Punctuation,
}

pub fn tokens(text: &str) -> Vec<(Range<usize>, Token)> {
    let mut result = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        let kind = match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i = (i + 2).min(bytes.len());
                    } else if bytes[i] == b'"' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
                let next = text[i..].trim_start().as_bytes().first().copied();
                if next == Some(b':') {
                    Token::Key
                } else {
                    Token::String
                }
            }
            b'-' | b'0'..=b'9' => {
                i += 1;
                while i < bytes.len()
                    && matches!(bytes[i], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
                {
                    i += 1;
                }
                Token::Number
            }
            b't' | b'f' | b'n' => {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                    i += 1;
                }
                Token::Literal
            }
            b'{' | b'}' | b'[' | b']' | b':' | b',' => {
                i += 1;
                Token::Punctuation
            }
            _ => {
                i += text[i..].chars().next().map_or(1, char::len_utf8);
                continue;
            }
        };
        // An incomplete escape may end in a multibyte character; token edges
        // still have to be valid text boundaries for the native shaper.
        while i < text.len() && !text.is_char_boundary(i) {
            i += 1;
        }
        result.push((start..i, kind));
    }
    result
}

pub fn error_range(text: &str) -> Option<Range<usize>> {
    let error = serde_json::from_str::<serde_json::Value>(text).err()?;
    if text.is_empty() {
        return None;
    }
    let line_start = text
        .split_inclusive('\n')
        .take(error.line().saturating_sub(1))
        .map(str::len)
        .sum::<usize>();
    let mut offset = (line_start + error.column().saturating_sub(1)).min(text.len() - 1);
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    Some(offset..offset + text[offset..].chars().next()?.len_utf8())
}

pub fn edit(text: &str, range: Range<usize>, insertion: &str) -> (String, usize) {
    let inside_string = tokens(text).iter().any(|(token, kind)| {
        matches!(kind, Token::Key | Token::String)
            && range.start > token.start
            && range.start < token.end
    });
    let escaped = text[..range.start]
        .chars()
        .rev()
        .take_while(|value| *value == '\\')
        .count()
        % 2
        == 1;
    if range.is_empty()
        && ((!inside_string && matches!(insertion, "}" | "]")) || (insertion == "\"" && !escaped))
        && text[range.start..].starts_with(insertion)
    {
        return (text.to_owned(), range.start + insertion.len());
    }
    let (insert, cursor_delta) = if !inside_string && insertion == "\n" {
        let line_start = text[..range.start].rfind('\n').map_or(0, |i| i + 1);
        let indent = text[line_start..range.start]
            .chars()
            .take_while(|c| *c == ' ')
            .count();
        let pair = text[..range.start].ends_with(['{', '[']);
        let inner = indent + usize::from(pair) * 2;
        let suffix = if pair && text[range.end..].starts_with(['}', ']']) {
            format!("\n{}", " ".repeat(indent))
        } else {
            String::new()
        };
        (format!("\n{}{suffix}", " ".repeat(inner)), 1 + inner)
    } else if !inside_string && range.is_empty() && matches!(insertion, "{" | "[" | "\"") {
        let closer = match insertion {
            "{" => "}",
            "[" => "]",
            _ => "\"",
        };
        (format!("{insertion}{closer}"), insertion.len())
    } else {
        (insertion.to_owned(), insertion.len())
    };
    let result = format!("{}{}{}", &text[..range.start], insert, &text[range.end..]);
    let cursor = range.start + cursor_delta;
    let format = !inside_string && (insertion.len() > 1 || matches!(insertion, "}" | "]"));
    if format {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&result) {
            if let Ok(pretty) = serde_json::to_string_pretty(&value) {
                if cursor == result.len() {
                    let end = pretty.len();
                    return (pretty, end);
                }
                let logical = result[..cursor]
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .count();
                let next = pretty
                    .char_indices()
                    .filter(|(_, c)| !c.is_whitespace())
                    .nth(logical)
                    .map_or(pretty.len(), |(offset, _)| offset);
                return (pretty, next);
            }
        }
    }
    (result, cursor)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formatting_keeps_property_order_and_typing_closes_an_existing_quote() {
        let source = r#"{"z":1,"a":{"日本語":"two words"}}"#;
        let (formatted, cursor) = edit("", 0..0, source);
        assert!(formatted.find("\"z\"").unwrap() < formatted.find("\"a\"").unwrap());
        assert_eq!(cursor, formatted.len());
        assert_eq!(edit("\"name\"", 5..5, "\""), ("\"name\"".into(), 6));
    }

    #[test]
    fn typing_pairs_brackets_and_skips_the_matching_closer() {
        assert_eq!(edit("", 0..0, "{"), ("{}".into(), 1));
        assert_eq!(edit("{}", 1..1, "}"), ("{}".into(), 2));
        assert_eq!(edit("{}", 1..1, "\n"), ("{\n  \n}".into(), 4));
    }
    #[test]
    fn paste_formats_json_and_keeps_unicode_boundaries() {
        let (text, cursor) = edit("", 0..0, r#"{"日本語":[true,42]}"#);
        assert!(text.contains("\n  \"日本語\": ["));
        assert_eq!(cursor, text.len());
        for (range, _) in tokens(&text) {
            assert!(text.is_char_boundary(range.start) && text.is_char_boundary(range.end));
        }
    }
    #[test]
    fn highlighting_distinguishes_keys_values_numbers_and_literals() {
        let text = r#"{"key":"value","n":1,"b":false}"#;
        let parts = tokens(text)
            .into_iter()
            .map(|(range, kind)| (&text[range], kind))
            .collect::<Vec<_>>();
        assert!(parts.contains(&("\"key\"", Token::Key)));
        assert!(parts.contains(&("\"value\"", Token::String)));
        assert!(parts.contains(&("1", Token::Number)));
        assert!(parts.contains(&("false", Token::Literal)));
    }
}
