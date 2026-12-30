//! Cached, deterministic session search shared by every native frontend.
//! Build once after a changed catalog; queries never inspect the filesystem.
use super::library::{key as library_key, LibraryMatch, SessionLibraryFacts as LibraryFacts};
use super::{AgentSession, SessionCatalog, SessionLibrarySnapshot, SessionProvider, SessionStatus};
use std::collections::HashSet;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

/// Longest accepted session search, in UTF-8 bytes. Longer text is rejected
/// with an explanation (`query_error`) and matches nothing; hosts must not
/// truncate it, which could silently drop a trailing exclusion.
pub const SESSION_QUERY_MAX_BYTES: usize = 4096;
const MAX_QUERY_BYTES: usize = SESSION_QUERY_MAX_BYTES;
const MAX_QUERY_TERMS: usize = 64;

/// Local organization is independent of a provider's archived transcript state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionArchiveFilter {
    #[default]
    Active,
    Archived,
    All,
}
impl SessionArchiveFilter {
    pub const ALL: [Self; 3] = [Self::Active, Self::Archived, Self::All];
    pub fn label(self) -> &'static str {
        match self {
            Self::Active => "Active library",
            Self::Archived => "Archived here",
            Self::All => "All conversations",
        }
    }
    fn matches(self, archived: bool) -> bool {
        match self {
            Self::Active => !archived,
            Self::Archived => archived,
            Self::All => true,
        }
    }
}
impl std::fmt::Display for SessionArchiveFilter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.label())
    }
}

/// Counts include this directory and its lexical descendants, matching the
/// project picker scope. Active totals exclude local archives; archived is an
/// independent count. A recorded wait is not proof of a currently blocked CLI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionProjectSummary {
    pub root: PathBuf,
    pub total: usize,
    pub live: usize,
    pub waiting: usize,
    pub pinned: usize,
    pub archived: usize,
    pub updated_at_ms: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionSort {
    #[default]
    Relevance,
    Recent,
    LiveFirst,
    RecentlyResumed,
}
impl SessionSort {
    pub const ALL: [Self; 4] = [
        Self::Relevance,
        Self::Recent,
        Self::LiveFirst,
        Self::RecentlyResumed,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Relevance => "Best match",
            Self::Recent => "Recent",
            Self::LiveFirst => "Live first",
            Self::RecentlyResumed => "Recently resumed",
        }
    }
}

impl std::fmt::Display for SessionSort {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.label())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionLibraryFilter {
    pub pinned_only: bool,
    pub recent_only: bool,
    /// Empty-query default browsing only; never displace exact search matches.
    pub pinned_first: bool,
    pub archive: SessionArchiveFilter,
}

/// `project` includes the absolute directory and its lexical descendants.
/// `/work/repo` never includes `/work/repo-other`. Symlink aliases remain
/// distinct; query evaluation performs no canonicalization or other disk I/O.
#[derive(Clone, Copy, Debug, Default)]
pub struct SessionQuery<'a> {
    pub text: &'a str,
    pub provider: Option<SessionProvider>,
    pub status: Option<SessionStatus>,
    pub live_only: bool,
    pub project: Option<&'a Path>,
    pub sort: SessionSort,
}

