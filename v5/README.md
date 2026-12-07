# bma-sdk Go 5.0

`github.com/beeos-ai/bma-sdk/v5` (package `bmasdk`) is the complete BMA client
for servers:

- Agents, environments, sessions, session events and resources, files,
  skills, vaults and memory stores use the services and types of
  [anthropic-sdk-go](https://github.com/anthropics/anthropic-sdk-go), the
  HTTP layer this module is built on (pinned at v2.7.0):
  `client.Beta.Sessions.New` takes and returns
  `anthropic.BetaSessionNewParams` / `*anthropic.BetaManagedAgentsSession`.
- Machines, machine pools and grants, desktop and terminal sessions with
  their tickets, model providers, personal access tokens, invites and MCP
  OAuth authorizations are generated services from the public contract
  (`contracts/bma/v5/bma.openapi.yaml`, operations with
  `x-bma-extension: true`) and sit next to them under `client.Beta`.
- BMA fields those types do not declare (`model_override`, `harness`,
  `desktop`, `machine`, `sequence`, `input_id`, …) are typed:
  `bmasdk.SessionExtensions(session)`, `EnvironmentExtensions`,
  `AgentExtensions`, `EventExtensions` read them, and
  `bmasdk.WithSessionModelOverride`, `WithHarness`, `WithEnvironmentDesktop`
  write them on create and update.

Requires Go 1.25 or later (required by anthropic-sdk-go/v2). The 1.x native
client (`github.com/beeos-ai/bma-sdk`, repository root) and the 2.x, 3.x and
4.x modules (`v2/`, `v3/`, `v4/`) are frozen. See [the 4.x migration
guide](../MIGRATION.md#4x--50).

> Server-side only. The API key is a tenant credential; end-user clients
> (browser, desktop app, phone) never get it. Give them a scoped ticket
> (`DesktopSessions.Tickets.New`, `TerminalSessions.Tickets.New`) instead.
> BMA-owned WebSocket tickets are single-use; LiveKit tokens support SDK reconnect.

## Install

```bash
go get github.com/beeos-ai/bma-sdk/v5
```

## Quick start

```go
import (
	"github.com/anthropics/anthropic-sdk-go/v2"
	"github.com/anthropics/anthropic-sdk-go/v2/option"
	bmasdk "github.com/beeos-ai/bma-sdk/v5"
)

client := bmasdk.NewClient(
	option.WithAPIKey(apiKey),                                // default BMA_API_KEY
	option.WithBaseURL("http://127.0.0.1:58080"),   // origin; default BMA_BASE_URL, else https://api.beeos.ai
	bmasdk.WithProject(projectID),                            // bma-workspace-id; default BMA_PROJECT_ID
)

session, err := client.Beta.Sessions.New(ctx, anthropic.BetaSessionNewParams{
	Agent:         anthropic.BetaSessionNewParamsAgentUnion{OfString: anthropic.String(agentID)},
	EnvironmentID: environmentID,
}, bmasdk.WithIdempotencyKey(requestID))

// Open the stream, then send. A dropped stream resumes by itself.
stream := client.Beta.Sessions.Events.StreamEvents(ctx, session.ID, anthropic.BetaSessionEventStreamParams{})
defer stream.Close()
_, err = client.Beta.Sessions.Events.Send(ctx, session.ID, anthropic.BetaSessionEventSendParams{
	Events: []anthropic.BetaManagedAgentsEventParamsUnion{{OfUserMessage: &anthropic.BetaManagedAgentsUserMessageEventParams{
		Content: []anthropic.BetaManagedAgentsUserMessageEventParamsContentUnion{{OfText: &anthropic.BetaManagedAgentsTextBlockParam{Text: "hello"}}},
	}}},
})
for stream.Next() {
	ev := stream.Current()
	ext, _ := bmasdk.EventExtensions(ev) // ext.Sequence, ext.ErrorCode, ...
	switch ev.Type {
	case "agent.custom_tool_use":
		// run the tool, then Send a user.custom_tool_result with CustomToolUseID: ev.ID
	case "session.status_idle":
		if ev.StopReason.Type != "requires_action" {
			return
		}
	}
}

// Or send first: SendAndStream opens the stream at the cursor read before the
// send (resume_cursor), so frames an executor wrote before the stream
// opened are not lost. res.Replayed is true when the server gave no cursor and
// the stream starts at Last-Event-ID 0 (pick your turn by ext.InputID).
res, err := client.Beta.Sessions.Events.SendAndStream(ctx, session.ID, sendParams, anthropic.BetaSessionEventStreamParams{})
if err == nil {
	defer res.Stream.Close()
	// res.Sent is the send response; res.Stream yields this message's user.message first
}

// Machines and terminals
machines := client.Beta.Machines.ListAutoPaging(ctx, bmasdk.MachineListParams{Limit: bmasdk.Ptr[int64](50)})
for machines.Next() {
	m := machines.Current()
	_ = m
}
term, err := client.Beta.TerminalSessions.New(ctx, bmasdk.TerminalSessionNewParams{MachineID: machineID})
ticket, err := client.Beta.TerminalSessions.Tickets.New(ctx, term.ID, bmasdk.TerminalSessionTicketNewParams{})
// hand ticket.Ticket, ticket.WsURL and ticket.Subprotocol to the end-user client; never log the ticket
```

## Behavior

| Topic | bma-sdk 5.0 |
|---|---|
| Credentials | `BMA_API_KEY`, `BMA_BASE_URL`, `BMA_PROJECT_ID`; never reads `ANTHROPIC_*`; base URL always BMA |
| Auth header | `option.WithAPIKey` → `Authorization: Bearer` (2.x); BMA accepts it and `x-api-key` |
| Errors | `*anthropic.Error` (`bmasdk.Error`): `StatusCode`, `RequestID`, `Type()`, `Message`; BMA's reason with `bmasdk.ErrorCode(err)` (`error.code`) |
| Retries | 2 retries on 408/409/429/5xx and connection errors, `x-should-retry`, `retry-after(-ms)`; `option.WithMaxRetries` |
| Idempotency | extension creates and actions that accept it send a random `Idempotency-Key` (the same on every retry); `bmasdk.WithIdempotencyKey` sets it for any call |
| Pagination | anthropic-sdk-go `PageCursor` for agents, sessions and the other resources above; generated services return `*bmasdk.Page[T]` (`Data`, `NextPage`, `GetNextPage`) and `*bmasdk.PageAutoPager[T]` (`Next`, `Current`, `Err`, `Index`, `All`) |
| Event stream | `Sessions.Events.StreamEvents` resumes a dropped stream with `Last-Event-ID` (the `sequence` before the last frame's; frames already returned are skipped), up to 5 attempts in a row with backoff 0.5–8 s; API errors other than 408/409/429/5xx end it. `Sessions.Events.BetaSessionEventService.StreamEvents` does not reconnect |

Known server gap (staging, 2026-11-08): a stream resumed with `Last-Event-ID`
replays the durable events but not the `session.status_*` events the list
derives for them (ids `sesst_…`, e.g. the `session.status_idle` of
`requires_action`). Do not rely on that idle after a reconnect: the
`agent.custom_tool_use` event is enough to answer.

## Methods

`Beta.Agents`, `Beta.Environments`, `Beta.Sessions` (`Resources`, `Threads`,
`Events`), `Beta.Files`, `Beta.Skills` (`Versions`), `Beta.Vaults`
(`Credentials`), `Beta.MemoryStores`, `Beta.UserProfiles` and `Beta.Models`
are the anthropic-sdk-go v2.7.0 services with their signatures
(`New`, `Get`, `Update`, `List`, `ListAutoPaging`, `Delete`, `Archive`, …);
`Beta.Sessions.Events.StreamEvents` resumes a dropped stream (above).

Generated services (named by the same rules: `New/Get/Update/List/ListAutoPaging/Delete`, path actions in CamelCase, sub-resources as nested services, path parameters positional, one params value):

| Resource | Methods |
|---|---|
| `Beta.Machines` | `New(ctx, MachineNewParams, ...)`, `Get(ctx, machineID, ...)`, `Update(ctx, machineID, MachineUpdateParams, ...)`, `List(ctx, MachineListParams, ...)`, `ListAutoPaging`, `Delete(ctx, machineID, MachineDeleteParams, ...)`, `Resume`, `Pause`, `Restore(ctx, machineID, MachineRestoreParams, ...)`, `GetCapabilities(ctx, machineID, ...)` |
| `Beta.Machines.ExecutorTokens`, `Beta.Machines.Backups` | `New`, `List`, `Revoke`; `List` |
| `Beta.MachinePools` | `New`, `Get`, `Update`, `List`, `ListAutoPaging`, `Delete` |
| `Beta.MachinePools.Grants` | `Get(ctx, poolID, grantID, ...)`, `List`, `ListAutoPaging` |
| `Beta.DesktopSessions` | `New`, `Get`, `Close`, `AcquireControl`, `RenewControl`, `ReleaseControl`, `HandbackControl`, `SendActions`, `Screenshot`, `Keepalive` |
| `Beta.DesktopSessions.Tickets` | `New(ctx, desktopSessionID, DesktopSessionTicketNewParams, ...) (*Ticket, error)` (purpose `watch`) |
| `Beta.DesktopSessions.Viewers` | `Revoke(ctx, desktopSessionID, viewer, ...)` |
| `Beta.TerminalSessions` | `New`, `Get`, `List`, `ListAutoPaging`, `Close` |
| `Beta.TerminalSessions.Tickets` | `New(ctx, terminalSessionID, TerminalSessionTicketNewParams, ...) (*Ticket, error)` (purpose `connect`) |
| `Beta.ModelProviders` (`.Models`), `Beta.Models.Grants` | `New`, `Get`, `Update`, `List`, `Delete` (grants: `New`, `List`, `Delete`) |
| `Beta.Sessions.ToolGrants`, `Beta.Sessions.Executor` | `List`, `Revoke`; `Revoke` |
| `Beta.OrganizationAPIKeys` | `New` (list, get and update are `Beta.Organization.APIKeys`) |
| `Beta.PersonalAccessTokens` | `New`, `List`, `Revoke` |
| `Beta.MyInvites` | `List`, `Accept`, `Decline` |
| `Beta.MCPOAuthAuthorizations` | `New`, `Get`, `Complete` |
| `Beta.MCPServers` | `Refresh(ctx, MCPServerRefreshParams, ...)` |

In the generated services optional fields are pointers (`bmasdk.Ptr`) rather than `param.Opt` (the models come
from oapi-codegen); methods without a query or body take no params value.

## Development

`./tools/generate.sh` regenerates `generated_models.go` (oapi-codegen v2.7.0)
and `generated_resources.go` (`tools/sdkgen/go2gen.py`, resource map
`contracts/bma/v5/sdk.resources.yaml`; an unmapped operation fails). Refresh
the contract from a checkout of beeos-ai/beeos-managed-agents with
`python3 tools/bundle_contract.py --source <checkout>`.

```bash
cd v5 && go vet ./... && go test -race ./...
# live test against staging (creates and removes an environment, agent and session)
BMA_INTEGRATION=1 BMA_API_KEY=… BMA_BASE_URL=http://127.0.0.1:58080 BMA_PROJECT_ID=… BMA_ORG_ID=… \
  go test -run TestStaging -v -timeout 20m ./...
```
