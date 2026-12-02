// Compile the runtime adapter in this integration-test crate so the test can
// exercise private registration metadata without making that metadata public.
#[cfg(target_os = "macos")]
#[path = "../src/seatbelt.rs"]
mod seatbelt;

#[allow(dead_code, clippy::redundant_pub_crate)]
mod tools {
    include!("../src/tools.rs");

    #[cfg(unix)]
    mod approval_resource_tests {
        use super::*;
        use std::os::unix::fs::symlink;

        struct SwapSymlinkDuringPrepare {
            alias: PathBuf,
            replacement: PathBuf,
        }

        struct ReplaceWorkspaceDuringPrepare {
            replacement: PathBuf,
            moved_workspace: PathBuf,
        }

        #[async_trait]
        impl Tool for SwapSymlinkDuringPrepare {
            fn definition(&self) -> ToolDefinition {
                ToolDefinition {
                    name: "write_file".into(),
                    description: String::new(),
                    input_schema: json!({"type":"object"}),
                }
            }

            async fn prepare(&self, call: &ToolCall, ctx: &ToolContext) -> Result<PreparedAction> {
                let (workspace_root, directory) = open_workspace_directory(&ctx.workspace)?;
                let identity = workspace_identity(&directory);
                let relative =
                    resolve_workspace_path(&workspace_root, &directory, Path::new("link"), true)?;
                let prepared_path = workspace_root.join(&relative);
                std::fs::remove_file(&self.alias)?;
                symlink(&self.replacement, &self.alias)?;
                Ok(PreparedAction::new(
                    Some(ApprovalRequest {
                        id: call.id.clone(),
                        action: "native.write_file".into(),
                        preview: "prepared action".into(),
                        resource: None,
                        provenance: None,
                    }),
                    json!({
                        "path":"link",
                        "relative":relative,
                        "resolved":prepared_path,
                    }),
                )
                .with_resource(WorkspaceCapability {
                    root: workspace_root,
                    directory,
                    identity,
                }))
            }

            async fn execute(&self, _: PreparedAction, _: &ToolContext) -> Result<String> {
                Ok(String::new())
            }
        }

        #[async_trait]
        impl Tool for ReplaceWorkspaceDuringPrepare {
            fn definition(&self) -> ToolDefinition {
                ToolDefinition {
                    name: "write_file".into(),
                    description: String::new(),
                    input_schema: json!({"type":"object"}),
                }
            }

            async fn prepare(&self, call: &ToolCall, ctx: &ToolContext) -> Result<PreparedAction> {
                let (workspace_root, directory) = open_workspace_directory(&ctx.workspace)?;
                let identity = workspace_identity(&directory);
                std::fs::rename(&ctx.workspace, &self.moved_workspace)?;
                std::fs::rename(&self.replacement, &ctx.workspace)?;
                let relative = PathBuf::from("marker.txt");
                let resolved = workspace_root.join(&relative);
                Ok(PreparedAction::new(
                    Some(ApprovalRequest {
                        id: call.id.clone(),
                        action: "native.write_file".into(),
                        preview: "prepared action".into(),
                        resource: None,
                        provenance: None,
                    }),
                    json!({
                        "path":"marker.txt",
                        "relative":relative,
                        "resolved":resolved,
                    }),
                )
                .with_resource(WorkspaceCapability {
                    root: workspace_root,
                    directory,
                    identity,
                }))
            }

            async fn execute(&self, _: PreparedAction, _: &ToolContext) -> Result<String> {
                Ok(String::new())
            }
        }