#[derive(Clone, Debug, Default)]
pub struct SessionSearchIndex {
    entries: Vec<SearchEntry>,
    /// Entry positions ordered by library identity, so one merge with the
    /// ordered library maps resolves pins and organization for every row.
    library_order: Vec<usize>,
    /// Component order places every ancestor before its descendants.
    projects: Vec<Project>,
}
#[derive(Clone, Debug)]
struct Project {
    root: PathBuf,
    /// Nearest cataloged ancestor, skipping any intermediate directories.
    parent: Option<usize>,
}
#[derive(Clone, Debug)]
struct SearchEntry {
    provider: SessionProvider,
    status: SessionStatus,
    id: String,
    key: String,
    /// Prepared once so library lookups never allocate per query row.
    library_key: String,
    title: String,
    cwd: String,
    branch: String,
    preview: String,
    provider_name: String,
    activity: &'static str,
    project: Option<usize>,
    updated_at_ms: u64,
    live: bool,
}
impl SessionSearchIndex {
    /// Normalize searchable metadata once per changed discovery snapshot.
    pub fn new(catalog: &SessionCatalog) -> Self {
        let live = catalog
            .live_processes
            .iter()
            .map(|process| (process.provider, process.id.as_str()))
            .collect::<HashSet<_>>();
        let mut entries = catalog
            .sessions
            .iter()
            .map(|session| {
                SearchEntry::new(
                    session,
                    live.contains(&(session.provider, session.id.as_str())),
                )
            })
            .collect::<Vec<_>>();
        let mut library_order = (0..entries.len()).collect::<Vec<_>>();
        library_order
            .sort_by(|left, right| entries[*left].library_key.cmp(&entries[*right].library_key));
        let projects = index_projects(catalog, &mut entries);
        Self {
            entries,
            library_order,
            projects,
        }
    }
    /// Visit in identity order so one merge resolves both library maps.
    fn visit_library<'a>(
        &self,
        library: &'a SessionLibrarySnapshot,
        visit: impl FnMut(usize, LibraryMatch<'a>),
    ) {
        library.visit_sorted(
            self.library_order
                .iter()
                .map(|&index| (index, self.entries[index].library_key.as_str())),
            visit,
        );
    }
    /// Keep the catalog's sequential access pattern when scanning text.
    /// An empty vector represents all-default facts.
    fn library_matches<'a>(&self, library: &'a SessionLibrarySnapshot) -> Vec<LibraryMatch<'a>> {
        if library.is_empty() {
            return Vec::new();
        }
        let mut matches = vec![LibraryMatch::default(); self.entries.len()];
        self.visit_library(library, |index, matched| matches[index] = matched);
        matches
    }
    pub fn query_with_library(
        &self,
        query: &SessionQuery<'_>,
        library: &SessionLibrarySnapshot,
        filter: SessionLibraryFilter,
    ) -> Vec<usize> {
        self.query_filtered(query, Some(library), filter)
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn query_error(text: &str) -> Option<String> {
        parse_query(text, &[]).err()
    }
    pub fn projects(&self, library: &SessionLibrarySnapshot) -> Vec<SessionProjectSummary> {
        let mut projects = self
            .projects
            .iter()
            .map(|project| SessionProjectSummary {
                root: project.root.clone(),
                ..Default::default()
            })
            .collect::<Vec<_>>();
        // Aggregation is order-independent. Use each library match directly
        // instead of allocating a catalog-sized lookup table.
        let mut accumulate = |index: usize, matched: LibraryMatch<'_>| {
            let entry = &self.entries[index];
            let Some(slot) = entry.project else { return };
            let project = &mut projects[slot];
            let facts = matched.facts();
            project.updated_at_ms = project.updated_at_ms.max(entry.updated_at_ms);
            if facts.archived {
                project.archived += 1;
            } else {
                project.total += 1;
                project.live += usize::from(entry.live);
                project.waiting += usize::from(entry.status == SessionStatus::Waiting);
                project.pinned += usize::from(facts.pinned);
            }
        };
        if library.is_empty() {
            for index in 0..self.entries.len() {
                accumulate(index, LibraryMatch::default());
            }
        } else {
            self.visit_library(library, accumulate);
        }
        // Every child is complete by the time we visit its parent. Each
        // session and project contributes just once, even for deep paths.
        for (slot, project) in self.projects.iter().enumerate().rev() {
            if let Some(parent) = project.parent {
                let (before, rest) = projects.split_at_mut(slot);
                let parent = &mut before[parent];
                let child = &rest[0];
                parent.total += child.total;
                parent.live += child.live;
                parent.waiting += child.waiting;
                parent.pinned += child.pinned;
                parent.archived += child.archived;
                parent.updated_at_ms = parent.updated_at_ms.max(child.updated_at_ms);
            }
        }
        projects
    }
    /// All whitespace-separated terms must match some indexed field. The
    /// returned indices refer to the catalog supplied to `new`, never sorted
    /// row numbers or a refreshed catalog. Rebuild after replacing that catalog.
    pub fn query(&self, query: &SessionQuery<'_>) -> Vec<usize> {
        self.query_filtered(
            query,
            None,
            SessionLibraryFilter {
                archive: SessionArchiveFilter::All,
                ..Default::default()
            },
        )
    }
    fn query_filtered(
        &self,
        query: &SessionQuery<'_>,
        library: Option<&SessionLibrarySnapshot>,
        filter: SessionLibraryFilter,
    ) -> Vec<usize> {
        let Ok(mut terms) = parse_query(query.text, &self.projects) else {
            return Vec::new();
        };
        // All terms are conjunctive, and scores add. Run cheap metadata
        // filters before touching potentially long previews, even when
        // a user appends a filter at the end of an existing query.
        terms.sort_by_key(|term| match term.field {
            SearchField::Provider | SearchField::Status | SearchField::Is => 0,
            SearchField::Any => 2,
            _ => 1,
        });
        let normalized = query.text.trim().to_lowercase();
        // An explicit positive is:archived searches the archive even when the
        // initial browsing view is Active. Other filters still intersect.
        let archive = if filter.archive == SessionArchiveFilter::Active
            && terms.iter().any(|term| {
                term.field == SearchField::Is && term.value == "archived" && !term.negative
            }) {
            SessionArchiveFilter::Archived
        } else {
            filter.archive
        };
        let project = match query.project {
            Some(path) => match normalized_absolute(path) {
                Some(path) => Some(project_range(&self.projects, &path)),
                None => return Vec::new(),
            },
            None => None,
        };
        let pinned_first = filter.pinned_first && normalized.is_empty();
        let matches = library
            .map(|library| self.library_matches(library))
            .unwrap_or_default();
        let mut alias_buffer = String::new();
        let mut ranked = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                // Catalog-only constraints are checked before library facts.
                if query
                    .provider
                    .is_some_and(|provider| entry.provider != provider)
                    || query.status.is_some_and(|status| entry.status != status)
                    || (query.live_only && !entry.live)
                    || project.as_ref().is_some_and(|scope| {
                        entry.project.is_none_or(|slot| !scope.contains(&slot))
                    })
                {
                    return None;
                }
                // Without a library every organization fact is absent.
                let facts = matches.get(index).copied().unwrap_or_default().facts();
                if !archive.matches(facts.archived)
                    || (filter.pinned_only && !facts.pinned)
                    || (filter.recent_only && facts.last_resumed_ms.is_none())
                {
                    return None;
                }
                let score = entry.score_terms(&normalized, &terms, &facts, &mut alias_buffer)?;
                // The empty-query score is always zero. A pin can replace
                // it when browsing, but never override a nonempty search.
                let priority = match query.sort {
                    SessionSort::Relevance if pinned_first => u64::from(facts.pinned),
                    SessionSort::Relevance | SessionSort::LiveFirst => score,
                    SessionSort::Recent => 0,
                    // The library normalizes zero to a missing receipt.
                    // Positive timestamps, including u64::MAX, sort above it.
                    SessionSort::RecentlyResumed => facts.last_resumed_ms.unwrap_or(0),
                };
                Some(RankedRow { index, priority })
            })
            .collect::<Vec<_>>();
        // A single total order also handles equal resume times, repeated
        // identities and unpinned rows without a second stable sort.
        ranked.sort_unstable_by(|left, right| {
            let a = &self.entries[left.index];
            let b = &self.entries[right.index];
            let live = if query.sort == SessionSort::LiveFirst {
                b.live.cmp(&a.live)
            } else {
                std::cmp::Ordering::Equal
            };
            live.then_with(|| right.priority.cmp(&left.priority))
                .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
                .then_with(|| provider_order(a.provider).cmp(&provider_order(b.provider)))
                .then_with(|| a.key.cmp(&b.key))
                .then_with(|| left.index.cmp(&right.index))
        });
        ranked.into_iter().map(|row| row.index).collect()
    }
}

fn index_projects(catalog: &SessionCatalog, entries: &mut [SearchEntry]) -> Vec<Project> {
    let mut directories = catalog
        .sessions
        .iter()
        .zip(entries)
        .filter_map(|(session, entry)| normalized_absolute(&session.cwd).map(|root| (root, entry)))
        .collect::<Vec<_>>();
    directories.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut projects = Vec::<Project>::new();
    for (root, entry) in directories {
        if projects.last().is_some_and(|last| last.root == root) {
            entry.project = Some(projects.len() - 1);
            continue;
        }
        // A subtree is contiguous in component order. The previous project
        // and its parents form the only possible ancestors of the next one.
        let mut parent = projects.len().checked_sub(1);
        while let Some(slot) = parent {
            if root.starts_with(&projects[slot].root) {
                break;
            }
            parent = projects[slot].parent;
        }
        entry.project = Some(projects.len());
        projects.push(Project { root, parent });
    }
    projects
}

// A scope need not itself be a cataloged project. Find the first possible
// descendant, then the end of the contiguous subtree, once per query.
fn project_range(projects: &[Project], root: &Path) -> Range<usize> {
    let start = projects.partition_point(|project| project.root.as_path() < root);
    let count = projects[start..].partition_point(|project| project.root.starts_with(root));
    start..start + count
}

