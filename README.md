# bma-sdk

Go, TypeScript, Python and Rust clients for the BMA (BeeOS Managed Agents) API,
version 5.0. The client covers the whole public API under `client.beta`:
agents, environments, sessions and their events, files, skills, vaults and
memory stores, plus machines, machine pools and grants, desktop and terminal
sessions and their tickets, model providers, personal access tokens and the
rest. Everything is generated from the public contract
[`contracts/bma/v5/bma.openapi.yaml`](contracts/bma/v5/bma.openapi.yaml);
the HTTP layer (authentication, retries, timeouts, pagination, streaming,
errors) is the dependency listed per language below.

| Language | Module / package | HTTP layer (dependency) | Client |
| --- | --- | --- | --- |
| Go | [`github.com/beeos-ai/bma-sdk/v5`](v5) | `anthropic-sdk-go/v2` v2.7.0 | `bmasdk.NewClient(...)` |
| TypeScript | [`@beeos-ai/bma-sdk`](typescript) | `@anthropic-ai/sdk` 1.6.0 | `new BmaClient({ apiKey, baseURL })` |
| Python | [`bma-sdk`](python) | `anthropic` 2.6.0 | `Bma(...)` / `AsyncBma(...)` |
| Rust | [`bma-sdk`](rust) (crates.io) | this crate (reqwest, Tokio); every operation is generated | `bma_sdk::Client::new()` |

The SDKs are for **servers** only (ADR 0025 B1): the API key is a tenant
credential. End users get scoped desktop or terminal tickets instead. BMA-owned
WebSocket tickets are single-use; LiveKit access tokens support SDK reconnect.

