//! Guided `rook auth siwc connect` (ADR-0002 D4, "Guided connect").
//!
//! One local terminal command: validate the SSH target and the expected
//! runtime host ID, ask the administrator to consent in this terminal, sign
//! in with "Continue with ChatGPT" in the local browser (or resume a ready
//! local registration), then transfer over SSH only after the runtime has
//! proved the expected host ID on the same connection.
//!
//! Guided commands use a dedicated owner-only store and key
//! (`~/.cortex/rook/siwc-connect`); they never read the ordinary Rook
//! configuration, dotenv files or ambient `ROOK_*`/encryption variables.

use std::future::Future;
use std::io::{BufRead as _, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus};
use std::sync::Arc;
use std::time::{Duration, Instant};

use encryption_inmemory::AesGcmKeyManager;
use providers_openai::siwc::connect::{GuidedClient, PreflightFailure, PREFLIGHT_DEADLINE};
use providers_openai::siwc::local_key::{ConnectHome, OpenMode};
use providers_openai::siwc::store::SiwcStore;
use providers_openai::siwc::transfer::{
    guided_transfer, GuidedChannel, GuidedOutcome, TransferError, TransferOutcome,
};
use rook_core::siwc::{normalize_label, HostId, RegistrationId, SiwcConnectionState};

use crate::siwc_cli::offline::{transfer_command, TRANSFER_TIMEOUT};
use crate::siwc_cli::{ssh_transfer_args, SshTarget};

/// A validated guided connect request. Everything is checked before any
/// state, key, nonce or OAuth attempt exists.
#[derive(Clone, Debug)]
pub struct ConnectRequest {
    pub target: SshTarget,
    pub expected_host: HostId,
    pub account: Option<RegistrationId>,
    pub label: Option<String>,
}

impl ConnectRequest {
    pub fn parse(
        to: &str,
        expect_host_id: &str,
        account: Option<&str>,
        label: Option<&str>,
    ) -> anyhow::Result<Self> {
        let target = SshTarget::parse(to)?;
        let expected_host = HostId::parse(expect_host_id).map_err(|_| {
            anyhow::anyhow!(
                "invalid --expect-host-id: copy the runtime host ID (urn:uuid:<lowercase uuid>) \
                 from the dashboard"
            )
        })?;
        let account = account
            .map(RegistrationId::parse)
            .transpose()
            .map_err(|_| anyhow::anyhow!("invalid --account registration ID"))?;
        let label = label
            .map(|raw| normalize_label(raw).ok_or_else(|| anyhow::anyhow!("invalid --label")))
            .transpose()?;
        Ok(Self {
            target,
            expected_host,
            account,
            label,
        })
    }

    fn resume_command(&self, id: &RegistrationId) -> String {
        format!(
            "rook auth siwc connect --account {id} --to {} --expect-host-id {}",
            self.target, self.expected_host
        )
    }
}

/// `~/.cortex/rook/siwc-connect`: separate from the ordinary Rook files.
pub fn default_connect_home() -> anyhow::Result<PathBuf> {
    let home =
        dirs::home_dir().ok_or_else(|| anyhow::anyhow!("cannot determine the home directory"))?;
    Ok(home.join(".cortex").join("rook").join("siwc-connect"))
}

/// The dedicated store; holding it keeps both exclusive locks.
pub struct GuidedStore {
    pub store: Arc<SiwcStore>,
    _home: ConnectHome,
}

pub fn open_guided_store(home: &Path, mode: OpenMode) -> anyhow::Result<GuidedStore> {
    let (connect_home, material) = ConnectHome::open(home, mode)?;
    let key_manager =
        AesGcmKeyManager::from_passphrase_and_salt(&material.passphrase, &material.salt)
            .map_err(|_| anyhow::anyhow!("the guided connect key could not be derived"))?;
    drop(material);
    let store = match mode {
        OpenMode::CreateIfMissing => SiwcStore::open(connect_home.path(), Arc::new(key_manager)),
        OpenMode::ExistingOnly => {
            SiwcStore::open_existing(connect_home.path(), Arc::new(key_manager))
        }
    }
    .map_err(|_| {
        anyhow::anyhow!(
            "the guided connect store could not be opened (in use, or it does not match its key)"
        )
    })?;
    Ok(GuidedStore {
        store: Arc::new(store),
        _home: connect_home,
    })
}

