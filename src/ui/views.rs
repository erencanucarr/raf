use gtk::glib;
use gtk::pango;
use gtk::prelude::*;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::gio;

use crate::folder::entry::Entry;
use crate::folder::entry_object::EntryObject;
use crate::folder::sorting::{SortKey, SortOrder, SortSpec};
use crate::locale::{noop, tr};
use crate::service::runtime::Runtime;
use crate::ui::dnd::{self, Destination, Site};
use crate::ui::icons::icon_for;
use crate::ui::thumbnails;

const NAME_COLUMN: &str = "name";
const SIZE_COLUMN: &str = "size";
const TYPE_COLUMN: &str = "type";
const MODIFIED_COLUMN: &str = "modified";
const FOLDER_COLUMN: &str = "folder";
const END: pango::EllipsizeMode = pango::EllipsizeMode::End;
const MAX_COLUMNS: u32 = 48;

fn column_id(key: SortKey) -> &'static str {
    match key {
        SortKey::Name => NAME_COLUMN,
        SortKey::Size => SIZE_COLUMN,
        SortKey::Type => TYPE_COLUMN,
        SortKey::Modified => MODIFIED_COLUMN,
    }
}

fn sort_key(column_id: &str) -> Option<SortKey> {
    match column_id {
        NAME_COLUMN => Some(SortKey::Name),
        SIZE_COLUMN => Some(SortKey::Size),
        TYPE_COLUMN => Some(SortKey::Type),
        MODIFIED_COLUMN => Some(SortKey::Modified),
        _ => None,
    }
}

fn size_text(entry: &Entry) -> String {
    if entry.is_directory() {
        String::new()
    } else {
        glib::format_size(entry.size()).to_string()
    }
}

fn type_text(entry: &Entry) -> String {
    entry.content_type().description.to_string()
}

fn place_text(object: &EntryObject) -> String {
    object
        .place()
        .map(|place| place.label.clone())
        .unwrap_or_default()
}

fn modified_text(entry: &Entry) -> String {
    glib::DateTime::from_unix_local(entry.modified())
        .and_then(|moment| moment.format("%Y-%m-%d %H:%M"))
        .map(|text| text.to_string())
        .unwrap_or_default()
}

pub type MenuAt = dyn Fn(u32, &gtk::Widget, gtk::graphene::Point);

pub struct ViewHooks {
    pub location: Box<dyn Fn() -> Option<gio::File>>,
    pub drag: Box<dyn Fn(u32) -> Option<dnd::Dragged>>,
    pub folder_at: Box<dyn Fn(u32) -> Option<gio::File>>,
    pub spring: Box<dyn Fn(gio::File)>,
    pub menu: Box<MenuAt>,
    pub done: dnd::Finished,
    pub cells: Cells,
}

/// The items that have a widget, in every view of the tab.
#[derive(Default)]
pub struct Cells(RefCell<Vec<glib::WeakRef<glib::Object>>>);

impl Cells {
    fn add(&self, item: &glib::Object) {
        let mut cells = self.0.borrow_mut();
        cells.retain(|cell| cell.upgrade().is_some());
        cells.push(item.downgrade());
    }

    /// The position and the widget of each item shown in `list`.
    pub fn of(&self, list: &gtk::Widget) -> Vec<(u32, gtk::Widget)> {
        let cells = self.0.borrow();
        let items = cells.iter().filter_map(glib::WeakRef::upgrade);
        items
            .filter_map(|item| {
                let position = position_of(&item)?;
                let mut widget = child_of(&item)?;
                loop {
                    let parent = widget.parent()?;
                    if parent == *list {
                        return Some((position, widget));
                    }
                    widget = parent;
                }
            })
            .collect()
    }
}

fn position_of(item: &glib::Object) -> Option<u32> {
    let position = if let Some(cell) = item.downcast_ref::<gtk::ColumnViewCell>() {
        cell.position()
    } else {
        item.downcast_ref::<gtk::ListItem>()?.position()
    };
    (position != gtk::INVALID_LIST_POSITION).then_some(position)
}

