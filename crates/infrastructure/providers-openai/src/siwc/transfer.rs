//! Credential transfer to a private self-hosted runtime (ADR-0002 D4).
//!
//! The local registration is journaled as `transfer_pending` (no dispatch,
//! no refresh) before the bundle leaves the process. Only an explicit,
//! well-formed confirmation naming the same registration removes the local
//! copy (without revocation: the destination now owns the session). Only an
//! explicit, well-formed rejection returns it to `ready`. Anything else is
//! ambiguous and stays `transfer_pending` until the administrator reconciles.
//!
//! The channel (SSH in the CLI) receives the bundle only as stdin bytes.

use std::fmt;

use rook_core::siwc::{RegistrationId, SiwcBundleError};

use super::store::{ImportError, SiwcStore, StoreError};

/// First token of the single confirmation line printed by a successful import.
pub const IMPORT_CONFIRMATION: &str = "rook-siwc-import: imported";
/// First token of the single line printed by a deterministic rejection.
pub const IMPORT_REJECTION: &str = "rook-siwc-import: rejected";
/// Process exit code of a deterministic rejection (nothing was stored).
pub const IMPORT_REJECTED_EXIT: i32 = 3;
/// Process exit code when the outcome of storing is unknown.
pub const IMPORT_FAILED_EXIT: i32 = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransferOutcome {
    /// Confirmed import of this registration on the destination.
    Imported,
    /// Confirmed rejection: nothing was stored on the destination.
    Rejected,
    /// Anything else: the destination may or may not hold the registration.
    Unknown,
    /// Remote claim to have imported `0`; resolved against the expected ID.
    #[doc(hidden)]
    ImportedClaim(String),
}

impl TransferOutcome {
    /// Classify the remote import's exit status and stdout.
    pub fn from_remote(exit_code: Option<i32>, stdout: &str) -> Self {
        let mut lines = stdout.lines().filter(|line| !line.trim().is_empty());
        let (Some(line), None) = (lines.next(), lines.next()) else {
            return Self::Unknown;
        };
        match exit_code {
            Some(0) => line
                .strip_prefix(IMPORT_CONFIRMATION)
                .and_then(|rest| rest.strip_prefix(' '))
                .map_or(Self::Unknown, |id| {
                    Self::ImportedClaim(id.trim().to_owned())
                }),
            Some(IMPORT_REJECTED_EXIT) if line.starts_with(IMPORT_REJECTION) => Self::Rejected,
            _ => Self::Unknown,
        }
    }

