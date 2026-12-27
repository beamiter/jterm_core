//! String projections for explicit copy actions on a frozen set of candidates.
//! Keep the displayed spelling. In particular this module never resolves a
//! path relative to the shell, decodes a link or reads the filesystem.
use super::{windows_path, FileReference};
use std::collections::HashSet;

/// Drop only a complete, validated location from a Path candidate. Filename
/// filters tolerate additional suffixes (including zero) that must survive a
/// copy. Parse the original spelling, since case folding can change byte offsets.
pub fn copy_path<'a>(kind: &str, value: &'a str) -> Option<&'a str> {
    if kind != "Path" || value.is_empty() {
        return None;
    }
    let file = FileReference::parse(kind, value);
    Some(if file.span.is_some() {
        &value[..file.name.end]
    } else {
        value
    })
}

/// The last component of an extracted path and its explicit parent, if any.
/// Components borrow the original display text, including its separators.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PathComponents<'a> {
    pub parent: Option<&'a str>,
    pub name: &'a str,
}

/// Split a path after any location suffix has been removed. Handle mixed
/// Windows and Unix output on every platform, including shell-escaped spaces.
pub fn path_components(path: &str) -> Option<PathComponents<'_>> {
    let path = if path.starts_with(crate::artifact_uri::PREFIX) {
        // An artifact fragment can itself contain slashes and filenames.
        path.split_once('#').map_or(path, |(name, _)| name)
    } else {
        path
    };
    let windows = windows_path(path);
    let split = path.rmatch_indices(['/', '\\']).find_map(|(i, sep)| {
        let leaf = &path[i + 1..];
        // A backslash escaping a space in a Unix name is display data.
        (sep == "/" || windows || !leaf.starts_with(' ')).then_some((&path[..i], leaf))
    });
    let name = split.map_or(path, |(_, leaf)| leaf);
    if matches!(name, "" | "." | "..") {
        return None;
    }
    if let Some(unc) = path.strip_prefix(r"\\").or_else(|| path.strip_prefix("//")) {
        // A server/share pair is a root, not an exportable filename.
        let (server, rest) = unc.split_once(['/', '\\'])?;
        let (share, _) = rest.split_once(['/', '\\'])?;
        if matches!(server, "" | "." | "..") || matches!(share, "" | "." | "..") {
            return None;
        }
    }
    let parent = split.map(|(parent, _)| {
        // Preserve the separator on / and C:\. A bare C: is drive-relative.
        if parent.is_empty() || (windows && parent.len() == 2) {
            &path[..parent.len() + 1]
        } else {
            parent
        }
    });
    Some(PathComponents { parent, name })
}

/// Deduplicate *after* filtering and projection, in first-seen order. An
/// empty selection must leave the clipboard untouched.
pub fn unique_lines<'a>(values: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let mut seen = HashSet::new();
    let mut text = String::new();
    for value in values {
        if value.is_empty() || !seen.insert(value) {
            continue;
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(value);
    }
    (!text.is_empty()).then_some(text)
}
