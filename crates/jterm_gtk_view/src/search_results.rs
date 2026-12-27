//! A virtualized list for cross-block matches. The application owns the
//! authoritative hits. GTK holds only the text, badges and bookmark IDs
//! needed to present the current result set.

use gtk4::{self as gtk, gio, glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// One presentation of a match. Multiple rows may share a record ID.
pub struct ResultRow {
    pub block_id: u64,
    pub title: String,
    pub subtitle: String,
    pub tooltip: Option<String>,
    pub badge: Option<(String, &'static str)>,
    pub activatable: bool,
}

struct Bookmark {
    item: glib::WeakRef<gtk::ListItem>,
    button: glib::WeakRef<gtk::ToggleButton>,
}

impl Bookmark {
    fn block_id(&self) -> Option<u64> {
        let data = self
            .item
            .upgrade()?
            .item()?
            .downcast::<glib::BoxedAnyObject>()
            .ok()?;
        let id = data.borrow::<ResultRow>().block_id;
        Some(id)
    }
}

struct Inner {
    view: gtk::GridView,
    selection: gtk::SingleSelection,
    model: gio::ListStore,
    bookmarks: RefCell<Vec<Rc<Bookmark>>>,
}

/// A single-selection results list with keyboard navigation owned by the
/// enclosing search dialog. Keep a handle while the dialog is open.
#[derive(Clone)]
pub struct ResultList(Rc<Inner>);

#[derive(Clone)]
pub struct WeakResultList(Weak<Inner>);

impl WeakResultList {
    pub fn upgrade(&self) -> Option<ResultList> {
        self.0.upgrade().map(ResultList)
    }
}

impl ResultList {
    /// Each recycled row uses the current ID for both binding and activation.
    /// The caller resolves the latest state of a bookmark every time its
    /// record comes into view, including after an off-screen keyboard edit.
    pub fn new(
        bind_bookmark: impl Fn(u64, &gtk::ToggleButton) + 'static,
        click_bookmark: impl Fn(&ResultList, u64, &gtk::ToggleButton) + 'static,
    ) -> Self {
        let model = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::SingleSelection::new(Some(model.clone()));
        selection.set_autoselect(false);
        selection.set_can_unselect(true);
        let factory = gtk::SignalListItemFactory::new();
        let view = gtk::GridView::new(Some(selection.clone()), Some(factory.clone()));
        // GridView keeps a smaller prefetch range than ListView. Exactly
        // one column preserves result order even on a very wide monitor.
        view.set_min_columns(1);
        view.set_max_columns(1);
        view.add_css_class("boxed-list");
        view.add_css_class("search-result-list");
        let list = Self(Rc::new(Inner {
            view,
            selection,
            model,
            bookmarks: RefCell::default(),
        }));
        let weak = list.downgrade();
        factory.connect_teardown(move |_, object| {
            let item = object.downcast_ref::<gtk::ListItem>().unwrap();
            if let Some(list) = weak.upgrade() {
                list.0
                    .bookmarks
                    .borrow_mut()
                    .retain(|slot| slot.item.upgrade().is_some_and(|bound| bound != *item));
            }
        });
        let weak = list.downgrade();
        let bind = Rc::new(bind_bookmark);
        let click = Rc::new(click_bookmark);
        factory.connect_setup(move |_, object| {
            let item = object.downcast_ref::<gtk::ListItem>().unwrap();
            let Some(list) = weak.upgrade() else { return };
            let button = glib::Object::new::<controls::Bookmark>().upcast::<gtk::ToggleButton>();
            button.set_valign(gtk::Align::Center);
            button.add_css_class("flat");
            let slot = Rc::new(Bookmark {
                item: item.downgrade(),
                button: button.downgrade(),
            });
            list.0.bookmarks.borrow_mut().push(slot.clone());
            button.connect_clicked({
                let weak = weak.clone();
                let click = click.clone();
                move |button| {
                    if let (Some(list), Some(id)) = (weak.upgrade(), slot.block_id()) {
                        click(&list, id, button);
                    }
                }
            });
            let row = Widgets::new(&button);
            // GTK's single-click mode selects on hover as well. A stationary
            // pointer would then override Ctrl+End after rows scroll past it.
            // Use an ordinary button for pointer and touch activation instead.
            row.open.connect_clicked({
                let weak = weak.clone();
                let item = item.downgrade();
                move |_| {
                    let (Some(list), Some(item)) = (weak.upgrade(), item.upgrade()) else {
                        return;
                    };
                    let pos = item.position();
                    let Some(hit) = item.item() else { return };
                    list.0.selection.set_selected(pos);
                    // Selection handlers may have replaced the model.
                    if item.is_activatable()
                        && list.0.selection.selected() == pos
                        && list.0.model.item(pos) == Some(hit)
                    {
                        list.0.view.emit_by_name::<()>("activate", &[&pos]);
                    }
                }
            });
            item.set_child(Some(&row.container));
            let bind = bind.clone();
            item.connect_item_notify(move |item| {
                let Some(data) = item.item().and_downcast::<glib::BoxedAnyObject>() else {
                    return;
                };
                let hit = data.borrow::<ResultRow>();
                row.bind(item, &hit);
                bind(hit.block_id, &button);
            });
        });
        list
    }

    pub fn widget(&self) -> &gtk::GridView {
        &self.0.view
    }

    pub fn downgrade(&self) -> WeakResultList {
        WeakResultList(Rc::downgrade(&self.0))
    }

    pub fn is_empty(&self) -> bool {
        self.0.model.n_items() == 0
    }

    pub fn clear(&self) {
        self.0.model.remove_all();
    }

    /// One items-changed notification per scan slice, even for hundreds of
    /// matches. GTK binds cells only for its visible and prefetched range.
    pub fn append(&self, rows: impl IntoIterator<Item = ResultRow>) {
        let rows: Vec<_> = rows.into_iter().map(glib::BoxedAnyObject::new).collect();
        if !rows.is_empty() {
            self.0.model.extend_from_slice(&rows);
        }
    }

    pub fn selected_index(&self) -> Option<usize> {
        let index = self.0.selection.selected();
        (index != gtk::INVALID_LIST_POSITION).then_some(index as usize)
    }

    pub fn select(&self, index: usize) {
        if index < self.0.model.n_items() as usize {
            self.0.selection.set_selected(index as u32);
            if self.selected_index() != Some(index) {
                return;
            }
            // Do not move focus into the list when F3 comes from the query.
            self.0
                .view
                .scroll_to(index as u32, gtk::ListScrollFlags::empty(), None);
        }
    }

    pub fn connect_selected(&self, callback: impl Fn(&Self, Option<usize>) + 'static) {
        let weak = self.downgrade();
        self.0.selection.connect_selected_notify(move |_| {
            if let Some(list) = weak.upgrade() {
                callback(&list, list.selected_index());
            }
        });
    }

    pub fn connect_activated(&self, callback: impl Fn(usize) + 'static) {
        self.0
            .view
            .connect_activate(move |_, index| callback(index as usize));
    }

    /// An embedded bookmark button keeps its own Enter action.
    pub fn owns_row_focus(&self, focused: &gtk::Widget) -> bool {
        focused == &self.0.view || focused.parent().as_ref() == Some(self.0.view.upcast_ref())
    }

    /// Update all currently bound instances of the same block. Release the
    /// borrow before calling back into GTK, which may rebind other cells.
    pub fn for_bookmarks(&self, block_id: u64, mut update: impl FnMut(&gtk::ToggleButton)) {
        let slots = self.0.bookmarks.borrow().clone();
        for slot in slots {
            if slot.block_id() == Some(block_id) {
                if let Some(button) = slot.button.upgrade() {
                    update(&button);
                }
            }
        }
    }
}

// GTK normally emits clicked after animating keyboard and accessible
// activation. A recycled cell can belong to another hit by then. Dispatch
// the click while it still belongs to the target, preserving native pointer
// gestures and ToggleButton's clicked -> toggled order.
mod controls {
    use super::*;
    mod imp {
        use super::*;
        use gtk::subclass::prelude::*;

        fn activate(button: &gtk::Button) {
            if button.is_mapped() && button.is_sensitive() {
                button.emit_clicked();
            }
        }

        #[derive(Default)]
        pub struct Open;

        #[glib::object_subclass]
        impl ObjectSubclass for Open {
            const NAME: &'static str = "JtermSearchOpen";
            type Type = super::Open;
            type ParentType = gtk::Button;
        }

        impl ObjectImpl for Open {}
        impl WidgetImpl for Open {}
        impl ButtonImpl for Open {
            fn activate(&self) {
                activate(self.obj().upcast_ref());
            }
        }

        #[derive(Default)]
        pub struct Bookmark;

        #[glib::object_subclass]
        impl ObjectSubclass for Bookmark {
            const NAME: &'static str = "JtermSearchBookmark";
            type Type = super::Bookmark;
            type ParentType = gtk::ToggleButton;
        }

        impl ObjectImpl for Bookmark {}
        impl WidgetImpl for Bookmark {}
        impl ToggleButtonImpl for Bookmark {}
        impl ButtonImpl for Bookmark {
            fn activate(&self) {
                activate(self.obj().upcast_ref());
            }
        }
    }

    glib::wrapper! {
        pub struct Open(ObjectSubclass<imp::Open>)
            @extends gtk::Button, gtk::Widget,
            @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Actionable;
    }

    glib::wrapper! {
        pub struct Bookmark(ObjectSubclass<imp::Bookmark>)
            @extends gtk::ToggleButton, gtk::Button, gtk::Widget,
            @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Actionable;
    }
}

struct Widgets {
    container: gtk::Box,
    open: gtk::Button,
    title: gtk::Label,
    subtitle: gtk::Label,
    badge: gtk::Label,
    badge_class: Cell<Option<&'static str>>,
}

impl Widgets {
    fn new(button: &gtk::ToggleButton) -> Self {
        let container = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(4)
            .margin_end(4)
            .build();
        let open = glib::Object::new::<controls::Open>().upcast::<gtk::Button>();
        open.set_focusable(false);
        open.set_focus_on_click(false);
        open.set_has_frame(false);
        open.set_hexpand(true);
        let main = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        open.set_child(Some(&main));
        container.append(&open);
        let preview = gtk::Box::new(gtk::Orientation::Vertical, 3);
        preview.set_hexpand(true);
        let title = gtk::Label::builder()
            .xalign(0.0)
            .single_line_mode(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let subtitle = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .lines(2)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .width_chars(10)
            .build();
        let attrs = gtk::pango::AttrList::new();
        attrs.insert(gtk::pango::AttrInt::new_weight(gtk::pango::Weight::Normal));
        subtitle.set_attributes(Some(&attrs));
        subtitle.add_css_class("dim-label");
        preview.append(&title);
        preview.append(&subtitle);
        main.append(&preview);
        container.append(button);
        let badge = gtk::Label::builder()
            .valign(gtk::Align::Center)
            .single_line_mode(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(36)
            .build();
        main.append(&badge);
        Self {
            container,
            open,
            title,
            subtitle,
            badge,
            badge_class: Cell::new(None),
        }
    }

    fn bind(&self, item: &gtk::ListItem, hit: &ResultRow) {
        item.set_activatable(hit.activatable);
        item.set_accessible_label(&hit.title);
        item.set_accessible_description(&hit.subtitle);
        // Keep terminal output literal, including markup-looking filenames.
        self.title.set_text(&hit.title);
        self.subtitle.set_text(&hit.subtitle);
        self.container.set_tooltip_text(hit.tooltip.as_deref());
        let next = hit.badge.as_ref().map(|(_, class)| *class);
        let previous = self.badge_class.replace(next);
        if previous != next {
            if let Some(class) = previous {
                self.badge.remove_css_class(class);
            }
            if let Some(class) = next {
                self.badge.add_css_class(class);
            }
        }
        self.badge.set_visible(hit.badge.is_some());
        let badge_text = hit.badge.as_ref().map(|(text, _)| text.as_str());
        self.badge.set_text(badge_text.unwrap_or_default());
        self.badge.set_tooltip_text(badge_text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait_for(description: &str, ready: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(3);
        while !ready() {
            assert!(Instant::now() < until, "{description}");
            if !glib::MainContext::default().iteration(false) {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }

    fn result(index: u64) -> ResultRow {
        ResultRow {
            block_id: index / 2,
            title: format!("cmd <&> {index}"),
            subtitle: format!("error <b>项目</b> {index}"),
            tooltip: None,
            badge: (index == 0).then(|| ("exit:1".into(), "failed")),
            activatable: index > 0,
        }
    }

    #[test]
    #[ignore = "requires an isolated GTK display"]
    fn recycling_preserves_selection_and_rebinds_every_action() {
        gtk::init().unwrap();
        let bookmarked = Rc::new(Cell::new(None));
        let activated = Rc::new(Cell::new(None));
        let list = ResultList::new(
            {
                let bookmarked = bookmarked.clone();
                move |id, button| button.set_active(bookmarked.get() == Some(id))
            },
            {
                let bookmarked = bookmarked.clone();
                move |list, id, button| {
                    let active = button.is_active();
                    bookmarked.set(active.then_some(id));
                    list.for_bookmarks(id, |other| other.set_active(active));
                }
            },
        );
        list.connect_activated({
            let activated = activated.clone();
            move |index| activated.set(Some(index))
        });
        let scroll = gtk::ScrolledWindow::builder().child(list.widget()).build();
        let window = gtk::Window::builder()
            .child(&scroll)
            .default_width(420)
            .default_height(260)
            .build();
        list.append((0..400).map(result));
        list.select(0);
        list.append((400..500).map(result));
        assert_eq!(list.selected_index(), Some(0));
        window.present();

        let slot = |position| {
            list.0
                .bookmarks
                .borrow()
                .iter()
                .find(|slot| {
                    slot.item
                        .upgrade()
                        .is_some_and(|item| item.position() == position)
                })
                .cloned()
        };
        let open = |position| {
            let item = slot(position).unwrap().item.upgrade().unwrap();
            item.child()
                .unwrap()
                .first_child()
                .and_downcast::<gtk::Button>()
                .unwrap()
        };
        wait_for("first allocation", || {
            scroll.height() > 0 && slot(0).is_some()
        });
        assert!(list.0.bookmarks.borrow().len() < 500);
        open(0).emit_clicked();
        assert_eq!(activated.get(), None, "unavailable destination");
        let first = slot(0).unwrap().item.upgrade().unwrap();
        assert_eq!(first.accessible_label(), "cmd <&> 0");
        let header = open(0).child().unwrap();
        let badge = header.last_child().and_downcast::<gtk::Label>().unwrap();
        assert!(badge.has_css_class("failed") && badge.is_visible());
        let subtitle = header
            .first_child()
            .unwrap()
            .last_child()
            .and_downcast::<gtk::Label>()
            .unwrap();
        assert_eq!(subtitle.text(), "error <b>项目</b> 0");

        let visible = |position| {
            slot(position)
                .and_then(|slot| slot.item.upgrade())
                .and_then(|item| item.child())
                .and_then(|row| row.compute_bounds(&scroll))
                .is_some_and(|rect| {
                    rect.height() > 0.
                        && rect.y() >= -0.5
                        && rect.y() + rect.height() <= scroll.height() as f32 + 0.5
                })
        };
        list.select(499);
        wait_for("last row", || visible(499));
        let button = slot(499).unwrap().button.upgrade().unwrap();
        assert!(WidgetExt::activate(&button));
        assert_eq!(bookmarked.get(), Some(249));
        assert!(slot(498).unwrap().button.upgrade().unwrap().is_active());
        assert!(WidgetExt::activate(&open(498)));
        assert_eq!(activated.get(), Some(498));
        assert_eq!(list.selected_index(), Some(498));

        list.select(0);
        wait_for("first row again", || visible(0));
        assert!(!slot(0).unwrap().button.upgrade().unwrap().is_active());
        list.select(499);
        wait_for("last row again", || visible(499));
        let last = slot(499).unwrap().button.upgrade().unwrap();
        assert!(last.is_active());
        let open_last = open(499);
        let badge = open_last.child().unwrap().last_child().unwrap();
        assert!(!badge.has_css_class("failed") && !badge.is_visible());

        list.clear();
        assert!(list.is_empty());
        assert_eq!(list.selected_index(), None);
        last.emit_clicked();
        open_last.emit_clicked();
        assert_eq!(
            bookmarked.get(),
            Some(249),
            "retired button must not edit a bookmark"
        );
        assert_eq!(activated.get(), Some(498), "retired cell must not jump");
        let weak = list.downgrade();
        window.close();
        drop(list);
        assert!(weak.upgrade().is_none());
    }
}
