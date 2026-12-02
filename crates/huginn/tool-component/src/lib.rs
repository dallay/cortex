#[cfg(target_arch = "wasm32")]
mod component {
    struct Component;

    impl huginn_tool_bindings::exports::huginn::external_tools::tools::Guest for Component {
        fn tool_definitions() -> String {
            let schema = r#"{"type":"object","properties":{"value":{"type":"string"}},"required":["value"],"additionalProperties":false}"#;
            let definitions = ["echo", "uppercase", "spin", "large", "large_error"]
                .into_iter()
                .map(|name| {
                    serde_json::json!({
                        "name": name,
                        "description": format!("Return the supplied value using {name}."),
                        "input_schema": schema,
                    })
                })
                .collect::<Vec<_>>();
            serde_json::to_string(&definitions).expect("serialize test tool manifest")
        }

        fn invoke(name: String, arguments: String) -> Result<String, String> {
            let arguments: serde_json::Value =
                serde_json::from_str(&arguments).map_err(|error| error.to_string())?;
            let value = arguments["value"]
                .as_str()
                .ok_or_else(|| "value must be a string".to_owned())?;
            match name.as_str() {
                "echo" => Ok(value.to_owned()),
                "uppercase" => Ok(value.to_uppercase()),
                "spin" => loop {
                    std::hint::spin_loop();
                },
                "large" => Ok("x".repeat(49_153)),
                "large_error" => Err("x".repeat(49_153)),
                _ => Err("unknown tool".into()),
            }
        }
    }

    huginn_tool_bindings::export!(Component with_types_in huginn_tool_bindings);
}
