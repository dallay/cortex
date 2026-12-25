use super::*;
use crate::{
    ApiKeyRestrictions, CompletionRequest, Message, MessageContent, RequestMetadata, Role,
};
use shared_kernel::{ModelId, ProviderId, RequestId};

const REG_A: &str = "0b6f0c1e-7c3a-4f5e-9d2a-1a2b3c4d5e6f";
const REG_B: &str = "5d7c9e11-2f4a-4b6c-8d0e-aa11bb22cc33";
const HOST: &str = "urn:uuid:11111111-2222-4333-8444-555555555555";
const CANARY_ACCESS: &str = "synthetic-access-canary-7f3e";
const CANARY_REFRESH: &str = "synthetic-refresh-canary-91ab";
const CANARY_ID: &str = "synthetic-idtoken-canary-c0de";

fn credentials() -> SiwcCredentials {
    SiwcCredentials {
        client_id: "issued-client-synthetic".into(),
        access_token: CANARY_ACCESS.into(),
        refresh_token: CANARY_REFRESH.into(),
        id_token: Some(CANARY_ID.into()),
        expires_at: 2_000,
        granted_scopes: SIWC_REQUESTED_SCOPES
            .split_whitespace()
            .map(str::to_owned)
            .collect(),
        issuer: "https://auth.openai.com".into(),
        account_sub: "sub-synthetic".into(),
        email: Some("same@example.test".into()),
        authorized_host_id: HostId::parse(HOST).unwrap(),
    }
}

#[test]
fn returning_sign_in_must_match_issuer_subject_and_issued_client() {
    let original = credentials();
    let mut renewed = credentials();
    renewed.access_token = "other".into();
    renewed.email = Some("changed-display@example.test".into());
    assert!(
        original.same_identity(&renewed),
        "token rotation keeps identity"
    );

    for mutate in [
        |c: &mut SiwcCredentials| c.issuer = "https://evil.example".into(),
        |c: &mut SiwcCredentials| c.account_sub = "other-sub".into(),
        |c: &mut SiwcCredentials| c.client_id = "other-client".into(),
    ] {
        let mut changed = credentials();
        mutate(&mut changed);
        assert!(!original.same_identity(&changed));
    }
}

fn request(messages: Vec<Message>) -> CompletionRequest {
    CompletionRequest {
        id: RequestId::new(),
        model: ModelId::new("synthetic-model"),
        messages,
        stream: true,
        max_tokens: None,
        temperature: None,
        tools: None,
        tool_choice: None,
        metadata: RequestMetadata {
            origin: SIWC_REQUEST_ORIGIN.into(),
            cacheable: false,
            priority: 0,
            api_key_id: None,
            requested_tier: None,
            combo_id: None,
        },
        restrictions: ApiKeyRestrictions::default(),
    }
}

fn text(role: Role, value: &str) -> Message {
    Message {
        role,
        content: MessageContent::Text(value.into()),
        tool_calls: Vec::new(),
    }
}

#[test]
fn registration_ids_must_be_canonical_lowercase_uuids() {
    assert!(RegistrationId::parse(REG_A).is_ok());
    assert!(RegistrationId::parse(&REG_A.to_uppercase()).is_err());
    assert!(RegistrationId::parse("../etc/passwd").is_err());
    assert!(RegistrationId::parse("").is_err());
    assert!(RegistrationId::parse(&format!("{REG_A}x")).is_err());
}

#[test]
fn host_ids_use_the_documented_uuid_urn_format() {
    assert!(HostId::parse(HOST).is_ok());
    assert!(HostId::parse("11111111-2222-4333-8444-555555555555").is_err());
    assert!(HostId::parse("urn:uuid:not-a-uuid").is_err());
    let fresh = HostId::generate();
    assert!(HostId::parse(fresh.as_str()).is_ok());
    assert_ne!(fresh, HostId::generate());
}

#[test]
fn provider_ids_round_trip_through_the_reserved_namespace() {
    let id = RegistrationId::parse(REG_A).unwrap();
    let provider = siwc_provider_id(&id);
    assert_eq!(provider.as_str(), format!("chatgpt-siwc:{REG_A}"));
    assert!(is_siwc_provider_id(provider.as_str()));
    assert_eq!(registration_from_provider_id(provider.as_str()), Some(id));
    assert!(!is_siwc_provider_id("openai"));
    assert!(!is_siwc_provider_id("codex:abc"));
    assert_eq!(registration_from_provider_id("chatgpt-siwc:../x"), None);
}

