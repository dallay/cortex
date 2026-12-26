//! Guided connect: a destination-bound handshake on the existing SSH import
//! channel (ADR-0002 D4, "Guided connect").
//!
//! The same `rook auth siwc import` process and the same SSH stdin/stdout
//! stream carry, in order:
//!
//! 1. client -> importer: `rook-siwc-connect/1 hello <expected-host-id> <nonce>`
//!    (no credential material exists in this frame);
//! 2. importer -> client: `rook-siwc-connect/1 ready <host-id> <nonce> <challenge>`
//!    only if the importer holds the store lock and its own pre-existing host
//!    ID equals the expected one; otherwise `rook-siwc-connect/1 rejected <code>`;
//! 3. client -> importer, only after verifying every field of (2):
//!    `rook-siwc-connect/1 bundle <host-id> <nonce> <challenge> <len>` followed
//!    by exactly `len` bundle bytes and end of input;
//! 4. importer -> client: `rook-siwc-connect/1 imported <registration-id> <challenge>`
//!    (exit 0), `rook-siwc-connect/1 rejected <code> <challenge>` (exit 3) or
//!    `rook-siwc-connect/1 failed storage_outcome_unknown <challenge>` (exit 4).
//!
//! Nonce and challenge are 32 CSPRNG bytes (base64url, 43 characters). The
//! challenge is generated per connection and accepted for exactly one bundle
//! within a short deadline. Every read is bounded in size and time; nothing
//! here logs or echoes frame payloads.

