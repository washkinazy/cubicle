mod diff;
mod file;
mod visual;

use std::{collections::BTreeMap, fmt, path::PathBuf, sync::Arc, time::Duration};

use iced::{
    Background, Element, Font, Length, Subscription, Task, task,
    widget::{Row, button, column, container, row, scrollable, text, text_editor, text_input},
};

use crate::{
    config::{self, AccentSource, Config, Position, Rgb, Theme},
    ui::style,
};

use visual::{Field, Page};

#[derive(Debug, Clone, Copy)]
pub(crate) enum Choice {
    Seconds,
    TwentyFourHour,
    Osd,
    Workspaces,
    Clock,
    Tray,
    ReserveSpace,
}

impl Choice {
    const ALL: [Self; 7] = [
        Self::Workspaces,
        Self::Clock,
        Self::Tray,
        Self::ReserveSpace,
        Self::Seconds,
        Self::TwentyFourHour,
        Self::Osd,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Seconds => "Clock seconds",
            Self::TwentyFourHour => "24-hour clock",
            Self::Osd => "OSD",
            Self::Workspaces => "Workspaces",
            Self::Clock => "Clock",
            Self::Tray => "Tray",
            Self::ReserveSpace => "Reserve bar space",
        }
    }

    fn key(self) -> (&'static str, &'static str) {
        match self {
            Self::Seconds => ("clock", "show_seconds"),
            Self::TwentyFourHour => ("clock", "use_24_hour"),
            Self::Osd => ("osd", "enabled"),
            Self::Workspaces => ("modules", "workspaces"),
            Self::Clock => ("modules", "clock"),
            Self::Tray => ("modules", "tray"),
            Self::ReserveSpace => ("bar", "reserve_space"),
        }
    }

    fn value(self, config: &Config) -> bool {
        match self {
            Self::Seconds => config.clock.show_seconds,
            Self::TwentyFourHour => config.clock.use_24_hour,
            Self::Osd => config.osd.enabled,
            Self::Workspaces => config.modules.workspaces,
            Self::Clock => config.modules.clock,
            Self::Tray => config.modules.tray,
            Self::ReserveSpace => config.bar.reserve_space,
        }
    }
}