struct RankedRow {
    index: usize,
    priority: u64,
}
impl SessionCatalog {
    /// Convenient one-shot projection. Native event loops should cache a
    /// `SessionSearchIndex` instead of rebuilding it on every rendered frame.
    pub fn query(&self, query: &SessionQuery<'_>) -> Vec<usize> {
        SessionSearchIndex::new(self).query(query)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SearchField {
    Any,
    Title,
    Id,
    Provider,
    Project,
    Branch,
    Tag,
    Status,
    Is,
}
#[derive(Debug)]
struct SearchTerm {
    field: SearchField,
    value: String,
    project: Option<Range<usize>>,
    negative: bool,
    // Validation and metadata-only hits need no searcher. Once needed,
    // reuse the same searcher across the remainder of the catalog.
    preview: std::cell::OnceCell<Box<memchr::memmem::Finder<'static>>>,
}

/// A small bounded query language, not a shell or regex. Unknown prefixes stay
/// literal (URLs and paths remain searchable). Quotes keep a phrase together;
/// a leading minus outside quotes excludes a term.
fn parse_query(text: &str, projects: &[Project]) -> Result<Vec<SearchTerm>, String> {
    if text.len() > MAX_QUERY_BYTES {
        return Err("Search is limited to 4,096 bytes.".into());
    }
    if crate::review_input::contains_noncontrol_visual_spoofing(text)
        || text.chars().any(|c| c.is_control() && !c.is_whitespace())
    {
        return Err("Search contains unsupported control or formatting characters.".into());
    }
    let mut chars = text.chars().peekable();
    let mut terms = Vec::new();
    while chars.peek().is_some() {
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        if chars.peek().is_none() {
            break;
        }
        let negative_prefix = chars.peek() == Some(&'-');
        let mut value = String::new();
        let mut quoted = false;
        while let Some(character) = chars.next() {
            if character == '"' {
                quoted = !quoted;
            } else if quoted
                && character == '\\'
                && chars.peek().is_some_and(|c| matches!(c, '"' | '\\'))
            {
                value.push(chars.next().expect("peeked character"));
            } else if character.is_whitespace() && !quoted {
                break;
            } else {
                value.push(character);
            }
        }
        if quoted {
            return Err("Close the double quote to finish this search phrase.".into());
        }
        let negative = negative_prefix && value.len() > 1;
        if negative {
            value.remove(0);
        }
        let (field, value) = match value.split_once(':') {
            Some((prefix, rest)) => match prefix.to_ascii_lowercase().as_str() {
                "title" | "name" => (SearchField::Title, rest),
                "id" => (SearchField::Id, rest),
                "provider" => (SearchField::Provider, rest),
                "project" | "cwd" => (SearchField::Project, rest),
                "branch" => (SearchField::Branch, rest),
                "tag" => (SearchField::Tag, rest),
                "status" => (SearchField::Status, rest),
                "is" => (SearchField::Is, rest),
                _ => (SearchField::Any, value.as_str()),
            },
            None => (SearchField::Any, value.as_str()),
        };
        if value.is_empty() {
            return Err("Add a value after the search field or inside the quotes.".into());
        }
        let project = (field == SearchField::Project)
            .then(|| normalized_absolute(Path::new(value)))
            .flatten()
            .map(|root| project_range(projects, &root));
        let value = value.to_lowercase();
        if field == SearchField::Is
            && !matches!(value.as_str(), "live" | "pinned" | "archived" | "resumed")
        {
            return Err("Use is:live, is:pinned, is:archived, or is:resumed.".into());
        }
        terms.push(SearchTerm {
            preview: std::cell::OnceCell::new(),
            field,
            value,
            project,
            negative,
        });
        if terms.len() > MAX_QUERY_TERMS {
            return Err("Search is limited to 64 terms.".into());
        }
    }
    Ok(terms)
}

// Reuse one buffer across rows when only ASCII letters need changing,
// including mixed labels such as "My 项目". If any non-ASCII scalar needs
// conversion, lowercase the whole string to preserve context (e.g. final Σ).
fn lowercase_alias<'a>(alias: Option<&str>, buffer: &'a mut String) -> &'a str {
    let Some(alias) = alias else { return "" };
    if alias.is_ascii()
        || alias
            .chars()
            .all(|ch| ch.is_ascii() || ch.to_lowercase().eq([ch]))
    {
        buffer.clear();
        buffer.push_str(alias);
        buffer.make_ascii_lowercase();
    } else {
        *buffer = alias.to_lowercase();
    }
    buffer
}

