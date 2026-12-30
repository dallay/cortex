//! Wikimedia and Diffbot fidelity with agent-memory 0.9.0
//! (`enrichment/wikimedia.py`, `enrichment/diffbot.py`, `enrichment/factory.py`).
//! Every request goes to a local mock server; no test reaches the network.

use std::time::Duration;

use muninn_core::enrichment::{
    ApiKey, EnrichmentConfig, EnrichmentFailure, EnrichmentProvider, EnrichmentProviderKind,
    EnrichmentRelation, EnrichmentStatus,
};
use muninn_providers::enrichment::enrichment_adapters;
use muninn_providers::{DiffbotEnrichment, WikimediaEnrichment};
use serde_json::{json, Value};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn summary(title: &str) -> Value {
    json!({
        "type": "standard",
        "title": title,
        "pageid": 1208,
        "extract": format!("{title} was an English mathematician."),
        "description": "English mathematician (1815-1852)",
        "wikibase_item": "Q7259",
        "coordinates": {"lat": 51.5, "lon": -0.12},
        "thumbnail": {"source": "https://upload.example.invalid/thumb.jpg"},
        "originalimage": {"source": "https://upload.example.invalid/original.jpg"},
        "content_urls": {"desktop": {"page": format!("https://en.wikipedia.org/wiki/{}", title.replace(' ', "_"))}}
    })
}

fn wikimedia(base: &str) -> WikimediaEnrichment {
    WikimediaEnrichment::new(base, "muninn-test/1.0", 0.001, Duration::from_secs(2)).unwrap()
}

fn diffbot(server: &MockServer) -> DiffbotEnrichment {
    DiffbotEnrichment::new(
        &server.uri(),
        "synthetic-diffbot-key",
        0.001,
        Duration::from_secs(2),
    )
    .unwrap()
}

#[tokio::test]
async fn wikimedia_returns_the_extract_as_summary_and_the_page_metadata() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/page/summary/Ada_Lovelace"))
        .respond_with(ResponseTemplate::new(200).set_body_json(summary("Ada Lovelace")))
        .expect(1)
        .mount(&server)
        .await;
    let result = wikimedia(&server.uri())
        .enrich("Ada Lovelace", "PERSON", None, "")
        .await;
    assert_eq!(result.status, EnrichmentStatus::Success);
    assert_eq!(
        result.summary.as_deref(),
        Some("Ada Lovelace was an English mathematician.")
    );
    assert_eq!(result.confidence, 0.9);
    assert_eq!(
        result.source_url.as_deref(),
        Some("https://en.wikipedia.org/wiki/Ada_Lovelace")
    );
    assert_eq!(
        Value::Object(result.metadata),
        json!({
            "title": "Ada Lovelace",
            "pageid": 1208,
            "lang": "en",
            "type": "standard",
            "coordinates": {"lat": 51.5, "lon": -0.12},
            "originalimage": "https://upload.example.invalid/original.jpg",
        })
    );
}

#[tokio::test]
async fn wikimedia_metadata_keeps_absent_page_fields_as_null() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/page/summary/Ada"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"title": "Ada"})))
        .mount(&server)
        .await;
    let result = wikimedia(&server.uri())
        .enrich("Ada", "PERSON", None, "")
        .await;
    assert!(result.has_data(), "metadata alone counts as data");
    assert_eq!(
        Value::Object(result.metadata),
        json!({"title": "Ada", "pageid": null, "lang": "en", "type": null,
               "coordinates": null, "originalimage": null})
    );
}

#[tokio::test]
async fn wikimedia_falls_back_to_search_on_404() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/page/summary/Ada_L"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/w/api.php"))
        .and(query_param("action", "query"))
        .and(query_param("list", "search"))
        .and(query_param("srsearch", "Ada L"))
        .and(query_param("format", "json"))
        .and(query_param("srlimit", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"query": {"search": [{"title": "Ada Lovelace", "pageid": 1208}]}}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/page/summary/Ada_Lovelace"))
        .respond_with(ResponseTemplate::new(200).set_body_json(summary("Ada Lovelace")))
        .expect(1)
        .mount(&server)
        .await;
    let result = wikimedia(&server.uri())
        .enrich("Ada L", "PERSON", None, "")
        .await;
    assert_eq!(result.status, EnrichmentStatus::Success);
    assert_eq!(
        result.confidence, 0.7,
        "the hit's title differs from the name"
    );
    assert_eq!(result.entity_name, "Ada L");
    assert_eq!(
        result.summary.as_deref(),
        Some("Ada Lovelace was an English mathematician.")
    );
}

