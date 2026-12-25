use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use rook_core::siwc::{HostId, RegistrationId, SiwcBundle, SiwcConnectionState, SiwcModel};
use rook_core::{CredentialEncryptionError, KeyManager};

use super::fixtures::*;
use crate::siwc::store::{ImportError, SiwcStore, StoreError};

/// Reversible fixture cipher: makes on-disk plaintext checks meaningful.
pub struct FixtureKey;
impl KeyManager for FixtureKey {
    fn encrypt(&self, plaintext: &str) -> Result<String, CredentialEncryptionError> {
        Ok(format!("fixture:{}", STANDARD.encode(plaintext)))
    }
    fn decrypt(&self, ciphertext: &str) -> Result<String, CredentialEncryptionError> {
        ciphertext
            .strip_prefix("fixture:")
            .and_then(|b64| STANDARD.decode(b64).ok())
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .ok_or_else(|| CredentialEncryptionError::Decrypt("fixture".into()))
    }
}

pub fn private_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

pub fn open(dir: &tempfile::TempDir) -> SiwcStore {
    SiwcStore::open(dir.path(), Arc::new(FixtureKey)).unwrap()
}

fn id(n: u8) -> RegistrationId {
    RegistrationId::parse(&format!("0b6f0c1e-7c3a-4f5e-9d2a-1a2b3c4d5e{n:02x}")).unwrap()
}

/// Verify every entry in a known private fixture directory against its
/// declared inventory. A directory entry contributes only its name and type,
/// never a path for traversal or opening. Unexpected entries (including extra
/// files that could contain plaintext) fail the test rather than being ignored.
fn verify_fixture_entries(dir: &std::path::Path, expected: &[(&str, bool)]) {
    assert!(fs::symlink_metadata(dir).unwrap().file_type().is_dir());
    let mut seen = vec![false; expected.len()];
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        let (index, (_, is_dir)) = expected
            .iter()
            .enumerate()
            .find(|(_, (expected_name, _))| name == std::ffi::OsStr::new(expected_name))
            .expect("unexpected fixture entry");
        assert!(!seen[index], "duplicate fixture entry");
        let kind = entry.file_type().unwrap();
        assert!(
            if *is_dir {
                kind.is_dir()
            } else {
                kind.is_file()
            },
            "fixture entry must be an expected directory or regular file, never a symlink"
        );
        seen[index] = true;
    }
    assert!(
        seen.into_iter().all(|present| present),
        "missing fixture entry"
    );
}

/// The two persistence assertions know which registrations they inserted.
/// Verify the whole tree first, then construct the exact file paths from
/// static store names and validated RegistrationIds, not filesystem input.
fn fixture_files(
    dir: &tempfile::TempDir,
    registrations: &[RegistrationId],
) -> Vec<std::path::PathBuf> {
    verify_fixture_entries(dir.path(), &[("rook-siwc-v1", true)]);
    let root = dir.path().join("rook-siwc-v1");
    verify_fixture_entries(
        &root,
        &[
            ("instance.lock", false),
            ("host-id", false),
            ("registrations", true),
        ],
    );
    let record_names: Vec<_> = registrations
        .iter()
        .map(|id| format!("{}.json", id.as_str()))
        .collect();
    let expected: Vec<_> = record_names
        .iter()
        .map(|name| (name.as_str(), false))
        .collect();
    verify_fixture_entries(&root.join("registrations"), &expected);
    let mut files = vec![root.join("instance.lock"), root.join("host-id")];
    files.extend(registrations.iter().map(|id| record_path(dir, id)));
    files
}

fn fixture_for_inventory() -> tempfile::TempDir {
    let dir = private_dir();
    let store = open(&dir);
    store.ensure_host_id().unwrap();
    dir
}

#[test]
fn fixture_inventory_rejects_a_symlinked_file() {
    let dir = fixture_for_inventory();
    let target = private_dir();
    let marker = target.path().join("synthetic-marker");
    fs::write(&marker, "synthetic").unwrap();
    let file = dir.path().join("rook-siwc-v1/host-id");
    fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(marker, file).unwrap();
    assert!(std::panic::catch_unwind(|| fixture_files(&dir, &[])).is_err());
}

