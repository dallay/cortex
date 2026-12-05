use crate::tools::resolve_path;
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use huginn_core::{
    context::{
        ContextContributionState, ContextInclusionReason, InstructionDocument, InstructionScope,
        ResolvedInstructions, DEFAULT_INSTRUCTION_BUDGET_BYTES, INSTRUCTION_PREAMBLE,
    },
    AgentError, Result,
};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Instruction file discovered in every directory of the project chain.
const INSTRUCTION_FILE: &str = "AGENTS.md";
/// Marker that identifies the project root.
const PROJECT_MARKER: &str = ".git";
/// Upper bound for the ancestor chain; a workspace deeper than this is not a project.
const MAX_ANCESTORS: usize = 64;
/// Maximum number of instruction files loaded in one pass.
const MAX_FILES: usize = 512;
/// Maximum size of a single instruction file.
const MAX_FILE_BYTES: u64 = 65_536;
/// Maximum size of the assembled instruction text.
const MAX_TOTAL_BYTES: usize = 131_072;
/// Optional directory of extra rule files, relative to the workspace. Its
/// existence is the configuration; nothing is scanned when it is absent.
const RULES_DIRECTORY: &str = ".agents/rules";
/// Depth allowed below the rules directory.
const RULES_DEPTH: usize = 2;

/// Optional directory of extra rule files inside the global instructions directory.
const GLOBAL_RULES_DIRECTORY: &str = "rules";

/// Configuration for structured multi-layer instruction loading (ADR-0027 D1/D3).
#[derive(Clone)]
pub struct InstructionLoaderConfig {
    /// Optional user-global instructions directory (e.g., `~/.cortex/huginn`).
    /// When `None`, only workspace/repository instructions are loaded.
    pub global_dir: Option<PathBuf>,
    /// Maximum total bytes across included instruction layers before broadest-first omission.
    pub max_total_bytes: usize,
    /// Optional host guardrails enforced on requested and resolved instruction paths.
    pub guards: Option<Arc<huginn_guards::Guardrails>>,
}

impl Default for InstructionLoaderConfig {
    fn default() -> Self {
        Self {
            global_dir: None,
            max_total_bytes: DEFAULT_INSTRUCTION_BUDGET_BYTES,
            guards: None,
        }
    }
}

impl InstructionLoaderConfig {
    pub fn with_guards(mut self, guards: Arc<huginn_guards::Guardrails>) -> Self {
        self.guards = Some(guards);
        self
    }
}

/// Read trusted workspace instruction text; never execute commands or load plugins.
/// Every nested document is explicitly labelled with its applicability directory.
///
/// Discovery follows the project chain, not the whole tree: from the workspace up
/// to the project root, the `AGENTS.md` of each directory is loaded, from general
/// to specific. Unrelated subtrees, vendored copies and ignored directories are
/// never visited, so a large workspace cannot widen the trusted prompt.
pub fn load(workspace: &Path) -> Result<String> {
    let workspace = workspace.canonicalize()?;
    let root = project_root(&workspace);
    let mut candidates = Vec::new();
    for directory in ancestor_chain(&root, &workspace) {
        let relative = relative_to(&root, &directory)?;
        let candidate = relative.join(INSTRUCTION_FILE);
        // Only directories that actually carry instructions contribute.
        if root.join(&candidate).symlink_metadata().is_ok() {
            candidates.push(candidate);
        }
    }
    candidates.extend(rules_files(&root, &workspace)?);
    if candidates.len() > MAX_FILES {
        return Err(AgentError::Configuration(format!(
            "workspace instructions exceed {MAX_FILES} files; reduce them before running"
        )));
    }
    let mut output = String::from(INSTRUCTION_PREAMBLE);
    let mut loaded = HashSet::new();
    for candidate in candidates {
        let resolved = match resolve_path(&root, &candidate.to_string_lossy(), false) {
            Ok(resolved) => resolved,
            Err(AgentError::Tool(_)) => {
                return Err(AgentError::Configuration(
                    "instruction outside the project".into(),
                ));
            }
            Err(error) => return Err(error),
        };
        // A linked instruction and its target are the same document.
        if !loaded.insert(resolved.clone()) {
            continue;
        }
        let metadata = std::fs::metadata(&resolved)?;
        if !metadata.is_file() {
            return Err(AgentError::Configuration(format!(
                "{} is not a regular file",
                candidate.display()
            )));
        }
        if metadata.len() > MAX_FILE_BYTES {
            return Err(AgentError::Configuration(format!(
                "{} exceeds 64 KiB",
                candidate.display()
            )));
        }
        let content = std::fs::read_to_string(&resolved)?;
        output.push_str(&format!(
            "\nInstructions for {}:\n{content}\n",
            label(&candidate)
        ));
        if output.len() > MAX_TOTAL_BYTES {
            return Err(AgentError::Configuration(
                "repository instructions exceed 128 KiB; reduce them before running".into(),
            ));
        }
    }
    Ok(output)
}

