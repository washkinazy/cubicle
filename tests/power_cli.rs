use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

use rustix::fs::{CWD, FileType, Mode, mknodat};

const SHOW: &str = "--user show --property=Type --value -- test-lock.service";
const START: &str = "--user start -- test-lock.service";
const IS_ACTIVE: &str = "--user is-active --quiet -- test-lock.service";

fn executable(path: &Path, script: &str) {
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

struct Fixture {
    dir: tempfile::TempDir,
    unit: &'static str,
}

impl Fixture {
    fn new(settings: &str, unit: &'static str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("config.yaml"), settings).unwrap();
        executable(
            &dir.path().join("systemctl"),
            r#"#!/bin/sh
printf '%s\n' "$*" >> "$TEST_SYSTEMCTL_CALLS" || exit 1
case "$*" in
    "--user show --property=Type --value -- $TEST_LOCK_UNIT")
        if [ "$TEST_FAILED_STEP" = show ]; then exit 1; fi
        if [ "$TEST_FAILED_STEP" = type ]; then
            printf '%s\n' simple
        else
            printf '%s\n' notify
        fi ;;
    "--user start -- $TEST_LOCK_UNIT") [ "$TEST_FAILED_STEP" != start ] ;;
    "--user is-active --quiet -- $TEST_LOCK_UNIT") [ "$TEST_FAILED_STEP" != active ] ;;
    suspend) [ "$TEST_FAILED_STEP" != suspend ] ;;
    *) exit 127 ;;
esac
"#,
        );
        Self { dir, unit }
    }

    fn command(&self, action: &str, failed_step: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cubicle"));
        let dir = self.dir.path();
        command
            .env_clear()
            .env("PATH", dir)
            .env("TEST_SYSTEMCTL_CALLS", dir.join("calls"))
            .env("TEST_FAILED_STEP", failed_step)
            .env("TEST_LOCK_UNIT", self.unit)
            .arg(action)
            .arg("--config")
            .arg(dir.join("config.yaml"));
        command
    }

    fn run(&self, command: &mut Command, expected_calls: &[&str]) -> bool {
        let calls = self.dir.path().join("calls");
        fs::write(&calls, "").unwrap();
        let output = command.output().unwrap();
        let calls = fs::read_to_string(calls).unwrap();
        assert_eq!(
            calls.lines().collect::<Vec<_>>(),
            expected_calls,
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.status.success()
    }
}

fn run_action(action: &str, failed_step: &str, expected_calls: &[&str]) -> bool {
    let fixture = Fixture::new(
        "lock_screen: {enabled: true}\nidle: {logind: {lock_unit: \"test-lock.service\"}}\n",
        "test-lock.service",
    );
    fixture.run(&mut fixture.command(action, failed_step), expected_calls)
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
fn explicit_external_lock_takes_precedence_over_the_built_in_locker() {
    let calls = [SHOW, START, IS_ACTIVE];
    assert!(run_action("lock", "", &calls));
    assert!(!run_action("lock", "active", &calls));
}

#[test]
fn built_in_suspend_requires_the_calling_compositors_lock() {
    let fixture = Fixture::new(
        "lock_screen: {enabled: true}\n",
        r"cubicle-lock@nested\x20display.service",
    );
    let dir = fixture.dir.path().canonicalize().unwrap();
    let display = "nested display";
    let socket = dir.join(display);
    // Systemd is mocked, so only the socket inode matters to this CLI test.
    mknodat(CWD, &socket, FileType::Socket, Mode::RUSR | Mode::WUSR, 0).unwrap();
    executable(
        &dir.join("systemd-escape"),
        r#"#!/bin/sh
[ "$#" = 4 ] && [ "$1" = --template ] && [ "$2" = cubicle-lock@.service ] &&
    [ "$3" = -- ] && [ "$4" = "$TEST_DISPLAY_PATH" ] || exit 1
printf '%s\n' "$TEST_LOCK_UNIT"
"#,
    );

    let show = format!("--user show --property=Type --value -- {}", fixture.unit);
    let start = format!("--user start -- {}", fixture.unit);
    let active = format!("--user is-active --quiet -- {}", fixture.unit);
    let ready = [show.as_str(), start.as_str(), active.as_str(), "suspend"];

    let mut valid = fixture.command("suspend", "");
    valid
        .env("WAYLAND_DISPLAY", display)
        .env("XDG_RUNTIME_DIR", &dir)
        .env("TEST_DISPLAY_PATH", &socket);
    assert!(fixture.run(&mut valid, &ready));

    let mut denied = fixture.command("suspend", "start");
    denied
        .env("WAYLAND_DISPLAY", &socket)
        .env("TEST_DISPLAY_PATH", &socket);
    assert!(!fixture.run(&mut denied, &ready[..2]));

    valid.env("WAYLAND_SOCKET", "4");
    assert!(!fixture.run(&mut valid, &[]));

    let regular_file = dir.join("not-a-socket");
    fs::write(&regular_file, "").unwrap();
    valid
        .env_remove("WAYLAND_SOCKET")
        .env("WAYLAND_DISPLAY", &regular_file);
    assert!(!fixture.run(&mut valid, &[]));
}

#[test]
fn foreground_locker_rejects_wayland_keyboard_tracing_before_pam() {
    let fixture = Fixture::new("lock_screen: {enabled: true}\n", "unused.service");
    let output = fixture
        .command("lock-screen", "")
        .env("WAYLAND_DEBUG", "client")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("unset WAYLAND_DEBUG"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
