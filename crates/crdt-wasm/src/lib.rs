pub mod client;
pub mod dto;

pub use client::{WasmCrdtClient, inspect_wire_frame};

use wasm_bindgen::prelude::*;

/// Initializes panic hook for browser console debugging.
#[wasm_bindgen(start)]
pub fn init_wasm_panic_hook() {
    console_error_panic_hook::set_once();
}

/// Returns the CRDT engine + wire protocol banner.
#[wasm_bindgen]
#[must_use]
pub fn crdt_engine_banner() -> String {
    format!(
        "crdt-core v{} / wire v{}",
        crdt_core::engine_version(),
        crdt_wire::wire_protocol_version()
    )
}