#[test]
fn fixture_inventory_rejects_a_symlinked_directory() {
    let dir = fixture_for_inventory();
    let target = private_dir();
    fs::write(target.path().join("synthetic-marker"), "synthetic").unwrap();
    let registrations = dir.path().join("rook-siwc-v1/registrations");
    fs::remove_dir(&registrations).unwrap();
    std::os::unix::fs::symlink(target.path(), registrations).unwrap();
    assert!(std::panic::catch_unwind(|| fixture_files(&dir, &[])).is_err());
}

#[test]
fn fixture_inventory_rejects_a_nonregular_file() {
    let dir = fixture_for_inventory();
    let file = dir.path().join("rook-siwc-v1/host-id");
    fs::remove_file(&file).unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(file).unwrap();
    assert!(std::panic::catch_unwind(|| fixture_files(&dir, &[])).is_err());
}

#[test]
fn fixture_inventory_rejects_unexpected_or_missing_entries() {
    let dir = fixture_for_inventory();
    fs::write(dir.path().join("unexpected-fixture"), "synthetic").unwrap();
    assert!(std::panic::catch_unwind(|| fixture_files(&dir, &[])).is_err());
    fs::remove_file(dir.path().join("unexpected-fixture")).unwrap();
    fs::create_dir(dir.path().join("unexpected-directory")).unwrap();
    assert!(std::panic::catch_unwind(|| fixture_files(&dir, &[])).is_err());
    fs::remove_dir(dir.path().join("unexpected-directory")).unwrap();
    assert!(std::panic::catch_unwind(|| fixture_files(&dir, &[id(1)])).is_err());
}

#[test]
fn host_id_is_created_once_privately_and_survives_restart() {
    let dir = private_dir();
    let store = open(&dir);
    assert_eq!(store.host_id(), None);
    let created = store.ensure_host_id().unwrap();
    assert_eq!(store.ensure_host_id().unwrap(), created, "stable");
    drop(store);
    let store = open(&dir);
    assert_eq!(store.host_id(), Some(created));
    for file in fixture_files(&dir, &[]) {
        let mode = fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "{file:?} must be owner-only");
    }
}

#[test]
fn rejects_shared_or_symlinked_state_and_a_second_owner() {
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(SiwcStore::open(dir.path(), Arc::new(FixtureKey)).is_err());

    let dir = private_dir();
    let _owner = open(&dir);
    assert!(
        SiwcStore::open(dir.path(), Arc::new(FixtureKey)).is_err(),
        "one credential-owning process per state directory"
    );
}

#[test]
fn registrations_are_encrypted_at_rest_and_round_trip() {
    let dir = private_dir();
    let store = open(&dir);
    store.ensure_host_id().unwrap();
    let creds = credentials("https://issuer.example", 4_000_000_000);
    store.insert(&id(1), "Personal", creds.clone()).unwrap();
    store
        .set_models(
            &id(1),
            vec![SiwcModel {
                slug: "model-a".into(),
                display_name: None,
            }],
        )
        .unwrap();
    drop(store);

    for file in fixture_files(&dir, &[id(1)]) {
        let bytes = fs::read(&file).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert_no_canary(&text);
        assert!(!text.contains(SUB), "identity is encrypted too: {file:?}");
        let mode = fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0);
    }

    let store = open(&dir);
    let view = store.registration(&id(1)).unwrap();
    assert_eq!(view.label, "Personal");
    assert_eq!(view.state, SiwcConnectionState::Ready);
    assert_eq!(view.models[0].slug, "model-a");
    assert_eq!(
        store.credentials(&id(1)).unwrap().access_token,
        CANARY_ACCESS
    );
}

#[test]
fn a_registration_cannot_be_replaced_or_duplicated() {
    let dir = private_dir();
    let store = open(&dir);
    let creds = credentials("https://issuer.example", 4_000_000_000);
    store.insert(&id(1), "A", creds.clone()).unwrap();
    assert_eq!(
        store.insert(&id(1), "A", creds.clone()).unwrap_err(),
        StoreError::Exists
    );
    assert_eq!(
        store.insert(&id(2), "dup", creds.clone()).unwrap_err(),
        StoreError::Exists,
        "same issuer/sub/client under a new id"
    );
    let mut other_account = creds.clone();
    other_account.account_sub = "another-sub".into();
    store.insert(&id(2), "B", other_account).unwrap();
}