impl SearchEntry {
    fn new(session: &AgentSession, live: bool) -> Self {
        Self {
            provider: session.provider,
            status: session.status,
            id: session.id.to_lowercase(),
            key: session.id.clone(),
            library_key: library_key(session.provider, &session.id),
            title: session.title.trim().to_lowercase(),
            cwd: session.cwd.to_string_lossy().to_lowercase(),
            branch: session.branch.as_deref().unwrap_or("").to_lowercase(),
            preview: session.preview.to_lowercase(),
            provider_name: session.provider.label().to_lowercase(),
            activity: match session.status {
                SessionStatus::Working => "working running last recorded",
                SessionStatus::Waiting => "waiting needs input approval last recorded",
                SessionStatus::Idle => "idle ready resumable",
                SessionStatus::Unknown => "unknown state",
                SessionStatus::Archived => "archived",
            },
            project: None,
            updated_at_ms: session.updated_at_ms,
            live,
        }
    }
    fn score_terms(
        &self,
        query: &str,
        terms: &[SearchTerm],
        facts: &LibraryFacts<'_>,
        alias_buffer: &mut String,
    ) -> Option<u64> {
        // Empty browsing has no terms and no exact-match bonus to compute.
        if terms.is_empty() {
            return Some(0);
        }
        let alias = lowercase_alias(facts.alias, alias_buffer);
        let tags = facts.tags;
        let mut total = 0;
        for term in terms {
            let value = term.value.as_str();
            let score = match term.field {
                SearchField::Any => {
                    // Every location/preview score is below the smallest
                    // identity match. Tags can still outrank a title.
                    let identity = field_score(&self.id, value, 100_000)
                        .max(field_score(&self.title, value, 30_000))
                        .max(field_score(alias, value, 40_000));
                    let mut best = identity;
                    if best < 40_000 {
                        for tag in tags {
                            best = best.max(field_score(tag, value, 10_000));
                        }
                    }
                    if best < 20_000 {
                        best = best
                            .max(field_score(&self.cwd, value, 5_000))
                            .max(field_score(&self.branch, value, 5_000));
                    }
                    if best == 0 && cfg!(debug_assertions) {
                        // The debug memmem implementation is much slower
                        // than std's precompiled search for long previews.
                        // Both paths use identical non-overlapping matches.
                        best = field_score(&self.preview, value, 500);
                    } else if best == 0 {
                        let finder = term.preview.get_or_init(|| {
                            Box::new(memchr::memmem::Finder::new(value).into_owned())
                        });
                        best = preview_score(&self.preview, finder);
                    }
                    if best == 0 {
                        best = field_score(&self.provider_name, value, 100).max(field_score(
                            self.activity,
                            value,
                            100,
                        ));
                    }
                    u64::from(best)
                }
                SearchField::Title => u64::from(
                    field_score(&self.title, value, 30_000).max(field_score(alias, value, 40_000)),
                ),
                SearchField::Id => u64::from(field_score(&self.id, value, 100_000)),
                SearchField::Provider => u64::from(self.provider_name == value),
                SearchField::Project => match &term.project {
                    Some(scope) => {
                        u64::from(self.project.is_some_and(|slot| scope.contains(&slot)))
                    }
                    None => u64::from(field_score(&self.cwd, value, 5_000)),
                },
                SearchField::Branch => u64::from(field_score(&self.branch, value, 5_000)),
                SearchField::Tag => u64::from(tags.iter().any(|tag| tag == value)),
                SearchField::Status => u64::from(match value {
                    "working" | "running" => self.status == SessionStatus::Working,
                    "waiting" | "needs-input" | "approval" => self.status == SessionStatus::Waiting,
                    "idle" | "ready" => self.status == SessionStatus::Idle,
                    "unknown" => self.status == SessionStatus::Unknown,
                    "archived" => self.status == SessionStatus::Archived,
                    _ => false,
                }),
                SearchField::Is => u64::from(match value {
                    "live" => self.live,
                    "pinned" => facts.pinned,
                    "archived" => facts.archived,
                    "resumed" => facts.last_resumed_ms.is_some(),
                    _ => false,
                }),
            };
            if (score > 0) == term.negative {
                return None;
            }
            if !term.negative {
                total += score;
            }
        }
        if !query.is_empty() {
            if self.id == query {
                total += 1_000_000_000;
            }
            if self.title == query || alias == query {
                total += 100_000;
            }
        }
        Some(total)
    }
}

