pub use openai_compat_transport::*;

#[cfg(test)]
use rook_core::{
    CompletionRequest, FinishReason, MessageContent, MessageToolCall, Role, StreamChunk,
};
#[cfg(test)]
use shared_kernel::{ModelId, RequestId};

#[cfg(test)]
mod openai_adapter_tests {
    use super::*;
    use rook_core::{ToolCallDelta, ToolCallFunctionDelta};

    #[test]
    fn deserializes_request_with_tool_fields_without_error() {
        let json = r#"{
            "model": "gpt-4o",
            "messages": [{"role": "user", "content": "hi"}],
            "tools": [{}],
            "tool_choice": "auto",
            "stream_options": {},
            "response_format": {}
        }"#;
        let req: OpenAIChatRequest = serde_json::from_str(json).expect("should deserialize");
        assert_eq!(req.model, "gpt-4o");
        assert!(req.tools.is_some());
        assert!(req.tool_choice.is_some());
        assert!(req.stream_options.is_some());
        assert!(req.response_format.is_some());
    }

    #[test]
    fn minimal_request_still_parses_correctly() {
        // SC-03 regression: minimal request without optional fields must still work
        let json = r#"{"model":"gpt-4o","messages":[{"role":"user","content":"hello"}]}"#;
        let req: OpenAIChatRequest = serde_json::from_str(json).expect("should deserialize");
        assert_eq!(req.model, "gpt-4o");
        assert_eq!(req.messages.len(), 1);
        assert_eq!(req.messages[0].content, "hello");
        assert!(req.tools.is_none());
    }

    #[test]
    fn serializes_domain_tool_use_as_openai_tool_calls() {
        let resp = rook_core::CompletionResponse {
            id: RequestId::new(),
            provider: shared_kernel::ProviderId::new("test"),
            model: ModelId::new("gpt-4o"),
            content: String::new(),
            content_blocks: vec![MessageContent::ToolUse {
                id: "call_123".to_string(),
                name: "get_weather".to_string(),
                input: serde_json::json!({"city": "Paris"}),
            }],
            thinking: None,
            tool_calls: vec![],
            finish_reason: None,
            usage: rook_core::TokenUsage {
                prompt_tokens: 1,
                completion_tokens: 2,
                total_tokens: 3,
                cache_read_tokens: None,
                cache_creation_tokens: None,
                reasoning_tokens: None,
                estimated_cost_usd: None,
            },
            latency_ms: 1,
            cache_hit: None,
        };

        let openai_resp = OpenAIChatResponse::from(&resp);
        let json = serde_json::to_value(openai_resp).unwrap();

        assert_eq!(json["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(
            json["choices"][0]["message"]["tool_calls"][0]["id"],
            "call_123"
        );
        assert_eq!(
            json["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
            "get_weather"
        );
    }

    #[test]
    fn serializes_typed_finish_reason_thinking_and_neutral_tool_call() {
        let response = rook_core::CompletionResponse {
            id: RequestId::new(),
            provider: shared_kernel::ProviderId::new("ollama"),
            model: ModelId::new("qwen3"),
            content: String::new(),
            content_blocks: vec![],
            thinking: Some("checking the key".to_string()),
            tool_calls: vec![MessageToolCall {
                id: None,
                name: "lookup".to_string(),
                arguments: serde_json::json!({"key": "value"}),
            }],
            finish_reason: Some(FinishReason::Length),
            usage: rook_core::TokenUsage {
                prompt_tokens: 1,
                completion_tokens: 2,
                total_tokens: 3,
                cache_read_tokens: None,
                cache_creation_tokens: None,
                reasoning_tokens: None,
                estimated_cost_usd: None,
            },
            latency_ms: 1,
            cache_hit: None,
        };

        let json = serde_json::to_value(OpenAIChatResponse::from(&response)).unwrap();
        assert_eq!(json["choices"][0]["finish_reason"], "length");
        assert_eq!(
            json["choices"][0]["message"]["reasoning_content"],
            "checking the key"
        );
        let call = &json["choices"][0]["message"]["tool_calls"][0];
        assert!(call["id"]
            .as_str()
            .is_some_and(|id| id.starts_with("call_")));
        assert_eq!(call["function"]["name"], "lookup");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(
                call["function"]["arguments"].as_str().unwrap()
            )
            .unwrap(),
            serde_json::json!({"key": "value"})
        );
    }

    #[test]
    fn assistant_tool_calls_convert_to_neutral_domain_calls() {
        let json = r#"{
            "model": "gpt-4o",
            "messages": [{
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_123",
                    "type": "function",
                    "function": {
                        "name": "get_weather",
                        "arguments": "{\"city\":\"Paris\"}"
                    }
                }]
            }]
        }"#;

        let req: OpenAIChatRequest = serde_json::from_str(json).expect("should deserialize");
        let domain: CompletionRequest = req.into();

        assert_eq!(domain.messages[0].role, Role::Assistant);
        assert_eq!(
            domain.messages[0].content,
            MessageContent::Text(String::new())
        );
        assert_eq!(
            domain.messages[0].tool_calls[0],
            MessageToolCall {
                id: Some("call_123".to_string()),
                name: "get_weather".to_string(),
                arguments: serde_json::json!({"city": "Paris"}),
            }
        );
    }

    #[test]
    fn assistant_message_preserves_every_structured_tool_call() {
        let json = r#"{
            "model": "gpt-4o",
            "messages": [{
                "role": "assistant",
                "content": "",
                "tool_calls": [
                    {"id":"call_1","type":"function","function":{"name":"first","arguments":"{\"a\":1}"}},
                    {"id":"call_2","type":"function","function":{"name":"second","arguments":"{\"b\":2}"}}
                ]
            }]
        }"#;

        let req: OpenAIChatRequest = serde_json::from_str(json).expect("should deserialize");
        let domain: CompletionRequest = req.into();
        let message = serde_json::to_value(&domain.messages[0]).unwrap();

        assert_eq!(message["tool_calls"].as_array().unwrap().len(), 2);
        assert_eq!(message["tool_calls"][0]["id"], "call_1");
        assert_eq!(message["tool_calls"][0]["name"], "first");
        assert_eq!(message["tool_calls"][1]["id"], "call_2");
        assert_eq!(message["tool_calls"][1]["name"], "second");
    }

    #[test]
    fn serializes_structured_streaming_tool_call_delta() {
        let chunk = StreamChunk {
            id: RequestId::new(),
            model: ModelId::new("gpt-4o"),
            delta: String::new(),
            thinking: None,
            tool_calls: vec![
                ToolCallDelta {
                    index: 2,
                    id: Some("call-2".to_string()),
                    function: ToolCallFunctionDelta {
                        name: Some("lookup".to_string()),
                        arguments: Some("{\"key\":".to_string()),
                    },
                },
                ToolCallDelta {
                    index: 3,
                    id: Some("call-3".to_string()),
                    function: ToolCallFunctionDelta {
                        name: Some("count".to_string()),
                        arguments: Some("{}".to_string()),
                    },
                },
            ],
            finish_reason: None,
            usage: None,
        };

        let json = serde_json::to_value(OpenAIChatCompletionChunk::from(&chunk)).unwrap();
        assert_eq!(json["choices"][0]["delta"]["tool_calls"][0]["index"], 2);
        assert_eq!(json["choices"][0]["delta"]["tool_calls"][0]["id"], "call-2");
        assert_eq!(
            json["choices"][0]["delta"]["tool_calls"][0]["type"],
            "function"
        );
        assert_eq!(
            json["choices"][0]["delta"]["tool_calls"][0]["function"]["name"],
            "lookup"
        );
        assert_eq!(
            json["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"],
            "{\"key\":"
        );
        assert_eq!(json["choices"][0]["delta"]["tool_calls"][1]["index"], 3);
        assert_eq!(json["choices"][0]["delta"]["tool_calls"][1]["id"], "call-3");
    }

    #[test]
    fn tool_role_message_converts_to_domain_tool_result() {
        let json = r#"{
            "model": "gpt-4o",
            "messages": [{
                "role": "tool",
                "tool_call_id": "call_123",
                "content": "{\"temperature\":20}"
            }]
        }"#;

        let req: OpenAIChatRequest = serde_json::from_str(json).expect("should deserialize");
        let domain: CompletionRequest = req.into();

        assert_eq!(domain.messages[0].role, Role::User);
        assert_eq!(
            domain.messages[0].content,
            MessageContent::ToolResult {
                tool_use_id: "call_123".to_string(),
                content: vec![MessageContent::Text(r#"{"temperature":20}"#.to_string())],
            }
        );
    }
}