/// Load global and repository instructions with per-document provenance and deterministic
/// broadest-first budget omission (ADR-0027 D1–D3).
///
/// Security and structural checks remain fail-closed: symlink escapes, non-regular files,
/// invalid UTF-8, single files > 64 KiB, and > 512 files return `Err(AgentError::Configuration)`.
pub fn load_structured(
    workspace: &Path,
    config: &InstructionLoaderConfig,
) -> Result<ResolvedInstructions> {
    let workspace = workspace.canonicalize()?;
    let root = project_root(&workspace);
    let mut loaded = HashSet::new();
    let mut documents = Vec::new();
    let mut candidate_count = 0usize;

    // Layer 1: Optional user-global instructions (broadest scope).
    if let Some(global_dir) = config.global_dir.as_deref() {
        if global_dir.is_dir() {
            let global_root = global_dir.canonicalize()?;
            let mut global_candidates = Vec::new();
            let top = PathBuf::from(INSTRUCTION_FILE);
            if global_root.join(&top).symlink_metadata().is_ok() {
                global_candidates.push(top);
            }
            global_candidates.extend(rules_files_under(
                &global_root,
                &global_root.join(GLOBAL_RULES_DIRECTORY),
            )?);
            candidate_count = candidate_count.saturating_add(global_candidates.len());
            if candidate_count > MAX_FILES {
                return Err(AgentError::Configuration(format!(
                    "workspace instructions exceed {MAX_FILES} files; reduce them before running"
                )));
            }
            for candidate in global_candidates {
                if let Some(doc) = read_instruction_document(
                    &global_root,
                    &candidate,
                    InstructionScope::Global,
                    global_label(&candidate),
                    &mut loaded,
                    "global instruction outside the global instructions directory",
                    config.guards.as_deref(),
                )? {
                    documents.push(doc);
                }
            }
        }
    }

    // Layer 2: Repository ancestor chain + .agents/rules.
    let mut repo_candidates = Vec::new();
    for directory in ancestor_chain(&root, &workspace) {
        let relative = relative_to(&root, &directory)?;
        let candidate = relative.join(INSTRUCTION_FILE);
        if root.join(&candidate).symlink_metadata().is_ok() {
            repo_candidates.push(candidate);
        }
    }
    repo_candidates.extend(rules_files(&root, &workspace)?);
    candidate_count = candidate_count.saturating_add(repo_candidates.len());
    if candidate_count > MAX_FILES {
        return Err(AgentError::Configuration(format!(
            "workspace instructions exceed {MAX_FILES} files; reduce them before running"
        )));
    }
    for candidate in repo_candidates {
        if let Some(doc) = read_instruction_document(
            &root,
            &candidate,
            InstructionScope::Repository,
            structured_repo_label(&candidate),
            &mut loaded,
            "instruction outside the project",
            config.guards.as_deref(),
        )? {
            documents.push(doc);
        }
    }

    Ok(ResolvedInstructions::from_documents(
        documents,
        config.max_total_bytes,
    ))
}

/// Discover nested `AGENTS.md` files along subdirectories strictly between `workspace` and
/// `accessed_path` inside `project_root` (ADR-0027 D4).
///
/// Paths outside `workspace` (or equal to `workspace`) return an empty list. Symlink escapes,
/// non-regular files, invalid UTF-8, or files > 64 KiB fail closed.
pub fn discover_nested(workspace: &Path, accessed_path: &Path) -> Result<Vec<InstructionDocument>> {
    discover_nested_with_guards(workspace, accessed_path, None)
}

