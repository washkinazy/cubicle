use iced::{
    Alignment, Element, Length, Theme,
    widget::{Column, button, column, container, row, scrollable, space, text, text_input},
};

use crate::{
    config::{AccentSource, Config, Position, Rgb, Theme as Palette},
    ui::{accent, style},
};

use super::{Choice, Message, Settings};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Page {
    #[default]
    Appearance,
    Bar,
    Toml,
    Changes,
}

impl Page {
    pub const ALL: [Self; 4] = [Self::Appearance, Self::Bar, Self::Toml, Self::Changes];

    pub fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Bar => "Bar",
            Self::Toml => "TOML",
            Self::Changes => "Changes",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Field {
    Background,
    Surface,
    Foreground,
    Muted,
    Accent,
    OnAccent,
    Radius,
    Opacity,
    Height,
    Padding,
    Spacing,
    Output,
}

impl Field {
    const PALETTE: [Self; 8] = [
        Self::Background,
        Self::Surface,
        Self::Foreground,
        Self::Muted,
        Self::Accent,
        Self::OnAccent,
        Self::Radius,
        Self::Opacity,
    ];
    const BAR: [Self; 4] = [Self::Height, Self::Padding, Self::Spacing, Self::Output];

    fn label(self) -> &'static str {
        match self {
            Self::Background => "Background",
            Self::Surface => "Surface",
            Self::Foreground => "Text",
            Self::Muted => "Secondary text",
            Self::Accent => "Accent",
            Self::OnAccent => "Text on accent",
            Self::Radius => "Corner radius",
            Self::Opacity => "Bar opacity",
            Self::Height => "Bar height",
            Self::Padding => "Bar padding",
            Self::Spacing => "Bar spacing",
            Self::Output => "Bar output",
        }
    }

    pub fn key(self) -> (&'static str, &'static str) {
        match self {
            Self::Background => ("theme", "background"),
            Self::Surface => ("theme", "surface"),
            Self::Foreground => ("theme", "foreground"),
            Self::Muted => ("theme", "muted"),
            Self::Accent => ("theme", "accent"),
            Self::OnAccent => ("theme", "accent_foreground"),
            Self::Radius => ("theme", "radius"),
            Self::Opacity => ("theme", "opacity"),
            Self::Height => ("bar", "height"),
            Self::Padding => ("bar", "padding"),
            Self::Spacing => ("bar", "spacing"),
            Self::Output => ("bar", "output"),
        }
    }

    pub fn value(self, config: &Config) -> String {
        fn hex(Rgb(red, green, blue): Rgb) -> String {
            format!("#{red:02X}{green:02X}{blue:02X}")
        }
        let theme = &config.theme;
        match self {
            Self::Background => hex(theme.background),
            Self::Surface => hex(theme.surface),
            Self::Foreground => hex(theme.foreground),
            Self::Muted => hex(theme.muted),
            Self::Accent => hex(theme.accent),
            Self::OnAccent => hex(theme.accent_foreground),
            Self::Radius => theme.radius.to_string(),
            Self::Opacity => theme.opacity.to_string(),
            Self::Height => config.bar.height.to_string(),
            Self::Padding => config.bar.padding.to_string(),
            Self::Spacing => config.bar.spacing.to_string(),
            Self::Output => config.bar.output.clone().unwrap_or_default(),
        }
    }

    pub fn toml_value(self, input: &str) -> Result<Option<toml_edit::Value>, String> {
        let input = input.trim();
        match self {
            Self::Radius | Self::Height | Self::Padding | Self::Spacing => input
                .parse::<i64>()
                .map(toml_edit::Value::from)
                .map(Some)
                .map_err(|_| format!("{} requires a whole number.", self.label())),
            Self::Opacity => input
                .parse::<f64>()
                .ok()
                .filter(|number| number.is_finite())
                .map(toml_edit::Value::from)
                .map(Some)
                .ok_or_else(|| "Bar opacity requires a finite number.".into()),
            Self::Output if input.is_empty() => Ok(None),
            _ => Ok(Some(toml_edit::Value::from(input))),
        }
    }
}