// True when the point, in the coordinates of the area, lies on the view itself
// rather than on an item, a column header or a scrollbar.
pub fn is_empty_space(area: &gtk::Widget, x: f64, y: f64) -> bool {
    area.pick(x, y, gtk::PickFlags::DEFAULT)
        .is_some_and(|picked| picked.is::<gtk::ListBase>())
}

fn set_rubberband(gesture: &gtk::GestureDrag, enabled: bool) {
    let list = gesture
        .widget()
        .and_then(|widget| widget.ancestor(gtk::ListBase::static_type()));
    if let Some(list) = list {
        list.set_property("enable-rubberband", enabled);
    }
}

fn hold_rubberband() -> gtk::GestureDrag {
    let gesture = gtk::GestureDrag::new();
    gesture.set_button(0);
    gesture.connect_begin(|gesture, _| set_rubberband(gesture, false));
    gesture.connect_end(|gesture, _| set_rubberband(gesture, true));
    gesture
}

fn cell_at(
    widget: &gtk::Widget,
    point: gtk::graphene::Point,
) -> (gtk::Widget, gtk::graphene::Point) {
    if widget.css_name() != "row" {
        return (widget.clone(), point);
    }
    let picked = widget.pick(
        f64::from(point.x()),
        f64::from(point.y()),
        gtk::PickFlags::DEFAULT,
    );
    let mut current = picked;
    while let Some(candidate) = current.filter(|candidate| candidate != widget) {
        let parent = candidate.parent();
        if parent
            .as_ref()
            .is_some_and(|parent| parent.css_name() == "cell")
        {
            let inside = widget.compute_point(&candidate, &point).unwrap_or(point);
            return (candidate, inside);
        }
        current = parent;
    }
    let first = widget.first_child().and_then(|cell| cell.first_child());
    match first {
        Some(first) => {
            let inside = widget.compute_point(&first, &point).unwrap_or(point);
            (first, inside)
        }
        None => (widget.clone(), point),
    }
}

fn attach_dnd(
    widget: &gtk::Widget,
    item: &glib::Object,
    runtime: &Rc<Runtime>,
    hooks: &Rc<ViewHooks>,
) {
    let menu = gtk::GestureClick::new();
    menu.set_button(gtk::gdk::BUTTON_SECONDARY);
    let clicked = item.downgrade();
    let menu_hooks = Rc::clone(hooks);
    menu.connect_released(move |gesture, _, x, y| {
        let (Some(widget), Some(position)) = (
            gesture.widget(),
            clicked.upgrade().and_then(|item| position_of(&item)),
        ) else {
            return;
        };
        gesture.set_state(gtk::EventSequenceState::Claimed);
        let (anchor, point) = cell_at(&widget, gtk::graphene::Point::new(x as f32, y as f32));
        (menu_hooks.menu)(position, &anchor, point);
    });
    widget.add_controller(menu);
    let middle = gtk::GestureClick::new();
    middle.set_button(gtk::gdk::BUTTON_MIDDLE);
    let clicked = item.downgrade();
    let middle_hooks = Rc::clone(hooks);
    middle.connect_released(move |gesture, _, x, y| {
        let Some(widget) = gesture.widget().filter(|widget| widget.contains(x, y)) else {
            return;
        };
        let folder = clicked
            .upgrade()
            .and_then(|item| position_of(&item))
            .and_then(|position| (middle_hooks.folder_at)(position));
        if let Some(folder) = folder {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            let uri = folder.uri().to_string();
            let _ = widget.activate_action("win.middle-click-folder", Some(&uri.to_variant()));
        }
    });
    widget.add_controller(middle);
    widget.add_controller(hold_rubberband());
    let dragged = item.downgrade();
    let drag_hooks = Rc::clone(hooks);
    widget.add_controller(dnd::drag_source(move |_, _| {
        let position = position_of(&dragged.upgrade()?)?;
        (drag_hooks.drag)(position)
    }));
    let resolved = item.downgrade();
    let resolve_hooks = Rc::clone(hooks);
    let sprung = item.downgrade();
    let spring_hooks = Rc::clone(hooks);
    widget.add_controller(dnd::drop_target(
        runtime,
        Site {
            resolve: Rc::new(move || {
                let position = position_of(&resolved.upgrade()?)?;
                (resolve_hooks.folder_at)(position).map(Destination::Folder)
            }),
            spring: Some(Rc::new(move || {
                let folder = sprung
                    .upgrade()
                    .and_then(|item| position_of(&item))
                    .and_then(|position| (spring_hooks.folder_at)(position));
                if let Some(folder) = folder {
                    (spring_hooks.spring)(folder);
                }
            })),
            edge: None,
            done: Rc::clone(&hooks.done),
        },
    ));
}

