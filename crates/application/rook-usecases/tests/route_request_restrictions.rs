// Integration tests for model and provider restriction enforcement in route_request.
// Tests that RouteRequest::execute properly enforces allowed_models and allowed_providers.

use std::sync::Arc;

use async_trait::async_trait;
use rook_core::{
    ApiFormat, ApiKeyRestrictions, AuditPort, CachePort, CompletionRequest, CompletionResponse,
    CortexError, CortexResult, HealthStatus, Message, MessageContent, ModelAliasRepositoryPort,
    ModelId, ProviderId, ProviderPort, RequestMetadata, Role, RouterPort, StreamChunk, TokenUsage,
};
use rook_usecases::{route_request::ModelAliasesConfig, PricingConfig, RouteRequest};
use shared_kernel::RequestId;

mod common;
use common::{NoOpAliasRepository, NoOpAudit, NoOpCache};

// --- Fake Implementations ---

#[derive(Clone)]
struct FakeProvider {
    id: ProviderId,
    models: Vec<ModelId>,
}

impl FakeProvider {
    fn new(id: &str, models: Vec<&str>) -> Self {
        Self {
            id: ProviderId::new(id),
            models: models.into_iter().map(ModelId::new).collect(),
        }
    }
}

#[async_trait]
impl ProviderPort for FakeProvider {
    fn id(&self) -> &ProviderId {
        &self.id
    }

    fn supported_models(&self) -> &[ModelId] {
        &self.models
    }

    fn api_format(&self) -> ApiFormat {
        ApiFormat::OpenAI
    }

    fn is_available(&self) -> bool {
        true
    }

    async fn health_check(&self) -> HealthStatus {
        HealthStatus::Healthy {
            provider: self.id.clone(),
            latency_ms: 10,
        }
    }

    async fn complete(&self, _req: &CompletionRequest) -> CortexResult<CompletionResponse> {
        Ok(CompletionResponse {
            id: RequestId::new(),
            provider: self.id.clone(),
            model: self.models[0].clone(),
            content: "test response".to_string(),
            content_blocks: vec![MessageContent::Text("test response".to_string())],
            thinking: None,
            tool_calls: vec![],
            finish_reason: None,
            usage: TokenUsage {
                prompt_tokens: 10,
                completion_tokens: 5,
                total_tokens: 15,
                cache_read_tokens: None,
                cache_creation_tokens: None,
                reasoning_tokens: None,
                estimated_cost_usd: None,
            },
            latency_ms: 10,
            cache_hit: None,
        })
    }

    async fn stream(
        &self,
        _req: &CompletionRequest,
    ) -> CortexResult<futures::stream::BoxStream<'static, CortexResult<StreamChunk>>> {
        let chunk = StreamChunk {
            id: RequestId::new(),
            model: self.models[0].clone(),
            delta: "test".to_string(),
            thinking: None,
            tool_calls: vec![],
            finish_reason: None,
            usage: None,
        };
        Ok(Box::pin(futures::stream::once(async move { Ok(chunk) })))
    }
}

struct FakeRouter {
    provider: Arc<dyn ProviderPort>,
}

impl FakeRouter {
    fn new(provider: Arc<dyn ProviderPort>) -> Self {
        Self { provider }
    }
}

#[async_trait]
impl RouterPort for FakeRouter {
    async fn select(&self, _req: &CompletionRequest) -> CortexResult<Arc<dyn ProviderPort>> {
        Ok(self.provider.clone())
    }

    async fn select_excluding(
        &self,
        _req: &CompletionRequest,
        _excluded: &[ProviderId],
    ) -> CortexResult<Arc<dyn ProviderPort>> {
        Ok(self.provider.clone())
    }

    async fn on_failure(&self, _provider: &ProviderId, _error: &CortexError) {}

    fn providers(&self) -> Vec<ProviderId> {
        vec![self.provider.id().clone()]
    }
}

fn test_alias_config() -> ModelAliasesConfig {
    ModelAliasesConfig {
        enabled: false,
        auto_seed: false,
    }
}

