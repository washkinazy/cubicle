use std::{fs, process::Command};

const LOCKER: &str = "[idle.logind]\nlock_unit = 'fixture-lock.service'\n";

fn check_config(contents: &str) -> std::process::Output {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config.toml");
    fs::write(&path, contents).unwrap();
    Command::new(env!("CARGO_BIN_EXE_cubicle"))
        .arg("--config")
        .arg(path)
        .arg("check-config")
        .output()
        .unwrap()
}

#[test]
fn validates_independent_stages_and_existing_rules() {
    let legacy = "[[idle.rules]]\nseconds = 300\ncommand = ['true']\ninhibit_when = ['media']\n";
    for config in [
        String::new(),
        legacy.to_owned(),
        "[idle.timers]\nblank_seconds = 900\n".to_owned(),
        format!("{LOCKER}[idle.timers]\nsuspend_seconds = 1800\n"),
        format!("{LOCKER}[idle.timers]\nlock_seconds = 60\n"),
        format!("{LOCKER}[idle.timers]\nlock_seconds = 60\nblank_seconds = 90\n"),
        format!("{LOCKER}[idle.timers]\nlock_seconds = 90\nblank_seconds = 60\n"),
        format!(
            "{LOCKER}[idle.timers]\nlock_seconds = 90\nblank_seconds = 90\nsuspend_seconds = 90\n"
        ),
        format!("{LOCKER}[idle.timers]\nblank_seconds = 180\nsuspend_seconds = 60\n"),
        format!(
            "{LOCKER}[idle.timers]\nlock_seconds = 90\nblank_seconds = 180\nsuspend_seconds = 60\n"
        ),
        "[lock_screen]\nenabled = true\n[idle.timers]\nlock_seconds = 60\n".to_owned(),
        format!(
            "{LOCKER}[idle.timers]\nblank_seconds = 900\nlock_after_blank_seconds = 0\nsuspend_seconds = 900\n"
        ),
        format!(
            "{LOCKER}[idle.timers]\nblank_seconds = 900\nlock_after_blank_seconds = 60\nsuspend_seconds = 1800\n\
             inhibit_when = ['fullscreen', 'game', 'playback', 'recording', 'media']\n\
             [idle.activity]\ngame_app_ids = ['fixture.game']\n{legacy}"
        ),
        "[lock_screen]\nenabled = true\n[idle.timers]\nsuspend_seconds = 1800\ninhibit_when = []\n"
            .to_owned(),
    ] {
        let output = check_config(&config);
        assert!(
            output.status.success(),
            "{config}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn rejects_unavailable_locker_conflicting_lock_modes_and_invalid_deadlines() {
    for (config, message) in [
        (
            "[lock_screen]\nenabled = false\n[idle.timers]\nsuspend_seconds = 5\n".to_owned(),
            "lock_screen.enabled",
        ),
        (
            "[lock_screen]\nenabled = false\n[idle.timers]\nlock_seconds = 5\n".to_owned(),
            "lock_screen.enabled",
        ),
        (
            format!("{LOCKER}[idle.timers]\nlock_seconds = 0\n"),
            "lock_seconds must be in",
        ),
        (
            format!("{LOCKER}[idle.timers]\nlock_seconds = 86401\n"),
            "lock_seconds must be in",
        ),
        (
            format!(
                "{LOCKER}[idle.timers]\nblank_seconds = 60\nlock_seconds = 90\nlock_after_blank_seconds = 30\n"
            ),
            "cannot be used together",
        ),
        (
            format!("{LOCKER}[idle.timers]\nlock_after_blank_seconds = 0\n"),
            "requires idle.timers.blank_seconds",
        ),
        (
            format!(
                "{LOCKER}[idle.timers]\nblank_seconds = 10\nlock_after_blank_seconds = 15\nsuspend_seconds = 24\n"
            ),
            "blank and lock deadlines",
        ),
        (
            "[idle.timers]\nblank_seconds = 0\n".to_owned(),
            "blank_seconds",
        ),
        (
            "[idle.activity]\ngame_app_ids = ['']\n".to_owned(),
            "game_app_ids",
        ),
    ] {
        let output = check_config(&config);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && stderr.contains(message),
            "{config}\n{stderr}"
        );
    }
}
