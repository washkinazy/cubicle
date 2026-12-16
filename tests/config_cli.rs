use std::{fs, process::Command};

const EXAMPLE: &str = include_str!("../config.example.toml");

#[test]
fn init_uses_home_and_preserves_a_user_config() {
    let home = tempfile::tempdir().unwrap();
    let cli = |command| {
        let output = Command::new(env!("CARGO_BIN_EXE_cubicle"))
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", "ignored-relative-path")
            .arg(command)
            .output()
            .unwrap();
        output.status.success()
    };
    let file = home.path().join(".config/cubicle/config.toml");
    assert!(cli("init"));
    assert_eq!(fs::read_to_string(&file).unwrap(), EXAMPLE);
    assert!(cli("check-config"));

    let custom = "[bar]\nheight = 44\n";
    fs::write(&file, custom).unwrap();
    assert!(!cli("init"));
    assert_eq!(fs::read_to_string(&file).unwrap(), custom);
    assert!(cli("check-config"));

    fs::write(&file, "[bar]\nheight = 999\n").unwrap();
    assert!(!cli("check-config"));
}

#[test]
fn init_prefers_absolute_xdg_directory_and_explicit_path() {
    let home = tempfile::tempdir().unwrap();
    let xdg = tempfile::tempdir().unwrap();
    let init = |path: Option<&std::path::Path>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cubicle"));
        command
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", xdg.path())
            .arg("init");
        if let Some(path) = path {
            command.arg("--config").arg(path);
        }
        assert!(command.output().unwrap().status.success());
    };

    init(None);
    assert_eq!(
        fs::read_to_string(xdg.path().join("cubicle/config.toml")).unwrap(),
        EXAMPLE
    );
    assert!(!home.path().join(".config").exists());

    let explicit = home.path().join("custom/config.toml");
    init(Some(&explicit));
    assert_eq!(fs::read_to_string(explicit).unwrap(), EXAMPLE);
}

#[test]
fn check_config_reads_only_the_selected_configs_optional_wallpaper_sibling() {
    let dir = tempfile::tempdir().unwrap();
    let config_directory = dir.path().join("custom");
    fs::create_dir(&config_directory).unwrap();
    let main = config_directory.join("shell.toml");
    let wallpaper = config_directory.join("wallpaper.toml");
    fs::write(&main, "[bar]\nheight = 44\n").unwrap();
    fs::write(dir.path().join("wallpaper.toml"), "invalid").unwrap();
    let check = || {
        Command::new(env!("CARGO_BIN_EXE_cubicle"))
            .arg("--config")
            .arg(&main)
            .arg("check-config")
            .output()
            .unwrap()
    };
    assert!(check().status.success());
    assert!(!wallpaper.exists());

    fs::write(&wallpaper, "fit = \"invalid\"\n").unwrap();
    let invalid = check();
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("wallpaper.toml"));

    let example = include_str!("../wallpaper.example.toml");
    fs::write(&wallpaper, example).unwrap();
    assert!(check().status.success());
    assert_eq!(fs::read_to_string(&wallpaper).unwrap(), example);
    assert_eq!(fs::read_to_string(&main).unwrap(), "[bar]\nheight = 44\n");
}
