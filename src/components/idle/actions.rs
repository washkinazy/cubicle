use std::process::Stdio;

use tokio::{process::Command, sync::watch};

use crate::config::{IdleAction, IdleLogind, IdleRule};

use super::logind;

#[derive(Clone, Copy, Default)]
pub(super) struct Desired {
    revision: u64,
    idle: bool,
}

pub(super) fn set_idle(sender: &watch::Sender<Desired>, idle: bool) {
    sender.send_if_modified(|state| {
        if state.idle == idle {
            return false;
        }
        state.idle = idle;
        state.revision = state.revision.wrapping_add(1);
        true
    });
}

pub(super) async fn run(
    rule: IdleRule,
    locker: Option<IdleLogind>,
    mut signal: watch::Receiver<Desired>,
) {
    loop {
        let state = *signal.borrow_and_update();
        if !state.idle {
            if signal.changed().await.is_err() {
                return;
            }
            continue;
        }

        let started = match (rule.action, locker.as_ref()) {
            (Some(action), Some(locker)) => run_power_action(action, locker, state, &signal).await,
            (None, _) => run_command(&rule.command, "timeout").await,
            (Some(_), None) => false,
        };
        // A newer revision includes a return to activity even if there has already
        // been another idle event while the command was running.
        while signal.borrow().revision == state.revision {
            if signal.changed().await.is_err() {
                return;
            }
        }
        if started {
            run_command(&rule.resume, "resume").await;
        }
    }
}

async fn run_power_action(
    action: IdleAction,
    locker: &IdleLogind,
    idle: Desired,
    signal: &watch::Receiver<Desired>,
) -> bool {
    if let Err(error) = logind::lock(locker).await {
        eprintln!("cubicle: idle {action:?} cancelled: {error}");
        return false;
    }
    if signal.has_changed().is_err() || signal.borrow().revision != idle.revision {
        return false;
    }
    if action == IdleAction::Suspend
        && let Err(error) = logind::request_suspend().await
    {
        eprintln!("cubicle: idle suspend failed: {error}");
        return false;
    }
    true
}

async fn run_command(argv: &[String], phase: &str) -> bool {
    let Some((executable, args)) = argv.split_first() else {
        return false;
    };
    let process = Command::new(executable)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let mut process = match process {
        Ok(process) => process,
        Err(error) => {
            eprintln!("cubicle: idle {phase} command {executable:?} could not start: {error}");
            return false;
        }
    };
    match process.wait().await {
        Ok(status) if status.success() => {}
        Ok(status) => {
            eprintln!("cubicle: idle {phase} command {executable:?} exited with {status}")
        }
        Err(error) => eprintln!("cubicle: idle {phase} command {executable:?} failed: {error}"),
    }
    true
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path, time::Duration};

    use tokio::time::{sleep, timeout};

    use super::*;

    async fn wait_for_line(path: &Path, marker: &str) {
        timeout(Duration::from_secs(5), async {
            loop {
                if fs::read_to_string(path).is_ok_and(|log| log.lines().any(|line| line == marker))
                {
                    return;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn duplicate_notifications_run_once_and_resume_waits_for_idle_command() {
        let fixtures = tempfile::tempdir().unwrap();
        let log = fixtures.path().join("events");
        let ready = fixtures.path().join("release");
        let filename = |path: &Path| path.to_str().unwrap().to_owned();
        let rule = IdleRule {
            seconds: 1,
            action: None,
            inhibit_when: Vec::new(),
            command: vec![
                "/bin/sh".into(),
                "-c".into(),
                r#"printf '%s\n' start >> "$1"
                   for i in $(seq 300); do
                       if [ -e "$2" ]; then
                           printf '%s\n' finish >> "$1"
                           exit 0
                       fi
                       sleep 0.01
                   done
                   exit 1"#
                    .into(),
                "fixture".into(),
                filename(&log),
                filename(&ready),
            ],
            resume: vec![
                "/bin/sh".into(),
                "-c".into(),
                r#"printf '%s\n' resume >> "$1""#.into(),
                "fixture".into(),
                filename(&log),
            ],
        };
        let (tx, rx) = watch::channel(Desired::default());
        let worker = tokio::spawn(run(rule, None, rx));

        set_idle(&tx, true);
        set_idle(&tx, true);
        wait_for_line(&log, "start").await;
        assert_eq!(tx.borrow().revision, 1);
        set_idle(&tx, false);
        set_idle(&tx, false);
        assert_eq!(tx.borrow().revision, 2);
        tokio::task::yield_now().await;
        assert_eq!(fs::read_to_string(&log).unwrap(), "start\n");

        fs::write(ready, []).unwrap();
        wait_for_line(&log, "resume").await;
        drop(tx);
        timeout(Duration::from_secs(5), worker)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(fs::read_to_string(log).unwrap(), "start\nfinish\nresume\n");
    }

    #[tokio::test]
    async fn idle_action_passes_arguments_without_shell_expansion() {
        let fixtures = tempfile::tempdir().unwrap();
        let filename = fixtures.path().join("literal $(printf expanded)");
        let command = vec![
            "/usr/bin/touch".to_owned(),
            filename.to_str().unwrap().to_owned(),
        ];

        assert!(run_command(&command, "test").await);
        assert!(filename.exists());
        assert!(!fixtures.path().join("literal expanded").exists());
    }
}
