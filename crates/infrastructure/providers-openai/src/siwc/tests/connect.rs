//! Guided connect handshake: deterministic synthetic tests over in-process
//! pipes. No SSH, no OAuth, no provider; synthetic credentials only.

use std::io::{BufRead as _, BufReader, Read, Write};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rook_core::siwc::{HostId, RegistrationId, SiwcConnectionState, MAX_BUNDLE_BYTES};

use super::fixtures::*;
use super::store::{open, private_dir};
use crate::siwc::connect::{
    bundle_header, hello_frame, imported_frame, ready_frame, rejected_frame, serve_import,
    GuidedClient, ImportDeadlines, PreflightFailure, ProtocolToken, CONNECT_PROTOCOL,
};
use crate::siwc::store::SiwcStore;
use crate::siwc::transfer::{
    guided_transfer, GuidedChannel, GuidedOutcome, TransferError, TransferOutcome,
};

const OTHER_HOST: &str = "urn:uuid:99999999-8888-4777-8666-555555555555";

fn remote_host() -> HostId {
    HostId::parse("urn:uuid:aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee").unwrap()
}

fn local_ready() -> (tempfile::TempDir, SiwcStore, RegistrationId) {
    let dir = private_dir();
    let store = open(&dir);
    store.ensure_host_id().unwrap();
    let id = RegistrationId::generate();
    store
        .insert(
            &id,
            "Personal",
            credentials("https://issuer.example", 4_000_000_000),
        )
        .unwrap();
    (dir, store, id)
}

/// A remote store whose own host ID is written exactly like `ensure_host_id`
/// would, but with a known value so the test can name it.
fn remote_store(with_host: bool) -> (tempfile::TempDir, Arc<SiwcStore>) {
    let dir = private_dir();
    if with_host {
        let root = dir.path().join("rook-siwc-v1");
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        std::fs::write(root.join("host-id"), remote_host().as_str()).unwrap();
        std::fs::set_permissions(
            root.join("host-id"),
            std::os::unix::fs::PermissionsExt::from_mode(0o600),
        )
        .unwrap();
    }
    let store = Arc::new(open(&dir));
    (dir, store)
}

fn fast() -> ImportDeadlines {
    ImportDeadlines {
        classify: Duration::from_secs(5),
        frame: Duration::from_secs(5),
    }
}

/// The real importer running in a thread, connected by OS pipes; the
/// channel plays the SSH child.
struct PipeChannel {
    client: GuidedClient,
    server: Option<thread::JoinHandle<(i32, String)>>,
}

impl PipeChannel {
    fn to(remote: Arc<SiwcStore>, expected: HostId, deadlines: ImportDeadlines) -> Self {
        let (server_in, client_out) = std::io::pipe().unwrap();
        let (client_in, server_out) = std::io::pipe().unwrap();
        let server = thread::spawn(move || {
            let mut out = Recorder::new(server_out);
            let code = serve_import(&remote, server_in, &mut out, deadlines);
            let text = out.text();
            (code, text)
        });
        let client = GuidedClient::new(
            client_out,
            client_in,
            expected,
            Instant::now() + Duration::from_secs(10),
        );
        Self {
            client,
            server: Some(server),
        }
    }
}

impl GuidedChannel for PipeChannel {
    fn preflight(&mut self) -> Result<(), PreflightFailure> {
        self.client
            .preflight(Instant::now() + Duration::from_secs(5))
    }
    fn deliver(&mut self, id: &RegistrationId, bundle_json: &str) -> TransferOutcome {
        let stdout = self.client.deliver(bundle_json);
        let (code, _) = self.server.take().unwrap().join().unwrap();
        self.client.outcome(Some(code), stdout.as_deref(), id)
    }
}

/// Writer that forwards and records (stdout of the importer).
struct Recorder<W: Write> {
    inner: W,
    seen: Vec<u8>,
}
impl<W: Write> Recorder<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            seen: Vec::new(),
        }
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.seen).into_owned()
    }
}
impl<W: Write> Write for Recorder<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.seen.extend_from_slice(buf);
        self.inner.write_all(buf)?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

// ------------------------------------------------------------------ frames

