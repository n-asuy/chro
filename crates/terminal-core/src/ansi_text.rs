//! Lossless printable-text projection for ANSI-styled, non-interactive logs.

use std::ops::Range;

use vte::{Params, Parser, Perform};

use crate::{Color, Style};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnsiTextSpan {
    pub range: Range<usize>,
    pub style: Style,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AnsiText {
    pub text: String,
    pub spans: Vec<AnsiTextSpan>,
    pub has_ansi: bool,
}

pub fn parse_ansi_text(input: &str) -> AnsiText {
    let mut parser = Parser::new();
    let mut output = AnsiText {
        has_ansi: input.as_bytes().contains(&0x1b),
        ..AnsiText::default()
    };
    let mut performer = AnsiTextPerformer {
        output: &mut output,
        style: Style::default(),
    };
    parser.advance(&mut performer, input.as_bytes());
    output
}

struct AnsiTextPerformer<'a> {
    output: &'a mut AnsiText,
    style: Style,
}

impl AnsiTextPerformer<'_> {
    fn push(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let start = self.output.text.len();
        self.output.text.push_str(text);
        let end = self.output.text.len();
        if let Some(last) = self
            .output
            .spans
            .last_mut()
            .filter(|span| span.range.end == start && span.style == self.style)
        {
            last.range.end = end;
        } else {
            self.output.spans.push(AnsiTextSpan {
                range: start..end,
                style: self.style,
            });
        }
    }

    fn apply_sgr(&mut self, parameters: &[u16]) {
        let parameters = if parameters.is_empty() {
            &[0][..]
        } else {
            parameters
        };
        let mut index = 0;
        while index < parameters.len() {
            let code = parameters[index];
            match code {
                0 => self.style = Style::default(),
                1 => self.style.bold = true,
                2 => self.style.dim = true,
                3 => self.style.italic = true,
                4 => self.style.underline = true,
                7 => self.style.inverse = true,
                9 => self.style.strikethrough = true,
                22 => {
                    self.style.bold = false;
                    self.style.dim = false;
                }
                23 => self.style.italic = false,
                24 => self.style.underline = false,
                27 => self.style.inverse = false,
                29 => self.style.strikethrough = false,
                30..=37 => self.style.foreground = Color::Indexed((code - 30) as u8),
                39 => self.style.foreground = Color::Default,
                40..=47 => self.style.background = Color::Indexed((code - 40) as u8),
                49 => self.style.background = Color::Default,
                90..=97 => self.style.foreground = Color::Indexed((code - 90 + 8) as u8),
                100..=107 => self.style.background = Color::Indexed((code - 100 + 8) as u8),
                38 | 48 if parameters.get(index + 1) == Some(&5) => {
                    if let Some(color) = parameters.get(index + 2) {
                        if code == 38 {
                            self.style.foreground = Color::Indexed(*color as u8);
                        } else {
                            self.style.background = Color::Indexed(*color as u8);
                        }
                        index += 2;
                    }
                }
                38 | 48 if parameters.get(index + 1) == Some(&2) => {
                    if let (Some(red), Some(green), Some(blue)) = (
                        parameters.get(index + 2),
                        parameters.get(index + 3),
                        parameters.get(index + 4),
                    ) {
                        let color = Color::Rgb(*red as u8, *green as u8, *blue as u8);
                        if code == 38 {
                            self.style.foreground = color;
                        } else {
                            self.style.background = color;
                        }
                        index += 4;
                    }
                }
                _ => {}
            }
            index += 1;
        }
    }
}

impl Perform for AnsiTextPerformer<'_> {
    fn print(&mut self, character: char) {
        let mut encoded = [0; 4];
        self.push(character.encode_utf8(&mut encoded));
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            b'\n' => self.push("\n"),
            b'\r' => self.push("\r"),
            b'\t' => self.push("\t"),
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, _intermediates: &[u8], ignore: bool, action: char) {
        if ignore || action != 'm' {
            return;
        }
        let parameters = params
            .iter()
            .map(|parameter| parameter.first().copied().unwrap_or(0))
            .collect::<Vec<_>>();
        self.apply_sgr(&parameters);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_sgr_bytes_and_preserves_text_boundaries() {
        let parsed = parse_ansi_text("plain \u{1b}[31;1mred\u{1b}[0m end");
        assert_eq!(parsed.text, "plain red end");
        assert!(parsed.has_ansi);
        assert_eq!(parsed.spans.len(), 3);
        assert_eq!(parsed.spans[1].range, 6..9);
        assert_eq!(parsed.spans[1].style.foreground, Color::Indexed(1));
        assert!(parsed.spans[1].style.bold);
        assert_eq!(parsed.spans[2].style, Style::default());
    }

    #[test]
    fn keeps_unicode_newlines_and_extended_colors() {
        let parsed = parse_ansi_text("界\n\u{1b}[38;2;12;34;56;48;5;200m色");
        assert_eq!(parsed.text, "界\n色");
        assert_eq!(parsed.spans.len(), 2);
        assert_eq!(parsed.spans[1].style.foreground, Color::Rgb(12, 34, 56));
        assert_eq!(parsed.spans[1].style.background, Color::Indexed(200));
    }

    #[test]
    fn plain_text_is_one_default_span_without_ansi() {
        let parsed = parse_ansi_text("plain");
        assert!(!parsed.has_ansi);
        assert_eq!(parsed.spans.len(), 1);
        assert_eq!(parsed.spans[0].range, 0..5);
        assert_eq!(parsed.spans[0].style, Style::default());
    }
}