fn entry_of(item: &glib::Object) -> Option<EntryObject> {
    if let Some(cell) = item.downcast_ref::<gtk::ColumnViewCell>() {
        cell.item().and_downcast()
    } else {
        item.downcast_ref::<gtk::ListItem>()?.item().and_downcast()
    }
}

fn child_of(item: &glib::Object) -> Option<gtk::Widget> {
    if let Some(cell) = item.downcast_ref::<gtk::ColumnViewCell>() {
        cell.child()
    } else {
        item.downcast_ref::<gtk::ListItem>()?.child()
    }
}

fn set_child(item: &glib::Object, child: &impl IsA<gtk::Widget>) {
    if let Some(cell) = item.downcast_ref::<gtk::ColumnViewCell>() {
        cell.set_child(Some(child));
    } else if let Some(list_item) = item.downcast_ref::<gtk::ListItem>() {
        list_item.set_child(Some(child));
    }
}

fn bind_icon_and_name(item: &glib::Object, runtime: &Runtime, hooks: &ViewHooks) {
    thumbnails::set_shown(runtime.config().view.thumbnails);
    let (Some(object), Some(cell)) = (entry_of(item), child_of(item)) else {
        return;
    };
    let entry = object.entry();
    if let Some(image) = cell.first_child().and_downcast::<gtk::Image>()
        && !thumbnails::show(
            &image,
            entry,
            object.place().map(|place| place.folder.clone()),
            &hooks.location,
        )
    {
        image.set_from_gicon(&icon_for(entry.content_type()));
    }
    let name = cell.first_child().and_then(|image| image.next_sibling());
    if let Some(label) = name.clone().and_downcast::<gtk::Label>() {
        label.set_text(&entry.display_name());
    }
    if let Some(label) = name
        .and_then(|name| name.next_sibling())
        .and_downcast::<gtk::Label>()
    {
        let place = object.place().map(|place| place.label.as_str());
        label.set_text(place.unwrap_or_default());
        label.set_tooltip_text(place);
        label.set_visible(place.is_some());
    }
}

fn name_factory(runtime: &Rc<Runtime>, hooks: &Rc<ViewHooks>) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let setup_runtime = Rc::clone(runtime);
    let setup_hooks = Rc::clone(hooks);
    factory.connect_setup(move |_, item| {
        let image = gtk::Image::new();
        image.add_css_class("raf-list-icon");
        let label = gtk::Label::new(None);
        label.set_xalign(0.0);
        label.set_ellipsize(pango::EllipsizeMode::Middle);
        let cell = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        cell.add_css_class("raf-list-cell");
        cell.add_css_class("first");
        cell.append(&image);
        cell.append(&label);
        let attached = Cell::new(false);
        let owner = item.downgrade();
        let runtime = Rc::clone(&setup_runtime);
        let hooks = Rc::clone(&setup_hooks);
        cell.connect_realize(move |cell| {
            let row = cell.parent().and_then(|parent| parent.parent());
            if let (Some(row), Some(owner)) = (row, owner.upgrade())
                && !attached.replace(true)
            {
                attach_dnd(&row, &owner, &runtime, &hooks);
            }
        });
        set_child(item, &cell);
        setup_hooks.cells.add(item.upcast_ref());
    });
    let bind_runtime = Rc::clone(runtime);
    let bind_hooks = Rc::clone(hooks);
    factory.connect_bind(move |_, item| bind_icon_and_name(item, &bind_runtime, &bind_hooks));
    factory
}