#[tokio::test]
async fn wikimedia_search_adds_the_context_and_reports_no_hits_as_not_found() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/page/summary/Nobody"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/w/api.php"))
        .and(query_param("srsearch", "Nobody fictional person"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"query": {"search": []}})))
        .expect(1)
        .mount(&server)
        .await;
    let result = wikimedia(&server.uri())
        .enrich("Nobody", "PERSON", Some("fictional person"), "")
        .await;
    assert_eq!(result.status, EnrichmentStatus::NotFound);
    assert_eq!(result.failure, None);
}

#[tokio::test]
async fn wikimedia_search_on_the_rest_root_targets_the_action_api() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/rest_v1/page/summary/Nobody"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/w/api.php"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"query": {"search": []}})))
        .expect(1)
        .mount(&server)
        .await;
    let result = wikimedia(&format!("{}/api/rest_v1", server.uri()))
        .enrich("Nobody", "PERSON", None, "")
        .await;
    assert_eq!(result.status, EnrichmentStatus::NotFound);
}

#[tokio::test]
async fn wikimedia_reports_rate_limits_on_summary_and_search() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/page/summary/Ada"))
        .respond_with(ResponseTemplate::new(429))
        .mount(&server)
        .await;
    let result = wikimedia(&server.uri())
        .enrich("Ada", "PERSON", None, "")
        .await;
    assert_eq!(result.status, EnrichmentStatus::RateLimited);
    assert_eq!(result.failure, Some(EnrichmentFailure::RateLimited));

    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/page/summary/Ada"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/w/api.php"))
        .respond_with(ResponseTemplate::new(429))
        .mount(&server)
        .await;
    let result = wikimedia(&server.uri())
        .enrich("Ada", "PERSON", None, "")
        .await;
    assert_eq!(result.status, EnrichmentStatus::RateLimited);
}

#[tokio::test]
async fn wikimedia_honors_a_per_call_language() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/fr/page/summary/Ada_Lovelace"))
        .respond_with(ResponseTemplate::new(200).set_body_json(summary("Ada Lovelace")))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/de/page/summary/Ada_Lovelace"))
        .respond_with(ResponseTemplate::new(200).set_body_json(summary("Ada Lovelace")))
        .expect(1)
        .mount(&server)
        .await;
    let provider = wikimedia(&format!("{}/{{lang}}", server.uri()))
        .with_language("de")
        .unwrap();
    let french = provider.enrich("Ada Lovelace", "PERSON", None, "fr").await;
    assert_eq!(french.metadata["lang"], json!("fr"));
    let default = provider.enrich("Ada Lovelace", "PERSON", None, "").await;
    assert_eq!(default.metadata["lang"], json!("de"));
    let invalid = provider
        .enrich("Ada Lovelace", "PERSON", None, "../evil")
        .await;
    assert_eq!(invalid.status, EnrichmentStatus::Error);
    assert!(wikimedia(&server.uri()).with_language("e n").is_err());
}

#[test]
fn providers_expose_their_supported_types() {
    let wikimedia = wikimedia("https://en.wikipedia.org/api/rest_v1");
    assert_eq!(
        wikimedia.supported_entity_types(),
        [
            "PERSON",
            "ORGANIZATION",
            "LOCATION",
            "EVENT",
            "OBJECT",
            "CONCEPT"
        ]
    );
    let diffbot = DiffbotEnrichment::new(
        DiffbotEnrichment::DEFAULT_BASE,
        "synthetic-diffbot-key",
        0.2,
        Duration::from_secs(1),
    )
    .unwrap();
    assert_eq!(
        diffbot.supported_entity_types(),
        ["PERSON", "ORGANIZATION", "LOCATION", "OBJECT", "EVENT"]
    );
}