#[test]
fn tokens_are_fresh_fixed_length_and_strictly_parsed() {
    let a = ProtocolToken::generate();
    let b = ProtocolToken::generate();
    assert_ne!(a, b);
    assert_eq!(a.as_str().len(), 43);
    assert_eq!(ProtocolToken::parse(a.as_str()), Some(a.clone()));
    for bad in [
        "",
        "short",
        &"a".repeat(44),
        &format!("{}=", &a.as_str()[..42]),
        &format!("{} ", &a.as_str()[..42]),
    ] {
        assert_eq!(ProtocolToken::parse(bad), None, "{bad:?}");
    }
}

#[test]
fn frames_have_one_exact_ascii_line_each() {
    let host = remote_host();
    let nonce = ProtocolToken::generate();
    let challenge = ProtocolToken::generate();
    let id = RegistrationId::generate();
    assert_eq!(
        hello_frame(&host, &nonce),
        format!("{CONNECT_PROTOCOL} hello {host} {}\n", nonce.as_str())
    );
    assert_eq!(
        ready_frame(&host, &nonce, &challenge),
        format!(
            "{CONNECT_PROTOCOL} ready {host} {} {}\n",
            nonce.as_str(),
            challenge.as_str()
        )
    );
    assert_eq!(
        bundle_header(&host, &nonce, &challenge, 12),
        format!(
            "{CONNECT_PROTOCOL} bundle {host} {} {} 12\n",
            nonce.as_str(),
            challenge.as_str()
        )
    );
    assert_eq!(
        imported_frame(&id, &challenge),
        format!("{CONNECT_PROTOCOL} imported {id} {}\n", challenge.as_str())
    );
    assert_eq!(
        rejected_frame("host_id_mismatch", None),
        format!("{CONNECT_PROTOCOL} rejected host_id_mismatch\n")
    );
}

// ------------------------------------------------------- end-to-end import

#[test]
fn a_verified_guided_import_moves_the_single_refresh_owner() {
    let (_l, local, id) = local_ready();
    let (_r, remote) = remote_store(true);
    let mut channel = PipeChannel::to(remote.clone(), remote_host(), fast());
    let outcome = guided_transfer(&local, &id, &mut channel).unwrap();
    assert_eq!(outcome, GuidedOutcome::Imported);
    assert!(local.registration(&id).is_none(), "local copy removed");
    assert_eq!(
        remote.registration(&id).unwrap().state,
        SiwcConnectionState::Ready
    );
    assert_eq!(
        remote.host_id(),
        Some(remote_host()),
        "runtime host ID kept"
    );
}

#[test]
fn a_wrong_runtime_never_receives_credentials_and_local_stays_ready() {
    let (_l, local, id) = local_ready();
    let (_r, remote) = remote_store(true);
    let other = HostId::parse(OTHER_HOST).unwrap();
    let mut channel = PipeChannel::to(remote.clone(), other, fast());
    let outcome = guided_transfer(&local, &id, &mut channel).unwrap();
    assert_eq!(
        outcome,
        GuidedOutcome::NotVerified(PreflightFailure::Rejected("host_id_mismatch".into()))
    );
    assert_eq!(
        local.registration(&id).unwrap().state,
        SiwcConnectionState::Ready
    );
    assert!(remote.registrations().is_empty());
    let (code, out) = channel.server.take().unwrap().join().unwrap();
    assert_eq!(code, 3);
    assert_eq!(
        out,
        format!("{CONNECT_PROTOCOL} rejected host_id_mismatch\n")
    );
}

#[test]
fn a_runtime_without_its_own_host_id_is_not_verified() {
    let (_l, local, id) = local_ready();
    let (_r, remote) = remote_store(false);
    let mut channel = PipeChannel::to(remote.clone(), remote_host(), fast());
    let outcome = guided_transfer(&local, &id, &mut channel).unwrap();
    assert_eq!(
        outcome,
        GuidedOutcome::NotVerified(PreflightFailure::Rejected("host_id_missing".into()))
    );
    assert!(
        remote.host_id().is_none(),
        "import never creates the host ID"
    );
    assert_eq!(
        local.registration(&id).unwrap().state,
        SiwcConnectionState::Ready
    );
}

