//! Inspect Git objects through a bounded private snapshot. Git never receives
//! the original repository, its configuration, or its working tree.
use super::{open_file_nofollow, read_workspace_file, MAX_FILE_BYTES, MAX_OUTPUT_BYTES};
use cap_fs_ext::DirExt;
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use huginn_core::{AgentError, CancellationToken, Result};
use std::{
    ffi::OsStr,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};
use tempfile::TempDir;
use tokio::{io::AsyncReadExt, process::Command};

const SNAPSHOT_BYTES: u64 = 128 * 1024 * 1024;
const SNAPSHOT_ENTRIES: usize = 20_000;
const MAX_PATH_BYTES: usize = 1024;

pub(super) fn validated_path(path: &str) -> Result<PathBuf> {
    if path.len() > MAX_PATH_BYTES
        || path
            .chars()
            .any(|character| character.is_control() || matches!(character, '\\' | ':'))
        || path.split('/').any(|part| {
            matches!(part, "" | "." | "..")
                || part.eq_ignore_ascii_case(".git")
                || part.ends_with(['.', ' '])
        })
    {
        return Err(tool_error("expected a repository-relative Git file path"));
    }
    let relative: PathBuf = path.split('/').collect();
    if huginn_guards::sensitive(&relative) {
        return Err(tool_error(
            "Git review path is blocked by workspace guardrails",
        ));
    }
    Ok(relative)
}

pub(super) async fn execute(
    workspace: Dir,
    relative: PathBuf,
    cancellation: &CancellationToken,
    timeout_secs: u64,
) -> Result<String> {
    let path = relative
        .to_str()
        .ok_or_else(|| tool_error("Git review path must be UTF-8"))?
        .to_owned();
    let relative = validated_path(&path)?;

    let token = cancellation.child_token();
    let _stop_worker = token.clone().drop_guard();
    let timeout = Duration::from_secs(timeout_secs);
    let deadline = Instant::now() + timeout;
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(AgentError::Cancelled),
        result = tokio::time::timeout(timeout, review(workspace, relative, path, token, deadline)) => {
            result.map_err(|_| tool_error("Git review timed out"))?
        }
    }
}

async fn review(
    workspace: Dir,
    relative: PathBuf,
    path: String,
    cancellation: CancellationToken,
    deadline: Instant,
) -> Result<String> {
    let snapshot = tokio::task::spawn_blocking(move || {
        let working = match read_workspace_file(&workspace, &relative) {
            Ok((text, metadata)) => Some(FileVersion::working(text, metadata)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(tool_error(format!(
                    "cannot review working-tree file: {error}"
                )))
            }
        };
        let snapshot = Snapshot::create(&workspace, cancellation)?;
        Ok::<_, AgentError>((snapshot, working))
    })
    .await
    .map_err(|error| tool_error(format!("Git review worker failed: {error}")))??;

    let (snapshot, working) = snapshot;
    let staged = snapshot
        .git(&["ls-files", "--stage", "-z", "--", &path], 4096)
        .await?;
    let staged = snapshot
        .blob(parse_entry(&staged, &path, EntrySource::Index)?)
        .await?;
    let head = if snapshot.has_head {
        let head = snapshot
            .git(&["ls-tree", "-z", "HEAD", "--", &path], 4096)
            .await?;
        snapshot
            .blob(parse_entry(&head, &path, EntrySource::Head)?)
            .await?
    } else {
        None
    };
    drop(snapshot);

    tokio::task::spawn_blocking(move || render(&path, head, staged, working, deadline))
        .await
        .map_err(|error| tool_error(format!("Git review worker failed: {error}")))?
}

struct Snapshot {
    directory: TempDir,
    has_head: bool,
}