#[test]
fn credential_updates_must_preserve_identity() {
    let dir = private_dir();
    let store = open(&dir);
    let creds = credentials("https://issuer.example", 4_000_000_000);
    store.insert(&id(1), "A", creds.clone()).unwrap();
    let mut rotated = creds.clone();
    rotated.access_token = "rotated".into();
    store.replace_credentials(&id(1), rotated).unwrap();
    let mut hijack = creds.clone();
    hijack.account_sub = "other".into();
    assert_eq!(
        store.replace_credentials(&id(1), hijack).unwrap_err(),
        StoreError::IdentityMismatch
    );
    assert_eq!(store.credentials(&id(1)).unwrap().access_token, "rotated");
}

#[test]
fn reauthorization_required_drops_usable_tokens_but_keeps_identity() {
    let dir = private_dir();
    let store = open(&dir);
    let creds = credentials("https://issuer.example", 4_000_000_000);
    store.insert(&id(1), "A", creds.clone()).unwrap();
    store.require_reauthorization(&id(1)).unwrap();
    assert_eq!(store.credentials(&id(1)), None);
    let view = store.registration(&id(1)).unwrap();
    assert_eq!(view.state, SiwcConnectionState::ReauthorizationRequired);
    let identity = store.identity(&id(1)).unwrap();
    assert_eq!(identity.client_id, ISSUED_CLIENT);
    assert_eq!(identity.account_sub, SUB);
    let returning = store.returning_identity(&id(1)).unwrap();
    assert_eq!(returning.client_id, ISSUED_CLIENT);
    assert_eq!(returning.issuer, "https://issuer.example");
    assert_eq!(returning.account_sub, SUB);
    assert_eq!(
        returning.id_token_hint, creds.id_token,
        "last verified ID token retained (sealed) as the returning-login hint"
    );
    drop(store);
    let store = open(&dir);
    assert_eq!(
        store.returning_identity(&id(1)).unwrap().id_token_hint,
        creds.id_token,
        "hint survives restart"
    );

    // A returning sign-in for the same identity restores the registration.
    store.reauthorize(&id(1), creds.clone()).unwrap();
    assert_eq!(
        store.registration(&id(1)).unwrap().state,
        SiwcConnectionState::Ready
    );
    // ... but never for another identity.
    store.require_reauthorization(&id(1)).unwrap();
    let mut other = creds;
    other.issuer = "https://other-issuer.example".into();
    assert_eq!(
        store.reauthorize(&id(1), other).unwrap_err(),
        StoreError::IdentityMismatch
    );
    assert_eq!(store.credentials(&id(1)), None);
}

#[test]
fn disabled_and_transfer_pending_survive_restart() {
    let dir = private_dir();
    let store = open(&dir);
    let creds = credentials("https://issuer.example", 4_000_000_000);
    store.insert(&id(1), "A", creds.clone()).unwrap();
    let mut b = creds;
    b.account_sub = "b".into();
    store.insert(&id(2), "B", b).unwrap();
    store
        .set_state(&id(1), SiwcConnectionState::Disabled)
        .unwrap();
    store.begin_transfer(&id(2)).unwrap();
    assert_eq!(
        store
            .set_state(&id(1), SiwcConnectionState::TransferPending)
            .unwrap_err(),
        StoreError::Invalid,
        "transfer_pending is entered only through the transfer journal"
    );
    drop(store);
    let store = open(&dir);
    assert_eq!(
        store.registration(&id(1)).unwrap().state,
        SiwcConnectionState::Disabled
    );
    assert_eq!(
        store.registration(&id(2)).unwrap().state,
        SiwcConnectionState::TransferPending
    );
}

#[test]
fn removal_deletes_the_encrypted_record() {
    let dir = private_dir();
    let store = open(&dir);
    store
        .insert(
            &id(1),
            "A",
            credentials("https://issuer.example", 4_000_000_000),
        )
        .unwrap();
    store.remove(&id(1)).unwrap();
    assert!(store.registration(&id(1)).is_none());
    assert_eq!(store.remove(&id(1)).unwrap_err(), StoreError::NotFound);
    drop(store);
    assert!(open(&dir).registrations().is_empty());
}

