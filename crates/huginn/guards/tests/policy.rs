use huginn_guards::Guardrails;

#[test]
fn sensitive_names_prefixes_and_suffixes_ignore_ascii_case() {
    let root = tempfile::tempdir().unwrap();
    for name in [".ENV", "ID_RSA"] {
        std::fs::write(root.path().join(name), "fictitious marker").unwrap();
    }
    let policy = Guardrails::default();
    let accepted: Vec<_> = [
        ".ENV",
        "ID_RSA",
        "new/.ENV",
        "new/ID_RSA",
        ".SSH/new/client.PEM",
        ".ENV.local",
        ".GnUpG/new",
        "ID_DSA",
        "ID_ECDSA",
        "ID_ED25519",
        "CREDENTIALS",
        "CREDENTIALS.JSON",
        "GUARDRAILS.TOML",
        "client.PEM",
        "client.KEY",
        "client.P12",
        "client.PFX",
    ]
    .into_iter()
    .filter(|name| {
        policy
            .check_path(root.path(), std::path::Path::new(name))
            .is_ok()
    })
    .collect();
    assert!(accepted.is_empty(), "unexpectedly accepted: {accepted:?}");
    assert!(policy
        .check_path(root.path(), std::path::Path::new("ID_RSA.pub"))
        .is_ok());
}

#[test]
fn npmrc_is_classified_as_sensitive_at_the_path_classifier_boundary() {
    use std::path::Path;

    for path in [Path::new(".npmrc"), Path::new("nested/.npmrc")] {
        assert!(huginn_guards::sensitive(path), "{path:?}");
    }
    assert!(!huginn_guards::sensitive(Path::new("package.json")));
}

#[test]
fn project_path_prefixes_ignore_ascii_case_without_losing_component_boundaries() {
    let root = tempfile::tempdir().unwrap();
    let policy =
        Guardrails::from_toml("block_paths=['private', 'Deployment/Credentials']").unwrap();
    let accepted: Vec<_> = ["PRIVATE/file", "Private", "deployment/CREDENTIALS/new"]
        .into_iter()
        .filter(|name| {
            policy
                .check_path(root.path(), std::path::Path::new(name))
                .is_ok()
        })
        .collect();
    assert!(accepted.is_empty(), "unexpectedly accepted: {accepted:?}");
    assert!(policy
        .check_path(root.path(), std::path::Path::new("private-other/file"))
        .is_ok());
}

#[test]
fn relative_path_checks_apply_guard_rules_without_filesystem_resolution() {
    let policy = Guardrails::from_toml("block_paths=['private']").unwrap();

    assert!(policy
        .check_relative_path(std::path::Path::new("safe/file.txt"))
        .is_ok());
    for path in ["private/file.txt", ".env", "../outside.txt", "/etc/passwd"] {
        assert!(
            policy
                .check_relative_path(std::path::Path::new(path))
                .is_err(),
            "{path}"
        );
    }
}

#[test]
fn sensitive_paths_include_aliases_and_new_files_but_not_public_keys() {
    let root = tempfile::tempdir().unwrap();
    for name in [
        ".env",
        ".env.example",
        ".env.local",
        ".ssh/id_ed25519",
        ".gnupg/private.key",
        "id_rsa",
        "client.pem",
        ".huginn/guardrails.toml",
    ] {
        assert!(
            Guardrails::default()
                .check_path(root.path(), std::path::Path::new(name))
                .is_err(),
            "{name}"
        );
    }
    assert!(Guardrails::default()
        .check_path(root.path(), std::path::Path::new("id_rsa.pub"))
        .is_ok());
    #[cfg(unix)]
    {
        std::fs::write(root.path().join(".env"), "sentinel").unwrap();
        std::os::unix::fs::symlink(".env", root.path().join("alias")).unwrap();
        assert!(Guardrails::default()
            .check_path(root.path(), std::path::Path::new("alias"))
            .is_err());
    }
}

#[test]
fn configuration_only_adds_restrictions() {
    let policy = Guardrails::from_toml("block_paths = ['private']").unwrap();
    assert!(policy
        .check_path(
            std::path::Path::new("/workspace"),
            std::path::Path::new("private/file")
        )
        .is_err());
    for config in [
        "enabled=false",
        "allow_paths=['.env']",
        "confirm=['rm']",
        "block_paths=['../escape']",
    ] {
        assert!(Guardrails::from_toml(config).is_err(), "{config}");
    }
}

#[cfg(unix)]
#[test]
fn project_paths_survive_workspace_aliases_and_absolute_requests() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("work");
    std::fs::create_dir_all(workspace.join("private")).unwrap();
    std::fs::write(workspace.join("private/data"), "secret").unwrap();
    std::os::unix::fs::symlink("work", root.path().join("alias-root")).unwrap();
    std::os::unix::fs::symlink("private/data", workspace.join("alias-file")).unwrap();
    let policy = Guardrails::from_toml("block_paths=['private']").unwrap();
    assert!(policy
        .check_path(
            &root.path().join("alias-root"),
            std::path::Path::new("alias-file")
        )
        .is_err());
    assert!(policy
        .check_path(&workspace, &workspace.join("alias-file"))
        .is_err());
}

#[cfg(unix)]
#[test]
fn new_descendants_resolve_existing_aliases_and_dangling_aliases_fail_closed() {
    use std::{os::unix::fs::symlink, path::Path};
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("private")).unwrap();
    symlink("private", root.path().join("alias")).unwrap();
    symlink("missing", root.path().join("dangling")).unwrap();
    let policy = Guardrails::from_toml("block_paths=['private']").unwrap();
    for name in ["alias/new/deep/file", "dangling", "dangling/new"] {
        assert!(
            policy.check_path(root.path(), Path::new(name)).is_err(),
            "{name}"
        );
    }
    assert!(policy
        .check_path(root.path(), Path::new("public/new/deep/file"))
        .is_ok());
}

#[test]
fn normalized_project_prefixes_keep_component_boundaries() {
    use std::path::Path;
    let root = tempfile::tempdir().unwrap();
    let policy = Guardrails::from_toml("block_paths=['private/data']").unwrap();
    for name in [
        "private/data/new",
        "public/../private/data/new",
        "private/data",
    ] {
        assert!(
            policy.check_path(root.path(), Path::new(name)).is_err(),
            "{name}"
        );
    }
    for name in [
        "private/database",
        "private/data-other/new",
        "public/private/data",
    ] {
        assert!(
            policy.check_path(root.path(), Path::new(name)).is_ok(),
            "{name}"
        );
    }
}

#[test]
fn unavailable_workspace_fails_even_for_an_ordinary_new_path() {
    let root = tempfile::tempdir().unwrap();
    assert!(Guardrails::default()
        .check_path(
            &root.path().join("missing"),
            std::path::Path::new("public.txt")
        )
        .is_err());
}