#[derive(Clone)]
pub(crate) enum Message {
    Loaded(Result<DraftSource, String>),
    Edited(text_editor::Action),
    Toggle(Choice),
    Page(Page),
    Search(String),
    FieldInput(Field, String),
    ApplyField(Field),
    AccentSource(AccentSource),
    BarPosition(Position),
    Changed(Option<Field>, Result<(String, Arc<Config>), String>),
    Preview(u64, Result<Arc<Config>, String>),
    Diff(u64, Result<String, String>),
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
    preview_valid: bool,
    preview_job: Option<task::Handle>,
    revision: u64,
    page: Page,
    query: String,
    fields: BTreeMap<Field, String>,
    diff: Option<String>,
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
            preview_valid: false,
            preview_job: None,
            revision: 0,
            page: Page::default(),
            query: String::new(),
            fields: BTreeMap::new(),
            diff: None,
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
        if self.has_draft() || self.busy {
            Task::none()
        } else {
            self.reload()
        }
    }

    pub(crate) fn draft(&self) -> &Config {
        self.preview.as_deref().unwrap_or(&self.current)
    }

    fn has_draft(&self) -> bool {
        self.dirty || !self.fields.is_empty()
    }

    fn invalidate_preview(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        if let Some(handle) = self.preview_job.take() {
            handle.abort();
        }
        self.diff = None;
    }

    fn preview_draft(&mut self, draft: String) -> Task<Message> {
        let revision = self.revision;
        let (task, handle) = Task::perform(
            async move {
                tokio::time::sleep(Duration::from_millis(220)).await;
                worker(move || file::validate(&draft).map(Arc::new)).await
            },
            move |result| Message::Preview(revision, result),
        )
        .abortable();
        self.preview_job = Some(handle);
        task
    }

    fn load_diff(&mut self) -> Task<Message> {
        if self.page != Page::Changes || !self.loaded {
            return Task::none();
        }
        self.diff = None;
        let revision = self.revision;
        let before = self.source.clone().unwrap_or_default();
        let after = self.editor.text();
        Task::perform(
            worker(move || Ok(diff::changes(&before, &after))),
            move |result| Message::Diff(revision, result),
        )
    }

    fn change(
        &mut self,
        field: Option<Field>,
        edit: impl FnOnce(&str) -> Result<(String, Arc<Config>), String> + Send + 'static,
    ) -> Task<Message> {
        self.busy = true;
        let draft = self.editor.text();
        Task::perform(worker(move || edit(&draft)), move |result| {
            Message::Changed(field, result)
        })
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
                        self.invalidate_preview();
                        self.fields.clear();
                        self.preview_valid = preview.is_some();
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
                        result.task = self.load_diff();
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
                            self.dirty = self.source.as_deref().unwrap_or(config::EXAMPLE) != new;
                            self.preview_valid = false;
                            self.status = None;
                            self.invalidate_preview();
                            result.task = self.preview_draft(new);
                        }
                    }
                } else {
                    self.editor.perform(action);
                }
            }
            Message::Reload if !self.busy => result.task = self.reload(),
            Message::Page(page) => {
                if self.page != page {
                    self.page = page;
                    self.query.clear();
                    result.task = self.load_diff();
                }
            }
            Message::Search(query) if query.len() <= 512 => self.query = query,
            Message::FieldInput(field, text) if self.loaded && !self.busy && text.len() <= 512 => {
                if text == field.value(self.draft()) {
                    self.fields.remove(&field);
                } else {
                    self.fields.insert(field, text);
                }
            }
            Message::ApplyField(field) if self.loaded && !self.busy => {
                if let Some(input) = self.fields.get(&field).cloned() {
                    let (section, key) = field.key();
                    result.task = self.change(Some(field), move |draft| {
                        patch(draft, section, key, field.toml_value(&input)?)
                    });
                }
            }
            Message::Toggle(choice) if self.loaded && !self.busy => {
                result.task = self.change(None, move |draft| toggle(draft, choice));
            }
            Message::AccentSource(source) if self.loaded && !self.busy => {
                let value = match source {
                    AccentSource::Configured => "configured",
                    AccentSource::Wallpaper => "wallpaper",
                };
                result.task = self.change(None, move |draft| {
                    patch(draft, "theme", "accent_source", Some(value.into()))
                });
            }
            Message::BarPosition(position) if self.loaded && !self.busy => {
                let value = match position {
                    Position::Top => "top",
                    Position::Bottom => "bottom",
                };
                result.task = self.change(None, move |draft| {
                    patch(draft, "bar", "position", Some(value.into()))
                });
            }
            Message::Changed(field, changed) => {
                self.busy = false;
                match changed {
                    Ok((draft, preview)) => {
                        self.invalidate_preview();
                        if let Some(field) = field {
                            self.fields.remove(&field);
                        }
                        self.editor = text_editor::Content::with_text(&draft);
                        self.preview = Some(preview);
                        self.preview_valid = true;
                        self.dirty = self.source.as_deref().unwrap_or(config::EXAMPLE) != draft;
                        self.status = Some("Draft updated. Save to apply it.".into());
                        result.task = self.load_diff();
                    }
                    Err(error) => self.status = Some(error),
                }
            }
            Message::Preview(revision, outcome) if revision == self.revision => {
                self.preview_job = None;
                self.preview_valid = outcome.is_ok();
                if let Ok(config) = outcome {
                    self.preview = Some(config);
                }
            }
            Message::Diff(revision, outcome) if revision == self.revision => {
                self.diff = Some(outcome.unwrap_or_else(|error| error));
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
                        self.preview_valid = true;
                        self.status = Some("Configuration is valid.".into());
                    }
                    Err(error) => self.status = Some(error),
                }
            }
            Message::Save
                if self.loaded
                    && !self.busy
                    && self.fields.is_empty()
                    && (self.dirty || self.source.is_none()) =>
            {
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
                        self.invalidate_preview();
                        self.preview = Some(config);
                        self.preview_valid = true;
                        self.status = Some("Saved configuration.".into());
                        result.task = self.load_diff();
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

    pub fn view<'a>(&'a self, theme: &'a Theme, sample: Option<Rgb>) -> Element<'a, Message> {
        let heading = row![
            text("Settings").size(22).width(Length::Fill),
            button("Close")
                .style(style::control(theme, false))
                .on_press(Message::Close)
        ]
        .align_y(iced::Alignment::Center);
        let active = self.loaded && !self.busy;
        let pages = Row::with_children(Page::ALL.map(|page| {
            button(page.label())
                .style(style::control(theme, page == self.page))
                .on_press(Message::Page(page))
                .into()
        }))
        .spacing(6);
        let body: Element<'_, Message> = match self.page {
            Page::Appearance | Page::Bar => column![
                text_input("Search appearance and bar settings", &self.query)
                    .style(style::input(theme))
                    .on_input(Message::Search),
                visual::fields(self, theme, sample, active),
            ]
            .spacing(8)
            .height(Length::Fill)
            .into(),
            Page::Toml => {
                let editor = text_editor(&self.editor)
                    .font(Font::MONOSPACE)
                    .size(15)
                    .height(Length::Fill)
                    .style(move |base, status| {
                        let mut appearance = text_editor::default(base, status);
                        appearance.background = Background::Color(style::color(theme.background));
                        appearance.value = style::color(theme.foreground);
                        appearance.selection = style::selection(theme);
                        appearance
                    })
                    .on_action(Message::Edited);
                column![editor].height(Length::Fill).into()
            }
            Page::Changes => {
                let note = if self.loaded {
                    "Comparing the draft with the loaded file…"
                } else {
                    "Waiting for the configuration file."
                };
                scrollable(
                    text(self.diff.as_deref().unwrap_or(note))
                        .font(Font::MONOSPACE)
                        .size(13),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
            }
        };
        let actions = row![
            button(if self.has_draft() {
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
                    (active && self.fields.is_empty() && (self.dirty || self.source.is_none()))
                        .then_some(Message::Save)
                ),
        ]
        .spacing(8);
        let mut content = column![heading, pages, body, actions]
            .height(Length::Fill)
            .spacing(9);
        if !self.fields.is_empty() {
            content = content.push(text("Set edited fields before saving the draft.").size(13));
        }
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
    patch(
        input,
        section,
        key,
        Some(toml_edit::Value::from(!choice.value(&config))),
    )
}

fn patch(
    input: &str,
    section: &str,
    key: &str,
    value: Option<toml_edit::Value>,
) -> Result<(String, Arc<Config>), String> {
    let mut document: toml_edit::DocumentMut = input
        .parse()
        .map_err(|error: toml_edit::TomlError| error.to_string())?;
    let item = document
        .entry(section)
        .or_insert(toml_edit::Item::Table(toml_edit::Table::new()));
    let table = item
        .as_table_like_mut()
        .ok_or_else(|| format!("{section} must be a TOML table."))?;
    if let Some(mut value) = value {
        if let Some(previous) = table.get(key).and_then(toml_edit::Item::as_value) {
            *value.decor_mut() = previous.decor().clone();
        }
        table.insert(key, toml_edit::Item::Value(value));
    } else {
        table.remove(key);
    }
    let text = document.to_string();
    let config = Arc::new(file::validate(&text)?);
    Ok((text, config))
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
    fn settings_fields_patch_one_leaf_and_keep_existing_comment_and_inline_table() {
        let source = "# user preferences\nbar = { height = 38, padding = 8 } # dock\n[theme]\naccent = \"#88C0D0\" # my color\n";
        let (draft, preview) = patch(
            source,
            "bar",
            "padding",
            Field::Padding.toml_value("9").unwrap(),
        )
        .unwrap();
        assert_eq!(preview.bar.padding, 9);
        assert!(draft.contains("height = 38"));
        assert!(draft.contains("# dock"));
        assert!(draft.contains("# my color"));

        let (draft, preview) = patch(
            &draft,
            "theme",
            "accent",
            Field::Accent.toml_value("#C77840").unwrap(),
        )
        .unwrap();
        assert_eq!(preview.theme.accent, Rgb(199, 120, 64));
        assert!(draft.contains("accent = \"#C77840\" # my color"));
        assert!(
            patch(
                &draft,
                "bar",
                "height",
                Field::Height.toml_value("99999").unwrap()
            )
            .is_err()
        );
    }

    #[test]
    fn editor_change_preview_does_not_modify_running_settings() {
        let mut settings = Settings::new(PathBuf::from("unused.toml"), Config::default());
        let theme = config::parse("[theme]\naccent_source = \"wallpaper\"").unwrap();
        let update = settings.update(Message::Preview(0, Ok(Arc::new(theme))));
        assert!(update.apply.is_none());
        assert_eq!(
            settings.draft().theme.accent_source,
            AccentSource::Wallpaper
        );
        assert_eq!(
            settings.current.theme.accent_source,
            AccentSource::Configured
        );
        settings.invalidate_preview();
        let invalid = settings.update(Message::Preview(1, Err("draft invalid".into())));
        assert!(invalid.apply.is_none());
        assert_eq!(
            settings.draft().theme.accent_source,
            AccentSource::Wallpaper
        );
        settings.update(Message::Preview(0, Ok(Arc::new(Config::default()))));
        assert_eq!(
            settings.draft().theme.accent_source,
            AccentSource::Wallpaper
        );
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
