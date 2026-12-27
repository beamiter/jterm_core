//! Tokenize one visible logical line. A broken wrapper is consumed as a
//! whole so the scanner cannot offer a partial destination.
use super::{SourceSpan, MAX_VALUE};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};

pub(super) fn next<'a>(
    line: &str,
    mut rest: &'a str,
    limited: &mut bool,
) -> Option<(&'static str, &'a str, &'a str)> {
    while !rest.is_empty() {
        let before = rest;
        rest = rest.trim_start_matches(separator);
        let first = rest.chars().next()?;
        if let Some(after) = skip_log_word(rest) {
            rest = after;
            continue;
        }
        let prev = before[..before.len() - rest.len()].chars().next_back();
        let (value, kind, after) = next_token(rest, first, prev, before.len() == line.len())?;
        if let Some(tail) = interrupted_authority(value, after) {
            *limited |= rest.len() - tail.len() > MAX_VALUE;
            rest = tail;
            continue;
        }
        rest = after;
        if value.is_empty() || value.len() > MAX_VALUE {
            *limited |= value.len() > MAX_VALUE;
            continue;
        }
        if let Some(kind) = kind.or_else(|| classify(value)) {
            return Some((kind, value, rest));
        }
    }
    None
}

fn separator(ch: char) -> bool {
    matches!(
        ch,
        ' ' | '\t'
            | '<'
            | '>'
            | '|'
            | '，'
            | '。'
            | '；'
            | '、'
            | '：'
            | '（'
            | '）'
            | '【'
            | '】'
            | '“'
            | '”'
            | '「'
            | '」'
            | '《'
            | '》'
            | '『'
            | '』'
    )
}

fn quote(ch: char) -> bool {
    matches!(ch, '"' | '\'' | '\x60')
}

fn cjk_quote(first: char) -> Option<char> {
    match first {
        '“' | '「' | '『' => crate::artifact_uri::closing_bracket(first),
        _ => None,
    }
}

pub const URL_SCHEMES: [&str; 10] = [
    "https", "http", "ws", "wss", "ssh", "git", "git+ssh", "ftp", "sftp", "file",
];

fn network_scheme(scheme: &str) -> bool {
    !scheme.eq_ignore_ascii_case("file")
        && URL_SCHEMES
            .iter()
            .any(|name| scheme.eq_ignore_ascii_case(name))
}

// A protocol-relative URL can otherwise leave a username and a
// password-shaped path as two separately copyable file candidates.
fn authority_prefix(value: &str) -> bool {
    let authority = if let Some(authority) = value.strip_prefix("//") {
        authority
    } else if let Some((scheme, authority)) = value.split_once("://") {
        if !network_scheme(scheme) {
            return false;
        }
        authority
    } else {
        return false;
    };
    !authority.contains(['/', '?', '#'])
}

// Prose or shell punctuation can split userinfo, e.g. https://name:'pw'@host.
// Never offer the username as a host, the password as a separate address, or
// a newly joined URL containing both. Inspect the suffix before applying the
// per-value limit, even if the @ is beyond it. A slash ends the lookahead so
// adjacent URLs cannot repeatedly scan the same line.
fn interrupted_authority<'a>(value: &str, after: &'a str) -> Option<&'a str> {
    let first = after.chars().next()?;
    if matches!(first, ' ' | '\t') {
        return None;
    }
    if !authority_prefix(value) {
        return None;
    }
    // A separately quoted field can itself contain spaces or slashes.
    let close = if quote(first) {
        Some(first)
    } else {
        cjk_quote(first)
    };
    let after = close
        .and_then(|end| after[first.len_utf8()..].split_once(end))
        .filter(|(_, tail)| tail.starts_with('@'))
        .map_or(after, |(_, tail)| tail);
    let continuation = after
        .split([' ', '\t', '/', '?', '#', '|', '<', '>'])
        .next()?;
    let suffix = &after[continuation.rfind('@')?..];
    Some(&suffix[suffix.find(separator).unwrap_or(suffix.len())..])
}