// --- Test Cases ---

#[tokio::test]
async fn allowed_models_contains_requested_model_passes() {
    let provider = Arc::new(FakeProvider::new("openai", vec!["gpt-4"]));
    let router = Arc::new(FakeRouter::new(provider)) as Arc<dyn RouterPort>;
    let cache = Arc::new(NoOpCache) as Arc<dyn CachePort>;
    let audit = Arc::new(NoOpAudit) as Arc<dyn AuditPort>;
    let alias_repo = Arc::new(NoOpAliasRepository) as Arc<dyn ModelAliasRepositoryPort>;
    let alias_config = test_alias_config();

    let route_request = RouteRequest::new(
        router,
        cache,
        audit,
        None,
        None,
        None,
        Arc::new(PricingConfig::default()),
        alias_repo,
        alias_config,
        None,
    );

    let req = CompletionRequest {
        id: RequestId::new(),
        model: ModelId::new("gpt-4"),
        messages: vec![Message {
            tool_calls: vec![],
            role: Role::User,
            content: MessageContent::Text("test".to_string()),
        }],
        stream: false,
        max_tokens: None,
        temperature: None,
        tools: None,
        tool_choice: None,
        metadata: RequestMetadata {
            origin: "test".to_string(),
            cacheable: false,
            priority: 0,
            api_key_id: None,
            requested_tier: None,
            combo_id: None,
        },
        restrictions: ApiKeyRestrictions {
            allowed_models: vec![ModelId::new("gpt-4"), ModelId::new("gpt-3.5-turbo")],
            allowed_providers: vec![],
            spending_budget: None,
        },
    };

    let result = route_request.execute(req).await;
    assert!(result.is_ok());
}

#[tokio::test]
async fn allowed_models_missing_requested_model_returns_403_with_structured_code() {
    let provider = Arc::new(FakeProvider::new("openai", vec!["gpt-4"]));
    let router = Arc::new(FakeRouter::new(provider)) as Arc<dyn RouterPort>;
    let cache = Arc::new(NoOpCache) as Arc<dyn CachePort>;
    let audit = Arc::new(NoOpAudit) as Arc<dyn AuditPort>;
    let alias_repo = Arc::new(NoOpAliasRepository) as Arc<dyn ModelAliasRepositoryPort>;
    let alias_config = test_alias_config();

    let route_request = RouteRequest::new(
        router,
        cache,
        audit,
        None,
        None,
        None,
        Arc::new(PricingConfig::default()),
        alias_repo,
        alias_config,
        None,
    );

    let req = CompletionRequest {
        id: RequestId::new(),
        model: ModelId::new("gpt-4o"),
        messages: vec![Message {
            tool_calls: vec![],
            role: Role::User,
            content: MessageContent::Text("test".to_string()),
        }],
        stream: false,
        max_tokens: None,
        temperature: None,
        tools: None,
        tool_choice: None,
        metadata: RequestMetadata {
            origin: "test".to_string(),
            cacheable: false,
            priority: 0,
            api_key_id: None,
            requested_tier: None,
            combo_id: None,
        },
        restrictions: ApiKeyRestrictions {
            allowed_models: vec![ModelId::new("gpt-4")],
            allowed_providers: vec![],
            spending_budget: None,
        },
    };

    let result = route_request.execute(req).await;
    assert!(result.is_err());
    let error = result.unwrap_err();
    assert!(error.is_forbidden());
    assert_eq!(error.forbidden_code(), Some("model_not_allowed"));
    assert!(error.to_string().contains("gpt-4o"));
}

