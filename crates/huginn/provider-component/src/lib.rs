#[cfg(target_arch = "wasm32")]
mod component {
    struct Component;

    fn memory_boundary() -> bool {
        const MAX_PAGES: usize = 64 * 1024 * 1024 / 65_536;
        let current_pages = core::arch::wasm32::memory_size(0);
        if current_pages > MAX_PAGES
            || core::arch::wasm32::memory_grow(0, MAX_PAGES - current_pages) == usize::MAX
        {
            return false;
        }
        core::arch::wasm32::memory_size(0) == MAX_PAGES
    }

    impl huginn_provider_bindings::exports::huginn::external_providers::provider::Guest for Component {
        fn descriptor() -> String {
            #[cfg(feature = "component-import")]
            huginn_provider_bindings::huginn::external_providers::host::ping();

            if cfg!(feature = "spin-descriptor") {
                loop {
                    std::hint::spin_loop();
                }
            }
            if cfg!(feature = "allocate-memory") {
                let memory = Vec::<u8>::with_capacity(80 * 1024 * 1024);
                std::hint::black_box(memory);
            }
            let id = if cfg!(feature = "overlong-provider-id") {
                "p".repeat(257)
            } else if cfg!(feature = "max-identifiers") {
                "p".repeat(256)
            } else if cfg!(feature = "openai-id") {
                "openai".into()
            } else if cfg!(feature = "secondary-provider-id") {
                "secondary-provider".into()
            } else {
                "fixture-provider".into()
            };
            let display_name = if cfg!(feature = "overlong-display-name") {
                "D".repeat(257)
            } else if cfg!(feature = "control-display-name") {
                "Fixture\u{0001} Provider".into()
            } else if cfg!(feature = "max-identifiers") {
                "D".repeat(256)
            } else {
                "Fixture Provider".into()
            };
            let inference_path = if cfg!(feature = "invalid-route") {
                "../escape".into()
            } else if cfg!(feature = "overlong-route") {
                "a".repeat(513)
            } else if cfg!(feature = "max-route") {
                "a".repeat(512)
            } else if cfg!(feature = "route-dot") {
                ".".into()
            } else if cfg!(feature = "route-parent-segment") {
                "api/../completion".into()
            } else if cfg!(feature = "route-empty-segment") {
                "api//completion".into()
            } else if cfg!(feature = "route-encoded-traversal") {
                "%2e%2e/escape".into()
            } else if cfg!(feature = "route-percent") {
                "api/%".into()
            } else if cfg!(feature = "route-backslash") {
                "api\\completion".into()
            } else if cfg!(feature = "route-leading-slash") {
                "/api/completion".into()
            } else if cfg!(feature = "route-scheme") {
                "https://provider.test/completion".into()
            } else if cfg!(feature = "route-authority") {
                "//provider.test/completion".into()
            } else if cfg!(feature = "route-query") {
                "api/completion?debug=true".into()
            } else if cfg!(feature = "route-fragment") {
                "api/completion#debug".into()
            } else if cfg!(feature = "route-nonascii") {
                "caf\u{00e9}/completion".into()
            } else {
                "chat/completions".into()
            };
            let authentication = if cfg!(feature = "empty-authentication") {
                "[]"
            } else if cfg!(feature = "duplicate-authentication") {
                r#"["none","none"]"#
            } else if cfg!(feature = "unknown-authentication") {
                r#"["oauth"]"#
            } else if cfg!(feature = "none-only") {
                r#"["none"]"#
            } else {
                r#"["none","api_key"]"#
            };
            let models = if cfg!(feature = "empty-models") {
                "[]".into()
            } else if cfg!(feature = "max-models") {
                model_list(1024, false)
            } else if cfg!(feature = "too-many-models") {
                model_list(1025, false)
            } else if cfg!(feature = "duplicate-model-ids") {
                model_list(2, true)
            } else if cfg!(feature = "overlong-model-id") {
                format!(r#"[{{"id":"{}","supports_tools":true}}]"#, "m".repeat(257))
            } else if cfg!(feature = "max-identifiers") {
                format!(r#"[{{"id":"{}","supports_tools":true}}]"#, "m".repeat(256))
            } else {
                r#"[{"id":"fixture-model","supports_tools":true}]"#.into()
            };
            let id_field = if cfg!(feature = "missing-id") {
                String::new()
            } else {
                format!("\"id\":{},", json_string(&id))
            };
            let models_field = if cfg!(feature = "missing-models") {
                String::new()
            } else {
                format!(",\"models\":{models}")
            };
            let unknown_field = if cfg!(feature = "unknown-metadata-field") {
                ",\"unexpected\":true"
            } else {
                ""
            };
            let mut descriptor = format!(
                "{{{id_field}\"display_name\":{},\"inference_path\":{},\"authentication\":{}{models_field}{unknown_field}}}",
                json_string(&display_name),
                json_string(&inference_path),
                authentication,
            );
            if cfg!(feature = "descriptor-exact") {
                descriptor.push_str(&" ".repeat(64 * 1024 - descriptor.len()));
            } else if cfg!(feature = "descriptor-oversized") {
                descriptor.push_str(&" ".repeat(64 * 1024 + 1 - descriptor.len()));
            }
            if cfg!(feature = "memory-boundary") && !memory_boundary() {
                return String::new();
            }
            if cfg!(feature = "memory-over-limit") && memory_boundary() {
                let _ = core::arch::wasm32::memory_grow(0, 1);
            }
            descriptor
        }

        fn encode_request(
            request_json: String,
        ) -> Result<
            String,
            huginn_provider_bindings::exports::huginn::external_providers::provider::CodecError,
        > {
            if cfg!(feature = "echo-request") {
                Ok(request_json)
            } else {
                Ok("{}".into())
            }
        }

        fn decode_event(
            event_json: String,
        ) -> Result<
            String,
            huginn_provider_bindings::exports::huginn::external_providers::provider::CodecError,
        > {
            if cfg!(feature = "spin-decode") {
                loop {
                    std::hint::spin_loop();
                }
            } else if cfg!(feature = "stream-amplify") {
                if event_json == "\"overflow\"" {
                    Ok("[]".into())
                } else {
                    let target_bytes = if event_json == "\"penultimate\"" {
                        1024 * 1024 - 1
                    } else {
                        1024 * 1024
                    };
                    let prefix = r#"[{"type":"text","text":""#;
                    let suffix = r#""}]"#;
                    let text = "x".repeat(target_bytes - prefix.len() - suffix.len());
                    Ok(format!("{prefix}{text}{suffix}"))
                }
            } else if cfg!(feature = "stream-interleave") {
                match event_json.as_str() {
                    "\"left-start\"" => Ok(r#"[{"type":"text","text":"left-text"},{"type":"tool_call_fragment","index":0,"id":"left-call"}]"#.into()),
                    "\"left-finish\"" => Ok(r#"[{"type":"tool_call_fragment","index":0,"name":"left-tool","arguments":"{\"side\":\"left\"}"},{"type":"finish","reason":"tool_calls"}]"#.into()),
                    "\"right-start\"" => Ok(r#"[{"type":"text","text":"right-text"},{"type":"tool_call_fragment","index":0,"id":"right-call"}]"#.into()),
                    "\"right-finish\"" => Ok(r#"[{"type":"tool_call_fragment","index":0,"name":"right-tool","arguments":"{\"side\":\"right\"}"},{"type":"finish","reason":"tool_calls"}]"#.into()),
                    _ => Ok("[]".into()),
                }
            } else if cfg!(feature = "stream-validation") {
                match event_json.as_str() {
                    "\"valid-finish\"" => {
                        Ok(r#"[{"type":"finish","reason":"stop"}]"#.into())
                    }
                    "\"missing-finish\"" => {
                        Ok(r#"[{"type":"text","text":"uncompleted"}]"#.into())
                    }
                    "\"unknown-finish\"" => {
                        Ok(r#"[{"type":"finish","reason":"unknown"}]"#.into())
                    }
                    "\"post-finish\"" => Ok(
                        r#"[{"type":"finish","reason":"stop"},{"type":"text","text":"late"}]"#.into(),
                    ),
                    "\"incomplete-tool\"" => Ok(
                        r#"[{"type":"tool_call_fragment","index":0,"id":"call-1"},{"type":"finish","reason":"tool_calls"}]"#.into(),
                    ),
                    _ => Ok("[]".into()),
                }
            } else if cfg!(feature = "stream-tool-fragments") {
                Ok(r#"[{"type":"tool_call_fragment","index":0,"id":"call-1"},{"type":"tool_call_fragment","index":0,"name":"lookup"},{"type":"tool_call_fragment","index":0,"arguments":"{\"q\":"},{"type":"tool_call_fragment","index":0,"arguments":"\"x\"}"},{"type":"finish","reason":"tool_calls"}]"#.into())
            } else if cfg!(feature = "stream-unknown-delta-field") {
                Ok(r#"[{"type":"text","text":"secret-text","extra":true}]"#.into())
            } else if cfg!(feature = "stream-usage") {
                Ok(r#"[{"type":"usage","input_tokens":10,"output_tokens":3},{"type":"finish","reason":"stop"}]"#.into())
            } else if cfg!(feature = "stream-basic") {
                Ok(r#"[{"type":"text","text":"fixture response"},{"type":"finish","reason":"stop"}]"#.into())
            } else {
                Ok("[]".into())
            }
        }
    }

    #[cfg(feature = "extra-export")]
    impl huginn_provider_bindings::exports::huginn::external_providers::extra::Guest for Component {
        fn ping() {}
    }

    fn model_list(count: usize, duplicate: bool) -> String {
        let models = (0..count)
            .map(|index| {
                let id = if duplicate {
                    "same".into()
                } else {
                    format!("model-{index}")
                };
                format!(r#"{{"id":"{id}","supports_tools":true}}"#)
            })
            .collect::<Vec<_>>()
            .join(",");
        format!("[{models}]")
    }

    fn json_string(value: &str) -> String {
        let mut output = String::from("\"");
        for character in value.chars() {
            match character {
                '\\' => output.push_str("\\\\"),
                '"' => output.push_str("\\\""),
                '\n' => output.push_str("\\n"),
                '\r' => output.push_str("\\r"),
                '\t' => output.push_str("\\t"),
                character if character.is_control() => {
                    output.push_str(&format!("\\u{:04x}", character as u32));
                }
                character => output.push(character),
            }
        }
        output.push('"');
        output
    }

    huginn_provider_bindings::export!(Component with_types_in huginn_provider_bindings);
}
