mod app;
mod components;
mod compositor;
mod config;
mod doctor;
mod local_fd;
mod local_process;
mod local_time;
mod service;
mod ui;

use std::{env, ffi::OsString, path::PathBuf, process::ExitCode};

const HELP: &str = "\
Usage: cubicle [--config PATH] [COMMAND]

Commands:
  run           Launch the shell in the foreground (default)
  service ROLE  Run a managed Cubicle session process
  init          Install the example config and bundled themes without overwriting files
  check-config  Validate a config file
  doctor        Check session capabilities and dependencies
  notifications Open the running shell's notification history
  wallpaper     Open the running shell's wallpaper picker
  launcher [--actions | --files]  Search apps, Cubicle actions, or files
  session       Open the running shell's centered session menu
  night-light toggle  Pause or resume Night Light in the running shell
  idle toggle   Pause or resume idle timers until toggled again
  lock          Start the enabled lock screen and wait for confirmation
  lock-screen   Run Cubicle’s lock screen in the foreground
  suspend       Lock, then suspend the system

Options:
  --config PATH  Use this file instead of the default XDG config path
  --measure SECONDS  With doctor, sample Cubicle's CPU and context switches
  --pid PID      Select a Cubicle process for doctor --measure
  -h, --help     Show help
  -V, --version  Show version";

fn main() -> ExitCode {
    match run(env::args_os().skip(1)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("cubicle: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run(mut args: impl Iterator<Item = OsString>) -> config::Result<()> {
    let mut command = None;
    let mut path = None;
    let mut launcher_mode = None;
    let mut service_process = None;
    let mut measurement = doctor::Measurement::default();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("{HELP}");
                return Ok(());
            }
            Some("-V" | "--version") => {
                println!("cubicle {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            Some("--config") if path.is_none() => {
                path = Some(PathBuf::from(
                    args.next().ok_or("--config requires a path")?,
                ));
            }
            Some("--measure") if measurement.seconds.is_none() => {
                measurement.seconds = Some(doctor::parse_seconds(args.next().as_deref())?);
            }
            Some("--pid") if measurement.pid.is_none() => {
                measurement.pid = Some(doctor::parse_pid(args.next().as_deref())?);
            }
            Some(option @ ("--actions" | "--files"))
                if command.as_deref() == Some("launcher") && launcher_mode.is_none() =>
            {
                launcher_mode = Some(if option == "--actions" {
                    components::launcher::Mode::Actions
                } else {
                    components::launcher::Mode::Files
                });
            }
            Some("service") if command.is_none() => {
                let name = args.next().ok_or(
                    "service requires one of ui, session-policy, display-policy, notifications, clipboard",
                )?;
                service_process = name.to_str().and_then(service::Process::parse);
                if service_process.is_none() {
                    return Err(format!("unknown Cubicle service role {name:?}").into());
                }
                command = Some("service".into());
            }
            Some(name @ ("night-light" | "idle")) if command.is_none() => {
                match args.next().as_deref().and_then(std::ffi::OsStr::to_str) {
                    Some("toggle") => command = arg.into_string().ok(),
                    Some("-h" | "--help") => {
                        println!("Usage: cubicle {name} toggle");
                        return Ok(());
                    }
                    _ => {
                        return Err(
                            format!("{name} requires the toggle subcommand; see --help").into()
                        );
                    }
                }
            }
            Some(
                "run" | "init" | "check-config" | "doctor" | "notifications" | "wallpaper"
                | "launcher" | "lock" | "lock-screen" | "suspend" | "session",
            ) if command.is_none() => {
                command = arg.into_string().ok();
            }
            _ => return Err(format!("unexpected argument {:?}; see --help", arg).into()),
        }
    }
    if (measurement.seconds.is_some() || measurement.pid.is_some())
        && command.as_deref() != Some("doctor")
    {
        return Err("--measure and --pid are only supported by doctor".into());
    }
    use service::shortcuts::Command as Shortcut;
    let shortcut = match command.as_deref() {
        Some("notifications") => Some(Shortcut::NotificationHistory),
        Some("wallpaper") => Some(Shortcut::WallpaperPicker),
        Some("launcher") => Some(Shortcut::Launcher(launcher_mode.unwrap_or_default())),
        Some("session") => Some(Shortcut::SessionMenu),
        Some("idle") => Some(Shortcut::ToggleIdles),
        Some("night-light") => return components::night_light::toggle_from_session(),
        _ => None,
    };
    if let Some(shortcut) = shortcut {
        return service::shortcuts::run(shortcut);
    }
    let using_default_path = path.is_none();
    let path = path.map_or_else(config::default_path, Ok)?;
    config::validate_settings_path(&path)?;
    let wallpaper_path = config::wallpaper::path_for(&path)?;
    match command.as_deref().unwrap_or("run") {
        "init" => {
            config::initialize(&path)?;
            println!(
                "Configuration and bundled themes are available for {}",
                path.display()
            );
        }
        "check-config" => {
            config::load(&path, false)?;
            config::wallpaper::load(&wallpaper_path)?;
            println!("Valid config at {}", path.display());
        }
        "doctor" => doctor::run(&path, using_default_path, measurement)?,
        action @ ("lock" | "suspend") => {
            let config = config::load(&path, false)?;
            let action = if action == "lock" {
                config::IdleAction::Lock
            } else {
                config::IdleAction::Suspend
            };
            components::idle::run_power_action(&config, action)?;
        }
        "lock-screen" => {
            let config = config::load(&path, false)?;
            if !config.lock_screen.enabled {
                return Err(
                    "enable lock_screen.enabled before running Cubicle's lock screen".into(),
                );
            }
            let wallpaper = match config::wallpaper::load(&wallpaper_path) {
                Ok(settings) => settings.default_image(&wallpaper_path),
                Err(error) => {
                    eprintln!("cubicle: lock screen wallpaper unavailable: {error}");
                    None
                }
            };
            components::lock_screen::run(&config, wallpaper.as_deref())?;
        }
        "service" => service_process
            .expect("the parser resolved the service role")
            .run(
                config::load(&path, using_default_path)?,
                std::path::absolute(&path)?,
                std::path::absolute(wallpaper_path)?,
            )?,
        _ => app::run(
            config::load(&path, using_default_path)?,
            std::path::absolute(&path)?,
            std::path::absolute(wallpaper_path)?,
            false,
        )?,
    }
    Ok(())
}