#[tokio::test]
async fn allowed_providers_contains_selected_provider_passes() {
    let provider = Arc::new(FakeProvider::new("openai", vec!["gpt-4"]));
    let router = Arc::new(FakeRouter::new(provider)) as Arc<dyn RouterPort>;
    let cache = Arc::new(NoOpCache) as Arc<dyn CachePort>;
    let audit = Arc::new(NoOpAudit) as Arc<dyn AuditPort>;
    let alias_repo = Arc::new(NoOpAliasRepository) as Arc<dyn ModelAliasRepositoryPort>;
    let alias_config = test_alias_config();

    let route_request = RouteRequest::new(
        router,
        cache,
        audit,
        None,
        None,
        None,
        Arc::new(PricingConfig::default()),
        alias_repo,
        alias_config,
        None,
    );

    let req = CompletionRequest {
        id: RequestId::new(),
        model: ModelId::new("gpt-4"),
        messages: vec![Message {
            tool_calls: vec![],
            role: Role::User,
            content: MessageContent::Text("test".to_string()),
        }],
        stream: false,
        max_tokens: None,
        temperature: None,
        tools: None,
        tool_choice: None,
        metadata: RequestMetadata {
            origin: "test".to_string(),
            cacheable: false,
            priority: 0,
            api_key_id: None,
            requested_tier: None,
            combo_id: None,
        },
        restrictions: ApiKeyRestrictions {
            allowed_models: vec![],
            allowed_providers: vec![ProviderId::new("openai"), ProviderId::new("anthropic")],
            spending_budget: None,
        },
    };

    let result = route_request.execute(req).await;
    assert!(result.is_ok());
}

#[tokio::test]
async fn allowed_providers_missing_selected_provider_returns_403_with_structured_code() {
    let provider = Arc::new(FakeProvider::new("anthropic", vec!["claude-3"]));
    let router = Arc::new(FakeRouter::new(provider)) as Arc<dyn RouterPort>;
    let cache = Arc::new(NoOpCache) as Arc<dyn CachePort>;
    let audit = Arc::new(NoOpAudit) as Arc<dyn AuditPort>;
    let alias_repo = Arc::new(NoOpAliasRepository) as Arc<dyn ModelAliasRepositoryPort>;
    let alias_config = test_alias_config();

    let route_request = RouteRequest::new(
        router,
        cache,
        audit,
        None,
        None,
        None,
        Arc::new(PricingConfig::default()),
        alias_repo,
        alias_config,
        None,
    );

    let req = CompletionRequest {
        id: RequestId::new(),
        model: ModelId::new("claude-3"),
        messages: vec![Message {
            tool_calls: vec![],
            role: Role::User,
            content: MessageContent::Text("test".to_string()),
        }],
        stream: false,
        max_tokens: None,
        temperature: None,
        tools: None,
        tool_choice: None,
        metadata: RequestMetadata {
            origin: "test".to_string(),
            cacheable: false,
            priority: 0,
            api_key_id: None,
            requested_tier: None,
            combo_id: None,
        },
        restrictions: ApiKeyRestrictions {
            allowed_models: vec![],
            allowed_providers: vec![ProviderId::new("openai")],
            spending_budget: None,
        },
    };

    let result = route_request.execute(req).await;
    assert!(result.is_err());
    let error = result.unwrap_err();
    assert!(error.is_forbidden());
    assert_eq!(error.forbidden_code(), Some("provider_not_allowed"));
    assert!(error.to_string().contains("anthropic"));
}

/// Sign in with ChatGPT routing isolation (ADR-0002 D2/D3): exclusive pin,
/// no failover, and request-contract preflight before upstream I/O.
mod siwc_isolation {
    use super::*;
    use futures::StreamExt;
    use rook_core::{siwc, PolicyKind};
    use rook_usecases::FallbackRouter;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const REG_A: &str = "0b6f0c1e-7c3a-4f5e-9d2a-1a2b3c4d5e6f";
    const REG_B: &str = "5d7c9e11-2f4a-4b6c-8d0e-aa11bb22cc33";
    const SHARED_MODEL: &str = "shared-model";

    #[derive(Clone, Copy)]
    enum Behaviour {
        Succeed,
        RateLimited,
    }

