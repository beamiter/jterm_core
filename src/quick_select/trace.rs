//! Recognize explicit frame grammars only at the start of a logical line.
//! This is copy-only. Never resolve a path or promote one to an openable link.
use super::{position, tokens::diagnostic_file, windows_path};

pub(super) struct Frame<'a> {
    pub path: &'a str,
    pub coordinates: &'a str,
    pub rest: &'a str,
}

fn local_file(path: &str) -> bool {
    let local = if windows_path(path) && path.as_bytes().get(1) == Some(&b':') {
        &path[2..]
    } else {
        path
    };
    !path.starts_with("//")
        && (!path.starts_with(r"\\") || windows_path(path))
        && !local.contains([':', '"', '<', '>', '|', '\t', '?', '='])
        && path.trim() == path
        && diagnostic_file(local.rsplit(['/', '\\']).next().unwrap_or_default())
}

fn split_location(text: &str) -> Option<Frame<'_>> {
    let (path, number) = text.rsplit_once(':')?;
    position(number)?;
    let (path, coordinates) = match path.rsplit_once(':') {
        Some((base, line)) if position(line).is_some() => (base, &text[base.len() + 1..]),
        _ => (path, number),
    };
    local_file(path).then_some(Frame {
        path,
        coordinates,
        rest: "",
    })
}

fn python(text: &str) -> Option<Frame<'_>> {
    let (path, after) = text.split_once('"')?;
    let after = after.strip_prefix(", line ")?;
    let (line, rest) = after.split_once(", in ").unwrap_or((after, ""));
    position(line)?;
    local_file(path).then_some(Frame {
        path,
        coordinates: line,
        rest,
    })
}

fn stack(text: &str) -> Option<Frame<'_>> {
    // .NET includes a method name before the source file.
    if let Some((method, source)) = text.split_once(" in ") {
        if let Some((path, line)) = source.rsplit_once(":line ") {
            position(line)?;
            if method.ends_with(')') && local_file(path) {
                return Some(Frame {
                    path,
                    coordinates: line,
                    rest: "",
                });
            }
        }
    }
    // V8 delimits the source with " (". JVM frames have no space before
    // the opening parenthesis. Keep any parentheses inside the path.
    if let Some(body) = text.strip_suffix(')') {
        let (_, target) = body.split_once(" (").or_else(|| body.split_once('('))?;
        return split_location(target);
    }
    // A plain frame may have "async " but no function name. Require a
    // rooted path so a sentence cannot be mistaken for part of its name.
    let target = text.strip_prefix("async ").unwrap_or(text);
    if ["/", "./", "../"]
        .iter()
        .any(|prefix| target.starts_with(prefix))
        || windows_path(target)
    {
        return split_location(target);
    }
    None
}

fn quoted(text: &str) -> Option<Frame<'_>> {
    let (path, after) = text.split_once('"')?;
    let after = after.strip_prefix(':')?;
    let end = after.find([' ', '\t']).unwrap_or(after.len());
    let (suffix, rest) = after.split_at(end);
    let coordinates = suffix.strip_suffix(':').unwrap_or(suffix);
    let line = match coordinates.split_once(':') {
        Some((line, col)) => {
            position(col)?;
            line
        }
        None => coordinates,
    };
    position(line)?;
    local_file(path).then_some(Frame {
        path,
        coordinates,
        rest,
    })
}

pub(super) fn frame(line: &str) -> Option<Frame<'_>> {
    let start = line.trim_start_matches([' ', '\t']);
    if let Some(text) = start.strip_prefix("File \"") {
        python(text.trim_end_matches(' '))
    } else if let Some(text) = start.strip_prefix("at ") {
        stack(text.trim_end_matches(' '))
    } else if let Some(text) = start
        .strip_prefix("--> ")
        .or_else(|| start.strip_prefix("::: "))
    {
        split_location(text.trim_end_matches(' '))
    } else if let Some(text) = start.strip_prefix('"') {
        quoted(text)
    } else if line.starts_with('\t') {
        let (target, hex) = start.trim_end_matches(' ').rsplit_once(" +0x")?;
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) || !target.contains(".go:")
        {
            return None;
        }
        split_location(target)
    } else {
        None
    }
}