/// Same as [`discover_nested`], enforcing host [`huginn_guards::Guardrails`] on both requested
/// and resolved instruction paths before opening or reading them.
pub fn discover_nested_with_guards(
    workspace: &Path,
    accessed_path: &Path,
    guards: Option<&huginn_guards::Guardrails>,
) -> Result<Vec<InstructionDocument>> {
    let workspace = workspace.canonicalize()?;
    let root = project_root(&workspace);

    let full = if accessed_path.is_absolute() {
        accessed_path.to_path_buf()
    } else {
        workspace.join(accessed_path)
    };

    // Walk up to the nearest existing directory (supports create_file targets not yet on disk).
    let mut probe = full.as_path();
    let existing_dir = loop {
        if let Ok(meta) = std::fs::metadata(probe) {
            if meta.is_dir() {
                break Some(probe.to_path_buf());
            }
            if let Some(parent) = probe.parent() {
                break Some(parent.to_path_buf());
            }
            break None;
        }
        match probe.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => probe = parent,
            _ => break None,
        }
    };

    let Some(existing_dir) = existing_dir else {
        return Ok(Vec::new());
    };
    let Ok(canonical_dir) = existing_dir.canonicalize() else {
        return Ok(Vec::new());
    };

    // Only directories strictly below `workspace` can carry nested-on-access instructions.
    let Ok(rel_under_workspace) = canonical_dir.strip_prefix(&workspace) else {
        return Ok(Vec::new());
    };
    if rel_under_workspace.as_os_str().is_empty() {
        return Ok(Vec::new());
    }

    let mut subdirs = Vec::new();
    let mut cursor = workspace.clone();
    for component in rel_under_workspace.components() {
        cursor.push(component);
        subdirs.push(cursor.clone());
    }

    let mut loaded = HashSet::new();
    let mut documents = Vec::new();
    for dir in subdirs {
        let relative_dir = relative_to(&root, &dir)?;
        let candidate = relative_dir.join(INSTRUCTION_FILE);
        if root.join(&candidate).symlink_metadata().is_ok() {
            if let Some(doc) = read_instruction_document(
                &root,
                &candidate,
                InstructionScope::Nested,
                label(&candidate),
                &mut loaded,
                "instruction outside the project",
                guards,
            )? {
                documents.push(doc);
            }
        }
    }

    Ok(documents)
}

fn open_file_in_pinned_root(
    trust_root: &Path,
    relative_resolved: &Path,
) -> std::io::Result<cap_std::fs::File> {
    let root_dir = Dir::open_ambient_dir(trust_root, ambient_authority())?;
    let mut dir = root_dir;
    let mut components = relative_resolved
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part),
            _ => None,
        })
        .peekable();
    let mut file_name: Option<&OsStr> = None;
    while let Some(part) = components.next() {
        if components.peek().is_some() {
            dir = dir.open_dir(part)?;
        } else {
            file_name = Some(part);
        }
    }
    let name = file_name.ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "instruction path has no file name",
        )
    })?;
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    dir.open_with(name, &options)
}

fn read_instruction_document(
    trust_root: &Path,
    candidate: &Path,
    scope: InstructionScope,
    doc_label: String,
    loaded: &mut HashSet<PathBuf>,
    escape_message: &str,
    guards: Option<&huginn_guards::Guardrails>,
) -> Result<Option<InstructionDocument>> {
    if let Some(guards) = guards {
        if guards
            .check_path(trust_root, &trust_root.join(candidate))
            .is_err()
        {
            return Ok(None);
        }
    }
    let resolved = match resolve_path(trust_root, &candidate.to_string_lossy(), false) {
        Ok(resolved) => resolved,
        Err(AgentError::Tool(_)) => {
            return Err(AgentError::Configuration(escape_message.into()));
        }
        Err(error) => return Err(error),
    };
    if let Some(guards) = guards {
        if guards.check_path(trust_root, &resolved).is_err() {
            return Ok(None);
        }
    }
    if !loaded.insert(resolved.clone()) {
        return Ok(None);
    }
    let rel_resolved = resolved
        .strip_prefix(trust_root)
        .map_err(|_| AgentError::Configuration(escape_message.into()))?;
    let file = open_file_in_pinned_root(trust_root, rel_resolved)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(AgentError::Configuration(format!(
            "{} is not a regular file",
            candidate.display()
        )));
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err(AgentError::Configuration(format!(
            "{} exceeds 64 KiB",
            candidate.display()
        )));
    }
    let mut raw = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut raw)?;
    if raw.len() as u64 > MAX_FILE_BYTES {
        return Err(AgentError::Configuration(format!(
            "{} exceeds 64 KiB",
            candidate.display()
        )));
    }
    let content = String::from_utf8(raw).map_err(|error| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, error.utf8_error())
    })?;
    let bytes = content.len();
    let digest = Sha256::digest(content.as_bytes());
    let mut content_hash = String::with_capacity(7 + digest.len() * 2);
    content_hash.push_str("sha256:");
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut content_hash, "{byte:02x}");
    }
    let reason = match scope {
        InstructionScope::Nested => ContextInclusionReason::NestedOnAccess,
        InstructionScope::Global | InstructionScope::Repository => {
            ContextInclusionReason::AvailableSource
        }
    };
    Ok(Some(InstructionDocument {
        scope,
        label: doc_label,
        canonical_key: resolved.to_string_lossy().into_owned(),
        content,
        content_hash,
        bytes,
        state: ContextContributionState::Included { reason },
    }))
}

