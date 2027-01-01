use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, HeaderMap, HeaderName, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use muninn_application::{
    AddEntityOptions, AddFactOptions, AddMessageOptions, AddPreferenceOptions, LongTermMemory,
    SearchEntitiesOptions, SearchMessagesOptions, SearchPreferencesOptions, ShortTermMemory,
};
use muninn_core::model::{MessageRole, Metadata};
use muninn_core::ports::{Embedder, LongTermStore, OwnerScope, ShortTermStore};
use muninn_mcp::{
    authorize_bearer_header, Catalog, McpHttpConfig, Server, ToolHandler, MAX_RESULT_BYTES,
    PROTOCOL_VERSION,
};
use serde_json::{json, Value};

static MCP_PROTOCOL_VERSION_HEADER: HeaderName = HeaderName::from_static("mcp-protocol-version");

#[derive(Clone)]
pub struct HostOwnerScope(String);

impl HostOwnerScope {
    pub fn parse(value: Option<&str>) -> Result<Self, &'static str> {
        let value = value.ok_or("MCP owner scope is required")?;
        let scope = OwnerScope::owned(value).map_err(|_| "MCP owner scope is invalid")?;
        Ok(Self(
            scope
                .as_str()
                .expect("owned scope has identifier")
                .to_owned(),
        ))
    }

    fn user_identifier(&self) -> &str {
        &self.0
    }
}

#[async_trait]
trait ScopedRetriever: Send + Sync {
    async fn messages(&self, query: &str, owner: &str, limit: i64) -> Result<Value, String>;
    async fn preferences(
        &self,
        query: &str,
        owner: &str,
        limit: i64,
        category: Option<&str>,
    ) -> Result<Value, String>;
}

struct ApplicationRetriever {
    messages: ShortTermMemory,
    preferences: LongTermMemory,
}

#[async_trait]
impl ScopedRetriever for ApplicationRetriever {
    async fn messages(&self, query: &str, owner: &str, limit: i64) -> Result<Value, String> {
        let options = SearchMessagesOptions {
            user_identifier: Some(owner.to_owned()),
            limit,
            ..SearchMessagesOptions::default()
        };
        let hits = self
            .messages
            .search_messages(query, &options)
            .await
            .map_err(|_| "Message retrieval failed".to_owned())?;
        serde_json::to_value(hits).map_err(|_| "Message result could not be encoded".to_owned())
    }

    async fn preferences(
        &self,
        query: &str,
        owner: &str,
        limit: i64,
        category: Option<&str>,
    ) -> Result<Value, String> {
        let options = SearchPreferencesOptions {
            user_identifier: Some(owner.to_owned()),
            limit,
            category: category.map(str::to_owned),
            ..SearchPreferencesOptions::default()
        };
        let hits = self
            .preferences
            .search_preferences(query, &options)
            .await
            .map_err(|_| "Preference retrieval failed".to_owned())?;
        serde_json::to_value(hits).map_err(|_| "Preference result could not be encoded".to_owned())
    }
}

struct MessageSearch {
    retriever: Arc<dyn ScopedRetriever>,
    scope: HostOwnerScope,
}

#[async_trait]
impl ToolHandler for MessageSearch {
    async fn call(&self, arguments: &Value) -> Result<Value, String> {
        let query = validate_query(arguments, &["query", "limit"])?;
        self.retriever
            .messages(
                query,
                self.scope.user_identifier(),
                result_limit(arguments)?,
            )
            .await
    }
}

struct PreferenceSearch {
    retriever: Arc<dyn ScopedRetriever>,
    scope: HostOwnerScope,
}

#[async_trait]
impl ToolHandler for PreferenceSearch {
    async fn call(&self, arguments: &Value) -> Result<Value, String> {
        let query = validate_query(arguments, &["query", "limit", "category"])?;
        let category = arguments
            .get("category")
            .map(|category| {
                category
                    .as_str()
                    .ok_or_else(|| "Invalid category".to_owned())
            })
            .transpose()?;
        self.retriever
            .preferences(
                query,
                self.scope.user_identifier(),
                result_limit(arguments)?,
                category,
            )
            .await
    }
}

fn validate_query<'a>(arguments: &'a Value, allowed: &[&str]) -> Result<&'a str, String> {
    let object = arguments
        .as_object()
        .ok_or_else(|| "Invalid arguments".to_owned())?;
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err("Invalid arguments".to_owned());
    }
    object
        .get("query")
        .and_then(Value::as_str)
        .filter(|query| !query.trim().is_empty())
        .ok_or_else(|| "A non-empty query is required".to_owned())
}

fn result_limit(arguments: &Value) -> Result<i64, String> {
    let Some(value) = arguments.get("limit") else {
        return Ok(10);
    };
    let limit = value
        .as_i64()
        .filter(|limit| (1..=20).contains(limit))
        .ok_or_else(|| "Limit must be between 1 and 20".to_owned())?;
    Ok(limit)
}

pub fn server(
    owner: HostOwnerScope,
    short_term_store: Arc<dyn ShortTermStore>,
    long_term_store: Arc<dyn LongTermStore>,
    embedder: Option<Arc<dyn Embedder>>,
) -> Result<Server, &'static str> {
    let retriever = Arc::new(ApplicationRetriever {
        messages: ShortTermMemory::new(short_term_store, embedder.clone(), true),
        preferences: LongTermMemory::read_only(long_term_store, embedder, true),
    });
    register_tools(owner, retriever)
}

fn register_tools(
    owner: HostOwnerScope,
    retriever: Arc<dyn ScopedRetriever>,
) -> Result<Server, &'static str> {
    let mut server = Server::default();
    server.register(
        Catalog::ScopedRetrieval,
        "muninn_search_messages",
        Box::new(MessageSearch {
            retriever: retriever.clone(),
            scope: owner.clone(),
        }),
    )?;
    server.register(
        Catalog::ScopedRetrieval,
        "muninn_search_preferences",
        Box::new(PreferenceSearch {
            retriever,
            scope: owner,
        }),
    )?;
    Ok(server)
}

#[derive(Debug, Clone, Default)]
struct CoreSearchOptions {
    limit: i64,
    session_id: Option<String>,
    memory_types: Option<Vec<String>>,
    threshold: Option<f64>,
}

#[derive(Debug, Clone)]
struct CoreGetContextOptions {
    session_id: Option<String>,
    query: Option<String>,
    limit: i64,
    include_short_term: bool,
    include_long_term: bool,
}