    struct Recording {
        id: ProviderId,
        models: Vec<ModelId>,
        behaviour: Behaviour,
        siwc_contract: bool,
        calls: AtomicUsize,
    }

    impl Recording {
        fn new(id: ProviderId, models: &[&str], behaviour: Behaviour) -> Arc<Self> {
            let siwc_contract = siwc::is_siwc_provider_id(id.as_str());
            Arc::new(Self {
                id,
                models: models.iter().map(|m| ModelId::new(*m)).collect(),
                behaviour,
                siwc_contract,
                calls: AtomicUsize::new(0),
            })
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }

        fn upstream(&self) -> CortexResult<()> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            match self.behaviour {
                Behaviour::Succeed => Ok(()),
                Behaviour::RateLimited => Err(CortexError::rate_limited(self.id.clone(), 30)),
            }
        }
    }

    #[async_trait]
    impl ProviderPort for Recording {
        fn id(&self) -> &ProviderId {
            &self.id
        }
        fn supported_models(&self) -> &[ModelId] {
            &self.models
        }
        fn api_format(&self) -> ApiFormat {
            ApiFormat::OpenAI
        }
        fn is_available(&self) -> bool {
            true
        }
        fn model_capabilities(&self, _model: &ModelId) -> rook_core::ModelCapabilities {
            let evidence = |state| rook_core::CapabilityEvidence {
                state,
                source: "test".into(),
            };
            rook_core::ModelCapabilities {
                streaming: evidence(rook_core::CapabilityState::Supported),
                tools: evidence(if self.siwc_contract {
                    rook_core::CapabilityState::Unsupported
                } else {
                    rook_core::CapabilityState::Supported
                }),
                ..Default::default()
            }
        }
        async fn health_check(&self) -> HealthStatus {
            HealthStatus::Healthy {
                provider: self.id.clone(),
                latency_ms: 1,
            }
        }
        fn check_request(&self, req: &CompletionRequest) -> CortexResult<()> {
            if self.siwc_contract {
                siwc::check_request_contract(req)
                    .map_err(|rejection| CortexError::invalid_request(rejection.to_string()))?;
            }
            Ok(())
        }
        async fn complete(&self, req: &CompletionRequest) -> CortexResult<CompletionResponse> {
            self.upstream()?;
            Ok(CompletionResponse {
                id: req.id.clone(),
                provider: self.id.clone(),
                model: req.model.clone(),
                content: "ok".into(),
                content_blocks: vec![MessageContent::Text("ok".into())],
                thinking: None,
                tool_calls: vec![],
                finish_reason: None,
                usage: TokenUsage {
                    prompt_tokens: 1,
                    completion_tokens: 1,
                    total_tokens: 2,
                    cache_read_tokens: None,
                    cache_creation_tokens: None,
                    reasoning_tokens: None,
                    estimated_cost_usd: None,
                },
                latency_ms: 1,
                cache_hit: None,
            })
        }
        async fn stream(
            &self,
            req: &CompletionRequest,
        ) -> CortexResult<futures::stream::BoxStream<'static, CortexResult<StreamChunk>>> {
            self.upstream()?;
            let chunk = StreamChunk {
                id: req.id.clone(),
                model: req.model.clone(),
                delta: "ok".into(),
                thinking: None,
                tool_calls: vec![],
                finish_reason: Some(rook_core::FinishReason::Stop),
                usage: None,
            };
            Ok(Box::pin(futures::stream::once(async move { Ok(chunk) })))
        }
    }

    struct Fixture {
        route: RouteRequest,
        openai: Arc<Recording>,
        siwc_a: Arc<Recording>,
        siwc_b: Arc<Recording>,
    }

    fn id(reg: &str) -> ProviderId {
        siwc::siwc_provider_id(&siwc::RegistrationId::parse(reg).unwrap())
    }

    /// Cache that always reports a poisoned hit and counts every access.
    #[derive(Default)]
    struct ProbeCache {
        gets: AtomicUsize,
        sets: AtomicUsize,
    }

    #[async_trait]
    impl CachePort for ProbeCache {
        async fn get(
            &self,
            _key: &shared_kernel::CacheKey,
        ) -> CortexResult<Option<CompletionResponse>> {
            self.gets.fetch_add(1, Ordering::SeqCst);
            Ok(Some(CompletionResponse {
                id: RequestId::new(),
                provider: ProviderId::new("cached"),
                model: ModelId::new(SHARED_MODEL),
                content: "cached".into(),
                content_blocks: vec![MessageContent::Text("cached".into())],
                thinking: None,
                tool_calls: vec![],
                finish_reason: None,
                usage: TokenUsage {
                    prompt_tokens: 0,
                    completion_tokens: 0,
                    total_tokens: 0,
                    cache_read_tokens: None,
                    cache_creation_tokens: None,
                    reasoning_tokens: None,
                    estimated_cost_usd: None,
                },
                latency_ms: 0,
                cache_hit: Some(true),
            }))
        }
        async fn set(
            &self,
            _key: &shared_kernel::CacheKey,
            _value: &CompletionResponse,
            _ttl: std::time::Duration,
        ) -> CortexResult<()> {
            self.sets.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        async fn delete(&self, key: &shared_kernel::CacheKey) -> CortexResult<()> {
            NoOpCache.delete(key).await
        }
        async fn clear(&self) -> CortexResult<()> {
            NoOpCache.clear().await
        }
        async fn stats(&self) -> CortexResult<rook_core::CacheStats> {
            NoOpCache.stats().await
        }
        async fn delete_by_signature(&self, signature: &str) -> CortexResult<usize> {
            NoOpCache.delete_by_signature(signature).await
        }
        async fn list_signatures(&self) -> CortexResult<Vec<rook_core::SignatureEntry>> {
            NoOpCache.list_signatures().await
        }
        async fn get_by_signature(
            &self,
            signature: &str,
        ) -> CortexResult<Option<CompletionResponse>> {
            NoOpCache.get_by_signature(signature).await
        }
        async fn increment_token_cache_hit(&self, tokens: u64, cost_usd: f64) -> CortexResult<()> {
            NoOpCache.increment_token_cache_hit(tokens, cost_usd).await
        }
        async fn increment_token_cache_miss(&self) -> CortexResult<()> {
            NoOpCache.increment_token_cache_miss().await
        }
    }

    fn fixture(siwc_a_behaviour: Behaviour) -> Fixture {
        fixture_with_cache(siwc_a_behaviour, Arc::new(NoOpCache))
    }

    fn fixture_with_cache(siwc_a_behaviour: Behaviour, cache: Arc<dyn CachePort>) -> Fixture {
        build_fixture(siwc_a_behaviour, cache, None)
    }

    fn build_fixture(
        siwc_a_behaviour: Behaviour,
        cache: Arc<dyn CachePort>,
        telemetry: Option<Arc<observability::TelemetryTracker>>,
    ) -> Fixture {
        let openai = Recording::new(
            ProviderId::new("openai"),
            &[SHARED_MODEL],
            Behaviour::Succeed,
        );
        let siwc_a = Recording::new(id(REG_A), &[SHARED_MODEL, "only-a"], siwc_a_behaviour);
        let siwc_b = Recording::new(id(REG_B), &[SHARED_MODEL, "only-b"], Behaviour::Succeed);
        // SIWC registrations are registered first so a priority router would pick
        // them if isolation were missing.
        let router = Arc::new(FallbackRouter::new(
            vec![
                siwc_a.clone() as Arc<dyn ProviderPort>,
                siwc_b.clone() as Arc<dyn ProviderPort>,
                openai.clone() as Arc<dyn ProviderPort>,
            ],
            PolicyKind::Priority,
        )) as Arc<dyn RouterPort>;
        let route = RouteRequest::new(
            router,
            cache,
            Arc::new(NoOpAudit) as Arc<dyn AuditPort>,
            None,
            None,
            None,
            Arc::new(PricingConfig::default()),
            Arc::new(NoOpAliasRepository) as Arc<dyn ModelAliasRepositoryPort>,
            test_alias_config(),
            telemetry,
        );
        Fixture {
            route,
            openai,
            siwc_a,
            siwc_b,
        }
    }

    fn request(
        model: &str,
        origin: &str,
        allowed: Vec<ProviderId>,
        stream: bool,
    ) -> CompletionRequest {
        CompletionRequest {
            id: RequestId::new(),
            model: ModelId::new(model),
            messages: vec![Message {
                tool_calls: vec![],
                role: Role::User,
                content: MessageContent::Text("Example request".into()),
            }],
            stream,
            max_tokens: None,
            temperature: None,
            tools: None,
            tool_choice: None,
            metadata: RequestMetadata {
                origin: origin.into(),
                cacheable: false,
                priority: 0,
                api_key_id: None,
                requested_tier: None,
                combo_id: None,
            },
            restrictions: ApiKeyRestrictions {
                allowed_models: vec![],
                allowed_providers: allowed,
                spending_budget: None,
            },
        }
    }

    #[tokio::test]
    async fn unrestricted_keys_never_reach_siwc() {
        let f = fixture(Behaviour::Succeed);
        let response = f
            .route
            .execute(request(SHARED_MODEL, "responses", vec![], false))
            .await
            .expect("ordinary provider serves the request");
        assert_eq!(response.provider.as_str(), "openai");

        let only_siwc = f
            .route
            .execute(request("only-a", "responses", vec![], false))
            .await;
        assert!(only_siwc.is_err(), "SIWC-only model must not be global");
        assert_eq!(f.siwc_a.calls() + f.siwc_b.calls(), 0);
    }

    #[tokio::test]
    async fn pinned_key_dispatches_only_to_its_registration() {
        let f = fixture(Behaviour::Succeed);
        let response = f
            .route
            .execute(request(SHARED_MODEL, "responses", vec![id(REG_A)], false))
            .await
            .expect("pinned registration serves the request");
        assert_eq!(response.provider, id(REG_A));
        assert_eq!(
            (f.siwc_a.calls(), f.siwc_b.calls(), f.openai.calls()),
            (1, 0, 0)
        );
    }

    #[tokio::test]
    async fn siwc_cannot_join_a_multi_provider_allowlist() {
        let f = fixture(Behaviour::Succeed);
        let response = f
            .route
            .execute(request(
                SHARED_MODEL,
                "responses",
                vec![id(REG_A), ProviderId::new("openai")],
                false,
            ))
            .await
            .expect("the ordinary provider remains usable");
        assert_eq!(response.provider.as_str(), "openai");
        assert_eq!(f.siwc_a.calls(), 0);
    }

    #[tokio::test]
    async fn models_of_account_b_are_not_dispatched_through_account_a() {
        let f = fixture(Behaviour::Succeed);
        let result = f
            .route
            .execute(request("only-b", "responses", vec![id(REG_A)], false))
            .await;
        assert!(result.is_err());
        assert_eq!(
            (f.siwc_a.calls(), f.siwc_b.calls(), f.openai.calls()),
            (0, 0, 0)
        );
    }

    #[tokio::test]
    async fn pinned_failures_fail_closed_without_fallback_or_resend() {
        let f = fixture(Behaviour::RateLimited);
        let result = f
            .route
            .execute(request(SHARED_MODEL, "responses", vec![id(REG_A)], false))
            .await;
        let error = result.expect_err("quota exhaustion is surfaced");
        assert!(error.is_rate_limited(), "unexpected error: {error}");
        assert_eq!(f.siwc_a.calls(), 1, "the request is never resent");
        assert_eq!(f.siwc_b.calls() + f.openai.calls(), 0, "no fallback");

        let f = fixture(Behaviour::RateLimited);
        let stream = f
            .route
            .execute_stream(request(SHARED_MODEL, "responses", vec![id(REG_A)], true))
            .await;
        assert!(stream.is_err());
        assert_eq!(f.siwc_a.calls(), 1);
        assert_eq!(f.siwc_b.calls() + f.openai.calls(), 0);
    }

    #[tokio::test]
    async fn a_terminal_pinned_rate_limit_is_observed_as_rate_limited() {
        let telemetry = Arc::new(observability::TelemetryTracker::new(
            observability::TelemetryConfig::default(),
        ));
        let f = build_fixture(
            Behaviour::RateLimited,
            Arc::new(NoOpCache),
            Some(telemetry.clone()),
        );
        let error = f
            .route
            .execute(request(SHARED_MODEL, "responses", vec![id(REG_A)], false))
            .await
            .expect_err("quota exhaustion is surfaced");
        assert!(error.is_rate_limited(), "unexpected error: {error}");
        assert_eq!(f.siwc_a.calls(), 1, "exactly one dispatch");
        assert_eq!(f.siwc_b.calls() + f.openai.calls(), 0, "no fallback");

        let summary = telemetry
            .get_provider_summary(&id(REG_A))
            .expect("the pinned attempt is observed");
        assert_eq!(
            (
                summary.total_requests,
                summary.rate_limited_count,
                summary.failure_count
            ),
            (1, 1, 0),
            "one RateLimited observation, not Failure"
        );
    }

    #[tokio::test]
    async fn pinned_requests_never_read_or_write_the_response_cache() {
        let cache = Arc::new(ProbeCache::default());
        let f = fixture_with_cache(Behaviour::Succeed, cache.clone());
        let mut req = request(SHARED_MODEL, "responses", vec![id(REG_A)], false);
        req.metadata.cacheable = true;
        let response = f.route.execute(req).await.expect("dispatched upstream");
        assert_eq!(
            response.provider,
            id(REG_A),
            "poisoned cache hit was served"
        );
        assert_eq!(cache.gets.load(Ordering::SeqCst), 0);
        assert_eq!(cache.sets.load(Ordering::SeqCst), 0);
        assert_eq!(f.siwc_a.calls(), 1);

        // Ordinary cacheable requests keep their existing cache semantics.
        let mut ordinary = request(SHARED_MODEL, "responses", vec![], false);
        ordinary.metadata.cacheable = true;
        let cached = f.route.execute(ordinary).await.expect("cache hit");
        assert_eq!(cached.provider.as_str(), "cached");
        assert_eq!(cache.gets.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn unsupported_requests_are_rejected_before_upstream_io() {
        let f = fixture(Behaviour::Succeed);
        // Chat Completions origin is outside the first slice.
        let error = f
            .route
            .execute(request(SHARED_MODEL, "openai", vec![id(REG_A)], false))
            .await
            .expect_err("chat completions cannot reach SIWC");
        assert!(error.is_invalid_request());

        let mut with_tools = request(SHARED_MODEL, "responses", vec![id(REG_A)], true);
        with_tools.tools = Some(serde_json::json!([{"type": "function"}]));
        let error = match f.route.execute_stream(with_tools).await {
            Ok(_) => panic!("tools must be rejected"),
            Err(error) => error,
        };
        assert!(error.is_invalid_request());

        let mut with_temperature = request(SHARED_MODEL, "responses", vec![id(REG_A)], false);
        with_temperature.temperature = Some(0.5);
        let error = f
            .route
            .execute(with_temperature)
            .await
            .expect_err("temperature is unsupported");
        assert!(error.is_invalid_request(), "unexpected error: {error}");

        assert_eq!(f.siwc_a.calls() + f.siwc_b.calls() + f.openai.calls(), 0);

        // Rejected requests are not provider failures: the registration stays usable.
        let mut stream = f
            .route
            .execute_stream(request(SHARED_MODEL, "responses", vec![id(REG_A)], true))
            .await
            .expect("registration still dispatchable");
        assert!(stream.next().await.expect("chunk").is_ok());
        assert_eq!(f.siwc_a.calls(), 1);
    }
}