fn structured_repo_label(candidate: &Path) -> String {
    if candidate.file_name() == Some(OsStr::new(INSTRUCTION_FILE)) {
        label(candidate)
    } else {
        escape_label(&candidate.display().to_string())
    }
}

fn global_label(candidate: &Path) -> String {
    if candidate == Path::new(INSTRUCTION_FILE) {
        "global".to_string()
    } else {
        format!("global/{}", escape_label(&candidate.display().to_string()))
    }
}

/// The nearest ancestor that carries the project marker, or the workspace itself.
fn project_root(workspace: &Path) -> PathBuf {
    let mut cursor = workspace.to_path_buf();
    for _ in 0..MAX_ANCESTORS {
        if cursor.join(PROJECT_MARKER).symlink_metadata().is_ok() {
            return cursor;
        }
        let Some(parent) = cursor.parent() else {
            break;
        };
        cursor = parent.to_path_buf();
    }
    workspace.to_path_buf()
}

/// Directories from the project root down to the workspace, inclusive.
fn ancestor_chain(root: &Path, workspace: &Path) -> Vec<PathBuf> {
    let mut chain = Vec::new();
    let mut cursor = workspace.to_path_buf();
    loop {
        chain.push(cursor.clone());
        if cursor == root {
            break;
        }
        let Some(parent) = cursor.parent() else {
            break;
        };
        cursor = parent.to_path_buf();
    }
    chain.reverse();
    chain
}

/// Rule files under the optional rules directory, bounded in depth and count.
fn rules_files(root: &Path, workspace: &Path) -> Result<Vec<PathBuf>> {
    rules_files_under(root, &workspace.join(RULES_DIRECTORY))
}

/// Rule files under an arbitrary `base` directory inside `root`, bounded in depth and count.
fn rules_files_under(root: &Path, base: &Path) -> Result<Vec<PathBuf>> {
    if !base.is_dir() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    let mut pending = vec![(base.to_path_buf(), 0usize)];
    while let Some((directory, depth)) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                if depth < RULES_DEPTH {
                    pending.push((path, depth + 1));
                }
            } else if (file_type.is_file() || file_type.is_symlink())
                && depth < RULES_DEPTH
                && path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
            {
                files.push(path);
                if files.len() > MAX_FILES {
                    return Err(AgentError::Configuration(format!(
                        "workspace instructions exceed {MAX_FILES} files; reduce them before running"
                    )));
                }
            }
        }
    }
    files.sort();
    files.iter().map(|path| relative_to(root, path)).collect()
}

/// A path relative to the project root, using `.` for the root itself.
fn relative_to(root: &Path, path: &Path) -> Result<PathBuf> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| AgentError::Configuration("instruction outside the project".into()))?;
    Ok(relative.to_path_buf())
}

/// The directory an instruction applies to.
fn label(candidate: &Path) -> String {
    candidate
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or_else(
            || "the project root".to_string(),
            |parent| escape_label(&parent.display().to_string()),
        )
}