fn text_factory(
    xalign: f32,
    ellipsize: pango::EllipsizeMode,
    text: fn(&EntryObject) -> String,
) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, item| {
        let label = gtk::Label::new(None);
        label.set_xalign(xalign);
        label.set_ellipsize(ellipsize);
        label.add_css_class("raf-secondary");
        label.add_css_class("raf-list-cell");
        set_child(item, &label);
    });
    factory.connect_bind(move |_, item| {
        if let (Some(object), Some(label)) =
            (entry_of(item), child_of(item).and_downcast::<gtk::Label>())
        {
            label.set_text(&text(&object));
        }
    });
    factory
}

fn english_title(id: &str) -> &'static str {
    match id {
        NAME_COLUMN => noop("Name"),
        SIZE_COLUMN => noop("Size"),
        TYPE_COLUMN => noop("Type"),
        FOLDER_COLUMN => noop("Folder"),
        _ => noop("Modified"),
    }
}

fn column(
    id: &str,
    factory: gtk::SignalListItemFactory,
    fixed_width: Option<i32>,
) -> gtk::ColumnViewColumn {
    let column = gtk::ColumnViewColumn::new(Some(tr(english_title(id))), Some(factory));
    column.set_id(Some(id));
    column.set_resizable(true);
    column.set_sorter(Some(&gtk::CustomSorter::new(|_, _| gtk::Ordering::Equal)));
    match fixed_width {
        Some(width) => column.set_fixed_width(width),
        None => column.set_expand(true),
    }
    column
}

fn folder_column(factory: gtk::SignalListItemFactory) -> gtk::ColumnViewColumn {
    let column = gtk::ColumnViewColumn::new(Some(tr(english_title(FOLDER_COLUMN))), Some(factory));
    column.set_id(Some(FOLDER_COLUMN));
    column.set_resizable(true);
    column.set_fixed_width(240);
    column
}

pub fn show_folder_column(view: &gtk::ColumnView, column: &gtk::ColumnViewColumn, shown: bool) {
    let attached = column.column_view().is_some();
    if shown && !attached {
        column.set_title(Some(tr(english_title(FOLDER_COLUMN))));
        view.insert_column(1, column);
    } else if !shown && attached {
        view.remove_column(column);
    }
}

pub fn build_column_view(
    runtime: &Rc<Runtime>,
    spec: SortSpec,
    hooks: &Rc<ViewHooks>,
) -> (gtk::ColumnView, gtk::ColumnViewColumn) {
    let view = gtk::ColumnView::new(None::<gtk::MultiSelection>);
    view.add_css_class("raf-list");
    view.set_enable_rubberband(true);
    let columns = [
        column(NAME_COLUMN, name_factory(runtime, hooks), None),
        column(
            SIZE_COLUMN,
            text_factory(1.0, END, |object| size_text(object.entry())),
            Some(100),
        ),
        column(
            TYPE_COLUMN,
            text_factory(0.0, END, |object| type_text(object.entry())),
            Some(180),
        ),
        column(
            MODIFIED_COLUMN,
            text_factory(0.0, END, |object| modified_text(object.entry())),
            Some(150),
        ),
    ];
    for column in &columns {
        view.append_column(column);
    }
    show_sort(&view, spec);
    let folder = folder_column(text_factory(0.0, pango::EllipsizeMode::Start, place_text));
    (view, folder)
}

pub fn retranslate(view: &gtk::ColumnView) {
    for column in view.columns().iter::<gtk::ColumnViewColumn>().flatten() {
        if let Some(id) = column.id() {
            column.set_title(Some(tr(english_title(&id))));
        }
    }
}

