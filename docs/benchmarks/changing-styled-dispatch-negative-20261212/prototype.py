from pathlib import Path
import shutil
p=Path(__file__).parent;shutil.copytree(p/'base',p/'prefix',ignore=shutil.ignore_patterns('target'),dirs_exist_ok=True)
f=p/'prefix/jterm_engine/src/terminal.rs';s=f.read_text();s=s.replace('    sgr_sample_at: Option<(u64, u8)>,','    sgr_sample_at: Option<(u64, u8)>,\n    utf8_prefix_replay: Option<Box<Utf8Replay>>,')
old='''            if let Some(consumed) = self.try_replay_utf8(input, 0) {
                return consumed;
            }
        }
        let Some(text)''';new='''            if let Some(consumed) = self.try_replay_utf8(input, 0) {
                return consumed;
            }
            if let Some(consumed) = self.try_replay_utf8_prefix(input) {
                return consumed;
            }
        }
        let Some(text)''';assert s.count(old)==1;s=s.replace(old,new)
old='''        let observing = self.command_blocks.is_some();
        // Merge text''';new='''        let prefix_start = if scrolling_line && replay_start.is_none() {
            self.prepare_utf8_prefix_replay(input, text.len())
        } else {
            None
        };
        let observing = self.command_blocks.is_some();
        // Merge text''';assert s.count(old)==1;s=s.replace(old,new)
old='''        self.vt.parser.consume_hosted_ground_text(at);
        if let Some((start, end)) = replay_start''';new='''        self.vt.parser.consume_hosted_ground_text(at);
        if let Some(start) = prefix_start {
            self.capture_utf8_prefix_replay(start);
        }
        if let Some((start, end)) = replay_start''';assert s.count(old)==1;s=s.replace(old,new)
point=s.index('    #[cold]\n    #[inline(never)]\n    fn capture_styled_utf8_replay')
helper='''    #[inline(never)]
    fn try_replay_utf8_prefix(&mut self, input: &[u8]) -> Option<usize> {
        let replay = self.graphemes.as_ref()?.cache.utf8_prefix_replay.as_ref()?;
        let paint = replay.paint.as_ref()?;
        if replay.col != self.vt.screen.cursor_col
            || !input.starts_with(&replay.bytes[..replay.len])
            || !input[replay.len..].starts_with(b"\\x1b[0m")
        {
            return None;
        }
        let pen = self.utf8_replay_pen(false)?;
        let screen = &self.vt.screen;
        let (row, col) = (screen.cursor_row, screen.cursor_col);
        if !replay.same_context(screen, pen, self.underline_pen.is_some())
            || !screen.grid.can_replay_utf8_span(row, col..col + paint.cells.len())
        {
            return None;
        }
        let consumed = replay.len + 4;
        let last_cluster = paint.last_cluster.clone();
        let screen = &mut self.vt.screen;
        screen.grid.replay_utf8(row, col, &paint.cells, paint.annotations.as_deref());
        screen.cursor_col += paint.cells.len();
        screen.hosted_cir_column = None;
        screen.last_printed_char = paint.last_char;
        let input = self.graphemes.as_mut().expect("prefix replay grapheme mode");
        input.active = None;
        input.clear_provisional();
        input.last_cluster = last_cluster;
        semantics::reset_hosted_sgr(screen, self.underline_pen.as_mut());
        self.vt.parser.consume_hosted_ground_text(consumed);
        self.vt.parser.set_repeat_source(false);
        Some(consumed)
    }

    #[inline(never)]
    fn prepare_utf8_prefix_replay(&mut self, input: &[u8], len: usize) -> Option<Utf8ReplayStart> {
        if !(16..=UTF8_REPLAY_MAX).contains(&len) || !input[len..].starts_with(b"\\x1b[0m") {
            return None;
        }
        let pen = self.utf8_replay_pen(false)?;
        let screen = &self.vt.screen;
        let (row, col) = (screen.cursor_row, screen.cursor_col);
        let underline_enabled = self.underline_pen.is_some();
        let replay = self.graphemes.as_mut()?.cache.utf8_prefix_replay.get_or_insert_with(|| Box::new(Utf8Replay {
            bytes: [0; UTF8_REPLAY_MAX], len: 0, col, cols: screen.grid.cols(), pen,
            track_spaces: screen.grid.track_printed_spaces, underline_enabled,
            styled_line: None, skip_styled_rows: 0, paint: None,
        }));
        if replay.len != len || !replay.same_context(screen, pen, underline_enabled) || replay.bytes[..len] != input[..len] {
            replay.bytes[..len].copy_from_slice(&input[..len]);
            replay.len = len; replay.col = col; replay.cols = screen.grid.cols(); replay.pen = pen;
            replay.track_spaces = screen.grid.track_printed_spaces; replay.underline_enabled = underline_enabled;
            replay.paint = None;
            return None;
        }
        screen.grid.can_replay_utf8(row, col).then_some(Utf8ReplayStart { row, col, identity: screen.grid.identity_revision(), unsupported: self.unsupported })
    }

    #[cold]
    #[inline(never)]
    fn capture_utf8_prefix_replay(&mut self, start: Utf8ReplayStart) {
        let cache = &mut self.graphemes.as_mut().expect("prefix candidate").cache;
        std::mem::swap(&mut cache.utf8_replay, &mut cache.utf8_prefix_replay);
        self.capture_utf8_replay(start, false);
        let cache = &mut self.graphemes.as_mut().expect("prefix candidate").cache;
        std::mem::swap(&mut cache.utf8_replay, &mut cache.utf8_prefix_replay);
    }

'''
s=s[:point]+helper+s[point:];f.write_text(s)