#[test]
fn import_requires_and_preserves_the_runtime_host_id() {
    let dir = private_dir();
    let store = open(&dir);
    let local_host = host_id();
    let creds = credentials("https://issuer.example", 4_000_000_000);
    assert_eq!(creds.authorized_host_id, local_host);
    let bundle = SiwcBundle::new(id(7), "Transferred".into(), creds)
        .to_json()
        .unwrap();

    assert_eq!(
        store.import(&bundle).unwrap_err(),
        ImportError::HostIdMissing
    );
    let runtime_host = store.ensure_host_id().unwrap();
    assert_ne!(runtime_host, local_host, "host IDs differ by design");

    let imported = store.import(&bundle).unwrap();
    assert_eq!(imported, id(7));
    assert_eq!(store.host_id(), Some(runtime_host), "host ID preserved");
    assert_eq!(
        store.registration(&id(7)).unwrap().state,
        SiwcConnectionState::Ready
    );
    assert_eq!(
        store.credentials(&id(7)).unwrap().authorized_host_id,
        local_host,
        "authorizing host kept only as metadata"
    );
    assert_eq!(store.import(&bundle).unwrap_err(), ImportError::Exists);
}

fn record_path(dir: &tempfile::TempDir, id: &RegistrationId) -> std::path::PathBuf {
    dir.path()
        .join("rook-siwc-v1/registrations")
        .join(format!("{}.json", id.as_str()))
}

fn two_registrations(dir: &tempfile::TempDir) {
    let store = open(dir);
    let a = credentials("https://issuer.example", 4_000_000_000);
    let mut b = a.clone();
    b.account_sub = "b-sub".into();
    store.insert(&id(1), "A", a).unwrap();
    store.insert(&id(2), "B", b).unwrap();
}

#[test]
fn swapped_record_files_are_rejected_on_load() {
    let dir = private_dir();
    two_registrations(&dir);
    // Ciphertext of registration 1 placed under registration 2's name.
    fs::copy(record_path(&dir, &id(1)), record_path(&dir, &id(2))).unwrap();
    let error = SiwcStore::open(dir.path(), Arc::new(FixtureKey)).unwrap_err();
    assert!(error.to_string().contains("registration"), "{error}");
}

#[test]
fn duplicate_identities_across_records_are_rejected_on_load() {
    let dir = private_dir();
    let store = open(&dir);
    store
        .insert(
            &id(1),
            "A",
            credentials("https://issuer.example", 4_000_000_000),
        )
        .unwrap();
    drop(store);
    // Forge a second record that carries the same identity under another id.
    let raw = fs::read_to_string(record_path(&dir, &id(1))).unwrap();
    let mut record: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let sealed = FixtureKey
        .decrypt(record["sealed"].as_str().unwrap())
        .unwrap();
    let mut sealed: serde_json::Value = serde_json::from_str(&sealed).unwrap();
    sealed["registration_id"] = serde_json::json!(id(2).as_str());
    record["sealed"] = serde_json::json!(FixtureKey.encrypt(&sealed.to_string()).unwrap());
    write_private(&record_path(&dir, &id(2)), &record.to_string());
    assert!(SiwcStore::open(dir.path(), Arc::new(FixtureKey)).is_err());
}

fn write_private(path: &std::path::Path, contents: &str) {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .unwrap();
    file.write_all(contents.as_bytes()).unwrap();
}

/// Rewrite the non-secret part of a record (label, state, models).
fn tamper(
    dir: &tempfile::TempDir,
    rid: &RegistrationId,
    edit: impl FnOnce(&mut serde_json::Value),
) {
    let path = record_path(dir, rid);
    let mut record: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    edit(&mut record);
    write_private(&path, &record.to_string());
}

#[test]
fn inconsistent_or_unbounded_records_are_rejected_on_load() {
    type Edit = Box<dyn Fn(&mut serde_json::Value)>;
    let cases: Vec<Edit> = vec![
        Box::new(|r| r["label"] = serde_json::json!("")),
        Box::new(|r| r["label"] = serde_json::json!("x".repeat(500))),
        Box::new(|r| r["state"] = serde_json::json!("not_configured")),
        Box::new(|r| {
            r["models"] = serde_json::json!((0..300)
                .map(|n| serde_json::json!({"slug": format!("m{n}")}))
                .collect::<Vec<_>>())
        }),
        Box::new(|r| r["models"] = serde_json::json!([{"slug": "bad slug/../"}])),
    ];
    for (n, edit) in cases.into_iter().enumerate() {
        let dir = private_dir();
        two_registrations(&dir);
        tamper(&dir, &id(1), |r| edit(r));
        assert!(
            SiwcStore::open(dir.path(), Arc::new(FixtureKey)).is_err(),
            "case {n} must fail closed"
        );
    }
}

