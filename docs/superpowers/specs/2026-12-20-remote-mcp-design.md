# Remote MCP server for Claude Duet — design

Status: **implemented** (corrected to match the built code)

## Intent and why

Mark wants Claude Duet (the Claude app on phone and web) to read and work
Command Center items: look at the queue, add and update tasks, post in task
threads, and so on, without being at the machine. Duet runs in the cloud and
reaches tools only through remote MCP connectors added by URL, so a local
stdio server cannot work. Command Center therefore needs a remote MCP endpoint
over HTTPS with authentication.

## Goals

- Duet can connect to Command Center as a custom connector and use it from
  phone or web.
- Read: tasks, queue, threads, notes, projects, people.
- Work: add and edit tasks (including work status), complete and reopen, post
  in threads (answer, feedback, message, approve), append to notes, read
  service runs and pause or resume services.
- Every change goes through `src/lifecycle.rs`, so invalid moves are refused
  exactly as the CLI refuses them.
- Only Mark can connect. Revoking access is one command.

## Non-goals

- Multi-user support, or acting as a named agent profile.
- Deleting tasks, editing projects/people, or touching the Todoist token (can
  be added later).
- A second copy of the data. It reads and writes the same `tasks.db`.

## Anti-goals (failure even if it works)

- `/api` (the web UI backend, which has no authentication) reachable from the
  internet.
- Any request answered without a valid OAuth token.
- A public endpoint that starts without a passphrase configured.

## Constraints and findings

- `task serve` binds `127.0.0.1:4287`, validates `Host`, and has no auth. It
  relies on being local-only.
- Write handlers serialize through an in-process lock; other processes writing
  the database are not coordinated (README, "Known limitation"). The MCP
  endpoint should therefore live in the `task serve` process.
- Tailscale is installed on the machine (`omarchy`, tailnet `tail431c5d`).
  `tailscale serve` already proxies `https://omarchy.tail431c5d.ts.net/` to
  `127.0.0.1:4288` (tailnet only). The Funnel setup must not disturb that.
- Claude custom connectors authenticate remote servers with OAuth 2.0/2.1
  (PKCE S256, dynamic client registration). Verified against Anthropic's
  connector docs on 2026-12-20; see "Open items" for the confirmed details.
- The web API acts as the human. Humans do not ask questions in a thread; they
  answer, give feedback, send a message, or approve (`ThreadPost { kind, text }`).
  `service_run` records a run as the assigned agent and is refused for a human.
- Tailscale Funnel needs Funnel enabled for the node in the tailnet policy, and
  only serves on ports 443, 8443 and 10000.

## Approaches considered

1. **Separate remote-MCP binary.** Isolated, but a second writer outside the
   server's lock. Rejected.
2. **`/mcp` on the existing listener.** A tunnel would expose the
   unauthenticated `/api`. Rejected.
3. **Second listener inside `task serve` (chosen).** A separate port serves
   only the MCP and OAuth routes, sharing state and lock with the web UI. The
   tunnel points only at that port.