#[test]
fn a_duplicate_import_is_a_confirmed_rejection_and_local_returns_to_ready() {
    let (_l, local, id) = local_ready();
    let (_r, remote) = remote_store(true);
    remote
        .insert(
            &id,
            "Personal",
            credentials("https://issuer.example", 4_000_000_000),
        )
        .unwrap();
    let mut channel = PipeChannel::to(remote.clone(), remote_host(), fast());
    let outcome = guided_transfer(&local, &id, &mut channel).unwrap();
    assert_eq!(outcome, GuidedOutcome::Rejected);
    assert_eq!(
        local.registration(&id).unwrap().state,
        SiwcConnectionState::Ready
    );
}

// --------------------------------------------- scripted fake destinations

/// A fake destination run in a thread: it receives everything the client
/// writes (recorded) and answers with `script`.
struct FakeDestination {
    client: GuidedClient,
    received: Arc<Mutex<Vec<u8>>>,
    exit: Option<i32>,
    worker: Option<thread::JoinHandle<()>>,
}

type Script = Box<dyn FnOnce(&mut dyn BufReadWrite) + Send>;

trait BufReadWrite {
    fn line(&mut self) -> Option<String>;
    fn rest(&mut self) -> Vec<u8>;
    fn say(&mut self, text: &str);
}

struct Ends {
    input: BufReader<RecordingReader>,
    output: std::io::PipeWriter,
}
impl BufReadWrite for Ends {
    fn line(&mut self) -> Option<String> {
        let mut line = String::new();
        match self.input.read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line),
        }
    }
    fn rest(&mut self) -> Vec<u8> {
        let mut bytes = Vec::new();
        let _ = self.input.read_to_end(&mut bytes);
        bytes
    }
    fn say(&mut self, text: &str) {
        let _ = self.output.write_all(text.as_bytes());
        let _ = self.output.flush();
    }
}

struct RecordingReader {
    inner: std::io::PipeReader,
    seen: Arc<Mutex<Vec<u8>>>,
}
impl Read for RecordingReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.seen.lock().unwrap().extend_from_slice(&buf[..n]);
        Ok(n)
    }
}

impl FakeDestination {
    fn new(expected: HostId, exit: Option<i32>, script: Script) -> Self {
        let (server_in, client_out) = std::io::pipe().unwrap();
        let (client_in, server_out) = std::io::pipe().unwrap();
        let received = Arc::new(Mutex::new(Vec::new()));
        let seen = received.clone();
        let worker = thread::spawn(move || {
            let mut ends = Ends {
                input: BufReader::new(RecordingReader {
                    inner: server_in,
                    seen,
                }),
                output: server_out,
            };
            script(&mut ends);
        });
        Self {
            client: GuidedClient::new(
                client_out,
                client_in,
                expected,
                Instant::now() + Duration::from_secs(5),
            ),
            received,
            exit,
            worker: Some(worker),
        }
    }

    fn received(&self) -> String {
        String::from_utf8_lossy(&self.received.lock().unwrap()).into_owned()
    }
}

impl GuidedChannel for FakeDestination {
    fn preflight(&mut self) -> Result<(), PreflightFailure> {
        self.client
            .preflight(Instant::now() + Duration::from_millis(700))
    }
    fn deliver(&mut self, id: &RegistrationId, bundle_json: &str) -> TransferOutcome {
        let stdout = self.client.deliver(bundle_json);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.client.outcome(self.exit, stdout.as_deref(), id)
    }
}

/// Parse the client's hello: (host, nonce).
fn hello_parts(line: &str) -> (String, String) {
    let parts: Vec<&str> = line.trim_end().split(' ').collect();
    assert_eq!(parts.len(), 4, "hello has four fields");
    assert_eq!(parts[0], CONNECT_PROTOCOL);
    assert_eq!(parts[1], "hello");
    (parts[2].to_owned(), parts[3].to_owned())
}

fn assert_not_verified(script: Script, expected: PreflightFailure) {
    let (_l, local, id) = local_ready();
    let mut fake = FakeDestination::new(remote_host(), Some(0), script);
    let outcome = guided_transfer(&local, &id, &mut fake).unwrap();
    assert_eq!(outcome, GuidedOutcome::NotVerified(expected));
    assert_eq!(
        local.registration(&id).unwrap().state,
        SiwcConnectionState::Ready,
        "the local registration stays ready"
    );
    let received = fake.received();
    assert_no_canary(&received);
    assert!(
        !received.contains(" bundle "),
        "no bundle frame before a verified preflight"
    );
}

