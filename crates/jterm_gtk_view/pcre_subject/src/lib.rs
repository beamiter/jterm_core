//! PCRE2 matching on immutable Rust text, with the ordinary interpreter.
#![deny(unsafe_op_in_unsafe_fn)]

use pcre2_sys::{
    pcre2_code_8, pcre2_code_free_8, pcre2_compile_8, pcre2_get_error_message_8,
    pcre2_get_ovector_pointer_8, pcre2_match_8, pcre2_match_data_8,
    pcre2_match_data_create_from_pattern_8, pcre2_match_data_free_8, pcre2_pattern_info_8,
    PCRE2_CASELESS, PCRE2_ERROR_NOMATCH, PCRE2_INFO_HASBACKSLASHC, PCRE2_MULTILINE,
    PCRE2_NO_UTF_CHECK, PCRE2_UTF,
};
use std::{
    fmt,
    ops::Range,
    ptr::{self, NonNull},
};

fn text_pointer(text: &str) -> *const u8 {
    static EMPTY: [u8; 1] = [0];
    if text.is_empty() {
        EMPTY.as_ptr()
    } else {
        text.as_ptr()
    }
}

pub struct UtfRegex(NonNull<pcre2_code_8>);

impl UtfRegex {
    /// Compile with the GTK Find options. The caller uses the byte matcher
    /// for compile diagnostics and expressions containing the byte escape.
    pub fn compile(pattern: &str, case_sensitive: bool) -> Option<Self> {
        let flags = PCRE2_UTF | PCRE2_MULTILINE | if case_sensitive { 0 } else { PCRE2_CASELESS };
        let mut error = 0;
        let mut offset = 0;
        // SAFETY: pattern is valid UTF-8, its explicit length is in bounds,
        // and PCRE2 writes only to the two supplied output variables.
        let code = unsafe {
            pcre2_compile_8(
                text_pointer(pattern),
                pattern.len(),
                flags,
                &mut error,
                &mut offset,
                ptr::null_mut(),
            )
        };
        let code = Self(NonNull::new(code)?);
        let mut byte_escape: u32 = 0;
        // SAFETY: the live compiled code owns its metadata. HASBACKSLASHC
        // writes one uint32_t to the output.
        let result = unsafe {
            pcre2_pattern_info_8(
                code.0.as_ptr(),
                PCRE2_INFO_HASBACKSLASHC,
                (&mut byte_escape as *mut u32).cast(),
            )
        };
        (result == 0 && byte_escape == 0).then_some(code)
    }

    pub fn find_iter<'r, 's>(&'r self, text: &'s str) -> Option<Matches<'r, 's>> {
        // SAFETY: the compiled pattern is live; null requests PCRE2's default allocator.
        let data =
            unsafe { pcre2_match_data_create_from_pattern_8(self.0.as_ptr(), ptr::null_mut()) };
        Some(Matches {
            code: self,
            text,
            data: NonNull::new(data)?,
            start: 0,
            last_end: None,
        })
    }
}

impl Drop for UtfRegex {
    fn drop(&mut self) {
        // SAFETY: compilation transferred ownership of this live pointer.
        unsafe { pcre2_code_free_8(self.0.as_ptr()) };
    }
}

pub struct Matches<'r, 's> {
    code: &'r UtfRegex,
    text: &'s str,
    data: NonNull<pcre2_match_data_8>,
    start: usize,
    last_end: Option<usize>,
}

impl Iterator for Matches<'_, '_> {
    type Item = Result<Range<usize>, MatchError>;

