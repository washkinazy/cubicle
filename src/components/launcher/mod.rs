mod apps;
mod control;
mod files;
mod walk;

use std::{
    env, fmt,
    path::PathBuf,
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use iced::{
    Alignment, Element, Length, Subscription, Task, mouse,
    widget::{
        Column, button, column, container, mouse_area, operation, row, scrollable, space, text,
        text_input,
    },
};
use tokio::{
    process::Command,
    time::{sleep, timeout},
};

use crate::{
    config,
    ui::{fonts, style},
};

pub(crate) use control::open;

const MAX_VISITS: usize = 20_000;
const RESULT_LIMIT: usize = 40;
const SEARCH_WINDOW: Duration = Duration::from_millis(900);
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(130);
const MAX_QUERY_CHARS: usize = 256;
const ROW_HEIGHT: f32 = 43.0;

pub(super) struct SearchBudget {
    deadline: Instant,
    remaining: usize,
    cancelled: Arc<AtomicBool>,
}

impl SearchBudget {
    fn new() -> Self {
        Self {
            deadline: Instant::now() + SEARCH_WINDOW,
            remaining: MAX_VISITS,
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    fn take(&mut self) -> bool {
        if self.remaining == 0
            || Instant::now() >= self.deadline
            || self.cancelled.load(Ordering::Relaxed)
        {
            return false;
        }
        self.remaining -= 1;
        true
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Tab {
    Actions,
    #[default]
    Apps,
    Files,
}

impl Tab {
    fn label(self) -> &'static str {
        match self {
            Self::Actions => "Actions",
            Self::Apps => "Apps",
            Self::Files => "Files",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Action {
    ControlCenter,
    Wallpaper,
    Clipboard,
    Notifications,
    KeepAwake,
    NightLight,
}

impl Action {
    fn label(self) -> &'static str {
        match self {
            Self::ControlCenter => "Control Center",
            Self::Wallpaper => "Wallpaper",
            Self::Clipboard => "Clipboard history",
            Self::Notifications => "Notification history",
            Self::KeepAwake => "Toggle Keep Awake",
            Self::NightLight => "Toggle Night Light",
        }
    }
}

#[derive(Clone)]
enum Target {
    Action(Action),
    App(apps::DesktopApp),
    File(files::FileHit),
}

#[derive(Clone)]
pub(crate) struct Completion(Batch);

#[derive(Clone)]
enum Batch {
    Apps(Vec<apps::DesktopApp>),
    Files(Vec<files::FileHit>),
    Interrupted,
}

#[derive(Clone)]
pub(crate) enum Message {
    Open,
    Close,
    Tab(Tab),
    Query(String),
    Move(i8),
    Press { revision: u64, index: usize },
    Loaded(u64, Completion),
    Launched(u64, Result<(), &'static str>),
}

impl fmt::Debug for Message {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Queries, discovered filenames, and desktop data stay out of diagnostics.
        let kind = match self {
            Self::Open => "Open",
            Self::Close => "Close",
            Self::Tab(_) => "Tab",
            Self::Query(_) => "Query",
            Self::Move(_) => "Move",
            Self::Press { .. } => "Press",
            Self::Loaded(..) => "Loaded",
            Self::Launched(..) => "Launched",
        };
        formatter.write_str(kind)
    }
}

pub(crate) enum Update {
    None,
    Close,
    Task(Task<Message>),
    Action(Action),
}

struct RunningSearch {
    generation: u64,
    kind: Tab,
    cancelled: Arc<AtomicBool>,
}

pub(crate) struct Launcher {
    actions: Vec<Action>,
    roots: Arc<Vec<PathBuf>>,
    open: bool,
    tab: Tab,
    query: String,
    apps: Option<Vec<apps::DesktopApp>>,
    hits: Vec<files::FileHit>,
    rows: Vec<Target>,
    selected: usize,
    revision: u64,
    generation: u64,
    worker: Option<RunningSearch>,
    pending_launch: Option<u64>,
    failure: Option<&'static str>,
}

impl Launcher {
    pub fn new(config: &config::Config) -> Self {
        let mut actions = Vec::new();
        actions.extend(
            config
                .bar
                .layout
                .contains(config::BarItem::ControlCenter)
                .then_some(Action::ControlCenter),
        );
        actions.push(Action::Wallpaper);
        actions.extend(config.clipboard.enabled.then_some(Action::Clipboard));
        actions.extend(
            config
                .notifications
                .enabled
                .then_some(Action::Notifications),
        );
        actions.extend(config.idle.enabled.then_some(Action::KeepAwake));
        actions.extend(config.night_light.enabled.then_some(Action::NightLight));
        let mut roots = config.launcher.file_roots.clone();
        if roots.is_empty()
            && let Some(home) = env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        {
            roots.push(home);
        }
        Self {
            actions,
            roots: Arc::new(roots),
            open: false,
            tab: Tab::default(),
            query: String::new(),
            apps: None,
            hits: Vec::new(),
            rows: Vec::new(),
            selected: 0,
            revision: 0,
            generation: 0,
            worker: None,
            pending_launch: None,
            failure: None,
        }
    }

    pub fn subscription() -> Subscription<Message> {
        Subscription::run(control::watch).map(|()| Message::Open)
    }

    pub fn focus() -> Task<Message> {
        operation::focus("cubicle-launcher-query")
    }

    pub fn opened(&mut self) -> Task<Message> {
        self.open = true;
        self.refresh_rows();
        match self.search() {
            Update::Task(task) => task,
            _ => Task::none(),
        }
    }

    pub fn closed(&mut self) {
        self.open = false;
        self.reset_search();
        self.tab = Tab::default();
        self.query.clear();
        self.apps = None;
        self.rows.clear();
        self.pending_launch = None;
        self.failure = None;
    }

    pub fn update(&mut self, message: Message) -> Update {
        match message {
            Message::Loaded(generation, completion) => {
                if !self
                    .worker
                    .as_ref()
                    .is_some_and(|worker| worker.generation == generation)
                {
                    return Update::None;
                }
                self.worker = None;
                if generation == self.generation && self.open {
                    match completion.0 {
                        Batch::Apps(entries) => self.apps = Some(entries),
                        Batch::Files(entries) => self.hits = entries,
                        Batch::Interrupted => {
                            self.failure = Some("Search could not complete.");
                            return Update::None;
                        }
                    }
                    self.refresh_rows();
                    return Update::None;
                }
                self.search()
            }
            Message::Launched(revision, outcome) if self.pending_launch == Some(revision) => {
                self.pending_launch = None;
                match outcome {
                    Ok(()) => Update::Close,
                    Err(message) => {
                        self.failure = Some(message);
                        Update::None
                    }
                }
            }
            _ if !self.open => Update::None,
            Message::Tab(tab) if tab != self.tab => {
                self.tab = tab;
                self.reset_search();
                self.refresh_rows();
                let task = match self.search() {
                    Update::Task(task) => task,
                    _ => Task::none(),
                };
                Update::Task(Task::batch([Self::focus(), scroll_top(), task]))
            }
            Message::Query(query) => {
                self.query = query.chars().take(MAX_QUERY_CHARS).collect();
                self.failure = None;
                if self.tab == Tab::Files {
                    self.reset_search();
                }
                self.refresh_rows();
                let task = match self.search() {
                    Update::Task(task) => task,
                    _ => Task::none(),
                };
                Update::Task(Task::batch([scroll_top(), task]))
            }
            Message::Move(step) if !self.rows.is_empty() => {
                self.selected = self
                    .selected
                    .saturating_add_signed(isize::from(step))
                    .min(self.rows.len() - 1);
                Update::Task(operation::scroll_to(
                    "cubicle-launcher-results",
                    scrollable::AbsoluteOffset {
                        x: None,
                        y: Some(self.selected.saturating_sub(5) as f32 * ROW_HEIGHT),
                    },
                ))
            }
            Message::Press { revision, index } if revision == self.revision => self.select(index),
            _ => Update::None,
        }
    }

    fn reset_search(&mut self) {
        self.hits.clear();
        self.generation = self.generation.wrapping_add(1);
        if let Some(worker) = &self.worker {
            worker.cancelled.store(true, Ordering::Relaxed);
        }
        self.failure = None;
    }

    fn search(&mut self) -> Update {
        if !self.open || self.worker.is_some() {
            return Update::None;
        }
        let query = self.query.trim().to_owned();
        let kind = self.tab;
        match kind {
            Tab::Actions => return Update::None,
            Tab::Apps if self.apps.is_some() => return Update::None,
            Tab::Files if query.chars().count() < 2 => return Update::None,
            _ => {}
        }

        let generation = self.generation;
        let mut budget = SearchBudget::new();
        let cancelled = budget.cancelled.clone();
        self.worker = Some(RunningSearch {
            generation,
            kind,
            cancelled,
        });
        let roots = self.roots.clone();
        Update::Task(Task::perform(
            async move {
                if kind == Tab::Files {
                    sleep(SEARCH_DEBOUNCE).await;
                }
                if budget.cancelled.load(Ordering::Relaxed) {
                    return Batch::Interrupted;
                }
                budget.deadline = Instant::now() + SEARCH_WINDOW;
                tokio::task::spawn_blocking(move || match kind {
                    Tab::Apps => Batch::Apps(apps::discover(&mut budget)),
                    Tab::Files => Batch::Files(files::search(&roots, &query, &mut budget)),
                    Tab::Actions => Batch::Interrupted,
                })
                .await
                .unwrap_or(Batch::Interrupted)
            },
            move |results| Message::Loaded(generation, Completion(results)),
        ))
    }

    fn select(&mut self, index: usize) -> Update {
        if self.pending_launch.is_some() {
            return Update::None;
        }
        let Some(target) = self.rows.get(index).cloned() else {
            return Update::None;
        };
        if let Target::Action(action) = target {
            return Update::Action(action);
        }
        self.failure = None;
        let revision = self.revision;
        self.pending_launch = Some(revision);
        Update::Task(Task::perform(launch(target), move |status| {
            Message::Launched(revision, status)
        }))
    }

    fn refresh_rows(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.selected = 0;
        let query = self.query.trim().to_lowercase();
        self.rows = match self.tab {
            Tab::Actions => self
                .actions
                .iter()
                .copied()
                .filter(|action| score(action.label(), "", &query).is_some())
                .map(Target::Action)
                .collect(),
            Tab::Apps => {
                let mut matches: Vec<_> = self
                    .apps
                    .iter()
                    .flatten()
                    .filter_map(|app| {
                        score(&app.name, &app.keywords, &query).map(|rank| (rank, app))
                    })
                    .collect();
                matches.sort_unstable_by(|(order_a, app_a), (order_b, app_b)| {
                    (order_a, &app_a.name, &app_a.path).cmp(&(order_b, &app_b.name, &app_b.path))
                });
                matches
                    .into_iter()
                    .take(RESULT_LIMIT)
                    .map(|(_, app)| Target::App(app.clone()))
                    .collect()
            }
            Tab::Files => self.hits.iter().cloned().map(Target::File).collect(),
        };
    }

    pub fn view<'a>(&'a self, theme: &'a config::Theme) -> Element<'a, Message> {
        let dismiss = button("Close")
            .style(style::control(theme, false))
            .on_press(Message::Close);
        let title = row![
            text("Launcher").size(fonts::standard_size(23)),
            space::horizontal(),
            dismiss
        ]
        .align_y(Alignment::Center);
        let tabs = row([Tab::Actions, Tab::Apps, Tab::Files]
            .into_iter()
            .map(|tab| {
                button(text(tab.label()))
                    .padding([5, 12])
                    .style(style::control(theme, self.tab == tab))
                    .on_press(Message::Tab(tab))
                    .into()
            }))
        .spacing(8);
        let placeholder = match self.tab {
            Tab::Actions => "Find a Cubicle action",
            Tab::Apps => "Find an app",
            Tab::Files => "Search file names",
        };
        let search = text_input(placeholder, &self.query)
            .id("cubicle-launcher-query")
            .on_input(Message::Query)
            .on_submit(Message::Press {
                revision: self.revision,
                index: self.selected,
            })
            .padding(9);
        let list = Column::with_children(self.rows.iter().enumerate().map(|(index, target)| {
            let label = match target {
                Target::Action(action) => action.label().to_owned(),
                Target::App(app) => app.name.clone(),
                Target::File(hit) => hit
                    .path
                    .strip_prefix(&hit.root)
                    .unwrap_or(&hit.path)
                    .to_string_lossy()
                    .chars()
                    .map(|ch| if ch.is_control() { ' ' } else { ch })
                    .take(180)
                    .collect(),
            };
            let selected = self.selected == index;
            let label = if matches!(target, Target::File(_)) {
                text(label)
                    .font(fonts::monospace())
                    .size(fonts::monospace_size(14))
            } else {
                text(label).size(fonts::standard_size(14))
            };
            let row = container(label)
                .padding([4, 10])
                .width(Length::Fill)
                .height(ROW_HEIGHT)
                .align_y(Alignment::Center)
                .clip(true)
                .style(move |_| {
                    if selected {
                        style::card(theme)
                            .background(style::color(theme.accent))
                            .color(style::color(theme.accent_foreground))
                    } else {
                        style::card(theme)
                    }
                });
            let control = mouse_area(row).interaction(mouse::Interaction::Pointer);
            if self.pending_launch.is_none() {
                control
                    .on_press(Message::Press {
                        revision: self.revision,
                        index,
                    })
                    .into()
            } else {
                control.into()
            }
        }));
        let mut content = column![title, tabs, search]
            .spacing(10)
            .height(Length::Fill);
        if let Some(failure) = self.failure {
            content = content.push(text(failure).size(fonts::standard_size(13)));
        } else if self.pending_launch.is_some() {
            content = content.push(text("Opening…").size(fonts::standard_size(13)));
        } else if self.tab == Tab::Files && self.query.trim().chars().count() < 2 {
            content =
                content.push(text("Enter at least two characters.").size(fonts::standard_size(13)));
        } else if self.rows.is_empty() {
            let message = if self
                .worker
                .as_ref()
                .is_some_and(|worker| worker.kind == self.tab)
            {
                "Searching…"
            } else {
                "No matches"
            };
            content = content.push(text(message).size(fonts::standard_size(13)));
        }
        content = content.push(
            scrollable(list)
                .direction(style::panel_scrollbar())
                .style(style::panel_scroll(theme))
                .id("cubicle-launcher-results")
                .height(Length::Fill),
        );
        container(content)
            .padding(16)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| style::panel_backdrop(theme))
            .into()
    }
}

fn scroll_top() -> Task<Message> {
    operation::snap_to(
        "cubicle-launcher-results",
        scrollable::RelativeOffset::START,
    )
}

fn score(name: &str, keywords: &str, query: &str) -> Option<u8> {
    let name = name.to_lowercase();
    if name == query {
        Some(0)
    } else if name.starts_with(query) {
        Some(1)
    } else if name.contains(query) {
        Some(2)
    } else if keywords.to_lowercase().contains(query) {
        Some(3)
    } else {
        None
    }
}

async fn launch(target: Target) -> Result<(), &'static str> {
    let result = tokio::task::spawn_blocking(move || match target {
        Target::App(app) => app.is_current().then_some(("launch", app.path)),
        Target::File(hit) => files::reopen(&hit).map(|path| ("open", path.to_owned())),
        Target::Action(_) => None,
    })
    .await
    .map_err(|_| "Could not verify the selection.")?;
    let (operation, path) = result.ok_or("The selection is no longer available.")?;
    let command = Command::new("gio")
        .arg(operation)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                "Install gio to launch apps and open files."
            } else {
                "Could not start gio."
            }
        })?;
    let mut command = command;
    match timeout(Duration::from_secs(5), command.wait()).await {
        Ok(Ok(status)) if status.success() => Ok(()),
        _ => Err("Could not open the selection."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_and_reopens_in_apps_and_starts_loading() {
        let mut launcher = Launcher::new(&config::Config::default());
        drop(launcher.opened());
        assert_eq!(launcher.tab, Tab::Apps);
        let generation = launcher.worker.as_ref().unwrap().generation;
        launcher.update(Message::Loaded(
            generation,
            Completion(Batch::Apps(Vec::new())),
        ));
        launcher.update(Message::Tab(Tab::Actions));

        launcher.closed();
        drop(launcher.opened());
        assert_eq!(launcher.tab, Tab::Apps);
        assert_eq!(launcher.worker.as_ref().unwrap().kind, Tab::Apps);
    }

    #[test]
    fn stale_index_cannot_activate_a_new_row() {
        let mut config = config::Config::default();
        config.clipboard.enabled = true;
        let mut launcher = Launcher::new(&config);
        drop(launcher.opened());
        launcher.update(Message::Tab(Tab::Actions));
        let previous = launcher.revision;
        launcher.update(Message::Query("clipboard".into()));
        assert!(matches!(
            launcher.update(Message::Press {
                revision: previous,
                index: 0
            }),
            Update::None
        ));
        assert!(matches!(
            launcher.update(Message::Press {
                revision: launcher.revision,
                index: 0
            }),
            Update::Action(Action::Clipboard)
        ));
    }
}
