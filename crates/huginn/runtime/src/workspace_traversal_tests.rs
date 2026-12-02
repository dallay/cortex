use super::*;

#[test]
fn walker_observes_cancellation_during_directory_enumeration() {
    let workspace = tempfile::tempdir().unwrap();
    for index in 0..4 {
        std::fs::write(workspace.path().join(format!("file-{index}.txt")), "x").unwrap();
    }
    let root = workspace.path().canonicalize().unwrap();
    let cancellation = CancellationToken::new();
    let visits = std::cell::Cell::new(0);

    let result = workspace_files_guarded_with_probe(
        &root,
        &root,
        None,
        &cancellation,
        MAX_WORKSPACE_ENTRIES,
        || {
            visits.set(visits.get() + 1);
            cancellation.cancel();
        },
    );

    assert!(matches!(result, Err(AgentError::Cancelled)));
    assert_eq!(visits.get(), 1);
}

#[test]
fn walker_stops_at_the_workspace_entry_limit() {
    let workspace = tempfile::tempdir().unwrap();
    let entry_limit = 4;
    for index in 0..5 {
        std::fs::write(workspace.path().join(format!("file-{index:05}.txt")), "x").unwrap();
    }
    let root = workspace.path().canonicalize().unwrap();
    assert_eq!(MAX_WORKSPACE_ENTRIES, 20_000);

    let error = workspace_files_guarded_with_probe(
        &root,
        &root,
        None,
        &CancellationToken::new(),
        entry_limit,
        || {},
    )
    .unwrap_err();

    assert!(error.to_string().contains("search exceeds 4 entries"));
}
