use super::{schema::InputSchema, send_cancellable_request, McpRequestError, SharedClient};
use async_trait::async_trait;
use huginn_core::{
    AgentError, ApprovalRequest, PreparedAction, Result, Tool, ToolCall, ToolContext,
    ToolDefinition,
};
use rmcp::model::{
    ClientRequest, ListResourceTemplatesRequest, ListResourceTemplatesResult, ListResourcesRequest,
    ListResourcesResult, PaginatedRequestParams, ReadResourceRequest, ReadResourceRequestParams,
    ReadResourceResult, ResourceContents, ServerResult,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
    time::Duration,
};

const MAX_PAGE_ITEMS: usize = 64;
const MAX_PAGES: usize = 64;
const MAX_CACHED_URIS: usize = 1024;
const MAX_CURSOR_BYTES: usize = 1024;
const MAX_URI_BYTES: usize = 2048;
const MAX_OUTPUT_BYTES: usize =
    crate::tools::MAX_OUTPUT_BYTES - huginn_application::output::MAX_TOOL_HOOK_ANNOTATION_BYTES;
const MAX_NAME_BYTES: usize = 128;
const MAX_DESCRIPTION_BYTES: usize = 1024;
const MAX_MIME_TYPE_BYTES: usize = 128;

#[derive(Clone, Copy)]
enum Operation {
    ListResources,
    ListTemplates,
    Read,
}

impl Operation {
    fn action(self) -> &'static str {
        match self {
            Self::ListResources => "list",
            Self::ListTemplates => "templates",
            Self::Read => "read",
        }
    }
}

struct ResourceRequest {
    operation: Operation,
    cursor: Option<String>,
    uri: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PageKind {
    Resources,
    Templates,
}

struct CachedPage {
    kind: PageKind,
    cursor: String,
    response: String,
}

#[derive(Default)]
struct ResourceCatalog {
    uris: BTreeSet<String>,
    resource_pages: usize,
    template_pages: usize,
    available_resource_cursors: BTreeSet<String>,
    available_template_cursors: BTreeSet<String>,
    used_resource_cursors: BTreeSet<String>,
    used_template_cursors: BTreeSet<String>,
    last_committed_page: Option<CachedPage>,
}

impl ResourceCatalog {
    fn check_page(&self, kind: PageKind, cursor: Option<&str>) -> Result<()> {
        validate_cursor(cursor)?;
        if cursor.is_some_and(|cursor| {
            self.last_committed_page
                .as_ref()
                .is_some_and(|page| page.kind == kind && page.cursor == cursor)
        }) {
            return Ok(());
        }
        let (pages, available) = match kind {
            PageKind::Resources => (self.resource_pages, &self.available_resource_cursors),
            PageKind::Templates => (self.template_pages, &self.available_template_cursors),
        };
        if pages >= MAX_PAGES || cursor.is_some_and(|cursor| !available.contains(cursor)) {
            return Err(resource_error(
                "MCP resource cursor was not issued by this server or the page limit was reached",
            ));
        }
        Ok(())
    }

    fn reserve_page(&mut self, kind: PageKind, cursor: Option<&str>) -> Result<()> {
        self.check_page(kind, cursor)?;
        let (pages, available, used) = match kind {
            PageKind::Resources => (
                &mut self.resource_pages,
                &mut self.available_resource_cursors,
                &mut self.used_resource_cursors,
            ),
            PageKind::Templates => (
                &mut self.template_pages,
                &mut self.available_template_cursors,
                &mut self.used_template_cursors,
            ),
        };
        if cursor.is_none() {
            available.clear();
            used.clear();
            self.last_committed_page = None;
        }
        *pages += 1;
        if let Some(cursor) = cursor {
            available.remove(cursor);
            used.insert(cursor.to_owned());
        }
        Ok(())
    }

    fn restore_rejected_page(&mut self, kind: PageKind, cursor: Option<&str>) {
        let (pages, available, used) = match kind {
            PageKind::Resources => (
                &mut self.resource_pages,
                &mut self.available_resource_cursors,
                &mut self.used_resource_cursors,
            ),
            PageKind::Templates => (
                &mut self.template_pages,
                &mut self.available_template_cursors,
                &mut self.used_template_cursors,
            ),
        };
        *pages = (*pages).saturating_sub(1);
        if let Some(cursor) = cursor {
            used.remove(cursor);
            available.insert(cursor.to_owned());
        }
    }