impl Default for CoreGetContextOptions {
    fn default() -> Self {
        Self {
            session_id: None,
            query: None,
            limit: 10,
            include_short_term: true,
            include_long_term: true,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct CoreAddEntityArgs {
    subtype: Option<String>,
    description: Option<String>,
    aliases: Vec<String>,
    metadata: Metadata,
}

#[derive(Debug, Clone)]
struct CoreAddPreferenceArgs {
    context: Option<String>,
    confidence: f64,
}

impl Default for CoreAddPreferenceArgs {
    fn default() -> Self {
        Self {
            context: None,
            confidence: 1.0,
        }
    }
}

#[derive(Debug, Clone)]
struct CoreAddFactArgs {
    confidence: f64,
    valid_from: Option<DateTime<Utc>>,
    valid_until: Option<DateTime<Utc>>,
    metadata: Metadata,
}

impl Default for CoreAddFactArgs {
    fn default() -> Self {
        Self {
            confidence: 1.0,
            valid_from: None,
            valid_until: None,
            metadata: Metadata::new(),
        }
    }
}

#[async_trait]
trait CoreMemoryOps: Send + Sync {
    async fn search(
        &self,
        owner: &str,
        query: &str,
        options: CoreSearchOptions,
    ) -> Result<Value, String>;
    async fn get_context(
        &self,
        owner: &str,
        options: CoreGetContextOptions,
    ) -> Result<Value, String>;
    async fn store_message(
        &self,
        owner: &str,
        session_id: &str,
        role: MessageRole,
        content: &str,
        metadata: Option<Metadata>,
    ) -> Result<Value, String>;
    async fn add_entity(
        &self,
        name: &str,
        entity_type: &str,
        args: CoreAddEntityArgs,
    ) -> Result<Value, String>;
    async fn add_preference(
        &self,
        owner: &str,
        category: &str,
        preference: &str,
        args: CoreAddPreferenceArgs,
    ) -> Result<Value, String>;
    async fn add_fact(
        &self,
        subject: &str,
        predicate: &str,
        object: &str,
        args: CoreAddFactArgs,
    ) -> Result<Value, String>;
}

struct ApplicationCoreOps {
    short_term: ShortTermMemory,
    long_term: LongTermMemory,
    embedder: Option<Arc<dyn Embedder>>,
}

#[async_trait]
impl CoreMemoryOps for ApplicationCoreOps {
    async fn search(
        &self,
        owner: &str,
        query: &str,
        options: CoreSearchOptions,
    ) -> Result<Value, String> {
        let (search_messages, search_preferences, search_entities) = match &options.memory_types {
            Some(types) => (
                types.iter().any(|t| t == "messages"),
                types.iter().any(|t| t == "preferences"),
                types.iter().any(|t| t == "entities"),
            ),
            None => (true, true, true),
        };

        let any_enabled = search_messages || search_preferences || search_entities;
        let embedding = if any_enabled && options.limit > 0 {
            match &self.embedder {
                Some(embedder) => {
                    if search_messages {
                        let identity = embedder
                            .identity()
                            .map_err(|_| "Message search failed".to_owned())?;
                        if identity.dimensions() != embedder.dimensions() {
                            return Err("Message search failed".to_owned());
                        }
                    }
                    let first_error = if search_messages {
                        "Message search failed"
                    } else if search_preferences {
                        "Preference search failed"
                    } else {
                        "Entity search failed"
                    };
                    Some(
                        embedder
                            .embed(query)
                            .await
                            .map_err(|_| first_error.to_owned())?,
                    )
                }
                None => None,
            }
        } else {
            None
        };

        let embedding_ref = embedding.as_deref();

        let messages_fut = async {
            if !search_messages {
                return Ok(Vec::new());
            }
            let mut opts = SearchMessagesOptions {
                user_identifier: Some(owner.to_owned()),
                session_id: options.session_id.clone(),
                limit: options.limit,
                ..Default::default()
            };
            if let Some(th) = options.threshold {
                opts.threshold = th;
            }
            let result = match embedding_ref {
                Some(vector) => {
                    self.short_term
                        .search_messages_with_embedding(vector, &opts)
                        .await
                }
                None => self.short_term.search_messages(query, &opts).await,
            };
            result.map_err(|_| "Message search failed".to_owned())
        };

        let preferences_fut = async {
            if !search_preferences {
                return Ok(Vec::new());
            }
            let mut opts = SearchPreferencesOptions {
                user_identifier: Some(owner.to_owned()),
                limit: options.limit,
                ..Default::default()
            };
            if let Some(th) = options.threshold {
                opts.threshold = th;
            }
            let result = match embedding_ref {
                Some(vector) => {
                    self.long_term
                        .search_preferences_with_embedding(vector, &opts)
                        .await
                }
                None => self.long_term.search_preferences(query, &opts).await,
            };
            result.map_err(|_| "Preference search failed".to_owned())
        };

        let entities_fut = async {
            if !search_entities {
                return Ok(Vec::new());
            }
            let mut opts = SearchEntitiesOptions {
                limit: options.limit,
                ..Default::default()
            };
            if let Some(th) = options.threshold {
                opts.threshold = th;
            }
            let result = match embedding_ref {
                Some(vector) => {
                    self.long_term
                        .search_entities_with_embedding(vector, &opts)
                        .await
                }
                None => self.long_term.search_entities(query, &opts).await,
            };
            result.map_err(|_| "Entity search failed".to_owned())
        };

        let (messages, preferences, entities) =
            tokio::try_join!(messages_fut, preferences_fut, entities_fut)?;

        Ok(json!({
            "messages": messages,
            "preferences": preferences,
            "entities": entities,
        }))
    }

    async fn get_context(
        &self,
        owner: &str,
        options: CoreGetContextOptions,
    ) -> Result<Value, String> {
        let sid = options
            .session_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("default");

        let conversation = if options.include_short_term {
            Some(
                self.short_term
                    .get_conversation(sid, None, Some(owner), Some(options.limit))
                    .await
                    .map_err(|_| "Conversation lookup failed".to_owned())?,
            )
        } else {
            None
        };

        let preferences = if options.include_long_term {
            match &options.query {
                Some(q) if !q.trim().is_empty() => self
                    .long_term
                    .search_preferences(
                        q,
                        &SearchPreferencesOptions {
                            user_identifier: Some(owner.to_owned()),
                            limit: options.limit,
                            ..Default::default()
                        },
                    )
                    .await
                    .map_err(|_| "Preference lookup failed".to_owned())?,
                _ => {
                    let mut prefs = self
                        .long_term
                        .get_preferences_for(owner, true)
                        .await
                        .map_err(|_| "Preference lookup failed".to_owned())?;
                    prefs.truncate(options.limit.max(0) as usize);
                    prefs
                }
            }
        } else {
            Vec::new()
        };

        Ok(json!({
            "conversation": conversation,
            "preferences": preferences,
        }))
    }

    async fn store_message(
        &self,
        owner: &str,
        session_id: &str,
        role: MessageRole,
        content: &str,
        metadata: Option<Metadata>,
    ) -> Result<Value, String> {
        let stored = self
            .short_term
            .add_message(
                session_id,
                role,
                content,
                AddMessageOptions {
                    user_identifier: Some(owner.to_owned()),
                    metadata: metadata.unwrap_or_default(),
                    ..Default::default()
                },
            )
            .await
            .map_err(|_| "Storing message failed".to_owned())?;
        serde_json::to_value(stored).map_err(|_| "Message encoding failed".to_owned())
    }

    async fn add_entity(
        &self,
        name: &str,
        entity_type: &str,
        args: CoreAddEntityArgs,
    ) -> Result<Value, String> {
        let (entity, _) = self
            .long_term
            .add_entity(
                name,
                entity_type,
                AddEntityOptions {
                    subtype: args.subtype,
                    description: args.description,
                    aliases: args.aliases,
                    metadata: args.metadata,
                    ..Default::default()
                },
            )
            .await
            .map_err(|_| "Adding entity failed".to_owned())?;
        serde_json::to_value(entity).map_err(|_| "Entity encoding failed".to_owned())
    }

    async fn add_preference(
        &self,
        owner: &str,
        category: &str,
        preference: &str,
        args: CoreAddPreferenceArgs,
    ) -> Result<Value, String> {
        let pref = self
            .long_term
            .add_preference(
                category,
                preference,
                AddPreferenceOptions {
                    context: args.context,
                    confidence: args.confidence,
                    user_identifier: Some(owner.to_owned()),
                    ..Default::default()
                },
            )
            .await
            .map_err(|_| "Adding preference failed".to_owned())?;
        serde_json::to_value(pref).map_err(|_| "Preference encoding failed".to_owned())
    }

    async fn add_fact(
        &self,
        subject: &str,
        predicate: &str,
        object: &str,
        args: CoreAddFactArgs,
    ) -> Result<Value, String> {
        let fact = self
            .long_term
            .add_fact(
                subject,
                predicate,
                object,
                AddFactOptions {
                    confidence: args.confidence,
                    valid_from: args.valid_from,
                    valid_until: args.valid_until,
                    metadata: args.metadata,
                    ..Default::default()
                },
            )
            .await
            .map_err(|_| "Adding fact failed".to_owned())?;
        serde_json::to_value(fact).map_err(|_| "Fact encoding failed".to_owned())
    }
}

fn reject_scope_override(arguments: &Value) -> Result<&serde_json::Map<String, Value>, String> {
    let obj = arguments
        .as_object()
        .ok_or_else(|| "Invalid arguments".to_owned())?;
    if obj.contains_key("user_identifier") || obj.contains_key("owner_scope") {
        return Err("Model-supplied owner scope override is forbidden".to_owned());
    }
    Ok(obj)
}

fn required_non_empty<'a>(
    obj: &'a serde_json::Map<String, Value>,
    key: &str,
) -> Result<&'a str, String> {
    obj.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("Field '{key}' is required and must be non-empty"))
}

struct CoreTool {
    kind: &'static str,
    ops: Arc<dyn CoreMemoryOps>,
    scope: HostOwnerScope,
}