// A token that failed artifact validation must still consume its whole
// wrapper. The classifier below rejects the full invalid URI, without
// offering an apparent path from the middle of the destination.
fn next_token(
    text: &str,
    first: char,
    prev: Option<char>,
    line_start: bool,
) -> Option<(&str, Option<&'static str>, &str)> {
    use crate::artifact_uri::{take, visible_uri, wrapped_body};
    let diagnostic = line_start && prev.is_none_or(char::is_whitespace);
    if diagnostic {
        if let Some((path, after)) = windows_diagnostic(text) {
            return Some((path, Some("Path"), after));
        }
    }
    if let Some((uri, after)) = take(text, prev) {
        return Some((uri, Some("Path"), after));
    }
    if let Some((left, right, body)) = wrapped_body(text, prev) {
        let (target, after) = wrapped_target(body, left, right, true)?;
        let target = crate::artifact_uri::markdown_destination(target);
        if let Some(inner) = target.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
            let kind = (visible_uri(&body[1..], Some('<'), false) == Some(inner)).then_some("Path");
            return Some((inner, kind, after));
        }
        return Some((target, None, after));
    }
    if quote(first) {
        // An unterminated quote must not turn a prefix into a match.
        let (token, after) = text[first.len_utf8()..].split_once(first)?;
        let kind = diagnostic_kind(token, followed_by_colon(after));
        return Some((token, kind, after));
    }
    // The generic separator pass consumed an opening CJK quote. Treat
    // only path-led text as a single filename, leaving quoted prose and
    // Markdown to the normal tokenizer. Never fall back to a clipped name.
    if let Some(left @ ('“' | '「' | '『')) = prev {
        let right = crate::artifact_uri::closing_bracket(left)?;
        let head = text.split(separator).next()?;
        let windows = windows_path(head);
        if windows || path_tail(head).is_some() {
            // A Windows directory can end with a backslash before the quote.
            let (token, after) = wrapped_target(text, left, right, !windows)?;
            return Some((token, None, after));
        }
    }
    let (token, after) = text.split_at(word_end(text));
    if diagnostic {
        if let Some(location) = grep_location(token) {
            return Some((location, Some("Path"), &text[location.len() + 1..]));
        }
    }
    let value = unquote(token);
    let kind = diagnostic_kind(value, token.ends_with("):") || followed_by_colon(after));
    Some((value, kind, after))
}

fn followed_by_colon(after: &str) -> bool {
    after.trim_start().starts_with([':', '：'])
}

// A bare dotted call like console.log(1) is ambiguous. Require a diagnostic
// colon for sibling files. Leave absolute paths and URIs to classify.
fn diagnostic_kind(value: &str, colon: bool) -> Option<&'static str> {
    (value.ends_with(')')
        && !value.starts_with(r"\\")
        && !value.contains(['/', ':', '='])
        && (colon || value.contains('\\'))
        && diagnostic_location(value.rsplit('\\').next()?).is_some())
    .then_some("Path")
}

// Compilers often leave Windows paths with spaces unquoted. Only look
// ahead once, at the beginning of a line, up to the diagnostic colon.
fn windows_diagnostic(text: &str) -> Option<(&str, &str)> {
    // Parallel MSBuild jobs prefix each diagnostic with e.g. "12>".
    let text = text
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .strip_prefix('>')
        .map_or(text, str::trim_start);
    if !windows_path(text) {
        return None;
    }
    let rest = text.get(2..)?;
    let (path, after) = text.split_at(2 + rest.find([':', '：'])?);
    let path = path.trim_end();
    // Prefer separate entries when the first word is already a file
    // or a complete location followed by a second diagnostic.
    if let Some((first, _)) = path.split_once(' ') {
        let leaf = first.rsplit(['/', '\\']).next()?;
        if leaf
            .rsplit_once('.')
            .is_some_and(|(stem, ext)| !stem.is_empty() && !ext.is_empty())
        {
            return None;
        }
    }
    if path.contains(['\t', '|', '"', '<', '>', '*', '?'])
        || [" /", " \\", " ./", " .\\", " ../", " ..\\", "\\ ", "/ "]
            .iter()
            .any(|s| path.contains(s))
    {
        return None;
    }
    diagnostic_location(path.rsplit(['/', '\\']).next()?)?;
    Some((path, after.strip_prefix([':', '：'])?))
}

