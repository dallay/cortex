#[cfg(target_arch = "wasm32")]
mod component {
    struct Component;

    impl huginn_tool_hook_bindings::exports::huginn::external_tool_hooks::hooks::Guest for Component {
        fn before(
            tool_name: String,
            _arguments_json: String,
        ) -> huginn_tool_hook_bindings::exports::huginn::external_tool_hooks::hooks::Verdict
        {
            use huginn_tool_hook_bindings::exports::huginn::external_tool_hooks::hooks::Verdict;

            match tool_name.as_str() {
                "large-output" => Verdict::Block("x".repeat(4097)),
                "trap" => panic!("fault fixture trap"),
                "spin" => loop {
                    core::hint::spin_loop();
                },
                _ => Verdict::Continue,
            }
        }
    }

    huginn_tool_hook_bindings::export!(Component with_types_in huginn_tool_hook_bindings);
}