#[test]
fn siwc_providers_require_an_exclusive_single_provider_pin() {
    let a = siwc_provider_id(&RegistrationId::parse(REG_A).unwrap());
    let b = siwc_provider_id(&RegistrationId::parse(REG_B).unwrap());
    let openai = ProviderId::new("openai");

    let unrestricted = ApiKeyRestrictions::default();
    assert!(unrestricted.permits_provider(&openai));
    assert!(!unrestricted.permits_provider(&a), "SIWC is never global");

    let pinned = ApiKeyRestrictions {
        allowed_providers: vec![a.clone()],
        ..Default::default()
    };
    assert!(pinned.permits_provider(&a));
    assert!(!pinned.permits_provider(&b), "account B is not account A");
    assert!(!pinned.permits_provider(&openai), "no API-key fallback");

    let shared = ApiKeyRestrictions {
        allowed_providers: vec![a.clone(), openai.clone()],
        ..Default::default()
    };
    assert!(!shared.permits_provider(&a), "SIWC cannot join a pool");
    assert!(shared.permits_provider(&openai));
}

#[test]
fn exclusive_pin_is_reported_only_for_a_single_pinned_siwc_provider() {
    let a = siwc_provider_id(&RegistrationId::parse(REG_A).unwrap());
    let openai = ProviderId::new("openai");
    let with = |allowed: Vec<ProviderId>| ApiKeyRestrictions {
        allowed_providers: allowed,
        ..Default::default()
    };
    assert_eq!(with(vec![a.clone()]).exclusive_pin(), Some(&a));
    assert_eq!(with(vec![]).exclusive_pin(), None);
    assert_eq!(with(vec![openai.clone()]).exclusive_pin(), None);
    assert_eq!(with(vec![a, openai]).exclusive_pin(), None);
}

#[test]
fn credential_debug_output_never_contains_token_material() {
    let rendered = format!("{:?}", credentials());
    for canary in [CANARY_ACCESS, CANARY_REFRESH, CANARY_ID] {
        assert!(!rendered.contains(canary), "{canary} leaked in Debug");
    }
}

#[test]
fn credentials_require_every_plan_use_scope() {
    assert!(credentials().validate().is_ok());
    for scope in SIWC_REQUIRED_SCOPES {
        let mut creds = credentials();
        creds.granted_scopes.retain(|granted| granted != scope);
        assert!(creds.validate().is_err(), "missing {scope} accepted");
    }
    let mut creds = credentials();
    creds.client_id = SIWC_INITIAL_CLIENT_ID.into();
    assert!(
        creds.validate().is_err(),
        "registration client is not issued"
    );
    let mut creds = credentials();
    creds.refresh_token = " ".into();
    assert!(creds.validate().is_err());
    let mut creds = credentials();
    creds.issuer = String::new();
    assert!(creds.validate().is_err(), "issuer is part of the identity");
}

#[test]
fn refresh_is_required_one_minute_before_expiry() {
    let creds = credentials();
    assert!(!creds.needs_refresh(1_939));
    assert!(creds.needs_refresh(1_940));
    assert!(creds.needs_refresh(5_000));
}

#[test]
fn bundles_round_trip_and_keep_the_authorizing_host_only_as_metadata() {
    let registration = RegistrationId::parse(REG_A).unwrap();
    let bundle = SiwcBundle::new(registration.clone(), "Personal".into(), credentials());
    let json = bundle.to_json().unwrap();
    let parsed = SiwcBundle::from_json(&json).unwrap();
    assert_eq!(parsed.registration_id, registration);
    // The local client's host ID travels as metadata; a runtime with a different,
    // pre-existing host ID accepts the bundle and keeps its own identity.
    assert_eq!(parsed.credentials.authorized_host_id.as_str(), HOST);
}

#[test]
fn malformed_or_foreign_bundles_are_rejected() {
    assert_eq!(SiwcBundle::from_json("{}"), Err(SiwcBundleError::Malformed));
    assert_eq!(
        SiwcBundle::from_json("not json"),
        Err(SiwcBundleError::Malformed)
    );
    let registration = RegistrationId::parse(REG_A).unwrap();
    let mut value: serde_json::Value = serde_json::from_str(
        &SiwcBundle::new(registration, "x".into(), credentials())
            .to_json()
            .unwrap(),
    )
    .unwrap();
    value["version"] = serde_json::json!(99);
    assert_eq!(
        SiwcBundle::from_json(&value.to_string()),
        Err(SiwcBundleError::UnsupportedVersion)
    );
    value["version"] = serde_json::json!(1);
    value["credentials"]["granted_scopes"] = serde_json::json!(["openid"]);
    assert_eq!(
        SiwcBundle::from_json(&value.to_string()),
        Err(SiwcBundleError::InvalidCredentials)
    );
    let oversized = "x".repeat(MAX_BUNDLE_BYTES + 1);
    assert_eq!(
        SiwcBundle::from_json(&oversized),
        Err(SiwcBundleError::TooLarge)
    );
}

