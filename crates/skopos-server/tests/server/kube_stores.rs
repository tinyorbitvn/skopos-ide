//! Tests of the session and settings stores on Kubernetes (package F2), with the fake API
//! server as the pod's own.

mod configmaps;
mod fixture;
mod logs;
mod mirror;
mod secrets;
mod through_server;
mod watch;
mod wiring;
