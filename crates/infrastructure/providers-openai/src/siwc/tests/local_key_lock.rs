use super::*;

#[test]
fn lock_releases_when_owner_drops_even_if_handle_is_duplicated() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("guided");
    let (owner, material) = ConnectHome::open(&path, OpenMode::CreateIfMissing).unwrap();
    // A duplicate models the open file description inherited by fork.
    let inherited = owner._lock.try_clone().unwrap();
    assert_eq!(
        ConnectHome::open(&path, OpenMode::ExistingOnly).unwrap_err(),
        LocalKeyError::Busy
    );
    drop(owner);
    let (next, reread) = ConnectHome::open(&path, OpenMode::ExistingOnly).unwrap();
    assert!(material.passphrase == reread.passphrase);
    assert!(material.salt == reread.salt);
    drop(inherited);
    assert_eq!(
        ConnectHome::open(&path, OpenMode::ExistingOnly).unwrap_err(),
        LocalKeyError::Busy
    );
    drop(next);
    assert!(ConnectHome::open(&path, OpenMode::ExistingOnly).is_ok());
}
