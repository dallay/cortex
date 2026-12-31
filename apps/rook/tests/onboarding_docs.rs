//! Integration tests that validate Rook onboarding documentation against
//! `RookConfig::parse` and the `clap` CLI definition in `rook::cli::Cli`.

use clap::{error::ErrorKind, Parser};
use rook::cli::Cli;
use rook::config::RookConfig;

const ROOT_README: &str = include_str!("../../../README.md");
const ROOK_README: &str = include_str!("../README.md");
const CONFIG_GUIDE: &str = include_str!("../../../docs/rook/configuration.md");

const PARTIAL_MARKER: &str = "# rook-config: partial";

#[derive(Debug, PartialEq, Eq)]
struct FencedBlock {
    lang: String,
    start_line: usize,
    content: String,
}

fn extract_fenced_blocks(markdown: &str) -> Vec<FencedBlock> {
    let mut blocks = Vec::new();
    let mut in_fence = false;
    let mut fence_indent = 0usize;
    let mut lang = String::new();
    let mut start_line = 0usize;
    let mut lines: Vec<String> = Vec::new();

    for (idx, raw_line) in markdown.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim_start();
        let indent = raw_line.len() - trimmed.len();

        if !in_fence {
            if let Some(rest) = trimmed.strip_prefix("```") {
                in_fence = true;
                fence_indent = indent;
                lang = rest
                    .split_whitespace()
                    .next()
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                start_line = line_no;
                lines.clear();
            }
        } else if trimmed.starts_with("```") {
            blocks.push(FencedBlock {
                lang: std::mem::take(&mut lang),
                start_line,
                content: lines.join("\n"),
            });
            in_fence = false;
        } else {
            let strip = indent.min(fence_indent);
            lines.push(raw_line[strip..].to_owned());
        }
    }

    blocks
}

fn is_partial_toml(content: &str) -> bool {
    content.lines().map(str::trim).find(|line| !line.is_empty()) == Some(PARTIAL_MARKER)
}

fn validate_toml_block(
    doc_name: &str,
    start_line: usize,
    content: &str,
    allow_partial: bool,
    require_quickstart_tables: bool,
) -> Result<(), String> {
    let value: toml::Value = toml::from_str(content)
        .map_err(|err| format!("{doc_name}:{start_line}: invalid TOML syntax: {err}"))?;

    if value.get("audit").is_some() {
        return Err(format!(
            "{doc_name}:{start_line}: nonexistent [audit] table is not supported by RookConfig"
        ));
    }

    if let Some(auth) = value.get("auth").and_then(toml::Value::as_table) {
        if auth.contains_key("enabled") {
            return Err(format!(
                "{doc_name}:{start_line}: `enabled` must be nested under [auth.api_keys], not [auth]"
            ));
        }
    }

    if is_partial_toml(content) {
        if !allow_partial {
            return Err(format!(
                "{doc_name}:{start_line}: partial TOML marker is not allowed in {doc_name}"
            ));
        }
        return Ok(());
    }

    if require_quickstart_tables {
        if value.get("routing").is_none() {
            return Err(format!(
                "{doc_name}:{start_line}: quick start config must explicitly configure [routing]"
            ));
        }
        let has_auth_api_keys = value
            .get("auth")
            .and_then(|auth| auth.get("api_keys"))
            .is_some();
        if !has_auth_api_keys {
            return Err(format!(
                "{doc_name}:{start_line}: quick start config must explicitly configure [auth.api_keys]"
            ));
        }
    }

    RookConfig::parse(content)
        .map(|_| ())
        .map_err(|err| format!("{doc_name}:{start_line}: RookConfig::parse failed: {err}"))
}

fn join_shell_continuations(content: &str) -> Vec<(usize, String)> {
    let mut commands = Vec::new();
    let mut current = String::new();
    let mut start_offset = 0usize;
    let mut in_single = false;
    let mut in_double = false;

    for (idx, raw_line) in content.lines().enumerate() {
        let trimmed = raw_line.trim();
        if current.is_empty() {
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            start_offset = idx + 1;
        }

        let continued = !in_single && !in_double && trimmed.ends_with('\\');
        let piece = if continued {
            trimmed.strip_suffix('\\').unwrap_or(trimmed).trim_end()
        } else {
            trimmed
        };

        let mut chars = piece.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\'' if !in_double => in_single = !in_single,
                '"' if !in_single => in_double = !in_double,
                '\\' if !in_single => {
                    let _ = chars.next();
                }
                _ => {}
            }
        }

        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(piece);

        if !continued && !in_single && !in_double {
            commands.push((start_offset, std::mem::take(&mut current)));
        }
    }

    if !current.is_empty() {
        commands.push((start_offset, current));
    }

    commands
}

