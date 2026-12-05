//! Reference context engineering strategies built strictly against `huginn_plugin_api::v1`
//! (ADR-0026 D6). Zero imports of `StandardLoop`, provider adapters, or presentation.
use async_trait::async_trait;
use huginn_plugin_api::{
    kernel::{Manifest, Plugin, PluginContext},
    v1::{
        agent::{CancellationToken, Message, ModelProvider, Role},
        context::{
            compaction_strategy_id, context_sources_id, context_transforms_id, CompactionInput,
            CompactionOutput, CompactionStrategy, CompactionStrategyService, ContextFragment,
            ContextSource, ContextSourceRequest, ContextSourcesService, ContextTransform,
            ContextTransformRequest, ContextTransformsService,
        },
    },
    Result,
};
use std::sync::Arc;

/// Reference `ContextSource` emitting a deterministic attributed workspace note.
pub struct WorkspaceNoteSource {
    pub label: String,
    pub note: String,
}

#[async_trait]
impl ContextSource for WorkspaceNoteSource {
    fn id(&self) -> &str {
        "reference.workspace-note"
    }

    fn version(&self) -> u32 {
        1
    }

    async fn provide(
        &self,
        request: &ContextSourceRequest<'_>,
        cancel: CancellationToken,
    ) -> Result<Option<ContextFragment>> {
        if cancel.is_cancelled() {
            return Err(huginn_plugin_api::AgentError::Cancelled);
        }
        Ok(Some(ContextFragment {
            label: self.label.clone(),
            content: format!("{} (messages={})", self.note, request.turn_message_count),
        }))
    }
}

/// Reference `ContextTransform` that deterministically trims oversized `Role::Tool` payloads
/// strictly before `active_turn_offset`, keeping head/tail excerpts and tool-call pairing intact.
pub struct HeadTailToolTrimTransform {
    pub max_bytes: usize,
}

#[async_trait]
impl ContextTransform for HeadTailToolTrimTransform {
    fn id(&self) -> &str {
        "reference.head-tail-tool-trim"
    }

    fn version(&self) -> u32 {
        1
    }

    async fn transform(
        &self,
        request: &ContextTransformRequest<'_>,
        cancel: CancellationToken,
    ) -> Result<Vec<Message>> {
        if cancel.is_cancelled() {
            return Err(huginn_plugin_api::AgentError::Cancelled);
        }
        let mut out = request.messages.to_vec();
        for message in out.iter_mut().take(request.active_turn_offset) {
            if message.role == Role::Tool && message.content.len() > self.max_bytes {
                let half = self.max_bytes / 2;
                let mut head_end = half.min(message.content.len());
                while head_end > 0 && !message.content.is_char_boundary(head_end) {
                    head_end -= 1;
                }
                let mut tail_start = message.content.len().saturating_sub(half);
                while tail_start < message.content.len()
                    && !message.content.is_char_boundary(tail_start)
                {
                    tail_start += 1;
                }
                if head_end < tail_start {
                    message.content = format!(
                        "{}\n[...trimmed {} bytes by reference.head-tail-tool-trim...]\n{}",
                        &message.content[..head_end],
                        tail_start - head_end,
                        &message.content[tail_start..],
                    );
                }
            }
        }
        Ok(out)
    }
}

/// Reference `CompactionStrategy` performing deterministic extractive compaction without
/// requiring a model round-trip.
pub struct ExtractiveCompactionStrategy;

#[async_trait]
impl CompactionStrategy for ExtractiveCompactionStrategy {
    fn id(&self) -> &str {
        "reference.extractive-compaction"
    }

    fn version(&self) -> u32 {
        1
    }

    async fn compact(
        &self,
        _model: &dyn ModelProvider,
        input: &CompactionInput<'_>,
        cancel: CancellationToken,
    ) -> Result<CompactionOutput> {
        if cancel.is_cancelled() {
            return Err(huginn_plugin_api::AgentError::Cancelled);
        }
        let mut lines = Vec::new();
        if let Some(prev) = input.previous_summary {
            lines.push(format!("Prior summary bytes: {}", prev.len()));
        }
        for message in input.history_messages {
            let role = match message.role {
                Role::User => "user",
                Role::Assistant => "assistant",
                Role::Tool => "tool",
                Role::System => "system",
            };
            let snippet: String = message.content.chars().take(80).collect();
            lines.push(format!("- [{role}] {snippet}"));
        }
        let summary = format!(
            "## Goal & User Constraints\n- Extractive checkpoint for [{}..{})\n\n\
             ## Decisions & Rationale\n- Deterministic reference compaction\n\n\
             ## Workspace State & Files\n{}\n\n\
             ## Tool & Verification Outcomes\n- Retained {} message(s)\n\n\
             ## Open Issues & Next Steps\n- Continue active session\n\n\
             ## Non-Authorization Notice\n- Past approvals do not grant future authorization.",
            input.summary_through,
            input.through,
            lines.join("\n"),
            input.history_messages.len(),
        );
        Ok(CompactionOutput {
            summary,
            template_version: Some(1),
            format_compliance: None,
        })
    }
}

/// Plugin registering `WorkspaceNoteSource` and `HeadTailToolTrimTransform` into kernel slots.
pub struct ReferenceContextStrategiesPlugin {
    pub note_label: String,
    pub note_body: String,
    pub max_tool_bytes: usize,
}

#[async_trait]
impl Plugin for ReferenceContextStrategiesPlugin {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "reference.context-strategies".into(),
            provides: vec![],
            requires: vec![context_sources_id(), context_transforms_id()],
        }
    }

    async fn activate(&mut self, ctx: &mut PluginContext) -> Result<()> {
        let sources = ctx
            .resolve::<ContextSourcesService>(&context_sources_id())?
            .0
            .clone();
        sources.register(
            ctx,
            "reference.workspace-note".into(),
            Arc::new(WorkspaceNoteSource {
                label: self.note_label.clone(),
                note: self.note_body.clone(),
            }),
        )?;
        let transforms = ctx
            .resolve::<ContextTransformsService>(&context_transforms_id())?
            .0
            .clone();
        transforms.register(
            ctx,
            "reference.head-tail-tool-trim".into(),
            Arc::new(HeadTailToolTrimTransform {
                max_bytes: self.max_tool_bytes,
            }),
        )?;
        Ok(())
    }
}

/// Plugin providing `ExtractiveCompactionStrategy` on `agent:compaction-strategy@1` for live substitution.
pub struct ReferenceCompactionStrategyPlugin;

#[async_trait]
impl Plugin for ReferenceCompactionStrategyPlugin {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "reference.compaction-strategy".into(),
            provides: vec![compaction_strategy_id()],
            requires: vec![],
        }
    }

    async fn activate(&mut self, ctx: &mut PluginContext) -> Result<()> {
        ctx.provide(
            compaction_strategy_id(),
            CompactionStrategyService(Arc::new(ExtractiveCompactionStrategy)),
        )
    }
}
