//! Hit testing on the exact logical text of a read-only terminal document.
use super::{detect_delimited_references, plain_url_at, DelimitedReference, SourceLocation};
use std::ops::Range;

/// Find an unambiguous HTTP(S) target at a byte in a document.
pub fn document_url_at(text: &str, byte: usize) -> Option<Range<usize>> {
    let line = Line::at(text, byte)?;
    if line.delimited(text).is_some() {
        return None;
    }
    let range = plain_url_at(line.text, line.offset)?;
    Some(line.start + range.start..line.start + range.end)
}

/// Find the exact path candidate under a click. The caller applies its path
/// policy and asks the user to confirm the local read.
pub fn document_local_reference_at(text: &str, byte: usize) -> Option<String> {
    document_local_source_at(text, byte).map(|reference| reference.target)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentLocalReference {
    pub target: String,
    pub location: Option<SourceLocation>,
    pub delimited: bool,
}

/// Resolve a path and any source coordinates explicitly written outside its
/// quotes. Keep the coordinates separate from the exact filename.
pub fn document_local_source_at(text: &str, byte: usize) -> Option<DocumentLocalReference> {
    let line = Line::at(text, byte)?;
    if let Some(reference) = line.delimited(text) {
        return (!reference.blocked && !reference.web).then_some(DocumentLocalReference {
            target: reference.target,
            location: reference.location,
            delimited: true,
        });
    }
    if plain_url_at(line.text, line.offset).is_some() {
        return None;
    }
    let delimiter = |ch: char| ch.is_whitespace() || "<>\"'`()[]{}「」“”".contains(ch);
    let (before, after) = line.text.split_at(line.offset);
    if after.starts_with(delimiter) {
        return None;
    }
    let start = before
        .char_indices()
        .rfind(|&(_, ch)| delimiter(ch))
        .map_or(0, |(i, ch)| i + ch.len_utf8());
    let end = after
        .find(delimiter)
        .map_or(line.text.len(), |i| line.offset + i);
    Some(DocumentLocalReference {
        target: line.text[start..end].to_owned(),
        location: None,
        delimited: false,
    })
}

struct Line<'a> {
    text: &'a str,
    start: usize,
    offset: usize,
}

impl<'a> Line<'a> {
    fn at(document: &'a str, byte: usize) -> Option<Self> {
        if byte == document.len() || !document.is_char_boundary(byte) {
            return None;
        }
        let start = document[..byte].rfind('\n').map_or(0, |i| i + 1);
        let end = document[byte..]
            .find('\n')
            .map_or(document.len(), |i| byte + i);
        (byte < end).then_some(Self {
            text: &document[start..end],
            start,
            offset: byte - start,
        })
    }

