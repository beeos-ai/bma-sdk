package bmasdk

import (
	"encoding/json"
	"errors"
	"fmt"

	"github.com/anthropics/anthropic-sdk-go/v2"
	"github.com/anthropics/anthropic-sdk-go/v2/option"
)

// BMA fields on agents, environments, sessions and events that the
// anthropic-sdk-go types do not declare. Those types keep them in their raw
// JSON; the functions below decode them into typed values, and the With...
// options write them into a request of the anthropic-sdk-go method. The
// field types are generated from the contract (x-bma-extension-fields),
// except Harness, which covers both the agent and the session form.

// Harness is the harness field: a non-default brain for an agent or a session.
type Harness struct {
	Kind  string `json:"kind"`
	Agent string `json:"agent,omitempty"`
	// Placement is where the environment runs the brain (sessions only).
	Placement string `json:"placement,omitempty"`
}

// SessionExt is the BMA extension fields of a session.
type SessionExt struct {
	// ModelOverride is the active model override (no key) or nil.
	ModelOverride *AgentModelOverride `json:"model_override"`
	Harness       *Harness            `json:"harness"`
	// ForkedFrom is set on a fork (Beta.Sessions.Forks.New): its source and
	// cut. A fork copies the conversation only, not files.
	ForkedFrom *SessionForkedFrom `json:"forked_from"`
}

// AgentExt is the BMA extension fields of an agent.
type AgentExt struct {
	Harness *Harness `json:"harness"`
}

// EnvironmentExt is the BMA extension fields of an environment.
type EnvironmentExt struct {
	Desktop *EnvironmentDesktop `json:"desktop"`
	Machine *EnvironmentMachine `json:"machine"`
}

// EventExt is the BMA extension fields of a session event, from a list or a
// stream.
type EventExt struct {
	// Sequence orders the events of a session; Last-Event-ID and the history
	// cursor use it (the SSE id stays the opaque event id).
	Sequence int64 `json:"sequence"`
	// InputID is the BMA input of a user.message.
	InputID string `json:"input_id"`
	// ErrorCode is BMA's reason: error.code of a session.error, or error_code
	// of a session.status_idle whose reply was cut at its output limit.
	ErrorCode string `json:"error_code"`
}

// eventWire adds the error object of a session.error to EventExt.
type eventWire struct {
	EventExt
	Error *struct {
		Code string `json:"code"`
	} `json:"error"`
}

type rawJSON interface{ RawJSON() string }

func decodeExt[T any](v rawJSON) (T, error) {
	var ext T
	raw := v.RawJSON()
	if raw == "" {
		return ext, errors.New("bmasdk: object has no raw JSON (not decoded from a response)")
	}
	if err := json.Unmarshal([]byte(raw), &ext); err != nil {
		return ext, fmt.Errorf("bmasdk: decode extension fields: %w", err)
	}
	return ext, nil
}

// SessionExtensions returns the BMA fields of a session returned by
// client.Beta.Sessions.
func SessionExtensions(s *anthropic.BetaManagedAgentsSession) (SessionExt, error) {
	return decodeExt[SessionExt](s)
}

// AgentExtensions returns the BMA fields of an agent returned by
// client.Beta.Agents.
func AgentExtensions(a *anthropic.BetaManagedAgentsAgent) (AgentExt, error) {
	return decodeExt[AgentExt](a)
}

// EnvironmentExtensions returns the BMA fields of an environment returned by
// client.Beta.Environments.
func EnvironmentExtensions(e *anthropic.BetaEnvironment) (EnvironmentExt, error) {
	return decodeExt[EnvironmentExt](e)
}

// EventExtensions returns the BMA fields of a session event: an item of
// client.Beta.Sessions.Events.List or a frame of StreamEvents.
func EventExtensions[E anthropic.BetaManagedAgentsSessionEventUnion | anthropic.BetaManagedAgentsStreamSessionEventsUnion](event E) (EventExt, error) {
	var w eventWire
	var err error
	switch e := any(event).(type) {
	case anthropic.BetaManagedAgentsSessionEventUnion:
		w, err = decodeExt[eventWire](e)
	case anthropic.BetaManagedAgentsStreamSessionEventsUnion:
		w, err = decodeExt[eventWire](e)
	}
	if w.ErrorCode == "" && w.Error != nil {
		w.ErrorCode = w.Error.Code
	}
	return w.EventExt, err
}

// WithSessionModelOverride sets model_override on Sessions.New (the
// override lasts for the session) or Sessions.Update (replaces the active
// override). APIKey is write-only.
func WithSessionModelOverride(override AgentModelOverrideInput) option.RequestOption {
	return option.WithJSONSet("model_override", override)
}

// WithSessionModelOverridePatch changes fields of the active override on
// Sessions.Update.
func WithSessionModelOverridePatch(patch AgentModelOverridePatch) option.RequestOption {
	return option.WithJSONSet("model_override", patch)
}

// WithSessionModelOverrideRevoke revokes the active override on
// Sessions.Update (model_override: null).
func WithSessionModelOverrideRevoke() option.RequestOption {
	return option.WithJSONSet("model_override", nil)
}

// WithHarness sets harness on Agents.New/Update or Sessions.New.
func WithHarness(h Harness) option.RequestOption {
	return option.WithJSONSet("harness", h)
}

// WithEnvironmentDesktop sets desktop on Environments.New/Update.
func WithEnvironmentDesktop(d EnvironmentDesktop) option.RequestOption {
	return option.WithJSONSet("desktop", d)
}