    /// Accept an import claim only for the expected registration.
    pub fn resolve(self, expected: &RegistrationId) -> Self {
        match self {
            Self::ImportedClaim(id) if id == expected.as_str() => Self::Imported,
            Self::ImportedClaim(_) => Self::Unknown,
            other => other,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TransferError {
    #[error("no matching SIWC registration")]
    NotFound,
    #[error("only a ready registration can be transferred")]
    NotReady,
    #[error("the transfer could not be journaled; nothing was sent")]
    Journal,
    #[error("the transfer outcome could not be recorded locally")]
    Record,
}

/// Transfer `id` through `send`, which delivers the bundle on stdin and
/// reports the remote outcome.
pub fn transfer(
    store: &SiwcStore,
    id: &RegistrationId,
    send: impl FnOnce(&str) -> TransferOutcome,
) -> Result<TransferOutcome, TransferError> {
    let bundle = store.begin_transfer(id).map_err(|error| match error {
        StoreError::NotFound => TransferError::NotFound,
        StoreError::Invalid | StoreError::Busy => TransferError::NotReady,
        _ => TransferError::Journal,
    })?;
    let json = match bundle.to_json() {
        Ok(json) => json,
        // Nothing left the process: restore `ready` through the normal
        // reconciliation path, and report if even that cannot be recorded.
        Err(_) => {
            store
                .finish_transfer(id, false)
                .map_err(|_| TransferError::Record)?;
            return Err(TransferError::Journal);
        }
    };
    let outcome = send(&json).resolve(id);
    drop(json);
    match outcome {
        TransferOutcome::Imported => store.finish_transfer(id, true),
        TransferOutcome::Rejected => store.finish_transfer(id, false),
        _ => Ok(()),
    }
    .map_err(|_| TransferError::Record)?;
    Ok(outcome)
}

/// A destination-bound channel (guided connect). `preflight` must prove the
/// expected destination before anything sensitive exists to send;
/// `deliver` sends the bound bundle frame and classifies the outcome.
pub trait GuidedChannel {
    fn preflight(&mut self) -> Result<(), super::connect::PreflightFailure>;
    fn deliver(&mut self, id: &RegistrationId, bundle_json: &str) -> TransferOutcome;
}

/// Outcome of a guided transfer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuidedOutcome {
    /// The destination was not verified: nothing was journaled or sent and
    /// the registration is still `ready` here.
    NotVerified(super::connect::PreflightFailure),
    Imported,
    Rejected,
    Unknown,
}

/// Transfer `id` over a destination-bound channel. The registration must be
/// `ready` before anyone is contacted (a pending transfer is never retried).
/// The `transfer_pending` journal starts only after the destination has been
/// verified, and the bundle exists only after that journal is durable; a
/// failed preflight therefore leaves the registration `ready` and sends
/// nothing. Outcomes then follow [`transfer`]: imported removes the local
/// copy, a confirmed rejection restores `ready`, anything else stays pending.
pub fn guided_transfer(
    store: &SiwcStore,
    id: &RegistrationId,
    channel: &mut impl GuidedChannel,
) -> Result<GuidedOutcome, TransferError> {
    match store.registration(id) {
        None => return Err(TransferError::NotFound),
        Some(registration) if registration.state != rook_core::siwc::SiwcConnectionState::Ready => {
            return Err(TransferError::NotReady)
        }
        Some(_) => {}
    }
    if let Err(failure) = channel.preflight() {
        return Ok(GuidedOutcome::NotVerified(failure));
    }
    let outcome = transfer(store, id, |json| channel.deliver(id, json))?;
    Ok(match outcome {
        TransferOutcome::Imported => GuidedOutcome::Imported,
        TransferOutcome::Rejected => GuidedOutcome::Rejected,
        _ => GuidedOutcome::Unknown,
    })
}

/// Result of importing one bundle on the destination runtime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportReport {
    Imported(RegistrationId),
    /// Deterministic rejection; nothing was stored.
    Rejected(&'static str),
    /// Storing failed in a way that may or may not have committed.
    Failed,
}

impl ImportReport {
    pub fn exit_code(&self) -> Option<i32> {
        Some(match self {
            Self::Imported(_) => 0,
            Self::Rejected(_) => IMPORT_REJECTED_EXIT,
            Self::Failed => IMPORT_FAILED_EXIT,
        })
    }
}

impl fmt::Display for ImportReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Imported(id) => write!(f, "{IMPORT_CONFIRMATION} {}", id.as_str()),
            Self::Rejected(code) => write!(f, "{IMPORT_REJECTION} {code}"),
            Self::Failed => write!(f, "rook-siwc-import: failed storage_outcome_unknown"),
        }
    }
}

/// Import a bundle read from stdin into the runtime's own store. The
/// runtime's host ID must already exist and is never modified.
pub fn import_bundle(store: &SiwcStore, raw: &str) -> ImportReport {
    match store.import(raw) {
        Ok(id) => ImportReport::Imported(id),
        Err(ImportError::HostIdMissing) => ImportReport::Rejected("host_id_missing"),
        Err(ImportError::Exists) => ImportReport::Rejected("registration_exists"),
        Err(ImportError::Bundle(SiwcBundleError::TooLarge)) => ImportReport::Rejected("too_large"),
        Err(ImportError::Bundle(SiwcBundleError::UnsupportedVersion)) => {
            ImportReport::Rejected("unsupported_version")
        }
        Err(ImportError::Bundle(SiwcBundleError::InvalidCredentials)) => {
            ImportReport::Rejected("invalid_credentials")
        }
        Err(ImportError::Bundle(SiwcBundleError::Malformed)) => ImportReport::Rejected("malformed"),
        Err(ImportError::Store) => ImportReport::Failed,
    }
}
