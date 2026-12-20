use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

use gtk4::glib;
use jterm_pcre_subject::UtfRegex;
use pcre2::bytes::{Regex, RegexBuilder};

use crate::viewport::ScrollTarget;
use crate::{EmbeddedTerminal, FindFrame, FindMatch, FindRegion, FindWindow, Pty, TerminalPane};

const MAX_QUERY_BYTES: usize = 8192;
const MAX_CAPTURE_BYTES: usize = 2 * 1024 * 1024;
const MAX_MATCHES: usize = 16 * 1024;
const SEARCH_BUDGET: Duration = Duration::from_millis(20);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TerminalFindStatus {
    #[default]
    Idle,
    Results {
        current: usize,
        total: usize,
        truncated: bool,
    },
    Error(String),
}

#[derive(Default)]
struct SearchState {
    query: Option<FindQuery>,
    frame: Option<FindFrame>,
    origin: Option<ScrollTarget>,
    matches: Rc<[FindMatch]>,
    current: Option<usize>,
    truncated: bool,
    status: TerminalFindStatus,
}

#[derive(Clone)]
enum FindQuery {
    Subject(Rc<UtfRegex>),
    Bytes(Regex),
}

impl FindQuery {
    fn matches<'a>(
        &'a self,
        text: &'a str,
    ) -> Box<dyn Iterator<Item = Result<Range<usize>, String>> + 'a> {
        match self {
            Self::Subject(regex) => match regex.find_iter(text) {
                Some(matches) => {
                    Box::new(matches.map(|found| found.map_err(|err| err.to_string())))
                }
                None => Box::new(std::iter::once(Err(
                    "PCRE2: could not allocate match data".into()
                ))),
            },
            Self::Bytes(regex) => Box::new(regex.find_iter(text.as_bytes()).map(|found| {
                found
                    .map(|found| found.start()..found.end())
                    .map_err(|err| err.to_string())
            })),
        }
    }
}

fn collect_find_matches(
    query: &FindQuery,
    windows: &[FindWindow],
    deadline: Instant,
    mut truncated: bool,
) -> Result<(Vec<FindMatch>, bool), String> {
    let mut matches = Vec::new();
    'windows: for window in windows {
        let mut mapper = window.match_mapper();
        for found in query.matches(window.text()) {
            let found = found?;
            if Instant::now() >= deadline {
                truncated = true;
                break 'windows;
            }
            if found.start == found.end {
                continue;
            }
            if matches.len() >= MAX_MATCHES {
                truncated = true;
                break 'windows;
            }
            if let Some(found) = mapper.match_at(found) {
                matches.push(found);
            }
        }
    }
    Ok((matches, truncated))
}

type StatusHandler = Rc<dyn Fn(TerminalFindStatus)>;

/// Find in the same published live grid and retained history that the pane paints.
/// The controller owns only query, projection and highlight state.
pub struct TerminalFind<P: Pty> {
    source: EmbeddedTerminal<P>,
    state: RefCell<SearchState>,
    handler: RefCell<Option<StatusHandler>>,
    refresh_pending: Cell<bool>,
}

impl<P: Pty> TerminalFind<P> {
    pub(crate) fn new(pane: Rc<TerminalPane<P>>) -> Self {
        Self {
            source: EmbeddedTerminal::for_find(pane),
            state: RefCell::default(),
            handler: RefCell::default(),
            refresh_pending: Cell::new(false),
        }
    }

    pub fn set_status_handler(&self, handler: impl Fn(TerminalFindStatus) + 'static) {
        self.handler.replace(Some(Rc::new(handler)));
    }