/// Provision a fresh guided home only after explicit local consent.
pub fn prepare_guided_store(
    home: &Path,
    request: &ConnectRequest,
    consent: impl FnOnce(&str) -> bool,
) -> anyhow::Result<GuidedStore> {
    if request.account.is_some() {
        return open_guided_store(home, OpenMode::ExistingOnly);
    }
    anyhow::ensure!(
        consent(&consent_text(request)),
        "not confirmed; nothing was done"
    );
    open_guided_store(home, OpenMode::CreateIfMissing)
}

/// What the administrator consents to, shown before anything happens.
pub fn consent_text(request: &ConnectRequest) -> String {
    let sign_in = match &request.account {
        None => "1. This terminal opens your local browser at \"Continue with ChatGPT\". \
                 Signing in there creates a new registration on this computer only."
            .to_owned(),
        Some(id) => {
            format!("1. No browser sign-in: registration {id} is already ready on this computer.")
        }
    };
    format!(
        "Rook guided Sign in with ChatGPT connection (private self-hosted runtime)\n\
         \n  SSH destination:        {target}\
         \n  Expected runtime host:  {host}\n\
         \n{sign_in}\
         \n2. Rook then connects with your existing SSH trust (known host keys only) and runs\
         \n   `rook auth siwc import` there. The runtime must be stopped briefly for that offline\
         \n   import (for example by your trusted wrapper for the same command).\
         \n3. Credentials are sent only after that runtime proves the host ID above on the same\
         \n   connection. Once imported, this computer keeps no copy.\n\
         \nType \"yes\" to continue: ",
        target = request.target,
        host = request.expected_host,
    )
}

/// Interactive terminal consent. There is no non-interactive bypass.
pub fn prompt_consent(text: &str) -> bool {
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        eprintln!("Guided connect needs an interactive terminal to confirm the destination.");
        return false;
    }
    eprint!("{text}");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer).is_ok() && answer.trim() == "yes"
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectResult {
    Imported(RegistrationId),
    NotVerified(RegistrationId, PreflightFailure),
    Rejected(RegistrationId),
    Unknown(RegistrationId),
}

fn pending_guidance(id: &RegistrationId) -> String {
    format!(
        "Do not run connect again for it. Check whether the runtime lists it (dashboard, or \
         `rook auth siwc list` there during offline maintenance), then reconcile on this computer \
         with exactly one of:\n  \
         rook auth siwc connect-resolve --account {id} --imported\n  \
         rook auth siwc connect-resolve --account {id} --not-imported\n\
         Local guided registrations: rook auth siwc connect-status"
    )
}

impl ConnectResult {
    /// `Ok` for success, `Err` for a failure message (exit non-zero).
    pub fn report(&self, request: &ConnectRequest) -> Result<String, String> {
        match self {
            Self::Imported(id) => Ok(format!(
                "Connected: runtime {} at {} imported registration {id}; this computer no longer \
                 holds it. Start the runtime again if your import wrapper does not, then refresh \
                 Sign in with ChatGPT in the dashboard.",
                request.expected_host, request.target
            )),
            Self::NotVerified(id, failure) => Err(format!(
                "Nothing was sent: {failure}. Registration {id} stays ready on this computer. \
                 After fixing the destination, resume without signing in again:\n  {}",
                request.resume_command(id)
            )),
            Self::Rejected(id) => Err(format!(
                "The runtime rejected the transfer and stored nothing; registration {id} is ready \
                 on this computer again. Resume with:\n  {}",
                request.resume_command(id)
            )),
            Self::Unknown(id) => Err(format!(
                "The transfer outcome is unknown: registration {id} stays transfer_pending and \
                 unusable on this computer. {}",
                pending_guidance(id)
            )),
        }
    }
}

