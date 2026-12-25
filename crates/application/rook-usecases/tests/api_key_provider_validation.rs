// Integration tests for API key provider validation against the provider registry.
// Tests the ManageApiKeys::validate_providers logic at create/update time.

use std::sync::Arc;

use rook_core::{ApiKeyScope, ApiKeyTier, ProviderId, ProviderRegistryPort};
use rook_usecases::{CreateApiKeyRequest, ManageApiKeys, UpdateApiKeyRequest};

// --- Fake provider registry ---

struct FakeProviderRegistry {
    providers: Vec<ProviderId>,
}

impl FakeProviderRegistry {
    fn with_providers(providers: Vec<&str>) -> Self {
        Self {
            providers: providers.into_iter().map(ProviderId::new).collect(),
        }
    }

    fn empty() -> Self {
        Self { providers: vec![] }
    }
}

impl ProviderRegistryPort for FakeProviderRegistry {
    fn providers(&self) -> Vec<ProviderId> {
        self.providers.clone()
    }

    fn get(&self, _id: &ProviderId) -> Option<Arc<dyn rook_core::ProviderPort>> {
        None
    }

    fn replace_all(
        &self,
        _providers: Vec<Arc<dyn rook_core::ProviderPort>>,
    ) -> Result<(), rook_core::RegistryError> {
        Ok(())
    }

    fn upsert(
        &self,
        _provider: Arc<dyn rook_core::ProviderPort>,
    ) -> Result<(), rook_core::RegistryError> {
        Ok(())
    }

    fn remove(&self, _id: &ProviderId) -> Result<(), rook_core::RegistryError> {
        Ok(())
    }
}

// --- Shared setup helpers (dedupe Sonar-flagged copy-paste) ---

/// Build a `ManageApiKeys` usecase backed by in-memory fakes.
/// `providers` are the provider IDs the fake registry advertises.
fn test_usecase(providers: Vec<&str>) -> ManageApiKeys {
    let repo = Arc::new(cortex_test_support::FakeApiKeyRepository::default());
    let registry = Arc::new(FakeProviderRegistry::with_providers(providers));
    ManageApiKeys::new(repo, "test-secret", registry)
}

/// Build a create-key request with the standard test scope/tier.
/// `providers` become the `allowed_providers` list.
fn create_request(label: &str, providers: Vec<&str>) -> CreateApiKeyRequest {
    CreateApiKeyRequest {
        label: label.to_string(),
        scopes: vec![ApiKeyScope::parse("chat:read").unwrap()],
        tier: ApiKeyTier::Free,
        expires_at: None,
        allowed_models: vec![],
        allowed_providers: providers.into_iter().map(ProviderId::new).collect(),
        spending_budget: None,
    }
}

// --- Test Cases ---

#[tokio::test]
async fn create_with_unknown_provider_filters_stale_providers() {
    let usecase = test_usecase(vec!["openai"]);

    // "fake-provider" does not exist in registry - should be silently filtered
    let request = create_request("Test Key", vec!["openai", "fake-provider"]);

    let result = usecase.create(request).await;
    // Should succeed - unknown providers are filtered, not rejected
    assert!(result.is_ok());
    let (record, _) = result.unwrap();
    // Only "openai" remains; "fake-provider" was filtered out
    assert_eq!(record.allowed_providers.len(), 1);
    assert_eq!(record.allowed_providers[0].as_str(), "openai");
}

#[tokio::test]
async fn update_with_unknown_provider_filters_stale_providers() {
    let repo = Arc::new(cortex_test_support::FakeApiKeyRepository::default());
    let registry = Arc::new(FakeProviderRegistry::with_providers(vec!["openai"]));
    let usecase = ManageApiKeys::new(repo.clone(), "test-secret", registry);

    // Create a key first
    let create_req = CreateApiKeyRequest {
        label: "Test Key".to_string(),
        scopes: vec![ApiKeyScope::parse("chat:read").unwrap()],
        tier: ApiKeyTier::Free,
        expires_at: None,
        allowed_models: vec![],
        allowed_providers: vec![],
        spending_budget: None,
    };
    let (record, _) = usecase.create(create_req).await.unwrap();

    // Update with unknown provider - should be silently filtered
    let update_req = UpdateApiKeyRequest {
        label: None,
        scopes: None,
        tier: None,
        is_active: None,
        expires_at: None,
        allowed_models: None,
        allowed_providers: Some(vec![ProviderId::new("unknown-provider")]),
        spending_budget: None,
    };

    let result = usecase.update(&record.id, update_req).await;
    // Should succeed - unknown providers are filtered, not rejected
    assert!(result.is_ok());
    let updated = result.unwrap();
    // "unknown-provider" was filtered out, leaving empty list (unrestricted)
    assert!(updated.allowed_providers.is_empty());
}

