use huginn::ui_settings::{atomic_write, persist_seeded};
use huginn_presentation::settings::UiConfig;
use std::{fs, io::Write as _, path::Path};

fn write_file(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut f = fs::File::create(path).unwrap();
    f.write_all(body.as_bytes()).unwrap();
}

#[test]
fn config_file_limit_rejects_oversized_ui_target_or_seed_without_writing() {
    const LIMIT: usize = 10 * 1024 * 1024;
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("existing.toml");
    let new_target = dir.path().join("new.toml");
    let mut text = String::from("#");
    text.extend(std::iter::repeat_n(' ', LIMIT));
    fs::write(&source, &text).unwrap();

    for (target, seed) in [(&source, None), (&new_target, Some(source.as_path()))] {
        let error = persist_seeded(&UiConfig::default(), target, seed)
            .expect_err("oversized UI input must fail");
        assert!(
            format!("{error:#}").contains("maximum allowed size of 10 MiB"),
            "{error:#}"
        );
    }
    assert_eq!(fs::read_to_string(&source).unwrap(), text);
    assert!(!new_target.exists());
}

#[test]
fn config_file_limit_rejects_ui_output_growth_without_replacing_target() {
    use huginn::config::Config;

    const LIMIT: usize = 10 * 1024 * 1024;
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("config.toml");
    let new_target = dir.path().join("new.toml");
    let mut text = String::from("provider = 'mock'\n#");
    text.extend(std::iter::repeat_n(' ', LIMIT - text.len() - 1));
    text.push('\n');
    fs::write(&source, &text).unwrap();
    let config = Config::load(Some(&source)).expect("original configuration must load");

    for (target, seed) in [(&source, None), (&new_target, Some(source.as_path()))] {
        let result = persist_seeded(&config.ui, target, seed);
        if result.is_ok() {
            let size = fs::metadata(target).unwrap().len();
            let rejected_at_load = Config::load(Some(target)).is_err();
            panic!("oversized UI save succeeded: {size} bytes, load rejected: {rejected_at_load}");
        }
        let error = result.unwrap_err();
        assert!(
            format!("{error:#}").contains("maximum allowed size of 10 MiB"),
            "{error:#}"
        );
    }
    assert_eq!(fs::read_to_string(&source).unwrap(), text);
    assert!(!new_target.exists());
    Config::load(Some(&source)).expect("original configuration must still load");
}

#[test]
fn config_file_limit_accepts_exact_size_ui_target() {
    const LIMIT: usize = 10 * 1024 * 1024;
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("config.toml");
    let ui = UiConfig::default();
    persist_seeded(&ui, &target, None).unwrap();
    let mut text = fs::read_to_string(&target).unwrap();
    text.push('#');
    text.extend(std::iter::repeat_n(' ', LIMIT - text.len() - 1));
    text.push('\n');
    fs::write(&target, &text).unwrap();

    persist_seeded(&ui, &target, None).expect("10 MiB UI settings input must load");
    assert_eq!(fs::read_to_string(&target).unwrap(), text);
}

#[cfg(unix)]
#[test]
fn settings_save_writes_the_default_cortex_home_config() {
    use huginn::config::Config;
    use huginn_presentation::settings::{SettingsDialog, TAB_SOUND};

    // Isolate home-directory resolution without changing the environment
    // shared by concurrently running tests.
    const CHILD: &str = "HUGINN_TEST_SETTINGS_SAVE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let home = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "settings_save_writes_the_default_cortex_home_config",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("HOME", home.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let home = std::env::var_os("HOME").expect("child must set HOME");
    let target = Config::primary_config_path();
    assert_eq!(
        target,
        Path::new(&home)
            .join(".cortex")
            .join("huginn")
            .join("config.toml")
    );
    let body = "# Keep my provider and database settings\n\
        provider = \"openai\"\nmodel = \"local-model\"\ndb = \"custom-sessions.db\"\n\
        [ui.integrations]\nentries = [\"github\", \"linear\"]\n";
    write_file(&target, body);
    let loaded = Config::load(None).unwrap();
    assert_eq!(Config::resolve_path(None), target);

    let mut dialog = SettingsDialog::new(&loaded.ui);
    dialog.active_tab = TAB_SOUND;
    dialog.toggle_selected();
    dialog
        .apply(&mut |ui| persist_seeded(ui, &target, None))
        .unwrap();

    let reloaded = Config::load(None).unwrap();
    assert!(reloaded.ui.sound.bell);
    assert_eq!(reloaded.provider, loaded.provider);
    assert_eq!(reloaded.model, loaded.model);
    assert_eq!(reloaded.db, loaded.db);
    assert_eq!(
        reloaded.ui.integrations.entries,
        loaded.ui.integrations.entries
    );
    assert!(fs::read_to_string(&target)
        .unwrap()
        .contains("# Keep my provider and database settings"));
}

