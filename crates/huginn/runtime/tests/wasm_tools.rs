#![cfg(feature = "experimental-wasm")]

use huginn_core::{kernel::Supervisor, CancellationToken, ToolCall, ToolContext, ToolRegistry};
use huginn_runtime::{
    tools::{Registry, RegistryPlugin},
    wasm::{WasmOutlinePlugin, WasmToolPlugin},
};
use std::sync::Arc;

#[path = "support/wasm_component.rs"]
mod wasm_component;

fn tool_context() -> ToolContext {
    ToolContext {
        selected_skills: vec![],
        workspace: std::env::current_dir().unwrap(),
        cancellation: CancellationToken::new(),
    }
}

#[tokio::test]
async fn selected_component_registers_and_invokes_each_declared_tool() {
    let plugin = WasmToolPlugin::load(&wasm_component::tool_component())
        .await
        .unwrap();
    assert_eq!(
        plugin.tool_names(),
        ["echo", "uppercase", "spin", "large", "large_error"]
    );
    let activity = plugin.activity();
    let registry = Registry::default();
    let mut supervisor = Supervisor::default();
    supervisor
        .register(Box::new(RegistryPlugin(registry.clone())))
        .unwrap();
    supervisor.register(Box::new(plugin)).unwrap();
    supervisor.start().await.unwrap();

    for (name, value, expected) in [("echo", "hello", "hello"), ("uppercase", "hello", "HELLO")] {
        let tool = registry.get(name).unwrap();
        let call = ToolCall {
            id: format!("external-{name}"),
            name: name.into(),
            arguments: serde_json::json!({"value":value}),
        };
        let context = tool_context();
        let action = tool.prepare(&call, &context).await.unwrap();
        assert!(action.approval.is_none());
        assert_eq!(tool.execute(action, &context).await.unwrap(), expected);
    }

    let tool = registry.get("echo").unwrap();
    let context = tool_context();
    let invalid = ToolCall {
        id: "invalid".into(),
        name: "echo".into(),
        arguments: serde_json::json!({"value": 4}),
    };
    assert!(tool.prepare(&invalid, &context).await.is_err());

    for (name, expected) in [
        ("large", "external tool result exceeds 48 KiB"),
        ("large_error", "external tool error exceeds 48 KiB"),
    ] {
        let tool = registry.get(name).unwrap();
        let context = tool_context();
        let action = tool
            .prepare(
                &ToolCall {
                    id: format!("bounded-{name}"),
                    name: name.into(),
                    arguments: serde_json::json!({"value":"unused"}),
                },
                &context,
            )
            .await
            .unwrap();
        let error = tool.execute(action, &context).await.unwrap_err();
        assert!(matches!(error, huginn_core::AgentError::Tool(message) if message == expected));
    }
    assert_eq!(activity.snapshot_imports(), 0);
    assert_eq!(activity.active_invocations(), 0);

    let tool = registry.get("spin").unwrap();
    let context = tool_context();
    let cancellation = context.cancellation.clone();
    let action = tool
        .prepare(
            &ToolCall {
                id: "cancelled".into(),
                name: "spin".into(),
                arguments: serde_json::json!({"value":"unused"}),
            },
            &context,
        )
        .await
        .unwrap();
    let invocation = tokio::spawn(async move { tool.execute(action, &context).await });
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while activity.active_invocations() == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("WASM invocation should start before cancellation");
    cancellation.cancel();
    let result = tokio::time::timeout(std::time::Duration::from_secs(2), invocation)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Err(huginn_core::AgentError::Cancelled)));
    assert_eq!(activity.active_invocations(), 0);

    supervisor.shutdown().await;
    assert!(registry.get("echo").is_none());
    assert!(registry.get("uppercase").is_none());
}

#[tokio::test]
async fn outline_component_is_rejected_by_external_tool_contract() {
    assert!(WasmToolPlugin::load(&wasm_component::component())
        .await
        .is_err());
}

#[tokio::test]
async fn external_tool_components_coexist_with_the_outline_plugin() {
    let plugin = WasmToolPlugin::load(&wasm_component::tool_component())
        .await
        .unwrap();
    let registry = Registry::default();
    let mut supervisor = Supervisor::default();
    supervisor
        .register(Box::new(RegistryPlugin(registry.clone())))
        .unwrap();
    supervisor
        .register(Box::new(
            WasmOutlinePlugin::load(
                &wasm_component::component(),
                &std::env::current_dir().unwrap(),
                Arc::new(huginn_guards::Guardrails::default()),
            )
            .unwrap(),
        ))
        .unwrap();
    supervisor.register(Box::new(plugin)).unwrap();
    supervisor.start().await.unwrap();
    assert!(registry.get("rust_file_outline").is_some());
    supervisor.shutdown().await;
}
