//! Binary-level CLI contract tests.
//!
//! Unit tests in `src/main.rs` exercise handlers directly. These tests launch
//! the binary to verify its startup ordering and environment handling.

use std::process::{Command, Output};

const BINARY: &str = env!("CARGO_BIN_EXE_muninn");
const FAST_FAILURE_URI: &str = "bolt://127.0.0.1:99999";

fn run_cli(arguments: &[&str], environment: &[(&str, &str)]) -> Output {
    let mut command = Command::new(BINARY);
    command.args(arguments).env_clear();
    for (key, value) in environment {
        command.env(key, value);
    }
    command.output().expect("muninn binary must start")
}

fn bootstrap_arguments() -> [&'static str; 6] {
    [
        "--embedding-provider",
        "none",
        "--neo4j-uri",
        FAST_FAILURE_URI,
        "--neo4j-password",
        "synthetic-test-password",
    ]
}

#[test]
fn cli_rejects_ambient_geocoding_override_before_database_bootstrap() {
    let arguments = [
        "--embedding-provider",
        "none",
        "--neo4j-uri",
        FAST_FAILURE_URI,
        "--neo4j-password",
        "synthetic-test-password",
        "--geocoding-enabled",
        "bridge",
    ];
    let output = run_cli(
        &arguments,
        &[
            ("NAM_GEOCODING__RATE_LIMIT_PER_SECOND", "0"),
            (
                "MUNINN_BRIDGE_HTTP_BEARER_TOKEN",
                "synthetic-bridge-token-for-cli-tests",
            ),
            ("MUNINN_BRIDGE_OWNER_IDENTIFIER", "synthetic-cli-owner"),
        ],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(!output.status.success());
    assert!(
        stderr.contains("geocoding configuration rejected"),
        "{stderr}"
    );
    assert!(!stderr.contains("Neo4j initialisation failed"), "{stderr}");
}

#[test]
fn cli_uses_geocoding_default_when_environment_is_cleared() {
    let arguments = [
        "--embedding-provider",
        "none",
        "--neo4j-uri",
        FAST_FAILURE_URI,
        "--neo4j-password",
        "synthetic-test-password",
        "--geocoding-enabled",
        "bridge",
    ];
    let output = run_cli(
        &arguments,
        &[
            (
                "MUNINN_BRIDGE_HTTP_BEARER_TOKEN",
                "synthetic-bridge-token-for-cli-tests",
            ),
            ("MUNINN_BRIDGE_OWNER_IDENTIFIER", "synthetic-cli-owner"),
        ],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(!output.status.success());
    assert!(stderr.contains("Neo4j initialisation failed"), "{stderr}");
    assert!(
        !stderr.contains("geocoding configuration rejected"),
        "{stderr}"
    );
}

#[test]
fn doctor_stats_and_ontology_cli_fail_before_handler_dispatch_without_neo4j() {
    for (command, output_marker) in [
        (&["doctor"][..], "=== Muninn Doctor ==="),
        (&["stats"][..], "=== Muninn Memory Metrics ==="),
        (&["ontology", "list"][..], "=== Built-in Ontologies ==="),
    ] {
        let mut arguments = bootstrap_arguments().to_vec();
        arguments.extend_from_slice(command);
        let output = run_cli(&arguments, &[]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert!(
            !output.status.success(),
            "{command:?} unexpectedly succeeded"
        );
        assert!(stderr.contains("Neo4j initialisation failed"), "{stderr}");
        assert!(!stdout.contains(output_marker), "{stdout}");
    }
}

/// Run `stats` with the embedding flags; the embedder is built before the
/// database, so a factory error surfaces without Neo4j.
fn embedding_failure(flags: &[&str], environment: &[(&str, &str)]) -> String {
    let mut arguments = vec![
        "--neo4j-uri",
        FAST_FAILURE_URI,
        "--neo4j-password",
        "synthetic-test-password",
    ];
    arguments.extend_from_slice(flags);
    arguments.push("stats");
    let output = run_cli(&arguments, environment);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(!output.status.success(), "{stderr}");
    assert!(!stderr.contains("Neo4j initialisation failed"), "{stderr}");
    stderr
}

#[test]
fn embedding_shorthand_flag() {
    // The shorthand reaches `from_provider`: an unknown provider has no route.
    let stderr = embedding_failure(
        &[
            "--embedding",
            "cohere/embed-english-v3.0",
            "--embedding-identity",
            "c:v3",
        ],
        &[],
    );
    assert!(
        stderr.contains("No embedding adapter available for provider 'cohere'."),
        "{stderr}"
    );
    let stderr = embedding_failure(
        &["--embedding-identity", "c:v3"],
        &[("NAM_EMBEDDING", "cohere/embed")],
    );
    assert!(stderr.contains("provider 'cohere'"), "{stderr}");
}

#[cfg(not(feature = "vertex"))]
#[test]
fn vertex_flags_reach_the_factory() {
    let stderr = embedding_failure(
        &[
            "--embedding-provider",
            "vertex-ai",
            "--embedding-project-id",
            "p",
            "--embedding-location",
            "europe-west4",
            "--embedding-task-type",
            "RETRIEVAL_QUERY",
            "--embedding-output-dimensionality",
            "256",
            "--embedding-identity",
            "vertex:005:v1",
        ],
        &[],
    );
    assert!(stderr.contains("`vertex` feature"), "{stderr}");
    // Without the project id the factory names the variable first.
    let stderr = embedding_failure(
        &["--embedding-identity", "vertex:005:v1"],
        &[("NAM_EMBEDDING__PROVIDER", "vertex_ai")],
    );
    assert!(stderr.contains("NAM_EMBEDDING__PROJECT_ID"), "{stderr}");
}

#[cfg(not(feature = "bedrock"))]
#[test]
fn bedrock_flags_reach_the_factory() {
    let stderr = embedding_failure(
        &[
            "--embedding-provider",
            "bedrock",
            "--embedding-aws-region",
            "eu-west-1",
            "--embedding-aws-profile",
            "memory",
            "--embedding-batch-size",
            "10",
            "--embedding-identity",
            "titan:v2",
        ],
        &[],
    );
    assert!(stderr.contains("`bedrock` feature"), "{stderr}");
}

#[cfg(not(feature = "local-bert"))]
#[test]
fn sentence_transformers_flags_reach_the_factory() {
    let stderr = embedding_failure(
        &[
            "--embedding-provider",
            "sentence-transformers",
            "--embedding-model",
            "all-MiniLM-L6-v2",
            "--embedding-bundle-path",
            "/synthetic/bundle",
            "--embedding-bundle-id",
            "synthetic",
            "--embedding-device",
            "cpu",
        ],
        &[],
    );
    assert!(stderr.contains("`local-bert` feature"), "{stderr}");
    let stderr = embedding_failure(&[], &[("NAM_EMBEDDING__PROVIDER", "sentence_transformers")]);
    assert!(stderr.contains("NAM_EMBEDDING__BUNDLE_PATH"), "{stderr}");
}

#[test]
fn embedding_max_retries_is_capped() {
    let stderr = embedding_failure(&["--embedding-max-retries", "11"], &[]);
    assert!(stderr.contains("--embedding-max-retries"), "{stderr}");
    assert!(stderr.contains("0..=10"), "{stderr}");
}
