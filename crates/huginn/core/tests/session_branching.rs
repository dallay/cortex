use huginn_core::{
    ContextCheckpointLineage, Event, Message, Role, Session, StepId, ToolCall, TurnId,
};
use serde_json::json;

fn complete_session() -> Session {
    let mut session = Session::new("/workspace".into());
    session.turn_seq = 3;
    session.messages = vec![
        Message::text(Role::User, "question"),
        Message::text(Role::Assistant, "answer"),
    ];
    session
}

fn session_with_checkpoint(covered_through: usize) -> Session {
    let mut session = Session::new("/workspace".into());
    session.turn_seq = 2;
    session.messages = vec![
        Message::text(Role::User, "first question"),
        Message::text(Role::Assistant, "first answer"),
        Message::text(Role::User, "second question"),
        Message::text(Role::Assistant, "second answer"),
    ];
    session.events = vec![
        Event::TurnStarted {
            session_id: session.id.clone(),
            turn: TurnId(1),
        },
        Event::TurnFinished { turn: TurnId(1) },
        Event::TurnStarted {
            session_id: session.id.clone(),
            turn: TurnId(2),
        },
        Event::TurnFinished { turn: TurnId(2) },
    ];
    let mut value = serde_json::to_value(session).unwrap();
    value["context_checkpoint"] = json!({
        "summary": "recorded summary",
        "covered_through": covered_through,
        "checkpoint_id": "checkpoint-2",
        "source_session_id": "source-session",
        "source_from": 0,
        "source_through": covered_through,
        "source_digest": "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    });
    serde_json::from_value(value).unwrap()
}

#[test]
fn forked_head_has_new_identity_and_preserves_history_and_lineage() {
    let source = complete_session();
    let branch = source.fork_completed_head().unwrap();
    let branch_value = serde_json::to_value(&branch).unwrap();

    assert_ne!(branch.id, source.id);
    assert_eq!(branch_value["parent_id"], source.id);
    assert_eq!(branch_value["forked_at_turn"], 1);
    assert_eq!(branch.workspace, source.workspace);
    assert_eq!(branch.turn_seq, source.turn_seq);
    assert_eq!(
        serde_json::to_value(&branch.messages).unwrap(),
        serde_json::to_value(&source.messages).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&branch.events).unwrap(),
        serde_json::to_value(&source.events).unwrap()
    );
    assert!(serde_json::to_value(&source).unwrap()["parent_id"].is_null());
}

#[test]
fn branches_persist_image_markers_without_mutating_the_source() {
    let image = huginn_core::ImageAttachment::from_bytes(
        vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A],
        Some("shot.png".into()),
    )
    .unwrap();
    let mut source = Session::new("/workspace".into());
    source.turn_seq = 2;
    source.messages = vec![
        Message::user_with_images("question with image", vec![image]),
        Message::text(Role::Assistant, "first answer"),
        Message::text(Role::User, "second question"),
        Message::text(Role::Assistant, "second answer"),
    ];
    source.events = vec![
        Event::TurnStarted {
            session_id: source.id.clone(),
            turn: TurnId(1),
        },
        Event::TurnFinished { turn: TurnId(1) },
        Event::TurnStarted {
            session_id: source.id.clone(),
            turn: TurnId(2),
        },
        Event::TurnFinished { turn: TurnId(2) },
    ];
    let source_before = serde_json::to_value(&source).unwrap();
    let source_image_bytes = source.in_memory_image_bytes();

    let head = source.fork_completed_head().unwrap();
    let first_turn = source.fork_completed_turn(1).unwrap();

    for branch in [&head, &first_turn] {
        assert!(branch.messages[0].images.is_empty());
        assert_eq!(
            branch.messages[0]
                .content
                .matches("[Image attachment omitted from persisted history]")
                .count(),
            1
        );
    }
    assert_eq!(head.messages.len(), 4);
    assert_eq!(first_turn.messages.len(), 2);
    assert_eq!(source.in_memory_image_bytes(), source_image_bytes);
    assert_eq!(serde_json::to_value(source).unwrap(), source_before);
}

#[test]
fn fork_rejects_interrupted_or_incomplete_history() {
    let mut interrupted = complete_session();
    interrupted.interrupted = true;
    assert!(interrupted.fork_completed_head().is_err());

    let mut incomplete = Session::new("/workspace".into());
    incomplete
        .messages
        .push(Message::text(Role::User, "unfinished question"));
    assert!(incomplete.fork_completed_head().is_err());
}

#[test]
fn fork_rejects_a_tool_call_without_its_result() {
    let mut session = complete_session();
    session.messages = vec![
        Message::text(Role::User, "read a file"),
        Message {
            role: Role::Assistant,
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "call-1".into(),
                name: "read_file".into(),
                arguments: json!({"path":"README.md"}),
            }],
            tool_call_id: None,
            images: vec![],
        },
        Message::text(Role::Assistant, "finished"),
    ];

    assert!(session.fork_completed_head().is_err());
}