// Consume one complete destination, leaving any adjacent link for the
// next iteration. Balanced parentheses and escaped delimiters are data.
fn wrapped_target(
    body: &str,
    left: char,
    right: char,
    backslash_escapes: bool,
) -> Option<(&str, &str)> {
    let mut depth = 0;
    let mut escaped = false;
    for (i, c) in body.char_indices() {
        if !escaped {
            if c == right {
                if depth == 0 {
                    return Some((&body[..i], &body[i + c.len_utf8()..]));
                }
                depth -= 1;
            } else if c == left {
                depth += 1;
            }
        }
        escaped = backslash_escapes && c == '\\' && !escaped;
    }
    None
}

/// Shell quoting is recognized at token boundaries. An apostrophe in
/// "can't open" or in a filename must not swallow the rest of the line.
fn word_end(text: &str) -> usize {
    let mut previous = '\0';
    let mut escaped = false;
    let mut path = false;
    let mut checked_authority = false;
    let mut nested = Vec::new();
    for (offset, ch) in text.char_indices() {
        // Only scan a potential label at an unescaped opening bracket.
        // This keeps runs of escaped brackets linear in the input size.
        if offset > 0
            && !escaped
            && matches!(ch, '[' | '(')
            && (text[offset + 1..].starts_with(crate::artifact_uri::PREFIX)
                || (!path
                    && ch == '['
                    && crate::artifact_uri::markdown_body(&text[offset..]).is_some()))
        {
            return offset;
        }
        let in_word = ch == '\'' && !matches!(previous, '=' | ':' | '(' | '[' | '{' | ',');
        // After a directory separator, CJK brackets can be part of the
        // filename. Keep paired delimiters but stop at the outer prose wrapper.
        if path && !ch.is_ascii() && separator(ch) {
            // Inspect the prefix at most once per token. Inside a path,
            // these quotes are literal paired filename characters.
            if !checked_authority && cjk_quote(ch).is_some() {
                checked_authority = true;
                if authority_prefix(unquote(&text[..offset])) {
                    return offset;
                }
            }
            if nested.last() == Some(&ch) {
                nested.pop();
            } else if let Some(close) = crate::artifact_uri::closing_bracket(ch) {
                if text[offset + ch.len_utf8()..].starts_with(crate::artifact_uri::PREFIX) {
                    return offset;
                }
                nested.push(close);
            } else {
                return offset;
            }
        } else if (separator(ch) && !(escaped && ch == ' ' && !windows_path(text)))
            || (quote(ch) && !in_word)
        {
            return offset;
        }
        path |= matches!(ch, '/' | '\\');
        escaped = ch == '\\' && !escaped;
        previous = ch;
    }
    text.len()
}

/// Strip prose and shell punctuation only at the boundary. An internal
/// query, anchor, balanced URL parentheses or IPv6 brackets are data.
fn unquote(token: &str) -> &str {
    let mut value = token.trim_start_matches(['(', '{']);
    if let Some((key, rhs)) = value.split_once('=') {
        if key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            value = rhs;
        }
    }
    value = value.trim_end_matches([',', ';', '}', '!']);
    if !value.ends_with("/..") && !value.ends_with("/.") {
        value = value.trim_end_matches('.');
    }
    if !value.ends_with("::") {
        value = value.strip_suffix(':').unwrap_or(value);
    }
    if value.ends_with(')') {
        let opens = value.matches('(').count();
        let closes = value.matches(')').count();
        let trim = closes
            .saturating_sub(opens)
            .min(value.len() - value.trim_end_matches(')').len());
        value = &value[..value.len() - trim];
    }
    if let Some(inner) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
        if inner.parse::<Ipv6Addr>().is_err() {
            return inner;
        }
    }
    value
}

