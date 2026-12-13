//! The SkoposIDE web server: sign-in, sessions and the wire protocol of the web page.

pub mod audit;
pub mod client;
pub mod clock;
pub mod commands;
pub mod config;
pub mod cookies;
pub mod credentials;
pub mod guards;
pub mod health;
pub mod maintenance;
pub mod oidc;
pub mod options;
pub mod production;
pub mod readiness;
pub mod registry;
pub mod routes;
pub mod secret;
pub mod server;
pub mod session_api;
pub mod sessions;
pub mod state;
pub mod static_files;
pub mod transport;
pub mod users;
pub mod wire;
