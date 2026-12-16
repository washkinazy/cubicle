use std::{fs, process::Command};

#[test]
fn installer_writes_user_files_and_preserves_config_on_upgrade() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("user home");
    let config_dir = scratch.path().join("user config");
    let data_dir = scratch.path().join("user data");
    let runtime_dir = scratch.path().join("user runtime");
    fs::create_dir(&runtime_dir).unwrap();

    let install = || {
        let output = Command::new(concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/install.sh"))
            .current_dir(scratch.path())
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", &config_dir)
            .env("XDG_DATA_HOME", &data_dir)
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
    let wallpaper = config.with_file_name("wallpaper.toml");
    let themes = config.with_file_name("themes");
    let services = config_dir.join("systemd/user");
    let desktop = data_dir.join("applications/io.github.washkinazy.cubicle.desktop");
    assert_eq!(
        fs::read_to_string(&config).unwrap(),
        include_str!("../config.example.toml")
    );
    assert_eq!(
        fs::read_to_string(services.join("cubicle.service")).unwrap(),
        include_str!("../packaging/cubicle.service")
    );
    assert_eq!(
        fs::read_to_string(services.join("cubicle-lock@.service")).unwrap(),
        include_str!("../packaging/cubicle-lock@.service")
    );
    assert_eq!(
        fs::read_to_string(desktop).unwrap(),
        include_str!("../packaging/io.github.washkinazy.cubicle.desktop")
    );
    assert!(!services.join("graphical-session.target.wants").exists());

    let dracula = themes.join("dracula.toml");
    assert_eq!(
        fs::read_to_string(&dracula).unwrap(),
        include_str!("../themes/dracula.toml")
    );
    let custom = "[bar]\nheight = 44\n";
    let custom_theme = "# Local theme\nbackground = \"#123456\"\n";
    let custom_wallpaper = "enabled = false\nbackground = \"#654321\"\n";
    let nord = themes.join("nord.toml");
    fs::write(&config, custom).unwrap();
    fs::write(&nord, custom_theme).unwrap();
    fs::write(&wallpaper, custom_wallpaper).unwrap();
    fs::remove_file(&dracula).unwrap();
    install();
    assert_eq!(fs::read_to_string(config).unwrap(), custom);
    assert_eq!(fs::read_to_string(nord).unwrap(), custom_theme);
    assert_eq!(fs::read_to_string(wallpaper).unwrap(), custom_wallpaper);
    assert_eq!(
        fs::read_to_string(dracula).unwrap(),
        include_str!("../themes/dracula.toml")
    );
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
