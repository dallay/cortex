#[cfg(target_arch = "wasm32")]
mod component {
    struct Component;

    impl huginn_tool_hook_bindings::exports::huginn::external_tool_hooks::hooks::Guest for Component {
        fn before(
            tool_name: String,
            _arguments: String,
        ) -> huginn_tool_hook_bindings::exports::huginn::external_tool_hooks::hooks::Verdict
        {
            use huginn_tool_hook_bindings::exports::huginn::external_tool_hooks::hooks::Verdict;

            if tool_name == "shell" {
                Verdict::Block("blocked by external WASM hook".into())
            } else {
                Verdict::Continue
            }
        }
    }

    huginn_tool_hook_bindings::export!(Component with_types_in huginn_tool_hook_bindings);
}