#[cfg(unix)]
#[test]
fn persist_leaves_preexisting_temp_symlink_and_victim_intact() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("config.toml");
    let victim = dir.path().join("victim.txt");
    let tmp = target.with_extension("toml.tmp");
    fs::write(&victim, "do not modify").unwrap();
    symlink(&victim, &tmp).unwrap();
    let ui = UiConfig::defaults();

    persist_seeded(&ui, &target, None).unwrap();

    assert_eq!(fs::read_to_string(&victim).unwrap(), "do not modify");
    assert_eq!(fs::read_link(&tmp).unwrap(), victim);
    assert_eq!(huginn::config::Config::load(Some(&target)).unwrap().ui, ui);
}

#[test]
fn persist_leaves_preexisting_regular_temp_intact() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("config.toml");
    let tmp = target.with_extension("toml.tmp");
    fs::write(&tmp, "do not modify").unwrap();
    let ui = UiConfig::defaults();

    persist_seeded(&ui, &target, None).unwrap();

    assert_eq!(fs::read_to_string(&tmp).unwrap(), "do not modify");
    assert_eq!(huginn::config::Config::load(Some(&target)).unwrap().ui, ui);
}

#[cfg(unix)]
#[test]
fn new_config_is_private() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("config.toml");
    persist_seeded(&UiConfig::defaults(), &target, None).unwrap();
    let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode & 0o177, 0, "only the owner may read or write");
}

#[test]
fn failed_replace_preserves_destination_and_cleans_temp() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("config.toml");
    fs::create_dir(&target).unwrap();
    let sentinel = target.join("sentinel");
    fs::write(&sentinel, "do not modify").unwrap();

    let error = atomic_write("new content", &target).unwrap_err();

    assert_eq!(fs::read_to_string(&sentinel).unwrap(), "do not modify");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    assert!(error.to_string().contains("cannot persist configuration"));
}

#[test]
fn persist_rejects_malformed_seed_without_creating_target() {
    let dir = tempfile::tempdir().unwrap();
    let seed = dir.path().join("legacy.toml");
    let target = dir.path().join("config.toml");
    fs::write(&seed, "invalid [[ TOML").unwrap();

    let error = persist_seeded(&UiConfig::defaults(), &target, Some(&seed)).unwrap_err();

    assert!(format!("{error:#}").contains("invalid TOML"));
    assert!(!target.exists());
    assert_eq!(fs::read_to_string(seed).unwrap(), "invalid [[ TOML");
}

#[test]
fn atomic_write_rejects_targets_without_a_parent() {
    let error = atomic_write("config", Path::new("")).unwrap_err();

    assert!(error.to_string().contains("config path has no parent"));
}

#[test]
fn atomic_write_rejects_a_file_as_the_parent_directory() {
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("not-a-directory");
    fs::write(&blocker, "keep this file").unwrap();
    let target = blocker.join("config.toml");

    let error = atomic_write("config", &target).unwrap_err();

    assert!(format!("{error:#}").contains("cannot mkdir"));
    assert_eq!(fs::read_to_string(blocker).unwrap(), "keep this file");
}

#[test]
fn writes_to_missing_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested/config.toml");
    let ui = UiConfig::defaults();
    persist_seeded(&ui, &path, None).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("[ui.theme]"));
    assert!(text.contains("name = \"one-dark\""));
    assert!(text.contains("[ui.toasts]"));
    assert!(text.contains("level = \"info\""));
    assert!(text.contains("duration_secs = 3"));
    assert!(text.contains("[ui.indicators]"));
    assert_eq!(huginn::config::Config::load(Some(&path)).unwrap().ui, ui);
}