> The Executor Protocol SDK (executor, harness and agent ends) is
> [`beeos-ai/bma-executor-sdk`](https://github.com/beeos-ai/bma-executor-sdk).

## Quick start

All four read `BMA_API_KEY`, `BMA_BASE_URL` (the origin, e.g.
`http://127.0.0.1:58080` for a self-hosted stack; default `https://api.beeos.ai`) and
`BMA_PROJECT_ID` (header `bma-workspace-id`, needed when the key can see more
than one project). They never read the `ANTHROPIC_*` variables or the
dependency's credential profiles, so no other provider's key is sent to BMA.

TypeScript (`npm install @beeos-ai/bma-sdk`; Node.js 20+, ESM):

```ts
import { BmaClient } from "@beeos-ai/bma-sdk";

const client = new BmaClient({ apiKey: process.env.BMA_API_KEY, baseURL: process.env.BMA_BASE_URL });

const session = await client.beta.sessions.create({ agent: agentId, environment_id: environmentId });

// Open the stream first, then send. A dropped stream resumes with Last-Event-ID.
const stream = await client.beta.sessions.events.stream(session.id);
await client.beta.sessions.events.send(session.id, {
  events: [{ type: "user.message", content: [{ type: "text", text: "Start the task." }] }],
});
for await (const event of stream) {
  if (event.type === "agent.message") console.log(event.content);
  else if (event.type === "session.status_idle") break;
}

// Machines and terminals, same client
const machines = client.beta.machines.list({ limit: 20 }); // auto-paging
const ticket = await client.beta.terminalSessions.tickets.create(terminalId, {});
```

Python (`pip install bma-sdk`; Python 3.10+):

```python
from bma_sdk import Bma

client = Bma()  # BMA_API_KEY, BMA_BASE_URL, BMA_PROJECT_ID

session = client.beta.sessions.create(agent=agent_id, environment_id=environment_id)

with client.beta.sessions.events.stream(session.id) as stream:
    client.beta.sessions.events.send(
        session.id,
        events=[{"type": "user.message", "content": [{"type": "text", "text": "Start the task."}]}],
    )
    for event in stream:
        if event.type == "agent.message":
            print(event.content)
        elif event.type == "session.status_idle":
            break

for machine in client.beta.machines.list(limit=20):  # auto-paging
    print(machine.id)
ticket = client.beta.terminal_sessions.tickets.create(terminal_id)
```

Go (`go get github.com/beeos-ai/bma-sdk/v5`; Go 1.25+):

```go
client := bmasdk.NewClient() // BMA_API_KEY, BMA_BASE_URL, BMA_PROJECT_ID
session, err := client.Beta.Sessions.New(ctx, anthropic.BetaSessionNewParams{ /* … */ })
pager := client.Beta.Machines.ListAutoPaging(ctx, bmasdk.MachineListParams{})
```

Rust (`cargo add bma-sdk`; Rust 1.85+, Tokio):

```rust
let client = bma_sdk::Client::new()?; // BMA_API_KEY, BMA_BASE_URL, BMA_PROJECT_ID
let session = client.beta().sessions().create(params).await?;
let machines = client.beta().machines().list(Default::default()).into_stream(); // auto-paging
```

See [`v5/README.md`](v5/README.md), [`typescript/README.md`](typescript/README.md),
[`python/README.md`](python/README.md) and [`rust/README.md`](rust/README.md) for each language.

## Typed fields, streams, idempotency

| | Go | TypeScript | Python |
| --- | --- | --- | --- |
| Read `model_override`, `harness` (session, agent), `desktop`, `machine` (environment), `sequence`, `input_id` (events) | `SessionExtensions(s)`, `AgentExtensions`, `EnvironmentExtensions`, `EventExtensions` | `sessionExtensions(s)`, `agentExtensions`, `environmentExtensions`, `eventExtensions` | `session_extensions(s)`, `agent_extensions`, `environment_extensions`, `event_extensions` |
| Write them on create / update | request options `WithSessionModelOverride(…)`, `WithSessionModelOverridePatch`, `WithSessionModelOverrideRevoke()`, `WithHarness`, `WithEnvironmentDesktop` | typed fields of the params: `model_override`, `harness`, `desktop` (`null` revokes the override) | `**session_options(model_override=…, harness=…)`, `**agent_options(harness=…)`, `**environment_options(desktop=…)` (typed `extra_body`) |
| BMA's error reason (`error.code`) | `ErrorCode(err)` | `errorCode(err)` | `error_code(err)` |
| Project scope | `bmasdk.WithProject(id)` | `{ project }` option | `project=` argument |
| Idempotency key | `bmasdk.WithIdempotencyKey(k)` | header `Idempotency-Key` in the call's `headers` | `idempotency_key=` argument (extension creates only) |

- **Event stream resumption.** `sessions.events.stream` returns the session's
  event frames. When the connection drops or the server ends the
  stream, it reconnects with `Last-Event-ID` and returns every event once. One
  durable BMA event (one `sequence`) projects into several frames that share
  the sequence and the server resumes after a whole sequence, so the client
  resumes after the *previous* sequence and skips the frames it already
  returned (by event id). Up to 5 failed attempts in a row, backoff 0.5–8 s; an
  API error other than 408/409/429/5xx, or closing/aborting the stream, ends it.
  The non-resuming stream stays reachable (Go
  `Events.BetaSessionEventService.StreamEvents`, TypeScript
  `Events.prototype.stream.call(client.beta.sessions.events, …)`, Python
  `Events.stream(client.beta.sessions.events, …)`).
- **Send, then stream: `sendAndStream` starts at the cursor read before the send.**
  The usual pattern opens the stream and then sends. A caller that sends
  first (a worker that subscribes on its own schedule, a reconnecting
  backend) must not open a live-only stream afterwards: a queued input is
  admitted asynchronously and an executor can write the turn's first frames
  before the stream opens, so they are lost. The `user.message` send response
  carries `resume_cursor` (the session's last event sequence before the
  send, `0` for an empty session). The helper sends, reads that cursor and opens the resuming
  stream with `Last-Event-ID` set to it, so the first frames are this
  message's `user.message` and its turn (SSE `Last-Event-ID` semantics: the
  stream continues after that id). Reconnects after that reuse the cursor
  until a durable frame arrives, then resume as above.

  | | Go | TypeScript | Python |
  |---|---|---|---|
  | Helper | `Events.SendAndStream(ctx, id, sendParams, streamParams) (*SentStream, error)` | `events.sendAndStream(id, body, params?, options?) → { sent, stream, replayed }` | `events.send_and_stream(id, events=…) → SentStream(sent, stream, replayed)` (also `AsyncBma`) |

  Without a cursor the helper does not guess "from now": for a
  `user.message` the server omits it only when no safe cursor is known (an
  idempotent replay whose input is not admitted yet), and the stream then
  starts at `Last-Event-ID: 0` and replays the session from its first event;
  `Replayed` / `replayed` is true, and the caller picks its turn by
  `input_id` (the send response id is the input, `ain_…`). A send with no
  `user.message` (an interrupt) has no cursor to read and streams from the
  server's default position (new events only). A send error returns no
  stream. Callers that manage the stream themselves open it with
  `Last-Event-ID: <resume_cursor>` by hand (TypeScript `{ headers: {
  'Last-Event-ID': … } }`, Python `extra_headers`, Go `option.WithHeader`).
