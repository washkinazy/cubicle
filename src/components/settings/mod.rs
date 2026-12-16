mod file;

use std::{fmt, path::PathBuf, sync::Arc};

use iced::{
    Background, Element, Font, Length, Subscription, Task,
    widget::{button, column, container, row, text, text_editor},
};

use crate::{
    config::{self, Config, Theme},
    ui::style,
};

#[derive(Debug, Clone, Copy)]
pub(crate) enum Choice {
    Seconds,
    TwentyFourHour,
    Osd,
}

impl Choice {
    fn key(self) -> (&'static str, &'static str) {
        match self {
            Self::Seconds => ("clock", "show_seconds"),
            Self::TwentyFourHour => ("clock", "use_24_hour"),
            Self::Osd => ("osd", "enabled"),
        }
    }

    fn value(self, config: &Config) -> bool {
        match self {
            Self::Seconds => config.clock.show_seconds,
            Self::TwentyFourHour => config.clock.use_24_hour,
            Self::Osd => config.osd.enabled,
        }
    }
}

#[derive(Clone)]
pub(crate) enum Message {
    Loaded(Result<DraftSource, String>),
    Edited(text_editor::Action),
    Toggle(Choice),
    Toggled(Result<(String, Arc<Config>), String>),
    Validate,
    Validated(Result<Arc<Config>, String>),
    Save,
    Saved(Result<Arc<Config>, String>),
    Reload,
    Close,
    Watched(Result<Option<Arc<Config>>, String>),
}

impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SettingsEvent")
    }
}

#[derive(Clone)]
pub(crate) struct DraftSource {
    baseline: Option<String>,
    preview: Option<Arc<Config>>,
}

pub(crate) struct Settings {
    path: PathBuf,
    startup: Config,
    current: Arc<Config>,
    startup_message: String,
    status: Option<String>,
    preview: Option<Arc<Config>>,
    source: Option<String>,
    editor: text_editor::Content,
    loaded: bool,
    dirty: bool,
    busy: bool,
    restart: bool,
}

pub(crate) struct Update {
    pub task: Task<Message>,
    pub apply: Option<Arc<Config>>,
}

impl Settings {
    pub fn new(path: PathBuf, startup: Config) -> Self {
        Self {
            path,
            current: Arc::new(startup.clone()),
            startup,
            startup_message: String::new(),
            status: None,
            preview: None,
            source: None,
            editor: text_editor::Content::new(),
            loaded: false,
            dirty: false,
            busy: false,
            restart: false,
        }
    }

    pub fn subscription(&self) -> Subscription<Message> {
        Subscription::run_with(self.path.clone(), |path| file::watch(path.as_path()))
            .map(|update| Message::Watched(update.map(|config| config.map(Arc::new))))
    }

    pub fn opened(&mut self) -> Task<Message> {
        if self.dirty || self.busy {
            Task::none()
        } else {
            self.reload()
        }
    }

    fn reload(&mut self) -> Task<Message> {
        self.busy = true;
        let path = self.path.clone();
        Task::perform(
            worker(move || {
                let baseline = file::read(&path)?;
                let input = baseline.as_deref().unwrap_or(config::EXAMPLE);
                let preview = file::validate(input).ok().map(Arc::new);
                Ok(DraftSource { baseline, preview })
            }),
            Message::Loaded,
        )
    }

    fn apply(&mut self, configuration: Arc<Config>) -> Option<Arc<Config>> {
        if self.current == configuration {
            return None;
        }
        self.restart = restart_required(&self.startup, &configuration);
        self.current = Arc::clone(&configuration);
        Some(configuration)
    }