    pub fn set_query(&self, query: &str, use_regex: bool, case_sensitive: bool) {
        self.clear();
        if query.is_empty() {
            return;
        }
        if query.len() > MAX_QUERY_BYTES {
            self.report(TerminalFindStatus::Error(
                "Find query exceeds 8 KiB.".into(),
            ));
            return;
        }
        let query = compile_query(query, use_regex, case_sensitive);
        match query {
            Ok(query) => {
                {
                    let mut state = self.state.borrow_mut();
                    state.query = Some(query);
                    state.origin = self.source.find_origin();
                }
                self.rebuild(true);
            }
            Err(error) => self.report(TerminalFindStatus::Error(format!(
                "Invalid search pattern: {error}"
            ))),
        }
    }

    pub fn next(&self) {
        self.navigate(false);
    }

    pub fn previous(&self) {
        self.navigate(true);
    }

    pub fn clear(&self) {
        self.source.clear_find();
        let status = self.state.borrow().status.clone();
        self.state.replace(SearchState {
            status,
            ..SearchState::default()
        });
        self.report(TerminalFindStatus::Idle);
    }

    pub fn status(&self) -> TerminalFindStatus {
        self.state.borrow().status.clone()
    }

    pub(crate) fn observe_output(self: &Rc<Self>) {
        if self.state.borrow().query.is_none() || self.refresh_pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(40), move || {
            if let Some(controller) = weak.upgrade() {
                controller.refresh_pending.set(false);
                if controller.state.borrow().query.is_some() && !controller.is_current() {
                    // New output refreshes the matches without taking over a
                    // history viewport the user may have scrolled elsewhere.
                    controller.rebuild(false);
                }
            }
        });
    }

    fn is_current(&self) -> bool {
        self.state
            .borrow()
            .frame
            .as_ref()
            .is_some_and(|frame| self.source.find_is_current(frame))
    }

    fn navigate(&self, previous: bool) {
        if self.state.borrow().query.is_none() {
            return;
        }
        if !self.is_current() {
            self.rebuild(false);
            if !self.is_current() {
                return;
            }
        }
        let mut state = self.state.borrow_mut();
        let count = state.matches.len();
        if count == 0 {
            return;
        }
        let current = state.current.unwrap_or(0);
        state.current = Some(if previous {
            (current + count - 1) % count
        } else {
            (current + 1) % count
        });
        drop(state);
        self.present(true);
    }

    fn rebuild(&self, reveal_current: bool) {
        let Some(query) = self.state.borrow().query.clone() else {
            return;
        };
        let deadline = Instant::now() + SEARCH_BUDGET;
        let origin = self.state.borrow().origin;
        let Some(snapshot) = self.source.find_snapshot_at(
            FindRegion::Transcript,
            origin,
            MAX_CAPTURE_BYTES,
            &mut || Instant::now() >= deadline,
        )
        else {
            self.source.clear_find();
            self.state.borrow_mut().frame = None;
            self.report(TerminalFindStatus::Error(
                "Terminal output is updating. Retry Find.".into(),
            ));
            return;
        };
        let deadline = Instant::now() + SEARCH_BUDGET;
        let (matches, truncated) =
            match collect_find_matches(&query, &snapshot.windows, deadline, snapshot.incomplete) {
                Ok(found) => found,
                Err(error) => {
                    self.source.clear_find();
                    self.state.borrow_mut().frame = None;
                    self.report(TerminalFindStatus::Error(format!(
                        "Search stopped: {error}"
                    )));
                    return;
                }
            };
        let mut state = self.state.borrow_mut();
        let current = state
            .current
            .and_then(|index| {
                let previous = state.matches.get(index)?;
                let old = &state.frame.as_ref()?.0;
                let new = &snapshot.frame.0;
                (old.history_start == new.history_start
                    && old.stamp.epoch == new.stamp.epoch
                    && old.stamp.layout == new.stamp.layout
                    && old.stamp.screen == new.stamp.screen)
                    .then(|| {
                        matches.iter().position(|found| {
                            found.start == previous.start && found.end == previous.end
                        })
                    })
                    .flatten()
            })
            .or_else(|| {
                state
                    .current
                    .filter(|_| !matches.is_empty())
                    .map(|index| index.min(matches.len() - 1))
            })
            .or_else(|| (!matches.is_empty()).then_some(0));
        state.frame = Some(snapshot.frame);
        state.matches = matches.into();
        state.current = current;
        state.truncated = truncated;
        drop(state);
        self.present(reveal_current);
    }

    fn present(&self, reveal_current: bool) {
        let state = self.state.borrow();
        let Some(frame) = &state.frame else { return };
        let presented = match state.current {
            Some(current) if reveal_current => {
                self.source.show_find(frame, state.matches.clone(), current)
            }
            current => self
                .source
                .highlight_find(frame, state.matches.clone(), current),
        };
        let status = if presented {
            TerminalFindStatus::Results {
                current: state.current.map_or(0, |index| index + 1),
                total: state.matches.len(),
                truncated: state.truncated,
            }
        } else {
            TerminalFindStatus::Error("Terminal output changed. Retry Find.".into())
        };
        drop(state);
        if matches!(status, TerminalFindStatus::Error(_)) {
            self.source.clear_find();
        }
        self.report(status);
    }

    fn report(&self, status: TerminalFindStatus) {
        let changed = self.state.borrow().status != status;
        self.state.borrow_mut().status = status.clone();
        if changed {
            let handler = self.handler.borrow().clone();
            if let Some(handler) = handler {
                handler(status);
            }
        }
    }
}