#[test]
fn sealed_identity_must_match_enclosed_credentials() {
    let dir = private_dir();
    two_registrations(&dir);
    let path = record_path(&dir, &id(1));
    let mut record: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let sealed = FixtureKey
        .decrypt(record["sealed"].as_str().unwrap())
        .unwrap();
    let mut sealed: serde_json::Value = serde_json::from_str(&sealed).unwrap();
    sealed["identity"]["account_sub"] = serde_json::json!("someone-else");
    record["sealed"] = serde_json::json!(FixtureKey.encrypt(&sealed.to_string()).unwrap());
    write_private(&path, &record.to_string());
    assert!(SiwcStore::open(dir.path(), Arc::new(FixtureKey)).is_err());
}

#[test]
fn ready_state_without_credentials_is_rejected_on_load() {
    let dir = private_dir();
    let store = open(&dir);
    store
        .insert(
            &id(1),
            "A",
            credentials("https://issuer.example", 4_000_000_000),
        )
        .unwrap();
    store.require_reauthorization(&id(1)).unwrap();
    drop(store);
    tamper(&dir, &id(1), |r| r["state"] = serde_json::json!("ready"));
    assert!(SiwcStore::open(dir.path(), Arc::new(FixtureKey)).is_err());
}

#[test]
fn symlinked_lock_host_id_and_record_files_are_never_followed() {
    use std::os::unix::fs::symlink;
    // Lock file replaced by a symlink.
    let dir = private_dir();
    drop(open(&dir));
    let outside = private_dir();
    let target = outside.path().join("victim");
    fs::write(&target, b"").unwrap();
    let lock = dir.path().join("rook-siwc-v1/instance.lock");
    fs::remove_file(&lock).unwrap();
    symlink(&target, &lock).unwrap();
    assert!(SiwcStore::open(dir.path(), Arc::new(FixtureKey)).is_err());

    // host-id replaced by a symlink to a valid-looking file.
    let dir = private_dir();
    drop(open(&dir));
    let fake = outside.path().join("fake-host");
    fs::write(&fake, host_id().as_str()).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&fake, dir.path().join("rook-siwc-v1/host-id")).unwrap();
    let store = open(&dir);
    assert_eq!(store.host_id(), None, "a symlinked host-id is not trusted");
    assert!(
        store.ensure_host_id().is_err(),
        "and never replaced silently"
    );
    drop(store);

    // Registration record replaced by a symlink.
    let dir = private_dir();
    two_registrations(&dir);
    let moved = outside.path().join("record");
    fs::rename(record_path(&dir, &id(1)), &moved).unwrap();
    symlink(&moved, record_path(&dir, &id(1))).unwrap();
    assert!(SiwcStore::open(dir.path(), Arc::new(FixtureKey)).is_err());
}