        #[tokio::test]
        async fn approval_resource_uses_the_prepared_canonical_path_after_symlink_swap() {
            let workspace = tempfile::tempdir().unwrap();
            let prepared_target = workspace.path().join("prepared.txt");
            let replacement_target = workspace.path().join("replacement.txt");
            std::fs::write(&prepared_target, "prepared").unwrap();
            std::fs::write(&replacement_target, "replacement").unwrap();
            let alias = workspace.path().join("link");
            symlink(&prepared_target, &alias).unwrap();
            let tool = RegisteredTool {
                inner: Arc::new(SwapSymlinkDuringPrepare {
                    alias,
                    replacement: replacement_target,
                }),
                visible: std::sync::atomic::AtomicBool::new(true),
                revoked: huginn_core::CancellationToken::new(),
                generation: 1,
                native_file_builtin: true,
                name: "write_file".into(),
            };
            let action = tool
                .prepare(
                    &ToolCall {
                        id: "swap".into(),
                        name: "write_file".into(),
                        arguments: json!({"path":"link", "content":"new"}),
                    },
                    &ToolContext {
                        workspace: workspace.path().to_path_buf(),
                        cancellation: huginn_core::CancellationToken::new(),
                        selected_skills: vec![],
                    },
                )
                .await
                .unwrap();
            let prepared_path = PathBuf::from(action.payload["resolved"].as_str().unwrap());
            let stamped_path = &action
                .approval
                .as_ref()
                .unwrap()
                .resource
                .as_ref()
                .unwrap()
                .canonical_path;
            let stamped_identity = action
                .approval
                .as_ref()
                .unwrap()
                .resource
                .as_ref()
                .unwrap()
                .workspace_identity;
            let capability = action
                .resource
                .as_deref()
                .and_then(|resource| resource.downcast_ref::<WorkspaceCapability>())
                .unwrap();

            assert_eq!(stamped_path, &prepared_path);
            assert_eq!(stamped_path, &capability.root.join("prepared.txt"));
            assert_eq!(stamped_identity, capability.identity);
            assert_ne!(
                stamped_path,
                &workspace
                    .path()
                    .canonicalize()
                    .unwrap()
                    .join("replacement.txt")
            );
        }

        #[tokio::test]
        async fn registered_prepare_rejects_workspace_replaced_before_approval() {
            let parent = tempfile::tempdir().unwrap();
            let workspace = parent.path().join("workspace");
            let replacement = parent.path().join("replacement");
            let moved_workspace = parent.path().join("workspace-original");
            std::fs::create_dir(&workspace).unwrap();
            std::fs::create_dir(&replacement).unwrap();
            std::fs::write(workspace.join("marker.txt"), "prepared sentinel").unwrap();
            std::fs::write(replacement.join("marker.txt"), "replacement sentinel").unwrap();
            let tool = RegisteredTool {
                inner: Arc::new(ReplaceWorkspaceDuringPrepare {
                    replacement,
                    moved_workspace: moved_workspace.clone(),
                }),
                visible: std::sync::atomic::AtomicBool::new(true),
                revoked: huginn_core::CancellationToken::new(),
                generation: 1,
                native_file_builtin: true,
                name: "write_file".into(),
            };
            let context = ToolContext {
                workspace: workspace.clone(),
                cancellation: huginn_core::CancellationToken::new(),
                selected_skills: vec![],
            };

            let result = tool
                .prepare(
                    &ToolCall {
                        id: "replace-during-prepare".into(),
                        name: "write_file".into(),
                        arguments: json!({"path":"marker.txt", "content":"not written"}),
                    },
                    &context,
                )
                .await;

            assert!(result.is_err(), "preparation must reject a replaced root");
            assert_eq!(
                std::fs::read_to_string(workspace.join("marker.txt")).unwrap(),
                "replacement sentinel"
            );
            assert_eq!(
                std::fs::read_to_string(moved_workspace.join("marker.txt")).unwrap(),
                "prepared sentinel"
            );
        }

        #[tokio::test]
        async fn write_action_remains_bound_to_prepared_workspace_after_root_replacement() {
            let parent = tempfile::tempdir().unwrap();
            let workspace_a = parent.path().join("workspace-a");
            let workspace_b = parent.path().join("workspace-b");
            let moved_workspace_a = parent.path().join("workspace-a-original");
            std::fs::create_dir(&workspace_a).unwrap();
            std::fs::create_dir(&workspace_b).unwrap();
            std::fs::write(workspace_a.join("marker.txt"), "prepared workspace content").unwrap();
            std::fs::write(
                workspace_b.join("marker.txt"),
                "replacement workspace sentinel",
            )
            .unwrap();

            let context = ToolContext {
                workspace: workspace_a.clone(),
                cancellation: huginn_core::CancellationToken::new(),
                selected_skills: vec![],
            };
            let tool = NativeTool {
                kind: Kind::Write,
                timeout_secs: 1,
                guards: None,
            };
            let action = tool
                .prepare(
                    &ToolCall {
                        id: "replace-root".into(),
                        name: "write_file".into(),
                        arguments: json!({
                            "path": "marker.txt",
                            "content": "written to prepared workspace",
                        }),
                    },
                    &context,
                )
                .await
                .unwrap();
            let read_tool = NativeTool {
                kind: Kind::Read,
                timeout_secs: 1,
                guards: None,
            };
            let read_action = read_tool
                .prepare(
                    &ToolCall {
                        id: "read-replaced-root".into(),
                        name: "read_file".into(),
                        arguments: json!({"path":"marker.txt"}),
                    },
                    &context,
                )
                .await
                .unwrap();

            std::fs::rename(&workspace_a, &moved_workspace_a).unwrap();
            std::fs::rename(&workspace_b, &workspace_a).unwrap();

            tool.execute(action, &context).await.unwrap();
            assert_eq!(
                read_tool.execute(read_action, &context).await.unwrap(),
                "1: written to prepared workspace"
            );

            assert_eq!(
                std::fs::read_to_string(moved_workspace_a.join("marker.txt")).unwrap(),
                "written to prepared workspace"
            );
            assert_eq!(
                std::fs::read_to_string(workspace_a.join("marker.txt")).unwrap(),
                "replacement workspace sentinel"
            );
        }