    fn delimited(&self, document: &str) -> Option<DelimitedReference> {
        // The delimited parser accepts at most eight logical lines.
        let start = document[..self.start]
            .rmatch_indices('\n')
            .nth(7)
            .map_or(0, |(i, _)| i + 1);
        let line_end = self.start + self.text.len();
        let end = document[line_end..]
            .match_indices('\n')
            .nth(7)
            .map_or(document.len(), |(i, _)| line_end + i);
        let row = document[start..self.start].matches('\n').count();
        let lines: Vec<_> = document[start..end].split('\n').collect();
        detect_delimited_references(&lines)
            .into_iter()
            .find(|reference| {
                reference
                    .spans
                    .iter()
                    .any(|(line, span)| *line == row && span.contains(&self.offset))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_reference_keeps_literal_names_and_web_targets_separate() {
        let doc =
            "guide （not a reference） (src/中 文.rs:12) ./file.md\nhttps://example.test/guide?";
        let spaced = doc.find('中').unwrap();
        assert_eq!(
            document_local_reference_at(doc, spaced).as_deref(),
            Some("src/中 文.rs:12")
        );
        let literal = doc.find("file.md").unwrap();
        assert_eq!(
            document_local_reference_at(doc, literal).as_deref(),
            Some("./file.md")
        );
        let web = doc.find("example.test").unwrap();
        assert_none_local_and_exact_web(doc, web);
        let untrusted = "($HOME/src/file.md)";
        assert_eq!(
            document_local_reference_at(untrusted, 12).as_deref(),
            Some("$HOME/src/file.md")
        );
    }

    fn assert_none_local_and_exact_web(doc: &str, offset: usize) {
        assert!(document_local_reference_at(doc, offset).is_none());
        assert_eq!(
            &doc[document_url_at(doc, offset).unwrap()],
            "https://example.test/guide"
        );
    }

    #[test]
    fn ambiguous_hard_lines_do_not_fall_back_to_fragments() {
        for (doc, tokens) in [
            (
                "(https://trusted.example/\nother/path.md)",
                ["trusted", "path.md"],
            ),
            ("(/tmp/first-\nsecond.md)", ["first", "second"]),
            ("(https://user@example.test/path)", ["https", "path"]),
        ] {
            for token in tokens {
                let byte = doc.find(token).unwrap();
                assert!(document_url_at(doc, byte).is_none(), "{doc:?}");
                assert!(document_local_reference_at(doc, byte).is_none(), "{doc:?}");
            }
        }
    }

    #[test]
    fn quoted_paths_resolve_the_whole_name_at_each_visible_part() {
        let cases = [
            ("see `./docs/中 文.md:3:2` now", "./docs/中 文.md:3:2"),
            (
                "open './docs/report draft.md:7'",
                "./docs/report draft.md:7",
            ),
            (
                "read \"./docs/O'Brien notes.md:4:5\"",
                "./docs/O'Brien notes.md:4:5",
            ),
            ("打开「编号 记录.md:3:4」预览", "编号 记录.md:3:4"),
            ("打开 “编号 记录.md:3:4”", "编号 记录.md:3:4"),
            ("see (reports/O'Brien.rs:2:3)", "reports/O'Brien.rs:2:3"),
            ("see (reports/file`name.rs:2:3)", "reports/file`name.rs:2:3"),
            (
                "load \"./path with spaces/Makefile\"",
                "./path with spaces/Makefile",
            ),
        ];
        for (document, target) in cases {
            let start = document.find(target).unwrap();
            for (offset, _) in target.char_indices() {
                assert_eq!(
                    document_local_reference_at(document, start + offset).as_deref(),
                    Some(target),
                    "{document:?} at {offset}",
                );
                assert!(document_url_at(document, start + offset).is_none());
            }
        }
    }

    #[test]
    fn markdown_angle_destination_never_exposes_the_bare_suffix() {
        let path = "./docs/中文 手册.md";
        let document = format!("open [手册](<{path}>)");
        let start = document.find(path).unwrap();
        for (offset, _) in path.char_indices() {
            let reference = document_local_source_at(&document, start + offset).unwrap();
            assert_eq!(reference.target, path);
            assert!(reference.delimited);
            assert_eq!(reference.location, None);
        }
        let document = "[read](<./docs/Read Me.md:3:2>)";
        let suffix = document.find("Me.md").unwrap();
        assert!(document_local_source_at(document, suffix).is_none());
    }

    #[test]
    fn rejected_quoted_paths_do_not_expose_a_valid_suffix_or_prefix() {
        let cases = [
            ("use `./docs/one\\ two.md` here", "two.md"),
            ("use \"./docs/a \u{200b}b.md\"", "b.md"),
            ("use \"./docs/a.md\"tail", "a.md"),
            ("use \"https://example.test/one two.md\"", "two.md"),
        ];
        for (document, token) in cases {
            let byte = document.find(token).unwrap();
            assert!(
                document_local_reference_at(document, byte).is_none(),
                "{document}"
            );
            assert!(document_url_at(document, byte).is_none(), "{document}");
        }
        let document = "\"https://example.test/guide.md\"";
        let offset = document.find("example").unwrap();
        let url = document_url_at(document, offset).unwrap();
        assert_eq!(&document[url], "https://example.test/guide.md");
    }

    #[test]
    fn quoted_local_file_uri_tokens_keep_their_existing_dispatch() {
        for uri in [
            "file:///tmp/Link%20File.md:2:3",
            "file://localhost/tmp/Link%20File.md:2:3",
        ] {
            let document = format!("`{uri}`");
            let offset = document.find("Link").unwrap();
            assert_eq!(
                document_local_reference_at(&document, offset).as_deref(),
                Some(uri)
            );
            assert!(document_url_at(&document, offset).is_none());
        }
        for document in [
            "`file://remote/tmp/Link%20File.md`",
            "`file:///tmp/Link File.md`",
        ] {
            let offset = document.find("File.md").unwrap();
            assert!(document_local_reference_at(document, offset).is_none());
        }
    }

    #[test]
    fn outside_coordinates_follow_the_exposed_path_and_suffix_cells() {
        for (document, path) in [
            ("from \"Read Me.md\":3:2: error", "Read Me.md"),
            ("from `Read Me.md:7`:3:2", "Read Me.md:7"),
            ("打开「目录/名称.md」:3:2。", "目录/名称.md"),
        ] {
            let expected = DocumentLocalReference {
                target: path.into(),
                location: Some(SourceLocation {
                    line: 3,
                    column: Some(2),
                }),
                delimited: true,
            };
            let start = document.find(path).unwrap();
            let suffix = document.find(":3:2").unwrap();
            for byte in path
                .char_indices()
                .map(|(offset, _)| start + offset)
                .chain(suffix..suffix + ":3:2".len())
            {
                assert_eq!(
                    document_local_source_at(document, byte),
                    Some(expected.clone())
                );
                assert!(document_url_at(document, byte).is_none());
            }
            assert!(document_local_source_at(document, start + path.len()).is_none());
        }
    }

    #[test]
    fn inside_or_malformed_coordinates_preserve_existing_resolution() {
        let inside = "\"Read Me.md:3:2\"";
        let expected_inside = document_local_source_at(inside, 2).unwrap();
        assert_eq!(expected_inside.target, "Read Me.md:3:2");
        assert_eq!(expected_inside.location, None);

        for suffix in [
            ":0:2",
            ":3:0",
            ":3::2",
            ":3:2:1",
            ":3.14",
            ":3x",
            ":9999999999999999999999999",
        ] {
            let document = format!("\"Read Me.md\"{suffix}");
            let result = document_local_source_at(&document, 2).unwrap();
            assert_eq!(result.target, "Read Me.md");
            assert_eq!(result.location, None, "{document}");
        }
        assert_eq!(
            document_local_source_at("\"Read Me.md\":12.", 2)
                .unwrap()
                .location,
            Some(SourceLocation {
                line: 12,
                column: None
            })
        );
    }
}
