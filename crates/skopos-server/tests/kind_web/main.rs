//! The web server against the `skopos-e2e` kind cluster. The server runs in the test's process
//! (`support`, shared with `tests/server/`); its one registry entry is the kind cluster with a
//! token of the `skopos-web-target` chart's ServiceAccount, so every call reaches the real API
//! server under impersonation. `make test-kind` makes the cluster (`scripts/kind-up.sh`),
//! installs the chart (`scripts/web-kind-up.sh`) and runs these tests one at a time.

// This binary uses some of the helpers `tests/server/` shares; the others would warn.
#[path = "../server/support.rs"]
#[allow(dead_code)]
mod support;

mod cluster;
mod people;
mod system_names;