    pub fn update(&mut self, message: Message) -> Update {
        let mut result = Update {
            task: Task::none(),
            apply: None,
        };
        match message {
            Message::Loaded(loaded) => {
                self.busy = false;
                match loaded {
                    Ok(DraftSource { baseline, preview }) => {
                        let input = baseline.as_deref().unwrap_or(config::EXAMPLE);
                        self.editor = text_editor::Content::with_text(input);
                        self.preview = preview;
                        self.status = Some(
                            if baseline.is_none() {
                                "Saving will create the configuration file."
                            } else {
                                "Loaded configuration from disk."
                            }
                            .into(),
                        );
                        self.source = baseline;
                        self.loaded = true;
                        self.dirty = false;
                    }
                    Err(error) => self.status = Some(error),
                }
            }
            Message::Edited(action) if self.loaded && !self.busy => {
                if action.is_edit() {
                    let previous = self.editor.text();
                    let cursor = self.editor.cursor();
                    if matches!(&action, text_editor::Action::Edit(text_editor::Edit::Paste(text)) if text.len() > file::MAX_CONFIG_BYTES)
                    {
                        self.status = Some("Configuration exceeds 256 KiB.".into());
                    } else {
                        self.editor.perform(action);
                        let new = self.editor.text();
                        if new.len() > file::MAX_CONFIG_BYTES {
                            self.editor = text_editor::Content::with_text(&previous);
                            self.editor.move_to(cursor);
                            self.status = Some("Configuration exceeds 256 KiB.".into());
                        } else if new != previous {
                            self.dirty = true;
                            self.preview = None;
                            self.status = None;
                        }
                    }
                } else {
                    self.editor.perform(action);
                }
            }
            Message::Reload if !self.busy => result.task = self.reload(),
            Message::Toggle(choice) if self.loaded && !self.busy => {
                self.busy = true;
                let draft = self.editor.text();
                result.task =
                    Task::perform(worker(move || toggle(&draft, choice)), Message::Toggled);
            }
            Message::Toggled(toggled) => {
                self.busy = false;
                match toggled {
                    Ok((draft, preview)) => {
                        self.editor = text_editor::Content::with_text(&draft);
                        self.preview = Some(preview);
                        self.dirty = true;
                        self.status = Some("Draft updated. Save to apply it.".into());
                    }
                    Err(error) => self.status = Some(error),
                }
            }
            Message::Validate if self.loaded && !self.busy => {
                self.busy = true;
                let draft = self.editor.text();
                result.task = Task::perform(
                    worker(move || file::validate(&draft).map(Arc::new)),
                    Message::Validated,
                );
            }
            Message::Validated(validated) => {
                self.busy = false;
                match validated {
                    Ok(config) => {
                        self.preview = Some(config);
                        self.status = Some("Configuration is valid.".into());
                    }
                    Err(error) => self.status = Some(error),
                }
            }
            Message::Save if self.loaded && !self.busy && (self.dirty || self.source.is_none()) => {
                self.busy = true;
                let path = self.path.clone();
                let previous = self.source.clone();
                let draft = self.editor.text();
                result.task = Task::perform(
                    worker(move || file::save(&path, previous.as_deref(), &draft).map(Arc::new)),
                    Message::Saved,
                );
            }
            Message::Saved(saved) => {
                self.busy = false;
                match saved {
                    Ok(config) => {
                        self.source = Some(self.editor.text());
                        self.dirty = false;
                        self.preview = Some(Arc::clone(&config));
                        self.status = Some("Saved configuration.".into());
                        // The file watcher applies the latest valid disk state. A separate update
                        // from the save result could replay stale values over a newer external edit.
                    }
                    Err(error) => self.status = Some(error),
                }
            }
            Message::Watched(Ok(Some(config))) => {
                self.startup_message.clear();
                result.apply = self.apply(config);
            }
            Message::Watched(Ok(None)) => {
                self.startup_message =
                    "Configuration file is missing. Using the last valid settings.".into();
            }
            Message::Watched(Err(error)) => {
                self.startup_message = if error.starts_with("Configuration watch unavailable") {
                    error
                } else {
                    "Configuration on disk could not be loaded. Using the last valid settings."
                        .into()
                };
            }
            _ => {}
        }
        result
    }

