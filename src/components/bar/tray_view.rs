use ::image as _;
use iced::{
    Element,
    widget::{button, image, mouse_area, svg, text, tooltip},
}; // Enable PNG decoding for the image widget without the other codecs.

use crate::{
    config::Theme,
    ui::{fonts, style},
};

use super::{
    super::tray::{Action, Item},
    Message,
};

pub struct TrayItem {
    pub metadata: Item,
    icon: Option<Icon>,
}

enum Icon {
    Image(image::Handle),
    Svg(svg::Handle),
}

impl TrayItem {
    pub fn new(metadata: Item) -> Self {
        let icon = metadata
            .pixmap
            .as_ref()
            .map(|pixmap| {
                Icon::Image(image::Handle::from_rgba(
                    pixmap.width,
                    pixmap.height,
                    pixmap.rgba.clone(),
                ))
            })
            .or_else(|| {
                metadata.icon_path.as_ref().map(|path| {
                    if path.extension().is_some_and(|extension| extension == "svg") {
                        Icon::Svg(svg::Handle::from_path(path))
                    } else {
                        Icon::Image(image::Handle::from_path(path))
                    }
                })
            });
        Self { metadata, icon }
    }

    pub fn view<'a>(&'a self, theme: &'a Theme) -> Element<'a, Message> {
        let name = if self.metadata.title.is_empty() {
            &self.metadata.icon_name
        } else {
            &self.metadata.title
        };
        let content: Element<'_, _> = match &self.icon {
            Some(Icon::Image(icon)) => image(icon.clone()).width(18).height(18).into(),
            Some(Icon::Svg(icon)) => svg(icon.clone()).width(18).height(18).into(),
            None => text(
                name.chars()
                    .find(|ch| !ch.is_whitespace())
                    .unwrap_or('•')
                    .to_string(),
            )
            .size(fonts::standard_size(14))
            .into(),
        };

        let action = |action| Message::TrayAction(self.metadata.address.clone(), action);
        let primary = if self.metadata.menu_only {
            Action::ContextMenu
        } else {
            Action::Activate
        };
        let item = button(content)
            .style(style::control(theme, false))
            .padding([3, 5])
            .on_press(action(primary));
        tooltip(
            mouse_area(item)
                .on_right_release(action(Action::ContextMenu))
                .on_middle_release(action(Action::SecondaryActivate)),
            text(if name.is_empty() { "Tray item" } else { name }),
            tooltip::Position::FollowCursor,
        )
        .style(move |_| style::card(theme))
        .into()
    }
}
