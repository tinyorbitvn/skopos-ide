#!/usr/bin/env bash
# Installs deploy/charts/skopos-web-target into the skopos-e2e kind cluster that
# scripts/kind-up.sh makes: the server's ServiceAccount skopos-web in the namespace skopos-web,
# allowed to impersonate any user and the groups below only. Each group carries the server's
# default groups prefix `oidc:`. The kind tests' outsider group
# (crates/skopos-server/tests/kind_web/cluster.rs, OUTSIDER) is left out on purpose, so the API
# server refuses to let the server impersonate it; skopos-dev is `make web-dev`'s group.
# Safe to run again.
set -euo pipefail
command -v helm >/dev/null || { echo "web-kind-up: helm is not installed" >&2; exit 1; }
cd "$(git rev-parse --show-toplevel)"
config=e2e/.tmp/kubeconfig
if [ ! -f "$config" ]; then
  echo "web-kind-up: $config is missing; run scripts/kind-up.sh first" >&2
  exit 1
fi
groups='oidc:skopos-kind-viewers,oidc:skopos-kind-nobody,oidc:skopos-dev'
helm upgrade --install skopos-web-target deploy/charts/skopos-web-target \
  --kubeconfig "$config" --namespace default --set "groups={$groups}" >/dev/null
echo "web-kind-up: skopos-web-target installed for $groups"