/// A positive one-based location, written with decimal digits only.
pub fn position(value: &str) -> Option<u32> {
    value
        .parse()
        .ok()
        .filter(|&n| n > 0 && !value.starts_with('+'))
}

/// A displayed decimal port in 0..=65535. Leading signs are invalid.
pub fn explicit_port(text: &str) -> Option<u16> {
    // u16::from_str also accepts a leading '+', unlike a socket address.
    text.parse().ok().filter(|_| !text.starts_with('+'))
}

fn bracketed_ipv6(value: &str) -> Option<Ipv6Addr> {
    value.strip_prefix('[')?.strip_suffix(']')?.parse().ok()
}

const KEYCAP_SUFFIX: &str = "\u{fe0f}\u{20e3}";

// A keycap's base character belongs to the filename. It cannot also be
// the start of a fragment or a wildcard in a filename filter.
pub(super) fn plain_symbols(text: &str, symbol: char) -> impl Iterator<Item = usize> + '_ {
    text.match_indices(symbol).filter_map(move |(i, _)| {
        let rest = &text[i + symbol.len_utf8()..];
        (!rest.starts_with(KEYCAP_SUFFIX) && !rest.starts_with('\u{20e3}')).then_some(i)
    })
}

pub(super) fn has_fragment_marker(text: &str) -> bool {
    plain_symbols(text, '#').next().is_some()
}

// A selector in a filename is meaningful only when it changes a visible
// pictograph from one column to two, as in ✈️. Keep isolated, repeated and
// redundant selectors out of copied paths. Never strip bytes to make a match.
pub fn unsafe_path_text(text: &str) -> bool {
    path_text(text) != PathText::Valid
}

/// State of an editable path filter. An editor may retain one unfinished
/// keycap across input events, but only a valid query may expose results.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PathText {
    Valid,
    IncompleteKeycap,
    Unsafe,
}

/// Check the entire query, including exclusions and any text after an
/// unfinished selector. This never repairs or normalizes a copied value.
pub fn path_text(text: &str) -> PathText {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    if text.is_ascii() {
        return if crate::review_input::validate_characters(text).is_ok() {
            PathText::Valid
        } else {
            PathText::Unsafe
        };
    }
    let mut previous = None;
    let mut state = PathText::Valid;
    for (at, ch) in text.char_indices() {
        if ch == '\u{fe0f}' {
            let Some((start, head)) = previous else {
                return PathText::Unsafe;
            };
            let keycap = matches!(head, '#' | '*' | '0'..='9');
            let end = if text[at..].starts_with(KEYCAP_SUFFIX) {
                if !keycap {
                    return PathText::Unsafe;
                }
                at + KEYCAP_SUFFIX.len()
            } else if keycap {
                if state == PathText::IncompleteKeycap {
                    return PathText::Unsafe;
                }
                state = PathText::IncompleteKeycap;
                previous = None;
                continue;
            } else {
                at + ch.len_utf8()
            };
            let cluster = &text[start..end];
            if UnicodeWidthChar::width(head) != Some(1)
                || cluster.width() != 2
                || !jterm_engine::native_graphemes::prefers_emoji_font(head, Some(cluster), true)
            {
                return PathText::Unsafe;
            }
        } else if crate::artifact_uri::unsafe_character(ch) {
            return PathText::Unsafe;
        }
        previous = Some((at, ch));
    }
    state
}

