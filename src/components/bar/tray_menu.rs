use iced::{
    Element, Length, Task,
    widget::{button, column, container, rule, scrollable, text},
    window::{self, Id},
};
use iced_exwlshell::{
    actions::IcedNewPopupSettings,
    reexport::{PixelSize, PopupAnchor, PopupGravity, Position as PopupPosition},
};

use super::{Action, Bar, Message, Position, TrayAction};
use crate::{
    components::tray::{Item, MenuEntry, Toggle, Tray},
    config::Theme,
    ui::style,
};

const PAGE_DEPTH: usize = 6;
const WIDTH: u32 = 276;

pub(super) struct Menu {
    pub(super) item: Item,
    pub(super) popup: Option<Id>,
    revision: u64,
    loading: bool,
    pages: Vec<Page>,
}

struct Page {
    parent: i32,
    entries: Vec<MenuEntry>,
}

impl Menu {
    pub(super) fn view<'a>(&'a self, theme: &'a Theme) -> Element<'a, Message> {
        let entries = self.pages.last().into_iter().flat_map(|page| &page.entries);
        let mut rows = column![].spacing(3);
        if self.pages.len() > 1 {
            rows = rows.push(
                button(text("‹ Back").size(13))
                    .on_press_maybe((!self.loading).then_some(Message::TrayMenuBack))
                    .style(style::control(theme, false))
                    .width(Length::Fill),
            );
        }
        for entry in entries {
            if entry.separator {
                rows = rows.push(rule::horizontal(1));
            } else {
                let prefix = match entry.toggle {
                    Some(Toggle::Check(1)) => "✓  ",
                    Some(Toggle::Check(0)) => "□  ",
                    Some(Toggle::Check(_)) => "–  ",
                    Some(Toggle::Radio(1)) => "●  ",
                    Some(Toggle::Radio(0)) => "○  ",
                    Some(Toggle::Radio(_)) => "–  ",
                    None => "",
                };
                let suffix = if entry.submenu { "  ›" } else { "" };
                let label = format!("{prefix}{}{suffix}", entry.label);
                rows = rows.push(
                    button(text(label).size(13))
                        .on_press_maybe(
                            (entry.enabled && !self.loading)
                                .then_some(Message::TrayMenuEntry(entry.id)),
                        )
                        .style(style::control(theme, false))
                        .width(Length::Fill),
                );
            }
        }
        if self.loading {
            rows = rows.push(text("Loading…").size(13));
        } else if self
            .pages
            .last()
            .is_some_and(|page| page.entries.is_empty())
        {
            rows = rows.push(text("No menu items").size(13));
        }
        container(scrollable(rows).height(Length::Fill))
            .padding(8)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| style::card(theme))
            .into()
    }
}

impl Bar {
    pub(super) fn take_tray_menu(&mut self) -> Option<Id> {
        self.tray_menu.take().and_then(|menu| menu.popup)
    }

    pub(super) fn tray_action(&mut self, address: &str, action: TrayAction) -> Action {
        let (Some(tray), Some(item)) = (
            self.tray.clone(),
            self.tray_items
                .iter()
                .find(|item| item.metadata.address == address)
                .map(|item| item.metadata.clone()),
        ) else {
            return Action::None;
        };
        if !matches!(action, TrayAction::ContextMenu)
            || item.menu.is_none()
            || self.panel_id().is_none()
        {
            return Action::Task(activate(tray, item, action));
        }

        let same_item = self
            .tray_menu
            .as_ref()
            .is_some_and(|menu| menu.item.address == address);
        let close = self
            .take_tray_menu()
            .or_else(|| self.calendar.take().map(|(popup, _)| popup))
            .map_or_else(Task::none, window::close);
        if same_item {
            return Action::Task(close);
        }
        self.tray_menu_revision = self.tray_menu_revision.wrapping_add(1);
        let revision = self.tray_menu_revision;
        self.tray_menu = Some(Menu {
            item: item.clone(),
            popup: None,
            revision,
            loading: true,
            pages: Vec::new(),
        });
        Action::Task(Task::batch([close, fetch(tray, item, revision, 0)]))
    }

