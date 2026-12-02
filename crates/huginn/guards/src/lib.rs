//! Restrictive guardrails for native tools; they do not constitute a sandbox.
mod paths;

/// Classifies a path as sensitive using the shared Huginn path policy.
pub fn sensitive(path: &std::path::Path) -> bool {
    paths::sensitive(path)
}
mod plugin;
mod shell;
pub use plugin::GuardsPlugin;
use serde::Deserialize;
use std::path::{Component, Path, PathBuf};

#[derive(Default)]
pub struct Guardrails {
    block_commands: Vec<String>,
    block_paths: Vec<PathBuf>,
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Configuration {
    block_commands: Vec<String>,
    block_paths: Vec<String>,
}
impl Guardrails {
    /// Builds additive restrictions from text; it does not read a project file.
    /// Accepts `block_paths` and `block_commands`; unknown fields produce an error.
    pub fn from_toml(text: &str) -> std::result::Result<Self, &'static str> {
        if text.len() > 65_536 {
            return Err("guardrails: configuration exceeds 64 KiB");
        }
        let config: Configuration =
            toml::from_str(text).map_err(|_| "guardrails: invalid configuration")?;
        if config.block_commands.len() > 128 || config.block_paths.len() > 128 {
            return Err("guardrails: too many project rules");
        }
        if config.block_commands.iter().any(|s| {
            s.is_empty()
                || s.len() > 128
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        }) {
            return Err("guardrails: invalid blocked executable");
        }
        if config.block_paths.iter().any(|s| {
            s.is_empty()
                || s.len() > 1024
                || s.chars().any(char::is_control)
                || Path::new(s)
                    .components()
                    .any(|c| !matches!(c, Component::Normal(_)))
        }) {
            return Err("guardrails: blocked paths must be relative without traversal");
        }
        Ok(Self {
            block_commands: config.block_commands,
            block_paths: config.block_paths.into_iter().map(Into::into).collect(),
        })
    }
    pub fn check_shell(&self, command: &str) -> std::result::Result<(), &'static str> {
        shell::check(command, &self.block_commands)?;
        for command in shell::words(command)? {
            for word in command.args.iter().chain(&command.redirects) {
                self.check_lexical_path(Path::new(word))?;
                if let Some((_, value)) = word.split_once('=') {
                    self.check_lexical_path(Path::new(value))?;
                }
            }
        }
        Ok(())
    }
    pub fn check_shell_in(
        &self,
        workspace: &Path,
        command: &str,
    ) -> std::result::Result<(), &'static str> {
        self.check_shell(command)?;
        for command in shell::words(command)? {
            for word in command.args.iter().chain(&command.redirects) {
                self.check_path(workspace, Path::new(word))?;
                if let Some((_, value)) = word.split_once('=') {
                    self.check_path(workspace, Path::new(value))?;
                }
            }
        }
        Ok(())
    }
    /// Checks sensitive names and project prefixes, without granting access.
    /// Resolves aliases and the existing ancestor of new destinations.
    /// Dangling links fail; it does not provide atomic confinement against race conditions.
    pub fn check_path(
        &self,
        workspace: &Path,
        requested: &Path,
    ) -> std::result::Result<(), &'static str> {
        self.check_lexical_path(requested.strip_prefix(workspace).unwrap_or(requested))?;
        let candidate = workspace.join(requested);
        let resolved = paths::resolve_nearest(&candidate)?;
        let root = workspace
            .canonicalize()
            .map_err(|_| "guardrails: workspace unavailable")?;
        self.check_lexical_path(resolved.strip_prefix(&root).unwrap_or(&resolved))
    }
    /// Checks guard rules for a path already resolved relative to an authorized workspace.
    pub fn check_relative_path(&self, path: &Path) -> std::result::Result<(), &'static str> {
        if path.is_absolute()
            || path.components().any(|component| {
                matches!(
                    component,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            return Err("guardrails: path must be workspace-relative");
        }
        self.check_lexical_path(path)
    }
    fn check_lexical_path(&self, path: &Path) -> std::result::Result<(), &'static str> {
        if paths::sensitive(path)
            || self.block_paths.iter().any(|blocked| {
                paths::starts_with_ascii_case_insensitive(&paths::normalized(path), blocked)
            })
        {
            return Err("guardrails: sensitive path blocked");
        }
        Ok(())
    }
}