pub(super) fn diagnostic_file(name: &str) -> bool {
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty()
        && !name.contains([':', '?', '='])
        && !has_fragment_marker(name)
        && extension.bytes().any(|b| b.is_ascii_alphabetic())
        && extension
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'-'))
}

// rg -n and git grep can attach the match directly to the coordinates.
// Only separate an unquoted, line-leading path with a directory component:
// a dotted hostname and a port are otherwise indistinguishable from a file.
pub fn grep_location(token: &str) -> Option<&str> {
    let local = if token.as_bytes().get(1) == Some(&b':') && windows_path(token) {
        &token[2..]
    } else {
        token
    };
    let (path, fields) = local.split_once(':')?;
    let (line, body) = fields.split_once(':')?;
    position(line)?;
    let body = match body.split_once(':') {
        Some((column, rest)) if column.bytes().all(|b| b.is_ascii_digit()) => {
            // A bare IPv6 address may start with a plausible column. Never
            // split it into two different, independently copyable values.
            if body.parse::<std::net::Ipv6Addr>().is_ok() {
                return None;
            }
            position(column)?;
            rest
        }
        _ => body,
    };
    let first = *body.as_bytes().first()?;
    // Only accept a digit-led match when the entire payload can stand on
    // its own. Extra coordinates and invalid ports stay ambiguous.
    if (first.is_ascii_digit()
        && body.parse::<std::net::Ipv4Addr>().is_err()
        && body.parse::<std::net::SocketAddrV4>().is_err()
        && !(body.len() == 36 && uuid::Uuid::try_parse(body).is_ok()))
        || matches!(first, b':' | b'+' | b'-')
        || path.starts_with(['(', '[', '{'])
        || (path.starts_with(r"\\") && !windows_path(path))
        || path.contains(['=', '?'])
        || has_fragment_marker(path)
        || !diagnostic_file(path.rsplit_once(['/', '\\'])?.1)
        // Do not turn either side of an inadmissible token into a match.
        || unsafe_path_text(token)
    {
        return None;
    }
    Some(&token[..token.len() - body.len() - 1])
}

// MSVC, Roslyn and tsc print file.ext(line[,column]). Reject malformed
// positions as a whole so filename filters never strip a partial suffix.
pub(super) fn diagnostic_location(leaf: &str) -> Option<(&str, u32, Option<u32>)> {
    let (name, location) = leaf.strip_suffix(')')?.rsplit_once('(')?;
    if !diagnostic_file(name) {
        return None;
    }
    let (line, column) = match location.split_once(',') {
        Some((line, column)) => (line, Some(position(column)?)),
        None => (location, None),
    };
    Some((name, position(line)?, column))
}

/// Recognize a drive or UNC prefix without consulting the filesystem.
pub fn windows_path(value: &str) -> bool {
    if let Some(unc) = value.strip_prefix(r"\\") {
        return unc.split_once('\\').is_some_and(|(host, share)| {
            !host.is_empty()
                && !host.contains(['/', ':', ' ', '\t'])
                && !matches!(host, "?" | ".")
                && !share.is_empty()
                && !share.starts_with('\\')
        });
    }
    matches!(
        value.as_bytes(),
        [b'a'..=b'z' | b'A'..=b'Z', b':', b'\\' | b'/', ..]
    ) && value.as_bytes().get(1..4) != Some(b"://")
}

// Dates and fractions in prose are not path prefixes. A quoted directory
// prefix may end at the slash when the filename starts with a space.
fn path_tail(value: &str) -> Option<&str> {
    let (dir, tail) = value.split_once('/')?;
    (!dir.contains(['=', ':']) && !value.bytes().all(|b| b.is_ascii_digit() || b == b'/'))
        .then_some(tail)
}