    pub(super) fn tray_menu_loaded(
        &mut self,
        revision: u64,
        parent: i32,
        result: Result<Vec<MenuEntry>, String>,
    ) -> Action {
        let Some(menu) = &mut self.tray_menu else {
            return Action::None;
        };
        if menu.revision != revision || !menu.loading {
            return Action::None;
        }
        menu.loading = false;
        match result {
            Ok(entries) if parent != 0 || !entries.is_empty() => {
                let count = entries.len();
                menu.pages.push(Page { parent, entries });
                return if parent == 0 {
                    self.open_tray_window(count)
                } else {
                    Action::None
                };
            }
            Err(error) if parent != 0 => {
                eprintln!("cubicle: tray submenu: {error}");
                return Action::None;
            }
            _ => {}
        }
        let item = menu.item.clone();
        self.tray_menu = None;
        self.tray.clone().map_or(Action::None, |tray| {
            Action::Task(activate(tray, item, TrayAction::ContextMenu))
        })
    }

    fn open_tray_window(&mut self, count: usize) -> Action {
        let (Some(parent), Some(menu)) = (self.panel_id(), &mut self.tray_menu) else {
            return Action::None;
        };
        let (anchor, gravity, y) = match self.settings.position {
            Position::Top => (
                PopupAnchor::BottomRight,
                PopupGravity::BottomLeft,
                self.settings.height as i32 - 1,
            ),
            Position::Bottom => (PopupAnchor::TopRight, PopupGravity::TopLeft, 0),
        };
        let height = (count as u32 * 33 + 16).clamp(118, 412);
        let right = (self.panel_width.round() as i32 - i32::from(self.settings.padding)).max(0);
        let settings = IcedNewPopupSettings::new(
            parent,
            PixelSize::px(WIDTH, height),
            PopupPosition::new(right, y),
            PixelSize::px(1, 1),
        )
        .anchor(anchor)
        .gravity(gravity);
        let id = Id::unique();
        menu.popup = Some(id);
        Action::OpenPopup { id, settings }
    }

    pub(super) fn tray_menu_entry(&mut self, id: i32) -> Action {
        let (Some(tray), Some(menu)) = (self.tray.clone(), &mut self.tray_menu) else {
            return Action::None;
        };
        let Some(entry) = menu.pages.last().and_then(|page| {
            page.entries
                .iter()
                .find(|entry| entry.id == id && entry.enabled && !entry.separator)
        }) else {
            return Action::None;
        };
        if menu.loading {
            return Action::None;
        }
        let item = menu.item.clone();
        if entry.submenu {
            if menu.pages.len() >= PAGE_DEPTH || menu.pages.iter().any(|page| page.parent == id) {
                return Action::None;
            }
            self.tray_menu_revision = self.tray_menu_revision.wrapping_add(1);
            menu.revision = self.tray_menu_revision;
            menu.loading = true;
            return Action::Task(fetch(tray, item, menu.revision, id));
        }
        let close = self.take_tray_menu().map_or_else(Task::none, window::close);
        let click = Task::perform(
            async move {
                tray.menu_click(&item, id)
                    .await
                    .map_err(|error| error.to_string())
            },
            Message::OperationDone,
        );
        Action::Task(Task::batch([close, click]))
    }

    pub(super) fn tray_menu_back(&mut self) {
        if let Some(menu) = &mut self.tray_menu
            && !menu.loading
            && menu.pages.len() > 1
        {
            menu.pages.pop();
        }
    }
}

fn fetch(tray: Tray, item: Item, revision: u64, parent: i32) -> Task<Message> {
    Task::perform(
        async move {
            tray.menu(&item, parent)
                .await
                .map_err(|error| error.to_string())
        },
        move |result| Message::TrayMenuLoaded(revision, parent, result),
    )
}

fn activate(tray: Tray, item: Item, action: TrayAction) -> Task<Message> {
    Task::perform(
        async move {
            tray.activate(&item, action)
                .await
                .map_err(|error| error.to_string())
        },
        Message::OperationDone,
    )
}
