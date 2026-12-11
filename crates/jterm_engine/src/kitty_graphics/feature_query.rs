//! Hosted feature queries are metadata-only and never enter upload assembly.
use super::{parse_u32, Caps, Format};
use std::fmt::Write;

/// None means ordinary graphics; Some(None) is a recognized silent query.
pub(super) fn reply(payload: &[u8], caps: &Caps) -> Option<Option<String>> {
    let rest = payload.strip_prefix(b"G")?;
    let control = rest.split(|&byte| byte == b';').next()?;
    let control = std::str::from_utf8(control).ok()?;
    let value = |key: &str| {
        control
            .split(',')
            .filter_map(|pair| pair.split_once('='))
            .filter_map(|(name, value)| (name == key).then_some(value))
            .next_back()
    };
    if value("a") != Some("q") || value("e").is_none() {
        return None;
    }
    Some((|| {
        if control.len() > caps.max_control_bytes
            || control
                .split(',')
                .any(|pair| !pair.is_empty() && !pair.contains('='))
        {
            return None;
        }
        let id = parse_u32(value("i")?).ok().filter(|&id| id != 0)?;
        let quiet = value("q").map(parse_u32).transpose().ok()?.unwrap_or(0);
        if quiet >= 2 {
            return None;
        }
        let number = value("I")
            .map(parse_u32)
            .transpose()
            .ok()?
            .filter(|&v| v != 0);
        if let Some(number) = number {
            return Some(format!("\x1b_Gi={id},I={number};EINVAL:Must not specify both image id and image number\x1b\\"));
        }
        if quiet == 1 {
            return None;
        }
        let action = value("e")?;
        let data = matches!(action, "t" | "T" | "q");
        let placement = matches!(action, "T" | "p");
        let deletion =
            action == "d" && matches!(value("d"), None | Some("a" | "A" | "i" | "I" | "n" | "N"));
        let mut out = format!("\x1b_Gi={id}");
        if data || placement || deletion {
            write!(&mut out, ",e={action}").ok()?;
            let format = value("f")
                .map(Format::from_control)
                .transpose()
                .ok()
                .flatten()
                .or_else(|| value("f").is_none().then_some(Format::Rgba8));
            if data {
                if format.is_some_and(Format::is_raw) && value("o") == Some("z") {
                    out.push_str(",o=z");
                }
                match format {
                    Some(Format::Rgb8) => out.push_str(",f=24"),
                    Some(Format::Png) => out.push_str(",f=100"),
                    _ => {}
                }
                if format.is_some_and(Format::is_raw) {
                    let size = |key| {
                        value(key)
                            .and_then(|v| parse_u32(v).ok())
                            .filter(|&v| v != 0 && v <= caps.max_dimension)
                    };
                    let (width, height) = (size("s"), size("v"));
                    let fits = match width.zip(height) {
                        Some((w, h)) => u64::from(w)
                            .checked_mul(u64::from(h))
                            .and_then(|bytes| bytes.checked_mul(4))
                            .is_some_and(|bytes| bytes <= caps.max_decoded_bytes as u64),
                        None => true,
                    };
                    if fits {
                        for (key, size) in [("s", width), ("v", height)] {
                            if let Some(size) = size {
                                write!(&mut out, ",{key}={size}").ok()?;
                            }
                        }
                    }
                }
            }
            if placement {
                if action == "T" && format.is_some_and(Format::is_raw) {
                    report_raw_crop(&mut out, caps, value).ok()?;
                }
                for key in ["c", "r"] {
                    if let Some(size) = value(key)
                        .and_then(|v| parse_u32(v).ok())
                        .filter(|&v| v != 0 && v <= u32::from(u16::MAX))
                    {
                        write!(&mut out, ",{key}={size}").ok()?;
                    }
                }
                if value("C") == Some("1") {
                    out.push_str(",C=1");
                }
            }
            if deletion && !matches!(value("d"), None | Some("a")) {
                write!(&mut out, ",d={}", value("d")?).ok()?;
            }
        }
        out.push_str(";OK\x1b\\");
        Some(out)
    })())
}

// Only raw transfers with paired dimensions can establish a nonempty source.
#[cold]
#[inline(never)]
fn report_raw_crop<'a>(
    out: &mut String,
    caps: &Caps,
    value: impl Fn(&str) -> Option<&'a str>,
) -> std::fmt::Result {
    let dimensions = value("s")
        .and_then(|v| parse_u32(v).ok())
        .zip(value("v").and_then(|v| parse_u32(v).ok()));
    let crop = ["x", "y", "w", "h"].map(|key| {
        value(key)
            .map(parse_u32)
            .transpose()
            .map(|v| v.unwrap_or(0))
    });
    if let (Some((width, height)), [Ok(x), Ok(y), Ok(w), Ok(h)]) = (dimensions, crop) {
        if width != 0
            && height != 0
            && width <= caps.max_dimension
            && height <= caps.max_dimension
            && u64::from(width) * u64::from(height) <= (caps.max_decoded_bytes / 4) as u64
            && x < width
            && y < height
        {
            for (key, size) in [("x", x), ("y", y), ("w", w), ("h", h)] {
                if size != 0 {
                    write!(out, ",{key}={size}")?;
                }
            }
        }
    }
    Ok(())
}
