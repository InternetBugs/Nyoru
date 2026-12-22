//! Shared Agent tool contracts for the local CLI and the headless gateway.
#[cfg(feature = "local-credentials")]
pub mod credentials;
pub mod mcp;
pub mod operations;

pub const MAX_INPUT: usize = 4 * 1024 * 1024;

pub fn unknown_result() -> serde_json::Value {
    serde_json::json!({"ok":false, "code":"RESULT_UNKNOWN", "message":"No confirmed daemon response. Check state before continuing. Do not retry writes."})
}
