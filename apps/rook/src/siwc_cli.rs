//! `rook auth siwc ...` support: SSH destination validation and the fixed
//! transfer command (ADR-0002 D4).
//!
//! The destination is validated so it can never be read as an `ssh` option
//! or carry shell syntax, and it is passed after `--`. The remote command is
//! the fixed word list `rook auth siwc import`; nothing user-supplied is
//! interpolated into it. The bundle travels only on the child's stdin.

use std::fmt;

/// The only remote command ever requested.
pub const REMOTE_IMPORT_COMMAND: [&str; 4] = ["rook", "auth", "siwc", "import"];

const MAX_HOST_LEN: usize = 253;
const MAX_USER_LEN: usize = 32;

/// A validated `[user@]host` SSH destination (host may be an alias from the
/// operator's own `ssh_config`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshTarget(String);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidSshTarget;

impl fmt::Display for InvalidSshTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "invalid SSH destination: use [user@]host with letters, digits, '.', '-' or '_' \
             (no options, ports, paths or shell syntax)",
        )
    }
}

impl std::error::Error for InvalidSshTarget {}

fn valid_user(user: &str) -> bool {
    let mut chars = user.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c == '_')
        && user.len() <= MAX_USER_LEN
        && chars
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | '.'))
}

fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= MAX_HOST_LEN
        && host.starts_with(|c: char| c.is_ascii_alphanumeric())
        && !host.ends_with('.')
        && !host.contains("..")
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

impl SshTarget {
    pub fn parse(raw: &str) -> Result<Self, InvalidSshTarget> {
        let (user, host) = match raw.split_once('@') {
            Some((user, host)) => (Some(user), host),
            None => (None, raw),
        };
        if user.is_some_and(|user| !valid_user(user)) || !valid_host(host) {
            return Err(InvalidSshTarget);
        }
        Ok(Self(raw.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SshTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Full `ssh` argument vector for a transfer. Host keys must already be
/// trusted (`StrictHostKeyChecking=yes`); forwarding, local commands and TTY
/// allocation are disabled.
pub fn ssh_transfer_args(target: &SshTarget) -> Vec<String> {
    let mut args: Vec<String> = [
        "-T",
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "ForwardAgent=no",
        "-o",
        "ForwardX11=no",
        "-o",
        "ClearAllForwardings=yes",
        "-o",
        "PermitLocalCommand=no",
        "-o",
        "RequestTTY=no",
        "--",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    args.push(target.as_str().to_owned());
    args.extend(REMOTE_IMPORT_COMMAND.iter().map(|s| (*s).to_owned()));
    args
}

/// Read at most `limit` bytes of UTF-8; more is rejected without buffering it.
pub fn read_bounded(input: impl std::io::Read, limit: usize) -> std::io::Result<String> {
    use std::io::Read as _;
    let mut buffer = Vec::new();
    input.take(limit as u64 + 1).read_to_end(&mut buffer)?;
    if buffer.len() > limit {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "input exceeds the size limit",
        ));
    }
    String::from_utf8(buffer)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "input is not UTF-8"))
}

/// Offline maintenance commands over the SIWC store. Each opens the store,
/// which takes the single-owner lock: they fail while a Rook server holds it.
#[cfg(unix)]
pub mod offline {
    use std::io::Write;
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    use std::time::Duration;

    use providers_openai::siwc::connect::{serve_import, ImportDeadlines};
    use providers_openai::siwc::login::{sign_in, SignInRequest};
    use providers_openai::siwc::oauth::{SiwcEndpoints, SiwcOAuthClient};
    use providers_openai::siwc::store::SiwcStore;
    use providers_openai::siwc::transfer::{transfer, TransferOutcome};
    use rook_core::siwc::RegistrationId;

    use super::{read_bounded, ssh_transfer_args, SshTarget};
    use crate::config::RookConfig;

    /// Bound on a remote import's stdout (one short line is expected).
    const MAX_REMOTE_OUTPUT: usize = 4096;
    const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

    pub fn open_store(config: &RookConfig) -> anyhow::Result<Arc<SiwcStore>> {
        let provider_key_manager = crate::di::build_provider_key_manager(config)?;
        crate::di::open_siwc_store(config, provider_key_manager.as_ref())?.ok_or_else(|| {
            anyhow::anyhow!("Sign in with ChatGPT is not configured (set [server.siwc] state_dir)")
        })
    }

    fn registration_id(raw: &str) -> anyhow::Result<RegistrationId> {
        RegistrationId::parse(raw).map_err(|_| anyhow::anyhow!("invalid registration ID"))
    }

    /// Print (creating if absent) this installation's host ID.
    pub fn host_id(store: &SiwcStore) -> anyhow::Result<String> {
        Ok(store.ensure_host_id()?.as_str().to_owned())
    }