#[test]
fn host_id_is_created_exclusively_and_an_invalid_or_empty_id_blocks() {
    let dir = private_dir();
    drop(open(&dir));
    let root = dir.path().join("rook-siwc-v1");

    // First creation: owner-only, exact contents, no temp file.
    let store = open(&dir);
    let created = store.ensure_host_id().unwrap();
    assert!(!root.join("host-id.tmp").exists(), "no temp file is used");
    let mode = fs::metadata(root.join("host-id"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(
        fs::read_to_string(root.join("host-id")).unwrap().trim(),
        created.as_str()
    );
    drop(store);

    // Zero bytes does not prove the ID was never used (truncation, crash after
    // first use): an empty host-id blocks, stays intact and no ID is minted,
    // with or without existing registrations.
    for with_registration in [false, true] {
        let dir = private_dir();
        let store = open(&dir);
        if with_registration {
            store.ensure_host_id().unwrap();
            store
                .insert(
                    &id(9),
                    "Existing",
                    credentials("https://issuer.example", 4_000_000_000),
                )
                .unwrap();
        }
        drop(store);
        let root = dir.path().join("rook-siwc-v1");
        fs::write(root.join("host-id"), "").unwrap();
        fs::set_permissions(root.join("host-id"), fs::Permissions::from_mode(0o600)).unwrap();
        let store = open(&dir);
        assert_eq!(store.host_id(), None);
        assert!(
            store.ensure_host_id().is_err(),
            "blocked: {with_registration}"
        );
        assert!(store.ensure_host_id().is_err(), "still blocked");
        assert_eq!(fs::read_to_string(root.join("host-id")).unwrap(), "");
        if with_registration {
            assert!(
                store.registration(&id(9)).is_some(),
                "registration untouched"
            );
        }
    }

    // An existing but invalid regular file (e.g. torn by an external writer) is
    // never replaced: the store fails closed instead of minting a new ID.
    let dir = private_dir();
    drop(open(&dir));
    let root = dir.path().join("rook-siwc-v1");
    fs::write(root.join("host-id"), "not-a-host-id").unwrap();
    fs::set_permissions(root.join("host-id"), fs::Permissions::from_mode(0o600)).unwrap();
    let store = open(&dir);
    assert_eq!(store.host_id(), None);
    assert!(store.ensure_host_id().is_err());
    assert_eq!(
        fs::read_to_string(root.join("host-id")).unwrap(),
        "not-a-host-id",
        "unchanged"
    );
}

#[test]
fn first_host_id_creation_is_serialized() {
    let dir = private_dir();
    let store = Arc::new(open(&dir));
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let store = store.clone();
            std::thread::spawn(move || store.ensure_host_id().unwrap())
        })
        .collect();
    let ids: Vec<HostId> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert!(ids.windows(2).all(|w| w[0] == w[1]), "{ids:?}");
    assert_eq!(store.host_id(), Some(ids[0].clone()));
}

/// Temporarily obstruct the private fixture directory so both writes and
/// record removal fail, even under UID 0 (which bypasses chmod-based denial).
/// Keep the original encrypted records intact for restoration and reload.
pub struct BlockedRegistrationDirectory {
    path: std::path::PathBuf,
    backup: std::path::PathBuf,
}
impl BlockedRegistrationDirectory {
    pub fn new(dir: &tempfile::TempDir) -> Self {
        let path = dir.path().join("rook-siwc-v1/registrations");
        let backup = path.with_file_name("registrations-test-backup");
        assert!(!backup.exists());
        fs::rename(&path, &backup).unwrap();
        // Construct the guard first, so an unexpected blocker-creation failure
        // also restores the fixture when unwinding.
        let guard = Self { path, backup };
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&guard.path)
            .unwrap();
        guard
    }
}
impl Drop for BlockedRegistrationDirectory {
    fn drop(&mut self) {
        // If construction failed before the blocker existed, still restore.
        let _ = fs::remove_file(&self.path);
        let restored = fs::rename(&self.backup, &self.path);
        if !std::thread::panicking() {
            restored.expect("restore the private registrations fixture");
        }
    }
}

#[test]
fn refresh_is_journaled_so_a_crash_after_rotation_never_resurrects_tokens() {
    let dir = private_dir();
    let store = open(&dir);
    let creds = credentials("https://issuer.example", 0);
    store.insert(&id(1), "A", creds.clone()).unwrap();

    let current = store.begin_refresh(&id(1)).unwrap();
    assert_eq!(current.refresh_token, CANARY_REFRESH);
    assert!(
        store.begin_refresh(&id(1)).is_err(),
        "one refresh owner per registration"
    );
    // Upstream rotated; persisting the rotated tokens fails.
    let mut rotated = creds.clone();
    rotated.access_token = "rotated-access".into();
    rotated.refresh_token = "rotated-refresh".into();
    {
        let _guard = BlockedRegistrationDirectory::new(&dir);
        assert_eq!(
            store.complete_refresh(&id(1), rotated).unwrap_err(),
            StoreError::Io
        );
    }
    assert_eq!(
        store.credentials(&id(1)),
        None,
        "dispatch invalidated in memory"
    );
    assert_eq!(
        store.registration(&id(1)).unwrap().state,
        SiwcConnectionState::ReauthorizationRequired
    );
    drop(store);
    let store = open(&dir);
    assert_eq!(
        store.credentials(&id(1)),
        None,
        "no resurrection on restart"
    );
    assert_eq!(
        store.registration(&id(1)).unwrap().state,
        SiwcConnectionState::ReauthorizationRequired
    );
}

