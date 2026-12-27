//! Keep closing dialogs alive until the GTK frame that detached them returns.

use gtk4::glib;
use gtk4::prelude::*;
use std::cell::RefCell;

/// Install once per window on AdwApplicationWindow's visible-dialog notification.
/// Pass the window's visible_dialog accessor so this crate needs only GTK.
///
/// In libadwaita 1.5 the dialog leaves the visible stack *before* the close
/// animation ends. If a resize crosses the sheet breakpoint while focus has
/// returned to the parent, Adwaita can unparent its last reference during
/// size allocation. Keep the dialog, including its breakpoint children, alive
/// until that stack unwinds. Do not change the presentation inside the layout
/// callback or disable animation for the whole application.
pub fn guard_dialog_teardown<W, D>(visible_dialog: fn(&W) -> Option<D>) -> impl Fn(&W)
where
    D: IsA<gtk4::Widget>,
{
    let observed = RefCell::new(Vec::<glib::WeakRef<gtk4::Widget>>::new());
    move |window| {
        let Some(dialog) = visible_dialog(window) else {
            return;
        };
        let widget = dialog.upcast::<gtk4::Widget>();
        // Closing a nested review makes the same underlying dialog visible
        // again. Reusing the dialog must not accumulate unmap handlers.
        let mut observed = observed.borrow_mut();
        observed.retain(|item| item.upgrade().is_some());
        if observed
            .iter()
            .any(|item| item.upgrade().as_ref() == Some(&widget))
        {
            return;
        }
        observed.push(widget.downgrade());
        widget.connect_unmap(|widget| {
            let hold = widget.clone();
            glib::idle_add_local_once(move || drop(hold));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a GTK display and an isolated process"]
    fn repeated_visibility_defers_final_release_until_the_next_idle() {
        gtk4::init().unwrap();
        let host = gtk4::Window::new();
        let dialog = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let weak = dialog.downgrade();
        let guard = guard_dialog_teardown(gtk4::Window::child);
        host.set_child(Some(&dialog));
        host.present();
        assert!(dialog.is_mapped());
        let mapped_refs = dialog.ref_count();
        for _ in 0..32 {
            guard(&host);
        }
        host.set_child(None::<&gtk4::Widget>);
        // The idle hold replaces the one reference the parent dropped.
        assert!(
            dialog.ref_count() <= mapped_refs,
            "repeated reviews installed duplicate unmap handlers"
        );
        drop(dialog);
        guard(&host);
        assert!(
            weak.upgrade().is_some(),
            "unmap must not destroy its caller"
        );
        let context = glib::MainContext::default();
        for _ in 0..128 {
            if weak.upgrade().is_none() {
                break;
            }
            context.iteration(false);
        }
        assert!(weak.upgrade().is_none(), "the connection must remain weak");
        host.close();
    }
}