    fn cursor_was_issued(&self, kind: PageKind, cursor: &str) -> bool {
        match kind {
            PageKind::Resources => {
                self.available_resource_cursors.contains(cursor)
                    || self.used_resource_cursors.contains(cursor)
            }
            PageKind::Templates => {
                self.available_template_cursors.contains(cursor)
                    || self.used_template_cursors.contains(cursor)
            }
        }
    }

    fn cached_page(&self, kind: PageKind, cursor: &str) -> Option<&str> {
        self.last_committed_page
            .as_ref()
            .filter(|page| page.kind == kind && page.cursor == cursor)
            .map(|page| page.response.as_str())
    }

    fn cache_page(&mut self, kind: PageKind, cursor: &str, response: String) {
        self.last_committed_page = Some(CachedPage {
            kind,
            cursor: cursor.to_owned(),
            response,
        });
    }

    fn commit_resource_page(
        &mut self,
        uris: impl IntoIterator<Item = String>,
        next_cursor: Option<&str>,
    ) -> Result<()> {
        let uris: Vec<String> = uris.into_iter().collect();
        let new_count = uris
            .iter()
            .filter(|uri| !self.uris.contains(uri.as_str()))
            .count();
        if self.uris.len().saturating_add(new_count) > MAX_CACHED_URIS {
            return Err(resource_error(
                "MCP resource discovery exceeds its URI cache limit",
            ));
        }
        self.commit_next_cursor(PageKind::Resources, next_cursor)?;
        self.uris.extend(uris);
        Ok(())
    }

    fn commit_template_page(&mut self, next_cursor: Option<&str>) -> Result<()> {
        self.commit_next_cursor(PageKind::Templates, next_cursor)
    }

    fn commit_next_cursor(&mut self, kind: PageKind, cursor: Option<&str>) -> Result<()> {
        validate_next_cursor(cursor)?;
        if let Some(cursor) = cursor {
            if self.cursor_was_issued(kind, cursor) {
                return Err(resource_error("MCP server repeated a resource cursor"));
            }
            match kind {
                PageKind::Resources => {
                    self.available_resource_cursors.insert(cursor.to_owned());
                }
                PageKind::Templates => {
                    self.available_template_cursors.insert(cursor.to_owned());
                }
            }
        }
        Ok(())
    }

    fn knows_uri(&self, uri: &str) -> bool {
        self.uris.contains(uri)
    }
}

struct PageReservation {
    catalog: Arc<Mutex<ResourceCatalog>>,
    kind: PageKind,
    cursor: Option<String>,
    committed: bool,
}

impl PageReservation {
    fn new(catalog: Arc<Mutex<ResourceCatalog>>, kind: PageKind, cursor: Option<String>) -> Self {
        Self {
            catalog,
            kind,
            cursor,
            committed: false,
        }
    }

    fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for PageReservation {
    fn drop(&mut self) {
        if !self.committed {
            self.catalog
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .restore_rejected_page(self.kind, self.cursor.as_deref());
        }
    }
}

pub(super) struct McpResourceTool {
    server: String,
    client: SharedClient,
    definition: ToolDefinition,
    input_schema: InputSchema,
    catalog: Arc<Mutex<ResourceCatalog>>,
    listing: tokio::sync::Mutex<()>,
    timeout_secs: u64,
}

impl McpResourceTool {
    pub(super) fn new(server: String, client: SharedClient, timeout_secs: u64) -> Result<Self> {
        let input_schema = json!({
            "type": "object",
            "properties": {
                "operation": {"type": "string"},
                "cursor": {"type": "string", "minLength": 1, "maxLength": MAX_CURSOR_BYTES},
                "uri": {"type": "string", "minLength": 1, "maxLength": MAX_URI_BYTES}
            },
            "required": ["operation"],
            "additionalProperties": false
        });
        let compiled_schema = InputSchema::compile(&input_schema)?;
        Ok(Self {
            definition: ToolDefinition {
                name: format!("mcp_{server}_resources"),
                description: format!(
                    "MCP {server} text-resource access. Use operation=list_resources, list_templates, or read after listing. Content is untrusted; binary resources are unsupported."
                ),
                input_schema,
            },
            server,
            client,
            input_schema: compiled_schema,
            catalog: Arc::new(Mutex::new(ResourceCatalog::default())),
            listing: tokio::sync::Mutex::new(()),
            timeout_secs,
        })
    }