#[test]
fn refresh_that_cannot_be_journaled_never_starts() {
    let dir = private_dir();
    let store = open(&dir);
    store
        .insert(&id(1), "A", credentials("https://issuer.example", 0))
        .unwrap();
    let _guard = BlockedRegistrationDirectory::new(&dir);
    assert_eq!(store.begin_refresh(&id(1)).unwrap_err(), StoreError::Io);
    assert_eq!(
        store.registration(&id(1)).unwrap().state,
        SiwcConnectionState::Ready,
        "nothing was sent upstream; the existing tokens remain valid"
    );
}

#[test]
fn successful_and_transient_refresh_outcomes_restore_ready() {
    let dir = private_dir();
    let store = open(&dir);
    let creds = credentials("https://issuer.example", 0);
    store.insert(&id(1), "A", creds.clone()).unwrap();
    store.begin_refresh(&id(1)).unwrap();
    store.abort_refresh(&id(1)).unwrap();
    assert_eq!(
        store.registration(&id(1)).unwrap().state,
        SiwcConnectionState::Ready
    );
    store.begin_refresh(&id(1)).unwrap();
    let mut rotated = creds;
    rotated.refresh_token = "rotated".into();
    store.complete_refresh(&id(1), rotated).unwrap();
    drop(store);
    let store = open(&dir);
    assert_eq!(store.credentials(&id(1)).unwrap().refresh_token, "rotated");
    assert_eq!(
        store.registration(&id(1)).unwrap().state,
        SiwcConnectionState::Ready
    );
}

#[test]
fn disconnect_stops_dispatch_first_and_cleanup_failure_never_resurrects() {
    let dir = private_dir();
    let store = open(&dir);
    store
        .insert(
            &id(1),
            "A",
            credentials("https://issuer.example", 4_000_000_000),
        )
        .unwrap();
    let for_revocation = store.begin_disconnect(&id(1)).unwrap().unwrap();
    assert_eq!(for_revocation.refresh_token, CANARY_REFRESH);
    assert_eq!(
        store.credentials(&id(1)),
        None,
        "no dispatch while revoking"
    );

    {
        let _guard = BlockedRegistrationDirectory::new(&dir);
        assert_eq!(
            store.finish_disconnect(&id(1), true).unwrap_err(),
            StoreError::Io
        );
    }
    let view = store.registration(&id(1)).unwrap();
    assert_eq!(
        view.state,
        SiwcConnectionState::Disconnected,
        "revocation was confirmed"
    );
    assert_eq!(store.credentials(&id(1)), None);
    drop(store);
    let store = open(&dir);
    assert_eq!(
        store.credentials(&id(1)),
        None,
        "tombstone survives restart"
    );
    assert!(!store.registration(&id(1)).unwrap().state.dispatchable());
    // A later cleanup succeeds and removes the tombstone.
    store.finish_disconnect(&id(1), false).unwrap();
    assert!(store.registration(&id(1)).is_none());
}

#[test]
fn completed_disconnect_removes_the_record() {
    let dir = private_dir();
    let store = open(&dir);
    store
        .insert(
            &id(1),
            "A",
            credentials("https://issuer.example", 4_000_000_000),
        )
        .unwrap();
    store.begin_disconnect(&id(1)).unwrap();
    store.finish_disconnect(&id(1), true).unwrap();
    assert!(store.registration(&id(1)).is_none());
    drop(store);
    assert!(open(&dir).registrations().is_empty());
}

#[test]
fn enabling_requires_usable_credentials() {
    let dir = private_dir();
    let store = open(&dir);
    store
        .insert(
            &id(1),
            "A",
            credentials("https://issuer.example", 4_000_000_000),
        )
        .unwrap();
    store.require_reauthorization(&id(1)).unwrap();
    assert_eq!(
        store
            .set_state(&id(1), SiwcConnectionState::Ready)
            .unwrap_err(),
        StoreError::Invalid
    );
}

