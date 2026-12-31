//! Enrichment and geocoding composition from settings (upstream
//! `MemoryClient._create_enrichment_provider` and `_create_geocoder`).
//!
//! A disabled section builds nothing and is not validated, as upstream's
//! factories return `None` first. An enabled one is validated before any
//! provider exists, so a bad setting fails `connect` before it opens a
//! connection.

use std::sync::Arc;
use std::time::Duration;

use muninn_application::enrichment::create_enrichment_provider;
use muninn_core::enrichment::{
    EnrichmentProvider, Geocoder, GeocodingConfig, GeocodingProviderKind,
};
use muninn_core::MemoryError;
use muninn_providers::enrichment::{enrichment_adapters, NominatimGeocoder};

use crate::settings::{EnrichmentSettings, GeocodingSettings};
use crate::{SdkError, SdkResult};

/// Deadline of one geocoding request (upstream `NominatimGeocoder` default).
pub const GEOCODING_TIMEOUT: Duration = Duration::from_secs(10);

/// The provider the `enrichment` settings describe (upstream
/// `create_enrichment_service`): `None` when disabled or `providers`
/// contains `none`; one adapter, cached when `cache_results` is on; or a
/// composite of several, in priority order.
///
/// # Errors
///
/// [`SdkError::Validation`] for an inconsistent configuration (for example
/// `diffbot` without `diffbot_api_key`, which upstream skips with a warning:
/// Muninn fails closed instead), [`SdkError::Configuration`] when an adapter
/// rejects its settings (for example an invalid `language`).
pub fn enrichment_provider_from_settings(
    settings: &EnrichmentSettings,
) -> SdkResult<Option<Arc<dyn EnrichmentProvider>>> {
    let config = settings.core_config();
    if !config.enabled {
        return Ok(None);
    }
    let adapters = enrichment_adapters(&config).map_err(rejected)?;
    create_enrichment_provider(&config, adapters).map_err(rejected)
}

/// The geocoder the `geocoding` settings describe (upstream
/// `create_geocoder`), with the configuration its service needs; `None`
/// when disabled.
///
/// # Errors
///
/// [`SdkError::Validation`] for an inconsistent configuration (`google`
/// without `api_key`), [`SdkError::NotImplemented`] for the `google`
/// provider, which Muninn validates but does not implement (unscheduled).
pub fn geocoder_from_settings(
    settings: &GeocodingSettings,
) -> SdkResult<Option<(GeocodingConfig, Arc<dyn Geocoder>)>> {
    let config = settings.core_config();
    if !config.enabled {
        return Ok(None);
    }
    config.validate()?;
    match config.provider {
        GeocodingProviderKind::Nominatim => {
            let geocoder = NominatimGeocoder::new(
                NominatimGeocoder::DEFAULT_BASE,
                &config.user_agent,
                config.rate_limit_per_second,
                GEOCODING_TIMEOUT,
            )
            .map_err(rejected)?;
            Ok(Some((config, Arc::new(geocoder))))
        }
        GeocodingProviderKind::Google => Err(SdkError::not_implemented(
            "google geocoding provider (geocoding.provider)",
            "unscheduled",
        )),
    }
}

/// An adapter's refusal is a configuration problem, not an embedding one.
fn rejected(error: MemoryError) -> SdkError {
    match error {
        MemoryError::Provider(message) => {
            SdkError::Configuration(format!("configuration rejected: {message}"))
        }
        other => other.into(),
    }
}
