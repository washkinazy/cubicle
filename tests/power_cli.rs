use std::{fs, os::unix::fs::PermissionsExt, process::Command};

const SHOW: &str = "--user show --property=Type --value -- test-lock.service";
const START: &str = "--user start -- test-lock.service";
const IS_ACTIVE: &str = "--user is-active --quiet -- test-lock.service";

fn run_action(action: &str, failed_step: &str, expected_calls: &[&str]) -> bool {
    let dir = tempfile::tempdir().unwrap();
    let fake_systemctl = dir.path().join("systemctl");
    let calls = dir.path().join("calls");
    let config = dir.path().join("config.toml");
    fs::write(&config, "[idle.logind]\nlock_unit = 'test-lock.service'\n").unwrap();
    fs::write(
        &fake_systemctl,
        r#"#!/bin/sh
printf '%s\n' "$*" >> "$TEST_SYSTEMCTL_CALLS" || exit 1
case "$*" in
    '--user show --property=Type --value -- test-lock.service')
        if [ "$TEST_FAILED_STEP" = show ]; then exit 1; fi
        if [ "$TEST_FAILED_STEP" = type ]; then
            printf '%s\n' simple
        else
            printf '%s\n' notify
        fi ;;
    '--user start -- test-lock.service') [ "$TEST_FAILED_STEP" != start ] ;;
    '--user is-active --quiet -- test-lock.service') [ "$TEST_FAILED_STEP" != active ] ;;
    suspend) [ "$TEST_FAILED_STEP" != suspend ] ;;
    *) exit 127 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&fake_systemctl, fs::Permissions::from_mode(0o700)).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_cubicle"))
        .env_clear()
        .env("PATH", dir.path())
        .env("TEST_SYSTEMCTL_CALLS", &calls)
        .env("TEST_FAILED_STEP", failed_step)
        .arg(action)
        .arg("--config")
        .arg(config)
        .output()
        .unwrap();
    let calls = fs::read_to_string(calls).unwrap();
    assert_eq!(calls.lines().collect::<Vec<_>>(), expected_calls);
    output.status.success()
}

#[test]
fn suspend_only_reaches_systemctl_after_lock_readiness() {
    for (step, calls) in [
        ("show", &[SHOW][..]),
        ("type", &[SHOW][..]),
        ("start", &[SHOW, START][..]),
        ("active", &[SHOW, START, IS_ACTIVE][..]),
    ] {
        assert!(!run_action("suspend", step, calls), "{step}");
    }

    let ready = [SHOW, START, IS_ACTIVE, "suspend"];
    assert!(run_action("suspend", "", &ready));
    assert!(!run_action("suspend", "suspend", &ready));
}

#[test]
fn explicit_lock_confirms_readiness_without_suspending() {
    let calls = [SHOW, START, IS_ACTIVE];
    assert!(run_action("lock", "", &calls));
    assert!(!run_action("lock", "active", &calls));
}