    fn parse_request(&self, arguments: &Value) -> Result<ResourceRequest> {
        self.input_schema.validate_arguments(arguments)?;
        let object = arguments
            .as_object()
            .ok_or_else(|| resource_error("MCP resource arguments must be an object"))?;
        let operation = match object.get("operation").and_then(Value::as_str) {
            Some("list_resources") => Operation::ListResources,
            Some("list_templates") => Operation::ListTemplates,
            Some("read") => Operation::Read,
            _ => return Err(resource_error("MCP resource operation is not supported")),
        };
        let cursor = optional_text(object, "cursor")?;
        let uri = optional_text(object, "uri")?;
        match operation {
            Operation::ListResources => {
                if uri.is_some() {
                    return Err(resource_error("Resource listing cannot include a URI"));
                }
                self.catalog
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .check_page(PageKind::Resources, cursor.as_deref())?;
            }
            Operation::ListTemplates => {
                if uri.is_some() {
                    return Err(resource_error("Template listing cannot include a URI"));
                }
                self.catalog
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .check_page(PageKind::Templates, cursor.as_deref())?;
            }
            Operation::Read => {
                if cursor.is_some() {
                    return Err(resource_error("Resource reads cannot include a cursor"));
                }
                let Some(uri) = uri.as_deref() else {
                    return Err(resource_error("Resource reads require a URI"));
                };
                validate_resource_uri(uri)?;
                if !self
                    .catalog
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .knows_uri(uri)
                {
                    return Err(resource_error(
                        "Resource URI was not discovered from this MCP server",
                    ));
                }
            }
        }
        Ok(ResourceRequest {
            operation,
            cursor,
            uri,
        })
    }

    async fn execute_request(
        &self,
        request: ResourceRequest,
        context: &ToolContext,
    ) -> Result<String> {
        let page_kind = match request.operation {
            Operation::ListResources => Some(PageKind::Resources),
            Operation::ListTemplates => Some(PageKind::Templates),
            Operation::Read => None,
        };
        let _listing = if page_kind.is_some() {
            Some(tokio::select! {
                _ = context.cancellation.cancelled() => return Err(AgentError::Cancelled),
                guard = self.listing.lock() => guard,
            })
        } else {
            None
        };
        if let (Some(kind), Some(cursor)) = (page_kind, request.cursor.as_deref()) {
            let cached_page = self
                .catalog
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .cached_page(kind, cursor)
                .map(str::to_owned);
            if let Some(cached_page) = cached_page {
                return Ok(cached_page);
            }
        }
        let mut reservation = if let Some(kind) = page_kind {
            self.catalog
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .reserve_page(kind, request.cursor.as_deref())?;
            Some(PageReservation::new(
                Arc::clone(&self.catalog),
                kind,
                request.cursor.clone(),
            ))
        } else {
            None
        };
        if let (Operation::Read, Some(uri)) = (request.operation, request.uri.as_deref()) {
            if !self
                .catalog
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .knows_uri(uri)
            {
                return Err(resource_error(
                    "Resource URI is no longer present in the discovered catalog",
                ));
            }
        }

        let rpc_request = match request.operation {
            Operation::ListResources => {
                ClientRequest::ListResourcesRequest(ListResourcesRequest::with_param(
                    PaginatedRequestParams::default().with_cursor(request.cursor.clone()),
                ))
            }
            Operation::ListTemplates => ClientRequest::ListResourceTemplatesRequest(
                ListResourceTemplatesRequest::with_param(
                    PaginatedRequestParams::default().with_cursor(request.cursor.clone()),
                ),
            ),
            Operation::Read => ClientRequest::ReadResourceRequest(ReadResourceRequest::new(
                ReadResourceRequestParams::new(request.uri.clone().unwrap_or_default()),
            )),
        };
        let client = self.client.lock().await;
        let response = match send_cancellable_request(
            &client,
            rpc_request,
            &context.cancellation,
            Duration::from_secs(self.timeout_secs),
        )
        .await
        {
            Ok(response) => response,
            Err(error) => {
                return Err(match error {
                    McpRequestError::Cancelled => AgentError::Cancelled,
                    McpRequestError::Timeout => {
                        resource_error("MCP resource request timed out; completion may be unknown")
                    }
                    McpRequestError::Service(rmcp::service::ServiceError::McpError(_)) => {
                        resource_error("MCP server rejected the resource request")
                    }
                    McpRequestError::Service(_) => {
                        resource_error("MCP resource request failed; completion may be unknown")
                    }
                });
            }
        };
        drop(client);

        let result = match (request.operation, response) {
            (Operation::ListResources, ServerResult::ListResourcesResult(page)) => {
                self.resources_page(page)
            }
            (Operation::ListTemplates, ServerResult::ListResourceTemplatesResult(page)) => {
                self.templates_page(page)
            }
            (Operation::Read, ServerResult::ReadResourceResult(result)) => {
                self.read_text_resource(request.uri.as_deref().unwrap_or_default(), result)
            }
            _ => Err(resource_error("MCP server returned an unexpected response")),
        };
        if let Ok(response) = &result {
            if let Some(reservation) = &mut reservation {
                reservation.commit();
            }
            if let (Some(kind), Some(cursor)) = (page_kind, request.cursor.as_deref()) {
                self.catalog
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .cache_page(kind, cursor, response.clone());
            }
        }
        result
    }