pub fn show_sort(view: &gtk::ColumnView, spec: SortSpec) {
    let sorted_column = view
        .columns()
        .iter::<gtk::ColumnViewColumn>()
        .flatten()
        .find(|column| column.id().as_deref() == Some(column_id(spec.key)));
    let direction = match spec.order {
        SortOrder::Ascending => gtk::SortType::Ascending,
        SortOrder::Descending => gtk::SortType::Descending,
    };
    view.sort_by_column(None, direction);
    view.sort_by_column(sorted_column.as_ref(), direction);
}

pub fn chosen_sort(view: &gtk::ColumnView) -> Option<(SortKey, SortOrder)> {
    let sorter = view.sorter().and_downcast::<gtk::ColumnViewSorter>()?;
    let key = sort_key(sorter.primary_sort_column()?.id()?.as_str())?;
    let order = match sorter.primary_sort_order() {
        gtk::SortType::Descending => SortOrder::Descending,
        _ => SortOrder::Ascending,
    };
    Some((key, order))
}

pub fn build_grid_view(runtime: &Rc<Runtime>, hooks: &Rc<ViewHooks>) -> gtk::GridView {
    let factory = gtk::SignalListItemFactory::new();
    let setup_runtime = Rc::clone(runtime);
    let setup_hooks = Rc::clone(hooks);
    factory.connect_setup(move |_, item| {
        let image = gtk::Image::new();
        image.add_css_class("raf-grid-icon");
        let label = gtk::Label::new(None);
        label.set_justify(gtk::Justification::Center);
        label.set_wrap(true);
        label.set_wrap_mode(pango::WrapMode::WordChar);
        let attributes = pango::AttrList::new();
        attributes.insert(pango::AttrInt::new_insert_hyphens(false));
        label.set_attributes(Some(&attributes));
        label.set_lines(2);
        label.set_ellipsize(pango::EllipsizeMode::End);
        label.set_width_chars(12);
        label.set_max_width_chars(12);
        let cell = gtk::Box::new(gtk::Orientation::Vertical, 4);
        cell.add_css_class("raf-grid-item");
        cell.append(&image);
        cell.append(&label);
        let place = gtk::Label::new(None);
        place.set_justify(gtk::Justification::Center);
        place.set_ellipsize(pango::EllipsizeMode::Start);
        place.set_width_chars(12);
        place.set_max_width_chars(12);
        place.add_css_class("raf-secondary");
        place.set_visible(false);
        cell.append(&place);
        attach_dnd(cell.upcast_ref(), item, &setup_runtime, &setup_hooks);
        set_child(item, &cell);
        setup_hooks.cells.add(item.upcast_ref());
    });
    let bind_runtime = Rc::clone(runtime);
    let bind_hooks = Rc::clone(hooks);
    factory.connect_bind(move |_, item| bind_icon_and_name(item, &bind_runtime, &bind_hooks));
    let view = gtk::GridView::new(None::<gtk::MultiSelection>, Some(factory));
    view.add_css_class("raf-grid");
    view.set_enable_rubberband(true);
    fit_columns(&view);
    view
}

fn fit_columns(grid: &gtk::GridView) {
    grid.set_max_columns(1);
    let layout = Rc::new(Cell::new(None));
    let connected = Rc::clone(&layout);
    grid.connect_realize(move |grid| {
        connected.set(grid.frame_clock().map(|clock| {
            let handler = clock.connect_layout(glib::clone!(
                #[weak]
                grid,
                move |_| fit(&grid)
            ));
            (clock, handler)
        }));
    });
    grid.connect_unrealize(move |_| {
        if let Some((clock, handler)) = layout.take() {
            clock.disconnect(handler);
        }
    });
}

fn fit(grid: &gtk::GridView) {
    let mut child = grid.first_child();
    while let Some(widget) = child.as_ref().filter(|widget| widget.css_name() != "child") {
        child = widget.next_sibling();
    }
    let widest = child.map_or(0, |widget| {
        widget.measure(gtk::Orientation::Horizontal, -1).0
    });
    let width = grid.width();
    if widest <= 0 || width <= 0 {
        return;
    }
    let columns = (width / widest).clamp(1, MAX_COLUMNS as i32) as u32;
    if grid.max_columns() != columns {
        grid.set_max_columns(columns);
    }
}