    /// One line per registration; never credential material.
    pub fn list(store: &SiwcStore) -> Vec<String> {
        store
            .registrations()
            .into_iter()
            .map(|r| {
                let state = serde_json::to_value(r.state)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default();
                format!(
                    "{}\t{}\t{}\t{} models",
                    r.id.as_str(),
                    state,
                    r.label,
                    r.models.len()
                )
            })
            .collect()
    }

    /// "Continue with ChatGPT" in the local browser; new or returning.
    pub async fn login(
        store: &SiwcStore,
        label: Option<String>,
        account: Option<&str>,
    ) -> anyhow::Result<RegistrationId> {
        let request = match account {
            Some(raw) => SignInRequest::Returning {
                id: registration_id(raw)?,
            },
            None => SignInRequest::New {
                label: label.unwrap_or_else(|| "ChatGPT".to_owned()),
            },
        };
        let oauth = SiwcOAuthClient::new(SiwcEndpoints::official())?;
        // Static instructions only: no URL is ever printed.
        eprintln!("Continue with ChatGPT: complete the sign-in in the browser window opening on this machine.");
        let id = sign_in(store, &oauth, request, open_in_browser, SIGN_IN_TIMEOUT)
            .await
            .map_err(|error| anyhow::anyhow!("sign-in failed: {error}"))?;
        Ok(id)
    }

    /// Opener arguments for `launch_url`, which must be the opaque loopback
    /// launch URL (no query); anything else yields no arguments.
    pub fn browser_command_args(launch_url: &str) -> Vec<String> {
        let safe = launch_url
            .strip_prefix("http://127.0.0.1:")
            .and_then(|rest| rest.split_once('/'))
            .is_some_and(|(port, path)| {
                port.parse::<u16>().is_ok()
                    && path.starts_with("auth/launch/")
                    && path
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_'))
            });
        if safe {
            vec![launch_url.to_owned()]
        } else {
            Vec::new()
        }
    }

    fn open_in_browser(launch_url: &str) -> std::io::Result<()> {
        let args = browser_command_args(launch_url);
        if args.is_empty() {
            return Err(std::io::Error::other(
                "refusing to launch a non-loopback URL",
            ));
        }
        let program = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        spawn_opener(Command::new(program).args(&args))
    }

    /// Start the browser opener without waiting for it: an opener that stays
    /// in the foreground must not hold back the loopback callback, whose
    /// deadline bounds the sign-in. The child is reaped on its own thread.
    pub(super) fn spawn_opener(command: &mut Command) -> std::io::Result<()> {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        std::thread::Builder::new()
            .name("siwc-browser-opener".to_owned())
            .spawn(move || {
                if !child.wait().is_ok_and(|status| status.success()) {
                    // Static text only: never the launch URL.
                    eprintln!("The browser opener reported a failure; the sign-in expires if it is not completed.");
                }
            })?;
        Ok(())
    }

    /// Wall-clock limit for one transfer (connection, import and reply).
    pub const TRANSFER_TIMEOUT: Duration = Duration::from_secs(120);

    /// Deliver `bundle` on the child's stdin and classify its outcome within
    /// `limit`. Stdin and stdout are serviced concurrently; stderr is
    /// discarded (it could echo bundle data). On timeout, oversized stdout or
    /// any I/O doubt, only the owned child is killed and the outcome is
    /// `Unknown`.
    /// The transfer child: a minimal environment (no Rook secrets or
    /// configuration), stdin/stdout piped for the protocol, stderr
    /// discarded (it could echo bundle data).
    pub fn transfer_command(program: &str, args: &[String]) -> Command {
        let mut command = Command::new(program);
        command
            .args(args)
            .env_clear()
            .envs(std::env::vars_os().filter(|(k, _)| {
                matches!(
                    k.to_str(),
                    Some("PATH" | "HOME" | "USER" | "SSH_AUTH_SOCK" | "LANG")
                )
            }))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        command
    }

    pub fn run_remote(
        program: &str,
        args: &[String],
        bundle: &str,
        limit: Duration,
    ) -> TransferOutcome {
        let Ok(mut child) = transfer_command(program, args).spawn() else {
            // Not started: nothing left this process.
            return TransferOutcome::Rejected;
        };
        let deadline = std::time::Instant::now() + limit;
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return TransferOutcome::Unknown;
        };
        // I/O threads report over channels and are never joined: a pipe held
        // open by a descendant must not extend the deadline.
        let (write_tx, write_rx) = std::sync::mpsc::channel();
        let bundle = bundle.to_owned();
        std::thread::spawn(move || {
            let _ = write_tx.send(stdin.write_all(bundle.as_bytes()).is_ok());
        });
        let (read_tx, read_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = read_tx.send(read_bounded(stdout, MAX_REMOTE_OUTPUT));
        });