Reaching the internet: **Tailscale Funnel** (Mark's choice).

## Design

### Listener

- New listener on `127.0.0.1:4289` (override `TASK_MCP_PORT`), started by
  `task serve` only when both `mcp-public-url` (config) and a passphrase are
  set. Otherwise it stays off and `task serve` logs why.
- Routes: `POST /mcp` (Streamable HTTP, JSON responses, no sessions),
  `/.well-known/oauth-protected-resource`,
  `/.well-known/oauth-authorization-server`, `POST /register`,
  `GET|POST /authorize`, `POST /token`. Nothing else, and no static files.
- The `Host` check accepts the configured public hostname only.

### Funnel

- `tailscale funnel --bg --https=8443 http://127.0.0.1:4289` gives
  `https://omarchy.tail431c5d.ts.net:8443`, leaving the existing tailnet-only
  `serve` on 443 alone. The connector URL is that address plus `/mcp`.
- `task mcp setup` prints the exact commands and the URL to paste into Duet; it
  does not run `tailscale` itself.

### Auth

- OAuth 2.1 authorization code with PKCE (S256 only), dynamic client
  registration, refresh tokens. `/register` accepts exactly the redirect URIs
  `https://claude.ai/api/mcp/auth_callback` and
  `https://claude.com/api/mcp/auth_callback`; loopback redirects only when
  `TASK_MCP_ALLOW_LOCAL_REDIRECT=1`. At most 20 clients are registered.
- `/authorize` shows a consent page that requires the passphrase. Wrong
  attempts are rate limited.
- Passphrase stored as a salted hash; access and refresh tokens stored as
  SHA-256 hashes, in the config directory with `0600` permissions.
- Short access tokens (1 hour), refresh tokens rotate.
- Commands: `task mcp set-passphrase`, `task mcp status`, `task mcp revoke`
  (deletes all tokens and clients).

### MCP surface

Hand-written JSON-RPC on the existing axum stack: `initialize`, `ping`,
`tools/list`, `tools/call`, and the `notifications/initialized` notification
(answered `202` with no body). `initialize` echoes `2025-03-26`, `2025-06-18` or
`2025-11-25` and otherwise answers `2025-06-18`. No new MCP dependency (my call; the surface is
small).

Tools (read-only hint set on reads, destructive hint off on all):

- Read: `list_tasks`, `get_task`, `next_tasks(agent)` (reuses `commands::next`
  / `agent::queue_json`), `thread_show`, `list_notes`,
  `list_projects`, `list_people`, `service_runs(id)`.
- Work: `add_task`, `edit_task` (also sets work status), `complete_task`,
  `reopen_task`, `thread_post(id, kind, text)` (kind: answer, feedback,
  message, approve), `append_note`, `service_pause(id)`, `service_resume(id)`.

Duet acts as Mark, not as an agent profile: `done` is allowed, and
`TASK_AGENT` is not used. Tool handlers execute through the in-process web router (the same handlers
the web UI hits, so `lifecycle.rs` rules apply), not the CLI. There is no
`read_note` tool; notes are listed and appended to only.

### Docs

Update `AGENTS.md` and the README for the new commands and config key (per
`CLAUDE.md`).

## Testing

- OAuth flow end to end against a temp database: discovery, registration, PKCE
  authorize with passphrase, token, refresh, revoke.
- Unauthenticated and expired-token requests are rejected.
- The MCP port never serves `/api` or static files.
- Each tool: success path plus lifecycle refusal where relevant.
- Listener stays off without config.

## Left to the builder

Exact token lifetimes, the consent page markup, tool argument names beyond
those in the CLI, and error text.

## Open items

Verified 2026-12-20 against Anthropic's connector docs:

- Auth guide: https://claude.com/docs/connectors/building/authentication.md
- Build guide: https://claude.com/docs/connectors/building.md
- Adding a custom connector: https://claude.com/docs/connectors/custom/add-unlisted.md

Confirmed:

- **OAuth**: supported types are OAuth 2.0 with DCR (`oauth_dcr`), CIMD
  (`oauth_cimd`), Anthropic-held client credentials, static headers, or none.
  Claude follows the MCP authorization specs 2025-03-26, 2025-06-18 and
  2025-11-25. "OAuth 2.1" is not a stated requirement; the flow is
  authorization code + PKCE with rotating refresh tokens, which the plan meets.
- **Dynamic client registration (RFC 7591)**: supported by default; it is one of
  the options in the custom connector dialog ("Automatic registration (DCR)").
  Not strictly required (CIMD or a user-entered client ID also work), so
  `/register` as planned is sufficient. DCR registers Claude as a public client
  (no secret), registration is `application/json`.
- **Callback URL (exact)**: `https://claude.ai/api/mcp/auth_callback` for
  claude.ai web, Desktop, mobile and Cowork. Claude Code uses loopback
  `http://localhost:<port>/callback` / `http://127.0.0.1:<port>/callback`
  (port ignored); not needed for Duet but harmless to accept.
- **PKCE**: `S256` sent on every authorization request. Metadata should
  advertise `"code_challenge_methods_supported": ["S256"]`.
- **Discovery**: an unauthenticated request must get `401` with
  `WWW-Authenticate: Bearer resource_metadata="<url>"` (a header on a 200 is
  ignored). Protected resource metadata `resource` must equal the MCP URL the
  user enters exactly, including the path (`.../mcp`); Claude uses only the
  first entry of `authorization_servers`. RFC 8414 authorization server metadata
  is required.
- **Token endpoint**: must accept `application/x-www-form-urlencoded`; return
  RFC 6749 `invalid_grant` for a dead refresh token; rotate refresh tokens and
  return the new one in the same response. Claude refreshes on 401 and up to 5
  minutes before expiry. Discovery, registration and token endpoints must
  answer within 10 s (30 s for refresh).
- **Transports**: Streamable HTTP (recommended); legacy HTTP+SSE also supported
  but being deprecated. A URL ending `/sse` selects SSE, so the endpoint stays
  `/mcp`. Claude connects from Anthropic's infrastructure over the public
  internet.
- **Static bearer token**: supported as "request headers"/API key on custom
  connectors (Free through Enterprise). Not used here (OAuth chosen), but a
  fallback if the OAuth flow misbehaves. On an OAuth connector `Authorization`
  cannot be set as a header.
- **Limits**: tool result about 150,000 characters; 240 s per tool call.
- Not supported by Claude: resource subscriptions, sampling.

Unconfirmed:

- **`Host` header through Tailscale Funnel**: it is unverified that Funnel
  forwards the public `Host` header to the backend. The listener returns 403 for
  any other `Host`, so if every request is 403 after setup this is the likely
  cause. No `X-Forwarded-Host` handling is built.
- **Consent redirect under CSP**: it is unverified in a real browser that the
  post-approval redirect survives the consent page's CSP
  `form-action 'self' https://claude.ai https://claude.com`. Complete consent
  from Chrome and from Safari or a phone.
- **Protocol versions for the MCP wire protocol**: the docs name the three
  authorization spec versions above but do not state which `protocolVersion`
  Claude sends in `initialize`. The built server echoes `2025-03-26`,
  `2025-06-18` or `2025-11-25` and otherwise answers `2025-06-18`. Revisit if
  the connector fails at `initialize`.
- **`https://claude.com/api/mcp/auth_callback`**: a search-result summary of
  Anthropic's support article said Claude's callback may move to the `claude.com`
  host and that allowlists should include both. The developer docs fetched
  list only the `claude.ai` URL, and the support article page could not be
  fetched. Built: both exact strings are accepted; no other redirect URIs for Claude.
- **Funnel port 8443**: the docs say the server must be reachable "on port 443".
  Whether a connector URL with an explicit `:8443` port is accepted was not
  stated. If adding the connector fails, serve Funnel on 443 instead (which
  would replace the tailnet-only `serve` on 443) or test first.
- Whether the support article lists additional Claude callback URLs: not
  confirmed.

Other:

- Enabling Funnel for the node in the tailnet policy is Mark's one-time step.