        #[tokio::test]
        async fn registered_file_actions_fail_closed_when_workspace_root_is_replaced() {
            let parent = tempfile::tempdir().unwrap();
            let workspace = parent.path().join("workspace");
            let replacement = parent.path().join("replacement");
            let moved_workspace = parent.path().join("workspace-original");
            std::fs::create_dir(&workspace).unwrap();
            std::fs::create_dir(&replacement).unwrap();
            std::fs::write(workspace.join("marker.txt"), "prepared workspace content").unwrap();
            std::fs::write(
                replacement.join("marker.txt"),
                "replacement workspace sentinel",
            )
            .unwrap();

            let context = ToolContext {
                workspace: workspace.clone(),
                cancellation: huginn_core::CancellationToken::new(),
                selected_skills: vec![],
            };
            let registered_tool = |name: &str, kind| RegisteredTool {
                inner: Arc::new(NativeTool {
                    kind,
                    timeout_secs: 1,
                    guards: None,
                }),
                visible: std::sync::atomic::AtomicBool::new(true),
                revoked: huginn_core::CancellationToken::new(),
                generation: 1,
                native_file_builtin: true,
                name: name.into(),
            };
            let write_tool = registered_tool("write_file", Kind::Write);
            let read_tool = registered_tool("read_file", Kind::Read);
            let write_action = write_tool
                .prepare(
                    &ToolCall {
                        id: "write-before-replacement".into(),
                        name: "write_file".into(),
                        arguments: json!({
                            "path": "marker.txt",
                            "content": "must not be written",
                        }),
                    },
                    &context,
                )
                .await
                .unwrap();
            let read_action = read_tool
                .prepare(
                    &ToolCall {
                        id: "read-before-replacement".into(),
                        name: "read_file".into(),
                        arguments: json!({"path":"marker.txt"}),
                    },
                    &context,
                )
                .await
                .unwrap();

            std::fs::rename(&workspace, &moved_workspace).unwrap();
            std::fs::rename(&replacement, &workspace).unwrap();

            let write_result = write_tool.execute(write_action, &context).await;
            let read_result = read_tool.execute(read_action, &context).await;

            assert!(
                write_result.is_err(),
                "write must fail after root replacement"
            );
            assert!(
                read_result.is_err(),
                "read must fail after root replacement"
            );
            assert_eq!(
                std::fs::read_to_string(workspace.join("marker.txt")).unwrap(),
                "replacement workspace sentinel"
            );
            assert_eq!(
                std::fs::read_to_string(moved_workspace.join("marker.txt")).unwrap(),
                "prepared workspace content"
            );
        }

        #[tokio::test]
        async fn read_does_not_follow_an_ancestor_swapped_after_path_validation() {
            let workspace = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            let parent = workspace.path().join("parent");
            let moved_parent = workspace.path().join("parent-original");
            std::fs::create_dir(&parent).unwrap();
            std::fs::write(parent.join("marker.txt"), "inside workspace").unwrap();
            std::fs::write(outside.path().join("marker.txt"), "outside-only-sentinel").unwrap();

            let root = workspace.path().canonicalize().unwrap();
            let context = ToolContext {
                workspace: root.clone(),
                cancellation: huginn_core::CancellationToken::new(),
                selected_skills: vec![],
            };
            let tool = NativeTool {
                kind: Kind::Read,
                timeout_secs: 1,
                guards: None,
            };
            let action = tool
                .prepare(
                    &ToolCall {
                        id: "race".into(),
                        name: "read_file".into(),
                        arguments: json!({"path":"parent/marker.txt"}),
                    },
                    &context,
                )
                .await
                .unwrap();
            let resolved = PathBuf::from(action.payload["resolved"].as_str().unwrap());
            assert_eq!(
                resolved,
                resolve_path(&root, "parent/marker.txt", false).unwrap()
            );
            let (workspace_root, workspace_directory) = open_workspace_directory(&root).unwrap();
            let relative = relative_workspace_path(&workspace_root, &resolved).unwrap();

            std::fs::rename(&parent, &moved_parent).unwrap();
            symlink(outside.path(), &parent).unwrap();

            let result = execute_read(&action.payload, &workspace_directory, &relative).await;
            assert!(result.is_err(), "read followed the replaced ancestor");
            assert_eq!(
                std::fs::read_to_string(outside.path().join("marker.txt")).unwrap(),
                "outside-only-sentinel"
            );
        }