#[test]
fn a_ready_frame_naming_another_host_is_refused_before_any_bundle() {
    assert_not_verified(
        Box::new(|io| {
            let (_, nonce) = hello_parts(&io.line().unwrap());
            let challenge = ProtocolToken::generate();
            io.say(&format!(
                "{CONNECT_PROTOCOL} ready {OTHER_HOST} {nonce} {}\n",
                challenge.as_str()
            ));
            io.rest();
        }),
        PreflightFailure::HostMismatch,
    );
}

#[test]
fn a_ready_frame_with_another_nonce_is_refused() {
    assert_not_verified(
        Box::new(|io| {
            let (host, _) = hello_parts(&io.line().unwrap());
            let replayed = ProtocolToken::generate();
            let challenge = ProtocolToken::generate();
            io.say(&format!(
                "{CONNECT_PROTOCOL} ready {host} {} {}\n",
                replayed.as_str(),
                challenge.as_str()
            ));
            io.rest();
        }),
        PreflightFailure::Malformed,
    );
}

#[test]
fn malformed_or_padded_ready_frames_are_refused() {
    for variant in 0..4 {
        assert_not_verified(
            Box::new(move |io| {
                let (host, nonce) = hello_parts(&io.line().unwrap());
                let challenge = ProtocolToken::generate();
                let ready = format!(
                    "{CONNECT_PROTOCOL} ready {host} {nonce} {}\n",
                    challenge.as_str()
                );
                match variant {
                    0 => io.say(&format!("banner\n{ready}")),
                    1 => io.say(&format!("{ready}extra\n")),
                    2 => io.say(&ready.replace(" ready ", "  ready ")),
                    _ => io.say(&format!("{CONNECT_PROTOCOL} ready {host} {nonce} short\n")),
                }
                io.rest();
            }),
            PreflightFailure::Malformed,
        );
    }
}

#[test]
fn an_old_importer_is_detected_without_a_legacy_fallback() {
    // An old importer treats the hello as a bundle and rejects it.
    assert_not_verified(
        Box::new(|io| {
            let _ = io.line();
            io.say("rook-siwc-import: rejected malformed\n");
        }),
        PreflightFailure::LegacyImporter,
    );
}

