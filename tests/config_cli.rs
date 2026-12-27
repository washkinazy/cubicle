use std::{fs, process::Command};

const EXAMPLE: &str = include_str!("../config.example.yaml");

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
    let file = home.path().join(".config/cubicle/config.yaml");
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
        fs::write(&file, format!("theme: {{file: {name:?}}}\n")).unwrap();
        assert!(cli("check-config"), "{name}");
    }

    let custom = "bar: {height: 44}\n";
    let custom_nord = "# Customized\nbackground: \"#123456\"\n";
    let nord = themes.join("nord.yaml");
    let gruvbox = themes.join("gruvbox.yaml");
    fs::write(&file, custom).unwrap();
    fs::write(&nord, custom_nord).unwrap();
    fs::remove_file(&gruvbox).unwrap();
    assert!(cli("init"));
    assert_eq!(fs::read_to_string(&file).unwrap(), custom);
    assert_eq!(fs::read_to_string(nord).unwrap(), custom_nord);
    assert_eq!(
        fs::read_to_string(gruvbox).unwrap(),
        include_str!("../themes/gruvbox.yaml")
    );
    assert!(cli("check-config"));

    fs::write(&file, "bar: {height: 999}\n").unwrap();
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
        fs::read_to_string(xdg.path().join("cubicle/config.yaml")).unwrap(),
        EXAMPLE
    );
    assert!(!home.path().join(".config").exists());

    let explicit = home.path().join("custom/config.yaml");
    init(Some(&explicit));
    assert_eq!(fs::read_to_string(&explicit).unwrap(), EXAMPLE);
    assert_eq!(
        fs::read_to_string(explicit.with_file_name("themes").join("nord.yaml")).unwrap(),
        include_str!("../themes/nord.yaml")
    );
}

#[test]
fn check_config_accepts_legacy_layout_and_rejects_mixed_sections_or_theme_escape() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("custom").join("shell.yaml");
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
        check("modules: {tray: false}\nclock: {show_seconds: true}\ntheme: {opacity: 0.5}\n")
            .status
            .success()
    );
    assert!(check("bar: {modules: {tray: false}}\n").status.success());
    let modern = "bar: {right: [\"audio\", \"|\", \"session-menu\"], clock: {show_seconds: true}}\ntheme: {file: \"custom.yaml\"}\nfonts: {standard: {name: \"sans-serif\"}}\n";
    let missing = check(modern);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("custom.yaml"));
    fs::write(themes.join("custom.yaml"), "background: \"#123456\"\n").unwrap();
    assert!(check(modern).status.success());

    for (invalid, diagnostic) in [
        (
            "bar: {left: [\"clock\"]}\n",
            "place the bar module 'clock' only once",
        ),
        (
            "bar: {right: [], modules: {tray: true}}\n",
            "choose bar.left",
        ),
        (
            "bar: {modules: {tray: false}}\nmodules: {tray: true}\n",
            "choose one of bar.modules",
        ),
        (
            "bar: {clock: {show_seconds: true}}\nclock: {show_seconds: false}\n",
            "choose one of bar.clock",
        ),
        (
            "theme: {file: \"custom.yaml\", background: \"#123456\"}\n",
            "inline theme",
        ),
        ("theme: {file: \"../custom.yaml\"}\n", "theme.file"),
        ("theme: {file: \"/tmp/custom.yaml\"}\n", "theme.file"),
        ("fonts: {monospace: {name: \"\"}}\n", "fonts.monospace.name"),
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
    let main = config_directory.join("shell.yaml");
    let wallpaper = config_directory.join("wallpaper.yaml");
    fs::write(&main, "bar: {height: 44}\n").unwrap();
    fs::write(dir.path().join("wallpaper.yaml"), "invalid").unwrap();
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

    fs::write(&wallpaper, "fit: invalid\n").unwrap();
    let invalid = check();
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("wallpaper.yaml"));

    let example = include_str!("../wallpaper.example.yaml");
    fs::write(&wallpaper, example).unwrap();
    assert!(check().status.success());
    assert_eq!(fs::read_to_string(&wallpaper).unwrap(), example);
    assert_eq!(fs::read_to_string(&main).unwrap(), "bar: {height: 44}\n");
}

#[test]
fn legacy_config_requires_conversion_before_defaults_or_installation() {
    let dir = tempfile::tempdir().unwrap();
    let config_dir = dir.path().join("cubicle");
    fs::create_dir(&config_dir).unwrap();
    let legacy = config_dir.join("config.toml");
    let original = "[clipboard]\nenabled = false\n";
    fs::write(&legacy, original).unwrap();
    let command = || {
        let mut process = Command::new(env!("CARGO_BIN_EXE_cubicle"));
        process.env("XDG_CONFIG_HOME", dir.path());
        process
    };

    for subcommand in ["init", "run", "doctor"] {
        let output = command().arg(subcommand).output().unwrap();
        assert!(!output.status.success(), "{subcommand}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("Convert them to YAML"));
    }

    let explicit = command()
        .arg("--config")
        .arg(&legacy)
        .arg("check-config")
        .output()
        .unwrap();
    assert!(!explicit.status.success());
    assert!(String::from_utf8_lossy(&explicit.stderr).contains("Cubicle settings use YAML"));
    assert!(!config_dir.join("config.yaml").exists());
    assert!(!config_dir.join("themes").exists());
    assert_eq!(fs::read_to_string(legacy).unwrap(), original);
}
