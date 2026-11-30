#[cfg(all(target_arch = "wasm32", feature = "extra-export"))]
mod bindings {
    wit_bindgen::generate!({
        path: "../plugin-api/wit/experimental-providers-extra",
        world: "external-provider",
        pub_export_macro: true,
    });
}

#[cfg(all(
    target_arch = "wasm32",
    not(feature = "extra-export"),
    feature = "component-import"
))]
mod bindings {
    wit_bindgen::generate!({
        path: "../plugin-api/wit/experimental-providers-import",
        world: "external-provider",
        pub_export_macro: true,
    });
}

#[cfg(all(
    target_arch = "wasm32",
    not(feature = "extra-export"),
    not(feature = "component-import"),
    feature = "version-2"
))]
mod bindings {
    wit_bindgen::generate!({
        path: "../plugin-api/wit/experimental-providers-v2",
        world: "external-provider",
        pub_export_macro: true,
    });
}

#[cfg(all(
    target_arch = "wasm32",
    not(feature = "extra-export"),
    not(feature = "component-import"),
    not(feature = "version-2")
))]
mod bindings {
    wit_bindgen::generate!({
        path: "../plugin-api/wit/experimental-providers",
        world: "external-provider",
        pub_export_macro: true,
    });
}

#[cfg(target_arch = "wasm32")]
pub use bindings::*;