fn tokenize_shell_words(command: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut chars = command.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;

    while let Some(ch) = chars.next() {
        match ch {
            '\'' if !in_double => {
                in_single = !in_single;
            }
            '"' if !in_single => {
                in_double = !in_double;
            }
            '\\' if !in_single => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            '#' if !in_single && !in_double && current.is_empty() => {
                break;
            }
            c if c.is_whitespace() && !in_single && !in_double => {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(ch),
        }
    }

    if in_single || in_double {
        return Err(format!("unterminated quote in command: {command}"));
    }
    if !current.is_empty() {
        words.push(current);
    }
    Ok(words)
}

fn is_env_assignment(word: &str) -> bool {
    let Some((key, _)) = word.split_once('=') else {
        return false;
    };
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

fn extract_rook_argv(command: &str) -> Result<Option<Vec<String>>, String> {
    let words = tokenize_shell_words(command)?;
    let mut idx = 0;
    while idx < words.len() && is_env_assignment(&words[idx]) {
        idx += 1;
    }
    let slice = &words[idx..];
    if slice.is_empty() {
        return Ok(None);
    }
    if slice[0] == "rook" {
        return Ok(Some(slice.to_vec()));
    }
    // Support `docker exec ... <container> rook <args...>` invocations.
    if slice.len() >= 4 && slice[0] == "docker" && slice[1] == "exec" {
        if let Some(pos) = slice.iter().position(|w| w == "rook") {
            return Ok(Some(slice[pos..].to_vec()));
        }
    }
    Ok(None)
}

fn validate_cli_invocation(doc_name: &str, line_no: usize, argv: &[String]) -> Result<(), String> {
    match Cli::try_parse_from(argv) {
        Ok(_) => Ok(()),
        Err(err)
            if matches!(
                err.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) =>
        {
            Ok(())
        }
        Err(err) => Err(format!(
            "{doc_name}:{line_no}: invalid `rook` CLI invocation `{}`: {err}",
            argv.join(" ")
        )),
    }
}

#[test]
fn onboarding_toml_blocks_parse_with_rook_config() {
    let docs = [
        ("README.md", ROOT_README, false, true),
        ("apps/rook/README.md", ROOK_README, false, true),
        ("docs/rook/configuration.md", CONFIG_GUIDE, true, false),
    ];

    let mut errors = Vec::new();
    for (doc_name, contents, allow_partial, require_quickstart_tables) in docs {
        let toml_blocks: Vec<FencedBlock> = extract_fenced_blocks(contents)
            .into_iter()
            .filter(|block| block.lang == "toml")
            .collect();

        assert!(
            !toml_blocks.is_empty(),
            "expected at least one fenced toml block in {doc_name}"
        );

        for block in toml_blocks {
            if let Err(err) = validate_toml_block(
                doc_name,
                block.start_line,
                &block.content,
                allow_partial,
                require_quickstart_tables,
            ) {
                errors.push(err);
            }
        }
    }

    assert!(
        errors.is_empty(),
        "TOML documentation validation failed:\n{}",
        errors.join("\n")
    );
}

#[test]
fn onboarding_cli_invocations_match_clap_command_tree() {
    let docs = [
        ("README.md", ROOT_README),
        ("apps/rook/README.md", ROOK_README),
        ("docs/rook/configuration.md", CONFIG_GUIDE),
    ];

    let mut validated_count = 0usize;
    let mut errors = Vec::new();

    for (doc_name, contents) in docs {
        for block in extract_fenced_blocks(contents) {
            if !matches!(block.lang.as_str(), "bash" | "sh" | "shell") {
                continue;
            }
            for (offset, command) in join_shell_continuations(&block.content) {
                let line_no = block.start_line + offset;
                match extract_rook_argv(&command) {
                    Ok(Some(argv)) => {
                        validated_count += 1;
                        if let Err(err) = validate_cli_invocation(doc_name, line_no, &argv) {
                            errors.push(err);
                        }
                    }
                    Ok(None) => {}
                    Err(err) => errors.push(format!("{doc_name}:{line_no}: {err}")),
                }
            }
        }
    }

    assert!(
        validated_count > 0,
        "expected at least one documented `rook` CLI invocation to validate"
    );
    assert!(
        errors.is_empty(),
        "CLI documentation validation failed:\n{}",
        errors.join("\n")
    );
}

#[test]
fn onboarding_docs_contain_no_removed_sections_flags_or_env_vars() {
    for (doc_name, contents) in [
        ("apps/rook/README.md", ROOK_README),
        ("docs/rook/configuration.md", CONFIG_GUIDE),
    ] {
        for forbidden in ["[audit]", "ROOK_HOST", "ROOK_PORT", "--host", "--port"] {
            assert!(
                !contents.contains(forbidden),
                "{doc_name} must not contain stale reference `{forbidden}`"
            );
        }
    }

    // `rook --config` is not a top-level flag (only `seed-admin --config` and `auth siwc --config` exist).
    assert!(
        !ROOK_README.contains("rook --config"),
        "apps/rook/README.md must not document nonexistent top-level `rook --config`"
    );
    assert!(
        !ROOK_README.contains("build: ."),
        "apps/rook/README.md must not use broken `build: .` in Docker Compose"
    );
}

#[test]
fn validator_rejects_missing_routing_table() {
    let broken = r#"
[server]
host = "127.0.0.1"
port = 3773

[cache]
enabled = true
ttl_secs = 3600

[auth.api_keys]
enabled = true
"#;
    let err = validate_toml_block("README.md", 1, broken, false, true)
        .expect_err("missing [routing] must fail validation");
    assert!(err.contains("[routing]"), "unexpected error: {err}");

    let parse_err = validate_toml_block("docs/rook/configuration.md", 1, broken, true, false)
        .expect_err("RookConfig::parse must reject config missing [routing]");
    assert!(
        parse_err.contains("RookConfig::parse failed"),
        "unexpected error: {parse_err}"
    );
}

#[test]
fn validator_rejects_audit_table_and_top_level_auth_enabled() {
    let with_audit = r#"
[server]
host = "127.0.0.1"
port = 3773

[routing]
strategy = "priority"

[cache]
enabled = true
ttl_secs = 300

[audit]
enabled = true

[auth.api_keys]
enabled = true
"#;
    assert!(validate_toml_block("apps/rook/README.md", 1, with_audit, false, true).is_err());

    let with_top_level_auth = r#"
[server]
host = "127.0.0.1"
port = 3773

[routing]
strategy = "priority"

[cache]
enabled = true
ttl_secs = 300

[auth]
enabled = false
"#;
    assert!(
        validate_toml_block("apps/rook/README.md", 1, with_top_level_auth, false, true).is_err()
    );
}

#[test]
fn validator_rejects_invalid_cli_flags() {
    for bad in [
        vec![
            "rook".to_owned(),
            "--port".to_owned(),
            "8080".to_owned(),
            "--config".to_owned(),
            "/etc/rook.toml".to_owned(),
        ],
        vec!["rook".to_owned(), "--host".to_owned(), "0.0.0.0".to_owned()],
        vec!["rook".to_owned(), "nonexistent-subcommand".to_owned()],
    ] {
        assert!(
            validate_cli_invocation("apps/rook/README.md", 1, &bad).is_err(),
            "expected `{}` to fail CLI validation",
            bad.join(" ")
        );
    }
}

#[test]
fn siwc_is_guided_identifies_guided_subcommands() {
    use rook::cli::SiwcCommands;

    assert!(SiwcCommands::ConnectStatus.is_guided());
    assert!(SiwcCommands::Connect {
        to: "user@host".to_owned(),
        expect_host_id: "urn:uuid:00000000-0000-0000-0000-000000000000".to_owned(),
        account: None,
        label: None,
    }
    .is_guided());
    assert!(SiwcCommands::ConnectResolve {
        account: "acct".to_owned(),
        imported: true,
        not_imported: false,
    }
    .is_guided());

    assert!(!SiwcCommands::HostId.is_guided());
    assert!(!SiwcCommands::List.is_guided());
    assert!(!SiwcCommands::Import.is_guided());
}
