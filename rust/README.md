# bma-sdk (Rust)

Rust client for the BMA (BeeOS Managed Agents) API, version 5. Every
operation of the public contract
[`contracts/bma/v5/bma.openapi.yaml`](../contracts/bma/v5/bma.openapi.yaml) is a
method under `client.beta()`: agents, environments, sessions and their events,
files, skills, vaults, memory stores, user profiles, models, the organization
administration, machines, machine pools, desktop and terminal sessions and the
rest. Types and services are generated; the HTTP layer (authentication,
retries, timeouts, pagination, event streams, errors) is this crate.

```toml
[dependencies]
bma-sdk = "5"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
futures-util = "0.3"
```

Rust 1.85 or newer, Tokio. Use it on a server only: the API key is a tenant
credential. End users get single-use desktop or terminal tickets instead.

## Quick start

`Client::new()` reads `BMA_API_KEY`, `BMA_BASE_URL` (the origin, e.g.
`http://127.0.0.1:58080` for a self-hosted stack; default
`https://api.beeos.ai`) and `BMA_PROJECT_ID` (header `bma-workspace-id`,
needed when the key can see more than one project). It never reads the
`ANTHROPIC_*` variables, so no other provider's key is sent to BMA.

```rust,no_run
use bma_sdk::Client;
use bma_sdk::types::{
    EventParams, SessionCreateParams, SessionCreateParamsAgent, SessionEventSendParams, StreamSessionEvents,
    TextBlock, UserMessageEventParams, UserMessageEventParamsContentItem,
};
use futures_util::StreamExt;

# async fn run(agent_id: String, environment_id: String) -> Result<(), bma_sdk::Error> {
let client = Client::new()?;
let session = client
    .beta()
    .sessions()
    .create(SessionCreateParams {
        agent: SessionCreateParamsAgent::String(agent_id),
        environment_id,
        budget: None,
        executor_config: None,
        harness: None,
        initial_events: None,
        metadata: None,
        model_override: None,
        placement: None,
        resources: None,
        title: None,
        vault_ids: None,
    })
    .await?;

// Open the stream first, then send. A dropped stream resumes with Last-Event-ID.
let mut stream = client.beta().sessions().events().stream(&session.id, Default::default()).await?;
let text = UserMessageEventParamsContentItem::TextBlock(TextBlock { text: "Start the task.".into(), ..Default::default() });
let message = UserMessageEventParams { content: vec![text], ..Default::default() };
client
    .beta()
    .sessions()
    .events()
    .send(&session.id, SessionEventSendParams { events: vec![EventParams::UserMessageEventParams(message)] })
    .await?;
while let Some(event) = stream.next().await {
    match event? {
        StreamSessionEvents::AgentMessageEvent(message) => println!("{:?}", message.content),
        StreamSessionEvents::SessionStatusIdleEvent(_) => break,
        _ => {}
    }
}
# Ok(())
# }
```

Runnable examples: [`examples/session.rs`](examples/session.rs) (create a
session, `send_and_stream`, print the reply) and
[`examples/machines.rs`](examples/machines.rs) (every machine, page after page).

## Requests

A method returns a request; `.await` sends it. Set per-request options before
awaiting:

| Option | Client default | Per request |
| --- | --- | --- |
| Project scope (`bma-workspace-id`) | `ClientBuilder::project`, `BMA_PROJECT_ID`; `client.with_project(id)` for a copy | `.project(id)` |
| Retries after the first attempt (408, 409, 429, 5xx, connection errors; `retry-after-ms` / `retry-after` up to 60 s, else backoff 0.5–8 s with jitter) | 2 (`ClientBuilder::max_retries`) | `.max_retries(n)` |
| Timeout of each attempt (event streams have none) | 600 s (`ClientBuilder::timeout`) | `.timeout(d)` |
| `Idempotency-Key` | Machine, pool, desktop, terminal, fork, vault, credential, skill, user profile, token, web search and fetch creates send a random key per call, so retries resend the same key | `.idempotency_key(k)` |
| Headers | `ClientBuilder::default_header` | `.header(name, value)` |
| HTTP client (proxy, TLS roots) | `ClientBuilder::http_client(reqwest::Client)` | |

Agent, environment and session creates get no key automatically; pass one to
make such a create safe to retry. A multipart upload (`files().upload`,
`skills().create`, `skills().versions().create`, built with
`bma_sdk::multipart::Form`) is sent once, without retries.

