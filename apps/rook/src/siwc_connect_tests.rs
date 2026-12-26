//! Guided connect CLI: synthetic stores, injected consent/login/channel
//! seams and `/bin/sh` stand-ins for SSH. No OAuth, SSH or provider call.

use std::cell::Cell;
use std::time::{Duration, Instant};

use providers_openai::siwc::connect::PreflightFailure;
use providers_openai::siwc::local_key::{OpenMode, KEY_FILE};
use providers_openai::siwc::transfer::{GuidedChannel, TransferOutcome};
use rook_core::siwc::{
    HostId, RegistrationId, SiwcConnectionState, SiwcCredentials, SIWC_REQUESTED_SCOPES,
};

use super::*;

const HOST: &str = "urn:uuid:aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const CANARY_REFRESH: &str = "synthetic-connect-refresh-canary";

fn credentials() -> SiwcCredentials {
    SiwcCredentials {
        client_id: "issued-client-synthetic".into(),
        access_token: format!("synthetic-access-{}", RegistrationId::generate()),
        refresh_token: CANARY_REFRESH.into(),
        id_token: None,
        expires_at: 4_000_000_000,
        granted_scopes: SIWC_REQUESTED_SCOPES
            .split_whitespace()
            .map(str::to_owned)
            .collect(),
        issuer: "https://issuer.example".into(),
        account_sub: "synthetic-subject".into(),
        email: None,
        authorized_host_id: HostId::generate(),
    }
}

fn request(account: Option<&RegistrationId>) -> ConnectRequest {
    ConnectRequest::parse(
        "admin@rook-vm",
        HOST,
        account.map(RegistrationId::as_str),
        None,
    )
    .unwrap()
}

fn guided(dir: &tempfile::TempDir) -> GuidedStore {
    open_guided_store(&dir.path().join("siwc-connect"), OpenMode::CreateIfMissing).unwrap()
}

struct Scripted {
    preflight: Result<(), PreflightFailure>,
    outcome: TransferOutcome,
    delivered: usize,
}

impl GuidedChannel for Scripted {
    fn preflight(&mut self) -> Result<(), PreflightFailure> {
        self.preflight.clone()
    }
    fn deliver(&mut self, _id: &RegistrationId, _json: &str) -> TransferOutcome {
        self.delivered += 1;
        self.outcome.clone()
    }
}

fn scripted(preflight: Result<(), PreflightFailure>, outcome: TransferOutcome) -> Scripted {
    Scripted {
        preflight,
        outcome,
        delivered: 0,
    }
}

// ------------------------------------------------------------ arguments

#[test]
fn targets_host_ids_accounts_and_labels_are_validated_up_front() {
    assert!(ConnectRequest::parse("admin@rook-vm", HOST, None, Some("Personal")).is_ok());
    for (to, host, account, label) in [
        ("-oProxyCommand=sh", HOST, None, None),
        ("admin@rook-vm;id", HOST, None, None),
        (
            "admin@rook-vm",
            "urn:uuid:AAAAAAAA-BBBB-4CCC-8DDD-EEEEEEEEEEEE",
            None,
            None,
        ),
        (
            "admin@rook-vm",
            "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee",
            None,
            None,
        ),
        ("admin@rook-vm", "", None, None),
        ("admin@rook-vm", HOST, Some("not-a-uuid"), None),
        ("admin@rook-vm", HOST, None, Some("bad\nlabel")),
        ("admin@rook-vm", HOST, None, Some("   ")),
    ] {
        assert!(
            ConnectRequest::parse(to, host, account, label).is_err(),
            "{to:?} {host:?} {account:?} {label:?}"
        );
    }
}

#[test]
fn the_default_home_is_the_dedicated_directory() {
    let home = default_connect_home().unwrap();
    assert!(home.ends_with(".cortex/rook/siwc-connect"), "{home:?}");
}

// ---------------------------------------------------- dedicated store

#[test]
fn the_dedicated_store_uses_its_own_key_and_survives_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let id = RegistrationId::generate();
    {
        let guided = guided(&dir);
        guided.store.insert(&id, "Personal", credentials()).unwrap();
    }
    let home = dir.path().join("siwc-connect");
    let key = std::fs::read_to_string(home.join(KEY_FILE)).unwrap();
    // Sealed records never contain the plaintext credential.
    for entry in std::fs::read_dir(home.join("rook-siwc-v1/registrations")).unwrap() {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains(CANARY_REFRESH));
    }
    let reopened = open_guided_store(&home, OpenMode::ExistingOnly).unwrap();
    assert_eq!(
        reopened.store.registration(&id).unwrap().state,
        SiwcConnectionState::Ready
    );
    assert_eq!(std::fs::read_to_string(home.join(KEY_FILE)).unwrap(), key);
}

