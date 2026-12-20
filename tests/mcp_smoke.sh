#!/usr/bin/env bash
# End-to-end smoke test of the remote MCP endpoint against a built `task` binary.
# Builds nothing. Usage: TASK_BIN=target/debug/task tests/mcp_smoke.sh
set -euo pipefail

TASK_BIN="${TASK_BIN:-target/debug/task}"
[ -x "$TASK_BIN" ] || { echo "FAIL: task binary not found or not executable: $TASK_BIN" >&2; exit 1; }
for tool in curl openssl jq python3; do
  command -v "$tool" >/dev/null || { echo "FAIL: missing required tool: $tool" >&2; exit 1; }
done

TMP="$(mktemp -d)"
SERVER_PID=""
cleanup() {
  if [ -n "$SERVER_PID" ]; then kill "$SERVER_PID" 2>/dev/null || true; wait "$SERVER_PID" 2>/dev/null || true; fi
  rm -rf "$TMP"
}
trap cleanup EXIT

fail() { echo "FAIL: $*" >&2; exit 1; }
free_port() { python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])'; }

export TASK_FILE="$TMP/tasks.db"
export TASK_CONFIG_FILE="$TMP/config.md"
export TASK_SERVER_PORT="$(free_port)"
export TASK_MCP_PORT="$(free_port)"
unset TASK_AGENT || true

CB="https://claude.ai/api/mcp/auth_callback"
BASE="http://127.0.0.1:$TASK_MCP_PORT"
PASS="smoke-test-passphrase-123"
TITLE="smoke test task $$"
H=(-H "Host: localhost")

"$TASK_BIN" config set mcp-public-url https://localhost >/dev/null
"$TASK_BIN" mcp set-passphrase "$PASS" >/dev/null

"$TASK_BIN" serve >"$TMP/serve.log" 2>&1 &
SERVER_PID=$!

for _ in $(seq 1 100); do
  curl -s -o /dev/null "${H[@]}" "$BASE/.well-known/oauth-protected-resource" && break
  kill -0 "$SERVER_PID" 2>/dev/null || { cat "$TMP/serve.log" >&2; fail "task serve exited early"; }
  sleep 0.1
done
curl -s -o /dev/null "${H[@]}" "$BASE/.well-known/oauth-protected-resource" || fail "MCP listener did not come up"
echo "ok: listener up on $BASE"

# No token -> 401.
code=$(curl -s -o /dev/null -w '%{http_code}' "${H[@]}" -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}' "$BASE/mcp")
[ "$code" = 401 ] || fail "tools/list without token: expected 401, got $code"
echo "ok: no token -> 401"

# /api is not served on the MCP port.
code=$(curl -s -o /dev/null -w '%{http_code}' "${H[@]}" "$BASE/api/tasks")
[ "$code" = 404 ] || fail "/api/tasks on MCP port: expected 404, got $code"
echo "ok: /api/tasks -> 404"

# Register.
CLIENT_ID=$(curl -s "${H[@]}" -H 'Content-Type: application/json' \
  -d "{\"redirect_uris\":[\"$CB\"],\"client_name\":\"smoke\"}" "$BASE/register" | jq -r '.client_id // empty')
[ -n "$CLIENT_ID" ] || fail "registration returned no client_id"
echo "ok: registered client"

# PKCE S256.
VERIFIER=$(openssl rand -base64 48 | tr -d '=+/\n' | cut -c1-64)
CHALLENGE=$(printf '%s' "$VERIFIER" | openssl dgst -sha256 -binary | openssl base64 -A | tr '+/' '-_' | tr -d '=')

# Authorize (approve with passphrase); never follow the redirect.
LOC=$(curl -s -i "${H[@]}" --data-urlencode "response_type=code" --data-urlencode "client_id=$CLIENT_ID" \
  --data-urlencode "redirect_uri=$CB" --data-urlencode "code_challenge=$CHALLENGE" \
  --data-urlencode "code_challenge_method=S256" --data-urlencode "state=smoke" \
  --data-urlencode "passphrase=$PASS" "$BASE/authorize" | tr -d '\r' | awk 'tolower($1)=="location:"{print $2}')
case "$LOC" in "$CB"\?*) ;; *) fail "authorize did not redirect to the callback (Location: '$LOC')" ;; esac
CODE=$(printf '%s' "$LOC" | sed -n 's/.*[?&]code=\([^&]*\).*/\1/p')
[ -n "$CODE" ] || fail "no code in Location: $LOC"
echo "ok: authorize issued a code"

# Token.
TOKEN=$(curl -s "${H[@]}" --data-urlencode "grant_type=authorization_code" --data-urlencode "code=$CODE" \
  --data-urlencode "client_id=$CLIENT_ID" --data-urlencode "redirect_uri=$CB" \
  --data-urlencode "code_verifier=$VERIFIER" "$BASE/token" | jq -r '.access_token // empty')
[ -n "$TOKEN" ] || fail "token endpoint returned no access_token"
echo "ok: got access token"

rpc() { curl -s "${H[@]}" -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' -d "$1" "$BASE/mcp"; }

proto=$(rpc '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"smoke","version":"0"}}}' | jq -r '.result.protocolVersion // empty')
[ -n "$proto" ] || fail "initialize returned no protocolVersion"
echo "ok: initialize ($proto)"

n=$(rpc '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' | jq '.result.tools | length')
[ "$n" = 16 ] || fail "tools/list: expected 16 tools, got $n"
echo "ok: tools/list -> 16 tools"

res=$(rpc "$(jq -n --arg t "$TITLE" '{jsonrpc:"2.0",id:3,method:"tools/call",params:{name:"add_task",arguments:{title:$t}}}')")
[ "$(printf '%s' "$res" | jq -r '.result.isError')" = false ] || fail "add_task failed: $res"
echo "ok: add_task"

"$TASK_BIN" list --file "$TASK_FILE" | grep -qF "$TITLE" || fail "task '$TITLE' not found in 'task list'"
echo "ok: task visible via CLI"

echo "PASS"
