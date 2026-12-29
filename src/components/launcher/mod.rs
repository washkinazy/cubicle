mod apps;
mod control;
mod files;
mod icons;
mod walk;

use std::{
    env, fmt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use iced::{
    Alignment, Border, Element, Length, Padding, Pixels, Subscription, Task, mouse,
    widget::{
        Column, column, container, image, mouse_area, operation, row, scrollable, text, text_input,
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
pub(crate) const WIDTH: u32 = 480;
pub(crate) const HEIGHT: u32 = 336;
const ROW_HEIGHT: f32 = 30.0;
const VISIBLE_ROWS: usize = 9;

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[repr(u8)]
pub(crate) enum Mode {
    #[default]
    Apps = 0,
    Actions = 1,
    Files = 2,
}

impl Mode {
    fn from_wire(mode: u8) -> Option<Self> {
        match mode {
            0 => Some(Self::Apps),
            1 => Some(Self::Actions),
            2 => Some(Self::Files),
            _ => None,
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::Apps => "Search apps…",
            Self::Actions => "Search Cubicle actions…",
            Self::Files => "Search files…",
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
    Open(Mode),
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
            Self::Open(_) => "Open",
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
    cancelled: Arc<AtomicBool>,
}

pub(crate) struct Launcher {
    actions: Vec<Action>,
    roots: Arc<Vec<PathBuf>>,
    scoped_launches: bool,
    open: bool,
    mode: Mode,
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
    pub fn new(config: &config::Config, scoped_launches: bool) -> Self {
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
            scoped_launches,
            open: false,
            mode: Mode::default(),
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
        Subscription::run(control::watch).map(Message::Open)
    }

    pub fn focus() -> Task<Message> {
        operation::focus("cubicle-launcher-query")
    }

    pub fn opened(&mut self, mode: Mode) -> Task<Message> {
        if self.open && self.mode == mode {
            return Self::focus();
        }
        let switching = self.open;
        self.open = true;
        self.mode = mode;
        self.clear();
        self.refresh_rows();
        let load = self.search();
        if switching {
            Task::batch([Self::focus(), scroll_top(), load])
        } else {
            load
        }
    }

    pub fn closed(&mut self) {
        self.open = false;
        self.clear();
    }

    fn clear(&mut self) {
        self.reset_search();
        self.query.clear();
        self.apps = None;
        self.rows.clear();
        self.pending_launch = None;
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
                Update::Task(self.search())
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
            Message::Query(query) => {
                self.query = query.chars().take(MAX_QUERY_CHARS).collect();
                self.failure = None;
                if self.mode == Mode::Files {
                    self.reset_search();
                }
                self.refresh_rows();
                Update::Task(Task::batch([scroll_top(), self.search()]))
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
                        y: Some(self.selected.saturating_sub(VISIBLE_ROWS - 1) as f32 * ROW_HEIGHT),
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

    fn search(&mut self) -> Task<Message> {
        if !self.open || self.worker.is_some() {
            return Task::none();
        }
        let query = self.query.trim().to_owned();
        let kind = self.mode;
        match kind {
            Mode::Actions => return Task::none(),
            Mode::Apps if self.apps.is_some() => return Task::none(),
            Mode::Files if query.chars().count() < 2 => return Task::none(),
            _ => {}
        }

        let generation = self.generation;
        let mut budget = SearchBudget::new();
        let cancelled = budget.cancelled.clone();
        self.worker = Some(RunningSearch {
            generation,
            cancelled,
        });
        let roots = self.roots.clone();
        Task::perform(
            async move {
                if kind == Mode::Files {
                    sleep(SEARCH_DEBOUNCE).await;
                }
                if budget.cancelled.load(Ordering::Relaxed) {
                    return Batch::Interrupted;
                }
                budget.deadline = Instant::now() + SEARCH_WINDOW;
                tokio::task::spawn_blocking(move || match kind {
                    Mode::Apps => Batch::Apps(apps::discover(&mut budget)),
                    Mode::Files => Batch::Files(files::search(&roots, &query, &mut budget)),
                    Mode::Actions => Batch::Interrupted,
                })
                .await
                .unwrap_or(Batch::Interrupted)
            },
            move |results| Message::Loaded(generation, Completion(results)),
        )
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
        Update::Task(Task::perform(
            launch(target, self.scoped_launches),
            move |status| Message::Launched(revision, status),
        ))
    }

    fn refresh_rows(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.selected = 0;
        let query = self.query.trim().to_lowercase();
        self.rows = match self.mode {
            Mode::Actions => self
                .actions
                .iter()
                .copied()
                .filter(|action| score(action.label(), "", &query).is_some())
                .map(Target::Action)
                .collect(),
            Mode::Apps => {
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
            Mode::Files => self.hits.iter().cloned().map(Target::File).collect(),
        };
    }

    pub fn view<'a>(&'a self, theme: &'a config::Theme) -> Element<'a, Message> {
        let search_size = fonts::standard_size(config::Fonts::BASE_SIZE);
        let search = text_input(self.mode.placeholder(), &self.query)
            .id("cubicle-launcher-query")
            .on_input(Message::Query)
            .on_submit(Message::Press {
                revision: self.revision,
                index: self.selected,
            })
            .padding([10, 12])
            .size(search_size)
            .line_height(Pixels((search_size.0 * 1.3).round()))
            .style(move |_, _| text_input::Style {
                background: style::color(theme.surface)
                    .scale_alpha(config::background_alpha(theme.transparency.panels))
                    .into(),
                border: Border::default(),
                icon: style::color(theme.muted),
                placeholder: style::color(theme.muted),
                value: style::color(theme.foreground),
                selection: style::color(theme.accent).scale_alpha(0.35),
            });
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
            let content: Element<'_, _> = if let Target::App(app) = target {
                let icon: Element<'_, _> = app.icon.as_ref().map_or_else(
                    || fonts::glyph(fonts::Icon::Launcher, "•", 15).into(),
                    |handle| image(handle.clone()).width(18).height(18).into(),
                );
                row![container(icon).center(18), label]
                    .spacing(8)
                    .align_y(Alignment::Center)
                    .into()
            } else {
                label.into()
            };
            let row = container(content)
                .padding([0, 12])
                .width(Length::Fill)
                .height(ROW_HEIGHT)
                .align_y(Alignment::Center)
                .clip(true)
                .style(move |_| {
                    if selected {
                        container::Style::default()
                            .background(style::color(theme.accent))
                            .color(style::color(theme.accent_foreground))
                    } else {
                        container::Style::default().color(style::color(theme.foreground))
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
        // Separate the field and selection so their edges do not share a
        // device pixel when rendered at a fractional output scale.
        let search = container(search).padding(Padding::default().bottom(3));
        let mut content = column![search].height(Length::Fill);
        let status = if let Some(failure) = self.failure {
            Some(failure)
        } else if self.pending_launch.is_some() {
            Some("Opening…")
        } else if self.mode == Mode::Files && self.query.trim().chars().count() < 2 {
            Some("Enter at least two characters.")
        } else if self.rows.is_empty() {
            Some(if self.worker.is_some() && self.mode != Mode::Actions {
                "Searching…"
            } else {
                "No matches"
            })
        } else {
            None
        };
        if let Some(status) = status {
            content = content
                .push(container(text(status).size(fonts::standard_size(13))).padding([6, 12]));
        }
        content = content.push(
            scrollable(list)
                .direction(scrollable::Direction::Vertical(
                    scrollable::Scrollbar::hidden(),
                ))
                .id("cubicle-launcher-results")
                .height(Length::Fill),
        );
        container(content)
            .padding(1)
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

fn launch_command(operation: &str, path: &Path, scoped: bool) -> Command {
    let mut command = if scoped {
        let mut command = Command::new("systemd-run");
        // A separate scope keeps Gio's descendants alive across UI restarts.
        command.args([
            "--user",
            "--scope",
            "--quiet",
            "--collect",
            "--expand-environment=no",
            "--description=Cubicle launcher",
            "--slice=app.slice",
            "--property=PartOf=graphical-session.target",
            "--",
            "gio",
        ]);
        command
    } else {
        Command::new("gio")
    };
    command.arg(operation).arg(path);
    command
}

async fn launch(target: Target, scoped: bool) -> Result<(), &'static str> {
    let result = tokio::task::spawn_blocking(move || match target {
        Target::App(app) => app.is_current().then_some(("launch", app.path)),
        Target::File(hit) => files::reopen(&hit).map(|path| ("open", path.to_owned())),
        Target::Action(_) => None,
    })
    .await
    .map_err(|_| "Could not verify the selection.")?;
    let (operation, path) = result.ok_or("The selection is no longer available.")?;
    let mut command = launch_command(operation, &path, scoped)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| {
            if scoped {
                "Could not start the systemd user scope."
            } else if error.kind() == std::io::ErrorKind::NotFound {
                "Install gio to launch apps and open files."
            } else {
                "Could not start gio."
            }
        })?;
    match timeout(Duration::from_secs(5), command.wait()).await {
        Ok(Ok(status)) if status.success() => Ok(()),
        _ if scoped => Err("Could not open the selection in a systemd user scope."),
        _ => Err("Could not open the selection."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_validated_targets_as_literal_arguments_in_both_launch_modes() {
        use std::ffi::OsStr;

        let path = Path::new("/tmp/a ${HOME} % path");
        for operation in ["launch", "open"] {
            let direct = launch_command(operation, path, false);
            let direct = direct.as_std();
            assert_eq!(direct.get_program(), "gio");
            assert_eq!(
                direct.get_args().collect::<Vec<_>>(),
                [OsStr::new(operation), path.as_os_str()],
            );

            let scoped = launch_command(operation, path, true);
            let scoped = scoped.as_std();
            assert_eq!(scoped.get_program(), "systemd-run");
            let args: Vec<_> = scoped.get_args().collect();
            let (options, target) = args.split_at(8);
            assert!(options.contains(&OsStr::new("--expand-environment=no")));
            assert!(options.contains(&OsStr::new("--property=PartOf=graphical-session.target")));
            assert_eq!(
                target,
                ["--", "gio", operation]
                    .map(OsStr::new)
                    .into_iter()
                    .chain([path.as_os_str()])
                    .collect::<Vec<_>>(),
            );
        }
    }

    #[test]
    fn opens_and_reopens_in_apps_and_starts_loading() {
        let mut launcher = Launcher::new(&config::Config::default(), false);
        drop(launcher.opened(Mode::Apps));
        assert_eq!(launcher.mode, Mode::Apps);
        let generation = launcher.worker.as_ref().unwrap().generation;
        launcher.update(Message::Loaded(
            generation,
            Completion(Batch::Apps(Vec::new())),
        ));
        drop(launcher.opened(Mode::Actions));

        launcher.closed();
        drop(launcher.opened(Mode::Apps));
        assert_eq!(launcher.mode, Mode::Apps);
        assert_ne!(launcher.worker.as_ref().unwrap().generation, generation);
    }

    #[test]
    fn mode_switch_starts_fresh_and_reopen_preserves_state() {
        let mut launcher = Launcher::new(&config::Config::default(), false);
        drop(launcher.opened(Mode::Files));
        launcher.update(Message::Query("budget".into()));
        let revision = launcher.revision;
        let generation = launcher.generation;
        let cancelled = launcher.worker.as_ref().unwrap().cancelled.clone();

        drop(launcher.opened(Mode::Files));
        assert_eq!(launcher.query, "budget");
        assert_eq!(launcher.revision, revision);
        assert_eq!(launcher.generation, generation);
        assert!(!cancelled.load(Ordering::Relaxed));

        drop(launcher.opened(Mode::Actions));
        assert_eq!(launcher.mode, Mode::Actions);
        assert!(launcher.query.is_empty());
        assert!(!launcher.rows.is_empty());
        assert_eq!(launcher.selected, 0);
        assert_ne!(launcher.revision, revision);
        assert_ne!(launcher.generation, generation);
        assert!(cancelled.load(Ordering::Relaxed));

        launcher.update(Message::Loaded(generation, Completion(Batch::Interrupted)));
        assert!(launcher.failure.is_none());
        assert!(launcher.worker.is_none());
    }

    #[test]
    fn stale_index_cannot_activate_a_new_row() {
        let mut config = config::Config::default();
        config.clipboard.enabled = true;
        let mut launcher = Launcher::new(&config, false);
        drop(launcher.opened(Mode::Actions));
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