#[test]
fn status_and_reconciliation_never_initialize_a_store() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("siwc-connect");
    assert!(open_guided_store(&home, OpenMode::ExistingOnly).is_err());
    assert!(std::fs::symlink_metadata(&home).is_err());
}

#[test]
fn existing_only_rejects_partially_initialized_storage_without_repairing_it() {
    use providers_openai::siwc::local_key::ConnectHome;
    use std::fs;
    use std::os::unix::fs::DirBuilderExt;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("guided");
    drop(ConnectHome::open(&home, OpenMode::CreateIfMissing).unwrap());
    let root = home.join("rook-siwc-v1");
    assert!(open_guided_store(&home, OpenMode::ExistingOnly).is_err());
    assert!(!root.exists());
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    assert!(open_guided_store(&home, OpenMode::ExistingOnly).is_err());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    // Consent-driven creation can repair an interrupted initialization.
    drop(open_guided_store(&home, OpenMode::CreateIfMissing).unwrap());
    fs::remove_dir(root.join("registrations")).unwrap();
    assert!(open_guided_store(&home, OpenMode::ExistingOnly).is_err());
    assert!(!root.join("registrations").exists());
}

#[test]
fn a_replaced_key_cannot_open_existing_registrations() {
    let dir = tempfile::tempdir().unwrap();
    {
        let guided = guided(&dir);
        guided
            .store
            .insert(&RegistrationId::generate(), "Personal", credentials())
            .unwrap();
    }
    let home = dir.path().join("siwc-connect");
    let other = tempfile::tempdir().unwrap();
    drop(guided(&other));
    let foreign = std::fs::read(other.path().join("siwc-connect").join(KEY_FILE)).unwrap();
    std::fs::write(home.join(KEY_FILE), foreign).unwrap();
    assert!(open_guided_store(&home, OpenMode::CreateIfMissing).is_err());
}

// ------------------------------------------------------- orchestration

#[tokio::test]
async fn declined_consent_signs_in_and_contacts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let guided = guided(&dir);
    let logins = Cell::new(0);
    let channels = Cell::new(0);
    let result = run_connect(
        &guided.store,
        &request(None),
        |_| false,
        |_| {
            logins.set(logins.get() + 1);
            async { anyhow::bail!("unused") }
        },
        || {
            channels.set(channels.get() + 1);
            scripted(Ok(()), TransferOutcome::Imported)
        },
    )
    .await;
    assert!(result.is_err());
    assert_eq!((logins.get(), channels.get()), (0, 0));
    assert!(guided.store.registrations().is_empty());
}

#[tokio::test]
async fn the_consent_prompt_names_target_host_and_browser_boundary() {
    let text = consent_text(&request(None));
    assert!(text.contains("admin@rook-vm"));
    assert!(text.contains(HOST));
    assert!(text.contains("Continue with ChatGPT"));
    assert!(text.contains("browser"));
    let resumed = consent_text(&request(Some(&RegistrationId::generate())));
    assert!(
        !resumed.contains("Continue with ChatGPT"),
        "no new browser consent on resume"
    );
}

#[tokio::test]
async fn a_new_connection_signs_in_then_imports_and_removes_the_local_copy() {
    let dir = tempfile::tempdir().unwrap();
    let guided = guided(&dir);
    let store = guided.store.clone();
    let consented = Cell::new(None::<String>);
    let result = run_connect(
        &guided.store,
        &request(None),
        |text| {
            consented.set(Some(text.to_owned()));
            true
        },
        |label| async move {
            assert_eq!(label, None);
            let id = RegistrationId::generate();
            store.insert(&id, "ChatGPT", credentials())?;
            Ok(id)
        },
        || scripted(Ok(()), TransferOutcome::Imported),
    )
    .await
    .unwrap();
    let ConnectResult::Imported(id) = &result else {
        panic!("expected import, got {result:?}");
    };
    assert!(guided.store.registration(id).is_none());
    assert!(consented.take().is_some());
    let report = result.report(&request(None)).unwrap();
    assert!(report.contains(id.as_str()));
}