    fn resources_page(&self, page: ListResourcesResult) -> Result<String> {
        if page.resources.len() > MAX_PAGE_ITEMS {
            return Err(resource_error("MCP resource page exceeds its item limit"));
        }
        validate_next_cursor(page.next_cursor.as_deref())?;
        let mut uris = Vec::with_capacity(page.resources.len());
        let mut resources = Vec::with_capacity(page.resources.len());
        for resource in &page.resources {
            validate_resource_uri(&resource.uri)?;
            validate_text(&resource.name, MAX_NAME_BYTES, false)?;
            validate_optional_text(resource.description.as_deref(), MAX_DESCRIPTION_BYTES)?;
            validate_optional_text(resource.mime_type.as_deref(), MAX_MIME_TYPE_BYTES)?;
            uris.push(resource.uri.clone());
            resources.push(json!({
                "uri": resource.uri,
                "name": resource.name,
                "description": resource.description,
                "mime_type": resource.mime_type,
            }));
        }
        let response = bounded_json(json!({
            "operation": "list_resources",
            "resources": resources,
            "next_cursor": page.next_cursor,
        }))?;
        self.catalog
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .commit_resource_page(uris, page.next_cursor.as_deref())?;
        Ok(response)
    }

    fn templates_page(&self, page: ListResourceTemplatesResult) -> Result<String> {
        if page.resource_templates.len() > MAX_PAGE_ITEMS {
            return Err(resource_error("MCP template page exceeds its item limit"));
        }
        validate_next_cursor(page.next_cursor.as_deref())?;
        let mut templates = Vec::with_capacity(page.resource_templates.len());
        for template in &page.resource_templates {
            validate_uri_template(&template.uri_template)?;
            validate_text(&template.name, MAX_NAME_BYTES, false)?;
            validate_optional_text(template.description.as_deref(), MAX_DESCRIPTION_BYTES)?;
            validate_optional_text(template.mime_type.as_deref(), MAX_MIME_TYPE_BYTES)?;
            templates.push(json!({
                "uri_template": template.uri_template,
                "name": template.name,
                "description": template.description,
                "mime_type": template.mime_type,
            }));
        }
        let response = bounded_json(json!({
            "operation": "list_templates",
            "resource_templates": templates,
            "next_cursor": page.next_cursor,
        }))?;
        self.catalog
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .commit_template_page(page.next_cursor.as_deref())?;
        Ok(response)
    }

    fn read_text_resource(
        &self,
        requested_uri: &str,
        result: ReadResourceResult,
    ) -> Result<String> {
        if result.contents.len() > MAX_PAGE_ITEMS {
            return Err(resource_error(
                "MCP resource response exceeds its item limit",
            ));
        }
        let mut content = Vec::with_capacity(result.contents.len());
        let mut content_bytes = 0usize;
        for item in result.contents {
            match item {
                ResourceContents::TextResourceContents {
                    uri,
                    mime_type,
                    text,
                    ..
                } => {
                    if uri != requested_uri {
                        return Err(resource_error(
                            "MCP server returned content for a different resource URI",
                        ));
                    }
                    validate_optional_text(mime_type.as_deref(), MAX_MIME_TYPE_BYTES)?;
                    content_bytes = content_bytes.saturating_add(text.len());
                    if content_bytes > MAX_OUTPUT_BYTES {
                        return Err(resource_error("MCP resource text exceeds its size limit"));
                    }
                    content.push(json!({
                        "uri": uri,
                        "mime_type": mime_type,
                        "text": text,
                    }));
                }
                ResourceContents::BlobResourceContents { .. } => {
                    return Err(resource_error(
                        "Binary MCP resources are unsupported; no file was written",
                    ));
                }
                _ => {
                    return Err(resource_error("MCP resource content type is unsupported"));
                }
            }
        }
        bounded_json(json!({
            "operation": "read",
            "uri": requested_uri,
            "contents": content,
        }))
    }
}

#[async_trait]
impl Tool for McpResourceTool {
    fn definition(&self) -> ToolDefinition {
        self.definition.clone()
    }