## Types

`bma_sdk::types` holds every schema of the contract, named as in the contract
without the `BetaManagedAgents` / `Beta` prefix (`types::Session`,
`types::AgentMessageEvent`). Request parameters are structs: path parameters
are method arguments, the body and the query parameters are one struct each
(`MachineListParams { limit: Some(20), ..Default::default() }`).

- A property that may be absent or null is an `Option`. In request bodies a
  property that may be left out **or** sent as null is `Option<Option<T>>`:
  `None` leaves it out, `Some(None)` sends null (for example to revoke a
  session's model override).
- String enums are open: `Other(String)` holds a value this version does not
  know. Unions of objects (events, content blocks, tools) end with
  `Unknown(serde_json::Value)`, so an event type added later still parses.
- Discriminators are tag types (`types::tags::UserMessage`) that only accept
  their value; `Default::default()` fills them.
- BMA's own members of the official objects (an environment's `machine_pool_id`,
  a session's `harness`, an event's `sequence`) are typed fields; a member a
  struct does not know is kept in its `extra` map.

## Lists

`list(...)` returns one `Page<T>` (`data`, `next_page`) when awaited; pass
`next_page` back as the `page` parameter. `into_stream()` returns every item of
every page, fetching pages as it is read:

```rust,no_run
# async fn run(client: bma_sdk::Client) -> Result<(), bma_sdk::Error> {
use futures_util::TryStreamExt;
let sessions: Vec<_> = client.beta().sessions().list(Default::default()).into_stream().try_collect().await?;
# Ok(())
# }
```

## Event streams

`sessions().events().stream(id, params)` returns the session's event frames.
When the connection drops or the server ends the stream, it reconnects with
`Last-Event-ID` and returns every event once. One durable BMA event (one
`sequence`) projects into several frames that share the sequence and the
server resumes after a whole sequence, so the client resumes after the
*previous* sequence and skips the frames it already returned (by event id).
Up to 5 failed attempts in a row, backoff 0.5–8 s; an API error other than
408/409/429/5xx, or an `error` event, ends it. Drop the stream to stop.
`.last_event_id(sequence)` starts after a sequence.

**Send, then stream.** A caller that sends first must not open a live-only
stream afterwards: an executor can write the turn's first frames before the
stream opens. `events().send_and_stream(id, body, params)` sends, reads the
`resume_cursor` of the `user.message` (the session's last sequence before the
send) and opens the stream with `Last-Event-ID` set to it, so the first frames
are this message and its turn. Without a cursor the stream starts at
`Last-Event-ID: 0` and `replayed` is true: pick this turn by `input_id`.

## Errors

Every call returns `Result<T, bma_sdk::Error>`:

| Variant | When |
| --- | --- |
| `Api(ApiError)` | the API answered with an error after any retries, or a stream sent an `error` event; `status`, `error_type`, `code`, `message`, `request_id`, `body` |
| `Timeout`, `Connection` | after any retries |
| `Decode` | a successful body did not match the contract's type (`path` names where) |
| `InvalidRequest`, `Config`, `Stream` | the request could not be built, the client is not configured, a stream could not be resumed |

`err.code()` is BMA's reason (`error.code`, e.g. `idempotency_key_reused`);
branch on it rather than on the message. `err.status()` is the HTTP status.

## Development

The types (`src/generated/types.rs`), the services
(`src/generated/resources.rs`) and the contract tests (`tests/examples.rs`,
`tests/fixtures/examples.json`: every response example of the contract must
parse and keep its fields) come from `../tools/generate.sh` through
[`tools/sdkgen/rsgen.py`](../tools/sdkgen/rsgen.py); never edit them by hand.
The extension operations are named by
[`sdk.resources.yaml`](../contracts/bma/v5/sdk.resources.yaml), the others by
[`sdk.core-resources.yaml`](../contracts/bma/v5/sdk.core-resources.yaml);
generation fails on an operation that neither names.

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Live tests against staging create and remove a session; they refuse to run
against `api.beeos.ai` (set `BMA_API_KEY`, `BMA_BASE_URL`, `BMA_PROJECT_ID`,
`BMA_AGENT_ID`, `BMA_ENVIRONMENT_ID`):

```bash
BMA_INTEGRATION=1 cargo test --test staging -- --nocapture
```
