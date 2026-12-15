use std::{fs, process::Command};

#[test]
fn installer_writes_user_files_and_preserves_config_on_upgrade() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("user home");
    let config_dir = scratch.path().join("user config");
    let runtime_dir = scratch.path().join("user runtime");
    fs::create_dir(&runtime_dir).unwrap();

    let install = || {
        let output = Command::new(concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/install.sh"))
            .current_dir(scratch.path())
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", &config_dir)
            .env("XDG_RUNTIME_DIR", &runtime_dir)
            .arg("--binary")
            .arg(env!("CARGO_BIN_EXE_cubicle"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };

    install();
    let executable = home.join(".local/bin/cubicle");
    let config = config_dir.join("cubicle/config.toml");
    let services = config_dir.join("systemd/user");
    assert_eq!(
        fs::read_to_string(&config).unwrap(),
        include_str!("../config.example.toml")
    );
    assert_eq!(
        fs::read_to_string(services.join("cubicle.service")).unwrap(),
        include_str!("../packaging/cubicle.service")
    );
    assert!(!services.join("graphical-session.target.wants").exists());

    let custom = "[bar]\nheight = 44\n";
    fs::write(&config, custom).unwrap();
    install();
    assert_eq!(fs::read_to_string(config).unwrap(), custom);
    assert!(
        Command::new(executable)
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", &config_dir)
            .arg("check-config")
            .output()
            .unwrap()
            .status
            .success()
    );
}
