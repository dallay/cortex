#![cfg(feature = "experimental-wasm")]

use huginn_application::composition::HooksPlugin;
use huginn_core::{hooks::ToolHooks, kernel::Supervisor, CancellationToken, ToolCall, ToolContext};
use huginn_runtime::wasm::{WasmActivity, WasmToolHookPlugin};
use std::{path::Path, sync::Arc, time::Duration};

#[path = "support/wasm_component.rs"]
mod wasm_component;

fn context(cancellation: CancellationToken) -> ToolContext {
    ToolContext {
        selected_skills: vec![],
        workspace: std::env::current_dir().unwrap(),
        cancellation,
    }
}

fn call(name: &str, arguments: serde_json::Value) -> ToolCall {
    ToolCall {
        id: format!("hook-{name}"),
        name: name.into(),
        arguments,
    }
}

async fn start_hook(component: &Path) -> (Supervisor, Arc<ToolHooks>, WasmActivity) {
    let plugin = WasmToolHookPlugin::load(component).unwrap();
    let activity = plugin.activity();
    let hooks = Arc::new(ToolHooks::default());
    let mut supervisor = Supervisor::default();
    supervisor
        .register(Box::new(HooksPlugin(hooks.clone())))
        .unwrap();
    supervisor.register(Box::new(plugin)).unwrap();
    supervisor.start().await.unwrap();
    (supervisor, hooks, activity)
}

#[tokio::test]
async fn selected_component_blocks_or_continues_and_is_revoked_on_shutdown() {
    let (mut supervisor, hooks, activity) = start_hook(&wasm_component::hook_component()).await;
    assert_eq!(hooks.ids().len(), 1);

    let cancellation = CancellationToken::new();
    let context = context(cancellation);
    let blocked = hooks
        .before(
            &call("shell", serde_json::json!({"command":"true"})),
            &context,
        )
        .await
        .unwrap();
    assert_eq!(blocked.reason, "blocked by external WASM hook");
    assert!(hooks
        .before(
            &call("read_file", serde_json::json!({"path":"README.md"})),
            &context
        )
        .await
        .is_none());
    assert_eq!(activity.snapshot_imports(), 0);
    assert_eq!(activity.active_invocations(), 0);

    supervisor.shutdown().await;
    assert!(hooks.ids().is_empty());
    assert!(hooks
        .before(&call("shell", serde_json::json!({})), &context)
        .await
        .is_none());
}

#[tokio::test]
async fn invalid_imports_and_exports_are_rejected() {
    let import_error = WasmToolHookPlugin::load(&wasm_component::component())
        .err()
        .unwrap()
        .to_string();
    assert!(
        import_error.contains("cannot import host interfaces"),
        "{import_error}"
    );

    let export_error = WasmToolHookPlugin::load(&wasm_component::tool_component())
        .err()
        .unwrap()
        .to_string();
    assert!(
        export_error.contains("incompatible hook export contract"),
        "{export_error}"
    );
}

#[tokio::test]
async fn runtime_failures_limits_cancellation_and_concurrency_fail_closed() {
    let (mut supervisor, hooks, activity) =
        start_hook(&wasm_component::hook_failure_component()).await;
    let hook_context = context(CancellationToken::new());

    for name in ["trap", "large-output"] {
        let blocked = hooks
            .before(&call(name, serde_json::json!({})), &hook_context)
            .await
            .unwrap();
        assert!(blocked.reason.contains("hook failed"), "{blocked:?}");
    }

    let oversized = call("shell", serde_json::json!({"value":"x".repeat(20_000)}));
    let blocked = hooks.before(&oversized, &hook_context).await.unwrap();
    assert!(blocked.reason.contains("input exceeds"), "{blocked:?}");

    assert_eq!(activity.active_invocations(), 0);
    let cancelled = CancellationToken::new();
    let task_cancellation = cancelled.clone();
    let task_hooks = hooks.clone();
    let task_call = call("spin", serde_json::json!({}));
    let task_context = context(task_cancellation);
    let invocation =
        tokio::spawn(async move { task_hooks.before(&task_call, &task_context).await });
    tokio::time::timeout(Duration::from_millis(250), async {
        while activity.active_invocations() == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("WASM hook invocation did not start");

    let concurrent = hooks
        .before(&call("spin", serde_json::json!({})), &hook_context)
        .await
        .unwrap();
    assert!(
        concurrent.reason.contains("already active"),
        "{concurrent:?}"
    );

    cancelled.cancel();
    let interrupted = invocation.await.unwrap().unwrap();
    assert!(
        interrupted.reason.contains("hook failed"),
        "{interrupted:?}"
    );
    assert_eq!(activity.active_invocations(), 0);

    supervisor.shutdown().await;
}

#[tokio::test]
async fn runaway_component_is_stopped_within_the_hook_deadline() {
    let (mut supervisor, hooks, activity) =
        start_hook(&wasm_component::hook_failure_component()).await;
    let context = context(CancellationToken::new());
    let started = tokio::time::Instant::now();
    let blocked = hooks
        .before(&call("spin", serde_json::json!({})), &context)
        .await
        .unwrap();

    assert!(blocked.reason.contains("hook failed"), "{blocked:?}");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(activity.active_invocations(), 0);
    supervisor.shutdown().await;
}
