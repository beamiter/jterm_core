//! Durable, read-only search evidence. Opening a hit never resumes a provider
//! or enlarges the context submitted to a model.
use super::{ConversationId, WorkspaceQuery, WorkspaceRow};
use serde::{Deserialize, Serialize};
use std::cell::OnceCell;

pub const WORKSPACE_SEARCH_LIMIT: usize = 100;
pub const WORKSPACE_TEXT_BYTES: usize = 256 * 1024;
pub const WORKSPACE_TEXT_BATCH: usize = 32;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WorkspaceSearchRequest {
    pub query: String,
    pub conversation: Option<ConversationId>,
    /// Stable document cursor. New documents are not injected into later pages.
    pub before: Option<u64>,
    pub limit: usize,
    pub include_archived: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum SearchSource {
    #[default]
    Metadata,
    ApiMessage,
    NativeTurn,
    ProviderHistory,
    ImportedHistory,
    Validation,
}
impl SearchSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Metadata => "Conversation metadata",
            Self::ApiMessage => "Saved API message",
            Self::NativeTurn => "Native task history",
            Self::ProviderHistory => "Provider history (indexed excerpt)",
            Self::ImportedHistory => "Imported history (read-only)",
            Self::Validation => "Validation evidence",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceSearchAnchor {
    pub event_id: String,
    pub message_sequence: Option<u64>,
    pub revision: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceSearchHit {
    pub row: WorkspaceRow,
    pub anchor: WorkspaceSearchAnchor,
    pub source: SearchSource,
    pub snippet: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct SearchCoverage {
    pub conversations: usize,
    pub indexed_documents: usize,
    pub pending_conversations: usize,
    pub pending_messages: usize,
    /// CLI/provider histories are explicitly indexed excerpts, not a claim
    /// that discovery sampled every message in the original history files.
    pub external_documents: usize,
    pub provider_history_complete: bool,
}
impl SearchCoverage {
    pub fn label(&self) -> String {
        format!(
            "{} conversations · {} indexed records · {} conversations / {} saved messages pending · provider history may be partial",
            self.conversations, self.indexed_documents, self.pending_conversations, self.pending_messages
        )
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WorkspaceSearchPage {
    pub hits: Vec<WorkspaceSearchHit>,
    pub next_before: Option<u64>,
    pub coverage: SearchCoverage,
}

/// Text explicitly admitted for search, never executable input. Repeating the
/// same (conversation,event_id,revision) is idempotent. A changed revision
/// replaces the record instead of creating duplicate matches.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceTextDocument {
    pub conversation: ConversationId,
    pub event_id: String,
    pub revision: String,
    pub source: SearchSource,
    pub message_sequence: Option<u64>,
    pub text: String,
    pub truncated: bool,
}

/// One borrowed candidate. A metadata-only filter need not allocate a copy of
/// the body; otherwise matching and snippet location share the lowercase text.
pub(super) struct DocumentText<'a> {
    text: &'a str,
    lower: OnceCell<String>,
}

impl<'a> DocumentText<'a> {
    pub(super) fn new(text: &'a str) -> Self {
        Self {
            text,
            lower: OnceCell::new(),
        }
    }

    pub(super) fn lower(&self) -> &str {
        self.lower.get_or_init(|| self.text.to_lowercase())
    }

    pub(super) fn snippet(&self, query: &WorkspaceQuery) -> String {
        let safe = jagent::redact_secrets_cow(self.text);
        if std::ptr::eq(self.text, safe.as_ref()) {
            self.excerpt(query)
        } else {
            DocumentText::new(&safe).excerpt(query)
        }
    }

    fn excerpt(&self, query: &WorkspaceQuery) -> String {
        let found = query.snippet_offset(self);
        let center = self.original_offset(found);
        let start = self.text[..center]
            .char_indices()
            .rev()
            .nth(47)
            .map_or(0, |(index, _)| index);
        let mut result = String::new();
        if start > 0 {
            result.push('…');
        }
        let mut chars = self.text[start..].chars();
        result.extend(
            chars
                .by_ref()
                .take(300)
                .filter(|ch| !ch.is_control() || matches!(*ch, '\n' | '\t')),
        );
        if chars.next().is_some() {
            result.push('…');
        }
        result
    }

    // Lowercasing can expand a scalar (İ → i + combining dot). Even a match
    // inside an expansion must map to a character boundary in the source.
    fn original_offset(&self, mut folded: usize) -> usize {
        if folded == 0 || self.text.is_ascii() {
            return folded;
        }
        for (index, ch) in self.text.char_indices() {
            let bytes = ch.to_lowercase().map(char::len_utf8).sum::<usize>();
            if folded < bytes {
                return index;
            }
            folded -= bytes;
        }
        self.text.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_follow_parsed_phrases_and_original_unicode_offsets() {
        let text = format!(
            "title token 错误 {} 正确 错误 提示 {}",
            "İ".repeat(400),
            "尾".repeat(300)
        );
        let body = DocumentText::new(&text);
        for query in [
            r#"title content:"错误 提示" -body:else"#,
            r#"body:"错误 提示" token"#,
            r#""错误 提示" -else"#,
        ] {
            let snippet = body.snippet(&WorkspaceQuery::parse(query).unwrap());
            assert!(snippet.starts_with('…') && snippet.ends_with('…'));
            assert_eq!(snippet.chars().count(), 302);
            assert_eq!(
                snippet[..snippet.find("错误 提示").unwrap()]
                    .chars()
                    .count(),
                49
            );
        }
        assert_eq!(DocumentText::new("İ").original_offset(1), 0);
    }

    #[test]
    fn snippets_keep_redaction_and_skip_lowercasing_for_metadata_queries() {
        let query = WorkspaceQuery::parse("kind:cli -body:excluded").unwrap();
        let body = DocumentText::new("visible\u{0007}\tline\n");
        assert_eq!(body.snippet(&query), "visible\tline\n");
        assert!(body.lower.get().is_none());

        let text = "Authorization: Bearer ghp_abcdefghijklmnopqrstuvwxyzABCDEFGHIJ";
        let body = DocumentText::new(text);
        assert_eq!(body.snippet(&query), crate::redact::redact_secrets(text));
        assert!(!body.snippet(&query).contains("ghp_"));
    }
}
