use std::{fs, process::Command};

const LOCKER: &str = "idle:\n  logind: {lock_unit: fixture-lock.service}\n";

fn check_config(contents: &str) -> std::process::Output {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config.yaml");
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
    let legacy =
        "idle: {rules: [{seconds: 300, command: [\"true\"], inhibit_when: [\"media\"]}]}\n";
    for config in [
        String::new(),
        legacy.to_owned(),
        "idle: {timers: {blank_seconds: 900}}\n".to_owned(),
        format!("{LOCKER}  timers:\n    suspend_seconds: 1800\n"),
        format!("{LOCKER}  timers:\n    lock_seconds: 60\n"),
        format!("{LOCKER}  timers:\n    lock_seconds: 60\n    blank_seconds: 90\n"),
        format!("{LOCKER}  timers:\n    lock_seconds: 90\n    blank_seconds: 60\n"),
        format!(
            "{LOCKER}  timers:\n    lock_seconds: 90\n    blank_seconds: 90\n    suspend_seconds: 90\n"
        ),
        format!("{LOCKER}  timers:\n    blank_seconds: 180\n    suspend_seconds: 60\n"),
        format!(
            "{LOCKER}  timers:\n    lock_seconds: 90\n    blank_seconds: 180\n    suspend_seconds: 60\n"
        ),
        "lock_screen: {enabled: true}\nidle: {timers: {lock_seconds: 60}}\n".to_owned(),
        format!(
            "{LOCKER}  timers:\n    blank_seconds: 900\n    lock_after_blank_seconds: 0\n    suspend_seconds: 900\n"
        ),
        format!(
            "{LOCKER}  timers:\n    blank_seconds: 900\n    lock_after_blank_seconds: 60\n    suspend_seconds: 1800\n    inhibit_when: ['fullscreen', 'game', 'playback', 'recording', 'media']\n  activity:\n    game_app_ids: ['fixture.game']\n  rules:\n    - {{seconds: 300, command: ['true'], inhibit_when: [media]}}\n"
        ),
        "lock_screen: {enabled: true}\nidle: {timers: {suspend_seconds: 1800, inhibit_when: []}}\n"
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
            "lock_screen: {enabled: false}\nidle: {timers: {suspend_seconds: 5}}\n".to_owned(),
            "lock_screen.enabled",
        ),
        (
            "lock_screen: {enabled: false}\nidle: {timers: {lock_seconds: 5}}\n".to_owned(),
            "lock_screen.enabled",
        ),
        (
            format!("{LOCKER}  timers:\n    lock_seconds: 0\n"),
            "lock_seconds must be in",
        ),
        (
            format!("{LOCKER}  timers:\n    lock_seconds: 86401\n"),
            "lock_seconds must be in",
        ),
        (
            format!(
                "{LOCKER}  timers:\n    blank_seconds: 60\n    lock_seconds: 90\n    lock_after_blank_seconds: 30\n"
            ),
            "cannot be used together",
        ),
        (
            format!("{LOCKER}  timers:\n    lock_after_blank_seconds: 0\n"),
            "requires idle.timers.blank_seconds",
        ),
        (
            format!(
                "{LOCKER}  timers:\n    blank_seconds: 10\n    lock_after_blank_seconds: 15\n    suspend_seconds: 24\n"
            ),
            "blank and lock deadlines",
        ),
        (
            "idle: {timers: {blank_seconds: 0}}\n".to_owned(),
            "blank_seconds",
        ),
        (
            "idle: {activity: {game_app_ids: [\"\"]}}\n".to_owned(),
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