#[tokio::test]
async fn create_with_empty_allowed_providers_passes() {
    let repo = Arc::new(cortex_test_support::FakeApiKeyRepository::default());
    let registry = Arc::new(FakeProviderRegistry::with_providers(vec!["openai"]));
    let usecase = ManageApiKeys::new(repo, "test-secret", registry);

    let request = CreateApiKeyRequest {
        label: "Unrestricted Key".to_string(),
        scopes: vec![ApiKeyScope::parse("chat:read").unwrap()],
        tier: ApiKeyTier::Free,
        expires_at: None,
        allowed_models: vec![],
        allowed_providers: vec![], // Empty = unrestricted
        spending_budget: None,
    };

    let result = usecase.create(request).await;
    assert!(result.is_ok());
    let (record, _) = result.unwrap();
    assert!(record.allowed_providers.is_empty());
}

#[tokio::test]
async fn create_when_registry_is_empty_filters_all_providers() {
    let repo = Arc::new(cortex_test_support::FakeApiKeyRepository::default());
    let registry = Arc::new(FakeProviderRegistry::empty()); // No providers in registry
    let usecase = ManageApiKeys::new(repo, "test-secret", registry);

    let request = CreateApiKeyRequest {
        label: "Test Key".to_string(),
        scopes: vec![ApiKeyScope::parse("chat:read").unwrap()],
        tier: ApiKeyTier::Free,
        expires_at: None,
        allowed_models: vec![],
        // "openai" does not exist in empty registry - should be silently filtered
        allowed_providers: vec![ProviderId::new("openai")],
        spending_budget: None,
    };

    let result = usecase.create(request).await;
    // Should succeed - unknown providers are filtered, resulting in unrestricted key
    assert!(result.is_ok());
    let (record, _) = result.unwrap();
    // All providers filtered out, so unrestricted
    assert!(record.allowed_providers.is_empty());
}

#[tokio::test]
async fn update_with_empty_allowed_providers_clears_restriction() {
    let repo = Arc::new(cortex_test_support::FakeApiKeyRepository::default());
    let registry = Arc::new(FakeProviderRegistry::with_providers(vec![
        "openai",
        "anthropic",
    ]));
    let usecase = ManageApiKeys::new(repo.clone(), "test-secret", registry);

    // Create a key with restrictions
    let create_req = CreateApiKeyRequest {
        label: "Restricted Key".to_string(),
        scopes: vec![ApiKeyScope::parse("chat:read").unwrap()],
        tier: ApiKeyTier::Free,
        expires_at: None,
        allowed_models: vec![],
        allowed_providers: vec![ProviderId::new("openai")],
        spending_budget: None,
    };
    let (record, _) = usecase.create(create_req).await.unwrap();
    assert_eq!(record.allowed_providers.len(), 1);

    // Update with empty providers (clear restriction)
    let update_req = UpdateApiKeyRequest {
        label: None,
        scopes: None,
        tier: None,
        is_active: None,
        expires_at: None,
        allowed_models: None,
        allowed_providers: Some(vec![]),
        spending_budget: None,
    };

    let updated = usecase.update(&record.id, update_req).await.unwrap();
    assert!(updated.allowed_providers.is_empty());
}

// --- Exclusive-pin providers (Sign in with ChatGPT, ADR-0002) ---

const SIWC: &str = "chatgpt-siwc:0b6f0c1e-7c3a-4f5e-9d2a-1a2b3c4d5e01";

fn update_providers(providers: Vec<&str>) -> UpdateApiKeyRequest {
    UpdateApiKeyRequest {
        label: None,
        scopes: None,
        tier: None,
        is_active: None,
        expires_at: None,
        allowed_models: None,
        allowed_providers: Some(providers.into_iter().map(ProviderId::new).collect()),
        spending_budget: None,
    }
}

fn is_validation<T>(result: &Result<T, rook_usecases::ManageApiKeysError>) -> bool {
    matches!(
        result,
        Err(rook_usecases::ManageApiKeysError::Validation(_))
    )
}

