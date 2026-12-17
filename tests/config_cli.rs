use std::{fs, process::Command};

const EXAMPLE: &str = include_str!("../config.example.toml");

#[test]
fn night_light_requires_toggle_and_reports_an_unavailable_session() {
    let fixture = tempfile::tempdir().unwrap();
    let unavailable_bus = format!("unix:path={}", fixture.path().join("bus").display());
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_cubicle"))
            .args(args)
            .env("DBUS_SESSION_BUS_ADDRESS", &unavailable_bus)
            .env("DBUS_SYSTEM_BUS_ADDRESS", &unavailable_bus)
            .output()
            .unwrap()
    };

    for args in [&["--help"][..], &["night-light", "--help"][..]] {
        let output = cli(args);
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("night-light toggle"));
    }

    for (args, expected) in [
        (&["night-light"][..], "requires the toggle subcommand"),
        (&["night-light", "on"][..], "requires the toggle subcommand"),
        (
            &["night-light", "toggle", "extra"][..],
            "unexpected argument",
        ),
        (
            &["night-light", "toggle"][..],
            "could not toggle the running Cubicle Night Light",
        ),
    ] {
        let output = cli(args);
        assert!(!output.status.success());
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(diagnostic.contains(expected), "{diagnostic}");
    }
}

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
    let themes = file.with_file_name("themes");
    assert!(cli("init"));
    assert_eq!(fs::read_to_string(&file).unwrap(), EXAMPLE);
    assert!(cli("check-config"));

    let source_themes = concat!(env!("CARGO_MANIFEST_DIR"), "/themes");
    for entry in fs::read_dir(source_themes).unwrap() {
        let entry = entry.unwrap();
        let installed = themes.join(entry.file_name());
        assert_eq!(
            fs::read(&installed).unwrap(),
            fs::read(entry.path()).unwrap()
        );
        let name = entry.file_name().into_string().unwrap();
        fs::write(&file, format!("[theme]\nfile = {name:?}\n")).unwrap();
        assert!(cli("check-config"), "{name}");
    }

    let custom = "[bar]\nheight = 44\n";
    let custom_nord = "# Customized\nbackground = \"#123456\"\n";
    let nord = themes.join("nord.toml");
    let gruvbox = themes.join("gruvbox.toml");
    fs::write(&file, custom).unwrap();
    fs::write(&nord, custom_nord).unwrap();
    fs::remove_file(&gruvbox).unwrap();
    assert!(cli("init"));
    assert_eq!(fs::read_to_string(&file).unwrap(), custom);
    assert_eq!(fs::read_to_string(nord).unwrap(), custom_nord);
    assert_eq!(
        fs::read_to_string(gruvbox).unwrap(),
        include_str!("../themes/gruvbox.toml")
    );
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
    assert_eq!(fs::read_to_string(&explicit).unwrap(), EXAMPLE);
    assert_eq!(
        fs::read_to_string(explicit.with_file_name("themes").join("nord.toml")).unwrap(),
        include_str!("../themes/nord.toml")
    );
}

#[test]
fn check_config_accepts_legacy_layout_and_rejects_mixed_sections_or_theme_escape() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("custom").join("shell.toml");
    let themes = config.with_file_name("themes");
    fs::create_dir_all(&themes).unwrap();
    let check = |input| {
        fs::write(&config, input).unwrap();
        Command::new(env!("CARGO_BIN_EXE_cubicle"))
            .current_dir(dir.path())
            .arg("--config")
            .arg(&config)
            .arg("check-config")
            .output()
            .unwrap()
    };

    assert!(
        check("[modules]\ntray = false\n[clock]\nshow_seconds = true\n[theme]\nopacity = 0.5\n")
            .status
            .success()
    );
    assert!(check("[bar.modules]\ntray = false").status.success());
    let modern = "[bar]\nright = ['audio', '|', 'session-menu']\n[bar.clock]\nshow_seconds = true\n\
                  [theme]\nfile = \"custom.toml\"\n[fonts]\nstandard = \"sans-serif\"\n";
    let missing = check(modern);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("custom.toml"));
    fs::write(themes.join("custom.toml"), "background = \"#123456\"\n").unwrap();
    assert!(check(modern).status.success());

    for (invalid, diagnostic) in [
        (
            "[bar]\nleft = ['clock']",
            "place the bar module 'clock' only once",
        ),
        (
            "[bar]\nright = []\n[bar.modules]\ntray = true",
            "choose bar.left",
        ),
        (
            "[bar.modules]\ntray = false\n[modules]\ntray = true\n",
            "[bar.modules]",
        ),
        (
            "[bar.clock]\nshow_seconds = true\n[clock]\nshow_seconds = false\n",
            "[bar.clock]",
        ),
        (
            "[theme]\nfile = \"custom.toml\"\nbackground = \"#123456\"\n",
            "inline theme",
        ),
        ("[theme]\nfile = \"../custom.toml\"\n", "theme.file"),
        ("[theme]\nfile = \"/tmp/custom.toml\"\n", "theme.file"),
        ("[fonts]\nmonospace = \"\"\n", "fonts.monospace"),
    ] {
        let output = check(invalid);
        assert!(!output.status.success(), "{invalid}");
        let message = String::from_utf8_lossy(&output.stderr);
        assert!(message.contains(diagnostic), "{message}");
    }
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
