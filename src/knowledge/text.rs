//! Turns a document into passages: pieces that are found and shown one by one.

use crate::error::{ApiError, ApiResult, Issue};

/// Longer sections are divided at the next blank line, at twice the length anywhere.
const PASSAGE_CHARS: usize = 1_200;
const MAX_PASSAGES: usize = 10_000;

#[derive(Debug, Clone, PartialEq)]
pub struct Passage {
    /// The headings above it, or the name of the document.
    pub title: String,
    /// 1-based first line, 0 when the document has no lines.
    pub line: i32,
    pub text: String,
}

fn is_pdf(content: &[u8]) -> bool {
    content.starts_with(b"%PDF-")
}

fn refuse(message: &str) -> ApiError {
    ApiError::invalid("content", message)
}

/// The text of a document. Takes a while for a long PDF.
pub fn plain(content: &[u8]) -> ApiResult<String> {
    if is_pdf(content) {
        // pdf-extract panics on some damaged files.
        let text = std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(content));
        let Ok(Ok(text)) = text else { return Err(refuse("This PDF cannot be read.")) };
        // Not every database stores a NUL.
        Ok(text.replace('\0', ""))
    } else {
        let text = std::str::from_utf8(content).ok().filter(|text| !text.contains('\0'));
        let Some(text) = text else { return Err(refuse("Only PDF and text files in UTF-8 can be read.")) };
        Ok(text.trim_start_matches('\u{feff}').to_owned())
    }
}

/// The passages of a document.
pub fn passages(name: &str, content: &[u8]) -> ApiResult<Vec<Passage>> {
    let mut passages = divide(&plain(content)?, name);
    if is_pdf(content) {
        passages.iter_mut().for_each(|passage| passage.line = 0);
    }
    match passages.len() {
        0 => Err(refuse("There is no text in this document.")),
        1..=MAX_PASSAGES => Ok(passages),
        _ => Err(refuse("This document is too long. Divide it into several.")),
    }
}

/// Divides Markdown or plain text at its headings and long sections at blank lines.
fn divide(text: &str, name: &str) -> Vec<Passage> {
    let mut sections =
        Sections { name, headings: Vec::new(), passages: Vec::new(), text: String::new(), chars: 0, line: 1 };
    let mut fenced = false;
    for (line, number) in text.lines().zip(1..) {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
        }
        let level = trimmed.chars().take_while(|c| *c == '#').count();
        if !fenced && (1..=6).contains(&level) && trimmed[level..].starts_with(' ') {
            sections.finish(number);
            sections.headings.retain(|(above, _)| *above < level);
            sections.headings.push((level, trimmed[level..].trim().to_owned()));
        } else if line.trim().is_empty() && !fenced && sections.chars >= PASSAGE_CHARS {
            sections.finish(number);
        }
        // Text from PDFs and data can be one endless line.
        let mut rest = line;
        while let Some((end, _)) = rest.char_indices().nth(PASSAGE_CHARS * 2) {
            sections.add(&rest[..end], number);
            rest = &rest[end..];
        }
        sections.add(rest, number);
    }
    sections.finish(0);
    sections.passages
}

struct Sections<'a> {
    name: &'a str,
    headings: Vec<(usize, String)>,
    passages: Vec<Passage>,
    /// The passage that is being collected, its length and first line.
    text: String,
    chars: usize,
    line: i32,
}

impl Sections<'_> {
    fn add(&mut self, line: &str, number: i32) {
        let chars = line.chars().count() + 1;
        if self.chars > 0 && self.chars + chars > PASSAGE_CHARS * 2 {
            self.finish(number);
        }
        if self.text.is_empty() {
            if line.trim().is_empty() {
                return;
            }
            self.line = number;
        }
        self.text.push_str(line);
        self.text.push('\n');
        self.chars += chars;
    }

    fn finish(&mut self, next_line: i32) {
        let text = std::mem::take(&mut self.text);
        self.chars = 0;
        let line = std::mem::replace(&mut self.line, next_line);
        if text.trim().is_empty() {
            return;
        }
        let headings: Vec<_> = self.headings.iter().map(|(_, heading)| heading.as_str()).collect();
        let title = if headings.is_empty() { self.name.to_owned() } else { headings.join(" > ") };
        self.passages.push(Passage { title, line, text: text.trim_end().to_owned() });
    }
}

/// `Issue` with one path, for values that are checked one by one.
impl ApiError {
    pub fn invalid(path: &str, message: impl Into<String>) -> Self {
        Self::Invalid(vec![Issue { path: path.into(), message: message.into() }])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_is_divided_at_headings() {
        let text = "\u{feff}Intro\n\n# Tax\n\nGeneral\n## VAT\n```\n# no heading\n```\n# Other\nx\n";
        let found: Vec<_> = passages("a.md", text.as_bytes())
            .unwrap()
            .into_iter()
            .map(|passage| (passage.title, passage.line, passage.text))
            .collect();
        let expected = [
            ("a.md", 1, "Intro"),
            ("Tax", 3, "# Tax\n\nGeneral"),
            ("Tax > VAT", 6, "## VAT\n```\n# no heading\n```"),
            ("Other", 10, "# Other\nx"),
        ];
        assert_eq!(found, expected.map(|(title, line, text)| (title.to_owned(), line, text.to_owned())));
    }

    #[test]
    fn no_passage_is_too_long_and_nothing_is_lost() {
        let long = "ä".repeat(PASSAGE_CHARS * 5);
        let words = "some words in a line\n".repeat(500);
        let paragraphs = format!("{}\n\n", "word ".repeat(100)).repeat(20);
        for text in [long, words, paragraphs] {
            let found = passages("a.txt", text.as_bytes()).unwrap();
            assert!(found.len() > 1);
            assert!(found.iter().all(|passage| passage.text.chars().count() <= PASSAGE_CHARS * 2));
            let letters = |text: &str| text.chars().filter(|c| !c.is_whitespace()).count();
            assert_eq!(found.iter().map(|passage| letters(&passage.text)).sum::<usize>(), letters(&text));
        }
    }

    #[test]
    fn what_has_no_text_is_refused() {
        for content in [&b""[..], b" \n\n", b"\xff\xfe\x00", b"a\0b", b"%PDF-1.7 broken"] {
            assert!(matches!(passages("x", content), Err(ApiError::Invalid(_))), "{content:?}");
        }
    }
}