#[tokio::test]
async fn diffbot_returns_images_relations_source_and_person_metadata() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/dql"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [{
            "diffbotUri": "http://diffbot.com/entity/P1",
            "name": "Ada Lovelace",
            "summary": "English mathematician",
            "image": "https://img.example.invalid/a.jpg",
            "images": ["https://img.example.invalid/b.jpg"],
            "importance": null,
            "origin": "https://origin.example.invalid/ada",
            "homepageUri": "https://home.example.invalid",
            "types": ["Person"],
            "nbIncomingEdges": 42,
            "birthDate": {"str": "d1815-12-10"},
            "gender": {"normalizedValue": "Female"},
            "nationalities": [{"name": "United Kingdom"}],
            "deathDate": null,
            "employers": [{"name": "Analytical Engine Co", "diffbotUri": "http://diffbot.com/entity/O1"}],
            "spouses": [{"name": "William King"}, "not an object"],
            "parent": {"name": "Ignored, not a list"},
            "foundingDate": "ignored for people"
        }]})))
        .mount(&server)
        .await;
    let result = diffbot(&server)
        .enrich("Ada Lovelace", "PERSON", None, "")
        .await;
    assert_eq!(result.status, EnrichmentStatus::Success);
    assert_eq!(result.confidence, 0.5, "a null importance counts as zero");
    assert_eq!(result.description.as_deref(), Some("English mathematician"));
    assert_eq!(
        result.images,
        [
            "https://img.example.invalid/a.jpg",
            "https://img.example.invalid/b.jpg"
        ]
    );
    assert_eq!(
        result.image_url.as_deref(),
        Some("https://img.example.invalid/a.jpg")
    );
    assert_eq!(
        result.source_url.as_deref(),
        Some("https://origin.example.invalid/ada")
    );
    assert_eq!(
        result.related_entities,
        [
            EnrichmentRelation {
                name: Some("Analytical Engine Co".into()),
                relation: "employers".into(),
                diffbot_uri: Some("http://diffbot.com/entity/O1".into()),
            },
            EnrichmentRelation {
                name: Some("William King".into()),
                relation: "spouses".into(),
                diffbot_uri: None,
            },
        ]
    );
    assert_eq!(
        Value::Object(result.metadata),
        json!({
            "types": ["Person"],
            "importance": 0,
            "nbIncomingEdges": 42,
            "birthDate": {"str": "d1815-12-10"},
            "gender": {"normalizedValue": "Female"},
            "nationalities": [{"name": "United Kingdom"}],
            "educations": [],
            "employments": [],
        })
    );
}

#[tokio::test]
async fn diffbot_reads_organization_and_location_metadata() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/dql"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [{
            "description": "Search company",
            "importance": 80,
            "homepageUri": "https://home.example.invalid",
            "foundingDate": {"str": "d1998-09-04"},
            "nbEmployees": 1000,
            "isPublic": true,
            "industries": ["Internet"],
            "country": "ignored for organizations"
        }]})))
        .mount(&server)
        .await;
    let result = diffbot(&server)
        .enrich("Acme", "ORGANIZATION", None, "")
        .await;
    assert!((result.confidence - 1.0).abs() < 1e-9, "capped at 1.0");
    assert_eq!(
        result.source_url.as_deref(),
        Some("https://home.example.invalid")
    );
    assert_eq!(
        Value::Object(result.metadata),
        json!({
            "types": [],
            "importance": 80,
            "foundingDate": {"str": "d1998-09-04"},
            "nbEmployees": 1000,
            "industries": ["Internet"],
            "categories": [],
            "isPublic": true,
        })
    );

    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/dql"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [{
            "summary": "Capital of France",
            "importance": 20,
            "country": {"name": "France"},
            "latitude": 48.85,
            "longitude": 2.35,
            "population": 2100000
        }]})))
        .mount(&server)
        .await;
    let result = diffbot(&server).enrich("Paris", "LOCATION", None, "").await;
    assert!((result.confidence - 0.7).abs() < 1e-9);
    assert_eq!(
        Value::Object(result.metadata),
        json!({
            "types": [],
            "importance": 20,
            "country": {"name": "France"},
            "latitude": 48.85,
            "longitude": 2.35,
            "population": 2100000,
        })
    );
}

// --- enrichment_adapters (`create_enrichment_service` provider half) ---

#[test]
fn the_adapter_factory_builds_selected_providers_in_order() {
    let config = EnrichmentConfig {
        enabled: true,
        providers: vec![
            EnrichmentProviderKind::Diffbot,
            EnrichmentProviderKind::Wikimedia,
        ],
        diffbot_api_key: ApiKey::new("synthetic-key"),
        ..EnrichmentConfig::default()
    };
    let adapters = enrichment_adapters(&config).unwrap();
    let names: Vec<&str> = adapters.iter().map(|adapter| adapter.name()).collect();
    assert_eq!(names, ["diffbot", "wikimedia"]);

    assert!(enrichment_adapters(&EnrichmentConfig::default())
        .unwrap()
        .is_empty());
    let none = EnrichmentConfig {
        enabled: true,
        providers: vec![EnrichmentProviderKind::None],
        ..EnrichmentConfig::default()
    };
    assert!(enrichment_adapters(&none).unwrap().is_empty());
}

/// Deliberate deviation: Diffbot without a key fails closed.
#[test]
fn the_adapter_factory_refuses_diffbot_without_a_key() {
    let config = EnrichmentConfig {
        enabled: true,
        providers: vec![EnrichmentProviderKind::Diffbot],
        ..EnrichmentConfig::default()
    };
    let error = enrichment_adapters(&config).err().unwrap().to_string();
    assert!(error.contains("diffbot_api_key is required"), "{error}");
    let invalid_language = EnrichmentConfig {
        enabled: true,
        language: "../x".into(),
        ..EnrichmentConfig::default()
    };
    assert!(enrichment_adapters(&invalid_language).is_err());
}
