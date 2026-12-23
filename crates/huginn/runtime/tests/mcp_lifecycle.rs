//! MCP discovery/publication rollback is separate from transport timing tests.
use async_trait::async_trait;
use huginn_application::output::MAX_TOOL_HOOK_ANNOTATION_BYTES;
use huginn_core::{
    ApprovalPolicy, ApprovalRequest, CancellationToken, PreparedAction, Result, ToolCall,
    ToolContext, ToolRegistry,
};
use huginn_runtime::{
    mcp::{McpClients, ServerConfig},
    tools::{Registry, MAX_OUTPUT_BYTES},
};
use serde_json::json;
use std::collections::BTreeMap;

const FIXTURE_TIMEOUT_SECS: u64 = 30;

#[path = "support/runfiles.rs"]
mod runfiles;

struct Allow;
#[async_trait]
impl ApprovalPolicy for Allow {
    async fn approve(
        &self,
        _: &ApprovalRequest,
        _: CancellationToken,
    ) -> Result<huginn_core::ApprovalDecision> {
        Ok(huginn_core::ApprovalDecision::ApproveOnce)
    }
}
struct Deny;
#[async_trait]
impl ApprovalPolicy for Deny {
    async fn approve(
        &self,
        _: &ApprovalRequest,
        _: CancellationToken,
    ) -> Result<huginn_core::ApprovalDecision> {
        Ok(huginn_core::ApprovalDecision::Reject)
    }
}
fn mcp_config() -> ServerConfig {
    ServerConfig {
        name: "fixture".into(),
        command: "python3".into(),
        args: vec![runfiles::resolve(
            "_main/crates/huginn/runtime/tests/fixtures/mcp_server.py",
            std::path::Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/mcp_server.py"
            )),
        )
        .display()
        .to_string()],
        env: BTreeMap::new(),
        env_from: BTreeMap::new(),
    }
}

fn mcp_config_with_schema(schema_case: &str) -> ServerConfig {
    let mut config = mcp_config();
    config.env.insert("SCHEMA_CASE".into(), schema_case.into());
    config
}

fn mcp_config_with_resources() -> ServerConfig {
    let mut config = mcp_config();
    config.env.insert("RESOURCES".into(), "1".into());
    config
}

#[tokio::test]
async fn mcp_fixture_ignores_environment_supplied_marker_path() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let outside_marker = root.path().join("outside-marker");
    let registry = Registry::default();
    let mut config = mcp_config();
    config
        .env
        .insert("MARKER".into(), outside_marker.display().to_string());

    let mut clients = McpClients::connect(
        &[config],
        &workspace,
        &registry,
        &Allow,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .await
    .unwrap();

    assert!(!outside_marker.exists());
    assert_eq!(
        std::fs::read_to_string(workspace.join("marker")).unwrap(),
        "started\n"
    );
    clients.shutdown().await.unwrap();
}

async fn execute_approved(
    tool: &dyn huginn_core::Tool,
    context: &ToolContext,
    id: &str,
    arguments: serde_json::Value,
) -> Result<String> {
    let definition = tool.definition();
    let prepared = tool
        .prepare(
            &ToolCall {
                id: id.into(),
                name: definition.name,
                arguments,
            },
            context,
        )
        .await?;
    let approval = prepared
        .approval
        .as_ref()
        .expect("resource operations require host approval");
    assert!(approval.action.starts_with("mcp.fixture."));
    assert_eq!(
        Allow
            .approve(approval, context.cancellation.clone())
            .await?,
        huginn_core::ApprovalDecision::ApproveOnce
    );
    tool.execute(prepared, context).await
}