#[test]
fn preserves_unrelated_tables_and_comments() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let body = r#"# user comment
[provider]
name = "openai"
api_key = "${OPENAI_API_KEY}"

[model]
default = "gpt-4o"
"#;
    write_file(&path, body);
    let mut ui = UiConfig::defaults();
    ui.theme.name = "catppuccin".into();
    persist_seeded(&ui, &path, None).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    // Outside [ui]: untouched.
    assert!(text.contains("# user comment"));
    assert!(text.contains("[provider]"));
    assert!(text.contains("api_key = \"${OPENAI_API_KEY}\""));
    assert!(text.contains("[model]"));
    assert!(text.contains("default = \"gpt-4o\""));
    assert!(text.starts_with(body), "outside-ui bytes must be identical");
    // Inside [ui]: patched correctly.
    assert!(text.contains("[ui.theme]"));
    assert!(text.contains("name = \"catppuccin\""));
}

#[test]
fn preserves_inner_unknown_keys() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let body = r#"[ui]
unknown_user_key = true
[ui.theme]
name = "dracula"
custom_theme_key = "retain"
[ui.toasts]
duration_secs = 5
custom_toast_key = 17
"#;
    write_file(&path, body);
    let ui = UiConfig::defaults();
    persist_seeded(&ui, &path, None).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("unknown_user_key = true"));
    // Theme flipped to default yet the unknown key remains.
    assert!(text.contains("name = \"one-dark\""));
    assert!(text.contains("custom_theme_key = \"retain\""));
    assert!(text.contains("custom_toast_key = 17"));
    assert_eq!(huginn::config::Config::load(Some(&path)).unwrap().ui, ui);
}

#[test]
fn round_trip_full_state() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut ui = UiConfig::defaults();
    ui.theme.name = "nord".into();
    ui.sound.bell = true;
    ui.toasts.level = "warn".into();
    ui.toasts.duration_secs = 10;
    ui.indicators.scrollbar = false;
    ui.indicators.line_numbers = false;
    persist_seeded(&ui, &path, None).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("name = \"nord\""));
    assert!(text.contains("bell = true"));
    assert!(text.contains("level = \"warn\""));
    assert!(text.contains("duration_secs = 10"));
    assert!(text.contains("scrollbar = false"));
    assert!(text.contains("line_numbers = false"));
    assert_eq!(huginn::config::Config::load(Some(&path)).unwrap().ui, ui);
}

#[test]
fn migrates_inline_ui_table_without_losing_keys() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    write_file(
        &path,
        "ui = { unknown_user_key = true, theme = { name = \"nord\" } }\n",
    );
    persist_seeded(&UiConfig::defaults(), &path, None).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    let text_for_msg = text.replace('\n', "\\n").replace('\r', "\\r");
    assert!(text.contains("unknown_user_key = true"), "{text_for_msg}");
    assert!(text.contains("[ui.theme]"), "{text_for_msg}");
    assert!(text.contains("name = \"one-dark\""), "{text_for_msg}");
}

#[cfg(unix)]
#[test]
fn preserves_existing_file_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    write_file(&path, "provider = \"openai\"\n");
    for expected in [0o400, 0o600, 0o640] {
        fs::set_permissions(&path, fs::Permissions::from_mode(expected)).unwrap();

        persist_seeded(&UiConfig::defaults(), &path, None).unwrap();

        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, expected);
    }
}

#[cfg(unix)]
#[test]
fn writes_through_a_symlinked_config() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("dotfiles/huginn.toml");
    write_file(&real, "provider = \"openai\"\n");
    let link = dir.path().join("config.toml");
    symlink(&real, &link).unwrap();

    persist_seeded(&UiConfig::defaults(), &link, None).unwrap();

    let metadata = fs::symlink_metadata(&link).unwrap();
    assert!(metadata.file_type().is_symlink(), "the link must survive");
    let text = fs::read_to_string(&real).unwrap();
    assert!(text.contains("provider = \"openai\""));
    assert!(text.contains("[ui.theme]"));
}
