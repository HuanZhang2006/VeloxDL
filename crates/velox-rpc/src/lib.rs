#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

pub mod auth;
pub mod routes;
pub mod server;
pub mod ws;

pub use auth::{
    default_token_path, generate_token, is_allowed_origin, load_or_create_token,
    verify_token_constant_time, DEFAULT_RPC_PORT,
};
pub use server::{
    build_rpc_router, start_rpc_server, start_rpc_server_with_hooks, AppState, FocusWindowHook,
    RpcServerHandle,
};