use std::io::{Read, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rook_core::siwc::{HostId, RegistrationId, MAX_BUNDLE_BYTES};

use super::store::SiwcStore;
use super::transfer::{import_bundle, ImportReport, TransferOutcome};

/// Version tag that starts every guided frame.
pub const CONNECT_PROTOCOL: &str = "rook-siwc-connect/1";
/// Upper bound on one control line (frames are well under 200 bytes).
pub const MAX_FRAME_LINE: usize = 256;
/// Client wait for the importer's `ready` frame.
pub const PREFLIGHT_DEADLINE: Duration = Duration::from_secs(30);
/// Bound on everything the importer may print after `ready`.
const MAX_RESULT_OUTPUT: usize = 1024;
const TOKEN_BYTES: usize = 32;
const TOKEN_LEN: usize = 43;
const MAX_CODE_LEN: usize = 40;
/// Prefix of the legacy importer's lines (an old runtime answering a hello).
const LEGACY_PREFIX: &str = "rook-siwc-import: ";

/// A one-time protocol token (client nonce or importer challenge).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProtocolToken(String);

impl ProtocolToken {
    pub fn generate() -> Self {
        Self(super::oauth::random_token(TOKEN_BYTES))
    }

    pub fn parse(raw: &str) -> Option<Self> {
        (raw.len() == TOKEN_LEN
            && raw
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
        .then(|| Self(raw.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn valid_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= MAX_CODE_LEN
        && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

// -------------------------------------------------------------- reading

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameError {
    /// The deadline passed first.
    Expired,
    /// End of input before a complete frame.
    Closed,
    /// More bytes than the frame allows.
    TooLong,
    /// Not a well-formed frame.
    Malformed,
    Io,
}

/// Reads a stream on its own thread and hands bounded chunks to the caller
/// with deadlines. The thread is never joined: a peer that holds the stream
/// open cannot extend a deadline. A small bounded channel applies
/// backpressure, so a flooding peer cannot grow memory without bound.
pub struct DeadlineReader {
    chunks: mpsc::Receiver<std::io::Result<Vec<u8>>>,
    buffer: Vec<u8>,
    eof: bool,
}

impl DeadlineReader {
    pub fn spawn(mut input: impl Read + Send + 'static) -> Self {
        let (tx, rx) = mpsc::sync_channel(4);
        let spawned = std::thread::Builder::new()
            .name("siwc-connect-reader".to_owned())
            .spawn(move || {
                let mut chunk = vec![0_u8; 4096];
                loop {
                    match input.read(&mut chunk) {
                        Ok(0) => {
                            let _ = tx.send(Ok(Vec::new()));
                            return;
                        }
                        Ok(n) => {
                            if tx.send(Ok(chunk[..n].to_vec())).is_err() {
                                return;
                            }
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(error) => {
                            let _ = tx.send(Err(error));
                            return;
                        }
                    }
                }
            });
        // If the thread cannot start, the dropped sender reads as an I/O error.
        drop(spawned);
        Self {
            chunks: rx,
            buffer: Vec::new(),
            eof: false,
        }
    }

    /// Pull one chunk. `None` deadline waits indefinitely (legacy import).
    fn fill(&mut self, deadline: Option<Instant>) -> Result<(), FrameError> {
        if self.eof {
            return Err(FrameError::Closed);
        }
        let received = match deadline {
            Some(deadline) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(FrameError::Expired);
                }
                self.chunks
                    .recv_timeout(remaining)
                    .map_err(|error| match error {
                        mpsc::RecvTimeoutError::Timeout => FrameError::Expired,
                        mpsc::RecvTimeoutError::Disconnected => FrameError::Io,
                    })?
            }
            None => self.chunks.recv().map_err(|_| FrameError::Io)?,
        };
        if deadline.is_some_and(|by| Instant::now() >= by) {
            return Err(FrameError::Expired);
        }
        match received {
            Ok(chunk) if chunk.is_empty() => {
                self.eof = true;
                Err(FrameError::Closed)
            }
            Ok(chunk) => {
                self.buffer.extend_from_slice(&chunk);
                Ok(())
            }
            Err(_) => Err(FrameError::Io),
        }
    }

    /// One `\n`-terminated printable-ASCII line of at most `max` bytes
    /// (terminator excluded). `Ok(None)` means clean end of input.
    pub fn read_line(
        &mut self,
        max: usize,
        deadline: Instant,
    ) -> Result<Option<String>, FrameError> {
        loop {
            if Instant::now() >= deadline {
                return Err(FrameError::Expired);
            }
            if let Some(at) = self.buffer.iter().position(|&b| b == b'\n') {
                if at > max {
                    return Err(FrameError::TooLong);
                }
                let line: Vec<u8> = self.buffer.drain(..=at).take(at).collect();
                if !line.iter().all(|b| (0x20..0x7f).contains(b)) {
                    return Err(FrameError::Malformed);
                }
                return String::from_utf8(line)
                    .map(Some)
                    .map_err(|_| FrameError::Malformed);
            }
            if self.buffer.len() > max {
                return Err(FrameError::TooLong);
            }
            match self.fill(Some(deadline)) {
                Ok(()) => {}
                Err(FrameError::Closed) if self.buffer.is_empty() => return Ok(None),
                Err(FrameError::Closed) => return Err(FrameError::Malformed),
                Err(error) => return Err(error),
            }
        }
    }

    /// Up to `n` bytes, fewer only at end of input.
    fn read_prefix(&mut self, n: usize, deadline: Instant) -> Result<Vec<u8>, FrameError> {
        while self.buffer.len() < n {
            match self.fill(Some(deadline)) {
                Ok(()) => {}
                Err(FrameError::Closed) => break,
                Err(error) => return Err(error),
            }
        }
        if Instant::now() >= deadline {
            return Err(FrameError::Expired);
        }
        let take = n.min(self.buffer.len());
        Ok(self.buffer.drain(..take).collect())
    }

    /// Exactly `n` bytes.
    fn read_exact(&mut self, n: usize, deadline: Instant) -> Result<Vec<u8>, FrameError> {
        let bytes = self.read_prefix(n, deadline)?;
        if bytes.len() == n {
            Ok(bytes)
        } else {
            Err(FrameError::Closed)
        }
    }

    /// End of input with nothing further.
    fn expect_eof(&mut self, deadline: Instant) -> Result<(), FrameError> {
        loop {
            if Instant::now() >= deadline {
                return Err(FrameError::Expired);
            }
            if !self.buffer.is_empty() {
                return Err(FrameError::TooLong);
            }
            match self.fill(Some(deadline)) {
                Ok(()) => {}
                Err(FrameError::Closed) => return Ok(()),
                Err(error) => return Err(error),
            }
        }
    }

    /// Everything to end of input, at most `max` bytes.
    fn read_to_end(
        &mut self,
        max: usize,
        deadline: Option<Instant>,
    ) -> Result<Vec<u8>, FrameError> {
        loop {
            if deadline.is_some_and(|by| Instant::now() >= by) {
                return Err(FrameError::Expired);
            }
            if self.buffer.len() > max {
                return Err(FrameError::TooLong);
            }
            match self.fill(deadline) {
                Ok(()) => {}
                Err(FrameError::Closed) => return Ok(std::mem::take(&mut self.buffer)),
                Err(error) => return Err(error),
            }
        }
    }

    fn has_buffered(&self) -> bool {
        !self.buffer.is_empty()
    }
}

// --------------------------------------------------------------- frames

pub fn hello_frame(host: &HostId, nonce: &ProtocolToken) -> String {
    format!("{CONNECT_PROTOCOL} hello {host} {}\n", nonce.as_str())
}

pub fn ready_frame(host: &HostId, nonce: &ProtocolToken, challenge: &ProtocolToken) -> String {
    format!(
        "{CONNECT_PROTOCOL} ready {host} {} {}\n",
        nonce.as_str(),
        challenge.as_str()
    )
}

pub fn bundle_header(
    host: &HostId,
    nonce: &ProtocolToken,
    challenge: &ProtocolToken,
    len: usize,
) -> String {
    format!(
        "{CONNECT_PROTOCOL} bundle {host} {} {} {len}\n",
        nonce.as_str(),
        challenge.as_str()
    )
}

pub fn imported_frame(id: &RegistrationId, challenge: &ProtocolToken) -> String {
    format!("{CONNECT_PROTOCOL} imported {id} {}\n", challenge.as_str())
}

pub fn rejected_frame(code: &str, challenge: Option<&ProtocolToken>) -> String {
    match challenge {
        Some(challenge) => format!(
            "{CONNECT_PROTOCOL} rejected {code} {}\n",
            challenge.as_str()
        ),
        None => format!("{CONNECT_PROTOCOL} rejected {code}\n"),
    }
}

fn failed_frame(challenge: &ProtocolToken) -> String {
    format!(
        "{CONNECT_PROTOCOL} failed storage_outcome_unknown {}\n",
        challenge.as_str()
    )
}

/// Split a control line into exactly `N` single-space-separated fields
/// after the protocol tag and the expected verb.
fn fields<'a, const N: usize>(line: &'a str, verb: &str) -> Option<[&'a str; N]> {
    let rest = line
        .strip_prefix(CONNECT_PROTOCOL)?
        .strip_prefix(' ')?
        .strip_prefix(verb)?
        .strip_prefix(' ')?;
    let parts: Vec<&str> = rest.split(' ').collect();
    if parts.iter().any(|part| part.is_empty()) {
        return None;
    }
    parts.try_into().ok()
}

// --------------------------------------------------------------- client

/// Why the destination was not verified. No bundle was sent in any case.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PreflightFailure {
    #[error("the SSH connection could not be started")]
    NotStarted,
    #[error("the destination closed the connection without a guided answer")]
    Closed,
    #[error("the destination did not answer the guided preflight in time")]
    Expired,
    #[error("the destination runs a Rook importer without guided connect support")]
    LegacyImporter,
    #[error("the destination refused the preflight ({0})")]
    Rejected(String),
    #[error("the destination reported a different runtime host ID")]
    HostMismatch,
    #[error("the destination answered with an unexpected or malformed frame")]
    Malformed,
    #[error("the connection failed during the preflight")]
    Io,
}

/// Client half of guided connect over the child's stdin/stdout.
pub struct GuidedClient {
    stdin: Option<Box<dyn Write + Send>>,
    stdout: DeadlineReader,
    host: HostId,
    nonce: ProtocolToken,
    challenge: Option<ProtocolToken>,
    deadline: Instant,
    written: bool,
}

impl GuidedClient {
    /// `deadline` bounds the whole exchange, including delivery.
    pub fn new(
        stdin: impl Write + Send + 'static,
        stdout: impl Read + Send + 'static,
        host: HostId,
        deadline: Instant,
    ) -> Self {
        Self {
            stdin: Some(Box::new(stdin)),
            stdout: DeadlineReader::spawn(stdout),
            host,
            nonce: ProtocolToken::generate(),
            challenge: None,
            deadline,
            written: false,
        }
    }

    /// Send the credential-free hello and verify the `ready` frame by `by`.
    pub fn preflight(&mut self, by: Instant) -> Result<(), PreflightFailure> {
        let by = by.min(self.deadline);
        let hello = hello_frame(&self.host, &self.nonce);
        // The hello is far below PIPE_BUF: it never blocks on an idle pipe.
        let stdin = self.stdin.as_mut().ok_or(PreflightFailure::Io)?;
        stdin
            .write_all(hello.as_bytes())
            .and_then(|()| stdin.flush())
            .map_err(|_| PreflightFailure::Closed)?;
        let line = match self.stdout.read_line(MAX_FRAME_LINE, by) {
            Ok(Some(line)) => line,
            Ok(None) => return Err(PreflightFailure::Closed),
            Err(FrameError::Expired) => return Err(PreflightFailure::Expired),
            Err(FrameError::Io) => return Err(PreflightFailure::Io),
            Err(_) => return Err(PreflightFailure::Malformed),
        };
        let challenge = self.verify_ready(&line)?;
        // Anything already following `ready` is unexpected output.
        if self.stdout.has_buffered() {
            return Err(PreflightFailure::Malformed);
        }
        self.challenge = Some(challenge);
        Ok(())
    }

    fn verify_ready(&self, line: &str) -> Result<ProtocolToken, PreflightFailure> {
        if line.starts_with(LEGACY_PREFIX) {
            return Err(PreflightFailure::LegacyImporter);
        }
        if let Some([code]) = fields::<1>(line, "rejected") {
            return Err(if valid_code(code) {
                PreflightFailure::Rejected(code.to_owned())
            } else {
                PreflightFailure::Malformed
            });
        }
        let [host, nonce, challenge] =
            fields::<3>(line, "ready").ok_or(PreflightFailure::Malformed)?;
        if HostId::parse(host).is_err() {
            return Err(PreflightFailure::Malformed);
        }
        if host != self.host.as_str() {
            return Err(PreflightFailure::HostMismatch);
        }
        if nonce != self.nonce.as_str() {
            return Err(PreflightFailure::Malformed);
        }
        ProtocolToken::parse(challenge).ok_or(PreflightFailure::Malformed)
    }

    /// Send the bound bundle frame (only after a verified preflight), close
    /// stdin and collect the importer's remaining output until end of
    /// input. `None` means the output is unusable (deadline, overflow, I/O).
    pub fn deliver(&mut self, bundle_json: &str) -> Option<String> {
        let challenge = self.challenge.clone()?;
        let mut stdin = self.stdin.take()?;
        let mut frame =
            bundle_header(&self.host, &self.nonce, &challenge, bundle_json.len()).into_bytes();
        frame.extend_from_slice(bundle_json.as_bytes());
        // Written on its own thread: a peer that stops reading cannot block
        // past the deadline. Dropping `stdin` there signals end of input.
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("siwc-connect-writer".to_owned())
            .spawn(move || {
                let ok = stdin.write_all(&frame).and_then(|()| stdin.flush()).is_ok();
                drop(stdin);
                let _ = tx.send(ok);
            });
        if spawned.is_err() {
            return None;
        }
        let output = self
            .stdout
            .read_to_end(MAX_RESULT_OUTPUT, Some(self.deadline))
            .ok();
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        self.written = rx.recv_timeout(remaining).unwrap_or(false);
        String::from_utf8(output?).ok()
    }

    /// Classify the importer's result. Only an exact frame bound to this
    /// connection's challenge, with the matching exit status, is conclusive.
    pub fn outcome(
        &self,
        exit_code: Option<i32>,
        stdout: Option<&str>,
        expected: &RegistrationId,
    ) -> TransferOutcome {
        let (Some(challenge), Some(stdout)) = (&self.challenge, stdout) else {
            return TransferOutcome::Unknown;
        };
        let Some(line) = stdout
            .strip_suffix('\n')
            .filter(|line| !line.contains('\n'))
        else {
            return TransferOutcome::Unknown;
        };
        match exit_code {
            Some(0)
                if self.written && format!("{line}\n") == imported_frame(expected, challenge) =>
            {
                TransferOutcome::Imported
            }
            Some(3) => match fields::<2>(line, "rejected") {
                Some([code, bound]) if valid_code(code) && bound == challenge.as_str() => {
                    TransferOutcome::Rejected
                }
                _ => TransferOutcome::Unknown,
            },
            _ => TransferOutcome::Unknown,
        }
    }
}

// ------------------------------------------------------------- importer

/// Importer-side deadlines: `classify` bounds the first bytes (and the whole
/// hello), `frame` bounds the bundle after `ready` (the challenge lifetime).
#[derive(Clone, Copy, Debug)]
pub struct ImportDeadlines {
    pub classify: Duration,
    pub frame: Duration,
}

impl Default for ImportDeadlines {
    fn default() -> Self {
        Self {
            classify: Duration::from_secs(30),
            frame: Duration::from_secs(30),
        }
    }
}

const REJECTED_EXIT: i32 = super::transfer::IMPORT_REJECTED_EXIT;

fn say(out: &mut dyn Write, frame: &str) {
    // A write failure means the client is gone; the exit status remains.
    let _ = out.write_all(frame.as_bytes()).and_then(|()| out.flush());
}

/// Serve one `rook auth siwc import` invocation on the store the caller
/// already holds exclusively. A first message beginning with the guided tag
/// runs the guided handshake; anything else is the explicit legacy bundle,
/// handled exactly as before. Returns the process exit status.
pub fn serve_import(
    store: &SiwcStore,
    input: impl Read + Send + 'static,
    out: &mut dyn Write,
    deadlines: ImportDeadlines,
) -> i32 {
    let started = Instant::now();
    let mut reader = DeadlineReader::spawn(input);
    let tag = format!("{CONNECT_PROTOCOL} ");
    let prefix = match reader.read_prefix(tag.len(), started + deadlines.classify) {
        Ok(prefix) => prefix,
        Err(_) => {
            let report = ImportReport::Rejected("malformed");
            say(out, &format!("{report}\n"));
            return REJECTED_EXIT;
        }
    };
    if prefix == tag.as_bytes() {
        serve_guided(store, &mut reader, out, started, deadlines)
    } else {
        serve_legacy(store, prefix, &mut reader, out)
    }
}

fn serve_legacy(
    store: &SiwcStore,
    prefix: Vec<u8>,
    reader: &mut DeadlineReader,
    out: &mut dyn Write,
) -> i32 {
    let report = match reader.read_to_end(MAX_BUNDLE_BYTES.saturating_sub(prefix.len()), None) {
        Ok(rest) => {
            let mut raw = prefix;
            raw.extend_from_slice(&rest);
            match String::from_utf8(raw) {
                Ok(raw) => import_bundle(store, &raw),
                Err(_) => ImportReport::Rejected("too_large"),
            }
        }
        Err(_) => ImportReport::Rejected("too_large"),
    };
    say(out, &format!("{report}\n"));
    report.exit_code().unwrap_or(1)
}

fn serve_guided(
    store: &SiwcStore,
    reader: &mut DeadlineReader,
    out: &mut dyn Write,
    started: Instant,
    deadlines: ImportDeadlines,
) -> i32 {
    let reject = |out: &mut dyn Write, code: &str, challenge: Option<&ProtocolToken>| {
        say(out, &rejected_frame(code, challenge));
        REJECTED_EXIT
    };
    // The tag was consumed by classification; the rest of the hello follows.
    let hello = match reader.read_line(MAX_FRAME_LINE, started + deadlines.classify) {
        Ok(Some(rest)) => format!("{CONNECT_PROTOCOL} {rest}"),
        Err(FrameError::Expired) => return reject(out, "expired", None),
        _ => return reject(out, "malformed", None),
    };
    let Some([expected, nonce]) = fields::<2>(&hello, "hello") else {
        return reject(out, "malformed", None);
    };
    let (Ok(expected), Some(nonce)) = (HostId::parse(expected), ProtocolToken::parse(nonce)) else {
        return reject(out, "malformed", None);
    };
    // Only the runtime's own pre-existing host ID is ever compared; import
    // never creates or replaces it.
    let Some(own) = store.host_id() else {
        return reject(out, "host_id_missing", None);
    };
    if own != expected {
        return reject(out, "host_id_mismatch", None);
    }
    let challenge = ProtocolToken::generate();
    // Arm the challenge deadline before publishing `ready`: even a stalled
    // stdout consumer cannot extend its validity.
    let expires = Instant::now() + deadlines.frame;
    say(out, &ready_frame(&own, &nonce, &challenge));

    let header = match reader.read_line(MAX_FRAME_LINE, expires) {
        Ok(Some(header)) => header,
        Err(FrameError::Expired) => return reject(out, "expired", Some(&challenge)),
        _ => return reject(out, "malformed", Some(&challenge)),
    };
    let Some([host, bound_nonce, bound_challenge, len]) = fields::<4>(&header, "bundle") else {
        return reject(out, "malformed", Some(&challenge));
    };
    if host != own.as_str()
        || bound_nonce != nonce.as_str()
        || bound_challenge != challenge.as_str()
    {
        return reject(out, "binding_mismatch", Some(&challenge));
    }
    // Canonical decimal only: no sign, no leading zeros, never zero.
    let len = match len.parse::<usize>() {
        Ok(parsed) if parsed > 0 && parsed.to_string() == len => parsed,
        _ => return reject(out, "malformed", Some(&challenge)),
    };
    if len > MAX_BUNDLE_BYTES {
        return reject(out, "too_large", Some(&challenge));
    }
    let body = match reader.read_exact(len, expires) {
        Ok(body) => body,
        Err(FrameError::Expired) => return reject(out, "expired", Some(&challenge)),
        Err(_) => return reject(out, "malformed", Some(&challenge)),
    };
    match reader.expect_eof(expires) {
        Ok(()) => {}
        Err(FrameError::Expired) => return reject(out, "expired", Some(&challenge)),
        Err(_) => return reject(out, "malformed", Some(&challenge)),
    }
    let Ok(raw) = String::from_utf8(body) else {
        return reject(out, "malformed", Some(&challenge));
    };
    match import_bundle(store, &raw) {
        ImportReport::Imported(id) => {
            say(out, &imported_frame(&id, &challenge));
            0
        }
        ImportReport::Rejected(code) => reject(out, code, Some(&challenge)),
        ImportReport::Failed => {
            say(out, &failed_frame(&challenge));
            super::transfer::IMPORT_FAILED_EXIT
        }
    }
}