        #[tokio::test]
        async fn write_does_not_follow_an_ancestor_swapped_after_path_validation() {
            let workspace = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            let parent = workspace.path().join("parent");
            let moved_parent = workspace.path().join("parent-original");
            std::fs::create_dir(&parent).unwrap();
            std::fs::write(parent.join("marker.txt"), "same content").unwrap();
            std::fs::write(outside.path().join("marker.txt"), "same content").unwrap();

            let root = workspace.path().canonicalize().unwrap();
            let context = ToolContext {
                workspace: root,
                cancellation: huginn_core::CancellationToken::new(),
                selected_skills: vec![],
            };
            let tool = NativeTool {
                kind: Kind::Write,
                timeout_secs: 1,
                guards: None,
            };
            let action = tool
                .prepare(
                    &ToolCall {
                        id: "write-race".into(),
                        name: "write_file".into(),
                        arguments: json!({"path":"parent/marker.txt", "content":"replacement"}),
                    },
                    &context,
                )
                .await
                .unwrap();
            let resolved = PathBuf::from(action.payload["resolved"].as_str().unwrap());
            let (workspace_root, workspace_directory) =
                open_workspace_directory(&context.workspace).unwrap();
            let relative = relative_workspace_path(&workspace_root, &resolved).unwrap();

            std::fs::rename(&parent, &moved_parent).unwrap();
            symlink(outside.path(), &parent).unwrap();

            let result = execute_mutation(
                &action.payload,
                &workspace_directory,
                &relative,
                &resolved,
                &context.cancellation,
            )
            .await;
            assert!(result.is_err(), "write followed the replaced ancestor");
            assert_eq!(
                std::fs::read_to_string(outside.path().join("marker.txt")).unwrap(),
                "same content"
            );
        }

        #[tokio::test]
        async fn cancelled_write_does_not_replace_the_prepared_file() {
            let workspace = tempfile::tempdir().unwrap();
            let parent = workspace.path().join("parent");
            std::fs::create_dir(&parent).unwrap();
            let target = parent.join("marker.txt");
            std::fs::write(&target, "approved content").unwrap();

            let context = ToolContext {
                workspace: workspace.path().canonicalize().unwrap(),
                cancellation: huginn_core::CancellationToken::new(),
                selected_skills: vec![],
            };
            let tool = NativeTool {
                kind: Kind::Write,
                timeout_secs: 1,
                guards: None,
            };
            let action = tool
                .prepare(
                    &ToolCall {
                        id: "write-cancelled".into(),
                        name: "write_file".into(),
                        arguments: json!({"path":"parent/marker.txt", "content":"replacement"}),
                    },
                    &context,
                )
                .await
                .unwrap();
            let resolved = PathBuf::from(action.payload["resolved"].as_str().unwrap());
            let (workspace_root, workspace_directory) =
                open_workspace_directory(&context.workspace).unwrap();
            let relative = relative_workspace_path(&workspace_root, &resolved).unwrap();
            context.cancellation.cancel();

            let result = execute_mutation(
                &action.payload,
                &workspace_directory,
                &relative,
                &resolved,
                &context.cancellation,
            )
            .await;

            assert!(result.is_err(), "cancelled write was still committed");
            assert_eq!(std::fs::read_to_string(target).unwrap(), "approved content");
        }

