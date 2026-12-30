//! Domain catalogs of labelled entity types for zero-shot extraction
//! (agent-memory 0.9.0 `extraction/domain_schemas.py`).
//!
//! Eight ready-made schemas (POLE+O plus seven verticals) name the entity
//! types a domain cares about and describe each one in a sentence; GLiNER2.5
//! reads the description as an annotation guideline. A schema is a catalog,
//! not an ontology: [`DomainSchema::to_ontology`] converts one.

use muninn_core::{MemoryError, MemoryResult};

use crate::convert::DomainSchema;

/// `(name, [(label, description)])`, verbatim from upstream `DOMAIN_SCHEMAS`
/// and in its order.
const DOMAIN_SCHEMAS: &[(&str, &[(&str, &str)])] = &[
    (
        "poleo",
        &[
            (
                "person",
                "A human individual, including their name, alias, or persona",
            ),
            (
                "organization",
                "A company, institution, government agency, or group",
            ),
            (
                "location",
                "A geographic place, address, city, country, or landmark",
            ),
            (
                "event",
                "An incident, meeting, transaction, or notable occurrence",
            ),
            (
                "object",
                "A physical or digital item like a vehicle, device, or document",
            ),
        ],
    ),
    (
        "podcast",
        &[
            (
                "person",
                "A person mentioned in the podcast, including hosts, guests, and people discussed",
            ),
            ("company", "A company, startup, or business organization"),
            ("product", "A product, service, app, or software tool"),
            (
                "concept",
                "A business concept, methodology, framework, or strategy",
            ),
            ("book", "A book, publication, or written work"),
            ("location", "A city, country, region, or specific place"),
            (
                "event",
                "A conference, meeting, milestone, or notable occurrence",
            ),
            ("role", "A job title, position, or professional role"),
            ("metric", "A business metric, KPI, or measurement"),
            (
                "technology",
                "A technology, platform, programming language, or technical tool",
            ),
        ],
    ),
    (
        "news",
        &[
            ("person", "A person mentioned in the news article"),
            ("organization", "A company, government body, or institution"),
            ("location", "A geographic location, city, or country"),
            ("event", "A news event, incident, or occurrence"),
            ("date", "A date, time period, or temporal reference"),
        ],
    ),
    (
        "scientific",
        &[
            ("author", "A researcher or paper author"),
            (
                "institution",
                "A university, research lab, or academic organization",
            ),
            ("method", "A scientific method, algorithm, or technique"),
            ("dataset", "A dataset, corpus, or data collection"),
            ("metric", "A performance metric or evaluation measure"),
            ("concept", "A scientific concept, theory, or term"),
            ("tool", "A software tool, library, or framework"),
        ],
    ),
    (
        "business",
        &[
            ("company", "A business, corporation, or startup"),
            ("person", "A business person, executive, or founder"),
            ("product", "A product, service, or offering"),
            ("industry", "An industry sector or market"),
            (
                "financial_metric",
                "A financial metric, revenue, or valuation",
            ),
            ("location", "A business location, headquarters, or market"),
        ],
    ),
    (
        "entertainment",
        &[
            ("actor", "An actor, actress, or performer"),
            ("director", "A film or TV director"),
            ("film", "A movie, documentary, or film"),
            ("tv_show", "A television series or show"),
            ("character", "A fictional character"),
            ("award", "An award, nomination, or recognition"),
            ("studio", "A production studio or entertainment company"),
            ("genre", "A genre or category of entertainment"),
        ],
    ),
    (
        "medical",
        &[
            ("disease", "A disease, condition, or disorder"),
            ("drug", "A medication, drug, or treatment"),
            ("symptom", "A symptom or clinical sign"),
            ("procedure", "A medical procedure or intervention"),
            ("body_part", "An anatomical structure or body part"),
            ("gene", "A gene, protein, or biomarker"),
            ("organism", "A pathogen, virus, or organism"),
        ],
    ),
    (
        "legal",
        &[
            ("case", "A legal case or lawsuit"),
            ("person", "A party, lawyer, or judge"),
            ("organization", "A law firm, court, or legal entity"),
            ("law", "A law, statute, or regulation"),
            ("court", "A court or judicial body"),
            ("date", "A legal date, filing date, or deadline"),
            ("monetary_amount", "A settlement, fine, or monetary value"),
        ],
    ),
];

/// Default POLE+O labels for GLiNER2.5, lowercase and without descriptions
/// (upstream `DEFAULT_POLEO_LABELS`).
pub const DEFAULT_POLEO_LABELS: &[&str] = &[
    "person",
    "organization",
    "location",
    "event",
    "object",
    "vehicle",
    "phone number",
    "email address",
    "document",
    "device",
    "weapon",
    "address",
    "city",
    "country",
    "company",
    "meeting",
    "transaction",
];

/// Names of the domain schemas, in upstream order (`list_schemas`).
pub fn list_schemas() -> Vec<&'static str> {
    DOMAIN_SCHEMAS.iter().map(|(name, _)| *name).collect()
}

/// A domain schema by name (`get_schema`).
///
/// # Errors
///
/// An invalid-input error naming the available schemas when `name` is
/// unknown.
pub fn get_schema(name: &str) -> MemoryResult<DomainSchema> {
    let (schema_name, entity_types) = DOMAIN_SCHEMAS
        .iter()
        .find(|(schema_name, _)| *schema_name == name)
        .ok_or_else(|| {
            MemoryError::invalid(format!(
                "Unknown schema '{name}'. Available schemas: {}",
                list_schemas().join(", ")
            ))
        })?;
    Ok(DomainSchema {
        name: (*schema_name).to_owned(),
        entity_types: entity_types
            .iter()
            .map(|(label, description)| ((*label).to_owned(), (*description).to_owned()))
            .collect(),
        relation_types: std::collections::HashMap::new(),
    })
}
