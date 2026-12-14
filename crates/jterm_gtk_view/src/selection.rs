//! Native GTK word selection uses the terminal family's token boundaries.
use gtk4::{glib, subclass::prelude::*};

/// GTK keeps its native anchor and drag direction. Supplying whole-word
/// bounds here also extends double-click drags by words in either direction.
pub(crate) fn extend_word(
    granularity: gtk4::TextExtendSelection,
    location: &gtk4::TextIter,
    start: &mut gtk4::TextIter,
    end: &mut gtk4::TextIter,
) -> bool {
    if granularity != gtk4::TextExtendSelection::Word {
        return false;
    }
    let mut line_start = *location;
    line_start.set_line_offset(0);
    if line_start.ends_line() {
        return false;
    }
    let mut line_end = line_start;
    line_end.forward_to_line_end();
    let chars: Vec<char> = line_start.text(&line_end).chars().collect();
    let column = usize::try_from(location.line_offset()).ok();
    let Some((left, right)) =
        column.and_then(|column| jterm_engine::selection::word_span_chars(&chars, column))
    else {
        return false;
    };
    *start = line_start;
    start.forward_chars(left as i32);
    *end = line_start;
    end.forward_chars(right as i32 + 1);
    true
}

mod imp {
    use super::*;
    #[derive(Default)]
    pub struct WordTextView;
    #[glib::object_subclass]
    impl ObjectSubclass for WordTextView {
        const NAME: &'static str = "JtermWordTextView";
        type Type = super::WordTextView;
        type ParentType = gtk4::TextView;
    }
    impl ObjectImpl for WordTextView {}
    impl WidgetImpl for WordTextView {}
    impl TextViewImpl for WordTextView {
        fn extend_selection(
            &self,
            granularity: gtk4::TextExtendSelection,
            location: &gtk4::TextIter,
            start: &mut gtk4::TextIter,
            end: &mut gtk4::TextIter,
        ) -> glib::ControlFlow {
            if extend_word(granularity, location, start, end) {
                glib::ControlFlow::Continue
            } else {
                self.parent_extend_selection(granularity, location, start, end)
            }
        }
    }
}

glib::wrapper! {
    pub struct WordTextView(ObjectSubclass<imp::WordTextView>)
        @extends gtk4::TextView, gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget, gtk4::Scrollable;
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk4::prelude::*;
    #[test]
    #[ignore = "requires a GTK display"]
    fn native_word_selection_uses_terminal_tokens_and_preserves_lines() {
        gtk4::init().unwrap();
        let view: WordTextView = glib::Object::builder().build();
        let buffer = view.buffer();
        let text = "first (src/main.rs:42), https://example.com?q=x. 中文测试  e\u{301}cho\nnext";
        buffer.set_text(text);
        for (token, needle) in [
            ("src/main.rs:42", "main"),
            ("https://example.com?q=x", "example"),
            ("中文测试", "文"),
            ("  ", "  "),
            ("e\u{301}cho", "\u{301}"),
        ] {
            let offset = text[..text.find(needle).unwrap()].chars().count() as i32;
            let location = buffer.iter_at_offset(offset);
            let (mut start, mut end) = (location, location);
            assert!(view.emit_by_name::<bool>(
                "extend-selection",
                &[&gtk4::TextExtendSelection::Word, &location, &start, &end],
            ));
            assert!(extend_word(
                gtk4::TextExtendSelection::Word,
                &location,
                &mut start,
                &mut end
            ));
            assert_eq!(buffer.text(&start, &end, false).as_str(), token);
            assert!(!extend_word(
                gtk4::TextExtendSelection::Line,
                &location,
                &mut start,
                &mut end
            ));
        }
    }
}