        #[tokio::test]
        async fn edit_does_not_follow_an_ancestor_swapped_after_path_validation() {
            let workspace = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            let parent = workspace.path().join("parent");
            let moved_parent = workspace.path().join("parent-original");
            std::fs::create_dir(&parent).unwrap();
            std::fs::write(parent.join("marker.txt"), "same content").unwrap();
            std::fs::write(outside.path().join("marker.txt"), "same content").unwrap();

            let root = workspace.path().canonicalize().unwrap();
            let context = ToolContext {
                workspace: root,
                cancellation: huginn_core::CancellationToken::new(),
                selected_skills: vec![],
            };
            let tool = NativeTool {
                kind: Kind::Edit,
                timeout_secs: 1,
                guards: None,
            };
            let action = tool
                .prepare(
                    &ToolCall {
                        id: "edit-race".into(),
                        name: "edit_file".into(),
                        arguments: json!({"path":"parent/marker.txt", "old_text":"same", "new_text":"changed"}),
                    },
                    &context,
                )
                .await
                .unwrap();
            let resolved = PathBuf::from(action.payload["resolved"].as_str().unwrap());
            let (workspace_root, workspace_directory) =
                open_workspace_directory(&context.workspace).unwrap();
            let relative = relative_workspace_path(&workspace_root, &resolved).unwrap();

            std::fs::rename(&parent, &moved_parent).unwrap();
            symlink(outside.path(), &parent).unwrap();

            let result = execute_mutation(
                &action.payload,
                &workspace_directory,
                &relative,
                &resolved,
                &context.cancellation,
            )
            .await;
            assert!(result.is_err(), "edit followed the replaced ancestor");
            assert_eq!(
                std::fs::read_to_string(outside.path().join("marker.txt")).unwrap(),
                "same content"
            );
        }

        #[test]
        fn listing_does_not_follow_an_ancestor_swapped_during_traversal() {
            let workspace = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            let tree = workspace.path().join("tree");
            let moved_tree = workspace.path().join("tree-original");
            std::fs::create_dir_all(tree.join("child")).unwrap();
            std::fs::write(tree.join("child/inside.txt"), "inside workspace").unwrap();
            std::fs::create_dir_all(outside.path().join("child")).unwrap();
            std::fs::write(
                outside.path().join("child/outside-only-sentinel.txt"),
                "outside-only-sentinel",
            )
            .unwrap();
            let root = workspace.path().canonicalize().unwrap();
            let target = root.join("tree");
            let swapped = std::cell::Cell::new(false);

            let files = workspace_files_guarded_with_probe(
                &root,
                &target,
                None,
                &huginn_core::CancellationToken::new(),
                MAX_WORKSPACE_ENTRIES,
                || {
                    if !swapped.replace(true) {
                        std::fs::rename(&tree, &moved_tree).unwrap();
                        symlink(outside.path(), &tree).unwrap();
                    }
                },
            )
            .unwrap();

            assert!(
                !files.iter().any(|file| file
                    .file_name()
                    .is_some_and(|name| name == "outside-only-sentinel.txt")),
                "listing followed the replaced ancestor: {files:?}"
            );
        }

        #[tokio::test]
        async fn search_does_not_read_files_from_an_ancestor_swapped_during_traversal() {
            let workspace = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            let tree = workspace.path().join("tree");
            let moved_tree = workspace.path().join("tree-original");
            std::fs::create_dir_all(tree.join("child")).unwrap();
            std::fs::write(tree.join("child/inside.txt"), "inside workspace").unwrap();
            std::fs::create_dir_all(outside.path().join("child")).unwrap();
            std::fs::write(
                outside.path().join("child/outside.txt"),
                "outside-only-sentinel",
            )
            .unwrap();
            let root = workspace.path().canonicalize().unwrap();
            let target = root.join("tree");
            let swapped = std::cell::Cell::new(false);
            let context = ToolContext {
                workspace: root.clone(),
                cancellation: huginn_core::CancellationToken::new(),
                selected_skills: vec![],
            };

            let files = workspace_files_guarded_with_probe(
                &root,
                &target,
                None,
                &context.cancellation,
                MAX_WORKSPACE_ENTRIES,
                || {
                    if !swapped.replace(true) {
                        std::fs::rename(&tree, &moved_tree).unwrap();
                        symlink(outside.path(), &tree).unwrap();
                    }
                },
            )
            .unwrap();
            let (workspace_root, directory) = open_workspace_directory(&context.workspace).unwrap();
            let identity = workspace_identity(&directory);
            let workspace = WorkspaceCapability {
                root: workspace_root,
                directory,
                identity,
            };
            let result = execute_search_files_with_workspace(
                &json!({"query":"outside-only-sentinel"}),
                files,
                &workspace,
                &context.cancellation,
                None,
            )
            .await
            .unwrap();

            assert!(
                !result.contains("outside-only-sentinel"),
                "search read an outside file after the ancestor swap: {result}"
            );
        }
    }
}
