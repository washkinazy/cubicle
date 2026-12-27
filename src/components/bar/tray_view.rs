use ::image as _;
use iced::{
    Alignment, Element,
    widget::{Row, button, container, image, mouse_area, svg},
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

pub(super) fn section<'a>(
    items: &'a [TrayItem],
    theme: &'a Theme,
    icon_size: u8,
) -> Option<Element<'a, Message>> {
    (!items.is_empty()).then(|| {
        Row::with_children(items.iter().map(|item| item.view(theme, icon_size)))
            .align_y(Alignment::Center)
            .spacing(2)
            .into()
    })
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

    fn view<'a>(&'a self, theme: &'a Theme, icon_size: u8) -> Element<'a, Message> {
        let icon_size = u32::from(icon_size);
        let content: Element<'_, _> = match &self.icon {
            Some(Icon::Image(icon)) => image(icon.clone())
                .width(icon_size)
                .height(icon_size)
                .into(),
            Some(Icon::Svg(icon)) => svg(icon.clone()).width(icon_size).height(icon_size).into(),
            None => fonts::bar_text("•").into(),
        };

        let action = |action| Message::TrayAction(self.metadata.address.clone(), action);
        let primary = if self.metadata.menu_only {
            Action::ContextMenu
        } else {
            Action::Activate
        };
        let foreground = style::color(theme.foreground);
        let item = button(container(content).center(style::BAR_ICON_SLOT))
            .style(move |_, _| button::Style {
                text_color: foreground,
                ..button::Style::default()
            })
            .padding([style::BAR_CONTROL_PADDING[0], 0])
            .on_press(action(primary));
        mouse_area(item)
            .on_right_release(action(Action::ContextMenu))
            .on_middle_release(action(Action::SecondaryActivate))
            .into()
    }
}