fn matches(query: &str, label: &str, section: &str, key: &str) -> bool {
    query.is_empty()
        || query
            .split_whitespace()
            .all(|term| [label, section, key].iter().any(|text| text.contains(term)))
}

pub(super) fn fields<'a>(
    settings: &'a Settings,
    theme: &'a Palette,
    sample: Option<Rgb>,
    active: bool,
) -> Element<'a, Message> {
    let query = settings.query.to_lowercase().replace(['-', '_'], " ");
    let draft = settings.draft();
    let mut appearance = Vec::new();
    if matches(
        &query,
        "accent source",
        "appearance theme wallpaper",
        "accent source",
    ) {
        appearance.push(
            control_row(
                "Accent source",
                row![
                    button("Configured")
                        .style(style::control(
                            theme,
                            draft.theme.accent_source == AccentSource::Configured
                        ))
                        .on_press_maybe(
                            active.then_some(Message::AccentSource(AccentSource::Configured))
                        ),
                    button("Wallpaper")
                        .style(style::control(
                            theme,
                            draft.theme.accent_source == AccentSource::Wallpaper
                        ))
                        .on_press_maybe(
                            active.then_some(Message::AccentSource(AccentSource::Wallpaper))
                        ),
                ]
                .spacing(6),
            )
            .into(),
        );
    }
    for field in Field::PALETTE {
        let (_, key) = field.key();
        if matches(
            &query,
            &field.label().to_lowercase(),
            "appearance theme",
            &key.replace('_', " "),
        ) {
            appearance.push(field_row(settings, field, theme, active));
        }
    }

    let mut bar = Vec::new();
    if matches(&query, "bar position edge top bottom", "bar", "position") {
        bar.push(
            control_row(
                "Bar position",
                row![
                    button("Top")
                        .style(style::control(theme, draft.bar.position == Position::Top))
                        .on_press_maybe(active.then_some(Message::BarPosition(Position::Top))),
                    button("Bottom")
                        .style(style::control(
                            theme,
                            draft.bar.position == Position::Bottom
                        ))
                        .on_press_maybe(active.then_some(Message::BarPosition(Position::Bottom))),
                ]
                .spacing(6),
            )
            .into(),
        );
    }
    for field in Field::BAR {
        let (section, key) = field.key();
        if matches(&query, &field.label().to_lowercase(), section, key) {
            bar.push(field_row(settings, field, theme, active));
        }
    }
    for choice in Choice::ALL {
        let (section, key) = choice.key();
        if matches(
            &query,
            &choice.label().to_lowercase(),
            section,
            &key.replace('_', " "),
        ) {
            let value = choice.value(draft);
            bar.push(
                control_row(
                    choice.label(),
                    button(if value { "On" } else { "Off" })
                        .style(style::control(theme, value))
                        .on_press_maybe(active.then_some(Message::Toggle(choice))),
                )
                .into(),
            );
        }
    }
    let mut groups = column![].spacing(18);
    let show_appearance =
        !appearance.is_empty() && (settings.page == Page::Appearance || !query.is_empty());
    let show_bar = !bar.is_empty() && (settings.page == Page::Bar || !query.is_empty());
    if show_appearance {
        groups = groups.push(
            column![
                text("Appearance").size(18),
                Column::with_children(appearance).spacing(6)
            ]
            .spacing(7),
        );
    }
    if show_bar {
        groups = groups
            .push(column![text("Bar").size(18), Column::with_children(bar).spacing(6)].spacing(7));
    }
    if !show_appearance && !show_bar {
        groups = groups.push(text("No matching settings."));
    }

    let resolved = accent::resolve(&draft.theme, sample);
    let preview_message = if !settings.preview_valid {
        Some("Showing the last valid draft.")
    } else if draft.theme.accent_source == AccentSource::Wallpaper
        && (sample.is_none()
            || resolved.accent == draft.theme.accent
                && resolved.accent_foreground == draft.theme.accent_foreground)
    {
        Some("Using the configured accent as a fallback.")
    } else {
        None
    };
    let mut example = column![text("Draft preview").size(15), preview(draft, resolved)].spacing(5);
    if let Some(message) = preview_message {
        example = example.push(text(message).size(12));
    }
    column![example, scrollable(groups).height(Length::Fill),]
        .spacing(10)
        .height(Length::Fill)
        .into()
}

