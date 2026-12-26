//! Dedicated local key material for guided connect (synthetic directories).

use std::fs;
use std::os::unix::fs::PermissionsExt;

use crate::siwc::local_key::{ConnectHome, LocalKeyError, OpenMode, KEY_FILE};

fn mode(path: &std::path::Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn first_use_creates_owner_only_directories_and_one_key_file() {
    let parent = tempfile::tempdir().unwrap();
    let home = parent.path().join("a").join("siwc-connect");
    let (_guard, first) = ConnectHome::open(&home, OpenMode::CreateIfMissing).unwrap();
    assert_eq!(mode(&home), 0o700);
    assert_eq!(mode(&parent.path().join("a")), 0o700);
    assert_eq!(mode(&home.join(KEY_FILE)), 0o600);
    assert_eq!(first.passphrase.len(), 43);
    assert_eq!(first.salt.len(), 22);
    drop(_guard);
    let (_guard, again) = ConnectHome::open(&home, OpenMode::CreateIfMissing).unwrap();
    assert_eq!(again.passphrase, first.passphrase, "never regenerated");
    assert_eq!(again.salt, first.salt);
    let debug = format!("{again:?}");
    assert!(!debug.contains(&first.passphrase) && !debug.contains(&first.salt));
}

#[test]
fn keys_are_random_per_installation() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let (_ga, ka) = ConnectHome::open(&a.path().join("h"), OpenMode::CreateIfMissing).unwrap();
    let (_gb, kb) = ConnectHome::open(&b.path().join("h"), OpenMode::CreateIfMissing).unwrap();
    assert_ne!(ka.passphrase, kb.passphrase);
    assert_ne!(ka.salt, kb.salt);
}

#[test]
fn a_second_concurrent_opener_is_busy() {
    let parent = tempfile::tempdir().unwrap();
    let home = parent.path().join("h");
    let _held = ConnectHome::open(&home, OpenMode::CreateIfMissing).unwrap();
    assert_eq!(
        ConnectHome::open(&home, OpenMode::CreateIfMissing).err(),
        Some(LocalKeyError::Busy)
    );
}

#[test]
fn existing_only_never_creates_anything() {
    let parent = tempfile::tempdir().unwrap();
    let home = parent.path().join("h");
    assert_eq!(
        ConnectHome::open(&home, OpenMode::ExistingOnly).err(),
        Some(LocalKeyError::NotInitialized)
    );
    assert!(fs::symlink_metadata(&home).is_err());
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(&home).unwrap();
    assert_eq!(
        ConnectHome::open(&home, OpenMode::ExistingOnly).err(),
        Some(LocalKeyError::NotInitialized)
    );
    assert_eq!(fs::read_dir(&home).unwrap().count(), 0);
}

#[test]
fn a_corrupt_key_fails_closed_and_is_kept() {
    let parent = tempfile::tempdir().unwrap();
    let home = parent.path().join("h");
    drop(ConnectHome::open(&home, OpenMode::CreateIfMissing).unwrap());
    let key = home.join(KEY_FILE);
    fs::write(&key, "garbage\n").unwrap();
    assert_eq!(
        ConnectHome::open(&home, OpenMode::CreateIfMissing).err(),
        Some(LocalKeyError::Corrupt)
    );
    assert_eq!(fs::read_to_string(&key).unwrap(), "garbage\n");
    fs::write(&key, "").unwrap();
    assert_eq!(
        ConnectHome::open(&home, OpenMode::CreateIfMissing).err(),
        Some(LocalKeyError::Corrupt),
        "an empty key (crash) is never regenerated"
    );
}

#[test]
fn a_missing_key_with_existing_state_is_never_regenerated() {
    let parent = tempfile::tempdir().unwrap();
    let home = parent.path().join("h");
    drop(ConnectHome::open(&home, OpenMode::CreateIfMissing).unwrap());
    fs::create_dir(home.join("rook-siwc-v1")).unwrap();
    fs::remove_file(home.join(KEY_FILE)).unwrap();
    assert_eq!(
        ConnectHome::open(&home, OpenMode::CreateIfMissing).err(),
        Some(LocalKeyError::MissingWithState)
    );
    assert!(fs::symlink_metadata(home.join(KEY_FILE)).is_err());
}

#[test]
fn a_stale_temp_from_a_crash_before_publication_is_discarded() {
    let parent = tempfile::tempdir().unwrap();
    let home = parent.path().join("h");
    fs::create_dir(&home).unwrap();
    fs::set_permissions(&home, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(home.join(format!("{KEY_FILE}.tmp")), "partial").unwrap();
    let (_g, key) = ConnectHome::open(&home, OpenMode::CreateIfMissing).unwrap();
    assert_eq!(key.passphrase.len(), 43);
    assert!(fs::symlink_metadata(home.join(format!("{KEY_FILE}.tmp"))).is_err());
}

#[test]
fn shared_or_symlinked_locations_are_refused() {
    let parent = tempfile::tempdir().unwrap();
    let home = parent.path().join("h");
    fs::create_dir(&home).unwrap();
    fs::set_permissions(&home, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        ConnectHome::open(&home, OpenMode::CreateIfMissing).err(),
        Some(LocalKeyError::NotPrivate)
    );

    let real = parent.path().join("real");
    fs::create_dir(&real).unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o700)).unwrap();
    let link = parent.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert_eq!(
        ConnectHome::open(&link, OpenMode::CreateIfMissing).err(),
        Some(LocalKeyError::NotPrivate)
    );

    let home = parent.path().join("k");
    drop(ConnectHome::open(&home, OpenMode::CreateIfMissing).unwrap());
    let key = home.join(KEY_FILE);
    let elsewhere = parent.path().join("elsewhere");
    fs::rename(&key, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &key).unwrap();
    assert_eq!(
        ConnectHome::open(&home, OpenMode::CreateIfMissing).err(),
        Some(LocalKeyError::Corrupt)
    );

    let home = parent.path().join("g");
    drop(ConnectHome::open(&home, OpenMode::CreateIfMissing).unwrap());
    fs::set_permissions(home.join(KEY_FILE), fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        ConnectHome::open(&home, OpenMode::CreateIfMissing).err(),
        Some(LocalKeyError::Corrupt)
    );
}
