use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

struct CountingComboRepo {
    combos: HashMap<ComboId, Combo>,
    find_calls: AtomicUsize,
    find_many_calls: AtomicUsize,
}

impl CountingComboRepo {
    fn new(combos: Vec<Combo>) -> Self {
        Self {
            combos: combos.into_iter().map(|c| (c.id, c)).collect(),
            find_calls: AtomicUsize::new(0),
            find_many_calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl ComboRepositoryPort for CountingComboRepo {
    async fn list(&self) -> Result<Vec<Combo>, ComboRepositoryError> {
        Ok(self.combos.values().cloned().collect())
    }

    async fn find(&self, id: &ComboId) -> Result<Option<Combo>, ComboRepositoryError> {
        self.find_calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.combos.get(id).cloned())
    }

    async fn find_many(&self, ids: &[ComboId]) -> Result<Vec<Combo>, ComboRepositoryError> {
        self.find_many_calls.fetch_add(1, Ordering::SeqCst);
        let mut seen = std::collections::HashSet::with_capacity(ids.len());
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if seen.insert(*id) {
                if let Some(combo) = self.combos.get(id) {
                    out.push(combo.clone());
                }
            }
        }
        Ok(out)
    }

    async fn find_by_name(&self, name: &str) -> Result<Option<Combo>, ComboRepositoryError> {
        Ok(self.combos.values().find(|c| c.name == name).cloned())
    }

    async fn create(&self, _combo: &Combo) -> Result<(), ComboRepositoryError> {
        Ok(())
    }

    async fn update(&self, _combo: &Combo) -> Result<(), ComboRepositoryError> {
        Ok(())
    }

    async fn delete(&self, _id: &ComboId) -> Result<(), ComboRepositoryError> {
        Ok(())
    }
}

struct CountingComboAliasRepo {
    aliases: Vec<ComboAlias>,
    list_calls: AtomicUsize,
}

impl CountingComboAliasRepo {
    fn new(aliases: Vec<ComboAlias>) -> Self {
        Self {
            aliases,
            list_calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl ComboAliasRepositoryPort for CountingComboAliasRepo {
    async fn find_by_alias(
        &self,
        alias: &ModelId,
    ) -> Result<Option<ComboAlias>, ComboAliasRepositoryError> {
        Ok(self.aliases.iter().find(|a| &a.alias == alias).cloned())
    }

    async fn list(&self) -> Result<Vec<ComboAlias>, ComboAliasRepositoryError> {
        self.list_calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.aliases.clone())
    }

    async fn create(&self, _alias: ComboAlias) -> Result<(), ComboAliasRepositoryError> {
        Ok(())
    }

    async fn delete(&self, _alias: &ModelId) -> Result<bool, ComboAliasRepositoryError> {
        Ok(false)
    }
}

enum RoutingStateBehavior {
    States(HashMap<ConnectionId, ProviderConnectionRoutingState>),
    Error,
    Delay(Duration),
}

struct CountingProviderRepo {
    behavior: RoutingStateBehavior,
    batch_calls: AtomicUsize,
    batch_sizes: Mutex<Vec<usize>>,
    seen_targets: Mutex<Vec<ProviderId>>,
}

impl CountingProviderRepo {
    fn with_states(states: Vec<ProviderConnectionRoutingState>) -> Self {
        Self {
            behavior: RoutingStateBehavior::States(states.into_iter().map(|s| (s.id, s)).collect()),
            batch_calls: AtomicUsize::new(0),
            batch_sizes: Mutex::new(Vec::new()),
            seen_targets: Mutex::new(Vec::new()),
        }
    }

    fn failing() -> Self {
        Self {
            behavior: RoutingStateBehavior::Error,
            batch_calls: AtomicUsize::new(0),
            batch_sizes: Mutex::new(Vec::new()),
            seen_targets: Mutex::new(Vec::new()),
        }
    }

    fn delayed(delay: Duration) -> Self {
        Self {
            behavior: RoutingStateBehavior::Delay(delay),
            batch_calls: AtomicUsize::new(0),
            batch_sizes: Mutex::new(Vec::new()),
            seen_targets: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl ProviderRepositoryPort for CountingProviderRepo {
    async fn list(&self) -> Result<Vec<rook_core::ProviderConnection>, rook_core::RepositoryError> {
        Ok(Vec::new())
    }

    async fn list_routing_state_for_candidates(
        &self,
        targets: &[ProviderId],
    ) -> Result<Vec<ProviderConnectionRoutingState>, rook_core::RepositoryError> {
        assert!(
            targets.len() <= rook_core::MAX_PROVIDER_ROUTING_STATE_TARGET_IDS,
            "target chunk {} exceeded MAX_PROVIDER_ROUTING_STATE_TARGET_IDS",
            targets.len()
        );
        self.batch_calls.fetch_add(1, Ordering::SeqCst);
        self.batch_sizes.lock().unwrap().push(targets.len());
        self.seen_targets
            .lock()
            .unwrap()
            .extend(targets.iter().cloned());

        match &self.behavior {
            RoutingStateBehavior::States(map) => {
                let mut out = Vec::new();
                for target in targets {
                    if let Ok(conn_id) = ConnectionId::parse_str(target.as_str()) {
                        if let Some(state) = map.get(&conn_id) {
                            out.push(state.clone());
                        }
                    }
                }
                Ok(out)
            }
            RoutingStateBehavior::Error => Err(rook_core::RepositoryError::Database(
                "simulated sqlite failure".to_string(),
            )),
            RoutingStateBehavior::Delay(delay) => {
                tokio::time::sleep(*delay).await;
                Ok(Vec::new())
            }
        }
    }

    async fn find(
        &self,
        _id: &ConnectionId,
    ) -> Result<Option<rook_core::ProviderConnection>, rook_core::RepositoryError> {
        Ok(None)
    }

    async fn create(
        &self,
        _conn: &rook_core::ProviderConnection,
    ) -> Result<(), rook_core::RepositoryError> {
        Ok(())
    }

    async fn update(
        &self,
        _conn: &rook_core::ProviderConnection,
        _expected_updated_at: chrono::DateTime<Utc>,
    ) -> Result<(), rook_core::RepositoryError> {
        Ok(())
    }

    async fn delete(&self, _id: &ConnectionId) -> Result<(), rook_core::RepositoryError> {
        Ok(())
    }
}

fn routing_state(id: ConnectionId, runtime_id: &str) -> ProviderConnectionRoutingState {
    ProviderConnectionRoutingState {
        id,
        provider_runtime_id: ProviderId::new(runtime_id),
        adapter_revision: 1,
        priority: 1,
        created_at: Utc::now(),
        is_active: true,
        auth_expired: false,
    }
}

fn make_usecase(
    combo_repo: Arc<dyn ComboRepositoryPort>,
    alias_repo: Arc<dyn ComboAliasRepositoryPort>,
    provider_repo: Option<Arc<dyn ProviderRepositoryPort>>,
) -> RouteRequest {
    RouteRequest::new(
        Arc::new(OrderedRouter {
            providers: vec![],
            connection_providers: HashMap::new(),
        }),
        Arc::new(TestCache {
            get_calls: Mutex::new(0),
            set_calls: Mutex::new(0),
        }),
        Arc::new(TestAudit {
            entries: Mutex::new(Vec::new()),
        }),
        None,
        provider_repo,
        Some(combo_repo),
        Arc::new(PricingConfig::default()),
        Arc::new(TestAliasRepository),
        ModelAliasesConfig {
            enabled: false,
            auto_seed: false,
        },
        None,
    )
    .with_combo_alias_repository(alias_repo)
}

#[tokio::test]
async fn visible_combo_aliases_batches_calls_filters_in_memory_and_preserves_order() {
    let conn_ok_1 = ConnectionId::new();
    let conn_ok_2 = ConnectionId::new();
    let conn_denied = ConnectionId::new();
    let conn_mismatch = ConnectionId::new();

    let combo_alpha = Combo::new(
        "alpha".to_string(),
        ComboStrategy::Priority,
        vec![ComboStep {
            provider_id: ProviderId::new("openai"),
            model: ModelId::new("gpt-4o"),
            connection_id: Some(conn_ok_1),
            priority: 1,
        }],
    );
    let combo_beta = Combo::new(
        "beta".to_string(),
        ComboStrategy::Priority,
        vec![ComboStep {
            provider_id: ProviderId::new("openai"),
            model: ModelId::new("gpt-4o"),
            connection_id: Some(conn_denied),
            priority: 1,
        }],
    );
    let combo_gamma = Combo::new(
        "gamma".to_string(),
        ComboStrategy::Priority,
        vec![ComboStep {
            provider_id: ProviderId::new("openai"),
            model: ModelId::new("gpt-4o"),
            connection_id: Some(conn_mismatch),
            priority: 1,
        }],
    );
    let combo_delta = Combo::new("delta-empty".to_string(), ComboStrategy::Priority, vec![]);
    let combo_omega = Combo::new(
        "omega".to_string(),
        ComboStrategy::Priority,
        vec![
            ComboStep {
                provider_id: ProviderId::new("openai"),
                model: ModelId::new("gpt-4o"),
                connection_id: Some(conn_ok_1), // shared connection id
                priority: 1,
            },
            ComboStep {
                provider_id: ProviderId::new("anthropic"),
                model: ModelId::new("claude-3-5-sonnet"),
                connection_id: Some(conn_ok_2),
                priority: 2,
            },
        ],
    );

    let aliases = vec![
        ComboAlias {
            alias: ModelId::new("rook/alpha"),
            combo_id: combo_alpha.id,
            created_at: Utc::now(),
        },
        ComboAlias {
            alias: ModelId::new("rook/beta-denied"),
            combo_id: combo_beta.id,
            created_at: Utc::now(),
        },
        ComboAlias {
            alias: ModelId::new("rook/dangling"),
            combo_id: ComboId::new(),
            created_at: Utc::now(),
        },
        ComboAlias {
            alias: ModelId::new("rook/delta-empty"),
            combo_id: combo_delta.id,
            created_at: Utc::now(),
        },
        ComboAlias {
            alias: ModelId::new("rook/gamma-mismatch"),
            combo_id: combo_gamma.id,
            created_at: Utc::now(),
        },
        ComboAlias {
            alias: ModelId::new("rook/omega"),
            combo_id: combo_omega.id,
            created_at: Utc::now(),
        },
    ];

    let combo_repo = Arc::new(CountingComboRepo::new(vec![
        combo_alpha,
        combo_beta,
        combo_gamma,
        combo_delta,
        combo_omega,
    ]));
    let alias_repo = Arc::new(CountingComboAliasRepo::new(aliases));
    let provider_repo = Arc::new(CountingProviderRepo::with_states(vec![
        routing_state(conn_ok_1, "openai"),
        routing_state(conn_ok_2, "anthropic"),
        routing_state(conn_denied, "openai"),
        routing_state(conn_mismatch, "different-runtime"),
    ]));

    let usecase = make_usecase(
        combo_repo.clone(),
        alias_repo.clone(),
        Some(provider_repo.clone()),
    );

    // Allow physical providers + conn_ok_1, conn_ok_2, conn_mismatch, but NOT conn_denied
    let restrictions = rook_core::ApiKeyRestrictions {
        allowed_models: vec![],
        allowed_providers: vec![
            ProviderId::new("openai"),
            ProviderId::new("anthropic"),
            ProviderId::new(conn_ok_1.to_string()),
            ProviderId::new(conn_ok_2.to_string()),
            ProviderId::new(conn_mismatch.to_string()),
        ],
        spending_budget: None,
    };

    let visible = usecase.visible_combo_aliases(&restrictions).await;

    assert_eq!(
        visible,
        vec![ModelId::new("rook/alpha"), ModelId::new("rook/omega")]
    );
    assert_eq!(alias_repo.list_calls.load(Ordering::SeqCst), 1);
    assert_eq!(combo_repo.find_calls.load(Ordering::SeqCst), 0);
    assert_eq!(combo_repo.find_many_calls.load(Ordering::SeqCst), 1);
    assert_eq!(provider_repo.batch_calls.load(Ordering::SeqCst), 1);

    // conn_denied was rejected in-memory before querying provider routing state,
    // and shared conn_ok_1 was deduplicated.
    let seen = provider_repo.seen_targets.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert!(!seen.contains(&ProviderId::new(conn_denied.to_string())));
}

#[tokio::test]
async fn visible_combo_aliases_chunks_routing_state_calls_at_max_target_ids() {
    let total_connections = rook_core::MAX_PROVIDER_ROUTING_STATE_TARGET_IDS + 5;
    let mut combos = Vec::with_capacity(total_connections);
    let mut aliases = Vec::with_capacity(total_connections);
    let mut states = Vec::with_capacity(total_connections);

    for idx in 0..total_connections {
        let conn_id = ConnectionId::new();
        let combo = Combo::new(
            format!("combo-{idx:05}"),
            ComboStrategy::Priority,
            vec![ComboStep {
                provider_id: ProviderId::new("openai"),
                model: ModelId::new("gpt-4o"),
                connection_id: Some(conn_id),
                priority: 1,
            }],
        );
        aliases.push(ComboAlias {
            alias: ModelId::new(format!("rook/combo-{idx:05}")),
            combo_id: combo.id,
            created_at: Utc::now(),
        });
        combos.push(combo);
        states.push(routing_state(conn_id, "openai"));
    }

    let combo_repo = Arc::new(CountingComboRepo::new(combos));
    let alias_repo = Arc::new(CountingComboAliasRepo::new(aliases));
    let provider_repo = Arc::new(CountingProviderRepo::with_states(states));

    let usecase = make_usecase(
        combo_repo.clone(),
        alias_repo.clone(),
        Some(provider_repo.clone()),
    );

    let visible = usecase
        .visible_combo_aliases(&rook_core::ApiKeyRestrictions::default())
        .await;

    assert_eq!(visible.len(), total_connections);
    assert_eq!(alias_repo.list_calls.load(Ordering::SeqCst), 1);
    assert_eq!(combo_repo.find_calls.load(Ordering::SeqCst), 0);
    assert_eq!(combo_repo.find_many_calls.load(Ordering::SeqCst), 1);
    assert_eq!(provider_repo.batch_calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        *provider_repo.batch_sizes.lock().unwrap(),
        vec![rook_core::MAX_PROVIDER_ROUTING_STATE_TARGET_IDS, 5]
    );
}

#[tokio::test(start_paused = true)]
async fn visible_combo_aliases_keeps_unpinned_and_hides_pinned_on_missing_error_or_timeout() {
    let conn_id = ConnectionId::new();
    let pinned_combo = Combo::new(
        "pinned".to_string(),
        ComboStrategy::Priority,
        vec![ComboStep {
            provider_id: ProviderId::new("openai"),
            model: ModelId::new("gpt-4o"),
            connection_id: Some(conn_id),
            priority: 1,
        }],
    );
    let unpinned_combo = Combo::new(
        "unpinned".to_string(),
        ComboStrategy::Priority,
        vec![ComboStep {
            provider_id: ProviderId::new("openai"),
            model: ModelId::new("gpt-4o"),
            connection_id: None,
            priority: 1,
        }],
    );
    let aliases = vec![
        ComboAlias {
            alias: ModelId::new("rook/pinned"),
            combo_id: pinned_combo.id,
            created_at: Utc::now(),
        },
        ComboAlias {
            alias: ModelId::new("rook/unpinned"),
            combo_id: unpinned_combo.id,
            created_at: Utc::now(),
        },
    ];
    let combos = vec![pinned_combo, unpinned_combo];
    let restrictions = rook_core::ApiKeyRestrictions::default();

    // Case 1: provider_repository is None
    let usecase_none = make_usecase(
        Arc::new(CountingComboRepo::new(combos.clone())),
        Arc::new(CountingComboAliasRepo::new(aliases.clone())),
        None,
    );
    assert_eq!(
        usecase_none.visible_combo_aliases(&restrictions).await,
        vec![ModelId::new("rook/unpinned")]
    );

    // Case 2: provider_repository returns an error
    let usecase_err = make_usecase(
        Arc::new(CountingComboRepo::new(combos.clone())),
        Arc::new(CountingComboAliasRepo::new(aliases.clone())),
        Some(Arc::new(CountingProviderRepo::failing())),
    );
    assert_eq!(
        usecase_err.visible_combo_aliases(&restrictions).await,
        vec![ModelId::new("rook/unpinned")]
    );

    // Case 3: provider_repository times out past ELIGIBILITY_STATE_READ_TIMEOUT
    let usecase_timeout = make_usecase(
        Arc::new(CountingComboRepo::new(combos)),
        Arc::new(CountingComboAliasRepo::new(aliases)),
        Some(Arc::new(CountingProviderRepo::delayed(
            ELIGIBILITY_STATE_READ_TIMEOUT + Duration::from_secs(1),
        ))),
    );
    assert_eq!(
        usecase_timeout.visible_combo_aliases(&restrictions).await,
        vec![ModelId::new("rook/unpinned")]
    );
}

#[tokio::test]
async fn visible_combo_aliases_skips_routing_state_read_when_no_pinned_steps() {
    let unpinned_combo = Combo::new(
        "unpinned".to_string(),
        ComboStrategy::Priority,
        vec![ComboStep {
            provider_id: ProviderId::new("openai"),
            model: ModelId::new("gpt-4o"),
            connection_id: None,
            priority: 1,
        }],
    );
    let alias = ComboAlias {
        alias: ModelId::new("rook/unpinned"),
        combo_id: unpinned_combo.id,
        created_at: Utc::now(),
    };
    let provider_repo = Arc::new(CountingProviderRepo::with_states(vec![]));
    let usecase = make_usecase(
        Arc::new(CountingComboRepo::new(vec![unpinned_combo])),
        Arc::new(CountingComboAliasRepo::new(vec![alias])),
        Some(provider_repo.clone()),
    );

    let visible = usecase
        .visible_combo_aliases(&rook_core::ApiKeyRestrictions::default())
        .await;

    assert_eq!(visible, vec![ModelId::new("rook/unpinned")]);
    assert_eq!(provider_repo.batch_calls.load(Ordering::SeqCst), 0);
}