async fn wait_for_marker(path: std::path::PathBuf, expected: &'static str) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async move {
        loop {
            if std::fs::read_to_string(&path).is_ok_and(|contents| contents.contains(expected)) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("MCP fixture should record the request");
}

#[tokio::test]
async fn partial_mcp_discovery_and_later_server_failure_leave_registry_unchanged() {
    use huginn_core::kernel::Supervisor;
    use huginn_runtime::{mcp::register_plugins, tools::RegistryPlugin};
    let temp = tempfile::tempdir().unwrap();
    let registry = Registry::native(1).unwrap();
    let before = serde_json::to_value(registry.definitions()).unwrap();
    let mut failing = mcp_config();
    failing.name = "zz_failure".into();
    failing.command = "/nonexistent/mcp-server".into();
    let configs = [mcp_config(), failing];
    let policy = std::sync::Arc::new(Allow);

    // Standalone API must be transactional as well as the production plugin path.
    assert!(McpClients::connect(
        &configs,
        temp.path(),
        &registry,
        policy.as_ref(),
        CancellationToken::new(),
        3
    )
    .await
    .is_err());
    assert_eq!(
        serde_json::to_value(registry.definitions()).unwrap(),
        before
    );
    let mut supervisor = Supervisor::default();
    supervisor
        .register(Box::new(RegistryPlugin(registry.clone())))
        .unwrap();
    supervisor.start().await.unwrap();
    register_plugins(
        &mut supervisor,
        &configs,
        temp.path(),
        policy,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .unwrap();
    assert!(supervisor.start().await.is_err());
    assert_eq!(
        serde_json::to_value(registry.definitions()).unwrap(),
        before
    );
    supervisor.shutdown().await;
}

#[tokio::test]
async fn unsupported_mcp_schema_keyword_omits_only_its_tool() {
    let temp = tempfile::tempdir().unwrap();
    let marker = temp.path().join("marker");
    let registry = Registry::default();
    let mut clients = McpClients::connect(
        &[mcp_config_with_schema("unsupported")],
        temp.path(),
        &registry,
        &Allow,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .await
    .unwrap();
    assert!(registry.definitions().is_empty());
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "started\n");
    clients.shutdown().await.unwrap();
}

#[tokio::test]
async fn malformed_mcp_tool_schema_does_not_hide_valid_tools() {
    let temp = tempfile::tempdir().unwrap();
    let registry = Registry::default();
    let mut config = mcp_config();
    config.env.insert("BAD_SCHEMA".into(), "1".into());

    let mut clients = McpClients::connect(
        &[config],
        temp.path(),
        &registry,
        &Allow,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .await
    .unwrap();

    assert!(registry.get("mcp_fixture_0").is_some());
    assert!(registry.get("mcp_fixture_1").is_none());
    clients.shutdown().await.unwrap();
}

#[tokio::test]
async fn resource_only_mcp_server_registers_resources_without_tool_discovery() {
    let temp = tempfile::tempdir().unwrap();
    let registry = Registry::default();
    let mut config = mcp_config_with_resources();
    config.env.insert("NO_TOOLS".into(), "1".into());

    let mut clients = McpClients::connect(
        &[config],
        temp.path(),
        &registry,
        &Allow,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .await
    .unwrap();

    assert!(registry.get("mcp_fixture_0").is_none());
    assert!(registry.get("mcp_fixture_resources").is_some());
    clients.shutdown().await.unwrap();
}

#[tokio::test]
async fn explicit_null_schema_keywords_are_rejected_before_publication() {
    for schema_case in ["null-minimum", "null-title"] {
        let temp = tempfile::tempdir().unwrap();
        let registry = Registry::default();

        let mut clients = McpClients::connect(
            &[mcp_config_with_schema(schema_case)],
            temp.path(),
            &registry,
            &Allow,
            CancellationToken::new(),
            FIXTURE_TIMEOUT_SECS,
        )
        .await
        .unwrap();

        assert!(
            registry.definitions().is_empty(),
            "schema case: {schema_case}"
        );
        clients.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn mcp_arguments_invalid_under_schema_fail_during_prepare() {
    let temp = tempfile::tempdir().unwrap();
    let marker = temp.path().join("marker");
    let registry = Registry::default();
    let mut clients = McpClients::connect(
        &[mcp_config_with_schema("strict")],
        temp.path(),
        &registry,
        &Allow,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .await
    .unwrap();
    let tool = registry.get("mcp_fixture_0").unwrap();
    let context = ToolContext {
        selected_skills: vec![],
        workspace: temp.path().into(),
        cancellation: CancellationToken::new(),
    };

    for (id, arguments) in [
        ("missing", json!({})),
        ("type", json!({"query": 42})),
        ("extra", json!({"query": "search", "unexpected": true})),
        ("minimum", json!({"query": "search", "limit": 0})),
        ("maximum", json!({"query": "search", "limit": 21})),
    ] {
        let prepared = tool
            .prepare(
                &ToolCall {
                    id: id.into(),
                    name: "mcp_fixture_0".into(),
                    arguments,
                },
                &context,
            )
            .await;
        if let Ok(prepared) = prepared {
            drop(prepared);
            clients.shutdown().await.unwrap();
            panic!("schema-invalid arguments were prepared: {id}");
        }
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "started\n");
    }

    assert!(tool
        .execute(
            PreparedAction {
                approval: None,
                payload: json!({"query": "", "limit": 2}),
                resource: None,
            },
            &context,
        )
        .await
        .is_err());
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "started\n");

    let prepared = tool
        .prepare(
            &ToolCall {
                id: "valid".into(),
                name: "mcp_fixture_0".into(),
                arguments: json!({"query": "search"}),
            },
            &context,
        )
        .await
        .unwrap();
    assert!(prepared.approval.is_some());
    assert_eq!(
        Allow
            .approve(
                prepared.approval.as_ref().unwrap(),
                context.cancellation.clone()
            )
            .await
            .unwrap(),
        huginn_core::ApprovalDecision::ApproveOnce
    );
    tool.execute(prepared, &context).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap(),
        "started\ncalled\n"
    );
    clients.shutdown().await.unwrap();
}

#[tokio::test]
async fn mcp_integer_bounds_are_checked_without_floating_point_rounding() {
    let temp = tempfile::tempdir().unwrap();
    let registry = Registry::default();
    let mut clients = McpClients::connect(
        &[mcp_config_with_schema("integer-large")],
        temp.path(),
        &registry,
        &Allow,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .await
    .unwrap();
    let tool = registry.get("mcp_fixture_0").unwrap();
    let prepared = tool
        .prepare(
            &ToolCall {
                id: "exact-integer".into(),
                name: "mcp_fixture_0".into(),
                arguments: json!({"count": 9007199254740993_u64}),
            },
            &ToolContext {
                selected_skills: vec![],
                workspace: temp.path().into(),
                cancellation: CancellationToken::new(),
            },
        )
        .await;

    assert!(prepared.is_err());
    clients.shutdown().await.unwrap();
}

#[tokio::test]
async fn mcp_resource_pages_replay_committed_cursors_and_reject_old_traversals() {
    let temp = tempfile::tempdir().unwrap();
    let marker = temp.path().join("marker");
    let registry = Registry::default();
    let mut config = mcp_config_with_resources();
    config.env.insert("RESOURCE_ERROR_ONCE".into(), "1".into());
    let mut clients = McpClients::connect(
        &[config],
        temp.path(),
        &registry,
        &Allow,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .await
    .unwrap();
    let Some(tool) = registry.get("mcp_fixture_resources") else {
        clients.shutdown().await.unwrap();
        panic!("MCP resources capability was not registered");
    };
    let context = ToolContext {
        selected_skills: vec![],
        workspace: temp.path().into(),
        cancellation: CancellationToken::new(),
    };

    assert!(tool
        .prepare(
            &ToolCall {
                id: "unknown-uri".into(),
                name: "mcp_fixture_resources".into(),
                arguments: json!({"operation": "read", "uri": "mcp://fixture/unknown"}),
            },
            &context,
        )
        .await
        .is_err());
    assert!(tool
        .prepare(
            &ToolCall {
                id: "unknown-cursor".into(),
                name: "mcp_fixture_resources".into(),
                arguments: json!({"operation": "list_resources", "cursor": "not-issued"}),
            },
            &context,
        )
        .await
        .is_err());
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "started\n");

    let first_page: serde_json::Value = serde_json::from_str(
        &execute_approved(
            tool.as_ref(),
            &context,
            "list-first",
            json!({"operation": "list_resources"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(first_page["resources"][0]["uri"], "mcp://fixture/first");
    assert_eq!(first_page["next_cursor"], "page-2");

    assert!(execute_approved(
        tool.as_ref(),
        &context,
        "list-second-rejected",
        json!({"operation": "list_resources", "cursor": "page-2"}),
    )
    .await
    .is_err());

    let second_page_output = execute_approved(
        tool.as_ref(),
        &context,
        "list-second",
        json!({"operation": "list_resources", "cursor": "page-2"}),
    )
    .await
    .unwrap();
    let second_page: serde_json::Value = serde_json::from_str(&second_page_output).unwrap();
    assert_eq!(second_page["resources"].as_array().unwrap().len(), 3);
    let resource_calls_before_replay = std::fs::read_to_string(&marker)
        .unwrap()
        .matches("resource_list\n")
        .count();
    let repeated_page: serde_json::Value = serde_json::from_str(
        &execute_approved(
            tool.as_ref(),
            &context,
            "repeated-cursor-replay",
            json!({"operation": "list_resources", "cursor": "page-2"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(repeated_page, second_page);
    assert_eq!(
        std::fs::read_to_string(&marker)
            .unwrap()
            .matches("resource_list\n")
            .count(),
        resource_calls_before_replay
    );

    let templates: serde_json::Value = serde_json::from_str(
        &execute_approved(
            tool.as_ref(),
            &context,
            "templates",
            json!({"operation": "list_templates"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        templates["resource_templates"][0]["uri_template"],
        "mcp://fixture/item/{id}"
    );
    assert!(tool
        .prepare(
            &ToolCall {
                id: "old-cursor-after-new-listing".into(),
                name: "mcp_fixture_resources".into(),
                arguments: json!({"operation": "list_resources", "cursor": "page-2"}),
            },
            &context,
        )
        .await
        .is_err());

    let first_read = tool
        .prepare(
            &ToolCall {
                id: "preview-first".into(),
                name: "mcp_fixture_resources".into(),
                arguments: json!({"operation": "read", "uri": "mcp://fixture/first"}),
            },
            &context,
        )
        .await
        .unwrap();
    let second_read = tool
        .prepare(
            &ToolCall {
                id: "preview-second".into(),
                name: "mcp_fixture_resources".into(),
                arguments: json!({"operation": "read", "uri": "mcp://fixture/second"}),
            },
            &context,
        )
        .await
        .unwrap();
    let first_preview = &first_read.approval.as_ref().unwrap().preview;
    let second_preview = &second_read.approval.as_ref().unwrap().preview;
    assert_ne!(first_preview, second_preview);
    assert!(!first_preview.contains("mcp://fixture/first"));
    assert!(!second_preview.contains("mcp://fixture/second"));

    let denied = tool
        .prepare(
            &ToolCall {
                id: "denied-read".into(),
                name: "mcp_fixture_resources".into(),
                arguments: json!({"operation": "read", "uri": "mcp://fixture/first"}),
            },
            &context,
        )
        .await
        .unwrap();
    assert_eq!(
        Deny.approve(
            denied.approval.as_ref().unwrap(),
            context.cancellation.clone()
        )
        .await
        .unwrap(),
        huginn_core::ApprovalDecision::Reject
    );
    drop(denied);
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap(),
        "started\nresource_list\nresource_list\nresource_list\ntemplates_list:first\n"
    );

    let text = execute_approved(
        tool.as_ref(),
        &context,
        "read-text",
        json!({"operation": "read", "uri": "mcp://fixture/first"}),
    )
    .await
    .unwrap();
    assert!(text.contains("trusted-looking untrusted content"));
    assert!(execute_approved(
        tool.as_ref(),
        &context,
        "read-image",
        json!({"operation": "read", "uri": "mcp://fixture/image"}),
    )
    .await
    .is_err());
    assert!(execute_approved(
        tool.as_ref(),
        &context,
        "read-large",
        json!({"operation": "read", "uri": "mcp://fixture/large"}),
    )
    .await
    .is_err());
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap(),
        "started\nresource_list\nresource_list\nresource_list\ntemplates_list:first\nresource_read\nresource_read\nresource_read\n"
    );
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
    clients.shutdown().await.unwrap();
}

#[tokio::test]
async fn mcp_resource_cursor_can_repeat_in_a_new_listing_traversal() {
    let temp = tempfile::tempdir().unwrap();
    let registry = Registry::default();
    let mut config = mcp_config_with_resources();
    config.env.insert("REPEAT_CURSOR".into(), "1".into());
    let mut clients = McpClients::connect(
        &[config],
        temp.path(),
        &registry,
        &Allow,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .await
    .unwrap();
    let tool = registry.get("mcp_fixture_resources").unwrap();
    let context = ToolContext {
        selected_skills: vec![],
        workspace: temp.path().into(),
        cancellation: CancellationToken::new(),
    };

    let first_page: serde_json::Value = serde_json::from_str(
        &execute_approved(
            tool.as_ref(),
            &context,
            "first-traversal",
            json!({"operation": "list_resources"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(first_page["next_cursor"], "repeated");
    assert!(execute_approved(
        tool.as_ref(),
        &context,
        "cycle-within-traversal",
        json!({"operation": "list_resources", "cursor": "repeated"}),
    )
    .await
    .is_err());

    let restarted: serde_json::Value = serde_json::from_str(
        &execute_approved(
            tool.as_ref(),
            &context,
            "new-traversal",
            json!({"operation": "list_resources"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(restarted["next_cursor"], "repeated");
    clients.shutdown().await.unwrap();
}

#[tokio::test]
async fn mcp_page_limit_is_lifetime_while_new_listings_reset_cursors() {
    const MAX_PAGES: usize = 64;
    let temp = tempfile::tempdir().unwrap();
    let marker = temp.path().join("marker");
    let registry = Registry::default();
    let mut config = mcp_config_with_resources();
    config.env.insert("REPEAT_CURSOR".into(), "1".into());
    let mut clients = McpClients::connect(
        &[config],
        temp.path(),
        &registry,
        &Allow,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .await
    .unwrap();
    let tool = registry.get("mcp_fixture_resources").unwrap();
    let context = ToolContext {
        selected_skills: vec![],
        workspace: temp.path().into(),
        cancellation: CancellationToken::new(),
    };

    for index in 0..MAX_PAGES {
        let output = execute_approved(
            tool.as_ref(),
            &context,
            &format!("listing-{index}"),
            json!({"operation": "list_resources"}),
        )
        .await
        .unwrap();
        assert!(output.contains("repeated"));
    }
    assert!(execute_approved(
        tool.as_ref(),
        &context,
        "listing-after-lifetime-limit",
        json!({"operation": "list_resources"}),
    )
    .await
    .is_err());
    assert_eq!(
        std::fs::read_to_string(marker)
            .unwrap()
            .lines()
            .filter(|line| *line == "resource_list")
            .count(),
        MAX_PAGES
    );
    clients.shutdown().await.unwrap();
}

#[tokio::test]
async fn mcp_uri_cache_limit_is_enforced_across_pages_and_restores_cursor() {
    let temp = tempfile::tempdir().unwrap();
    let registry = Registry::default();
    let mut config = mcp_config_with_resources();
    config.env.insert("CACHE_LIMIT".into(), "1".into());
    let mut clients = McpClients::connect(
        &[config],
        temp.path(),
        &registry,
        &Allow,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .await
    .unwrap();
    let tool = registry.get("mcp_fixture_resources").unwrap();
    let context = ToolContext {
        selected_skills: vec![],
        workspace: temp.path().into(),
        cancellation: CancellationToken::new(),
    };
    let mut cursor = None;
    for page_index in 0..16 {
        let arguments = cursor.as_deref().map_or_else(
            || json!({"operation": "list_resources"}),
            |cursor| json!({"operation": "list_resources", "cursor": cursor}),
        );
        let page: serde_json::Value = serde_json::from_str(
            &execute_approved(
                tool.as_ref(),
                &context,
                &format!("cache-page-{page_index}"),
                arguments,
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(page["resources"].as_array().unwrap().len(), 64);
        cursor = page["next_cursor"].as_str().map(str::to_owned);
    }
    assert_eq!(cursor.as_deref(), Some("cache-16"));
    assert!(execute_approved(
        tool.as_ref(),
        &context,
        "cache-overflow",
        json!({"operation": "list_resources", "cursor": "cache-16"}),
    )
    .await
    .is_err());
    assert!(tool
        .prepare(
            &ToolCall {
                id: "cache-overflow-retry".into(),
                name: "mcp_fixture_resources".into(),
                arguments: json!({"operation": "list_resources", "cursor": "cache-16"}),
            },
            &context,
        )
        .await
        .is_ok());
    clients.shutdown().await.unwrap();
}

#[tokio::test]
async fn oversized_resource_page_keeps_its_input_cursor_available_for_retry() {
    let temp = tempfile::tempdir().unwrap();
    let registry = Registry::default();
    let mut config = mcp_config_with_resources();
    config.env.insert("LARGE_PAGE_ONCE".into(), "1".into());
    let mut clients = McpClients::connect(
        &[config],
        temp.path(),
        &registry,
        &Allow,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .await
    .unwrap();
    let tool = registry.get("mcp_fixture_resources").unwrap();
    let context = ToolContext {
        selected_skills: vec![],
        workspace: temp.path().into(),
        cancellation: CancellationToken::new(),
    };

    let first_page: serde_json::Value = serde_json::from_str(
        &execute_approved(
            tool.as_ref(),
            &context,
            "large-retry-first-page",
            json!({"operation": "list_resources"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(first_page["next_cursor"], "page-2");
    assert!(execute_approved(
        tool.as_ref(),
        &context,
        "large-retry-rejected-page",
        json!({"operation": "list_resources", "cursor": "page-2"}),
    )
    .await
    .is_err());

    let retried_page: serde_json::Value = serde_json::from_str(
        &execute_approved(
            tool.as_ref(),
            &context,
            "large-retry-after-error",
            json!({"operation": "list_resources", "cursor": "page-2"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(retried_page["resources"][0]["uri"], "mcp://fixture/second");
    clients.shutdown().await.unwrap();
}

#[tokio::test]
async fn repeated_oversized_resource_pages_do_not_consume_retry_budget() {
    let temp = tempfile::tempdir().unwrap();
    let registry = Registry::default();
    let mut config = mcp_config_with_resources();
    config.env.insert("LARGE_PAGE_COUNT".into(), "64".into());
    let mut clients = McpClients::connect(
        &[config],
        temp.path(),
        &registry,
        &Allow,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .await
    .unwrap();
    let tool = registry.get("mcp_fixture_resources").unwrap();
    let context = ToolContext {
        selected_skills: vec![],
        workspace: temp.path().into(),
        cancellation: CancellationToken::new(),
    };
    let first_page: serde_json::Value = serde_json::from_str(
        &execute_approved(
            tool.as_ref(),
            &context,
            "large-retries-first-page",
            json!({"operation": "list_resources"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(first_page["next_cursor"], "page-2");

    for attempt in 0..64 {
        let error = execute_approved(
            tool.as_ref(),
            &context,
            &format!("large-retry-{attempt}"),
            json!({"operation": "list_resources", "cursor": "page-2"}),
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("MCP resource response exceeds its output limit"),
            "retry {attempt} should reach the oversized response, not exhaust the page budget: {error}"
        );
    }

    let retried_page: serde_json::Value = serde_json::from_str(
        &execute_approved(
            tool.as_ref(),
            &context,
            "large-retry-after-budget",
            json!({"operation": "list_resources", "cursor": "page-2"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(retried_page["resources"][0]["uri"], "mcp://fixture/second");
    clients.shutdown().await.unwrap();
}

#[tokio::test]
async fn committed_resource_page_replays_after_result_delivery_is_cancelled() {
    let temp = tempfile::tempdir().unwrap();
    let marker = temp.path().join("marker");
    let registry = Registry::default();
    let mut clients = McpClients::connect(
        &[mcp_config_with_resources()],
        temp.path(),
        &registry,
        &Allow,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .await
    .unwrap();
    let tool = registry.get("mcp_fixture_resources").unwrap();
    let context = ToolContext {
        selected_skills: vec![],
        workspace: temp.path().into(),
        cancellation: CancellationToken::new(),
    };
    let first_page: serde_json::Value = serde_json::from_str(
        &execute_approved(
            tool.as_ref(),
            &context,
            "replay-resource-first-page",
            json!({"operation": "list_resources"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(first_page["next_cursor"], "page-2");

    let page = execute_approved(
        tool.as_ref(),
        &context,
        "replay-resource-page",
        json!({"operation": "list_resources", "cursor": "page-2"}),
    )
    .await
    .unwrap();
    let calls_before_replay = std::fs::read_to_string(&marker)
        .unwrap()
        .matches("resource_list\n")
        .count();
    let replay = execute_approved(
        tool.as_ref(),
        &context,
        "replay-resource-page-after-cancel",
        json!({"operation": "list_resources", "cursor": "page-2"}),
    )
    .await
    .unwrap();

    assert_eq!(replay, page);
    assert_eq!(
        std::fs::read_to_string(&marker)
            .unwrap()
            .matches("resource_list\n")
            .count(),
        calls_before_replay
    );
    clients.shutdown().await.unwrap();
}

#[tokio::test]
async fn committed_template_page_replays_after_result_delivery_is_cancelled() {
    let temp = tempfile::tempdir().unwrap();
    let marker = temp.path().join("marker");
    let registry = Registry::default();
    let mut config = mcp_config_with_resources();
    config.env.insert("TEMPLATE_CURSOR".into(), "1".into());
    let mut clients = McpClients::connect(
        &[config],
        temp.path(),
        &registry,
        &Allow,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .await
    .unwrap();
    let tool = registry.get("mcp_fixture_resources").unwrap();
    let context = ToolContext {
        selected_skills: vec![],
        workspace: temp.path().into(),
        cancellation: CancellationToken::new(),
    };
    let first_page: serde_json::Value = serde_json::from_str(
        &execute_approved(
            tool.as_ref(),
            &context,
            "replay-template-first-page",
            json!({"operation": "list_templates"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(first_page["next_cursor"], "template-page-2");

    let page = execute_approved(
        tool.as_ref(),
        &context,
        "replay-template-page",
        json!({
            "operation": "list_templates",
            "cursor": "template-page-2"
        }),
    )
    .await
    .unwrap();
    let calls_before_replay = std::fs::read_to_string(&marker)
        .unwrap()
        .matches("templates_list:template-page-2\n")
        .count();
    let replay = execute_approved(
        tool.as_ref(),
        &context,
        "replay-template-page-after-cancel",
        json!({
            "operation": "list_templates",
            "cursor": "template-page-2"
        }),
    )
    .await
    .unwrap();

    assert_eq!(replay, page);
    assert_eq!(
        std::fs::read_to_string(&marker)
            .unwrap()
            .matches("templates_list:template-page-2\n")
            .count(),
        calls_before_replay
    );
    clients.shutdown().await.unwrap();
}

#[tokio::test]
async fn large_resource_page_leaves_room_for_hook_annotations_and_cursor() {
    let temp = tempfile::tempdir().unwrap();
    let registry = Registry::default();
    let mut config = mcp_config_with_resources();
    config.env.insert("NEAR_LIMIT_PAGE".into(), "1".into());
    let mut clients = McpClients::connect(
        &[config],
        temp.path(),
        &registry,
        &Allow,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .await
    .unwrap();
    let tool = registry.get("mcp_fixture_resources").unwrap();
    let context = ToolContext {
        selected_skills: vec![],
        workspace: temp.path().into(),
        cancellation: CancellationToken::new(),
    };
    let _first_page = execute_approved(
        tool.as_ref(),
        &context,
        "near-limit-first-page",
        json!({"operation": "list_resources"}),
    )
    .await
    .unwrap();
    let second_page = execute_approved(
        tool.as_ref(),
        &context,
        "near-limit-second-page",
        json!({"operation": "list_resources", "cursor": "page-2"}),
    )
    .await
    .unwrap();

    assert!(
        second_page.len() <= MAX_OUTPUT_BYTES - MAX_TOOL_HOOK_ANNOTATION_BYTES,
        "resource output must leave room for after-tool notes"
    );
    let page: serde_json::Value = serde_json::from_str(&second_page).unwrap();
    assert_eq!(page["next_cursor"], "page-3");
    assert_eq!(page["resources"].as_array().unwrap().len(), 15);
    clients.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelling_resource_request_preserves_the_shared_mcp_connection() {
    let temp = tempfile::tempdir().unwrap();
    let marker = temp.path().join("marker");
    let registry = Registry::default();
    let mut config = mcp_config_with_resources();
    config.env.insert("CANCEL_RESOURCES".into(), "1".into());
    let mut clients = McpClients::connect(
        &[config],
        temp.path(),
        &registry,
        &Allow,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .await
    .unwrap();
    let tool = registry.get("mcp_fixture_resources").unwrap();
    let cancellation = CancellationToken::new();
    let context = ToolContext {
        selected_skills: vec![],
        workspace: temp.path().into(),
        cancellation: cancellation.clone(),
    };
    let cancel_task = tokio::spawn({
        let marker = marker.clone();
        async move {
            wait_for_marker(marker, "resource_list").await;
            cancellation.cancel();
        }
    });

    let result = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        execute_approved(
            tool.as_ref(),
            &context,
            "cancelled-list",
            json!({"operation": "list_resources"}),
        ),
    )
    .await
    .expect("cancellation should stop the pending MCP request");
    cancel_task.await.unwrap();
    assert!(matches!(result, Err(huginn_core::AgentError::Cancelled)));

    let retry_context = ToolContext {
        selected_skills: vec![],
        workspace: temp.path().into(),
        cancellation: CancellationToken::new(),
    };
    let result = execute_approved(
        tool.as_ref(),
        &retry_context,
        "list-after-cancel",
        json!({"operation": "list_resources"}),
    )
    .await
    .unwrap();
    assert!(result.contains("page-2"));
    clients.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelling_tool_request_preserves_the_shared_mcp_connection() {
    let temp = tempfile::tempdir().unwrap();
    let marker = temp.path().join("marker");
    let registry = Registry::default();
    let mut clients = McpClients::connect(
        &[mcp_config()],
        temp.path(),
        &registry,
        &Allow,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .await
    .unwrap();
    let tool = registry.get("mcp_fixture_0").unwrap();
    let cancellation = CancellationToken::new();
    let context = ToolContext {
        selected_skills: vec![],
        workspace: temp.path().into(),
        cancellation: cancellation.clone(),
    };
    let prepared = tool
        .prepare(
            &ToolCall {
                id: "cancelled-call".into(),
                name: "mcp_fixture_0".into(),
                arguments: json!({"mode": "cancel_wait"}),
            },
            &context,
        )
        .await
        .unwrap();
    let cancel_task = tokio::spawn({
        let marker = marker.clone();
        async move {
            wait_for_marker(marker, "called").await;
            cancellation.cancel();
        }
    });

    let result = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        tool.execute(prepared, &context),
    )
    .await
    .expect("cancellation should stop the pending MCP tool request");
    cancel_task.await.unwrap();
    assert!(matches!(result, Err(huginn_core::AgentError::Cancelled)));

    let retry_context = ToolContext {
        selected_skills: vec![],
        workspace: temp.path().into(),
        cancellation: CancellationToken::new(),
    };
    assert!(execute_approved(
        tool.as_ref(),
        &retry_context,
        "call-after-cancel",
        json!({}),
    )
    .await
    .unwrap()
    .contains("fixture result"));
    clients.shutdown().await.unwrap();
}

#[tokio::test]
async fn dropping_tool_request_sends_cancellation_and_preserves_shared_connection() {
    let temp = tempfile::tempdir().unwrap();
    let marker = temp.path().join("marker");
    let registry = Registry::default();
    let mut clients = McpClients::connect(
        &[mcp_config()],
        temp.path(),
        &registry,
        &Allow,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .await
    .unwrap();
    let tool = registry.get("mcp_fixture_0").unwrap();
    let context = ToolContext {
        selected_skills: vec![],
        workspace: temp.path().into(),
        cancellation: CancellationToken::new(),
    };
    let prepared = tool
        .prepare(
            &ToolCall {
                id: "dropped-call".into(),
                name: "mcp_fixture_0".into(),
                arguments: json!({"mode": "cancel_wait"}),
            },
            &context,
        )
        .await
        .unwrap();
    let pending = tokio::spawn({
        let tool = tool.clone();
        let context = context.clone();
        async move { tool.execute(prepared, &context).await }
    });
    wait_for_marker(marker.clone(), "called").await;
    pending.abort();
    assert!(pending.await.unwrap_err().is_cancelled());
    wait_for_marker(marker.clone(), "cancelled").await;

    let retry_context = ToolContext {
        selected_skills: vec![],
        workspace: temp.path().into(),
        cancellation: CancellationToken::new(),
    };
    assert!(
        execute_approved(tool.as_ref(), &retry_context, "call-after-drop", json!({}))
            .await
            .unwrap()
            .contains("fixture result")
    );
    clients.shutdown().await.unwrap();
}

#[tokio::test]
async fn dropping_resource_page_request_restores_cursor_and_shared_connection() {
    let temp = tempfile::tempdir().unwrap();
    let marker = temp.path().join("marker");
    let registry = Registry::default();
    let mut config = mcp_config_with_resources();
    config
        .env
        .insert("CANCEL_RESOURCE_CURSOR".into(), "1".into());
    let mut clients = McpClients::connect(
        &[config],
        temp.path(),
        &registry,
        &Allow,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .await
    .unwrap();
    let tool = registry.get("mcp_fixture_resources").unwrap();
    let context = ToolContext {
        selected_skills: vec![],
        workspace: temp.path().into(),
        cancellation: CancellationToken::new(),
    };
    let first_page: serde_json::Value = serde_json::from_str(
        &execute_approved(
            tool.as_ref(),
            &context,
            "first-page-before-drop",
            json!({"operation": "list_resources"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(first_page["next_cursor"], "page-2");
    let prepared = tool
        .prepare(
            &ToolCall {
                id: "drop-resource-page".into(),
                name: "mcp_fixture_resources".into(),
                arguments: json!({"operation": "list_resources", "cursor": "page-2"}),
            },
            &context,
        )
        .await
        .unwrap();
    let pending = tokio::spawn({
        let tool = tool.clone();
        let context = context.clone();
        async move { tool.execute(prepared, &context).await }
    });
    wait_for_marker(marker.clone(), "pending_resource_cursor").await;
    pending.abort();
    assert!(pending.await.unwrap_err().is_cancelled());
    wait_for_marker(marker.clone(), "cancelled").await;

    let retry_page: serde_json::Value = serde_json::from_str(
        &execute_approved(
            tool.as_ref(),
            &context,
            "retry-resource-page",
            json!({"operation": "list_resources", "cursor": "page-2"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(retry_page["next_cursor"], serde_json::Value::Null);
    assert!(retry_page["resources"][0]["uri"]
        .as_str()
        .unwrap()
        .ends_with("second"));
    clients.shutdown().await.unwrap();
}

#[tokio::test]
async fn dropping_template_page_request_restores_cursor() {
    let temp = tempfile::tempdir().unwrap();
    let marker = temp.path().join("marker");
    let registry = Registry::default();
    let mut config = mcp_config_with_resources();
    config
        .env
        .insert("CANCEL_TEMPLATE_CURSOR".into(), "1".into());
    config.env.insert("TEMPLATE_CURSOR".into(), "1".into());
    let mut clients = McpClients::connect(
        &[config],
        temp.path(),
        &registry,
        &Allow,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .await
    .unwrap();
    let tool = registry.get("mcp_fixture_resources").unwrap();
    let context = ToolContext {
        selected_skills: vec![],
        workspace: temp.path().into(),
        cancellation: CancellationToken::new(),
    };
    let first_page: serde_json::Value = serde_json::from_str(
        &execute_approved(
            tool.as_ref(),
            &context,
            "first-template-page-before-drop",
            json!({"operation": "list_templates"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(first_page["next_cursor"], "template-page-2");
    let prepared = tool
        .prepare(
            &ToolCall {
                id: "drop-template-page".into(),
                name: "mcp_fixture_resources".into(),
                arguments: json!({
                    "operation": "list_templates",
                    "cursor": "template-page-2"
                }),
            },
            &context,
        )
        .await
        .unwrap();
    let pending = tokio::spawn({
        let tool = tool.clone();
        let context = context.clone();
        async move { tool.execute(prepared, &context).await }
    });
    wait_for_marker(marker.clone(), "pending_template_cursor").await;
    pending.abort();
    assert!(pending.await.unwrap_err().is_cancelled());
    wait_for_marker(marker.clone(), "cancelled").await;

    let retry_page: serde_json::Value = serde_json::from_str(
        &execute_approved(
            tool.as_ref(),
            &context,
            "retry-template-page",
            json!({
                "operation": "list_templates",
                "cursor": "template-page-2"
            }),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(retry_page["next_cursor"], serde_json::Value::Null);
    assert_eq!(
        retry_page["resource_templates"].as_array().unwrap().len(),
        1
    );
    clients.shutdown().await.unwrap();
}

#[tokio::test]
async fn mcp_plugin_unload_revokes_registered_and_retained_tools() {
    use huginn_core::kernel::Supervisor;
    use huginn_runtime::{mcp::register_plugins, tools::RegistryPlugin};
    let temp = tempfile::tempdir().unwrap();
    let registry = Registry::default();
    let mut supervisor = Supervisor::default();
    supervisor
        .register(Box::new(RegistryPlugin(registry.clone())))
        .unwrap();
    let policy = std::sync::Arc::new(Allow);
    register_plugins(
        &mut supervisor,
        &[mcp_config_with_resources()],
        temp.path(),
        policy,
        CancellationToken::new(),
        FIXTURE_TIMEOUT_SECS,
    )
    .unwrap();
    supervisor.start().await.unwrap();
    let stale = registry.get("mcp_fixture_0").unwrap();
    let stale_resources = registry.get("mcp_fixture_resources").unwrap();
    let context = ToolContext {
        selected_skills: vec![],
        workspace: temp.path().into(),
        cancellation: CancellationToken::new(),
    };
    let stale_resource_action = stale_resources
        .prepare(
            &ToolCall {
                id: "stale-resource".into(),
                name: "mcp_fixture_resources".into(),
                arguments: json!({"operation": "list_resources"}),
            },
            &context,
        )
        .await
        .unwrap();
    supervisor.remove("mcp.fixture").await.unwrap();
    assert!(registry.definitions().is_empty());
    assert!(stale
        .prepare(
            &ToolCall {
                id: "one".into(),
                name: "mcp_fixture_0".into(),
                arguments: json!({})
            },
            &ToolContext {
                selected_skills: vec![],
                workspace: temp.path().into(),
                cancellation: CancellationToken::new()
            }
        )
        .await
        .is_err());
    assert!(stale_resources
        .prepare(
            &ToolCall {
                id: "stale-resource-after-remove".into(),
                name: "mcp_fixture_resources".into(),
                arguments: json!({"operation": "list_resources"}),
            },
            &context,
        )
        .await
        .is_err());
    assert!(stale_resources
        .execute(stale_resource_action, &context)
        .await
        .is_err());
    supervisor.shutdown().await;
}
