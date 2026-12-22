//! MCP discovery/publication rollback is separate from transport timing tests.
use async_trait::async_trait;
use huginn_core::{
    ApprovalPolicy, ApprovalRequest, CancellationToken, Result, ToolCall, ToolContext, ToolRegistry,
};
use huginn_runtime::{
    mcp::{McpClients, ServerConfig},
    tools::Registry,
};
use serde_json::json;
use std::collections::BTreeMap;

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
        3,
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
    assert!(approval.action.starts_with("mcp.fixture.resources."));
    assert_eq!(
        Allow
            .approve(approval, context.cancellation.clone())
            .await?,
        huginn_core::ApprovalDecision::ApproveOnce
    );
    tool.execute(prepared, context).await
}

#[tokio::test]
async fn partial_mcp_discovery_and_later_server_failure_leave_registry_unchanged() {
    use huginn_core::kernel::Supervisor;
    use huginn_runtime::{mcp::register_plugins, tools::RegistryPlugin};
    let temp = tempfile::tempdir().unwrap();
    for bad_schema in [true, false] {
        let registry = Registry::native(1).unwrap();
        let before = serde_json::to_value(registry.definitions()).unwrap();
        let mut config = mcp_config();
        let mut configs = vec![];
        if bad_schema {
            config.env.insert("BAD_SCHEMA".into(), "1".into());
        } else {
            configs.push(config.clone());
            config.name = "zz_failure".into();
            config.command = "/nonexistent/mcp-server".into();
        }
        configs.push(config);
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
            3,
        )
        .unwrap();
        assert!(supervisor.start().await.is_err());
        assert_eq!(
            serde_json::to_value(registry.definitions()).unwrap(),
            before
        );
        supervisor.shutdown().await;
    }
}

#[tokio::test]
async fn invalid_mcp_schema_keyword_is_rejected_before_tool_publication() {
    for schema_case in ["unsupported", "null_min_length", "null_title"] {
        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join("marker");
        let registry = Registry::default();
        let result = McpClients::connect(
            &[mcp_config_with_schema(schema_case)],
            temp.path(),
            &registry,
            &Allow,
            CancellationToken::new(),
            3,
        )
        .await;

        if let Ok(mut clients) = result {
            clients.shutdown().await.unwrap();
            panic!("invalid schema was accepted: {schema_case}");
        }
        assert!(registry.definitions().is_empty());
        assert_eq!(std::fs::read_to_string(marker).unwrap(), "started\n");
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
        3,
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
async fn mcp_resource_pages_read_text_and_reject_binary_or_oversized_content() {
    let temp = tempfile::tempdir().unwrap();
    let marker = temp.path().join("marker");
    let registry = Registry::default();
    let mut config = mcp_config_with_resources();
    config.env.insert("RESOURCES".into(), "only".into());
    config.env.insert("REJECT_CURSOR_ONCE".into(), "1".into());
    let mut clients = McpClients::connect(
        &[config],
        temp.path(),
        &registry,
        &Allow,
        CancellationToken::new(),
        3,
    )
    .await
    .unwrap();
    assert!(registry.get("mcp_fixture_0").is_none());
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

    let error = execute_approved(
        tool.as_ref(),
        &context,
        "list-second-rejected",
        json!({"operation": "list_resources", "cursor": "page-2"}),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("server rejected"));

    let second_page: serde_json::Value = serde_json::from_str(
        &execute_approved(
            tool.as_ref(),
            &context,
            "list-second",
            json!({"operation": "list_resources", "cursor": "page-2"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(second_page["resources"].as_array().unwrap().len(), 3);
    assert!(tool
        .prepare(
            &ToolCall {
                id: "repeated-cursor".into(),
                name: "mcp_fixture_resources".into(),
                arguments: json!({"operation": "list_resources", "cursor": "page-2"}),
            },
            &context,
        )
        .await
        .is_err());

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
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "started\n");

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
        "started\nresource_read\nresource_read\nresource_read\n"
    );
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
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
        &[mcp_config()],
        temp.path(),
        policy,
        CancellationToken::new(),
        3,
    )
    .unwrap();
    supervisor.start().await.unwrap();
    let stale = registry.get("mcp_fixture_0").unwrap();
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
    supervisor.shutdown().await;
}