#[tokio::test]
async fn exclusive_pin_provider_is_never_mixed_or_narrowed() {
    let usecase = test_usecase(vec![SIWC, "openai"]);
    for providers in [
        vec![SIWC, "openai"],
        vec!["openai", SIWC],
        // An unregistered companion must not be dropped, leaving an exclusive pin.
        vec![SIWC, "not-registered"],
    ] {
        let result = usecase
            .create(create_request("Mixed", providers.clone()))
            .await;
        assert!(is_validation(&result), "{providers:?} must be rejected");
    }
}

#[tokio::test]
async fn unregistered_exclusive_pin_provider_is_rejected_not_made_unrestricted() {
    let usecase = test_usecase(vec!["openai"]);
    let result = usecase.create(create_request("Pinned", vec![SIWC])).await;
    assert!(
        is_validation(&result),
        "must not become an empty (unrestricted) list"
    );
}

#[tokio::test]
async fn exclusive_pin_updates_are_validated_without_side_effects() {
    let repo = Arc::new(cortex_test_support::FakeApiKeyRepository::default());
    let registry = Arc::new(FakeProviderRegistry::with_providers(vec![SIWC, "openai"]));
    let usecase = ManageApiKeys::new(repo, "test-secret", registry);
    let (record, _) = usecase
        .create(create_request("Pinned", vec![SIWC]))
        .await
        .expect("an exclusive pin to a registered provider is valid");
    assert_eq!(record.allowed_providers, vec![ProviderId::new(SIWC)]);

    for providers in [vec![SIWC, "openai"], vec![SIWC, "not-registered"]] {
        let result = usecase
            .update(&record.id, update_providers(providers))
            .await;
        assert!(is_validation(&result));
    }
    // A rejected update leaves the stored pin unchanged.
    let unchanged = usecase
        .update(
            &record.id,
            UpdateApiKeyRequest {
                allowed_providers: None,
                ..update_providers(vec![])
            },
        )
        .await
        .unwrap();
    assert_eq!(unchanged.allowed_providers, vec![ProviderId::new(SIWC)]);
}

#[tokio::test]
async fn updating_to_an_unregistered_exclusive_pin_is_rejected() {
    let repo = Arc::new(cortex_test_support::FakeApiKeyRepository::default());
    let registry = Arc::new(FakeProviderRegistry::with_providers(vec!["openai"]));
    let usecase = ManageApiKeys::new(repo, "test-secret", registry);
    let (record, _) = usecase
        .create(create_request("Restricted", vec!["openai"]))
        .await
        .unwrap();
    let result = usecase
        .update(&record.id, update_providers(vec![SIWC]))
        .await;
    assert!(is_validation(&result), "must not clear the restriction");
}

/// Registry whose `providers()` snapshots advance per call (the last one
/// repeats), modelling an account change between two registry reads.
struct SequencedRegistry {
    snapshots: std::sync::Mutex<Vec<Vec<ProviderId>>>,
}

impl SequencedRegistry {
    fn new(snapshots: Vec<Vec<&str>>) -> Self {
        Self {
            snapshots: std::sync::Mutex::new(
                snapshots
                    .into_iter()
                    .map(|ids| ids.into_iter().map(ProviderId::new).collect())
                    .collect(),
            ),
        }
    }

    fn set(&self, providers: Vec<&str>) {
        *self.snapshots.lock().unwrap() =
            vec![providers.into_iter().map(ProviderId::new).collect()];
    }
}

impl ProviderRegistryPort for SequencedRegistry {
    fn providers(&self) -> Vec<ProviderId> {
        let mut snapshots = self.snapshots.lock().unwrap();
        if snapshots.len() > 1 {
            snapshots.remove(0)
        } else {
            snapshots[0].clone()
        }
    }

    fn get(&self, _id: &ProviderId) -> Option<Arc<dyn rook_core::ProviderPort>> {
        None
    }

    fn replace_all(
        &self,
        _providers: Vec<Arc<dyn rook_core::ProviderPort>>,
    ) -> Result<(), rook_core::RegistryError> {
        Ok(())
    }

    fn upsert(
        &self,
        _provider: Arc<dyn rook_core::ProviderPort>,
    ) -> Result<(), rook_core::RegistryError> {
        Ok(())
    }

    fn remove(&self, _id: &ProviderId) -> Result<(), rook_core::RegistryError> {
        Ok(())
    }
}