impl Snapshot {
    fn create(workspace: &Dir, cancellation: CancellationToken) -> Result<Self> {
        let source = workspace
            .open_dir_nofollow(".git")
            .map_err(|_| tool_error("Git review requires a repository with a local .git directory at the workspace root"))?;
        let source_objects = source.open_dir_nofollow("objects")?;
        for unsupported in [
            "commondir",
            "objects/info/alternates",
            "objects/info/http-alternates",
        ] {
            // Check the containing directories without following symlinks.
            let (parent, name) = match super::open_workspace_parent(&source, Path::new(unsupported))
            {
                Ok(pair) => pair,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            match parent.symlink_metadata(name) {
                Ok(_) => {
                    return Err(tool_error(
                        "Git review does not support external Git metadata",
                    ))
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        let directory = tempfile::tempdir()?;
        let scratch = Dir::open_ambient_dir(directory.path(), ambient_authority())?;
        scratch.create_dir(".git")?;
        let target = scratch.open_dir_nofollow(".git")?;
        target.create_dir("objects")?;
        target.create_dir_all("refs/heads")?;

        let mut budget = CopyBudget {
            bytes: SNAPSHOT_BYTES,
            entries: SNAPSHOT_ENTRIES,
            cancellation,
        };
        budget.copy_if_present(&source, OsStr::new("index"), &target, SNAPSHOT_BYTES)?;
        budget.copy_if_present(&source, OsStr::new("HEAD"), &target, 4096)?;
        budget.copy_if_present(&source, OsStr::new("packed-refs"), &target, MAX_FILE_BYTES)?;
        let head = target.read_to_string("HEAD")?;
        let value = head.trim_end_matches(['\n', '\r']);
        let has_head = if let Some(reference) = value.strip_prefix("ref: ") {
            let branch = reference
                .strip_prefix("refs/heads/")
                .ok_or_else(|| tool_error("unsupported Git HEAD reference"))?;
            let branch = validated_path(branch)?;
            let loose = match super::open_directory_relative(&source, Path::new("refs/heads"))
                .and_then(|heads| super::open_workspace_parent(&heads, &branch))
            {
                Ok((parent, name)) => {
                    let target_heads =
                        super::open_directory_relative(&target, Path::new("refs/heads"))?;
                    if let Some(branch_parent) =
                        branch.parent().filter(|path| !path.as_os_str().is_empty())
                    {
                        target_heads.create_dir_all(branch_parent)?;
                    }
                    let (destination, _) = super::open_workspace_parent(&target_heads, &branch)?;
                    budget.copy_if_present(&parent, &name, &destination, 4096)?
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => false,
                Err(error) => return Err(error.into()),
            };
            let packed = match target.read_to_string("packed-refs") {
                Ok(text) => text.lines().any(|line| {
                    line.split_once(' ')
                        .is_some_and(|(_, name)| name == reference)
                }),
                Err(error) if error.kind() == io::ErrorKind::NotFound => false,
                Err(error) => return Err(error.into()),
            };
            loose || packed
        } else if is_hex(value, 40) {
            true
        } else {
            return Err(tool_error("Git review requires a SHA-1 repository"));
        };
        let objects = target.open_dir_nofollow("objects")?;
        for entry in source_objects.entries()? {
            budget.entry()?;
            let name = entry?.file_name();
            let Some(name) = name.to_str() else { continue };
            if name == "pack" {
                budget.copy_object_directory(&source_objects, name, &objects, is_pack_file)?;
            } else if is_hex(name, 2) {
                budget.copy_object_directory(&source_objects, name, &objects, |name| {
                    is_hex(name, 38)
                })?;
            }
        }
        Ok(Self {
            directory,
            has_head,
        })
    }

    async fn git(&self, args: &[&str], max_bytes: u64) -> Result<Vec<u8>> {
        // Use the system executable, with no inherited Git or PATH settings.
        // Plumbing commands operate on the private metadata and run no drivers.
        let mut child = Command::new("/usr/bin/git")
            .current_dir(self.directory.path())
            .env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                self.directory.path().join("no-global-config"),
            )
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_ALLOC_LIMIT", SNAPSHOT_BYTES.to_string())
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .args([
                "--no-pager",
                "--literal-pathspecs",
                "--git-dir=.git",
                "-c",
                "core.fsmonitor=false",
            ])
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| tool_error(format!("system Git unavailable: {error}")))?;
        let mut output = Vec::new();
        child
            .stdout
            .take()
            .ok_or_else(|| tool_error("Git review stdout unavailable"))?
            .take(max_bytes + 1)
            .read_to_end(&mut output)
            .await?;
        if output.len() as u64 > max_bytes {
            return Err(tool_error("Git review evidence exceeds its input limit"));
        }
        if !child.wait().await?.success() {
            return Err(tool_error(
                "Git metadata is incomplete, damaged, or unsupported",
            ));
        }
        Ok(output)
    }

    async fn blob(&self, entry: Option<GitEntry<'_>>) -> Result<Option<FileVersion>> {
        let Some(entry) = entry else { return Ok(None) };
        let bytes = self
            .git(&["cat-file", "blob", entry.oid], MAX_FILE_BYTES)
            .await?;
        let text =
            String::from_utf8(bytes).map_err(|_| tool_error("Git review requires UTF-8 text"))?;
        Ok(Some(FileVersion {
            text,
            executable: entry.executable,
        }))
    }
}

struct CopyBudget {
    bytes: u64,
    entries: usize,
    cancellation: CancellationToken,
}

impl CopyBudget {
    fn entry(&mut self) -> Result<()> {
        if self.cancellation.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        self.entries = self
            .entries
            .checked_sub(1)
            .ok_or_else(|| tool_error("Git metadata exceeds the snapshot entry limit"))?;
        Ok(())
    }

    fn copy_if_present(
        &mut self,
        parent: &Dir,
        name: &OsStr,
        target: &Dir,
        limit: u64,
    ) -> Result<bool> {
        self.entry()?;
        let mut file = match open_file_nofollow(parent, name) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        let metadata = file.metadata()?;
        let mut remaining = limit.min(self.bytes);
        if !metadata.is_file() || metadata.len() > remaining {
            return Err(tool_error(
                "Git metadata is not a regular file or exceeds the snapshot byte limit",
            ));
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        let mut output = target.open_with(name, &options)?;
        let mut buffer = [0; 32_768];
        loop {
            if self.cancellation.is_cancelled() {
                return Err(AgentError::Cancelled);
            }
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            remaining = remaining
                .checked_sub(count as u64)
                .ok_or_else(|| tool_error("Git metadata exceeds the snapshot byte limit"))?;
            self.bytes -= count as u64;
            output.write_all(&buffer[..count])?;
        }
        Ok(true)
    }

    fn copy_object_directory(
        &mut self,
        parent: &Dir,
        name: &str,
        target: &Dir,
        accept: impl Fn(&str) -> bool,
    ) -> Result<()> {
        let directory = parent.open_dir_nofollow(name)?;
        target.create_dir(name)?;
        let target = target.open_dir_nofollow(name)?;
        for entry in directory.entries()? {
            self.entry()?;
            let name = entry?.file_name();
            if name.to_str().is_some_and(&accept)
                && !self.copy_if_present(&directory, &name, &target, SNAPSHOT_BYTES)?
            {
                return Err(tool_error("Git metadata changed during review; retry"));
            }
        }
        Ok(())
    }
}

fn is_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn is_pack_file(name: &str) -> bool {
    name.strip_prefix("pack-")
        .and_then(|name| name.split_once('.'))
        .is_some_and(|(oid, extension)| is_hex(oid, 40) && matches!(extension, "pack" | "idx"))
}

#[derive(Clone, Copy)]
enum EntrySource {
    Index,
    Head,
}

struct GitEntry<'a> {
    oid: &'a str,
    executable: bool,
}

fn parse_entry<'a>(
    output: &'a [u8],
    path: &str,
    source: EntrySource,
) -> Result<Option<GitEntry<'a>>> {
    if output.is_empty() {
        return Ok(None);
    }
    let entry = std::str::from_utf8(output)
        .ok()
        .and_then(|entry| entry.strip_suffix('\0'))
        .filter(|entry| !entry.contains('\0'))
        .ok_or_else(|| tool_error("conflicted or unsupported Git entry"))?;
    let (header, _) = entry
        .split_once('\t')
        .filter(|(_, matched)| *matched == path)
        .ok_or_else(|| tool_error("unexpected Git entry path"))?;
    let mut fields = header.split(' ');
    let mode = fields.next();
    let oid = match (source, fields.next(), fields.next()) {
        (EntrySource::Index, Some(oid), Some("0"))
        | (EntrySource::Head, Some("blob"), Some(oid))
            if is_hex(oid, 40) =>
        {
            oid
        }
        _ => return Err(tool_error("conflicted or unsupported Git entry")),
    };
    if !matches!(mode, Some("100644" | "100755")) || fields.next().is_some() {
        return Err(tool_error("Git review supports regular file entries only"));
    }
    Ok(Some(GitEntry {
        oid,
        executable: mode == Some("100755"),
    }))
}

#[derive(PartialEq, Eq)]
struct FileVersion {
    text: String,
    executable: bool,
}

impl FileVersion {
    fn working(text: String, metadata: cap_std::fs::Metadata) -> Self {
        #[cfg(unix)]
        let executable = {
            use cap_std::fs::PermissionsExt;
            metadata.permissions().mode() & 0o100 != 0
        };
        #[cfg(not(unix))]
        let executable = {
            let _ = metadata;
            false
        };
        Self { text, executable }
    }
}

fn render(
    path: &str,
    head: Option<FileVersion>,
    index: Option<FileVersion>,
    working: Option<FileVersion>,
    deadline: Instant,
) -> Result<String> {
    if [&head, &index, &working]
        .into_iter()
        .flatten()
        .any(|source| source.text.contains('\0'))
    {
        return Err(tool_error(
            "Git review requires UTF-8 text without NUL bytes",
        ));
    }
    let staged = render_comparison(path, head.as_ref(), index.as_ref(), deadline)?;
    let unstaged = render_comparison(path, index.as_ref(), working.as_ref(), deadline)?;
    Ok(format!("Git review: {path}\nStaged (HEAD to index): {staged}\nUnstaged (index to working tree): {unstaged}"))
}

fn render_comparison(
    path: &str,
    before: Option<&FileVersion>,
    after: Option<&FileVersion>,
    deadline: Instant,
) -> Result<String> {
    if before == after {
        return Ok(if before.is_some() { "clean" } else { "absent" }.into());
    }
    let status = match (before, after) {
        (None, _) => "added",
        (_, None) => "deleted",
        (Some(old), Some(new)) if old.executable != new.executable => {
            if new.executable {
                "modified (now executable)"
            } else {
                "modified (no longer executable)"
            }
        }
        _ => "modified",
    };
    let old_name = before.map_or_else(|| "/dev/null".into(), |_| format!("a/{path}"));
    let new_name = after.map_or_else(|| "/dev/null".into(), |_| format!("b/{path}"));
    let diff = similar::TextDiff::configure()
        .deadline(deadline)
        .diff_lines(
            before.map_or("", |file| file.text.as_str()),
            after.map_or("", |file| file.text.as_str()),
        );
    if Instant::now() >= deadline {
        return Err(tool_error("Git review timed out while computing diffs"));
    }
    let mut output = DiffOutput(Vec::new());
    match diff
        .unified_diff()
        .header(&old_name, &new_name)
        .to_writer(&mut output)
    {
        Ok(()) if output.0.is_empty() => Ok(status.into()),
        Ok(()) => {
            let text =
                String::from_utf8(output.0).map_err(|_| tool_error("invalid Git diff text"))?;
            Ok(format!("{status}\n{text}"))
        }
        Err(_) => Ok(format!("{status}\n[diff omitted: output limit exceeded]")),
    }
}

struct DiffOutput(Vec<u8>);

impl Write for DiffOutput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.len() + bytes.len() > (MAX_OUTPUT_BYTES - 2048) / 2 {
            return Err(io::Error::other("Git diff exceeds output limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn tool_error(message: impl Into<String>) -> AgentError {
    AgentError::Tool(message.into())
}