#[tokio::test]
async fn resuming_a_ready_registration_skips_the_browser() {
    let dir = tempfile::tempdir().unwrap();
    let guided = guided(&dir);
    let id = RegistrationId::generate();
    guided.store.insert(&id, "Personal", credentials()).unwrap();
    let result = run_connect(
        &guided.store,
        &request(Some(&id)),
        |_| true,
        |_| async { panic!("no browser sign-in when resuming") },
        || {
            scripted(
                Err(PreflightFailure::LegacyImporter),
                TransferOutcome::Imported,
            )
        },
    )
    .await
    .unwrap();
    assert_eq!(
        result,
        ConnectResult::NotVerified(id.clone(), PreflightFailure::LegacyImporter)
    );
    assert_eq!(
        guided.store.registration(&id).unwrap().state,
        SiwcConnectionState::Ready
    );
    let message = result.report(&request(Some(&id))).unwrap_err();
    assert!(message.contains("Nothing was sent"), "{message}");
    assert!(
        message.contains(&format!(
            "rook auth siwc connect --account {id} --to admin@rook-vm --expect-host-id {HOST}"
        )),
        "{message}"
    );
}

#[tokio::test]
async fn a_pending_transfer_is_never_retried() {
    let dir = tempfile::tempdir().unwrap();
    let guided = guided(&dir);
    let id = RegistrationId::generate();
    guided.store.insert(&id, "Personal", credentials()).unwrap();
    guided.store.begin_transfer(&id).unwrap();
    let channels = Cell::new(0);
    let error = run_connect(
        &guided.store,
        &request(Some(&id)),
        |_| panic!("no consent is asked for a pending transfer"),
        |_| async { panic!("no sign-in") },
        || {
            channels.set(channels.get() + 1);
            scripted(Ok(()), TransferOutcome::Imported)
        },
    )
    .await
    .unwrap_err()
    .to_string();
    assert_eq!(channels.get(), 0);
    assert!(error.contains("rook auth siwc connect-status"), "{error}");
    assert!(
        error.contains(&format!(
            "rook auth siwc connect-resolve --account {id} --imported"
        )),
        "{error}"
    );
    assert_eq!(
        guided.store.registration(&id).unwrap().state,
        SiwcConnectionState::TransferPending
    );
}

#[tokio::test]
async fn an_unknown_account_is_refused_before_consent() {
    let dir = tempfile::tempdir().unwrap();
    let guided = guided(&dir);
    let result = run_connect(
        &guided.store,
        &request(Some(&RegistrationId::generate())),
        |_| panic!("no consent for an unknown registration"),
        |_| async { panic!("no sign-in") },
        || scripted(Ok(()), TransferOutcome::Imported),
    )
    .await;
    assert!(result.is_err());
}

#[tokio::test]
async fn unknown_and_rejected_outcomes_give_exact_recovery_commands() {
    let dir = tempfile::tempdir().unwrap();
    let guided = guided(&dir);
    let id = RegistrationId::generate();
    guided.store.insert(&id, "Personal", credentials()).unwrap();
    let rejected = run_connect(
        &guided.store,
        &request(Some(&id)),
        |_| true,
        |_| async { panic!("no sign-in") },
        || scripted(Ok(()), TransferOutcome::Rejected),
    )
    .await
    .unwrap();
    assert_eq!(rejected, ConnectResult::Rejected(id.clone()));
    assert_eq!(
        guided.store.registration(&id).unwrap().state,
        SiwcConnectionState::Ready
    );

    let unknown = run_connect(
        &guided.store,
        &request(Some(&id)),
        |_| true,
        |_| async { panic!("no sign-in") },
        || scripted(Ok(()), TransferOutcome::Unknown),
    )
    .await
    .unwrap();
    assert_eq!(unknown, ConnectResult::Unknown(id.clone()));
    let message = unknown.report(&request(Some(&id))).unwrap_err();
    for command in [
        format!("rook auth siwc connect-resolve --account {id} --imported"),
        format!("rook auth siwc connect-resolve --account {id} --not-imported"),
        "rook auth siwc connect-status".to_owned(),
    ] {
        assert!(message.contains(&command), "{message}");
    }
    assert!(!message.contains(CANARY_REFRESH));

    resolve(&guided.store, id.as_str(), false).unwrap();
    assert_eq!(
        guided.store.registration(&id).unwrap().state,
        SiwcConnectionState::Ready
    );
}

// ---------------------------------------------------- SSH stand-ins

const CHALLENGE: &str = "cccccccccccccccccccccccccccccccccccccccccccc";

fn challenge() -> &'static str {
    &CHALLENGE[..43]
}

/// A `/bin/sh` importer stand-in that answers the hello correctly, then runs `after`.
fn importer(after: &str) -> String {
    format!(
        "read -r tag verb host nonce; \
         echo \"rook-siwc-connect/1 ready $host $nonce {c}\"; \
         read -r t v h n ch len; \
         {after}",
        c = challenge()
    )
}