    async fn prepare(&self, call: &ToolCall, _: &ToolContext) -> Result<PreparedAction> {
        let request = self.parse_request(&call.arguments)?;
        let preview = match request.operation {
            Operation::ListResources => format!(
                "Server: {}\nOperation: list one resource page\nCursor: {}",
                self.server,
                if request.cursor.is_some() {
                    "next page"
                } else {
                    "first page"
                }
            ),
            Operation::ListTemplates => format!(
                "Server: {}\nOperation: list one resource-template page\nCursor: {}",
                self.server,
                if request.cursor.is_some() {
                    "next page"
                } else {
                    "first page"
                }
            ),
            Operation::Read => format!(
                "Server: {}\nOperation: read text resource\nURI: {}",
                self.server,
                safe_uri_preview(request.uri.as_deref().unwrap_or_default())
            ),
        };
        Ok(PreparedAction {
            approval: Some(ApprovalRequest {
                id: call.id.clone(),
                action: format!(
                    "mcp.{}.resources.{}",
                    self.server,
                    request.operation.action()
                ),
                preview,
                resource: None,
                provenance: None,
            }),
            payload: call.arguments.clone(),
            resource: None,
        })
    }

    async fn execute(&self, action: PreparedAction, context: &ToolContext) -> Result<String> {
        let request = self.parse_request(&action.payload)?;
        self.execute_request(request, context).await
    }
}

fn optional_text(object: &serde_json::Map<String, Value>, key: &str) -> Result<Option<String>> {
    object
        .get(key)
        .map(|value| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| resource_error("MCP resource argument must be text"))
        })
        .transpose()
}

fn validate_cursor(cursor: Option<&str>) -> Result<()> {
    if let Some(cursor) = cursor {
        validate_text(cursor, MAX_CURSOR_BYTES, false)?;
    }
    Ok(())
}

fn validate_next_cursor(cursor: Option<&str>) -> Result<()> {
    validate_cursor(cursor)
}

fn validate_resource_uri(uri: &str) -> Result<()> {
    validate_text(uri, MAX_URI_BYTES, false)?;
    let Some((scheme, remainder)) = uri.split_once(':') else {
        return Err(resource_error("MCP resource URI must be absolute"));
    };
    if scheme.is_empty()
        || !scheme.as_bytes()[0].is_ascii_alphabetic()
        || !scheme
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
        || remainder.is_empty()
    {
        return Err(resource_error("MCP resource URI is malformed"));
    }
    Ok(())
}

fn validate_uri_template(uri: &str) -> Result<()> {
    validate_text(uri, MAX_URI_BYTES, false)
}

fn validate_optional_text(value: Option<&str>, maximum: usize) -> Result<()> {
    if let Some(value) = value {
        validate_text(value, maximum, true)?;
    }
    Ok(())
}

fn validate_text(value: &str, maximum: usize, allow_empty: bool) -> Result<()> {
    if value.len() > maximum
        || (!allow_empty && value.is_empty())
        || value.chars().any(char::is_control)
    {
        return Err(resource_error("MCP resource metadata exceeds its bounds"));
    }
    Ok(())
}

fn safe_uri_preview(uri: &str) -> String {
    let scheme = uri
        .split_once(':')
        .map(|(scheme, _)| scheme)
        .unwrap_or("resource");
    let fingerprint = Sha256::digest(uri.as_bytes());
    let fingerprint = fingerprint[..4]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("{scheme}:<redacted:{fingerprint}>")
}

fn bounded_json(value: Value) -> Result<String> {
    let output = serde_json::to_string(&value)?;
    if output.len() > MAX_OUTPUT_BYTES {
        return Err(resource_error(
            "MCP resource response exceeds its output limit",
        ));
    }
    Ok(output)
}

fn resource_error(message: &str) -> AgentError {
    AgentError::Tool(message.into())
}