#[async_trait]
impl ToolHandler for CoreTool {
    async fn call(&self, arguments: &Value) -> Result<Value, String> {
        let obj = reject_scope_override(arguments)?;
        let owner = self.scope.user_identifier();
        match self.kind {
            "memory_search" => {
                let query = required_non_empty(obj, "query")?;
                let limit = result_limit(arguments)?;
                let session_id = obj
                    .get("session_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let memory_types = obj
                    .get("memory_types")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    });
                let threshold = obj.get("threshold").and_then(Value::as_f64);
                self.ops
                    .search(
                        owner,
                        query,
                        CoreSearchOptions {
                            limit,
                            session_id,
                            memory_types,
                            threshold,
                        },
                    )
                    .await
            }
            "memory_get_context" => {
                let session_id = obj
                    .get("session_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let query = obj.get("query").and_then(Value::as_str).map(str::to_owned);
                let limit = obj
                    .get("max_items")
                    .and_then(Value::as_i64)
                    .unwrap_or(10)
                    .clamp(1, 20);
                let include_short_term = obj
                    .get("include_short_term")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let include_long_term = obj
                    .get("include_long_term")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                self.ops
                    .get_context(
                        owner,
                        CoreGetContextOptions {
                            session_id,
                            query,
                            limit,
                            include_short_term,
                            include_long_term,
                        },
                    )
                    .await
            }
            "memory_store_message" => {
                let session_id = obj
                    .get("session_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("default");
                let content = required_non_empty(obj, "content")?;
                let role: MessageRole = obj
                    .get("role")
                    .and_then(Value::as_str)
                    .unwrap_or("user")
                    .parse()
                    .map_err(|_| "Invalid message role".to_owned())?;
                let metadata = obj.get("metadata").and_then(Value::as_object).cloned();
                self.ops
                    .store_message(owner, session_id, role, content, metadata)
                    .await
            }
            "memory_add_entity" => {
                let name = required_non_empty(obj, "name")?;
                let entity_type = obj
                    .get("type")
                    .or_else(|| obj.get("entity_type"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| "Field 'type' is required".to_owned())?;
                let subtype = obj
                    .get("subtype")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let description = obj
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let aliases = obj
                    .get("aliases")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let metadata = obj
                    .get("metadata")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                self.ops
                    .add_entity(
                        name,
                        entity_type,
                        CoreAddEntityArgs {
                            subtype,
                            description,
                            aliases,
                            metadata,
                        },
                    )
                    .await
            }
            "memory_add_preference" => {
                let category = required_non_empty(obj, "category")?;
                let preference = required_non_empty(obj, "preference")?;
                let context = obj
                    .get("context")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let confidence = obj
                    .get("confidence")
                    .and_then(Value::as_f64)
                    .unwrap_or(1.0)
                    .clamp(0.0, 1.0);
                self.ops
                    .add_preference(
                        owner,
                        category,
                        preference,
                        CoreAddPreferenceArgs {
                            context,
                            confidence,
                        },
                    )
                    .await
            }
            "memory_add_fact" => {
                let subject = required_non_empty(obj, "subject")?;
                let predicate = required_non_empty(obj, "predicate")?;
                let object = obj
                    .get("object_value")
                    .or_else(|| obj.get("object"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        "Field 'object_value' is required and must be non-empty".to_owned()
                    })?;
                let confidence = obj
                    .get("confidence")
                    .and_then(Value::as_f64)
                    .unwrap_or(1.0)
                    .clamp(0.0, 1.0);
                let valid_from = obj
                    .get("valid_from")
                    .and_then(Value::as_str)
                    .map(|s| {
                        s.parse::<DateTime<Utc>>().map_err(|_| {
                            "Invalid 'valid_from' format: must be ISO-8601 string".to_owned()
                        })
                    })
                    .transpose()?;
                let valid_until = obj
                    .get("valid_until")
                    .and_then(Value::as_str)
                    .map(|s| {
                        s.parse::<DateTime<Utc>>().map_err(|_| {
                            "Invalid 'valid_until' format: must be ISO-8601 string".to_owned()
                        })
                    })
                    .transpose()?;
                let metadata = obj
                    .get("metadata")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                self.ops
                    .add_fact(
                        subject,
                        predicate,
                        object,
                        CoreAddFactArgs {
                            confidence,
                            valid_from,
                            valid_until,
                            metadata,
                        },
                    )
                    .await
            }
            _ => Err("Unknown MCP core tool".to_owned()),
        }
    }
}

/// Build the opt-in MCP `core` profile server (6 tools) preserving host-bound immutable `OwnerScope`.
pub fn core_server(
    owner: HostOwnerScope,
    short_term_store: Arc<dyn ShortTermStore>,
    long_term_store: Arc<dyn LongTermStore>,
    embedder: Option<Arc<dyn Embedder>>,
) -> Result<Server, &'static str> {
    let long_term = LongTermMemory::new(long_term_store, embedder.clone(), true)
        .map_err(|_| "LongTermMemory requires atomic preference write support")?;
    let ops: Arc<dyn CoreMemoryOps> = Arc::new(ApplicationCoreOps {
        short_term: ShortTermMemory::new(short_term_store, embedder.clone(), true),
        long_term,
        embedder,
    });
    register_core_tools(owner, ops)
}

#[derive(Clone)]
struct McpHttpState {
    server: Arc<Server>,
    config: McpHttpConfig,
    owner: HostOwnerScope,
}

/// Build the Streamable HTTP MCP Axum router with fail-closed bearer authentication.
///
/// Validates `config.validate()` upfront so non-loopback static-token configs
/// fail closed before any socket is bound.
pub fn http_router(
    server: Server,
    config: McpHttpConfig,
    owner: HostOwnerScope,
) -> Result<Router, &'static str> {
    config.validate().map_err(|err| err.public_message())?;
    let state = McpHttpState {
        server: Arc::new(server),
        config,
        owner,
    };
    Ok(Router::new()
        .route("/health", get(http_health))
        .route("/mcp", post(http_mcp_dispatch))
        .layer(DefaultBodyLimit::max(MAX_RESULT_BYTES))
        .with_state(state))
}

async fn http_health() -> impl IntoResponse {
    (StatusCode::OK, Json(json!({ "status": "ok" })))
}

fn is_valid_loopback_origin(origin_str: &str) -> bool {
    let Ok(uri) = origin_str.parse::<Uri>() else {
        return false;
    };

    let Some(scheme) = uri.scheme_str() else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }

    if uri.path() != "/" || uri.query().is_some() {
        return false;
    }

    let Some(authority) = uri.authority() else {
        return false;
    };

    let authority_str = authority.as_str();
    if origin_str.len() != scheme.len() + "://".len() + authority_str.len() {
        return false;
    }
    if authority_str.contains('@') {
        return false;
    }

    let host = authority.host();
    match authority.port() {
        Some(port) => {
            let port_str = port.as_str();
            if authority_str.len() != host.len() + 1 + port_str.len()
                || !authority_str.starts_with(host)
                || authority_str.as_bytes().get(host.len()) != Some(&b':')
                || !authority_str.ends_with(port_str)
            {
                return false;
            }
        }
        None => {
            if authority_str != host {
                return false;
            }
        }
    }

    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }

    if let Some(ipv6) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return ipv6
            .parse::<std::net::Ipv6Addr>()
            .is_ok_and(|ip| ip.is_loopback());
    }

    host.parse::<std::net::Ipv4Addr>()
        .is_ok_and(|ip| ip.is_loopback())
}

fn validate_origin(
    headers: &HeaderMap,
    bind_addr: &std::net::SocketAddr,
) -> Result<(), &'static str> {
    for origin in headers.get_all(header::ORIGIN) {
        let origin_str = origin.to_str().map_err(|_| "Invalid Origin header")?;
        // If bound to loopback, Origin must be an exact loopback origin (localhost, loopback IPv4, or [::1]).
        if bind_addr.ip().is_loopback() && !is_valid_loopback_origin(origin_str) {
            return Err("Cross-origin request to loopback MCP server forbidden");
        }
    }
    Ok(())
}

fn validate_mcp_protocol_version(headers: &HeaderMap) -> Result<(), &'static str> {
    if let Some(version) = headers.get(&MCP_PROTOCOL_VERSION_HEADER) {
        let version_str = version
            .to_str()
            .map_err(|_| "Invalid MCP-Protocol-Version header")?;
        if version_str != PROTOCOL_VERSION {
            return Err("Unsupported MCP-Protocol-Version");
        }
    }
    Ok(())
}

async fn http_mcp_dispatch(
    State(state): State<McpHttpState>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> Response {
    if let Err(msg) = validate_origin(&headers, &state.config.bind_addr) {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": msg }))).into_response();
    }

    if let Err(msg) = validate_mcp_protocol_version(&headers) {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))).into_response();
    }

    let auth_header = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    if let Err(err) =
        authorize_bearer_header(auth_header, &state.config, state.owner.user_identifier()).await
    {
        let status = StatusCode::from_u16(err.status_code()).unwrap_or(StatusCode::UNAUTHORIZED);
        let body = Json(json!({ "error": err.public_message() }));
        if status == StatusCode::UNAUTHORIZED {
            return (
                status,
                [(header::WWW_AUTHENTICATE, "Bearer realm=\"muninn-mcp\"")],
                body,
            )
                .into_response();
        }
        return (status, body).into_response();
    }

    match state.server.handle(payload).await {
        Some(response) => (StatusCode::OK, Json(response)).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

fn register_core_tools(
    owner: HostOwnerScope,
    ops: Arc<dyn CoreMemoryOps>,
) -> Result<Server, &'static str> {
    let mut server = Server::default();
    for tool_name in [
        "memory_search",
        "memory_get_context",
        "memory_store_message",
        "memory_add_entity",
        "memory_add_preference",
        "memory_add_fact",
    ] {
        server.register(
            Catalog::Core,
            tool_name,
            Box::new(CoreTool {
                kind: tool_name,
                ops: ops.clone(),
                scope: owner.clone(),
            }),
        )?;
    }
    Ok(server)
}

#[cfg(test)]
fn test_server(
    owner: HostOwnerScope,
    retriever: Arc<dyn ScopedRetriever>,
) -> Result<Server, &'static str> {
    register_tools(owner, retriever)
}

#[cfg(test)]
mod tests {
    use super::{result_limit, validate_query, HostOwnerScope, ScopedRetriever};
    use async_trait::async_trait;
    use muninn_mcp::PROTOCOL_VERSION;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    #[test]
    fn host_owner_scope_rejects_missing_and_blank_values() {
        assert!(HostOwnerScope::parse(None).is_err());
        assert!(HostOwnerScope::parse(Some(" \t ")).is_err());
        assert_eq!(
            HostOwnerScope::parse(Some("owner-a"))
                .unwrap()
                .user_identifier(),
            "owner-a"
        );
    }

    #[test]
    fn retrieval_inputs_reject_model_supplied_scope_and_unbounded_limits() {
        assert!(validate_query(
            &json!({"query":"x", "user_identifier":"owner-b"}),
            &["query", "limit"]
        )
        .is_err());
        assert!(result_limit(&json!({"limit": 21})).is_err());
        assert_eq!(result_limit(&json!({"limit": 20})).unwrap(), 20);
    }

    struct OwnerAwareFake(Mutex<Vec<(String, String)>>);

    #[async_trait]
    impl ScopedRetriever for OwnerAwareFake {
        async fn messages(
            &self,
            query: &str,
            owner: &str,
            _: i64,
        ) -> Result<serde_json::Value, String> {
            self.0
                .lock()
                .unwrap()
                .push(("messages".into(), owner.into()));
            Ok(json!([{"owner":owner,"query":query}]))
        }

        async fn preferences(
            &self,
            query: &str,
            owner: &str,
            _: i64,
            _: Option<&str>,
        ) -> Result<serde_json::Value, String> {
            self.0
                .lock()
                .unwrap()
                .push(("preferences".into(), owner.into()));
            Ok(json!([{"owner":owner,"query":query}]))
        }
    }