fn session_with_recovered_interrupted_turn() -> Session {
    let mut session = Session::new("/workspace".into());
    session.turn_seq = 3;
    let first_call = ToolCall {
        id: "call-1".into(),
        name: "read_file".into(),
        arguments: json!({"path":"README.md"}),
    };
    let recovered_call = ToolCall {
        id: "call-2".into(),
        name: "read_file".into(),
        arguments: json!({"path":"src/main.rs"}),
    };
    session.messages = vec![
        Message::text(Role::User, "first request"),
        Message {
            role: Role::Assistant,
            content: String::new(),
            tool_calls: vec![first_call.clone()],
            tool_call_id: None,
            images: vec![],
        },
        Message::tool("call-1".into(), "README".into()),
        Message::text(Role::Assistant, "first answer"),
        Message::text(Role::User, "interrupted request"),
        Message {
            role: Role::Assistant,
            content: String::new(),
            tool_calls: vec![recovered_call.clone()],
            tool_call_id: None,
            images: vec![],
        },
        Message::tool("call-2".into(), "Interrupted operation recovered".into()),
        Message::text(Role::User, "second request"),
        Message::text(Role::User, "steer within second turn"),
        Message::text(Role::Assistant, "second answer"),
    ];
    session.events = vec![
        Event::TurnStarted {
            session_id: session.id.clone(),
            turn: TurnId(1),
        },
        Event::ToolStarted {
            step: StepId(1),
            call: first_call,
        },
        Event::ToolFinished {
            step: StepId(1),
            id: "call-1".into(),
            output: "README".into(),
            is_error: false,
        },
        Event::TurnFinished { turn: TurnId(1) },
        Event::TurnStarted {
            session_id: session.id.clone(),
            turn: TurnId(2),
        },
        Event::ToolStarted {
            step: StepId(1),
            call: recovered_call,
        },
        Event::TurnStarted {
            session_id: session.id.clone(),
            turn: TurnId(3),
        },
        Event::Steered {
            turn: TurnId(3),
            step: StepId(2),
            count: 1,
        },
        Event::TurnFinished { turn: TurnId(3) },
        Event::Compacted {
            through: 10,
            checkpoint_id: None,
            trigger: None,
        },
    ];
    session.summary = Some("summary of both completed turns".into());
    session.summary_through = 10;
    session
}

#[test]
fn fork_at_completed_turn_cuts_later_messages_events_and_summary() {
    let source = session_with_recovered_interrupted_turn();
    let source_before = serde_json::to_value(&source).unwrap();

    let branch = source.fork_completed_turn(1).unwrap();
    let branch_value = serde_json::to_value(&branch).unwrap();

    assert_eq!(branch_value["parent_id"], source.id);
    assert_eq!(branch_value["forked_at_turn"], 1);
    assert_eq!(branch.turn_seq, 1);
    assert_eq!(branch.messages.len(), 4);
    assert_eq!(branch.events.len(), 4);
    assert_eq!(branch.summary, None);
    assert_eq!(branch.summary_through, 0);
    assert_eq!(
        serde_json::to_value(&branch.messages).unwrap(),
        serde_json::to_value(&source.messages[..4]).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&branch.events).unwrap(),
        serde_json::to_value(&source.events[..4]).unwrap()
    );
    assert_eq!(serde_json::to_value(source).unwrap(), source_before);
}

#[test]
fn fork_cuts_keep_only_checkpoints_covered_by_the_selected_history() {
    let retained = session_with_checkpoint(2).fork_completed_turn(1).unwrap();
    let retained = serde_json::to_value(retained).unwrap();
    assert_eq!(retained["context_checkpoint"]["covered_through"], 2);
    assert_eq!(
        retained["context_checkpoint"]["checkpoint_id"],
        "checkpoint-2"
    );

    let cut = session_with_checkpoint(4).fork_completed_turn(1).unwrap();
    let cut = serde_json::to_value(cut).unwrap();
    assert!(cut.get("context_checkpoint").is_none());
}

#[test]
fn invalid_checkpoint_lineage_cannot_be_serialized() {
    let mut session = Session::new("/workspace".into());
    session.messages = vec![
        Message::text(Role::User, "covered"),
        Message::text(Role::User, "current"),
    ];
    session.summary = Some("summary".into());
    session.summary_through = 1;
    session.context_checkpoint_lineage = Some(ContextCheckpointLineage {
        checkpoint_id: Some("checkpoint-1".into()),
        parent_checkpoint_id: None,
        source_session_id: Some(session.id.clone()),
        source_from: Some(0),
        source_through: Some(2),
        source_digest: Some(format!("sha256:{}", "0".repeat(64))),
    });

    assert!(serde_json::to_value(session).is_err());
}

#[test]
fn session_without_checkpoint_can_persist_partial_interrupted_history() {
    let mut session = Session::new("/workspace".into());
    session.interrupted = true;
    session
        .messages
        .push(Message::text(Role::Assistant, "unfinished tool-call turn"));

    assert!(serde_json::to_value(session).is_ok());
}

#[test]
fn fork_at_completed_turn_rejects_invalid_ordinals_and_ambiguous_event_history() {
    let source = session_with_recovered_interrupted_turn();
    assert!(source.fork_completed_turn(0).is_err());
    assert!(source.fork_completed_turn(3).is_err());

    let mut ambiguous = source;
    ambiguous
        .events
        .retain(|event| !matches!(event, Event::TurnFinished { turn: TurnId(3) }));
    assert!(ambiguous.fork_completed_turn(1).is_err());
}
