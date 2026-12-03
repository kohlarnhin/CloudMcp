#!/bin/sh
# Smoke test for the headless Linux CLI: the management socket, rpc and the Landlock sandbox.
# Usage: scripts/linux-smoke.sh path/to/cloudmcp
set -eu
bin=$(realpath "$1")
work=$(mktemp -d)
export CLOUDMCP_DATA_DIR="$work/data"
trap 'kill $(cat "$work/pid" 2>/dev/null) 2>/dev/null || true; rm -rf "$work"' EXIT
mkdir -p "$work/ws" "$work/outside"
"$bin" config set port 18787
"$bin" dir add "$work/ws" --name ws
"$bin" serve > "$work/serve.log" 2>&1 &
echo $! > "$work/pid"
for _ in $(seq 50); do [ -S "$CLOUDMCP_DATA_DIR/admin.sock" ] && break; sleep 0.1; done
echo '{"cmd":"snapshot"}' | "$bin" rpc | grep -q '"server_running":true'
echo '{"cmd":"browse_dirs","args":{"path":"/"}}' | "$bin" rpc | grep -q '"ok"'
test "$(stat -c %a "$CLOUDMCP_DATA_DIR/admin.sock")" = 600
# A change made through the CLI reaches the running service.
token=$("$bin" token --rotate)
echo '{"cmd":"get_token"}' | "$bin" rpc | grep -q "$token"

spec=$(printf '{"read":["/usr","/bin","/lib","/lib64","/etc"],"write":["%s","/dev"]}' "$work/ws")
"$bin" --landlock "$spec" -- /bin/sh -c "echo ok > '$work/ws/inside'"
test -s "$work/ws/inside"
if "$bin" --landlock "$spec" -- /bin/sh -c "echo bad > '$work/outside/file'" 2>/dev/null; then
  echo "Landlock did not block a write outside the authorized directory" >&2; exit 1
fi
if "$bin" --landlock "$spec" -- /bin/sh -c "cat '$CLOUDMCP_DATA_DIR/cloudmcp.sqlite3' >/dev/null" 2>/dev/null; then
  echo "Landlock did not block reading the data directory" >&2; exit 1
fi
echo "linux smoke test passed"