#[test]
fn invalid_bundles_are_rejected_without_side_effects_or_echo() {
    let dir = private_dir();
    let store = open(&dir);
    store.ensure_host_id().unwrap();
    for raw in [
        String::new(),
        "{".to_owned(),
        format!("{{\"secret\":\"{CANARY_REFRESH}\"}}"),
        "x".repeat(rook_core::siwc::MAX_BUNDLE_BYTES + 1),
    ] {
        let error = store.import(&raw).unwrap_err();
        assert!(matches!(error, ImportError::Bundle(_)), "{error:?}");
        assert_no_canary(&format!("{error} {error:?}"));
    }
    assert!(store.registrations().is_empty());
    let _ = HostId::generate();
}

#[test]
fn records_load_only_under_their_canonical_name() {
    for name in [
        // Non-canonical spellings of a valid UUID.
        "0B6F0C1E-7C3A-4F5E-9D2A-1A2B3C4D5E01.json",
        "{0b6f0c1e-7c3a-4f5e-9d2a-1a2b3c4d5e01}.json",
        // Traversal-looking and unrelated names.
        "..json",
        "notes.txt",
    ] {
        let dir = private_dir();
        two_registrations(&dir);
        fs::copy(
            record_path(&dir, &id(1)),
            dir.path().join("rook-siwc-v1/registrations").join(name),
        )
        .unwrap();
        assert!(
            SiwcStore::open(dir.path(), Arc::new(FixtureKey)).is_err(),
            "case {name} must fail closed"
        );
    }
    // Canonical records still load from their rebuilt path.
    let dir = private_dir();
    two_registrations(&dir);
    assert_eq!(open(&dir).registrations().len(), 2);
}

#[test]
fn administrative_transitions_never_leave_transfer_pending() {
    let dir = private_dir();
    let store = open(&dir);
    store
        .insert(
            &id(1),
            "A",
            credentials("https://issuer.example", 4_000_000_000),
        )
        .unwrap();
    store.begin_transfer(&id(1)).unwrap();
    for target in [SiwcConnectionState::Ready, SiwcConnectionState::Disabled] {
        assert_eq!(
            store.set_state(&id(1), target).unwrap_err(),
            StoreError::Invalid,
            "{target:?} would bypass explicit transfer reconciliation"
        );
        assert_eq!(
            store.registration(&id(1)).unwrap().state,
            SiwcConnectionState::TransferPending
        );
    }
    drop(store);
    let store = open(&dir);
    assert_eq!(
        store.registration(&id(1)).unwrap().state,
        SiwcConnectionState::TransferPending,
        "nothing persisted"
    );
    // Ordinary administrative transitions still work.
    let mut other = credentials("https://issuer.example", 4_000_000_000);
    other.account_sub = "b".into();
    store.insert(&id(2), "B", other).unwrap();
    store
        .set_state(&id(2), SiwcConnectionState::Disabled)
        .unwrap();
    store.set_state(&id(2), SiwcConnectionState::Ready).unwrap();
}

#[test]
fn disconnect_journal_failure_is_reported_before_any_revocation() {
    let dir = private_dir();
    let store = open(&dir);
    store
        .insert(
            &id(1),
            "A",
            credentials("https://issuer.example", 4_000_000_000),
        )
        .unwrap();
    {
        let _guard = BlockedRegistrationDirectory::new(&dir);
        assert_eq!(
            store.begin_disconnect(&id(1)).unwrap_err(),
            StoreError::Io,
            "no revocation credentials without a durable tombstone"
        );
    }
    assert_eq!(store.credentials(&id(1)), None, "dispatch stays stopped");
    assert_eq!(
        store.registration(&id(1)).unwrap().state,
        SiwcConnectionState::RevocationUnconfirmed
    );
    // The retained revocation credentials can never be re-enabled.
    for target in [
        SiwcConnectionState::Ready,
        SiwcConnectionState::Disabled,
        SiwcConnectionState::TemporarilyUnavailable,
    ] {
        assert_eq!(
            store.set_state(&id(1), target).unwrap_err(),
            StoreError::Invalid,
            "{target:?}"
        );
    }
    assert_eq!(store.credentials(&id(1)), None);
    // Storage recovered: the retry journals and yields the revocation token.
    let retry = store.begin_disconnect(&id(1)).unwrap().unwrap();
    assert_eq!(retry.refresh_token, CANARY_REFRESH);
    store.finish_disconnect(&id(1), true).unwrap();
    drop(store);
    assert!(open(&dir).registrations().is_empty());
}