    fn call(method: &str, tool: &str, arguments: serde_json::Value) -> serde_json::Value {
        json!({"jsonrpc":"2.0", "id":1, "method":method, "params":{
            "_meta":{"io.modelcontextprotocol/protocolVersion":PROTOCOL_VERSION,
                "io.modelcontextprotocol/clientCapabilities":{},
                "io.modelcontextprotocol/clientInfo":{"name":"test","version":"1"}},
            "name":tool,"arguments":arguments
        }})
    }

    #[tokio::test]
    async fn both_retrieval_handlers_use_only_the_fixed_host_owner() {
        let fake = Arc::new(OwnerAwareFake(Mutex::new(Vec::new())));
        let server = super::test_server(
            HostOwnerScope::parse(Some("owner-a")).unwrap(),
            fake.clone(),
        )
        .unwrap();
        for tool in ["muninn_search_messages", "muninn_search_preferences"] {
            let response = server
                .handle(call("tools/call", tool, json!({"query":"x"})))
                .await
                .unwrap();
            let value: serde_json::Value =
                serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap())
                    .unwrap();
            assert_eq!(value[0]["owner"], "owner-a");
            assert_eq!(
                server
                    .handle(call(
                        "tools/call",
                        tool,
                        json!({"query":"x", "user_identifier":"owner-b"})
                    ))
                    .await
                    .unwrap()["result"]["isError"],
                true
            );
        }
        assert_eq!(
            *fake.0.lock().unwrap(),
            [
                ("messages".into(), "owner-a".into()),
                ("preferences".into(), "owner-a".into())
            ]
        );
    }

    #[tokio::test]
    async fn command_catalog_contains_only_the_two_read_only_tools() {
        let fake = Arc::new(OwnerAwareFake(Mutex::new(Vec::new())));
        let server =
            super::test_server(HostOwnerScope::parse(Some("owner-a")).unwrap(), fake).unwrap();
        let response = server
            .handle(call("tools/list", "", json!({})))
            .await
            .unwrap();
        let names = response["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            ["muninn_search_messages", "muninn_search_preferences"]
        );
    }

    struct FakeCoreOps(Mutex<Vec<(String, String)>>);

    #[async_trait]
    impl super::CoreMemoryOps for FakeCoreOps {
        async fn search(
            &self,
            owner: &str,
            query: &str,
            options: super::CoreSearchOptions,
        ) -> Result<serde_json::Value, String> {
            self.0.lock().unwrap().push(("search".into(), owner.into()));
            Ok(json!({"owner": owner, "query": query, "limit": options.limit}))
        }
        async fn get_context(
            &self,
            owner: &str,
            _: super::CoreGetContextOptions,
        ) -> Result<serde_json::Value, String> {
            self.0
                .lock()
                .unwrap()
                .push(("context".into(), owner.into()));
            Ok(json!({"owner": owner}))
        }
        async fn store_message(
            &self,
            owner: &str,
            _: &str,
            _: muninn_core::model::MessageRole,
            _: &str,
            _: Option<muninn_core::model::Metadata>,
        ) -> Result<serde_json::Value, String> {
            self.0.lock().unwrap().push(("store".into(), owner.into()));
            Ok(json!({"owner": owner}))
        }
        async fn add_entity(
            &self,
            name: &str,
            _: &str,
            _: super::CoreAddEntityArgs,
        ) -> Result<serde_json::Value, String> {
            self.0.lock().unwrap().push(("entity".into(), name.into()));
            Ok(json!({"name": name}))
        }
        async fn add_preference(
            &self,
            owner: &str,
            _: &str,
            _: &str,
            _: super::CoreAddPreferenceArgs,
        ) -> Result<serde_json::Value, String> {
            self.0
                .lock()
                .unwrap()
                .push(("preference".into(), owner.into()));
            Ok(json!({"owner": owner}))
        }
        async fn add_fact(
            &self,
            subject: &str,
            _: &str,
            _: &str,
            _: super::CoreAddFactArgs,
        ) -> Result<serde_json::Value, String> {
            self.0.lock().unwrap().push(("fact".into(), subject.into()));
            Ok(json!({"subject": subject}))
        }
    }

    #[tokio::test]
    async fn core_profile_registers_six_tools_and_blocks_scope_override() {
        let fake = Arc::new(FakeCoreOps(Mutex::new(Vec::new())));
        let server = super::register_core_tools(
            HostOwnerScope::parse(Some("owner-a")).unwrap(),
            fake.clone(),
        )
        .unwrap();
        let list = server
            .handle(call("tools/list", "", json!({})))
            .await
            .unwrap();
        let names: Vec<_> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names.len(), 6);
        for expected in [
            "memory_search",
            "memory_get_context",
            "memory_store_message",
            "memory_add_entity",
            "memory_add_preference",
            "memory_add_fact",
        ] {
            assert!(names.contains(&expected), "missing core tool {expected}");
        }

        // Cross-tenant override attempt is rejected fail-closed.
        let rejected = server
            .handle(call(
                "tools/call",
                "memory_store_message",
                json!({"content": "hi", "user_identifier": "owner-b"}),
            ))
            .await
            .unwrap();
        assert_eq!(rejected["result"]["isError"], true);

        // Authorized call binds host owner.
        let ok = server
            .handle(call(
                "tools/call",
                "memory_store_message",
                json!({"content": "hi"}),
            ))
            .await
            .unwrap();
        assert_ne!(ok["result"]["isError"], true);
        assert_eq!(
            *fake.0.lock().unwrap(),
            vec![("store".into(), "owner-a".into())]
        );
    }

    #[tokio::test]
    async fn streamable_http_enforces_bearer_auth_and_rejects_non_loopback_static_token() {
        use axum::http::{header, StatusCode};
        use muninn_mcp::{McpHttpAuthMode, McpHttpConfig, RedactedToken};
        use std::net::{IpAddr, Ipv4Addr, SocketAddr};

        let owner = HostOwnerScope::parse(Some("owner-a")).unwrap();
        let ephemeral = uuid::Uuid::new_v4().to_string();
        let token = RedactedToken::new(ephemeral.clone()).unwrap();

        // Non-loopback static token fails closed before creating router.
        let fake = Arc::new(FakeCoreOps(Mutex::new(Vec::new())));
        let server = super::register_core_tools(owner.clone(), fake.clone()).unwrap();
        let non_loopback = McpHttpConfig {
            bind_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 8765),
            auth: McpHttpAuthMode::LoopbackStaticToken {
                token: token.clone(),
            },
        };
        assert!(super::http_router(server, non_loopback, owner.clone()).is_err());

        // Loopback static token router validates cleanly and handler enforces bearer auth.
        let server = super::register_core_tools(owner.clone(), fake).unwrap();
        let loopback = McpHttpConfig {
            bind_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8765),
            auth: McpHttpAuthMode::LoopbackStaticToken { token },
        };
        assert!(super::http_router(server, loopback.clone(), owner.clone()).is_ok());

        let fake2 = Arc::new(FakeCoreOps(Mutex::new(Vec::new())));
        let state = super::McpHttpState {
            server: Arc::new(super::register_core_tools(owner.clone(), fake2).unwrap()),
            config: loopback,
            owner,
        };

        // Missing Authorization -> 401 with WWW-Authenticate: Bearer.
        let unauth_resp = super::http_mcp_dispatch(
            axum::extract::State(state.clone()),
            axum::http::HeaderMap::new(),
            axum::Json(call("tools/list", "", json!({}))),
        )
        .await;
        assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);
        assert!(unauth_resp.headers().contains_key(header::WWW_AUTHENTICATE));

        // Valid Authorization -> 200 OK.
        let mut headers = axum::http::HeaderMap::new();
        let auth_value = format!("Bearer {ephemeral}");
        headers.insert(header::AUTHORIZATION, auth_value.parse().unwrap());
        let auth_resp = super::http_mcp_dispatch(
            axum::extract::State(state.clone()),
            headers.clone(),
            axum::Json(call("tools/list", "", json!({}))),
        )
        .await;
        assert_eq!(auth_resp.status(), StatusCode::OK);

        // Forbidden non-loopback and prefix-spoofing Origins -> 403 Forbidden.
        for forbidden_origin in [
            "https://evil.com",
            "https://localhost.example.com",
            "http://127.0.0.1.example.com",
            "http://[::1].example.com",
            "http://localhost@evil.com",
            "http://localhost/path",
        ] {
            let mut cross_origin_headers = headers.clone();
            cross_origin_headers.insert(header::ORIGIN, forbidden_origin.parse().unwrap());
            let origin_resp = super::http_mcp_dispatch(
                axum::extract::State(state.clone()),
                cross_origin_headers,
                axum::Json(call("tools/list", "", json!({}))),
            )
            .await;
            assert_eq!(
                origin_resp.status(),
                StatusCode::FORBIDDEN,
                "expected 403 Forbidden for Origin {forbidden_origin}"
            );
        }

        // Allowed loopback Origin -> 200 OK.
        let mut local_origin_headers = headers.clone();
        local_origin_headers.insert(header::ORIGIN, "http://localhost:3000".parse().unwrap());
        let local_origin_resp = super::http_mcp_dispatch(
            axum::extract::State(state.clone()),
            local_origin_headers,
            axum::Json(call("tools/list", "", json!({}))),
        )
        .await;
        assert_eq!(local_origin_resp.status(), StatusCode::OK);

        // Invalid MCP-Protocol-Version -> 400 Bad Request.
        let mut bad_version_headers = headers.clone();
        bad_version_headers.insert(
            super::MCP_PROTOCOL_VERSION_HEADER.clone(),
            "1999-01-01".parse().unwrap(),
        );
        let bad_version_resp = super::http_mcp_dispatch(
            axum::extract::State(state.clone()),
            bad_version_headers,
            axum::Json(call("tools/list", "", json!({}))),
        )
        .await;
        assert_eq!(bad_version_resp.status(), StatusCode::BAD_REQUEST);

        // Matching MCP-Protocol-Version -> 200 OK.
        let mut good_version_headers = headers;
        good_version_headers.insert(
            super::MCP_PROTOCOL_VERSION_HEADER.clone(),
            PROTOCOL_VERSION.parse().unwrap(),
        );
        let good_version_resp = super::http_mcp_dispatch(
            axum::extract::State(state),
            good_version_headers,
            axum::Json(call("tools/list", "", json!({}))),
        )
        .await;
        assert_eq!(good_version_resp.status(), StatusCode::OK);
    }

    #[test]
    fn validate_origin_enforces_exact_loopback_authority() {
        use axum::http::{header, HeaderMap};
        use std::net::{IpAddr, Ipv4Addr, SocketAddr};

        let loopback_bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8765);

        // Absent Origin (e.g. non-browser CLI client) is allowed.
        assert!(super::validate_origin(&HeaderMap::new(), &loopback_bind).is_ok());

        for valid in [
            "http://localhost",
            "https://localhost",
            "http://localhost:3000",
            "HTTP://LOCALHOST:3000",
            "http://127.0.0.1",
            "https://127.0.0.1:8443",
            "http://[::1]",
            "http://[::1]:8765",
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(header::ORIGIN, valid.parse().unwrap());
            assert!(
                super::validate_origin(&headers, &loopback_bind).is_ok(),
                "expected valid loopback Origin to be accepted: {valid}"
            );
        }

        for invalid in [
            "https://evil.com",
            "https://localhost.example.com",
            "http://127.0.0.1.example.com",
            "http://[::1].example.com",
            "http://[::1].example.com:8080",
            "http://localhost@evil.com",
            "http://user:pass@localhost:3000",
            "http://localhost/path",
            "http://localhost/",
            "http://localhost?foo=bar",
            "http://localhost#frag",
            "http://localhost:",
            "http://localhost:99999",
            "http://[127.0.0.1]",
            "null",
            "ftp://localhost",
            "ws://localhost:3000",
            "localhost:3000",
            "",
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(header::ORIGIN, invalid.parse().unwrap());
            assert_eq!(
                super::validate_origin(&headers, &loopback_bind),
                Err("Cross-origin request to loopback MCP server forbidden"),
                "expected Origin to be rejected: {invalid}"
            );
        }

        // Multiple Origin headers must fail closed if any entry is non-loopback.
        let mut multi_headers = HeaderMap::new();
        multi_headers.append(header::ORIGIN, "http://localhost:3000".parse().unwrap());
        multi_headers.append(
            header::ORIGIN,
            "https://localhost.example.com".parse().unwrap(),
        );
        assert_eq!(
            super::validate_origin(&multi_headers, &loopback_bind),
            Err("Cross-origin request to loopback MCP server forbidden")
        );
    }

    #[tokio::test]
    async fn rmcp_client_initializes_lists_tools_and_calls_scoped_retrieval_over_stdio_io() {
        use rmcp::{
            model::{CallToolRequestParams, ContentBlock},
            ServiceExt,
        };

        let fake = Arc::new(OwnerAwareFake(Mutex::new(Vec::new())));
        let server = super::test_server(
            HostOwnerScope::parse(Some("owner-a")).unwrap(),
            fake.clone(),
        )
        .unwrap();
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (server_read, server_write) = tokio::io::split(server_io);
        let server_task = tokio::spawn(async move {
            muninn_mcp::serve(
                tokio::io::BufReader::new(server_read),
                server_write,
                &server,
            )
            .await
        });

        let client = ().serve(client_io).await.unwrap();
        let tools = client.peer().list_tools(None).await.unwrap();
        let names = tools
            .tools
            .iter()
            .map(|tool| tool.name.to_string())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            ["muninn_search_messages", "muninn_search_preferences"]
        );

        for name in names {
            let result = client
                .peer()
                .call_tool(
                    CallToolRequestParams::new(name.clone()).with_arguments(
                        json!({"query":"favorite color"})
                            .as_object()
                            .unwrap()
                            .clone(),
                    ),
                )
                .await
                .unwrap();
            let ContentBlock::Text(text) = &result.content[0] else {
                panic!("expected text tool output")
            };
            let value: serde_json::Value = serde_json::from_str(&text.text).unwrap();
            assert_eq!(value[0]["owner"], "owner-a");
            assert_eq!(result.is_error, Some(false));

            let denied = client
                .peer()
                .call_tool(
                    CallToolRequestParams::new(name).with_arguments(
                        json!({
                            "query":"favorite color",
                            "user_identifier":"owner-b"
                        })
                        .as_object()
                        .unwrap()
                        .clone(),
                    ),
                )
                .await
                .unwrap();
            assert_eq!(denied.is_error, Some(true));
        }
        assert_eq!(
            *fake.0.lock().unwrap(),
            [
                ("messages".into(), "owner-a".into()),
                ("preferences".into(), "owner-a".into())
            ]
        );

        drop(client);
        server_task.await.unwrap().unwrap();
    }

    #[derive(Clone, Copy)]
    enum IdentityMode {
        Valid,
        Missing,
        Mismatched,
    }

    struct CountingFakeEmbedder {
        calls: Arc<std::sync::atomic::AtomicUsize>,
        delay: std::time::Duration,
        fail_embed: bool,
        identity_mode: IdentityMode,
    }

    impl CountingFakeEmbedder {
        fn new(delay: std::time::Duration) -> Self {
            Self {
                calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                delay,
                fail_embed: false,
                identity_mode: IdentityMode::Valid,
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl muninn_core::ports::Embedder for CountingFakeEmbedder {
        fn dimensions(&self) -> usize {
            3
        }

        fn identity(&self) -> muninn_core::MemoryResult<muninn_core::ports::EmbeddingIdentity> {
            match self.identity_mode {
                IdentityMode::Valid => muninn_core::ports::EmbeddingIdentity::new("test:v1", 3),
                IdentityMode::Missing => Err(muninn_core::MemoryError::invalid(
                    "embedder identity is required",
                )),
                IdentityMode::Mismatched => {
                    muninn_core::ports::EmbeddingIdentity::new("test:v1", 4)
                }
            }
        }

        async fn embed(&self, _text: &str) -> muninn_core::MemoryResult<Vec<f64>> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            if self.fail_embed {
                return Err(muninn_core::MemoryError::invalid("embed failed"));
            }
            Ok(vec![0.1, 0.2, 0.3])
        }
    }

    struct ConcurrencyTracker {
        in_flight: std::sync::atomic::AtomicUsize,
        max_in_flight: std::sync::atomic::AtomicUsize,
    }

    impl ConcurrencyTracker {
        fn new() -> Self {
            Self {
                in_flight: std::sync::atomic::AtomicUsize::new(0),
                max_in_flight: std::sync::atomic::AtomicUsize::new(0),
            }
        }

        async fn run_delayed(&self, delay: std::time::Duration) {
            let current = self
                .in_flight
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                + 1;
            self.max_in_flight
                .fetch_max(current, std::sync::atomic::Ordering::SeqCst);
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            self.in_flight
                .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        }

        fn max_in_flight(&self) -> usize {
            self.max_in_flight.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    struct DelayedShortTermStore {
        delay: std::time::Duration,
        tracker: Arc<ConcurrencyTracker>,
        fail_search: bool,
    }

    #[async_trait]
    impl muninn_core::ports::ShortTermStore for DelayedShortTermStore {
        async fn ensure_conversation(
            &self,
            _: &str,
            _: Option<uuid::Uuid>,
            _: &muninn_core::ports::OwnerScope,
        ) -> muninn_core::MemoryResult<uuid::Uuid> {
            unimplemented!()
        }
        async fn find_by_operation_key(
            &self,
            _: uuid::Uuid,
            _: &muninn_core::ports::OwnerScope,
            _: &str,
        ) -> muninn_core::MemoryResult<Option<muninn_core::ports::KeyedMessage>> {
            unimplemented!()
        }
        async fn append_message(
            &self,
            _: uuid::Uuid,
            _: &muninn_core::ports::OwnerScope,
            _: &muninn_core::ports::MessageRecord,
        ) -> muninn_core::MemoryResult<muninn_core::model::Message> {
            unimplemented!()
        }
        async fn append_messages(
            &self,
            _: uuid::Uuid,
            _: &muninn_core::ports::OwnerScope,
            _: &[muninn_core::ports::MessageRecord],
        ) -> muninn_core::MemoryResult<Vec<muninn_core::model::Message>> {
            unimplemented!()
        }
        async fn get_conversation(
            &self,
            _: &str,
            _: Option<uuid::Uuid>,
            _: &muninn_core::ports::OwnerScope,
            _: Option<i64>,
        ) -> muninn_core::MemoryResult<Option<muninn_core::model::Conversation>> {
            unimplemented!()
        }
        async fn get_conversation_by_id(
            &self,
            _: uuid::Uuid,
            _: &muninn_core::ports::OwnerScope,
        ) -> muninn_core::MemoryResult<Option<muninn_core::model::Conversation>> {
            unimplemented!()
        }
        async fn append_observation(
            &self,
            _: &muninn_core::model::Observation,
            _: &muninn_core::ports::OwnerScope,
        ) -> muninn_core::MemoryResult<()> {
            unimplemented!()
        }
        async fn list_observations(
            &self,
            _: uuid::Uuid,
            _: &muninn_core::ports::OwnerScope,
            _: i64,
            _: i64,
        ) -> muninn_core::MemoryResult<Vec<muninn_core::model::Observation>> {
            unimplemented!()
        }
        async fn list_conversations(
            &self,
            _: &muninn_core::ports::OwnerScope,
            _: i64,
        ) -> muninn_core::MemoryResult<Vec<muninn_core::model::Conversation>> {
            unimplemented!()
        }
        async fn search_messages_with_identity(
            &self,
            embedding: &[f64],
            _identity: &muninn_core::ports::EmbeddingIdentity,
            _session_id: Option<&str>,
            _scope: &muninn_core::ports::OwnerScope,
            _limit: i64,
            _threshold: f64,
            _filters: &muninn_core::model::Metadata,
        ) -> muninn_core::MemoryResult<Vec<muninn_core::ports::ScoredMessage>> {
            assert_eq!(embedding, &[0.1, 0.2, 0.3]);
            self.tracker.run_delayed(self.delay).await;
            if self.fail_search {
                return Err(muninn_core::MemoryError::invalid("message store failed"));
            }
            Ok(vec![muninn_core::ports::ScoredMessage {
                message: muninn_core::model::Message {
                    id: uuid::Uuid::new_v4(),
                    role: muninn_core::model::MessageRole::User,
                    content: "hello message".to_owned(),
                    conversation_id: None,
                    created_at: chrono::Utc::now(),
                    embedding: None,
                    metadata: muninn_core::model::Metadata::new(),
                },
                score: 0.91,
            }])
        }
        async fn search_messages(
            &self,
            _: &[f64],
            _: Option<&str>,
            _: &muninn_core::ports::OwnerScope,
            _: i64,
            _: f64,
            _: &muninn_core::model::Metadata,
        ) -> muninn_core::MemoryResult<Vec<muninn_core::ports::ScoredMessage>> {
            unimplemented!()
        }
        async fn list_sessions(
            &self,
            _: &muninn_core::ports::SessionQuery,
            _: &muninn_core::ports::OwnerScope,
        ) -> muninn_core::MemoryResult<Vec<muninn_core::model::SessionInfo>> {
            unimplemented!()
        }
        async fn delete_message(
            &self,
            _: uuid::Uuid,
            _: &muninn_core::ports::OwnerScope,
            _: bool,
        ) -> muninn_core::MemoryResult<bool> {
            unimplemented!()
        }
        async fn clear_session(
            &self,
            _: &str,
            _: &muninn_core::ports::OwnerScope,
        ) -> muninn_core::MemoryResult<()> {
            unimplemented!()
        }
        async fn delete_conversation(
            &self,
            _: uuid::Uuid,
            _: &muninn_core::ports::OwnerScope,
        ) -> muninn_core::MemoryResult<()> {
            unimplemented!()
        }
        async fn summary_entities(
            &self,
            _: &str,
            _: &muninn_core::ports::OwnerScope,
        ) -> muninn_core::MemoryResult<Vec<String>> {
            unimplemented!()
        }
    }

    struct DelayedLongTermStore {
        delay: std::time::Duration,
        tracker: Arc<ConcurrencyTracker>,
        fail_preferences: bool,
        fail_entities: bool,
    }

    #[async_trait]
    impl muninn_core::ports::LongTermStore for DelayedLongTermStore {
        fn supports_atomic_preference_write(&self) -> bool {
            true
        }
        async fn upsert_entity(
            &self,
            _: &muninn_core::model::Entity,
        ) -> muninn_core::MemoryResult<muninn_core::model::Entity> {
            unimplemented!()
        }
        async fn get_entity(
            &self,
            _: uuid::Uuid,
        ) -> muninn_core::MemoryResult<Option<muninn_core::model::Entity>> {
            unimplemented!()
        }
        async fn get_entity_by_name(
            &self,
            _: &str,
        ) -> muninn_core::MemoryResult<Option<muninn_core::model::Entity>> {
            unimplemented!()
        }
        async fn search_entities(
            &self,
            embedding: &[f64],
            _limit: i64,
            _threshold: f64,
        ) -> muninn_core::MemoryResult<Vec<muninn_core::ports::Scored<muninn_core::model::Entity>>>
        {
            assert_eq!(embedding, &[0.1, 0.2, 0.3]);
            self.tracker.run_delayed(self.delay).await;
            if self.fail_entities {
                return Err(muninn_core::MemoryError::invalid("entity store failed"));
            }
            Ok(vec![muninn_core::ports::Scored {
                item: muninn_core::model::Entity {
                    id: uuid::Uuid::new_v4(),
                    name: "Rust".to_owned(),
                    canonical_name: Some("Rust".to_owned()),
                    entity_type: "OBJECT".to_owned(),
                    subtype: None,
                    description: None,
                    confidence: 1.0,
                    aliases: Vec::new(),
                    embedding: None,
                    created_at: chrono::Utc::now(),
                    updated_at: None,
                    metadata: muninn_core::model::Metadata::new(),
                },
                score: 0.87,
            }])
        }
        async fn list_entities(
            &self,
            _: Option<&str>,
            _: i64,
        ) -> muninn_core::MemoryResult<Vec<muninn_core::model::Entity>> {
            unimplemented!()
        }
        async fn update_entity(
            &self,
            _: uuid::Uuid,
            _: &muninn_core::ports::EntityUpdate,
        ) -> muninn_core::MemoryResult<Option<muninn_core::model::Entity>> {
            unimplemented!()
        }
        async fn delete_entity(&self, _: uuid::Uuid) -> muninn_core::MemoryResult<bool> {
            unimplemented!()
        }
        async fn related_entities(
            &self,
            _: uuid::Uuid,
            _: u8,
        ) -> muninn_core::MemoryResult<Vec<muninn_core::ports::RelatedEntity>> {
            unimplemented!()
        }
        async fn upsert_relationship(
            &self,
            _: &muninn_core::model::Relationship,
        ) -> muninn_core::MemoryResult<Option<muninn_core::model::Relationship>> {
            unimplemented!()
        }
        async fn merge_entities(
            &self,
            _: uuid::Uuid,
            _: uuid::Uuid,
        ) -> muninn_core::MemoryResult<
            Option<(muninn_core::model::Entity, muninn_core::model::Entity)>,
        > {
            unimplemented!()
        }
        async fn link_same_as(
            &self,
            _: uuid::Uuid,
            _: uuid::Uuid,
            _: f64,
            _: &str,
            _: &str,
        ) -> muninn_core::MemoryResult<()> {
            unimplemented!()
        }
        async fn set_entity_feedback(
            &self,
            _: uuid::Uuid,
            _: f64,
            _: bool,
        ) -> muninn_core::MemoryResult<bool> {
            unimplemented!()
        }
        async fn link_message_to_entity(
            &self,
            _: uuid::Uuid,
            _: uuid::Uuid,
            _: f64,
        ) -> muninn_core::MemoryResult<bool> {
            unimplemented!()
        }
        async fn entity_mentions(
            &self,
            _: uuid::Uuid,
        ) -> muninn_core::MemoryResult<Option<Vec<muninn_core::model::EntityMention>>> {
            unimplemented!()
        }
        async fn entity_graph(
            &self,
            _: i64,
        ) -> muninn_core::MemoryResult<muninn_core::model::EntityGraph> {
            unimplemented!()
        }
        async fn create_preference(
            &self,
            _: &muninn_core::model::Preference,
        ) -> muninn_core::MemoryResult<muninn_core::model::Preference> {
            unimplemented!()
        }
        async fn find_duplicate_preference(
            &self,
            _: &[f64],
            _: &str,
            _: f64,
            _: Option<&str>,
        ) -> muninn_core::MemoryResult<Option<muninn_core::model::Preference>> {
            unimplemented!()
        }
        async fn link_user_to_preference(
            &self,
            _: &str,
            _: uuid::Uuid,
        ) -> muninn_core::MemoryResult<()> {
            unimplemented!()
        }
        async fn link_preference_to_entity(
            &self,
            _: uuid::Uuid,
            _: uuid::Uuid,
        ) -> muninn_core::MemoryResult<()> {
            unimplemented!()
        }
        async fn supersede_preference(
            &self,
            _: &str,
            _: uuid::Uuid,
            _: uuid::Uuid,
        ) -> muninn_core::MemoryResult<()> {
            unimplemented!()
        }
        async fn preferences_for(
            &self,
            _: &str,
            _: bool,
        ) -> muninn_core::MemoryResult<Vec<muninn_core::model::Preference>> {
            unimplemented!()
        }
        async fn search_preferences(
            &self,
            embedding: &[f64],
            _limit: i64,
            _threshold: f64,
            _user_identifier: Option<&str>,
        ) -> muninn_core::MemoryResult<
            Vec<muninn_core::ports::Scored<muninn_core::model::Preference>>,
        > {
            assert_eq!(embedding, &[0.1, 0.2, 0.3]);
            self.tracker.run_delayed(self.delay).await;
            if self.fail_preferences {
                return Err(muninn_core::MemoryError::invalid("preference store failed"));
            }
            Ok(vec![muninn_core::ports::Scored {
                item: muninn_core::model::Preference {
                    id: uuid::Uuid::new_v4(),
                    category: "editor".to_owned(),
                    preference: "vim".to_owned(),
                    context: None,
                    confidence: 0.95,
                    embedding: None,
                    valid_from: None,
                    valid_until: None,
                    created_at: chrono::Utc::now(),
                    metadata: muninn_core::model::Metadata::new(),
                },
                score: 0.93,
            }])
        }
        async fn preferences_by_category(
            &self,
            _: &str,
            _: i64,
            _: Option<&str>,
        ) -> muninn_core::MemoryResult<Vec<muninn_core::model::Preference>> {
            unimplemented!()
        }
        async fn create_fact(
            &self,
            _: &muninn_core::model::Fact,
        ) -> muninn_core::MemoryResult<muninn_core::model::Fact> {
            unimplemented!()
        }
        async fn find_duplicate_fact(
            &self,
            _: &[f64],
            _: &str,
            _: &str,
            _: f64,
        ) -> muninn_core::MemoryResult<Option<muninn_core::model::Fact>> {
            unimplemented!()
        }
        async fn update_fact_confidence(
            &self,
            _: uuid::Uuid,
            _: f64,
            _: &str,
        ) -> muninn_core::MemoryResult<()> {
            unimplemented!()
        }
        async fn search_facts(
            &self,
            _: &[f64],
            _: i64,
            _: f64,
        ) -> muninn_core::MemoryResult<Vec<muninn_core::ports::Scored<muninn_core::model::Fact>>>
        {
            unimplemented!()
        }
        async fn facts_by_subject(
            &self,
            _: &str,
            _: i64,
        ) -> muninn_core::MemoryResult<Vec<muninn_core::model::Fact>> {
            unimplemented!()
        }
    }

    #[tokio::test]
    async fn default_memory_search_embeds_once_and_runs_stores_concurrently() {
        let delay = std::time::Duration::from_millis(50);
        let embedder = Arc::new(CountingFakeEmbedder::new(delay));
        let tracker = Arc::new(ConcurrencyTracker::new());
        let short_store = Arc::new(DelayedShortTermStore {
            delay,
            tracker: tracker.clone(),
            fail_search: false,
        });
        let long_store = Arc::new(DelayedLongTermStore {
            delay,
            tracker: tracker.clone(),
            fail_preferences: false,
            fail_entities: false,
        });
        let server = super::core_server(
            HostOwnerScope::parse(Some("owner-a")).unwrap(),
            short_store,
            long_store,
            Some(embedder.clone()),
        )
        .unwrap();

        let started = std::time::Instant::now();
        let response = server
            .handle(call(
                "tools/call",
                "memory_search",
                json!({"query": "favorite editor"}),
            ))
            .await
            .unwrap();
        let elapsed = started.elapsed();
        eprintln!(
            "default memory_search latency: {:?}, embed_calls={}, max_in_flight={}",
            elapsed,
            embedder.calls(),
            tracker.max_in_flight()
        );

        assert_ne!(response["result"]["isError"], true);
        let body: serde_json::Value =
            serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(body["messages"].as_array().unwrap().len(), 1);
        assert_eq!(body["preferences"].as_array().unwrap().len(), 1);
        assert_eq!(body["entities"].as_array().unwrap().len(), 1);
        assert_eq!(body["messages"][0]["metadata"]["similarity"], 0.91);
        assert_eq!(body["preferences"][0]["metadata"]["similarity"], 0.93);
        assert_eq!(body["entities"][0]["metadata"]["similarity"], 0.87);

        assert_eq!(
            embedder.calls(),
            1,
            "query must be embedded exactly once across all memory types"
        );
        assert_eq!(
            tracker.max_in_flight(),
            3,
            "all three store searches must execute concurrently"
        );
        assert!(
            elapsed < std::time::Duration::from_millis(220),
            "expected concurrent ~100ms latency (well below sequential ~300ms), got {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn memory_search_skips_embedding_for_none_embedder_empty_types_and_non_positive_limit() {
        let tracker = Arc::new(ConcurrencyTracker::new());
        let short_store = Arc::new(DelayedShortTermStore {
            delay: std::time::Duration::ZERO,
            tracker: tracker.clone(),
            fail_search: false,
        });
        let long_store = Arc::new(DelayedLongTermStore {
            delay: std::time::Duration::ZERO,
            tracker: tracker.clone(),
            fail_preferences: false,
            fail_entities: false,
        });

        // 1. embedder = None returns empty lists without error.
        let no_embedder_server = super::core_server(
            HostOwnerScope::parse(Some("owner-a")).unwrap(),
            short_store.clone(),
            long_store.clone(),
            None,
        )
        .unwrap();
        let resp = no_embedder_server
            .handle(call("tools/call", "memory_search", json!({"query": "x"})))
            .await
            .unwrap();
        assert_ne!(resp["result"]["isError"], true);
        let body: serde_json::Value =
            serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(
            body,
            json!({"messages": [], "preferences": [], "entities": []})
        );

        // 2. Empty memory_types skips embedding.
        let embedder = Arc::new(CountingFakeEmbedder::new(std::time::Duration::ZERO));
        let server = super::core_server(
            HostOwnerScope::parse(Some("owner-a")).unwrap(),
            short_store.clone(),
            long_store.clone(),
            Some(embedder.clone()),
        )
        .unwrap();
        let empty_types_resp = server
            .handle(call(
                "tools/call",
                "memory_search",
                json!({"query": "x", "memory_types": []}),
            ))
            .await
            .unwrap();
        assert_ne!(empty_types_resp["result"]["isError"], true);
        assert_eq!(embedder.calls(), 0);

        // 3. limit <= 0 skips embedding on ApplicationCoreOps::search directly.
        let ops = super::ApplicationCoreOps {
            short_term: muninn_application::ShortTermMemory::new(
                short_store,
                Some(embedder.clone()),
                true,
            ),
            long_term: muninn_application::LongTermMemory::new(
                long_store,
                Some(embedder.clone()),
                true,
            )
            .unwrap(),
            embedder: Some(embedder.clone()),
        };
        let zero_limit = super::CoreMemoryOps::search(
            &ops,
            "owner-a",
            "x",
            super::CoreSearchOptions {
                limit: 0,
                session_id: None,
                memory_types: None,
                threshold: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            zero_limit,
            json!({"messages": [], "preferences": [], "entities": []})
        );
        assert_eq!(embedder.calls(), 0);
    }

    #[tokio::test]
    async fn memory_search_maps_embed_and_identity_errors_consistently() {
        let tracker = Arc::new(ConcurrencyTracker::new());
        let short_store = Arc::new(DelayedShortTermStore {
            delay: std::time::Duration::ZERO,
            tracker: tracker.clone(),
            fail_search: false,
        });
        let long_store = Arc::new(DelayedLongTermStore {
            delay: std::time::Duration::ZERO,
            tracker: tracker.clone(),
            fail_preferences: false,
            fail_entities: false,
        });

        // Embed failure maps to first enabled memory type.
        let failing_embedder = Arc::new(CountingFakeEmbedder {
            calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            delay: std::time::Duration::ZERO,
            fail_embed: true,
            identity_mode: IdentityMode::Valid,
        });
        let failing_ops = super::ApplicationCoreOps {
            short_term: muninn_application::ShortTermMemory::new(
                short_store.clone(),
                Some(failing_embedder.clone()),
                true,
            ),
            long_term: muninn_application::LongTermMemory::new(
                long_store.clone(),
                Some(failing_embedder.clone()),
                true,
            )
            .unwrap(),
            embedder: Some(failing_embedder),
        };

        let cases = [
            (None, "Message search failed"),
            (
                Some(vec!["preferences".to_owned(), "entities".to_owned()]),
                "Preference search failed",
            ),
            (Some(vec!["entities".to_owned()]), "Entity search failed"),
        ];
        for (memory_types, expected_err) in cases {
            let err = super::CoreMemoryOps::search(
                &failing_ops,
                "owner-a",
                "x",
                super::CoreSearchOptions {
                    limit: 5,
                    session_id: None,
                    memory_types,
                    threshold: None,
                },
            )
            .await
            .unwrap_err();
            assert_eq!(err, expected_err);
        }

        // Missing or mismatched embedder identity fails message search before inference,
        // but does not break preference/entity-only searches.
        for mode in [IdentityMode::Missing, IdentityMode::Mismatched] {
            let bad_identity_embedder = Arc::new(CountingFakeEmbedder {
                calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                delay: std::time::Duration::ZERO,
                fail_embed: false,
                identity_mode: mode,
            });
            let id_ops = super::ApplicationCoreOps {
                short_term: muninn_application::ShortTermMemory::new(
                    short_store.clone(),
                    Some(bad_identity_embedder.clone()),
                    true,
                ),
                long_term: muninn_application::LongTermMemory::new(
                    long_store.clone(),
                    Some(bad_identity_embedder.clone()),
                    true,
                )
                .unwrap(),
                embedder: Some(bad_identity_embedder.clone()),
            };

            let msg_err = super::CoreMemoryOps::search(
                &id_ops,
                "owner-a",
                "x",
                super::CoreSearchOptions {
                    limit: 5,
                    session_id: None,
                    memory_types: None,
                    threshold: None,
                },
            )
            .await
            .unwrap_err();
            assert_eq!(msg_err, "Message search failed");
            assert_eq!(
                bad_identity_embedder.calls(),
                0,
                "identity must be validated before calling embed()"
            );

            let pref_ok = super::CoreMemoryOps::search(
                &id_ops,
                "owner-a",
                "x",
                super::CoreSearchOptions {
                    limit: 5,
                    session_id: None,
                    memory_types: Some(vec!["preferences".to_owned(), "entities".to_owned()]),
                    threshold: None,
                },
            )
            .await
            .unwrap();
            assert_eq!(pref_ok["messages"].as_array().unwrap().len(), 0);
            assert_eq!(pref_ok["preferences"].as_array().unwrap().len(), 1);
            assert_eq!(pref_ok["entities"].as_array().unwrap().len(), 1);
            assert_eq!(bad_identity_embedder.calls(), 1);
        }

        // Individual store failures preserve exact per-type error strings.
        let valid_embedder = Arc::new(CountingFakeEmbedder::new(std::time::Duration::ZERO));
        let store_error_cases = [
            (true, false, false, "Message search failed"),
            (false, true, false, "Preference search failed"),
            (false, false, true, "Entity search failed"),
        ];
        for (fail_msg, fail_pref, fail_ent, expected_err) in store_error_cases {
            let ops = super::ApplicationCoreOps {
                short_term: muninn_application::ShortTermMemory::new(
                    Arc::new(DelayedShortTermStore {
                        delay: std::time::Duration::ZERO,
                        tracker: tracker.clone(),
                        fail_search: fail_msg,
                    }),
                    Some(valid_embedder.clone()),
                    true,
                ),
                long_term: muninn_application::LongTermMemory::new(
                    Arc::new(DelayedLongTermStore {
                        delay: std::time::Duration::ZERO,
                        tracker: tracker.clone(),
                        fail_preferences: fail_pref,
                        fail_entities: fail_ent,
                    }),
                    Some(valid_embedder.clone()),
                    true,
                )
                .unwrap(),
                embedder: Some(valid_embedder.clone()),
            };
            let err = super::CoreMemoryOps::search(
                &ops,
                "owner-a",
                "x",
                super::CoreSearchOptions {
                    limit: 5,
                    session_id: None,
                    memory_types: None,
                    threshold: None,
                },
            )
            .await
            .unwrap_err();
            assert_eq!(err, expected_err);
        }
    }

    async fn post_http_mcp(
        addr: std::net::SocketAddr,
        bearer_token: &str,
        body: &serde_json::Value,
    ) -> (u16, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let payload = serde_json::to_vec(body).unwrap();
        let request = format!(
            "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {bearer_token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        );
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        stream.write_all(&payload).await.unwrap();
        stream.flush().await.unwrap();

        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let header_end = raw
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("HTTP response must include header terminator");
        let head = std::str::from_utf8(&raw[..header_end]).unwrap();
        let status = head
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok())
            .expect("HTTP status line must contain numeric status code");
        let response_body = std::str::from_utf8(&raw[header_end + 4..])
            .expect("HTTP response body must be valid UTF-8")
            .to_owned();
        (status, response_body)
    }

    fn ping_request(id: u64) -> serde_json::Value {
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "ping",
            "params": {
                "_meta": {
                    "io.modelcontextprotocol/protocolVersion": PROTOCOL_VERSION,
                    "io.modelcontextprotocol/clientCapabilities": {},
                    "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"}
                }
            }
        })
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn http_mcp_dispatch_runs_concurrent_tool_calls_without_global_lock() {
        use muninn_mcp::{
            Catalog, McpHttpAuthMode, McpHttpConfig, RedactedToken, Server, ToolHandler,
        };
        use std::net::{IpAddr, Ipv4Addr, SocketAddr};

        struct BarrierTool {
            barrier: Arc<tokio::sync::Barrier>,
        }

        #[async_trait]
        impl ToolHandler for BarrierTool {
            async fn call(
                &self,
                arguments: &serde_json::Value,
            ) -> Result<serde_json::Value, String> {
                self.barrier.wait().await;
                Ok(json!({"query": arguments["query"]}))
            }
        }

        let owner = HostOwnerScope::parse(Some("owner-a")).unwrap();
        let ephemeral = uuid::Uuid::new_v4().to_string();
        let token = RedactedToken::new(ephemeral.clone()).unwrap();
        let barrier = Arc::new(tokio::sync::Barrier::new(2));

        let mut server = Server::default();
        server
            .register(
                Catalog::ScopedRetrieval,
                "muninn_search_messages",
                Box::new(BarrierTool { barrier }),
            )
            .unwrap();

        let listener =
            tokio::net::TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
                .await
                .unwrap();
        let addr = listener.local_addr().unwrap();
        let config = McpHttpConfig {
            bind_addr: addr,
            auth: McpHttpAuthMode::LoopbackStaticToken { token },
        };
        let app = super::http_router(server, config, owner).unwrap();
        let server_task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let req_a = call(
            "tools/call",
            "muninn_search_messages",
            json!({"query": "a"}),
        );
        let req_b = call(
            "tools/call",
            "muninn_search_messages",
            json!({"query": "b"}),
        );

        let (resp_a, resp_b) = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            async {
                tokio::join!(
                    post_http_mcp(addr, &ephemeral, &req_a),
                    post_http_mcp(addr, &ephemeral, &req_b),
                )
            },
        )
        .await
        .expect("two concurrent POST /mcp calls must meet at the 2-party barrier without blocking on a global mutex");

        server_task.abort();

        assert_eq!(resp_a.0, 200);
        assert_eq!(resp_b.0, 200);
        assert!(
            resp_a.1.contains("\"isError\":false"),
            "expected successful MCP tool response, got: {}",
            resp_a.1
        );
        assert!(
            resp_b.1.contains("\"isError\":false"),
            "expected successful MCP tool response, got: {}",
            resp_b.1
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn http_mcp_dispatch_parallelizes_slow_tools_and_keeps_ping_responsive() {
        use muninn_mcp::{
            Catalog, McpHttpAuthMode, McpHttpConfig, RedactedToken, Server, ToolHandler,
        };
        use std::net::{IpAddr, Ipv4Addr, SocketAddr};

        struct SlowTool {
            delay: std::time::Duration,
            first_started: Arc<tokio::sync::Notify>,
            started_count: Arc<std::sync::atomic::AtomicUsize>,
        }

        #[async_trait]
        impl ToolHandler for SlowTool {
            async fn call(
                &self,
                arguments: &serde_json::Value,
            ) -> Result<serde_json::Value, String> {
                if self
                    .started_count
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                    == 0
                {
                    self.first_started.notify_waiters();
                }
                tokio::time::sleep(self.delay).await;
                Ok(json!({"query": arguments["query"]}))
            }
        }

        let owner = HostOwnerScope::parse(Some("owner-a")).unwrap();
        let ephemeral = uuid::Uuid::new_v4().to_string();
        let token = RedactedToken::new(ephemeral.clone()).unwrap();
        let first_started = Arc::new(tokio::sync::Notify::new());
        let started_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let mut server = Server::default();
        server
            .register(
                Catalog::ScopedRetrieval,
                "muninn_search_messages",
                Box::new(SlowTool {
                    delay: std::time::Duration::from_millis(100),
                    first_started: first_started.clone(),
                    started_count,
                }),
            )
            .unwrap();

        let listener =
            tokio::net::TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
                .await
                .unwrap();
        let addr = listener.local_addr().unwrap();
        let config = McpHttpConfig {
            bind_addr: addr,
            auth: McpHttpAuthMode::LoopbackStaticToken { token },
        };
        let app = super::http_router(server, config, owner).unwrap();
        let server_task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let batch_started = std::time::Instant::now();
        let mut tool_tasks = Vec::with_capacity(8);
        for idx in 0..8 {
            let token_clone = ephemeral.clone();
            let req = call(
                "tools/call",
                "muninn_search_messages",
                json!({"query": format!("q-{idx}")}),
            );
            tool_tasks.push(tokio::spawn(async move {
                post_http_mcp(addr, &token_clone, &req).await
            }));
        }

        // Wait until at least one slow tool call is actively executing, then send ping.
        first_started.notified().await;
        let ping_started = std::time::Instant::now();
        let (ping_status, ping_body) = post_http_mcp(addr, &ephemeral, &ping_request(99)).await;
        let ping_elapsed = ping_started.elapsed();

        for task in tool_tasks {
            let (status, body) = task.await.unwrap();
            assert_eq!(status, 200);
            assert!(
                body.contains("\"isError\":false"),
                "expected successful MCP tool response, got: {body}"
            );
        }
        let batch_elapsed = batch_started.elapsed();
        server_task.abort();

        eprintln!(
            "http_mcp_dispatch 8x100ms batch_elapsed={batch_elapsed:?}, ping_elapsed={ping_elapsed:?}"
        );

        assert_eq!(ping_status, 200);
        assert!(
            ping_body.contains("\"result\":"),
            "expected JSON-RPC ping result, got: {ping_body}"
        );
        assert!(
            ping_elapsed < std::time::Duration::from_millis(20),
            "expected ping to finish under 20ms while slow tools are in-flight, got {ping_elapsed:?}"
        );
        assert!(
            batch_elapsed < std::time::Duration::from_millis(350),
            "expected 8 concurrent 100ms tool calls to finish near ~100ms (well below ~800ms sequential), got {batch_elapsed:?}"
        );
    }
}