    pub fn view<'a>(&'a self, theme: &'a Theme) -> Element<'a, Message> {
        let heading = row![
            text("Settings").size(22).width(Length::Fill),
            button("Close")
                .style(style::control(theme, false))
                .on_press(Message::Close)
        ]
        .align_y(iced::Alignment::Center);
        let active = self.loaded && !self.busy;
        let choices = self.preview.as_deref();
        let controls = row![
            toggle_button("Seconds", Choice::Seconds, choices, theme, active),
            toggle_button(
                "24-hour clock",
                Choice::TwentyFourHour,
                choices,
                theme,
                active
            ),
            toggle_button("OSD", Choice::Osd, choices, theme, active)
        ]
        .spacing(8);
        let editor = text_editor(&self.editor)
            .font(Font::MONOSPACE)
            .size(15)
            .height(Length::Fill)
            .style(move |base, status| {
                let mut appearance = text_editor::default(base, status);
                appearance.background = Background::Color(style::color(theme.background));
                appearance.value = style::color(theme.foreground);
                appearance.selection = style::color(theme.accent).scale_alpha(0.5);
                appearance
            })
            .on_action(Message::Edited);
        let actions = row![
            button(if self.dirty {
                "Discard draft and reload"
            } else {
                "Reload from disk"
            })
            .style(style::control(theme, false))
            .on_press_maybe((!self.busy).then_some(Message::Reload)),
            button("Validate")
                .style(style::control(theme, false))
                .on_press_maybe(active.then_some(Message::Validate)),
            button("Save")
                .style(style::control(theme, true))
                .on_press_maybe(
                    (active && (self.dirty || self.source.is_none())).then_some(Message::Save)
                ),
        ]
        .spacing(8);
        let mut content = column![heading, controls, editor, actions]
            .height(Length::Fill)
            .spacing(9);
        if let Some(status) = &self.status {
            content = content.push(text(status).size(13));
        }
        if !self.startup_message.is_empty() {
            content = content.push(text(&self.startup_message).size(13));
        }
        if self.restart {
            content = content.push(
                text("Restart Cubicle to apply pending service or surface settings.").size(13),
            );
        }
        container(content)
            .padding(18)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| style::card(theme))
            .into()
    }
}

async fn worker<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| "Configuration task stopped".to_owned())?
}

fn toggle(input: &str, choice: Choice) -> Result<(String, Arc<Config>), String> {
    let config = file::validate(input)?;
    let (section, key) = choice.key();
    let mut document: toml_edit::DocumentMut = input
        .parse()
        .map_err(|error: toml_edit::TomlError| error.to_string())?;
    let item = &mut document[section][key];
    let mut value = toml_edit::Value::from(!choice.value(&config));
    if let Some(previous) = item.as_value() {
        *value.decor_mut() = previous.decor().clone();
    }
    *item = toml_edit::Item::Value(value);
    let text = document.to_string();
    let config = Arc::new(file::validate(&text)?);
    Ok((text, config))
}

fn toggle_button<'a>(
    label: &str,
    choice: Choice,
    choice_config: Option<&Config>,
    theme: &'a Theme,
    active: bool,
) -> Element<'a, Message> {
    let value = choice_config.map(|config| choice.value(config));
    let label = match value {
        Some(true) => format!("{label}: on"),
        Some(false) => format!("{label}: off"),
        None => label.to_owned(),
    };
    button(text(label))
        .style(style::control(theme, value == Some(true)))
        .on_press_maybe(active.then_some(Message::Toggle(choice)))
        .into()
}

fn restart_required(startup: &Config, candidate: &Config) -> bool {
    let mut normalized = candidate.clone();
    normalized.theme = startup.theme.clone();
    normalized.clock = startup.clock.clone();
    normalized.bar.padding = startup.bar.padding;
    normalized.bar.spacing = startup.bar.spacing;
    &normalized != startup
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_quick_toggle_preserves_comments_and_unrelated_fields() {
        let input = "# keep this comment\n[clock]\nshow_seconds = false # custom seconds\nuse_24_hour = false\n";
        let (changed, config) = toggle(input, Choice::Seconds).unwrap();
        assert!(changed.contains("# keep this comment"));
        assert!(changed.contains("show_seconds = true # custom seconds"));
        assert!(changed.contains("use_24_hour = false"));
        assert!(config.clock.show_seconds);
        assert!(!config.clock.use_24_hour);
    }

    #[test]
    fn settings_invalid_watcher_update_keeps_last_good_config() {
        let mut settings = Settings::new(PathBuf::from("unused.toml"), Config::default());
        let valid = config::parse("[clock]\nshow_seconds = true\n").unwrap();
        let first = settings.update(Message::Watched(Ok(Some(Arc::new(valid)))));
        assert!(first.apply.unwrap().clock.show_seconds);

        let invalid = settings.update(Message::Watched(Err("invalid edit".into())));
        assert!(invalid.apply.is_none());
        assert!(settings.current.clock.show_seconds);
        assert!(!settings.startup_message.is_empty());

        let recovered = settings.update(Message::Watched(Ok(Some(Arc::new(Config::default())))));
        assert!(!recovered.apply.unwrap().clock.show_seconds);
        assert!(settings.startup_message.is_empty());
    }
}