impl<P: Pty> Drop for TerminalFind<P> {
    fn drop(&mut self) {
        self.source.clear_find();
    }
}

fn compile_query(
    query: &str,
    use_regex: bool,
    case_sensitive: bool,
) -> Result<FindQuery, pcre2::Error> {
    let mut pattern = String::from("(*LIMIT_MATCH=100000)(*LIMIT_DEPTH=1000)(*LIMIT_HEAP=1024)");
    if use_regex {
        pattern.push_str(query);
    } else {
        for character in query.chars() {
            if matches!(
                character,
                '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$'
            ) {
                pattern.push('\\');
            }
            pattern.push(character);
        }
    }
    let mut builder = RegexBuilder::new();
    builder.utf(true).multi_line(true).caseless(!case_sensitive);
    if use_regex {
        if let Some(regex) = UtfRegex::compile(&pattern, case_sensitive) {
            return Ok(FindQuery::Subject(Rc::new(regex)));
        }
    } else {
        // Escaped literals keep their Unicode folding under UCP. It lets the
        // JIT match and validate UTF-8 together as it advances through the text.
        return builder
            .clone()
            .ucp(true)
            .jit(true)
            .build(&pattern)
            .or_else(|_| builder.build(&pattern))
            .map(FindQuery::Bytes);
    }
    builder.build(&pattern).map(FindQuery::Bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_patterns_keep_pcre2_lookaround_backreferences_case_and_literal_semantics() {
        let first = |query, use_regex, case_sensitive, text| {
            compile_query(query, use_regex, case_sensitive)
                .unwrap()
                .matches(text)
                .next()
                .transpose()
        };
        assert_eq!(
            first("foo(?=bar)", true, true, "foobar").unwrap(),
            Some(0..3)
        );
        assert_eq!(
            first(r"(word) \1", true, true, "word word").unwrap(),
            Some(0..9)
        );
        assert_eq!(
            first("literal[.]", false, true, "literal[.]").unwrap(),
            Some(0..10)
        );
        assert_eq!(first("Value", false, true, "value").unwrap(), None);
        assert_eq!(first("Value", false, false, "value").unwrap(), Some(0..5));
        assert!(compile_query("[", true, true).is_err());
        assert!(first(
            "(*NO_START_OPT)(a+)+$",
            true,
            true,
            &format!("{}!", "a".repeat(4096))
        )
        .is_err());

        // The same fallback keeps the upstream error after a byte escape
        // leaves the next search inside a UTF-8 scalar.
        let bytes = compile_query(r"\C", true, true).unwrap();
        assert!(matches!(bytes, FindQuery::Bytes(_)));
        let mut matches = bytes.matches("é");
        assert_eq!(matches.next().unwrap().unwrap(), 0..1);
        assert!(matches.next().unwrap().is_err());
    }

    #[test]
    fn literal_find_keeps_unicode_folding_and_match_boundaries() {
        let ranges = |query: &str, text: &str, case_sensitive| {
            compile_query(query, false, case_sensitive)
                .unwrap()
                .matches(text)
                .map(|result| text[result.unwrap()].to_owned())
                .collect::<Vec<_>>()
        };
        let text = "prefix: k[K] K[K] s(s) ſ(ſ) é e é 👩‍💻";
        assert_eq!(ranges("k", text, false), ["k", "K", "K", "K"]);
        assert_eq!(ranges("s(s)", text, false), ["s(s)", "ſ(ſ)"]);
        assert_eq!(ranges("k", text, true), ["k"]);
        assert_eq!(ranges("[K]", text, false), ["[K]", "[K]"]);
        assert_eq!(ranges("é", text, true), ["é"]);
        assert_eq!(ranges("👩‍💻", text, true), ["👩‍💻"]);
        assert!(ranges(".", text, false).is_empty());
    }

    #[test]
    fn the_search_deadline_also_covers_empty_matches() {
        let mut terminal = jterm_engine::terminal::Terminal::new(4, 20).unwrap();
        terminal.feed(b"ASCII row").unwrap();
        let snapshot = crate::find::capture(
            &terminal,
            std::rc::Weak::new(),
            FindRegion::Screen,
            None,
            4096,
            &mut || false,
        )
        .unwrap();
        assert!(!snapshot.windows.is_empty());
        let query = compile_query("(?=.)", true, true).unwrap();
        let (matches, truncated) =
            collect_find_matches(&query, &snapshot.windows, Instant::now(), false).unwrap();
        assert!(matches.is_empty());
        assert!(truncated);
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires private GTK and a real runtime PTY; run alone"]
    fn runtime_find_reveals_live_and_archived_matches_and_keeps_the_source_during_output() {
        use crate::{LinkActions, PtyExit, RuntimeShell, Theme};
        use gtk4::{gdk, pango, prelude::*};
        use std::ffi::CString;

        struct RuntimeOnly;
        impl Pty for RuntimeOnly {
            fn write(&self, _: &[u8]) -> Result<(), String> {
                unreachable!("runtime owns input")
            }
            fn resize(&self, _: u16, _: u16) -> Result<(), String> {
                unreachable!("runtime owns resize")
            }
            fn stop(&self) {
                unreachable!("runtime owns stop")
            }
            fn start_reader(
                &self,
                _: impl FnMut(Vec<u8>) + 'static,
                _: impl FnOnce(PtyExit) + 'static,
            ) -> Result<(), String> {
                unreachable!("runtime owns read")
            }
        }
        gtk4::init().expect("GTK display");
        let context = glib::MainContext::default();
        let _guard = context.acquire().unwrap();
        let argv = vec![
            "/bin/sh".into(),
            "-c".into(),
            r#"printf 'archived needle\n'
n=0
while [ $n -lt 90 ]; do
    printf 'row %s\n' "$n"
    n=$((n+1))
done
printf 'live needle echo echo\n'
IFS= read -r first
printf 'appended after find\n'
IFS= read -r second
printf 'new matching needle\n'
IFS= read -r last"#
                .into(),
        ];
        let environment = [
            "TERM=xterm-256color",
            "PATH=/usr/bin:/bin",
            "LC_ALL=C.UTF-8",
        ]
        .into_iter()
        .map(|value| CString::new(value).unwrap())
        .collect();
        let runtime =
            RuntimeShell::spawn_program(&argv, &std::env::temp_dir(), environment).unwrap();
        let theme = Theme {
            font: pango::FontDescription::from_string("Monospace 10"),
            foreground: gdk::RGBA::WHITE,
            background: gdk::RGBA::BLACK,
            palette: crate::default_ansi_palette(),
            cursor: None,
        };
        let (widget, pane) = TerminalPane::<RuntimeOnly>::with_runtime(
            runtime.clone(),
            theme,
            |text, _| text.to_owned(),
            LinkActions {
                admit: |_, _| false,
                find_plain: None,
                attach_opener: |_| Box::new(|_| {}),
            },
            |_| {},
        )
        .unwrap();
        pane.set_history_row_limit(5000);
        let window = gtk4::Window::builder()
            .default_width(640)
            .default_height(320)
            .child(&widget)
            .build();
        window.present();
        let phase = Cell::new("initial output");
        let wait = |predicate: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(8);
            while !predicate() {
                assert!(
                    Instant::now() < deadline,
                    "find did not reveal its current source during {}",
                    phase.get()
                );
                context.iteration(false);
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        let screen_text = || {
            let buffer = pane.screen().buffer();
            buffer
                .text(&buffer.start_iter(), &buffer.end_iter(), true)
                .to_string()
        };
        let tagged_text = || {
            let buffer = pane.screen().buffer();
            let tag = buffer.tag_table().lookup("jterm-screen-find-current")?;
            let mut start = buffer.start_iter();
            if !start.has_tag(&tag) && !start.forward_to_tag_toggle(Some(&tag)) {
                return None;
            }
            if !start.has_tag(&tag) {
                return None;
            }
            let mut end = start;
            end.forward_to_tag_toggle(Some(&tag));
            Some(buffer.text(&start, &end, true).to_string())
        };
        wait(&|| screen_text().contains("live needle"));
        let find = pane.find_controller();
        assert!(Rc::ptr_eq(&find, &pane.find_controller()));
        phase.set("initial literal query");
        find.set_query("needle", false, true);
        wait(&|| {
            find.status()
                == TerminalFindStatus::Results {
                    current: 1,
                    total: 2,
                    truncated: false,
                }
                && tagged_text().as_deref() == Some("needle")
                && screen_text().contains("live needle")
        });
        phase.set("archived Next");
        find.next();
        wait(&|| {
            find.status()
                == TerminalFindStatus::Results {
                    current: 2,
                    total: 2,
                    truncated: false,
                }
                && tagged_text().as_deref() == Some("needle")
                && screen_text().contains("archived needle")
        });
        phase.set("live Previous");
        find.previous();
        wait(&|| {
            tagged_text().as_deref() == Some("needle") && screen_text().contains("live needle")
        });
        find.next();
        wait(&|| {
            tagged_text().as_deref() == Some("needle") && screen_text().contains("archived needle")
        });
        phase.set("output while archived match is current");
        let previous_stamp = find.state.borrow().frame.as_ref().unwrap().0.stamp;
        // Wake the fixture without going through the widget's keyboard path,
        // which intentionally returns a historical viewport to live input.
        assert!(runtime.input(|_| Ok(b"continue\n".to_vec())).unwrap());
        wait(&|| {
            find.state
                .borrow()
                .frame
                .as_ref()
                .is_some_and(|frame| frame.0.stamp != previous_stamp)
                && tagged_text().as_deref() == Some("needle")
                && screen_text().contains("archived needle")
                && matches!(find.status(), TerminalFindStatus::Results { total: 2, .. })
        });
        phase.set("output while reading a different history page");
        pane.scroll(40);
        wait(&|| {
            let text = screen_text();
            text.contains("row 50") && !text.contains("needle")
        });
        let scrolled_page = screen_text();
        let scrolled_origin = find.source.find_origin();
        assert!(runtime.input(|_| Ok(b"another update\n".to_vec())).unwrap());
        wait(&|| matches!(find.status(), TerminalFindStatus::Results { total: 3, .. }));
        assert!(find.source.find_origin() == scrolled_origin);
        assert_eq!(screen_text(), scrolled_page);
        assert!(tagged_text().is_none());
        phase.set("explicit Next after reading history");
        find.next();
        wait(&|| tagged_text().as_deref() == Some("needle"));
        phase.set("lookahead query");
        find.set_query("echo(?= echo)", true, true);
        wait(&|| tagged_text().as_deref() == Some("echo") && screen_text().contains("live needle"));
        phase.set("backreference query");
        find.set_query(r"(echo) \1", true, true);
        wait(&|| tagged_text().as_deref() == Some("echo echo"));
        find.set_query("[", true, true);
        assert!(matches!(find.status(), TerminalFindStatus::Error(_)));
        assert!(tagged_text().is_none());
        phase.set("case-insensitive query");
        find.set_query("NEEDLE", false, false);
        wait(&|| matches!(find.status(), TerminalFindStatus::Results { total: 3, .. }));
        find.clear();
        assert_eq!(find.status(), TerminalFindStatus::Idle);
        assert!(tagged_text().is_none());
        window.destroy();
        phase.set("runtime stop");
        pane.stop();
        wait(&|| runtime.ready_to_discard());
    }
}

#[cfg(test)]
mod exact_literal_probe {
    use super::*;
    use std::hint::black_box;

    fn ranges(query: &FindQuery, input: &str) -> Vec<Range<usize>> {
        query.matches(input).collect::<Result<Vec<_>, _>>().unwrap()
    }

    fn substring(needle: &str, input: &str) -> Vec<Range<usize>> {
        input.match_indices(needle).map(|(n, text)| n..n + text.len()).collect()
    }

    #[test]
    fn exact_literal_range_and_scan_witness() {
        let cases = [
            ("abababa", &["aba", "ab", "b", "bab"][..]),
            ("a.*+?()|[]{}^$\\b\nx  ", &[".*+?()|[]{}^$\\", "\n", "x ", " ", "||"][..]),
            ("💻🇨🇳 e\u{301} é 终端终端 键盤 鍵盤", &["💻","🇨🇳","e\u{301}","é","端终","终端","鍵盤","键盤","终端x"][..]),
            ("AbC abc ＡＢＣ", &["AbC","abc","ABC","ＡＢＣ"][..]),
            ("a\0b a\0b", &["\0","a\0b","a\0","b a"][..]),
            ("top\r\nnext\u{2028}after", &["\r\n", "top\r", "next\u{2028}", "\u{2028}", "after"][..]),
        ];
        let mut comparisons = 0;
        for (text, queries) in cases {
            for needle in queries {
                let stock = compile_query(needle, false, true).unwrap();
                assert_eq!(ranges(&stock,text), substring(needle,text), "{needle:?} in {text:?}");
                comparisons += 1;
            }
        }
        let mut synth = String::new();
        for n in 0..24_000 {
            use std::fmt::Write as _;
            writeln!(synth, "fixed native history row {n:06} record{}", if n % 17 == 0 { " 键盤💻" } else { "" }).unwrap();
        }
        for (label, needle) in [("rare_ascii", "row 019991"), ("missing_ascii", "unmatched XX YY"),
                                ("repeated_ascii", "fixed native"), ("unicode", "键盤💻")] {
            let stock = compile_query(needle, false, true).unwrap();
            let expected = ranges(&stock, &synth);
            assert_eq!(expected, substring(needle, &synth));
            let (mut original, mut trial) = (Vec::new(),Vec::new());
            for n in 0..32 {
                for candidate in [n % 2 == 0, n % 2 != 0] {
                    let before = Instant::now();
                    let got = if candidate { substring(black_box(needle),black_box(&synth)) }
                              else { ranges(black_box(&stock),black_box(&synth)) };
                    let elapsed = before.elapsed().as_nanos();
                    assert_eq!(got, expected);
                    if candidate { trial.push(elapsed); } else { original.push(elapsed); }
                }
            }
            println!("FIND_EXACT_LITERAL label={label} bytes={} ranges={} original_ns={original:?} substring_ns={trial:?}", synth.len(),expected.len());
        }
        println!("FIND_EXACT_LITERAL_EDGE_COMPARISONS={comparisons}");
    }
}
