#!/usr/bin/env bash
# `make web-dev`: the web edition on one origin, http://localhost:<port>, for working on the web
# UI. The fake OpenID Connect provider signs in one person (SKOPOS_WEB_DEV_USER, default
# developer) in the group skopos-dev: scripts/web-kind-up.sh lets the server impersonate it,
# and the ClusterRoleBinding skopos-web-dev made here binds it to cluster-admin in the kind
# cluster only. The server reads one registry entry, the kind cluster with a token of the
# target chart's ServiceAccount, from tmp/web-dev/registry, and serves ui/dist-web, which
# Vite's watch build rewrites on every change: reload the page to see one. Ctrl-C stops the
# three. `make web-dev` runs scripts/kind-up.sh and scripts/web-kind-up.sh first.
set -euo pipefail

dev_group=skopos-dev
pids=()

# server_config <dir> <port> <issuer> <ui dir>: the server's config file.
server_config() {
  cat <<EOF
listen: 127.0.0.1:$2
publicUrl: http://localhost:$2
uiDir: '$4'
oidc:
  issuerUrl: $3
  clientId: skopos-web
  clientSecretFile: '$1/secrets/oidc-client-secret'
session:
  cookieKeyFile: '$1/secrets/cookie-key'
EOF
}

# entry_config <server>: the kind cluster's registry entry, for the developer's group.
entry_config() {
  cat <<EOF
displayName: kind
server: $1
credential:
  kind: serviceAccountToken
groups: [{name: $dev_group}]
EOF
}

cleanup() {
  for pid in ${pids[@]+"${pids[@]}"}; do
    kill "$pid" 2>/dev/null || true
  done
  # The server takes up to 25 s to stop. Waiting here keeps make, and the e2e lock it runs
  # under, until the three have stopped.
  for pid in ${pids[@]+"${pids[@]}"}; do
    wait "$pid" 2>/dev/null || true
  done
}

# Exits when one of the started processes is gone.
check_running() {
  for pid in ${pids[@]+"${pids[@]}"}; do
    if ! kill -0 "$pid" 2>/dev/null; then
      echo "web-dev: a process stopped; see $dir/logs" >&2
      exit 1
    fi
  done
}

# wait_for <seconds> <what> <command ...>: runs the command every half second until it succeeds.
wait_for() {
  local seconds="$1" what="$2"
  shift 2
  local tries=$((seconds * 2))
  while ! "$@" >/dev/null 2>&1; do
    check_running
    tries=$((tries - 1))
    if [ "$tries" -le 0 ]; then
      echo "web-dev: $what did not come within $seconds s; see $dir/logs" >&2
      exit 1
    fi
    sleep 0.5
  done
}

main() {
  cd "$(git rev-parse --show-toplevel)"
  config=e2e/.tmp/kubeconfig
  dir="$PWD/tmp/web-dev"
  port="${SKOPOS_WEB_DEV_PORT:-18080}"
  user="${SKOPOS_WEB_DEV_USER:-developer}"
  target_dir="${CARGO_TARGET_DIR:-$PWD/target}"
  if [ ! -f "$config" ]; then
    echo "web-dev: $config is missing; run scripts/kind-up.sh first" >&2
    exit 1
  fi
  rm -rf "$dir"
  mkdir -p "$dir/registry/kind" "$dir/secrets" "$dir/users" "$dir/logs"
  trap cleanup EXIT
  trap 'exit 130' INT TERM

  echo "web-dev: building skopos-server and skopos-fakeoidc"
  cargo build -p skopos-server -p skopos-fakeoidc --locked

  kubectl --kubeconfig "$config" create clusterrolebinding skopos-web-dev --clusterrole=cluster-admin \
    --group="oidc:$dev_group" --dry-run=client -o yaml | kubectl --kubeconfig "$config" apply -f - >/dev/null
  server="$(kubectl --kubeconfig "$config" config view --raw --minify -o 'jsonpath={.clusters[0].cluster.server}')"
  kubectl --kubeconfig "$config" config view --raw --minify \
    -o 'jsonpath={.clusters[0].cluster.certificate-authority-data}' | base64 -d > "$dir/registry/kind/ca.crt"
  (umask 077 && kubectl --kubeconfig "$config" --namespace skopos-web create token skopos-web --duration=24h > "$dir/registry/kind/token")
  entry_config "$server" > "$dir/registry/kind/config.yaml"
  printf '%s\n' fake-client-secret > "$dir/secrets/oidc-client-secret"
  od -An -tx1 -N32 /dev/urandom | tr -d ' \n' > "$dir/secrets/cookie-key"

  "$target_dir/debug/skopos-fakeoidc" "$user" "$dev_group" > "$dir/logs/fakeoidc.log" 2>&1 &
  pids+=("$!")
  wait_for 30 "the fake provider" grep -q '^issuer: ' "$dir/logs/fakeoidc.log"
  issuer="$(sed -n 's/^issuer: //p' "$dir/logs/fakeoidc.log")"
  server_config "$dir" "$port" "$issuer" "$PWD/ui/dist-web" > "$dir/config.yaml"

  rm -rf ui/dist-web
  (cd ui && exec node_modules/.bin/vite build --watch --mode web) > "$dir/logs/vite.log" 2>&1 &
  pids+=("$!")
  wait_for 180 "the web UI's first build" test -f ui/dist-web/index.html

  SKOPOS_SERVER_CONFIG="$dir/config.yaml" SKOPOS_SERVER_DEV_REGISTRY="$dir/registry" \
    SKOPOS_SERVER_USERS_ROOT="$dir/users" "$target_dir/debug/skopos-server" > "$dir/logs/server.log" 2>&1 &
  pids+=("$!")
  wait_for 30 "the server's /readyz" curl -fsS "http://127.0.0.1:$port/readyz"

  echo "web-dev: open http://localhost:$port as $user (group $dev_group); Ctrl-C stops it"
  # Until Ctrl-C, or until one of the three stops (bash 3.2 cannot wait for any one child).
  while :; do
    check_running
    sleep 1
  done
}

if [ "${BASH_SOURCE[0]}" = "$0" ]; then
  main "$@"
fi
