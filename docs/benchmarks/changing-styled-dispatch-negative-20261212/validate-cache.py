from pathlib import Path
import shutil
p=Path(__file__).parent;shutil.copytree(p/'base',p/'validatecache',ignore=shutil.ignore_patterns('target'),dirs_exist_ok=True)
f=p/'validatecache/jterm_engine/src/parser.rs';s=f.read_text();i=s.index('/// Allocating diagnostic view');s=s[:i]+'''#[derive(Debug)]
struct ValidatedHostedSpan {
    bytes: [u8; HOSTED_UTF8_LOOKAHEAD],
    len: usize,
    boundary: u8,
}

'''+s[i:];s=s.replace('    csi_buffers: Option<CsiBuffers>,','    csi_buffers: Option<CsiBuffers>,\n    validated_spans: Option<Box<[Option<ValidatedHostedSpan>; 2]>>,');s=s.replace('            csi_buffers: None,','            csi_buffers: None,\n            validated_spans: None,');s=s.replace("fn hosted_utf8_text<'a>(&self, input:","fn hosted_utf8_text<'a>(&mut self, input:")
needle='''        // Bound the lookahead even when malformed input repeatedly leaves''';s=s.replace(needle,'''        if !self.hosted_c1 {
            if let Some(slots) = &self.validated_spans {
                for cached in slots.iter().flatten() {
                    if input.get(cached.len) == Some(&cached.boundary)
                        && input.get(..cached.len) == Some(&cached.bytes[..cached.len])
                    {
                        // Exact bytes and their following control match a previously validated span.
                        return Some(unsafe { std::str::from_utf8_unchecked(&input[..cached.len]) });
                    }
                }
            }
        }
'''+needle,1)
needle='''        (!text.is_empty()).then_some(text)
    }

    /// Consume a complete visual reset''';replacement='''        if !self.hosted_c1 && (16..=HOSTED_UTF8_LOOKAHEAD).contains(&text.len()) && text.len() == end {
            if let Some(&boundary) = input.get(text.len()).filter(|&&byte| byte < 32 || byte == 127) {
                let slots = self.validated_spans.get_or_insert_with(|| Box::new([None, None]));
                slots.swap(0, 1);
                let mut bytes = [0; HOSTED_UTF8_LOOKAHEAD];
                bytes[..text.len()].copy_from_slice(text.as_bytes());
                slots[0] = Some(ValidatedHostedSpan { bytes, len: text.len(), boundary });
            }
        }
        (!text.is_empty()).then_some(text)
    }

    /// Consume a complete visual reset''';assert needle in s;s=s.replace(needle,replacement);f.write_text(s)