#[tokio::test]
async fn create_keeps_the_validated_siwc_pin_when_the_account_vanishes_mid_request() {
    let repo = Arc::new(cortex_test_support::FakeApiKeyRepository::default());
    // The SIWC account is present for the first registry read only.
    let registry = Arc::new(SequencedRegistry::new(vec![vec![SIWC], vec![]]));
    let usecase = ManageApiKeys::new(repo, "test-secret", registry);
    let result = usecase.create(create_request("Pinned", vec![SIWC])).await;
    match result {
        Ok((record, _)) => assert_eq!(
            record.allowed_providers,
            vec![ProviderId::new(SIWC)],
            "a validated SIWC pin must never widen to an unrestricted key"
        ),
        Err(error) => assert!(
            matches!(error, rook_usecases::ManageApiKeysError::Validation(_)),
            "unexpected error: {error}"
        ),
    }
}

#[tokio::test]
async fn update_keeps_the_validated_siwc_pin_when_the_account_vanishes_mid_request() {
    let repo = Arc::new(cortex_test_support::FakeApiKeyRepository::default());
    let registry = Arc::new(SequencedRegistry::new(vec![vec!["openai"]]));
    let usecase = ManageApiKeys::new(repo, "test-secret", registry.clone());
    let (record, _) = usecase
        .create(create_request("Restricted", vec!["openai"]))
        .await
        .unwrap();
    // The SIWC account is present for the next registry read only.
    *registry.snapshots.lock().unwrap() = vec![vec![ProviderId::new(SIWC)], vec![]];
    let result = usecase
        .update(&record.id, update_providers(vec![SIWC]))
        .await;
    match result {
        Ok(updated) => assert_eq!(
            updated.allowed_providers,
            vec![ProviderId::new(SIWC)],
            "a validated SIWC pin must never widen to an unrestricted key"
        ),
        Err(error) => assert!(
            matches!(error, rook_usecases::ManageApiKeysError::Validation(_)),
            "unexpected error: {error}"
        ),
    }
}

#[tokio::test]
async fn unknown_or_mixed_siwc_pins_are_denied() {
    const OTHER_SIWC: &str = "chatgpt-siwc:0b6f0c1e-7c3a-4f5e-9d2a-1a2b3c4d5e02";
    let usecase = test_usecase(vec![SIWC, OTHER_SIWC, "openai"]);
    for providers in [
        vec![SIWC, OTHER_SIWC],
        vec!["chatgpt-siwc:0b6f0c1e-7c3a-4f5e-9d2a-1a2b3c4d5eff"],
        vec!["openai", OTHER_SIWC],
    ] {
        let result = usecase
            .create(create_request("Pinned", providers.clone()))
            .await;
        assert!(is_validation(&result), "{providers:?} must be rejected");
    }
}

#[tokio::test]
async fn an_old_pinned_key_whose_siwc_account_vanished_fails_closed() {
    let repo = Arc::new(cortex_test_support::FakeApiKeyRepository::default());
    let registry = Arc::new(SequencedRegistry::new(vec![vec![SIWC, "openai"]]));
    let usecase = ManageApiKeys::new(repo, "test-secret", registry.clone());
    let (record, _) = usecase
        .create(create_request("Pinned", vec![SIWC]))
        .await
        .unwrap();

    registry.set(vec!["openai"]);

    // An unrelated edit keeps the stored pin; it is never filtered to empty.
    let relabelled = usecase
        .update(
            &record.id,
            UpdateApiKeyRequest {
                label: Some("Renamed".into()),
                allowed_providers: None,
                ..update_providers(vec![])
            },
        )
        .await
        .unwrap();
    assert_eq!(relabelled.allowed_providers, vec![ProviderId::new(SIWC)]);
    // Re-submitting the vanished pin is rejected, not widened.
    let resubmitted = usecase
        .update(&record.id, update_providers(vec![SIWC]))
        .await;
    assert!(is_validation(&resubmitted));
    // The stored pin still denies every other provider at dispatch time.
    let restrictions = rook_core::ApiKeyRestrictions {
        allowed_providers: relabelled.allowed_providers.clone(),
        ..Default::default()
    };
    assert!(!restrictions.permits_provider(&ProviderId::new("openai")));
    assert_eq!(restrictions.exclusive_pin(), Some(&ProviderId::new(SIWC)));
}

#[tokio::test]
async fn registry_subset_match_passes() {
    let usecase = test_usecase(vec!["openai", "anthropic", "gemini"]);

    let request = create_request("Subset Key", vec!["openai", "anthropic"]);

    let result = usecase.create(request).await;
    assert!(result.is_ok());
    let (record, _) = result.unwrap();
    assert_eq!(record.allowed_providers.len(), 2);
}
