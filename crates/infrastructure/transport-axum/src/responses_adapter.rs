//! Stateless adaptation of text and functions; does not implement native Responses state.

use std::collections::HashSet;

use rook_core::{CompletionRequest, CompletionResponse, FinishReason, MessageContent, TokenUsage};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::openai_adapter::{OpenAIChatRequest, OpenAIFunctionCall, OpenAIMessage, OpenAIToolCall};

pub(super) const MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
pub(super) const MAX_ARGUMENT_BYTES: usize = 1024 * 1024;
pub(super) const MAX_TOOLS: usize = 64;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResponsesRequest {
    pub model: String,
    pub input: Input,
    pub instructions: Option<String>,
    pub stream: Option<bool>,
    pub max_output_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub tools: Option<Vec<FunctionTool>>,
    pub tool_choice: Option<Value>,
    pub store: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum Input {
    Text(String),
    Items(Vec<InputItem>),
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum InputItem {
    Message(InputMessage),
    Call(FunctionCall),
    Result(FunctionResult),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputMessage {
    #[serde(rename = "type")]
    kind: Option<String>,
    role: String,
    content: TextContent,
    id: Option<String>,
    status: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum TextContent {
    Text(String),
    Parts(Vec<TextPart>),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TextPart {
    #[serde(rename = "type")]
    kind: String,
    text: String,
    annotations: Option<Vec<Value>>,
    logprobs: Option<Vec<Value>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FunctionCall {
    #[serde(rename = "type")]
    kind: String,
    call_id: String,
    name: String,
    arguments: String,
    id: Option<String>,
    status: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FunctionResult {
    #[serde(rename = "type")]
    kind: String,
    call_id: String,
    output: String,
    id: Option<String>,
    status: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FunctionTool {
    #[serde(rename = "type")]
    kind: String,
    name: String,
    description: Option<String>,
    parameters: Value,
    strict: Option<bool>,
}

pub(super) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control)
}

fn validate_replay(id: &Option<String>, status: &Option<String>) -> Result<(), String> {
    if id.as_deref().is_some_and(|id| !valid_id(id))
        || status
            .as_deref()
            .is_some_and(|s| !matches!(s, "completed" | "incomplete"))
    {
        return Err("Unsupported input identity or state".into());
    }
    Ok(())
}

impl ResponsesRequest {
    pub fn into_domain(self) -> Result<CompletionRequest, String> {
        if self.model.trim().is_empty() || self.model.len() > 256 || self.store == Some(true) {
            return Err("model is required and store:true is not allowed".into());
        }
        if self.max_output_tokens == Some(0)
            || self
                .temperature
                .is_some_and(|t| !t.is_finite() || !(0.0..=2.0).contains(&t))
        {
            return Err("max_output_tokens or temperature outside the allowed range".into());
        }
        let mut messages = vec![];
        if let Some(instructions) = self.instructions {
            messages.push(text_message("system", instructions));
        }
        let mut calls = HashSet::new();
        let mut results = HashSet::new();
        match self.input {
            Input::Text(text) => messages.push(text_message("user", text)),
            Input::Items(items) => {
                if items.is_empty() || items.len() > 1024 {
                    return Err("input requires between 1 and 1024 items".into());
                }
                for item in items {
                    push_input_item(&mut messages, item, &mut calls, &mut results)?;
                }
            }
        }
        let (tools, names) = normalize_tools(self.tools)?;
        let tool_choice = normalize_tool_choice(self.tool_choice, &names)?;
        let mut request = CompletionRequest::from(OpenAIChatRequest {
            model: self.model,
            messages,
            stream: self.stream,
            max_tokens: self.max_output_tokens,
            temperature: self.temperature,
            tools,
            tool_choice,
            n: None,
            stream_options: None,
            response_format: None,
        });
        request.metadata.origin = "responses".into();
        request.metadata.cacheable = false;
        Ok(request)
    }
}

/// Appends one replayed input item, rejecting unsupported or duplicated identities.
fn push_input_item(
    messages: &mut Vec<OpenAIMessage>,
    item: InputItem,
    calls: &mut HashSet<String>,
    results: &mut HashSet<String>,
) -> Result<(), String> {
    match item {
        InputItem::Message(message) => push_replayed_message(messages, message),
        InputItem::Call(call) => push_replayed_call(messages, call, calls),
        InputItem::Result(result) => push_replayed_result(messages, result, calls, results),
    }
}

fn push_replayed_message(
    messages: &mut Vec<OpenAIMessage>,
    message: InputMessage,
) -> Result<(), String> {
    validate_replay(&message.id, &message.status)?;
    if message.kind.as_deref().is_some_and(|t| t != "message")
        || !matches!(
            message.role.as_str(),
            "user" | "assistant" | "system" | "developer"
        )
    {
        return Err("Unsupported message type or role".into());
    }
    let text = message_text(&message.role, message.content)?;
    // A pending call and its interleaved text belong
    // to the same turn; results or other roles delimit it.
    if message.role == "assistant"
        && messages
            .last()
            .is_some_and(|m| m.role == "assistant" && !m.tool_calls.is_empty())
    {
        let pending = messages.last_mut().ok_or("Missing assistant message")?;
        if let Value::String(content) = &mut pending.content {
            content.push_str(&text);
        }
    } else {
        messages.push(text_message(&message.role, text));
    }
    Ok(())
}

/// Flattens the message content, accepting only annotation-free text parts.
fn message_text(role: &str, content: TextContent) -> Result<String, String> {
    match content {
        TextContent::Text(text) => Ok(text),
        TextContent::Parts(parts) => {
            let mut text = String::new();
            for part in parts {
                if !(part.kind == "input_text"
                    || (role == "assistant" && part.kind == "output_text"))
                    || part.annotations.is_some_and(|a| !a.is_empty())
                    || part.logprobs.is_some_and(|a| !a.is_empty())
                {
                    return Err("Only text parts without annotations are accepted".into());
                }
                text.push_str(&part.text);
            }
            Ok(text)
        }
    }
}

fn push_replayed_call(
    messages: &mut Vec<OpenAIMessage>,
    call: FunctionCall,
    calls: &mut HashSet<String>,
) -> Result<(), String> {
    validate_replay(&call.id, &call.status)?;
    const MAX_ARGUMENTS_SIZE_BYTES: usize = 4 * 1024 * 1024; // 4 MiB limit
    if call.arguments.len() > MAX_ARGUMENTS_SIZE_BYTES {
        return Err("Function arguments exceed maximum allowed size".to_string());
    }
    let arguments: Value = serde_json::from_str(&call.arguments)
        .map_err(|_| "Function arguments must be a JSON object".to_string())?;
    if call.kind != "function_call"
        || !valid_id(&call.call_id)
        || !valid_name(&call.name)
        || !arguments.is_object()
        || !calls.insert(call.call_id.clone())
    {
        return Err("Invalid or duplicate function call".into());
    }
    if !messages
        .last()
        .is_some_and(|message| message.role == "assistant")
    {
        messages.push(text_message("assistant", String::new()));
    }
    let message = messages.last_mut().ok_or("Missing assistant message")?;
    message.tool_calls.push(OpenAIToolCall {
        id: call.call_id,
        call_type: "function".into(),
        function: OpenAIFunctionCall {
            name: call.name,
            arguments: call.arguments,
        },
    });
    Ok(())
}

fn push_replayed_result(
    messages: &mut Vec<OpenAIMessage>,
    result: FunctionResult,
    calls: &HashSet<String>,
    results: &mut HashSet<String>,
) -> Result<(), String> {
    validate_replay(&result.id, &result.status)?;
    if result.kind != "function_call_output"
        || !calls.contains(&result.call_id)
        || !results.insert(result.call_id.clone())
    {
        return Err("Function result without a prior call, or duplicate".into());
    }
    let mut message = text_message("tool", result.output);
    message.tool_call_id = Some(result.call_id);
    messages.push(message);
    Ok(())
}

/// Normalizes the declared functions and returns the names they declare.
fn normalize_tools(
    tools: Option<Vec<FunctionTool>>,
) -> Result<(Option<Value>, HashSet<String>), String> {
    let mut names = HashSet::new();
    let Some(tools) = tools else {
        return Ok((None, names));
    };
    if tools.len() > 64 {
        return Err("At most 64 functions are accepted".into());
    }
    let mut normalized = vec![];
    for tool in tools {
        if tool.kind != "function"
            || !valid_name(&tool.name)
            || tool.strict == Some(true)
            || !tool.parameters.is_object()
            || tool.parameters["type"] != "object"
            || !names.insert(tool.name.clone())
        {
            return Err(
                "Unsupported function: requires a unique name, object parameters and strict:false"
                    .into(),
            );
        }
        let mut function = json!({"name":tool.name,"parameters":tool.parameters});
        if let Some(description) = tool.description {
            function["description"] = json!(description);
        }
        normalized.push(json!({"type":"function","function":function}));
    }
    Ok((Some(Value::Array(normalized)), names))
}

/// Accepts only the tool_choice shapes this transport can honor.
fn normalize_tool_choice(
    tool_choice: Option<Value>,
    names: &HashSet<String>,
) -> Result<Option<Value>, String> {
    match tool_choice {
        None => Ok(None),
        Some(Value::String(choice)) if matches!(choice.as_str(), "auto" | "none" | "required") => {
            if choice == "required" && names.is_empty() {
                return Err("tool_choice requires functions".into());
            }
            Ok(Some(json!(choice)))
        }
        Some(Value::Object(choice))
            if choice.len() == 2 && choice.get("type") == Some(&json!("function")) =>
        {
            let name = choice
                .get("name")
                .and_then(Value::as_str)
                .ok_or("invalid tool_choice")?;
            if !names.contains(name) {
                return Err("tool_choice must select a declared function".into());
            }
            Ok(Some(json!({"type":"function", "function":{"name":name}})))
        }
        _ => Err("unsupported tool_choice".into()),
    }
}

fn text_message(role: &str, text: String) -> OpenAIMessage {
    OpenAIMessage {
        role: role.into(),
        content: json!(text),
        tool_calls: vec![],
        tool_call_id: None,
    }
}

/// Stable response metadata, independent of the provider IDs.
#[derive(Clone)]
pub struct ResponseContext {
    pub id: String,
    pub model: String,
    created_at: i64,
    tools: Value,
    tool_choice: Value,
}

impl ResponseContext {
    pub fn new(request: &CompletionRequest) -> Self {
        let tools = request
            .tools
            .as_ref()
            .and_then(Value::as_array)
            .map(|tools| {
                tools
                    .iter()
                    .map(|t| {
                        let mut tool = t["function"].clone();
                        tool["type"] = json!("function");
                        tool["strict"] = json!(false);
                        tool
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut choice = request.tool_choice.clone().unwrap_or(json!("auto"));
        if choice.is_object() {
            choice = json!({"type":"function","name":choice["function"]["name"]});
        }
        Self {
            id: format!("resp_{}", request.id),
            model: request.model.to_string(),
            created_at: chrono::Utc::now().timestamp(),
            tools: json!(tools),
            tool_choice: choice,
        }
    }

    pub fn envelope(
        &self,
        status: &str,
        output: Vec<Value>,
        usage: Option<&TokenUsage>,
        finish: Option<FinishReason>,
    ) -> Value {
        json!({"id":self.id, "object":"response", "created_at":self.created_at,
            "status":status, "error":null, "incomplete_details":match finish {
                Some(FinishReason::Length) => json!({"reason":"max_output_tokens"}),
                Some(FinishReason::ContentFilter) => json!({"reason":"content_filter"}), _ => Value::Null },
            "model":self.model, "store":false, "parallel_tool_calls":true,
            "tools":self.tools, "tool_choice":self.tool_choice, "output":output,
            "usage":usage.map(|u| json!({"input_tokens":u.prompt_tokens,
                "output_tokens":u.completion_tokens,"total_tokens":u.total_tokens,
                "input_tokens_details":{"cached_tokens":u.cache_read_tokens.unwrap_or(0)},
                "output_tokens_details":{"reasoning_tokens":u.reasoning_tokens.unwrap_or(0)}})) })
    }

    pub fn response_body(&self, response: &CompletionResponse) -> Result<Value, String> {
        if response.finish_reason.is_none() {
            return Err("Response without an upstream final state".into());
        }
        let status = finish_status(response.finish_reason);
        if response.content.len() > MAX_OUTPUT_BYTES
            || response.tool_calls.len() > MAX_TOOLS
            || (response.tool_calls.is_empty()
                && response
                    .content_blocks
                    .iter()
                    .filter(|b| matches!(b, MessageContent::ToolUse { .. }))
                    .count()
                    > MAX_TOOLS)
        {
            return Err("Responses output limit exceeded".into());
        }
        let mut output = vec![];
        if !response.content.is_empty() {
            output.push(message_item(
                format!("msg_{}", self.id),
                &response.content,
                status,
            ));
        }
        let mut calls = response.tool_calls.clone();
        // Anthropic keeps the calls in both domain representations.
        if calls.is_empty() {
            calls.extend(response.content_blocks.iter().filter_map(|b| match b {
                MessageContent::ToolUse { id, name, input } => Some(rook_core::MessageToolCall {
                    id: Some(id.clone()),
                    name: name.clone(),
                    arguments: input.clone(),
                }),
                _ => None,
            }));
        }
        if response.finish_reason == Some(FinishReason::ToolCalls) && calls.is_empty() {
            return Err("tool_calls state without functions".into());
        }
        if response.finish_reason == Some(FinishReason::Stop) && !calls.is_empty() {
            return Err("stop state with functions".into());
        }
        let mut ids = HashSet::new();
        let mut argument_bytes = 0usize;
        for (index, call) in calls.iter().enumerate() {
            let call_id = call
                .id
                .clone()
                .unwrap_or_else(|| format!("call_{}_{}", self.id, index));
            if !valid_id(&call_id) || !valid_name(&call.name) || !ids.insert(call_id.clone()) {
                return Err("The provider returned an invalid function call".into());
            }
            let arguments = match &call.arguments {
                Value::Object(_) => call.arguments.to_string(),
                Value::String(raw) if status == "incomplete" => raw.clone(),
                _ => return Err("The provider returned invalid function arguments".into()),
            };
            argument_bytes = argument_bytes.saturating_add(arguments.len());
            if argument_bytes > MAX_ARGUMENT_BYTES
                || argument_bytes.saturating_add(response.content.len()) > MAX_OUTPUT_BYTES
            {
                return Err("Responses argument limit exceeded".into());
            }
            output.push(
                json!({"type":"function_call", "id":format!("fc_{}_{}",self.id,index),
                "call_id":call_id,"name":call.name,"arguments":arguments, "status":status}),
            );
        }
        Ok(self.envelope(
            status,
            output,
            Some(&response.usage),
            response.finish_reason,
        ))
    }
}

pub(super) fn finish_status(finish: Option<FinishReason>) -> &'static str {
    match finish {
        Some(FinishReason::Length | FinishReason::ContentFilter) => "incomplete",
        _ => "completed",
    }
}

pub(super) fn message_item(id: String, text: &str, status: &str) -> Value {
    json!({"id":id,"type":"message","role":"assistant","status":status,
        "content":[text_part(text)]})
}

pub(super) fn text_part(text: &str) -> Value {
    json!({"type":"output_text","text":text,"annotations":[],"logprobs":[]})
}

#[cfg(test)]
#[path = "responses_adapter/tests.rs"]
mod tests;