fn field_row<'a>(
    settings: &'a Settings,
    field: Field,
    theme: &'a Palette,
    active: bool,
) -> Element<'a, Message> {
    let initial = field.value(settings.draft());
    let pending = settings.fields.get(&field);
    let input = pending.map_or(initial.as_str(), String::as_str);
    let changed = pending.is_some_and(|value| value != &initial);
    let mut value = text_input(
        if field == Field::Output {
            "Automatic"
        } else {
            field.label()
        },
        input,
    )
    .style(style::input(theme))
    .width(Length::Fixed(175.0));
    if active {
        value = value.on_input(move |input| Message::FieldInput(field, input));
        if changed {
            value = value.on_submit(Message::ApplyField(field));
        }
    }
    control_row(
        field.label(),
        row![
            value,
            button("Set")
                .style(style::control(theme, false))
                .on_press_maybe((active && changed).then_some(Message::ApplyField(field))),
        ]
        .spacing(6),
    )
    .into()
}

fn control_row<'a>(
    label: &'static str,
    control: impl Into<Element<'a, Message>>,
) -> iced::widget::Row<'a, Message> {
    row![text(label).size(14).width(Length::Fill), control.into()]
        .spacing(6)
        .align_y(Alignment::Center)
}

fn preview<'a>(draft: &Config, theme: Palette) -> Element<'a, Message> {
    let active = theme.clone();
    let idle = theme.clone();
    let clock_style = theme.clone();
    let status_style = theme.clone();
    let mut workspaces = row![].spacing(draft.bar.spacing.min(22));
    if draft.modules.workspaces {
        workspaces = workspaces
            .push(
                button("1")
                    .style(move |base: &Theme, status| style::control(&active, true)(base, status)),
            )
            .push(
                button("2")
                    .style(move |base: &Theme, status| style::control(&idle, false)(base, status)),
            );
    }
    let time = match (draft.clock.use_24_hour, draft.clock.show_seconds) {
        (true, true) => "18:42:08",
        (true, false) => "18:42",
        (false, true) => "06:42:08 PM",
        (false, false) => "06:42 PM",
    };
    let time: Element<'_, _> = if draft.modules.clock {
        button(time)
            .style(move |base: &Theme, status| style::control(&clock_style, false)(base, status))
            .into()
    } else {
        space::Space::new().into()
    };
    let status: Element<'_, _> = if draft.modules.tray {
        button("Status")
            .style(move |base: &Theme, status| style::control(&status_style, false)(base, status))
            .into()
    } else {
        space::Space::new().into()
    };
    let backdrop = theme.clone();
    let panel = container(
        row![
            container(workspaces).width(Length::Fill),
            time,
            container(status).align_right(Length::Fill)
        ]
        .spacing(draft.bar.spacing.min(22))
        .align_y(Alignment::Center),
    )
    .padding([0, draft.bar.padding])
    .height(draft.bar.height)
    .align_y(Alignment::Center)
    .width(Length::Fill)
    .style(move |_| style::backdrop(&backdrop));

    let desktop = space::Space::new().height(18);
    let backdrop =
        move |_: &Theme| container::Style::default().background(style::color(theme.surface));
    container(match draft.bar.position {
        Position::Top => column![panel, desktop],
        Position::Bottom => column![desktop, panel],
    })
    .style(backdrop)
    .into()
}