- **Idempotency.** Machine, pool, desktop, terminal and ticket creates
  (`machines.create`, `terminalSessions.create`, tickets, …) send a random
  `Idempotency-Key` once per call, so the automatic retries resend the same
  key. Agent, environment and session creates get no key automatically; pass
  one yourself to make such a create safe to retry.
- **Errors** are the dependency's error classes (`*anthropic.Error`,
  `APIError` / `NotFoundError`…, `anthropic.APIStatusError`…); `ErrorCode` /
  `errorCode` / `error_code` returns BMA's reason.
- Known server gap (staging, 2026-11-08): a stream resumed with
  `Last-Event-ID` replays the durable events but not the `session.status_*`
  events the list derives for them (ids `sesst_…`, e.g. the
  `session.status_idle` of `requires_action`). Do not rely on that idle after a
  reconnect.

## Resources

Agents, environments, sessions, session events, files, skills, vaults, memory
stores, user profiles and models use the dependency's services:
`Beta.Agents.New(ctx, params)` in Go, `beta.agents.create(params)` in
TypeScript, `beta.agents.create(*, name=…, model=…)` in Python. The other
resources are generated services that follow the same naming:

All three languages; names in each language's case, e.g.
`desktop_sessions.acquire_control`:

| Resource | Methods |
| --- | --- |
| `beta.machines` | `create`, `retrieve`, `update`, `list`, `delete`, `resume`, `pause`, `restore`, `getCapabilities` |
| `beta.machines.executorTokens` | `create`, `list`, `revoke` |
| `beta.machines.backups` | `list` |
| `beta.machinePools` | `create`, `retrieve`, `update`, `list`, `delete` |
| `beta.machinePools.grants` | `retrieve`, `list` |
| `beta.desktopSessions` | `create`, `retrieve`, `close`, `acquireControl`, `renewControl`, `releaseControl`, `handbackControl`, `sendActions`, `screenshot`, `keepalive` |
| `beta.desktopSessions.tickets` | `create` (purpose `watch`) |
| `beta.desktopSessions.viewers` | `revoke` |
| `beta.terminalSessions` | `create`, `retrieve`, `list`, `close` |
| `beta.terminalSessions.tickets` | `create` (purpose `connect`) |
| `beta.modelProviders` (`.models`), `beta.models.grants` | `create`, `retrieve`, `update`, `list`, `delete` (grants: `create`, `list`, `delete`) |
| `beta.sessions.toolGrants`, `beta.sessions.executor` | `list`, `revoke`; `revoke` |
| `beta.organizationAPIKeys` | `create` (list, retrieve and update are `beta.organization.apiKeys`) |
| `beta.personalAccessTokens` | `create`, `list`, `revoke` |
| `beta.myInvites` | `list`, `accept`, `decline` |
| `beta.mcpOAuthAuthorizations` | `create`, `retrieve`, `complete` |
| `beta.mcpServers` | `refresh` |

