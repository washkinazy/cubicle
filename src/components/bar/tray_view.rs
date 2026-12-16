use ::image as _;
use iced::{
    Alignment, Element,
    widget::{Row, button, container, image, mouse_area, svg, text},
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

const ICON_SIZE: u32 = 18;
const HIT_PADDING: u16 = 3;
const ICON_GAP: u16 = 8;
const SECTION_INSET: u16 = 5;

pub(super) fn section<'a>(items: &'a [TrayItem], theme: &'a Theme) -> Option<Element<'a, Message>> {
    (!items.is_empty()).then(|| {
        let icons = Row::with_children(items.iter().map(|item| item.view(theme)))
            .align_y(Alignment::Center)
            .spacing(u32::from(ICON_GAP - HIT_PADDING * 2));
        container(icons)
            .padding([0, SECTION_INSET - HIT_PADDING])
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

    fn view<'a>(&'a self, theme: &'a Theme) -> Element<'a, Message> {
        let content: Element<'_, _> = match &self.icon {
            Some(Icon::Image(icon)) => image(icon.clone())
                .width(ICON_SIZE)
                .height(ICON_SIZE)
                .into(),
            Some(Icon::Svg(icon)) => svg(icon.clone()).width(ICON_SIZE).height(ICON_SIZE).into(),
            None => container(text("•").size(fonts::standard_size(14)))
                .center_x(ICON_SIZE)
                .into(),
        };

        let action = |action| Message::TrayAction(self.metadata.address.clone(), action);
        let primary = if self.metadata.menu_only {
            Action::ContextMenu
        } else {
            Action::Activate
        };
        let foreground = style::color(theme.foreground);
        let item = button(content)
            .style(move |_, _| button::Style {
                text_color: foreground,
                ..button::Style::default()
            })
            .padding(HIT_PADDING)
            .on_press(action(primary));
        mouse_area(item)
            .on_right_release(action(Action::ContextMenu))
            .on_middle_release(action(Action::SecondaryActivate))
            .into()
    }
}
