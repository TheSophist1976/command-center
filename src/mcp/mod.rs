pub mod cli;
pub mod oauth;
pub mod rpc;
pub mod store;
pub mod tools;

use axum::Router;

use crate::server::AppState;
use store::Store;

/// Shared state of the MCP listener.
pub struct McpState {
    pub store: Store,
    pub public_url: String,
    pub inner: Router,
    pub app: AppState,
}
