#!/usr/bin/env bash
# Starts the web image the way deploy/charts/skopos-web runs it (read-only root, no
# capabilities, user 65532, the config file, the secrets folder and the state folder at the
# chart's paths) and checks /healthz, /readyz, the page, the image's user and its CA bundle.
# The provider's address cannot be reached, so the server stays not ready: the check needs no
# network. Usage: scripts/web-image-smoke.sh [image]; the default is what `make web-image`
# builds. It never pulls (`--pull=never`), so a missing image fails at once with "No such image".
set -euo pipefail
for tool in docker curl; do command -v "$tool" >/dev/null || { echo "web-image-smoke: $tool is not installed" >&2; exit 1; }; done
cd "$(git rev-parse --show-toplevel)"
image="${1:-skopos-web:dev}"
dir="$PWD/tmp/web-image-smoke"
container=""
probe=""

cleanup() {
  if [ -n "$container" ]; then docker rm -f "$container" >/dev/null 2>&1 || true; fi
  if [ -n "$probe" ]; then docker rm -f "$probe" >/dev/null 2>&1 || true; fi
  rm -rf "$dir"
}
trap cleanup EXIT

fail() {
  echo "web-image-smoke: $*" >&2
  if [ -n "$container" ]; then docker logs "$container" 2>&1 | tail -n 40 >&2 || true; fi
  exit 1
}

rm -rf "$dir"
mkdir -p "$dir/secrets"
cat > "$dir/config.yaml" <<'EOF'
listen: 0.0.0.0:8080
publicUrl: http://localhost:8080
uiDir: /usr/share/skopos/ui
oidc:
  issuerUrl: http://127.0.0.1:9
  clientId: skopos-web
EOF
printf 'smoke-client-secret\n' > "$dir/secrets/oidc-client-secret"
od -An -tx1 -N32 /dev/urandom | tr -d ' \n' > "$dir/secrets/cookie-key"
# The container's user 65532 reads these through the bind mounts.
chmod 0755 "$dir" "$dir/secrets"
chmod 0644 "$dir/config.yaml" "$dir/secrets/oidc-client-secret" "$dir/secrets/cookie-key"

container="$(docker run -d --pull=never --read-only --cap-drop ALL --security-opt no-new-privileges \
  --tmpfs /var/lib/skopos:uid=65532,gid=65532,mode=0700 \
  --mount "type=bind,src=$dir/config.yaml,dst=/etc/skopos/config.yaml,readonly" \
  --mount "type=bind,src=$dir/secrets,dst=/etc/skopos/secrets,readonly" \
  -p 127.0.0.1::8080 "$image")"
# A server that refuses its config exits at once; `docker port` then fails, and `fail` still
# prints the container's log.
address="$(docker port "$container" 8080/tcp 2>/dev/null | sed -n 1p || true)"
[ -n "$address" ] || fail "no published port for 8080 (the container may have stopped)"

healthy=""
for _ in $(seq 1 60); do
  [ "$(docker inspect --format '{{.State.Running}}' "$container")" = "true" ] || fail "the container stopped"
  if [ "$(curl -fsS "http://$address/healthz" 2>/dev/null || true)" = "ok" ]; then
    healthy=yes
    break
  fi
  sleep 0.5
done
[ -n "$healthy" ] || fail "/healthz did not answer ok within 30 s"

ready="$(curl -s -o /dev/null -w '%{http_code}' "http://$address/readyz" || true)"
[ "$ready" = "503" ] || fail "/readyz answered $ready; 503 was expected while the provider is unreachable"
page="$(curl -fsS "http://$address/")" || fail "/ did not answer"
case "$page" in
  *'<div id="root"></div>'*) ;;
  *) fail "/ is not the web UI's page" ;;
esac

user="$(docker image inspect --format '{{.Config.User}}' "$image")"
[ "$user" = "65532:65532" ] || fail "the image runs as '$user'"
probe="$(docker create --pull=never "$image")"
docker cp -L "$probe:/etc/ssl/certs/ca-certificates.crt" "$dir/ca-certificates.crt" >/dev/null 2>&1 \
  || fail "the image has no /etc/ssl/certs/ca-certificates.crt"
grep -q 'BEGIN CERTIFICATE' "$dir/ca-certificates.crt" || fail "the image has no CA bundle"

size="$(docker image inspect --format '{{.Size}}' "$image")"
echo "web-image-smoke: $image passed ($((size / 1000000)) MB)"