fn channel(script: &str, preflight: Duration) -> SshGuidedChannel {
    SshGuidedChannel::spawn(
        "/bin/sh",
        &["-c".to_owned(), script.to_owned()],
        HostId::parse(HOST).unwrap(),
        preflight,
        Duration::from_secs(5),
    )
}

#[test]
fn the_ssh_channel_completes_a_verified_import() {
    let id = RegistrationId::generate();
    let script = importer(&format!(
        "head -c \"$len\" >/dev/null; echo \"rook-siwc-connect/1 imported {id} {c}\"",
        c = challenge()
    ));
    let mut ch = channel(&script, Duration::from_secs(5));
    ch.preflight().unwrap();
    assert_eq!(ch.deliver(&id, "{\"bundle\":1}"), TransferOutcome::Imported);
}

#[test]
fn the_ssh_channel_classifies_rejections_and_ambiguity() {
    let id = RegistrationId::generate();
    let rejected = importer(&format!(
        "head -c \"$len\" >/dev/null; echo \"rook-siwc-connect/1 rejected registration_exists {c}\"; exit 3",
        c = challenge()
    ));
    let mut ch = channel(&rejected, Duration::from_secs(5));
    ch.preflight().unwrap();
    assert_eq!(ch.deliver(&id, "{}"), TransferOutcome::Rejected);

    for after in [
        "head -c \"$len\" >/dev/null; exit 255".to_owned(),
        "cat >/dev/null; exec sleep 30".to_owned(),
        format!(
            "cat >/dev/null; echo \"rook-siwc-connect/1 imported {id} {c}\"; sleep 30 & exit 0",
            c = challenge()
        ),
        format!(
            "cat >&2; echo \"rook-siwc-connect/1 imported {id} {c}\"; echo extra",
            c = challenge()
        ),
    ] {
        let started = Instant::now();
        let mut ch = channel(&importer(&after), Duration::from_secs(5));
        ch.preflight().unwrap();
        assert_eq!(
            ch.deliver(&id, &"x".repeat(1 << 16)),
            TransferOutcome::Unknown,
            "{after}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "{after} not bounded"
        );
    }
}

#[test]
fn the_ssh_channel_never_verifies_old_closed_or_missing_importers() {
    let started = Instant::now();
    // An old importer reads to EOF first: the preflight expires, bounded.
    let mut old = channel(
        "cat >/dev/null; echo 'rook-siwc-import: rejected malformed'; exit 3",
        Duration::from_millis(500),
    );
    assert_eq!(old.preflight(), Err(PreflightFailure::Expired));
    assert!(started.elapsed() < Duration::from_secs(3));

    let mut closed = channel("exit 255", Duration::from_secs(5));
    assert_eq!(closed.preflight(), Err(PreflightFailure::Closed));

    let mut legacy = channel(
        "read -r l; echo 'rook-siwc-import: rejected malformed'; exit 3",
        Duration::from_secs(5),
    );
    assert_eq!(legacy.preflight(), Err(PreflightFailure::LegacyImporter));

    let mut missing = SshGuidedChannel::spawn(
        "/nonexistent/ssh",
        &[],
        HostId::parse(HOST).unwrap(),
        Duration::from_secs(1),
        Duration::from_secs(1),
    );
    assert_eq!(missing.preflight(), Err(PreflightFailure::NotStarted));
}

#[test]
fn the_ssh_channel_sends_only_the_credential_free_hello_before_verification() {
    // The stand-in records everything it receives, then answers wrongly.
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("received");
    // `cat` keeps recording until the client closes stdin (fd 3: a
    // background job's own stdin would be /dev/null in `sh -c`).
    let script = format!(
        "exec 3<&0; cat <&3 > {log} & sleep 0.3; echo 'rook-siwc-connect/1 ready {other} x y'; wait",
        log = log.display(),
        other = "urn:uuid:99999999-8888-4777-8666-555555555555"
    );
    let mut ch = channel(&script, Duration::from_secs(5));
    assert!(ch.preflight().is_err());
    drop(ch);
    std::thread::sleep(Duration::from_millis(800));
    let received = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(
        received.starts_with("rook-siwc-connect/1 hello "),
        "{received:?}"
    );
    assert_eq!(received.lines().count(), 1);
    assert!(!received.contains(CANARY_REFRESH));
}

#[test]
fn declining_fresh_connect_does_not_create_local_key_or_state() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("guided");
    assert!(prepare_guided_store(&home, &request(None), |_| false).is_err());
    assert!(!home.exists());
    assert!(prepare_guided_store(
        &home,
        &request(Some(&RegistrationId::generate())),
        |_| panic!("no consent before checking existing state")
    )
    .is_err());
    assert!(!home.exists());
}