// Match the same non-overlapping occurrences as str::match_indices.
// A nonempty UTF-8 needle in a valid str can only start at a scalar boundary.
fn preview_score(field: &str, finder: &memchr::memmem::Finder<'_>) -> u32 {
    let mut score = 0;
    for index in finder.find_iter(field.as_bytes()) {
        if index == 0 {
            return if field.len() == finder.needle().len() {
                2000
            } else {
                1500
            };
        }
        if field[..index]
            .chars()
            .next_back()
            .is_some_and(|ch| !ch.is_alphanumeric())
        {
            return 1000;
        }
        score = 500;
    }
    score
}
fn field_score(field: &str, term: &str, weight: u32) -> u32 {
    if field == term {
        return weight * 4;
    }
    if field.starts_with(term) {
        return weight * 3;
    }
    let mut matched = false;
    let boundary = field.match_indices(term).any(|(index, _)| {
        matched = true;
        field[..index]
            .chars()
            .next_back()
            .is_some_and(|character| !character.is_alphanumeric())
    });
    if boundary {
        weight * 2
    } else if matched {
        weight
    } else {
        0
    }
}
fn provider_order(provider: SessionProvider) -> u8 {
    match provider {
        SessionProvider::Codex => 0,
        SessionProvider::Claude => 1,
    }
}
fn normalized_absolute(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    Some(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_sessions::LiveSessionProcess;
    fn session(id: &str, title: &str, cwd: &str, preview: &str, updated: u64) -> AgentSession {
        AgentSession {
            provider: SessionProvider::Codex,
            id: id.into(),
            title: title.into(),
            cwd: cwd.into(),
            updated_at_ms: updated,
            status: SessionStatus::Idle,
            preview: preview.into(),
            branch: None,
            source: "/tmp/source.jsonl".into(),
            archived: false,
        }
    }
    fn catalog(sessions: Vec<AgentSession>) -> SessionCatalog {
        SessionCatalog {
            sessions,
            ..SessionCatalog::default()
        }
    }
    #[test]
    fn prepared_preview_matches_reference_for_boundaries_and_overlaps() {
        for text in [
            "",
            "catcat cat",
            "aaaba aa",
            "aaabaaa",
            "界é🚀界",
            "δΣΣσς",
            "项目/日志 项目",
        ] {
            for term in [
                "cat", "aa", "aaa", "aba", "界", "🚀", "é", "Σ", "日志", "项目",
            ] {
                let finder = memchr::memmem::Finder::new(term);
                assert_eq!(preview_score(text, &finder), field_score(text, term, 500));
            }
        }
    }

    #[test]
    fn trailing_metadata_and_exclusions_preserve_preview_order() {
        let mut hidden = session("hidden", "", "/work", "日志", 99);
        hidden.provider = SessionProvider::Claude;
        let index = SessionSearchIndex::new(&catalog(vec![
            session("newer", "", "/work", "trace日志", 3),
            session("older", "", "/work", "trace日志 /日志", 2),
            hidden,
            session("excluded", "", "/work", "日志 fail", 5),
        ]));
        for text in ["日志 -fail provider:codex", "provider:codex 日志 -fail"] {
            assert_eq!(
                index.query(&SessionQuery {
                    text,
                    ..Default::default()
                }),
                [1, 0]
            );
        }
    }

    #[test]
    fn title_matches_beat_newer_project_and_preview_matches() {
        let catalog = catalog(vec![
            session(
                "preview",
                "Unrelated task",
                "/work/other",
                "repair renderer",
                300,
            ),
            session("path", "Unrelated task", "/work/repair/renderer", "", 200),
            session("title", "Repair renderer", "/work/other", "", 100),
        ]);
        let index = SessionSearchIndex::new(&catalog);
        let query = SessionQuery {
            text: "repair renderer",
            ..SessionQuery::default()
        };
        assert_eq!(index.query(&query), [2, 1, 0]);
        assert_eq!(
            index.query(&SessionQuery {
                sort: SessionSort::Recent,
                ..query
            }),
            [0, 1, 2]
        );
    }
    #[test]
    fn exact_uuid_beats_newer_mentions_in_title_or_preview() {
        let id = "11111111-1111-4111-8111-111111111111";
        let catalog = catalog(vec![
            session("other", id, "/work", id, 200),
            session(id, "Actual selected conversation", "/work", "", 1),
        ]);
        assert_eq!(
            catalog.query(&SessionQuery {
                text: id,
                ..SessionQuery::default()
            }),
            [1, 0]
        );
    }
    #[test]
    fn and_terms_can_span_title_branch_provider_and_unicode_preview() {
        let mut chosen = session(
            "chosen",
            "Renderer pipeline",
            "/work/graphics",
            "项目修复已完成",
            1,
        );
        chosen.branch = Some("feature/memory".into());
        let catalog = catalog(vec![
            chosen,
            session(
                "other",
                "Renderer pipeline",
                "/work/graphics",
                "unrelated",
                2,
            ),
        ]);
        let index = SessionSearchIndex::new(&catalog);
        assert_eq!(
            index.query(&SessionQuery {
                text: "RENDERER memory CODEX 项目",
                ..SessionQuery::default()
            }),
            [0]
        );
        assert!(index
            .query(&SessionQuery {
                text: "renderer missing",
                ..SessionQuery::default()
            })
            .is_empty());
    }
    #[test]
    fn project_scope_normalizes_components_and_excludes_prefix_siblings() {
        let catalog = catalog(vec![
            session("root", "Task", "/work/repo", "", 4),
            session("child", "Task", "/work/repo/subdir", "", 3),
            session("sibling", "Task", "/work/repo-other", "", 2),
            session("normalized", "Task", "/work/unused/../repo/./nested", "", 1),
        ]);
        let index = SessionSearchIndex::new(&catalog);
        let query = SessionQuery {
            project: Some(Path::new("/work/repo/./")),
            ..SessionQuery::default()
        };
        assert_eq!(index.query(&query), [0, 1, 3]);
        assert!(index
            .query(&SessionQuery {
                project: Some(Path::new("relative/repo")),
                ..query
            })
            .is_empty());
    }
    #[test]
    fn project_ranges_and_rollups_match_component_scans_across_missing_ancestors() {
        let paths = [
            "/work/repo/skip/branch/src",
            "/work/repo-other",
            "/work/Repo",
            "/Work/repo/src",
            "relative/path",
            "/work/repo",
            "/",
            "/work/repo/skip/branch",
            "/work2",
            "/work/repo/skip/other",
            "/work/repo/./skip/other",
            "/work/repo/beta/../alpha",
            "/工作/相册",
        ];
        // Identical timestamps and IDs make the expected order catalog order.
        let catalog = catalog(
            paths
                .iter()
                .map(|path| session("id", "title", path, "", 42))
                .collect(),
        );
        let index = SessionSearchIndex::new(&catalog);
        let directories = paths.map(|path| normalized_absolute(Path::new(path)));
        let mut roots = directories.iter().flatten().cloned().collect::<Vec<_>>();
        roots.sort();
        roots.dedup();
        let summaries = index.projects(&SessionLibrarySnapshot::default());
        assert_eq!(summaries.len(), roots.len());
        let members = |root: &Path, exclude: bool| {
            directories
                .iter()
                .enumerate()
                .filter_map(|(i, path)| {
                    (path.as_ref().is_some_and(|path| path.starts_with(root)) != exclude)
                        .then_some(i)
                })
                .collect::<Vec<_>>()
        };
        for (summary, root) in summaries.iter().zip(&roots) {
            assert_eq!(&summary.root, root);
            assert_eq!(summary.total, members(root, false).len(), "{root:?}");
        }
        roots.extend(["/work", "/work/repo/skip", "/missing", "/工作", "/z"].map(PathBuf::from));
        for root in roots {
            let expected = members(&root, false);
            assert_eq!(
                index.query(&SessionQuery {
                    project: Some(&root),
                    ..Default::default()
                }),
                expected,
                "{root:?}"
            );
            for (prefix, excluded) in [("project:", false), ("-cwd:", true)] {
                let text = format!("{prefix}{}", root.display());
                assert_eq!(
                    index.query(&SessionQuery {
                        text: &text,
                        ..Default::default()
                    }),
                    members(&root, excluded),
                    "{text}"
                );
            }
        }
    }
    #[test]
    fn filters_are_composed_and_liveness_is_separate_from_recorded_state() {
        let mut a = session("alive", "Alpha", "/repo", "", 1);
        a.status = SessionStatus::Working;
        let mut b = session("claude", "Beta", "/repo", "", 2);
        b.provider = SessionProvider::Claude;
        b.status = SessionStatus::Waiting;
        let mut catalog = catalog(vec![a, b, session("idle", "Gamma", "/repo", "", 3)]);
        catalog.live_processes = vec![
            LiveSessionProcess {
                provider: SessionProvider::Codex,
                id: "alive".into(),
                pid: 42,
            },
            LiveSessionProcess {
                provider: SessionProvider::Claude,
                id: "claude".into(),
                pid: 43,
            },
        ];
        let index = SessionSearchIndex::new(&catalog);
        assert_eq!(
            index.query(&SessionQuery {
                provider: Some(SessionProvider::Codex),
                status: Some(SessionStatus::Working),
                live_only: true,
                ..SessionQuery::default()
            }),
            [0]
        );
        assert!(index
            .query(&SessionQuery {
                provider: Some(SessionProvider::Codex),
                status: Some(SessionStatus::Idle),
                live_only: true,
                ..SessionQuery::default()
            })
            .is_empty());
        assert_eq!(
            index.query(&SessionQuery {
                sort: SessionSort::LiveFirst,
                ..SessionQuery::default()
            }),
            [1, 0, 2]
        );
    }
    #[test]
    fn empty_relevance_query_is_recent_and_ties_use_stable_identity() {
        let mut b = session("b", "Beta", "/repo", "", 100);
        b.provider = SessionProvider::Claude;
        let a = session("a", "Alpha", "/repo", "", 100);
        let z = session("z", "Zulu", "/repo", "", 100);
        let mut catalog = catalog(vec![b, a, z]);
        let selected_keys = |catalog: &SessionCatalog| {
            let index = SessionSearchIndex::new(catalog);
            index
                .query(&SessionQuery::default())
                .into_iter()
                .map(|i| (catalog.sessions[i].provider, catalog.sessions[i].id.clone()))
                .collect::<Vec<_>>()
        };
        let before = selected_keys(&catalog);
        catalog.sessions.reverse();
        assert_eq!(before, selected_keys(&catalog));
        assert_eq!(
            before,
            vec![
                (SessionProvider::Codex, "a".into()),
                (SessionProvider::Codex, "z".into()),
                (SessionProvider::Claude, "b".into())
            ]
        );
        assert_eq!(
            SessionSearchIndex::new(&catalog).query(&SessionQuery::default()),
            SessionSearchIndex::new(&catalog).query(&SessionQuery {
                sort: SessionSort::Recent,
                ..SessionQuery::default()
            })
        );
    }
    #[test]
    fn cached_index_is_immutable_until_catalog_replaced_and_equality_detects_changes() {
        let mut original = catalog(vec![session("same", "Old title", "/repo", "", 1)]);
        let identical = original.clone();
        assert_eq!(original, identical);
        let before = SessionSearchIndex::new(&original);
        original.sessions[0].title = "New title".into();
        assert_ne!(original, identical);
        assert_eq!(
            before.query(&SessionQuery {
                text: "old",
                ..SessionQuery::default()
            }),
            [0]
        );
        assert!(before
            .query(&SessionQuery {
                text: "new",
                ..SessionQuery::default()
            })
            .is_empty());
        assert_eq!(
            SessionSearchIndex::new(&original).query(&SessionQuery {
                text: "new",
                ..SessionQuery::default()
            }),
            [0]
        );
    }
    #[test]
    fn word_boundary_priority_considers_later_occurrences() {
        assert!(
            field_score("concatenate cat", "cat", 100) > field_score("concatenate", "cat", 100)
        );
    }
    #[test]
    fn excessive_query_is_rejected_instead_of_ignoring_required_terms() {
        let index = SessionSearchIndex::new(&catalog(vec![session("a", "target", "/repo", "", 1)]));
        assert!(index
            .query(&SessionQuery {
                text: &"x".repeat(MAX_QUERY_BYTES + 1),
                ..SessionQuery::default()
            })
            .is_empty());
        assert!(index
            .query(&SessionQuery {
                text: &"target ".repeat(MAX_QUERY_TERMS + 1),
                ..SessionQuery::default()
            })
            .is_empty());
    }
    #[test]
    fn synthetic_2048_sessions_repeated_queries_use_the_cached_projection() {
        let sessions = (0..2048)
            .map(|i| {
                session(
                    &format!("session-{i:04}"),
                    &format!("Repair renderer {i}"),
                    &format!("/work/project-{}/src", i % 16),
                    &format!("{} 项目修复", "context ".repeat(200)),
                    i,
                )
            })
            .collect();
        let catalog = catalog(sessions);
        let started = std::time::Instant::now();
        let index = SessionSearchIndex::new(&catalog);
        let build = started.elapsed();
        let started = std::time::Instant::now();
        for _ in 0..20 {
            let result = std::hint::black_box(index.query(&SessionQuery {
                text: "renderer project-3",
                ..SessionQuery::default()
            }));
            assert_eq!(result.len(), 128);
            assert!(result
                .windows(2)
                .all(|pair| catalog.sessions[pair[0]].updated_at_ms
                    > catalog.sessions[pair[1]].updated_at_ms));
        }
        eprintln!(
            "2048-session cached index: build={build:?},20 ranked queries={:?}",
            started.elapsed()
        );
        assert_eq!(index.len(), 2048);
        assert!(!index.is_empty());
        assert!(SessionSearchIndex::default().is_empty());
    }
    #[test]
    fn empty_library_keeps_project_counts_and_uses_catalog_order_for_ties() {
        let sessions = catalog(vec![
            session("b", "older", "/repo", "", 10),
            session("a", "newer", "/repo/sub", "", 20),
            session("a", "other", "/repo", "", 20),
        ]);
        let index = SessionSearchIndex::new(&sessions);
        let empty = SessionLibrarySnapshot::default();
        assert!(index.library_matches(&empty).is_empty());
        let projects = index.projects(&empty);
        assert_eq!((projects[0].total, projects[1].total), (3, 1));
        for sort in SessionSort::ALL {
            let query = SessionQuery {
                sort,
                ..Default::default()
            };
            let filter = SessionLibraryFilter {
                pinned_first: true,
                ..Default::default()
            };
            assert_eq!(index.query_with_library(&query, &empty, filter), [1, 2, 0]);
            assert_eq!(index.query(&query), [1, 2, 0]);
        }
    }

    #[test]
    fn library_merge_preserves_original_rows_across_receipts_and_nested_projects() {
        use crate::agent_sessions::{SessionLibraryEntry, SessionOrganization};
        let a = "aaaaaaaa-1111-4111-8111-111111111111";
        let b = "bbbbbbbb-2222-4222-8222-222222222222";
        let c = "cccccccc-3333-4333-8333-333333333333";
        let catalog = catalog(vec![
            session(c, "outside", "relative", "", 50),
            session(b, "sub", "/work/sub", "", 40),
            session(a, "main", "/work", "", 30),
            session(&b.to_uppercase(), "other", "/work/other", "", 20),
            session("unknown", "missing", "/work", "", 60),
        ]);
        let library = SessionLibrarySnapshot::from_entries(
            [(a, 1), (b, u64::MAX), (c, 0)]
                .into_iter()
                .map(|(id, stamp)| SessionLibraryEntry {
                    id: id.into(),
                    provider: SessionProvider::Codex,
                    pinned: true,
                    last_resumed_ms: Some(stamp),
                })
                .collect(),
        )
        .unwrap()
        .with_organization(
            SessionProvider::Codex,
            b,
            SessionOrganization {
                alias: Some("Local name".into()),
                tags: vec!["test".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let index = SessionSearchIndex::new(&catalog);
        for (matched, row) in index
            .library_matches(&library)
            .iter()
            .zip(&catalog.sessions)
        {
            assert_eq!(matched.facts(), library.facts(row.provider, &row.id));
        }
        let projects = index.projects(&library);
        assert_eq!(
            projects
                .iter()
                .map(|p| (p.total, p.pinned))
                .collect::<Vec<_>>(),
            [(4, 3), (1, 1), (1, 1)]
        );
        for (text, expected) in [
            ("", &[1, 3, 2, 4, 0][..]),
            ("title:local tag:test", &[1, 3][..]),
            ("-is:resumed", &[4, 0][..]),
        ] {
            let query = SessionQuery {
                text,
                sort: SessionSort::RecentlyResumed,
                ..Default::default()
            };
            assert_eq!(
                index.query_with_library(&query, &library, SessionLibraryFilter::default()),
                expected
            );
        }
    }

    #[test]
    fn resume_and_pin_ties_use_recency_then_identity_even_with_repeated_entries() {
        use crate::agent_sessions::SessionLibraryEntry;
        let a = "11111111-1111-4111-8111-111111111111";
        let b = "22222222-2222-4222-8222-222222222222";
        let c = "33333333-3333-4333-8333-333333333333";
        let sessions = catalog(vec![
            session(b, "match", "/repo", "", 100),
            session(c, "match", "/repo", "", 300),
            session(a, "match", "/repo", "", 100),
            session(a, "other", "/repo", "match", 100),
            session(b, "other", "/repo", "match", 200),
        ]);
        let library = SessionLibrarySnapshot::from_entries(
            [a, b]
                .into_iter()
                .map(|id| SessionLibraryEntry {
                    id: id.into(),
                    provider: SessionProvider::Codex,
                    pinned: true,
                    last_resumed_ms: Some(42),
                })
                .collect(),
        )
        .unwrap();
        let index = SessionSearchIndex::new(&sessions);
        let filter = SessionLibraryFilter {
            pinned_first: true,
            ..Default::default()
        };
        for (text, sort) in [
            (" ", SessionSort::Relevance),
            ("match", SessionSort::RecentlyResumed),
        ] {
            let query = SessionQuery {
                text,
                sort,
                ..Default::default()
            };
            assert_eq!(
                index.query_with_library(&query, &library, filter),
                [4, 2, 3, 0, 1]
            );
        }
    }

    #[test]
    fn library_filters_sort_receipts_and_never_override_nonempty_search() {
        use crate::agent_sessions::SessionLibraryEntry;
        let a = "11111111-1111-4111-8111-111111111111";
        let b = "22222222-2222-4222-8222-222222222222";
        let c = "33333333-3333-4333-8333-333333333333";
        let catalog = catalog(vec![
            session(a, "Exact renderer", "/repo", "", 300),
            session(b, "Other work", "/repo", "renderer", 200),
            session(c, "Never resumed", "/repo", "", 100),
        ]);
        let library = SessionLibrarySnapshot::from_entries(vec![
            SessionLibraryEntry {
                provider: SessionProvider::Codex,
                id: a.into(),
                pinned: false,
                last_resumed_ms: Some(10),
            },
            SessionLibraryEntry {
                provider: SessionProvider::Codex,
                id: b.into(),
                pinned: true,
                last_resumed_ms: Some(20),
            },
        ])
        .unwrap();
        let index = SessionSearchIndex::new(&catalog);
        assert_eq!(
            index.query_with_library(
                &SessionQuery::default(),
                &library,
                SessionLibraryFilter {
                    pinned_first: true,
                    ..SessionLibraryFilter::default()
                }
            ),
            [1, 0, 2]
        );
        assert_eq!(
            index.query_with_library(
                &SessionQuery {
                    text: "renderer",
                    ..SessionQuery::default()
                },
                &library,
                SessionLibraryFilter {
                    pinned_first: true,
                    ..SessionLibraryFilter::default()
                }
            ),
            [0, 1]
        );
        assert_eq!(
            index.query_with_library(
                &SessionQuery {
                    sort: SessionSort::RecentlyResumed,
                    ..SessionQuery::default()
                },
                &library,
                SessionLibraryFilter::default()
            ),
            [1, 0, 2]
        );
        assert_eq!(
            index.query_with_library(
                &SessionQuery::default(),
                &library,
                SessionLibraryFilter {
                    pinned_only: true,
                    recent_only: true,
                    pinned_first: false,
                    ..SessionLibraryFilter::default()
                }
            ),
            [1]
        );
    }

    #[test]
    fn alias_buffer_matches_whole_string_lowercasing_across_rows() {
        let mut buffer = String::new();
        for alias in [
            "LONG PROJECT NAME",
            "My 项目",
            "İSTANBUL",
            "ΟΣ",
            "ΟΣΑ",
            "ǅuro",
            "lowercase",
            "A",
        ] {
            assert_eq!(
                lowercase_alias(Some(alias), &mut buffer),
                alias.to_lowercase()
            );
            assert_eq!(lowercase_alias(None, &mut buffer), "");
        }
    }

    #[test]
    fn alias_search_preserves_contextual_case_and_literal_filter_bonus() {
        use crate::agent_sessions::SessionOrganization;
        let ids = [
            "aaaaaaaa-1111-4111-8111-111111111111",
            "bbbbbbbb-2222-4222-8222-222222222222",
            "cccccccc-3333-4333-8333-333333333333",
        ];
        let catalog = catalog(vec![
            session(ids[0], "first", "/repo", "", 1),
            session(ids[1], "second", "/repo", "", 2),
            session(ids[2], "third", "/repo", "", 3),
        ]);
        let mut library = SessionLibrarySnapshot::default();
        for (id, alias) in [(ids[0], "Status:IDLE"), (ids[1], "ΟΣ İSTANBUL")] {
            library = library
                .with_organization(
                    SessionProvider::Codex,
                    id,
                    SessionOrganization {
                        alias: Some(alias.into()),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        let index = SessionSearchIndex::new(&catalog);
        let search = |text| {
            index.query_with_library(
                &SessionQuery {
                    text,
                    ..Default::default()
                },
                &library,
                SessionLibraryFilter::default(),
            )
        };
        assert_eq!(search("title:ος i\u{307}stanbul"), [1]);
        assert_eq!(search("-title:ος"), [2, 0]);
        assert_eq!(search("status:idle"), [0, 2, 1]);
    }

    #[test]
    fn management_query_combines_alias_tags_provider_project_and_exclusions() {
        use crate::agent_sessions::SessionOrganization;
        let id = "11111111-1111-4111-8111-111111111111";
        let catalog = catalog(vec![
            session(id, "Original provider title", "/work/repo", "", 1),
            session("other", "Renderer", "/work/repo-other", "", 2),
        ]);
        let library = SessionLibrarySnapshot::default()
            .with_organization(
                SessionProvider::Codex,
                id,
                SessionOrganization {
                    alias: Some("Renderer project".into()),
                    tags: vec!["GUI".into(), "needs review".into()],
                    archived: false,
                },
            )
            .unwrap();
        let index = SessionSearchIndex::new(&catalog);
        for text in [
            "renderer gui",
            "provider:codex project:/work/repo tag:gui",
            "title:\"renderer project\" -tag:done",
            "tag:\"needs review\"",
            "name:renderer -provider:claude tag:gui",
        ] {
            assert_eq!(
                index.query_with_library(
                    &SessionQuery {
                        text,
                        ..Default::default()
                    },
                    &library,
                    SessionLibraryFilter::default()
                ),
                [0],
                "{text}"
            );
        }
        for text in [
            "tag:gu",
            "tag:gui -title:renderer",
            "provider:claude",
            "project:/work/repo/subdir",
        ] {
            assert!(
                index
                    .query_with_library(
                        &SessionQuery {
                            text,
                            ..Default::default()
                        },
                        &library,
                        SessionLibraryFilter::default()
                    )
                    .is_empty(),
                "{text}"
            );
        }
        // Both the original provider title and local alias remain searchable.
        assert_eq!(
            index.query_with_library(
                &SessionQuery {
                    text: "original provider",
                    ..Default::default()
                },
                &library,
                SessionLibraryFilter::default()
            ),
            [0]
        );
    }

    #[test]
    fn archive_is_reversible_local_metadata_and_not_provider_status_or_liveness() {
        use crate::agent_sessions::SessionOrganization;
        let id = "11111111-1111-4111-8111-111111111111";
        let other = "22222222-2222-4222-8222-222222222222";
        let mut provider_archived = session(other, "Provider archive", "/repo", "", 2);
        provider_archived.archived = true;
        provider_archived.status = SessionStatus::Archived;
        let catalog = catalog(vec![
            session(id, "Local archive", "/repo", "", 1),
            provider_archived,
        ]);
        let before = catalog.clone();
        let index = SessionSearchIndex::new(&catalog);
        let library = SessionLibrarySnapshot::default()
            .with_organization(
                SessionProvider::Codex,
                id,
                SessionOrganization {
                    archived: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            index.query_with_library(
                &SessionQuery::default(),
                &library,
                SessionLibraryFilter::default()
            ),
            [1]
        );
        assert_eq!(
            index.query_with_library(
                &SessionQuery::default(),
                &library,
                SessionLibraryFilter {
                    archive: SessionArchiveFilter::Archived,
                    ..Default::default()
                }
            ),
            [0]
        );
        assert_eq!(
            index.query_with_library(
                &SessionQuery {
                    text: "is:archived",
                    ..Default::default()
                },
                &library,
                SessionLibraryFilter::default()
            ),
            [0]
        );
        assert_eq!(
            index.query_with_library(
                &SessionQuery {
                    text: "status:archived",
                    ..Default::default()
                },
                &library,
                SessionLibraryFilter::default()
            ),
            [1]
        );
        assert!(index
            .query_with_library(
                &SessionQuery {
                    text: "is:live",
                    ..Default::default()
                },
                &library,
                SessionLibraryFilter {
                    archive: SessionArchiveFilter::All,
                    ..Default::default()
                }
            )
            .is_empty());
        let restored = library
            .with_organization(SessionProvider::Codex, id, SessionOrganization::default())
            .unwrap();
        assert_eq!(
            index.query_with_library(
                &SessionQuery::default(),
                &restored,
                SessionLibraryFilter::default()
            ),
            [1, 0]
        );
        assert_eq!(catalog, before);
    }

    #[test]
    fn structured_search_reports_errors_and_preserves_literal_urls_and_quoted_minuses() {
        let catalog = catalog(vec![session(
            "one",
            "-renderer https://example.com \"hello\"",
            "/work/repo",
            "",
            1,
        )]);
        let index = SessionSearchIndex::new(&catalog);
        for text in [
            "tag:",
            "\"unfinished",
            "is:unknown",
            "\u{202e}hidden",
            "\"\"",
        ] {
            assert!(SessionSearchIndex::query_error(text).is_some(), "{text}");
            assert!(index
                .query(&SessionQuery {
                    text,
                    ..Default::default()
                })
                .is_empty());
        }
        for text in ["\"-renderer\"", "https://example.com", "\"\\\"hello\\\"\""] {
            assert!(SessionSearchIndex::query_error(text).is_none(), "{text}");
            assert_eq!(
                index.query(&SessionQuery {
                    text,
                    ..Default::default()
                }),
                [0],
                "{text}"
            );
        }
    }

    #[test]
    fn project_summaries_match_descendant_scope_and_separate_waiting_from_live() {
        use crate::agent_sessions::{SessionLibraryEntry, SessionOrganization};
        let a = "11111111-1111-4111-8111-111111111111";
        let b = "22222222-2222-4222-8222-222222222222";
        let mut waiting = session(a, "Recorded waiting", "/work/repo", "", 1);
        waiting.status = SessionStatus::Waiting;
        let mut catalog = catalog(vec![
            waiting,
            session(b, "Archived child", "/work/repo/subdir", "", 5),
            session("sibling", "Sibling", "/work/repo-other", "", 8),
        ]);
        catalog.live_processes.push(LiveSessionProcess {
            provider: SessionProvider::Codex,
            id: "sibling".into(),
            pid: 1234,
        });
        let library = SessionLibrarySnapshot::from_entries(vec![SessionLibraryEntry {
            provider: SessionProvider::Codex,
            id: a.into(),
            pinned: true,
            last_resumed_ms: None,
        }])
        .unwrap()
        .with_organization(
            SessionProvider::Codex,
            b,
            SessionOrganization {
                archived: true,
                ..Default::default()
            },
        )
        .unwrap();
        let index = SessionSearchIndex::new(&catalog);
        let projects = index.projects(&library);
        let project = projects
            .iter()
            .find(|project| project.root == Path::new("/work/repo"))
            .unwrap();
        assert_eq!(
            (
                project.total,
                project.waiting,
                project.live,
                project.pinned,
                project.archived,
                project.updated_at_ms
            ),
            (1, 1, 0, 1, 1, 5)
        );
        assert_eq!(
            index
                .query_with_library(
                    &SessionQuery {
                        project: Some(&project.root),
                        ..Default::default()
                    },
                    &library,
                    SessionLibraryFilter::default()
                )
                .len(),
            project.total
        );
        assert_eq!(
            projects
                .iter()
                .find(|project| project.root == Path::new("/work/repo-other"))
                .unwrap()
                .live,
            1
        );
    }

    #[test]
    fn exact_session_identity_still_outranks_a_local_alias_and_tags() {
        use crate::agent_sessions::SessionOrganization;
        let a = "11111111-1111-4111-8111-111111111111";
        let b = "22222222-2222-4222-8222-222222222222";
        let index = SessionSearchIndex::new(&catalog(vec![
            session(a, "Exact UUID", "/repo", "", 1),
            session(b, "Newer alias", "/repo", "", 20),
        ]));
        let library = SessionLibrarySnapshot::default()
            .with_organization(
                SessionProvider::Codex,
                b,
                SessionOrganization {
                    alias: Some(a.into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            index.query_with_library(
                &SessionQuery {
                    text: a,
                    ..Default::default()
                },
                &library,
                SessionLibraryFilter::default()
            ),
            [0, 1]
        );
    }
}
