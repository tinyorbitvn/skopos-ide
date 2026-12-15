//! Integration tests of the server. One binary, so every shared helper is used.

mod audit_lines;
mod call;
mod clusters;
mod commands;
mod deps;
mod events;
mod health;
mod kube_registry;
mod kube_stores;
mod lifecycle;
mod logout;
mod people;
mod refresh;
mod registry_changes;
mod session_api;
mod sign_in;
mod static_files;
mod streams;
mod support;
mod timed_save;
mod tolerance;
mod wire_fixtures;
mod ws;