#[test]
fn bundle_errors_do_not_echo_token_material() {
    let registration = RegistrationId::parse(REG_A).unwrap();
    let bundle = SiwcBundle::new(registration, "Personal".into(), credentials());
    let rendered = format!("{bundle:?} {}", SiwcBundleError::InvalidCredentials);
    for canary in [CANARY_ACCESS, CANARY_REFRESH, CANARY_ID] {
        assert!(!rendered.contains(canary));
    }
}

#[test]
fn text_only_requests_pass_the_contract_preflight() {
    let req = request(vec![
        text(Role::System, "Be brief."),
        text(Role::User, "Example request"),
        text(Role::Assistant, "Earlier answer"),
        text(Role::User, "Follow-up"),
    ]);
    assert!(check_request_contract(&req).is_ok());
}

#[test]
fn unsupported_features_are_rejected_before_dispatch() {
    let mut req = request(vec![text(Role::User, "hi")]);
    req.tools = Some(serde_json::json!([{"type": "function"}]));
    assert_eq!(
        check_request_contract(&req),
        Err(SiwcRequestRejection::Tools)
    );

    let mut req = request(vec![text(Role::User, "hi")]);
    req.tool_choice = Some(serde_json::json!("auto"));
    assert_eq!(
        check_request_contract(&req),
        Err(SiwcRequestRejection::Tools)
    );

    let mut req = request(vec![text(Role::User, "hi")]);
    req.temperature = Some(0.2);
    assert_eq!(
        check_request_contract(&req),
        Err(SiwcRequestRejection::UnsupportedParameter("temperature"))
    );

    let mut req = request(vec![text(Role::User, "hi")]);
    req.max_tokens = Some(10);
    assert_eq!(
        check_request_contract(&req),
        Err(SiwcRequestRejection::UnsupportedParameter(
            "max_output_tokens"
        ))
    );

    let req = request(vec![Message {
        role: Role::User,
        content: MessageContent::ToolResult {
            tool_use_id: "call_1".into(),
            content: vec![MessageContent::Text("x".into())],
        },
        tool_calls: Vec::new(),
    }]);
    assert_eq!(
        check_request_contract(&req),
        Err(SiwcRequestRejection::Tools)
    );

    let req = request(vec![]);
    assert_eq!(
        check_request_contract(&req),
        Err(SiwcRequestRejection::EmptyInput)
    );
}

#[test]
fn only_the_responses_surface_may_dispatch_to_siwc() {
    // Origins are assigned by Rook's transport adapters, never by clients.
    for origin in ["openai", "anthropic", ""] {
        let mut req = request(vec![text(Role::User, "hi")]);
        req.metadata.origin = origin.into();
        assert_eq!(
            check_request_contract(&req),
            Err(SiwcRequestRejection::UnsupportedSurface),
            "origin {origin:?} accepted"
        );
    }
}

#[test]
fn connection_states_serialize_with_stable_names() {
    let names: Vec<String> = [
        SiwcConnectionState::NotConfigured,
        SiwcConnectionState::AuthorizationRequired,
        SiwcConnectionState::Ready,
        SiwcConnectionState::Refreshing,
        SiwcConnectionState::ReauthorizationRequired,
        SiwcConnectionState::TemporarilyUnavailable,
        SiwcConnectionState::Disabled,
        SiwcConnectionState::Disconnected,
        SiwcConnectionState::RevocationUnconfirmed,
        SiwcConnectionState::TransferPending,
    ]
    .iter()
    .map(|state| {
        serde_json::to_value(state)
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    })
    .collect();
    assert_eq!(
        names,
        [
            "not_configured",
            "authorization_required",
            "ready",
            "refreshing",
            "reauthorization_required",
            "temporarily_unavailable",
            "disabled",
            "disconnected",
            "revocation_unconfirmed",
            "transfer_pending",
        ]
    );
    assert!(SiwcConnectionState::Ready.dispatchable());
    assert!(!SiwcConnectionState::TransferPending.dispatchable());
    assert!(!SiwcConnectionState::Disabled.dispatchable());
    assert!(!SiwcConnectionState::ReauthorizationRequired.dispatchable());
}

#[test]
fn model_listing_keeps_only_list_visible_valid_slugs() {
    let doc = serde_json::json!({
        "data": [
            {"slug": "model-a", "display_name": "Model A", "visibility": "list"},
            {"slug": "hidden-b", "display_name": "Hidden", "visibility": "hide"},
            {"slug": "model-a", "display_name": "Duplicate", "visibility": "list"},
            {"slug": "bad slug/with space", "visibility": "list"},
            {"display_name": "no slug", "visibility": "list"}
        ]
    });
    let models = parse_model_listing(&doc).unwrap();
    assert_eq!(
        models,
        vec![SiwcModel {
            slug: "model-a".into(),
            display_name: Some("Model A".into())
        }]
    );
    assert!(parse_model_listing(&serde_json::json!({"unexpected": true})).is_err());
}