// These whitespace-delimited log words lack the punctuation needed
// for paths, URLs or addresses. A hash or UUID can still be surrounded
// by parentheses or prose punctuation. Check its normal spelling before
// skipping it, and leave all oversized words to the regular limit check.
fn skip_log_word(text: &str) -> Option<&str> {
    let mut end = 0;
    let mut decorated = false;
    for byte in text.bytes().take(MAX_VALUE + 1) {
        match byte {
            b' ' | b'\t' => break,
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' => {}
            b'+' | b'#' | b'!' | b';' | b',' | b'(' | b')' | b'{' | b'}' => decorated = true,
            _ => return None,
        }
        end += 1;
    }
    if end == 0 || end > MAX_VALUE {
        return None;
    }
    let word = &text[..end];
    if end >= 7 && identifier(if decorated { unquote(word) } else { word }).is_some() {
        return None;
    }
    Some(&text[end..])
}

fn identifier(value: &str) -> Option<&'static str> {
    if matches!(value.len(), 7..=40 | 64)
        && value.bytes().all(|b| b.is_ascii_hexdigit())
        && (value.len() >= 40 || value.bytes().any(|b| b.is_ascii_alphabetic()))
    {
        return Some("Hash");
    }
    if value.len() == 36 && uuid::Uuid::try_parse(value).is_ok() {
        return Some("UUID");
    }
    None
}

fn classify(value: &str) -> Option<&'static str> {
    // Device namespaces are not UNC file shares.
    if value.starts_with(r"\\.\") || value.starts_with(r"\\?\") {
        return None;
    }
    // Only the bounded URI parser above can admit an artifact. A broken
    // wrapper or invalid escape must never fall back to a shorter token.
    if value.starts_with(crate::artifact_uri::PREFIX) {
        return None;
    }
    if let Some((scheme, rest)) = value.split_once("://") {
        return (!rest.is_empty()
            && !value.contains(' ')
            && (!rest.starts_with('/') || scheme.eq_ignore_ascii_case("file"))
            && URL_SCHEMES.iter().any(|s| scheme.eq_ignore_ascii_case(s)))
        .then_some("URL");
    }
    if let Some(kind) = identifier(value) {
        return Some(kind);
    }
    if (value.contains('.') || value.contains(':'))
        && (value.parse::<IpAddr>().is_ok()
            || value.parse::<SocketAddr>().is_ok()
            || bracketed_ipv6(value).is_some()
            || value.split_once(':').is_some_and(|(host, port)| {
                host.eq_ignore_ascii_case("localhost") && explicit_port(port).is_some()
            }))
    {
        return Some("Address");
    }
    // Markdown source links often omit the directory for sibling files.
    // Keep the complete line anchor, without treating a bare #L42 as a path.
    if let Some((name, range)) = value.split_once('#') {
        if std::path::Path::new(name)
            .extension()
            .is_some_and(|ext| !ext.is_empty())
            && !name.contains([':', '=', '?'])
            && name.parse::<IpAddr>().is_err()
            && SourceSpan::anchor(range).is_some()
        {
            return Some("Path");
        }
    }
    let base = value
        .rsplit_once(':')
        .filter(|(_, suffix)| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()));
    if base.is_some_and(|(path, _)| {
        path.parse::<IpAddr>().is_ok()
            || bracketed_ipv6(path).is_some()
            || path
                .split_once(':')
                .is_some_and(|(host, _)| host.parse::<std::net::Ipv4Addr>().is_ok())
    }) {
        // Neither an invalid port nor a second port on an IP is a file location.
        return None;
    }
    if base.is_some_and(|(path, _)| path.contains('.') && !path.starts_with(':'))
        || path_tail(value).is_some_and(|name| !name.is_empty())
        || windows_path(value)
        // Keep relative Windows ranges even without a drive or slash.
        || value.rsplit_once('\\').is_some_and(|(dir, leaf)| {
            !dir.is_empty()
                && !dir.contains('=')
                && !value.starts_with(r"\\")
                && super::location::local_line_range(value, leaf).is_some()
        })
    {
        return Some("Path");
    }
    None
}