        let remaining = || deadline.saturating_duration_since(std::time::Instant::now());
        // Stdout ends first (EOF, overflow or error), then the exit status.
        let stdout = read_rx.recv_timeout(remaining()).ok();
        let status = match &stdout {
            Some(Ok(_)) => loop {
                match child.try_wait() {
                    Ok(Some(status)) => break Some(status),
                    Ok(None) if !remaining().is_zero() => {
                        std::thread::sleep(Duration::from_millis(20).min(remaining()));
                    }
                    _ => break None,
                }
            },
            _ => None,
        };
        let written = status.is_some() && write_rx.recv_timeout(remaining()).unwrap_or(false);
        if status.is_none() {
            // Timeout, oversized output or I/O doubt: stop only our child.
            let _ = child.kill();
            let _ = child.wait();
        }
        match (written, stdout, status) {
            (true, Some(Ok(stdout)), Some(status)) => {
                TransferOutcome::from_remote(status.code(), &stdout)
            }
            _ => TransferOutcome::Unknown,
        }
    }

    pub fn transfer_to(
        store: &SiwcStore,
        account: &str,
        target: &SshTarget,
    ) -> anyhow::Result<TransferOutcome> {
        let id = registration_id(account)?;
        let args = ssh_transfer_args(target);
        Ok(transfer(store, &id, |bundle| {
            run_remote("ssh", &args, bundle, TRANSFER_TIMEOUT)
        })?)
    }

    /// Operator reconciliation of an ambiguous transfer after verifying the
    /// destination with `rook auth siwc list`.
    pub fn resolve_transfer(
        store: &SiwcStore,
        account: &str,
        imported: bool,
    ) -> anyhow::Result<()> {
        let id = registration_id(account)?;
        store
            .finish_transfer(&id, imported)
            .map_err(|_| anyhow::anyhow!("registration is not pending a transfer"))
    }

    /// Serve one import from `input`: a guided connect handshake when the
    /// first message carries the guided tag, otherwise the explicit legacy
    /// bundle exactly as before. Returns the process exit status.
    pub fn import(
        store: &SiwcStore,
        input: impl std::io::Read + Send + 'static,
        out: &mut dyn Write,
    ) -> i32 {
        serve_import(store, input, out, ImportDeadlines::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_reads_reject_oversized_input() {
        assert_eq!(read_bounded(&b"abc"[..], 3).unwrap(), "abc");
        assert!(read_bounded(&b"abcd"[..], 3).is_err());
        assert!(read_bounded(&[0xff, 0xfe][..], 3).is_err());
    }

    #[cfg(unix)]
    fn sh_with(
        script: &str,
        bundle: &str,
        limit: std::time::Duration,
    ) -> providers_openai::siwc::transfer::TransferOutcome {
        offline::run_remote("/bin/sh", &["-c".into(), script.into()], bundle, limit)
    }

    #[cfg(unix)]
    #[test]
    fn a_hung_or_flooding_remote_is_killed_and_stays_unknown() {
        use providers_openai::siwc::transfer::TransferOutcome;
        use std::time::{Duration, Instant};
        let limit = Duration::from_millis(500);
        for script in [
            "cat >/dev/null; exec sleep 30",                      // never exits
            "exec sleep 30",                                      // never reads stdin
            "exec yes",                                           // floods stdout forever
            "echo 'rook-siwc-import: imported x'; exec sleep 30", // confirmation without exit
            "cat >/dev/null; echo 'rook-siwc-import: imported x'; sleep 30 & exit 0", // descendant holds stdout
        ] {
            let started = Instant::now();
            // A bundle larger than any pipe buffer.
            let outcome = sh_with(script, &"x".repeat(1 << 20), limit);
            assert_eq!(outcome, TransferOutcome::Unknown, "{script}");
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "{script} not bounded"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn remote_stderr_is_never_relayed() {
        // Stderr goes nowhere; the outcome comes only from status + stdout.
        use providers_openai::siwc::transfer::TransferOutcome;
        assert_eq!(
            sh_with(
                "cat >&2; echo 'rook-siwc-import: imported x'",
                "{\"refresh_token\":\"synthetic-canary\"}",
                std::time::Duration::from_secs(5)
            ),
            TransferOutcome::ImportedClaim("x".into())
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_long_lived_browser_opener_does_not_block_the_sign_in() {
        use std::time::{Duration, Instant};
        // A synthetic opener that stays in the foreground, like a browser
        // started by `xdg-open` without an existing instance.
        let started = Instant::now();
        offline::spawn_opener(std::process::Command::new("/bin/sh").args(["-c", "exec sleep 3"]))
            .expect("the opener starts");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "the opener blocked the caller for {:?}",
            started.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_opener_that_cannot_start_is_a_launch_failure() {
        assert!(offline::spawn_opener(&mut std::process::Command::new(
            "/nonexistent/rook-synthetic-opener"
        ))
        .is_err());
    }

    #[cfg(unix)]
    #[test]
    fn launcher_receives_only_the_loopback_launch_url() {
        let args = offline::browser_command_args("http://127.0.0.1:4321/auth/launch/abc");
        assert_eq!(
            args,
            vec!["http://127.0.0.1:4321/auth/launch/abc".to_owned()]
        );
        assert!(
            offline::browser_command_args("https://auth.openai.com/x?id_token_hint=t").is_empty()
        );
        assert!(offline::browser_command_args("http://127.0.0.1:1/auth/launch/a?x=1").is_empty());
    }

    /// The transfer channel is exercised with `/bin/sh` stand-ins: no SSH.
    #[cfg(unix)]
    #[test]
    fn remote_outcomes_are_classified_from_exit_status_and_one_line() {
        use providers_openai::siwc::transfer::TransferOutcome;
        let sh =
            |script: &str| sh_with(script, "{\"bundle\":1}", std::time::Duration::from_secs(5));
        assert_eq!(
            sh("cat >/dev/null; echo 'rook-siwc-import: rejected host_id_missing'; exit 3"),
            TransferOutcome::Rejected
        );
        assert_eq!(
            sh("cat >/dev/null; echo 'rook-siwc-import: imported abc'"),
            TransferOutcome::ImportedClaim("abc".into())
        );
        assert_eq!(sh("cat >/dev/null; exit 255"), TransferOutcome::Unknown);
        assert_eq!(
            sh("cat >/dev/null; echo banner; echo 'rook-siwc-import: imported abc'"),
            TransferOutcome::Unknown,
            "extra output is ambiguous"
        );
        assert_eq!(
            sh("cat >/dev/null; echo 'rook-siwc-import: imported x'; echo 'rook-siwc-import: imported x'"),
            TransferOutcome::Unknown,
            "duplicate confirmations are ambiguous"
        );
        assert_eq!(sh("kill -9 $$"), TransferOutcome::Unknown);
        assert_eq!(
            sh("head -c 9000 /dev/zero | tr '\\0' 'x'; cat >/dev/null"),
            TransferOutcome::Unknown,
            "oversized output is ambiguous"
        );
        // The bundle arrives on stdin only.
        assert_eq!(
            sh("read l; [ \"$l\" = '{\"bundle\":1}' ] && echo 'rook-siwc-import: imported x'"),
            TransferOutcome::ImportedClaim("x".into())
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_channel_that_never_started_is_a_rejection() {
        use providers_openai::siwc::transfer::TransferOutcome;
        assert_eq!(
            offline::run_remote(
                "/nonexistent/ssh",
                &[],
                "{}",
                std::time::Duration::from_secs(1)
            ),
            TransferOutcome::Rejected
        );
    }

    #[test]
    fn accepts_plain_destinations() {
        for ok in [
            "rook-vm",
            "admin@rook-vm",
            "ops_user@10.0.0.5",
            "deploy@vm.internal.example",
            "_svc@host_alias",
        ] {
            assert!(SshTarget::parse(ok).is_ok(), "{ok}");
        }
    }

    #[test]
    fn rejects_options_commands_and_shell_syntax() {
        for bad in [
            "",
            "-oProxyCommand=sh",
            "-p22",
            "admin@-oProxyCommand=x",
            "-admin@host",
            "host;rm -rf /",
            "host && id",
            "host`id`",
            "$(id)@host",
            "host name",
            "host\nother",
            "user@host:22",
            "user@host/path",
            "ssh://host",
            "user@@host",
            "Admin@host",
            "host.",
            ".host",
            "a..b",
            "[::1]",
            "user@",
            "@host",
        ] {
            assert!(SshTarget::parse(bad).is_err(), "{bad:?} must be rejected");
        }
        assert!(SshTarget::parse(&"a".repeat(254)).is_err());
    }

    #[test]
    fn transfer_command_is_fixed_and_separates_the_destination() {
        let target = SshTarget::parse("admin@rook-vm").unwrap();
        let args = ssh_transfer_args(&target);
        let separator = args.iter().position(|a| a == "--").unwrap();
        assert_eq!(args[separator + 1], "admin@rook-vm");
        assert_eq!(&args[separator + 2..], &REMOTE_IMPORT_COMMAND);
        assert!(args
            .windows(2)
            .any(|w| w == ["-o", "StrictHostKeyChecking=yes"]));
        assert!(!args
            .iter()
            .any(|a| a.contains("StrictHostKeyChecking=no") || a.contains("accept-new")));
        assert!(args.iter().all(|a| !a.contains("ProxyCommand")));
    }
}