#[test]
fn a_silent_old_importer_waiting_for_eof_expires_without_a_bundle() {
    let started = Instant::now();
    assert_not_verified(
        Box::new(|io| {
            io.rest();
        }),
        PreflightFailure::Expired,
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_disconnect_before_ready_is_not_verified() {
    assert_not_verified(Box::new(|_| {}), PreflightFailure::Closed);
}

#[test]
fn an_oversized_preflight_line_is_refused() {
    assert_not_verified(
        Box::new(|io| {
            let _ = io.line();
            io.say(&"x".repeat(8192));
            io.rest();
        }),
        PreflightFailure::Malformed,
    );
}

/// A fake destination that verifies, then behaves in `after` once the bundle
/// frame has arrived.
fn verified_then(after: fn(&mut dyn BufReadWrite, &str, &str, usize)) -> Script {
    Box::new(move |io| {
        let (host, nonce) = hello_parts(&io.line().unwrap());
        let challenge = ProtocolToken::generate();
        io.say(&format!(
            "{CONNECT_PROTOCOL} ready {host} {nonce} {}\n",
            challenge.as_str()
        ));
        let header = io.line().unwrap();
        let fields: Vec<&str> = header.trim_end().split(' ').collect();
        assert_eq!(fields[1], "bundle");
        assert_eq!(fields[2], host);
        assert_eq!(fields[3], nonce);
        assert_eq!(fields[4], challenge.as_str());
        let len: usize = fields[5].parse().unwrap();
        after(io, challenge.as_str(), &header, len);
    })
}

fn run_verified(
    exit: Option<i32>,
    after: fn(&mut dyn BufReadWrite, &str, &str, usize),
) -> (GuidedOutcome, SiwcConnectionState, String) {
    let (_l, local, id) = local_ready();
    let mut fake = FakeDestination::new(remote_host(), exit, verified_then(after));
    let outcome = guided_transfer(&local, &id, &mut fake).unwrap();
    let state = local
        .registration(&id)
        .map_or(SiwcConnectionState::Disconnected, |r| r.state);
    (outcome, state, fake.received())
}

#[test]
fn the_bundle_frame_is_bound_to_the_verified_connection() {
    let (outcome, state, received) = run_verified(Some(3), |io, challenge, _, len| {
        let rest = io.rest();
        assert_eq!(rest.len(), len, "exactly the announced bundle, then EOF");
        io.say(&format!(
            "{CONNECT_PROTOCOL} rejected registration_exists {challenge}\n"
        ));
    });
    assert_eq!(outcome, GuidedOutcome::Rejected);
    assert_eq!(state, SiwcConnectionState::Ready);
    assert!(
        received.contains(CANARY_REFRESH),
        "bundle sent once verified"
    );
}

#[test]
fn a_disconnect_after_the_bundle_leaves_the_transfer_pending() {
    let (outcome, state, _) = run_verified(Some(255), |io, _, _, _| {
        io.rest();
    });
    assert_eq!(outcome, GuidedOutcome::Unknown);
    assert_eq!(state, SiwcConnectionState::TransferPending);
}

#[test]
fn duplicate_extra_or_unbound_results_stay_pending() {
    type PeerResponse = fn(&mut dyn BufReadWrite, &str, &str, usize);
    let cases: [(Option<i32>, PeerResponse); 4] = [
        (Some(0), |io, challenge, _, _| {
            io.rest();
            let id = "00000000-0000-4000-8000-000000000000";
            io.say(&format!("{CONNECT_PROTOCOL} imported {id} {challenge}\n"));
        }),
        (Some(0), |io, _, _, _| {
            io.rest();
            let stale = ProtocolToken::generate();
            io.say(&format!(
                "{CONNECT_PROTOCOL} imported x {}\n",
                stale.as_str()
            ));
        }),
        (Some(0), |io, _, _, _| {
            io.rest();
            io.say("rook-siwc-import: imported x\n");
        }),
        (Some(3), |io, _, _, _| {
            io.rest();
            io.say(&format!("{CONNECT_PROTOCOL} rejected malformed\n"));
        }),
    ];
    for (exit, after) in cases {
        let (outcome, state, _) = run_verified(exit, after);
        assert_eq!(outcome, GuidedOutcome::Unknown);
        assert_eq!(state, SiwcConnectionState::TransferPending);
    }
}

// --------------------------------------------------------- importer side

/// Drive the real importer by hand: returns (hello nonce, challenge,
/// writer, reader, join handle).
struct Manual {
    to_server: std::io::PipeWriter,
    from_server: BufReader<std::io::PipeReader>,
    server: thread::JoinHandle<(i32, String)>,
    nonce: ProtocolToken,
}

impl Manual {
    fn start(remote: Arc<SiwcStore>, deadlines: ImportDeadlines) -> Self {
        let (server_in, to_server) = std::io::pipe().unwrap();
        let (from_server, server_out) = std::io::pipe().unwrap();
        let server = thread::spawn(move || {
            let mut out = Recorder::new(server_out);
            let code = serve_import(&remote, server_in, &mut out, deadlines);
            (code, out.text())
        });
        Self {
            to_server,
            from_server: BufReader::new(from_server),
            server,
            nonce: ProtocolToken::generate(),
        }
    }

    fn hello(&mut self) -> ProtocolToken {
        self.to_server
            .write_all(hello_frame(&remote_host(), &self.nonce).as_bytes())
            .unwrap();
        let mut line = String::new();
        self.from_server.read_line(&mut line).unwrap();
        let fields: Vec<&str> = line.trim_end().split(' ').collect();
        assert_eq!(fields[1], "ready", "{line}");
        ProtocolToken::parse(fields[4]).unwrap()
    }

    fn finish(self) -> (i32, String) {
        drop(self.to_server);
        self.server.join().unwrap()
    }
}

fn bundle_json(id: &RegistrationId) -> String {
    rook_core::siwc::SiwcBundle::new(
        id.clone(),
        "Personal".into(),
        credentials("https://issuer.example", 4_000_000_000),
    )
    .to_json()
    .unwrap()
}

#[test]
fn the_importer_refuses_a_bundle_bound_to_a_previous_challenge() {
    let (_r, remote) = remote_store(true);
    let mut manual = Manual::start(remote.clone(), fast());
    let _current = manual.hello();
    let replayed = ProtocolToken::generate();
    let json = bundle_json(&RegistrationId::generate());
    let header = bundle_header(&remote_host(), &manual.nonce, &replayed, json.len());
    manual.to_server.write_all(header.as_bytes()).unwrap();
    let _ = manual.to_server.write_all(json.as_bytes());
    let (code, out) = manual.finish();
    assert_eq!(code, 3);
    assert!(
        out.ends_with(" binding_mismatch ") || out.contains(" rejected binding_mismatch "),
        "{out}"
    );
    assert!(remote.registrations().is_empty());
    assert_no_canary(&out);
}

#[test]
fn buffered_control_line_cannot_be_consumed_after_its_deadline() {
    use crate::siwc::connect::{DeadlineReader, FrameError};
    let mut reader = DeadlineReader::spawn(std::io::Cursor::new(b"first\nsecond\n"));
    assert_eq!(
        reader
            .read_line(32, Instant::now() + Duration::from_secs(2))
            .unwrap()
            .as_deref(),
        Some("first")
    );
    assert_eq!(
        reader.read_line(32, Instant::now() - Duration::from_secs(1)),
        Err(FrameError::Expired)
    );
}

#[test]
fn the_challenge_expires_and_nothing_is_imported() {
    let (_r, remote) = remote_store(true);
    let mut manual = Manual::start(
        remote.clone(),
        ImportDeadlines {
            classify: Duration::from_secs(5),
            frame: Duration::from_millis(300),
        },
    );
    let challenge = manual.hello();
    thread::sleep(Duration::from_millis(600));
    let json = bundle_json(&RegistrationId::generate());
    let header = bundle_header(&remote_host(), &manual.nonce, &challenge, json.len());
    let _ = manual.to_server.write_all(header.as_bytes());
    let _ = manual.to_server.write_all(json.as_bytes());
    let (code, out) = manual.finish();
    assert_eq!(code, 3);
    assert!(
        out.contains(&format!(" rejected expired {}", challenge.as_str())),
        "{out}"
    );
    assert!(remote.registrations().is_empty());
}

#[test]
fn the_importer_accepts_exactly_one_bundle_and_no_trailing_bytes() {
    let (_r, remote) = remote_store(true);
    let mut manual = Manual::start(remote.clone(), fast());
    let challenge = manual.hello();
    let json = bundle_json(&RegistrationId::generate());
    let header = bundle_header(&remote_host(), &manual.nonce, &challenge, json.len());
    manual.to_server.write_all(header.as_bytes()).unwrap();
    manual.to_server.write_all(json.as_bytes()).unwrap();
    manual.to_server.write_all(header.as_bytes()).unwrap();
    let (code, out) = manual.finish();
    assert_eq!(code, 3);
    assert!(out.contains(" rejected malformed "), "{out}");
    assert!(remote.registrations().is_empty());
}

#[test]
fn the_importer_bounds_the_announced_bundle_size() {
    let (_r, remote) = remote_store(true);
    let mut manual = Manual::start(remote.clone(), fast());
    let challenge = manual.hello();
    let header = bundle_header(
        &remote_host(),
        &manual.nonce,
        &challenge,
        MAX_BUNDLE_BYTES + 1,
    );
    manual.to_server.write_all(header.as_bytes()).unwrap();
    let (code, out) = manual.finish();
    assert_eq!(code, 3);
    assert!(out.contains(" rejected too_large "), "{out}");
}

#[test]
fn a_malformed_hello_is_rejected_without_a_challenge() {
    let (_r, remote) = remote_store(true);
    let mut out = Vec::new();
    let code = serve_import(
        &remote,
        std::io::Cursor::new(format!("{CONNECT_PROTOCOL} hello not-a-host x\n").into_bytes()),
        &mut out,
        fast(),
    );
    assert_eq!(code, 3);
    assert_eq!(
        String::from_utf8(out).unwrap(),
        format!("{CONNECT_PROTOCOL} rejected malformed\n")
    );
}

#[test]
fn the_explicit_legacy_import_keeps_working() {
    let (_r, remote) = remote_store(true);
    let id = RegistrationId::generate();
    let mut out = Vec::new();
    let code = serve_import(
        &remote,
        std::io::Cursor::new(bundle_json(&id).into_bytes()),
        &mut out,
        fast(),
    );
    assert_eq!(code, 0);
    assert_eq!(
        String::from_utf8(out).unwrap(),
        format!("rook-siwc-import: imported {id}\n")
    );
    assert!(remote.registration(&id).is_some());
}

#[test]
fn a_legacy_import_without_a_host_id_is_still_rejected() {
    let (_r, remote) = remote_store(false);
    let mut out = Vec::new();
    let code = serve_import(
        &remote,
        std::io::Cursor::new(bundle_json(&RegistrationId::generate()).into_bytes()),
        &mut out,
        fast(),
    );
    assert_eq!(code, 3);
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "rook-siwc-import: rejected host_id_missing\n"
    );
}

// ---------------------------------------------------- orchestration seams

struct Scripted {
    preflight: Result<(), PreflightFailure>,
    delivered: Vec<String>,
    outcome: TransferOutcome,
}

impl GuidedChannel for Scripted {
    fn preflight(&mut self) -> Result<(), PreflightFailure> {
        self.preflight.clone()
    }
    fn deliver(&mut self, _id: &RegistrationId, bundle_json: &str) -> TransferOutcome {
        self.delivered.push(bundle_json.to_owned());
        self.outcome.clone()
    }
}

#[test]
fn guided_transfer_never_delivers_after_a_failed_preflight() {
    for failure in [
        PreflightFailure::NotStarted,
        PreflightFailure::Closed,
        PreflightFailure::Expired,
        PreflightFailure::HostMismatch,
        PreflightFailure::LegacyImporter,
    ] {
        let (_l, local, id) = local_ready();
        let mut channel = Scripted {
            preflight: Err(failure.clone()),
            delivered: Vec::new(),
            outcome: TransferOutcome::Imported,
        };
        let outcome = guided_transfer(&local, &id, &mut channel).unwrap();
        assert_eq!(outcome, GuidedOutcome::NotVerified(failure));
        assert!(channel.delivered.is_empty());
        assert_eq!(
            local.registration(&id).unwrap().state,
            SiwcConnectionState::Ready
        );
    }
}

#[test]
fn guided_transfer_requires_a_ready_registration_before_contacting_anyone() {
    let (_l, local, id) = local_ready();
    local.begin_transfer(&id).unwrap();
    let mut channel = Scripted {
        preflight: Ok(()),
        delivered: Vec::new(),
        outcome: TransferOutcome::Imported,
    };
    assert_eq!(
        guided_transfer(&local, &id, &mut channel).unwrap_err(),
        TransferError::NotReady
    );
    assert!(channel.delivered.is_empty());
    assert_eq!(
        local.registration(&id).unwrap().state,
        SiwcConnectionState::TransferPending,
        "a pending transfer is never retried"
    );
    let unknown = RegistrationId::generate();
    assert_eq!(
        guided_transfer(&local, &unknown, &mut channel).unwrap_err(),
        TransferError::NotFound
    );
}

#[test]
fn guided_transfer_journals_before_delivery_and_resolves_outcomes() {
    for (remote, expected, state) in [
        (TransferOutcome::Imported, GuidedOutcome::Imported, None),
        (
            TransferOutcome::Rejected,
            GuidedOutcome::Rejected,
            Some(SiwcConnectionState::Ready),
        ),
        (
            TransferOutcome::Unknown,
            GuidedOutcome::Unknown,
            Some(SiwcConnectionState::TransferPending),
        ),
    ] {
        let (_l, local, id) = local_ready();
        let mut channel = Scripted {
            preflight: Ok(()),
            delivered: Vec::new(),
            outcome: remote,
        };
        assert_eq!(
            guided_transfer(&local, &id, &mut channel).unwrap(),
            expected
        );
        assert_eq!(channel.delivered.len(), 1);
        assert_eq!(local.registration(&id).map(|r| r.state), state);
    }
}

#[test]
fn preflight_diagnostics_are_static_and_secret_free() {
    for failure in [
        PreflightFailure::NotStarted,
        PreflightFailure::Closed,
        PreflightFailure::Expired,
        PreflightFailure::LegacyImporter,
        PreflightFailure::Rejected("host_id_mismatch".into()),
        PreflightFailure::HostMismatch,
        PreflightFailure::Malformed,
        PreflightFailure::Io,
    ] {
        let text = failure.to_string();
        assert!(!text.is_empty());
        assert_no_canary(&text);
    }
}