Go names the get method `Get`; TypeScript and Python name it `retrieve`. Path parameters are positional; the request body fields
are keyword arguments in Python and one params object in TypeScript and Go.
Not exposed: routes BMA does not serve (see [MIGRATION](MIGRATION.md#3x--40)) and the native `/api/v1` resources of
1.x; see [MIGRATION.md](MIGRATION.md).

Limitation: the Python `with_raw_response` / `with_streaming_response`
wrappers cover the dependency's services only; the generated services return
parsed models. In every language the dependency's credential features
(profiles, federation) are disabled: authentication is the BMA API key.

## Versions

5.0.0 uses one version for all three languages (Go module `…/v5`, npm, PyPI)
and one release tag, `v5.0.0`. See [the 4.x migration guide](MIGRATION.md#4x--50).

| | bma-sdk 5.0.0 |
| --- | --- |
| BMA contract | the public `api/openapi/bma.openapi.yaml` at the source commit recorded in [`contracts/bma/v5/lock.json`](contracts/bma/v5/lock.json) |
| API | `/v1` |
| Dependencies | anthropic-sdk-go/v2 v2.7.0, @anthropic-ai/sdk 1.6.0, anthropic 2.6.0 (exact pins; an upgrade is a PR with the staging tests) |
| Runtimes | Go 1.25+ (required by anthropic-sdk-go/v2), Node.js 20+ (ESM), Python 3.10+ |

Go 4.x (`v4/`), 3.x (`v3/`) and 2.x (`v2/`) and their contract snapshots are frozen; published 2.x, 3.x and 4.x packages
and tags remain available. Go 1.x (root module, npm and PyPI 1.0.1) is frozen at tag `v1.0.1`; the 1.x
README and sources are at that tag. Release notes: [CHANGELOG](CHANGELOG.md).

## Development

```bash
./tools/generate.sh                                  # regenerate Go, TypeScript and Python
uv run --no-project --with pyyaml --with jsonschema \
  python tools/check_contract.py
(cd v5 && go vet ./... && go test -race ./...)
(cd typescript && npm ci && npm run build && npm test)
(cd python && uv run pytest -q && uv run pyright)
```

`tools/generate.sh` needs Python 3 with PyYAML, Go 1.25+, Node 20+ and uv; it
pins oapi-codegen v2.7.0 (Go models), openapi-typescript 7.13.0 (TypeScript
types) and ruff (formatting of the Python output). The extension services come
from the extension operations of the contract (`tools/sdkgen/extensions_input.py`)
plus [`contracts/bma/v5/sdk.resources.yaml`](contracts/bma/v5/sdk.resources.yaml)
through [`tools/sdkgen`](tools/sdkgen) (`go2gen.py`, `ts2gen.py`, `py2gen.py`);
an unmapped operation fails the generation. Never edit generated files by
hand. Refresh the contract with
`python3 tools/bundle_contract.py --source <beeos-managed-agents checkout>`.

Live tests against staging (they create and remove an environment, an agent and
a session, and refuse to run against `api.beeos.ai`; set
`BMA_API_KEY`, `BMA_BASE_URL`, `BMA_PROJECT_ID`, `BMA_ORG_ID`, and
`no_proxy='*'` behind a proxy):

```bash
(cd v5 && BMA_INTEGRATION=1 go test -run TestStaging -v -timeout 20m ./...)
(cd typescript && BMA_INTEGRATION=1 npm test)
(cd python && BMA_INTEGRATION=1 uv run pytest tests/test_staging.py -s)
```

## Release

One tag `v<version>` releases all three languages at the same version: it must
be on `main`, and [`tools/check_versions.sh`](tools/check_versions.sh) checks it
against `typescript/package.json`, `python/pyproject.toml` (the Python client
reads its version from the installed metadata) and the constants
`typescript/src/version.ts` and `v5/client.go` (CI runs the same check without a
tag). [`release.yaml`](.github/workflows/release.yaml) first runs
[`ci.yaml`](.github/workflows/ci.yaml) (regenerate every SDK with no diff,
contract drift check, Go, TypeScript and Python tests), then publishes.

| Channel | Publishes | Credentials |
| --- | --- | --- |
| Go | nothing; the module `…/v5` comes from the tag (directory `v5/`) | none |
| npm | `@beeos-ai/bma-sdk` with provenance | secret `NPM_TOKEN` in the `releases` environment |
| PyPI | `bma-sdk` | a PyPI Trusted Publisher on `bma-sdk`: owner `beeos-ai`, repository `bma-sdk`, workflow `release.yaml`, environment `releases` |

## License

Apache License 2.0. See [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).