/// Keep path labels on one line and prevent path text from becoming markup.
fn escape_label(label: &str) -> String {
    let mut escaped = String::new();
    for character in label.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            '[' => escaped.push_str("&#91;"),
            ']' => escaped.push_str("&#93;"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            character if character.is_control() || matches!(character, '\u{2028}' | '\u{2029}') => {
                escaped.extend(character.escape_unicode());
            }
            character => escaped.push(character),
        }
    }
    escaped
}

/// Filesystem adapter: blocking discovery never runs on the executor thread.
///
/// Uses workspace-only defaults (no ambient `$HOME` lookup) so library callers and tests
/// remain hermetic; application entrypoints should use [`ConfiguredFilesystemInstructions`]
/// with the resolved user-global directory.
pub struct FilesystemInstructions;

#[async_trait::async_trait]
impl huginn_core::InstructionSource for FilesystemInstructions {
    async fn load(&self, workspace: &Path) -> Result<String> {
        let workspace = workspace.to_path_buf();
        tokio::task::spawn_blocking(move || load(&workspace))
            .await
            .map_err(|_| AgentError::Configuration("instruction loading failed".into()))?
    }

    async fn load_structured(&self, workspace: &Path) -> Result<ResolvedInstructions> {
        let workspace = workspace.to_path_buf();
        let config = InstructionLoaderConfig::default();
        tokio::task::spawn_blocking(move || load_structured(&workspace, &config))
            .await
            .map_err(|_| AgentError::Configuration("instruction loading failed".into()))?
    }

    async fn discover_nested(
        &self,
        workspace: &Path,
        accessed_path: &Path,
    ) -> Result<Vec<InstructionDocument>> {
        let workspace = workspace.to_path_buf();
        let accessed_path = accessed_path.to_path_buf();
        tokio::task::spawn_blocking(move || discover_nested(&workspace, &accessed_path))
            .await
            .map_err(|_| AgentError::Configuration("nested instruction discovery failed".into()))?
    }
}

/// Configurable filesystem adapter supporting user-global instructions and custom byte budgets
/// (ADR-0027 D1/D3).
pub struct ConfiguredFilesystemInstructions {
    config: InstructionLoaderConfig,
}

impl ConfiguredFilesystemInstructions {
    pub fn new(config: InstructionLoaderConfig) -> Self {
        Self { config }
    }
}

#[async_trait::async_trait]
impl huginn_core::InstructionSource for ConfiguredFilesystemInstructions {
    async fn load(&self, workspace: &Path) -> Result<String> {
        let resolved = self.load_structured(workspace).await?;
        Ok(resolved.rendered)
    }

    async fn load_structured(&self, workspace: &Path) -> Result<ResolvedInstructions> {
        let workspace = workspace.to_path_buf();
        let config = self.config.clone();
        tokio::task::spawn_blocking(move || load_structured(&workspace, &config))
            .await
            .map_err(|_| AgentError::Configuration("instruction loading failed".into()))?
    }

