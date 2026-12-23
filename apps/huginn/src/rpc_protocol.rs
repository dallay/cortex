use crate::rpc_input::RpcReadError;
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RpcRequest {
    pub(crate) id: u64,
    pub(crate) command: String,
    #[serde(default)]
    pub(crate) prompt: Option<String>,
    #[serde(default)]
    pub(crate) text: Option<String>,
    #[serde(default)]
    pub(crate) operation_id: Option<u64>,
}

#[derive(Debug)]
pub(crate) struct RpcRequestError {
    pub(crate) id: Value,
    pub(crate) code: &'static str,
    pub(crate) message: &'static str,
}

pub(crate) fn parse_request(line: &str) -> Result<RpcRequest, RpcRequestError> {
    let value = serde_json::from_str::<Value>(line).map_err(|_| RpcRequestError {
        id: Value::Null,
        code: "invalid_json",
        message: "The request is not valid JSON.",
    })?;
    let id = value
        .get("id")
        .and_then(Value::as_u64)
        .map(Value::from)
        .unwrap_or(Value::Null);
    serde_json::from_value(value).map_err(|_| RpcRequestError {
        id,
        code: "invalid_request",
        message: "The request has an invalid shape or unsupported fields.",
    })
}

pub(crate) fn error_frame(id: Value, code: &str, message: &str) -> Value {
    serde_json::json!({
        "type": "response",
        "id": id,
        "ok": false,
        "error": {"code": code, "message": message},
    })
}

pub(crate) fn read_error(error: &RpcReadError) -> (&'static str, &'static str) {
    match error {
        RpcReadError::TooLarge => (
            "line_too_large",
            "The JSONL request exceeds the 2 MiB limit.",
        ),
        RpcReadError::InvalidUtf8 => ("invalid_utf8", "The JSONL request is not valid UTF-8."),
        RpcReadError::Io => ("input_error", "The JSONL input could not be read."),
    }
}
