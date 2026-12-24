use std::{
    fs,
    os::{fd::AsRawFd, unix::net::UnixStream},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use rustix::io::{FdFlags, fcntl_setfd};

#[test]
fn run_exits_when_the_wayland_registry_stalls() {
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("config.toml");
    fs::write(&config, "").unwrap();
    // Keep the peer open without replying to the registry request. Pass the
    // client descriptor to Cubicle as a launcher would.
    let (_peer, client) = UnixStream::pair().unwrap();
    fcntl_setfd(&client, FdFlags::empty()).unwrap();

    let mut cubicle = Command::new(env!("CARGO_BIN_EXE_cubicle"))
        .env_clear()
        .env("WAYLAND_SOCKET", client.as_raw_fd().to_string())
        .env("XDG_RUNTIME_DIR", directory.path())
        .args(["run", "--config"])
        .arg(&config)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(client);

    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        if cubicle.try_wait().unwrap().is_some() {
            let output = cubicle.wait_with_output().unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(!output.status.success(), "{stderr}");
            assert!(stderr.contains("registry probe timed out"), "{stderr}");
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    cubicle.kill().unwrap();
    cubicle.wait().unwrap();
    panic!("Cubicle stayed running while the Wayland registry stalled");
}