/// Run one guided connection with injected consent, login and channel
/// seams (production: terminal prompt, local browser sign-in, SSH).
pub async fn run_connect<Login, Fut, Ch>(
    store: &SiwcStore,
    request: &ConnectRequest,
    consent: impl FnOnce(&str) -> bool,
    login: Login,
    channel: impl FnOnce() -> Ch,
) -> anyhow::Result<ConnectResult>
where
    Login: FnOnce(Option<String>) -> Fut,
    Fut: Future<Output = anyhow::Result<RegistrationId>>,
    Ch: GuidedChannel,
{
    if let Some(id) = &request.account {
        match store
            .registration(id)
            .map(|registration| registration.state)
        {
            None => anyhow::bail!(
                "no guided registration {id} on this computer (see `rook auth siwc connect-status`)"
            ),
            Some(SiwcConnectionState::TransferPending) => anyhow::bail!(
                "registration {id} has a transfer whose outcome is unknown. {}",
                pending_guidance(id)
            ),
            Some(SiwcConnectionState::Ready) => {}
            Some(_) => anyhow::bail!(
                "registration {id} is not ready on this computer; run connect without --account \
                 for a fresh sign-in"
            ),
        }
    }
    if !consent(&consent_text(request)) {
        anyhow::bail!("not confirmed; nothing was done");
    }
    let id = match &request.account {
        Some(id) => id.clone(),
        None => login(request.label.clone()).await?,
    };
    let mut channel = channel();
    let outcome = guided_transfer(store, &id, &mut channel).map_err(|error| match error {
        TransferError::Record => anyhow::anyhow!(
            "{error}. Registration {id} may be transfer_pending. {}",
            pending_guidance(&id)
        ),
        other => anyhow::anyhow!(
            "{other}; nothing was sent. Registration {id}: see `rook auth siwc connect-status`."
        ),
    })?;
    Ok(match outcome {
        GuidedOutcome::Imported => ConnectResult::Imported(id),
        GuidedOutcome::NotVerified(failure) => ConnectResult::NotVerified(id, failure),
        GuidedOutcome::Rejected => ConnectResult::Rejected(id),
        GuidedOutcome::Unknown => ConnectResult::Unknown(id),
    })
}

/// The guided channel over the fixed SSH import command (or a stand-in
/// program in tests). Owns the child: on drop it is killed and reaped.
pub struct SshGuidedChannel {
    child: Option<Child>,
    client: Option<GuidedClient>,
    preflight: Duration,
    deadline: Instant,
}

impl SshGuidedChannel {
    /// Production channel: `ssh -T … -- <target> rook auth siwc import`.
    pub fn ssh(target: &SshTarget, expected: HostId) -> Self {
        Self::spawn(
            "ssh",
            &ssh_transfer_args(target),
            expected,
            PREFLIGHT_DEADLINE,
            TRANSFER_TIMEOUT,
        )
    }

    pub fn spawn(
        program: &str,
        args: &[String],
        expected: HostId,
        preflight: Duration,
        total: Duration,
    ) -> Self {
        let deadline = Instant::now() + total;
        let mut channel = Self {
            child: None,
            client: None,
            preflight,
            deadline,
        };
        let Ok(mut child) = transfer_command(program, args).spawn() else {
            return channel;
        };
        if let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) {
            channel.client = Some(GuidedClient::new(stdin, stdout, expected, deadline));
        }
        channel.child = Some(child);
        channel
    }

    fn wait(&mut self) -> Option<ExitStatus> {
        let child = self.child.as_mut()?;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    self.child = None;
                    return Some(status);
                }
                Ok(None) => {
                    let remaining = self.deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(20).min(remaining));
                }
                Err(_) => return None,
            }
        }
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl GuidedChannel for SshGuidedChannel {
    fn preflight(&mut self) -> Result<(), PreflightFailure> {
        let Some(client) = self.client.as_mut() else {
            self.stop();
            return Err(PreflightFailure::NotStarted);
        };
        let result = client.preflight(Instant::now() + self.preflight);
        if result.is_err() {
            // Nothing sensitive was sent; end the connection now.
            self.stop();
        }
        result
    }

    fn deliver(&mut self, id: &RegistrationId, bundle_json: &str) -> TransferOutcome {
        let Some(client) = self.client.as_mut() else {
            return TransferOutcome::Unknown;
        };
        let stdout = client.deliver(bundle_json);
        let status = if stdout.is_some() { self.wait() } else { None };
        // Timeout, oversized output or I/O doubt: stop only our own child.
        self.stop();
        let Some(client) = self.client.as_ref() else {
            return TransferOutcome::Unknown;
        };
        match status {
            Some(status) => client.outcome(status.code(), stdout.as_deref(), id),
            None => TransferOutcome::Unknown,
        }
    }
}

impl Drop for SshGuidedChannel {
    fn drop(&mut self) {
        self.stop();
    }
}

/// One line per guided registration on this computer (no credentials).
pub fn status_lines(store: &SiwcStore) -> Vec<String> {
    crate::siwc_cli::offline::list(store)
}

/// Reconcile a guided transfer whose outcome was unknown.
pub fn resolve(store: &SiwcStore, account: &str, imported: bool) -> anyhow::Result<()> {
    crate::siwc_cli::offline::resolve_transfer(store, account, imported)
}

#[cfg(test)]
#[path = "siwc_connect_tests.rs"]
mod tests;