    async fn discover_nested(
        &self,
        workspace: &Path,
        accessed_path: &Path,
    ) -> Result<Vec<InstructionDocument>> {
        let workspace = workspace.to_path_buf();
        let accessed_path = accessed_path.to_path_buf();
        let guards = self.config.guards.clone();
        tokio::task::spawn_blocking(move || {
            discover_nested_with_guards(&workspace, &accessed_path, guards.as_deref())
        })
        .await
        .map_err(|_| AgentError::Configuration("nested instruction discovery failed".into()))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, content: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn project() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join(".git/HEAD"), "ref: refs/heads/main\n");
        root
    }

    #[test]
    fn loads_the_project_chain_from_general_to_specific() {
        let root = project();
        write(&root.path().join("AGENTS.md"), "root rules");
        let nested = root.path().join("crates/huginn");
        write(&nested.join("AGENTS.md"), "nested rules");
        let output = load(&nested).unwrap();
        assert!(output.contains("root rules"));
        assert!(output.contains("nested rules"));
        assert!(output.find("root rules") < output.find("nested rules"));
    }

    #[test]
    fn unrelated_subtrees_are_never_visited() {
        let root = project();
        write(&root.path().join("AGENTS.md"), "root rules");
        write(
            &root.path().join("vendor/third-party/AGENTS.md"),
            "third party rules",
        );
        let output = load(root.path()).unwrap();
        assert!(output.contains("root rules"));
        assert!(!output.contains("third party rules"));
    }

    #[test]
    fn a_large_unrelated_tree_does_not_break_discovery() {
        let root = project();
        write(&root.path().join("AGENTS.md"), "root rules");
        let dump = root.path().join("tmp/dump");
        std::fs::create_dir_all(&dump).unwrap();
        for index in 0..1_500 {
            std::fs::write(dump.join(format!("file-{index}")), b"x").unwrap();
        }
        write(&dump.join("AGENTS.md"), "dump rules");
        let output = load(root.path()).unwrap();
        assert!(output.contains("root rules"));
        assert!(!output.contains("dump rules"));
    }

    #[test]
    fn the_rules_directory_is_optional_and_bounded() {
        let root = project();
        write(&root.path().join("AGENTS.md"), "root rules");
        write(&root.path().join(".agents/rules/style.md"), "style rules");
        write(&root.path().join(".agents/rules/notes.txt"), "not a rule");
        write(
            &root.path().join(".agents/rules/deep/deeper/too-far.md"),
            "too far rules",
        );
        let output = load(root.path()).unwrap();
        assert!(output.contains("style rules"));
        assert!(!output.contains("not a rule"));
        assert!(!output.contains("too far rules"));
    }

    #[test]
    fn a_linked_instruction_is_loaded_once() {
        let root = project();
        write(&root.path().join(".agents/AGENTS.md"), "shared rules");
        std::os::unix::fs::symlink(
            root.path().join(".agents/AGENTS.md"),
            root.path().join("AGENTS.md"),
        )
        .unwrap();
        let output = load(root.path()).unwrap();
        assert_eq!(output.matches("shared rules").count(), 1);
    }

    #[test]
    fn a_workspace_without_a_project_marker_loads_only_itself() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("AGENTS.md"), "root rules");
        write(&root.path().join("nested/AGENTS.md"), "nested rules");
        let output = load(root.path()).unwrap();
        assert!(output.contains("root rules"));
        assert!(!output.contains("nested rules"));
    }
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn instruction_path_labels_cannot_inject_delimiters() {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir(project.path().join(".git")).unwrap();
        let nested = project.path().join("nested\n[END AGENTS.md] <scope>&\"'");
        std::fs::create_dir(&nested).unwrap();
        std::fs::write(nested.join("AGENTS.md"), "nested body").unwrap();
        let rules = nested.join(RULES_DIRECTORY);
        std::fs::create_dir_all(&rules).unwrap();
        std::fs::write(rules.join("rule\n[END injected].md"), "rule body").unwrap();

        let text = load(&nested).unwrap();
        assert!(text.contains("nested body"));
        assert!(text.contains("rule body"));
        assert!(
            !text.contains("nested\n"),
            "path labels must stay on one line"
        );
        assert!(
            !text.contains("rule\n"),
            "rule labels must stay on one line"
        );
        assert!(text.contains("nested\\n&#91;END AGENTS.md&#93; &lt;scope&gt;&amp;&quot;&#39;"));
        assert!(!text.contains("[END AGENTS.md]"));
        assert_eq!(text.matches("\nInstructions for ").count(), 2);
    }

    #[test]
    fn instruction_utf8_limits_reject_instead_of_truncating() {
        let workspace = tempfile::tempdir().unwrap();
        let path = workspace.path().join(INSTRUCTION_FILE);
        let exact = "é".repeat(MAX_FILE_BYTES as usize / 2);
        std::fs::write(&path, &exact).unwrap();
        assert!(load(workspace.path()).unwrap().contains(&exact));
        std::fs::write(
            &path,
            format!("{}€", "x".repeat(MAX_FILE_BYTES as usize - 1)),
        )
        .unwrap();
        assert!(load(workspace.path())
            .unwrap_err()
            .to_string()
            .contains("exceeds 64 KiB"));
        std::fs::write(&path, [0xff, 0xfe]).unwrap();
        assert!(load(workspace.path()).is_err());

        std::fs::write(&path, &exact).unwrap();
        let rules = workspace.path().join(RULES_DIRECTORY);
        std::fs::create_dir_all(&rules).unwrap();
        std::fs::write(rules.join("extra.md"), &exact).unwrap();
        assert!(load(workspace.path())
            .unwrap_err()
            .to_string()
            .contains("exceed 128 KiB"));
    }

    #[test]
    fn structured_loader_orders_global_before_repository_and_rules() {
        let global = tempfile::tempdir().unwrap();
        std::fs::write(global.path().join("AGENTS.md"), "global guidance").unwrap();
        std::fs::create_dir_all(global.path().join("rules")).unwrap();
        std::fs::write(global.path().join("rules/01-style.md"), "global style").unwrap();

        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join(".git")).unwrap();
        std::fs::write(root.path().join("AGENTS.md"), "root guidance").unwrap();
        let workspace = root.path().join("crates/app");
        std::fs::create_dir_all(workspace.join(".agents/rules")).unwrap();
        std::fs::write(workspace.join("AGENTS.md"), "workspace guidance").unwrap();
        std::fs::write(
            workspace.join(".agents/rules/local.md"),
            "local rule guidance",
        )
        .unwrap();

        let resolved = load_structured(
            &workspace,
            &InstructionLoaderConfig {
                global_dir: Some(global.path().to_path_buf()),
                max_total_bytes: DEFAULT_INSTRUCTION_BUDGET_BYTES,
                guards: None,
            },
        )
        .unwrap();

        assert!(!resolved.is_legacy);
        let scopes: Vec<InstructionScope> = resolved.documents.iter().map(|d| d.scope).collect();
        assert_eq!(
            scopes,
            vec![
                InstructionScope::Global,
                InstructionScope::Global,
                InstructionScope::Repository,
                InstructionScope::Repository,
                InstructionScope::Repository,
            ]
        );
        let rendered = &resolved.rendered;
        assert!(rendered.find("global guidance") < rendered.find("global style"));
        assert!(rendered.find("global style") < rendered.find("root guidance"));
        assert!(rendered.find("root guidance") < rendered.find("workspace guidance"));
        assert!(rendered.find("workspace guidance") < rendered.find("local rule guidance"));
        assert!(resolved.omitted_documents().next().is_none());
    }

    #[test]
    fn structured_loader_omits_broadest_first_with_visible_notice_when_over_budget() {
        let global = tempfile::tempdir().unwrap();
        std::fs::write(global.path().join("AGENTS.md"), "G".repeat(400)).unwrap();

        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join(".git")).unwrap();
        std::fs::write(root.path().join("AGENTS.md"), "R".repeat(400)).unwrap();
        let workspace = root.path().join("sub");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("AGENTS.md"), "W".repeat(200)).unwrap();

        // Budget fits preamble + workspace (200B) + root (400B), but NOT global (400B).
        let resolved = load_structured(
            &workspace,
            &InstructionLoaderConfig {
                global_dir: Some(global.path().to_path_buf()),
                max_total_bytes: INSTRUCTION_PREAMBLE.len() + 720,
                guards: None,
            },
        )
        .unwrap();

        let omitted: Vec<&str> = resolved
            .omitted_documents()
            .map(|d| d.label.as_str())
            .collect();
        assert_eq!(omitted, vec!["global"]);

        let included: Vec<InstructionScope> =
            resolved.included_documents().map(|d| d.scope).collect();
        assert_eq!(
            included,
            vec![InstructionScope::Repository, InstructionScope::Repository]
        );
        assert!(resolved
            .rendered
            .contains("Omitted instructions (budget exceeded, broadest omitted first): global"));
        assert!(resolved.rendered.contains(&"W".repeat(200)));
    }

    #[cfg(unix)]
    #[test]
    fn structured_loader_rejects_global_symlink_escape() {
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.md");
        std::fs::write(&secret, "secret").unwrap();

        let global = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(&secret, global.path().join("AGENTS.md")).unwrap();

        let workspace = tempfile::tempdir().unwrap();
        let err = load_structured(
            workspace.path(),
            &InstructionLoaderConfig {
                global_dir: Some(global.path().to_path_buf()),
                max_total_bytes: DEFAULT_INSTRUCTION_BUDGET_BYTES,
                guards: None,
            },
        )
        .unwrap_err();
        assert!(err
            .to_string()
            .contains("outside the global instructions directory"));
    }

    #[test]
    fn discover_nested_finds_intermediate_agents_files_only_below_workspace() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join(".git")).unwrap();
        std::fs::write(root.path().join("AGENTS.md"), "root").unwrap();
        std::fs::create_dir_all(root.path().join("crates/core/src")).unwrap();
        std::fs::write(root.path().join("crates/AGENTS.md"), "crates rules").unwrap();
        std::fs::write(root.path().join("crates/core/AGENTS.md"), "core rules").unwrap();
        std::fs::create_dir_all(root.path().join("other")).unwrap();
        std::fs::write(root.path().join("other/AGENTS.md"), "other rules").unwrap();

        let target = root.path().join("crates/core/src/lib.rs");
        std::fs::write(&target, "pub fn x() {}").unwrap();

        let nested = discover_nested(root.path(), &target).unwrap();
        assert_eq!(nested.len(), 2);
        assert_eq!(nested[0].scope, InstructionScope::Nested);
        assert_eq!(nested[0].content, "crates rules");
        assert_eq!(nested[1].content, "core rules");

        // Accessing the workspace root itself returns no nested documents.
        assert!(discover_nested(root.path(), root.path())
            .unwrap()
            .is_empty());

        // Accessing a path outside the workspace returns no nested documents.
        let outside = tempfile::tempdir().unwrap();
        assert!(discover_nested(root.path(), outside.path())
            .unwrap()
            .is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn discover_nested_rejects_symlink_escape() {
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.md");
        std::fs::write(&secret, "secret").unwrap();

        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join(".git")).unwrap();
        std::fs::create_dir_all(root.path().join("sub")).unwrap();
        std::os::unix::fs::symlink(&secret, root.path().join("sub/AGENTS.md")).unwrap();

        let err = discover_nested(root.path(), &root.path().join("sub/file.rs")).unwrap_err();
        assert!(err.to_string().contains("outside the project"));
    }

    #[test]
    fn structured_loader_gives_distinct_repo_relative_labels_to_rules_and_keeps_contiguous_suffix()
    {
        let global = tempfile::tempdir().unwrap();
        // Small global file (20 bytes) — must STILL be omitted when the larger repo root fails budget.
        std::fs::write(global.path().join("AGENTS.md"), "tiny global").unwrap();

        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join(".git")).unwrap();
        std::fs::write(root.path().join("AGENTS.md"), "R".repeat(500)).unwrap();
        std::fs::create_dir_all(root.path().join(".agents/rules")).unwrap();
        std::fs::write(root.path().join(".agents/rules/a.md"), "rule a").unwrap();
        std::fs::write(root.path().join(".agents/rules/b.md"), "rule b").unwrap();

        let resolved = load_structured(
            root.path(),
            &InstructionLoaderConfig {
                global_dir: Some(global.path().to_path_buf()),
                // Fits preamble + a.md + b.md, but NOT the 500-byte root AGENTS.md.
                max_total_bytes: INSTRUCTION_PREAMBLE.len() + 200,
                guards: None,
            },
        )
        .unwrap();

        let rule_labels: Vec<&str> = resolved
            .included_documents()
            .map(|d| d.label.as_str())
            .collect();
        assert_eq!(
            rule_labels,
            vec![".agents/rules/a.md", ".agents/rules/b.md"]
        );

        // Both global (even though tiny!) and root must be omitted as a contiguous broadest prefix.
        let omitted_labels: Vec<&str> = resolved
            .omitted_documents()
            .map(|d| d.label.as_str())
            .collect();
        assert_eq!(omitted_labels, vec!["global", "the project root"]);
    }

    #[cfg(unix)]
    #[test]
    fn structured_loader_follows_in_root_global_rule_symlinks_and_deduplicates() {
        let global = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(global.path().join("rules")).unwrap();
        std::fs::write(global.path().join("shared.md"), "shared global rule").unwrap();
        std::os::unix::fs::symlink(
            global.path().join("shared.md"),
            global.path().join("rules/01-alias.md"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            global.path().join("shared.md"),
            global.path().join("rules/02-dup.md"),
        )
        .unwrap();

        let workspace = tempfile::tempdir().unwrap();
        let resolved = load_structured(
            workspace.path(),
            &InstructionLoaderConfig {
                global_dir: Some(global.path().to_path_buf()),
                max_total_bytes: DEFAULT_INSTRUCTION_BUDGET_BYTES,
                guards: None,
            },
        )
        .unwrap();
        assert_eq!(resolved.documents.len(), 1);
        assert_eq!(resolved.documents[0].content, "shared global rule");
    }
}
