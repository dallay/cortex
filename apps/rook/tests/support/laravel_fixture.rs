use rook::{config::RookConfig, di::RookContainer};

pub async fn build_fixture_container(config: &RookConfig) -> anyhow::Result<RookContainer> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    use encryption_inmemory::AesGcmKeyManager;
    use std::sync::{Arc, OnceLock};

    // Keep the synthetic key stable across container restarts within this test binary.
    static KEY: OnceLock<Arc<AesGcmKeyManager>> = OnceLock::new();
    let key = config.provider_crud.enabled.then(|| {
        KEY.get_or_init(|| {
            let passphrase = uuid::Uuid::new_v4().to_string();
            let salt = URL_SAFE_NO_PAD.encode(uuid::Uuid::new_v4().as_bytes());
            Arc::new(
                AesGcmKeyManager::from_passphrase_and_salt(&passphrase, &salt)
                    .expect("synthetic encryption fixture is valid"),
            )
        })
        .clone()
    });
    RookContainer::build_with_provider_key_manager(config, key).await
}