    fn next(&mut self) -> Option<Self::Item> {
        while self.start <= self.text.len() {
            // An empty match advances by one byte in pcre2::bytes::Matches.
            // Use PCRE2's checked path at a non-boundary byte to retain its error.
            let options = if self.text.is_char_boundary(self.start) {
                PCRE2_NO_UTF_CHECK
            } else {
                0
            };
            // SAFETY: the borrowed text remains valid UTF-8 and in bounds.
            // NO_UTF_CHECK is only used at scalar boundaries on matching code
            // without a byte escape. This iterator exclusively owns match data.
            let result = unsafe {
                pcre2_match_8(
                    self.code.0.as_ptr(),
                    text_pointer(self.text),
                    self.text.len(),
                    self.start,
                    options,
                    self.data.as_ptr(),
                    ptr::null_mut(),
                )
            };
            if result == PCRE2_ERROR_NOMATCH {
                return None;
            }
            if result < 0 {
                return Some(Err(MatchError(result)));
            }
            // SAFETY: match data allocated from the pattern holds group zero
            // after every successful match, including a zero-width match.
            let (start, end) = unsafe {
                let vector = pcre2_get_ovector_pointer_8(self.data.as_ptr());
                (*vector, *vector.add(1))
            };
            self.start = end;
            if start == end {
                self.start += 1;
                if self.last_end == Some(end) {
                    continue;
                }
            }
            self.last_end = Some(end);
            return Some(Ok(start..end));
        }
        None
    }
}

impl Drop for Matches<'_, '_> {
    fn drop(&mut self) {
        // SAFETY: this iterator owns its allocated match data.
        unsafe { pcre2_match_data_free_8(self.data.as_ptr()) };
    }
}

#[derive(Debug)]
pub struct MatchError(i32);

impl fmt::Display for MatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut message = [0; 256];
        // SAFETY: PCRE2 may write at most the buffer length.
        let len = unsafe { pcre2_get_error_message_8(self.0, message.as_mut_ptr(), message.len()) };
        write!(f, "PCRE2: error matching: ")?;
        if let Some(message) = usize::try_from(len).ok().and_then(|len| message.get(..len)) {
            f.write_str(&String::from_utf8_lossy(message))
        } else {
            write!(f, "error {}", self.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcre2::bytes::RegexBuilder;

    #[test]
    fn utf_subject_offsets_and_errors_match_the_byte_interpreter() {
        let subjects = [
            "",
            "word word\né word\n٣ 31\r\n中 word\n😀",
            "hello hello",
            "\u{0}a\u{0}aa",
        ];
        let patterns = [
            "[0-9]",
            r"\d+",
            r"\w+",
            r"\bword\b",
            "^word",
            "word$",
            r"(word) \1",
            r"(?<=word)\s+word",
            r"\R",
            r"\p{L}+",
            r"(?=word)",
            r"(?=.)",
            "a*?",
            "a*",
            "(?i)WORD",
            "(*UCP)\\d+",
            r"\x00",
            "(*NO_JIT)word",
        ];
        for pattern in patterns {
            for case_sensitive in [true, false] {
                let pattern =
                    format!("(*LIMIT_MATCH=100000)(*LIMIT_DEPTH=1000)(*LIMIT_HEAP=1024){pattern}");
                let fast = UtfRegex::compile(&pattern, case_sensitive).unwrap();
                let slow = RegexBuilder::new()
                    .utf(true)
                    .multi_line(true)
                    .caseless(!case_sensitive)
                    .build(&pattern)
                    .unwrap();
                for text in subjects {
                    let mut left = slow.find_iter(text.as_bytes());
                    let mut right = fast.find_iter(text).unwrap();
                    loop {
                        let a = left.next().map(|result| {
                            result
                                .map(|m| m.start()..m.end())
                                .map_err(|e| e.to_string())
                        });
                        let b = right.next().map(|result| result.map_err(|e| e.to_string()));
                        assert_eq!(a, b, "{pattern} {text:?}");
                        if !matches!(a, Some(Ok(_))) {
                            break;
                        }
                    }
                }
            }
        }
        assert!(UtfRegex::compile("[", true).is_none());
        assert_eq!(
            UtfRegex::compile("", true)
                .unwrap()
                .find_iter("")
                .unwrap()
                .next()
                .unwrap()
                .unwrap(),
            0..0,
        );
        assert!(UtfRegex::compile(r"\C", true).is_none());
    }
}
