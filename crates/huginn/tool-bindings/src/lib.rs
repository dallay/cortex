#[cfg(target_arch = "wasm32")]
mod bindings {
    wit_bindgen::generate!({
        path: "../plugin-api/wit/experimental-tool-extension",
        world: "extension",
        pub_export_macro: true,
    });
}

#[cfg(target_arch = "wasm32")]
pub use bindings::*;
