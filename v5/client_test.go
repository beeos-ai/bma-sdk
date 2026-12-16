package bmasdk

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/anthropics/anthropic-sdk-go/v2"
	"github.com/anthropics/anthropic-sdk-go/v2/option"
)

// request is what the test server saw.
type request struct {
	Method, Path, Query string
	Header              http.Header
	Body                string
}

type recorder struct {
	mu   sync.Mutex
	reqs []request
}

func (r *recorder) add(req *http.Request) request {
	body, _ := io.ReadAll(req.Body)
	got := request{Method: req.Method, Path: req.URL.Path, Query: req.URL.RawQuery, Header: req.Header.Clone(), Body: string(body)}
	r.mu.Lock()
	r.reqs = append(r.reqs, got)
	r.mu.Unlock()
	return got
}

func (r *recorder) all() []request {
	r.mu.Lock()
	defer r.mu.Unlock()
	return append([]request(nil), r.reqs...)
}

func newTestClient(t *testing.T, handler func(w http.ResponseWriter, req request)) (*Client, *recorder) {
	t.Helper()
	rec := &recorder{}
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		handler(w, rec.add(r))
	}))
	t.Cleanup(srv.Close)
	t.Setenv("BMA_API_KEY", "")
	t.Setenv("BMA_BASE_URL", "")
	t.Setenv("BMA_PROJECT_ID", "")
	return NewClient(option.WithBaseURL(srv.URL), option.WithAPIKey("bma-key"), option.WithMaxRetries(2)), rec
}

func writeJSON(w http.ResponseWriter, status int, v any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(v)
}

func TestNewClientUsesBMAEnvironmentOnly(t *testing.T) {
	rec := &recorder{}
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		rec.add(r)
		writeJSON(w, 200, map[string]any{"data": []any{}, "next_page": nil})
	}))
	defer srv.Close()
	t.Setenv("ANTHROPIC_API_KEY", "anthropic-key")
	t.Setenv("ANTHROPIC_BASE_URL", "http://127.0.0.1:1")
	t.Setenv("BMA_API_KEY", "bma-key")
	t.Setenv("BMA_BASE_URL", srv.URL)
	t.Setenv("BMA_PROJECT_ID", "proj_1")

	c := NewClient()
	if _, err := c.Beta.Machines.List(context.Background(), MachineListParams{}); err != nil {
		t.Fatal(err)
	}
	if _, err := c.Beta.Agents.List(context.Background(), anthropic.BetaAgentListParams{}); err != nil {
		t.Fatal(err)
	}
	for _, r := range rec.all() {
		// anthropic-sdk-go 2.x sends option.WithAPIKey as a bearer token.
		if got := r.Header.Get("Authorization"); got != "Bearer bma-key" {
			t.Errorf("%s: authorization %q", r.Path, got)
		}
		if got := r.Header.Get("Bma-Workspace-Id"); got != "proj_1" {
			t.Errorf("%s: bma-workspace-id %q", r.Path, got)
		}
		if got := r.Header.Get("X-Bma-Sdk"); got != "bma-sdk-go/"+SDKVersion {
			t.Errorf("%s: X-BMA-SDK %q", r.Path, got)
		}
	}
	if paths := fmt.Sprint(rec.all()[0].Path, " ", rec.all()[1].Path); paths != "/v1/machines /v1/agents" {
		t.Fatalf("paths %s", paths)
	}
}

func TestDefaultBaseURLIsBMA(t *testing.T) {
	t.Setenv("BMA_BASE_URL", "")
	t.Setenv("ANTHROPIC_BASE_URL", "https://example.invalid")
	var host string
	c := NewClient(option.WithAPIKey("k"), option.WithMaxRetries(0), option.WithMiddleware(func(r *http.Request, next option.MiddlewareNext) (*http.Response, error) {
		host = r.URL.Host
		return nil, errors.New("stop")
	}))
	_, _ = c.Beta.Machines.Get(context.Background(), "mch_1")
	if host != "api.beeos.ai" {
		t.Fatalf("default host %q", host)
	}
}

func TestExtensionCreateRetriesWithOneIdempotencyKey(t *testing.T) {
	calls := 0
	c, rec := newTestClient(t, func(w http.ResponseWriter, r request) {
		calls++
		if calls == 1 {
			writeJSON(w, 500, map[string]any{"type": "error", "error": map[string]any{"type": "api_error", "message": "boom"}})
			return
		}
		writeJSON(w, 200, map[string]any{"type": "terminal_session", "id": "tsn_1", "machine_id": "mch_1", "state": "starting"})
	})
	term, err := c.Beta.TerminalSessions.New(context.Background(), TerminalSessionNewParams{MachineID: "mch_1", Cols: Ptr[int32](80)})
	if err != nil {
		t.Fatal(err)
	}
	if term.ID != "tsn_1" {
		t.Fatalf("id %q", term.ID)
	}
	reqs := rec.all()
	if len(reqs) != 2 {
		t.Fatalf("%d requests", len(reqs))
	}
	k1, k2 := reqs[0].Header.Get("Idempotency-Key"), reqs[1].Header.Get("Idempotency-Key")
	if k1 == "" || k1 != k2 {
		t.Fatalf("idempotency keys %q %q", k1, k2)
	}
	if reqs[0].Method != "POST" || reqs[0].Path != "/v1/terminal_sessions" || strings.TrimSpace(reqs[0].Body) != `{"cols":80,"machine_id":"mch_1"}` {
		t.Fatalf("request %+v", reqs[0])
	}

	if _, err := c.Beta.TerminalSessions.New(context.Background(), TerminalSessionNewParams{MachineID: "mch_1"}, WithIdempotencyKey("mine")); err != nil {
		t.Fatal(err)
	}
	if got := rec.all()[2].Header.Get("Idempotency-Key"); got != "mine" {
		t.Fatalf("explicit key %q", got)
	}
}

func TestPathsQueriesAndAutoPaging(t *testing.T) {
	c, rec := newTestClient(t, func(w http.ResponseWriter, r request) {
		switch {
		case r.Path == "/v1/machine_pools/mpo_1/grants" && !strings.Contains(r.Query, "page="):
			writeJSON(w, 200, map[string]any{"data": []any{map[string]any{"id": "g1"}, map[string]any{"id": "g2"}}, "next_page": "p2"})
		case r.Path == "/v1/machine_pools/mpo_1/grants":
			writeJSON(w, 200, map[string]any{"data": []any{map[string]any{"id": "g3"}}, "next_page": nil})
		case r.Path == "/v1/machines/mch_1/executor_tokens/tok%2F1/revoke" || r.Path == "/v1/machines/mch_1/executor_tokens/tok/1/revoke":
			writeJSON(w, 200, map[string]any{"id": "tok/1"})
		default:
			writeJSON(w, 404, map[string]any{"type": "error", "error": map[string]any{"type": "not_found_error", "message": "nope", "code": "machine_not_found"}})
		}
	})
	ctx := context.Background()
	var ids []string
	pager := c.Beta.MachinePools.Grants.ListAutoPaging(ctx, "mpo_1", MachinePoolGrantListParams{Limit: Ptr[int64](2), Sort: Ptr("created_at")})
	for pager.Next() {
		ids = append(ids, pager.Current().ID)
	}
	if err := pager.Err(); err != nil {
		t.Fatal(err)
	}
	if fmt.Sprint(ids) != "[g1 g2 g3]" || pager.Index() != 3 {
		t.Fatalf("ids %v index %d", ids, pager.Index())
	}
	reqs := rec.all()
	if reqs[0].Query != "limit=2&sort=created_at" || reqs[1].Query != "limit=2&page=p2&sort=created_at" {
		t.Fatalf("queries %q %q", reqs[0].Query, reqs[1].Query)
	}

	if _, err := c.Beta.Machines.ExecutorTokens.Revoke(ctx, "mch_1", "tok/1"); err != nil {
		t.Fatalf("escaped path: %v", err)
	}

	_, err := c.Beta.Machines.Get(ctx, "mch_x")
	var apiErr *Error
	if !errors.As(err, &apiErr) || apiErr.StatusCode != 404 || apiErr.Type() != "not_found_error" || ErrorCode(err) != "machine_not_found" {
		t.Fatalf("error %v code %q", err, ErrorCode(err))
	}
	if _, err := c.Beta.Machines.Get(ctx, ""); err == nil || !strings.Contains(err.Error(), "machine_id") {
		t.Fatalf("empty id: %v", err)
	}
	if ErrorCode(errors.New("plain")) != "" {
		t.Fatal("ErrorCode of a non-API error")
	}
}

func TestExtensionFields(t *testing.T) {
	c, rec := newTestClient(t, func(w http.ResponseWriter, r request) {
		w.Header().Set("Content-Type", "application/json")
		_, _ = io.WriteString(w, `{"id":"ses_1","type":"session","status":"idle",
			"harness":{"kind":"acp","agent":"claude-code","placement":"sandbox"},
			"model_override":{"model":"m1","api_format":"openai-chat-completions","api_variant":"default","base_url":"https://api.example.com","endpoint_path":"/v1/chat/completions","fingerprint":"0123456789abcdef","key_hint":"cret","status":"active","expires_at":null,"expires_with_session":true,"created_at":"2026-12-01T00:00:00Z"}}`)
	})
	ctx := context.Background()
	s, err := c.Beta.Sessions.New(ctx, anthropic.BetaSessionNewParams{
		Agent:         anthropic.BetaSessionNewParamsAgentUnion{OfString: anthropic.String("aprf_1")},
		EnvironmentID: "env_1",
	}, WithSessionModelOverride(AgentModelOverrideInput{Model: "m1", APIKey: Ptr("secret")}), WithHarness(Harness{Kind: "acp"}))
	if err != nil {
		t.Fatal(err)
	}
	var body map[string]json.RawMessage
	if err := json.Unmarshal([]byte(rec.all()[0].Body), &body); err != nil {
		t.Fatal(err)
	}
	if string(body["harness"]) != `{"kind":"acp"}` || !strings.Contains(string(body["model_override"]), `"model":"m1"`) || string(body["environment_id"]) != `"env_1"` {
		t.Fatalf("request body %s", rec.all()[0].Body)
	}
	ext, err := SessionExtensions(s)
	if err != nil {
		t.Fatal(err)
	}
	if ext.Harness == nil || ext.Harness.Placement != "sandbox" || ext.ModelOverride == nil || ext.ModelOverride.Model != "m1" {
		t.Fatalf("extensions %+v", ext)
	}

	if _, err := c.Beta.Sessions.Update(ctx, "ses_1", anthropic.BetaSessionUpdateParams{}, WithSessionModelOverrideRevoke()); err != nil {
		t.Fatal(err)
	}
	if body := rec.all()[1].Body; !strings.Contains(body, `"model_override":null`) {
		t.Fatalf("revoke body %s", body)
	}
	if _, err := SessionExtensions(&anthropic.BetaManagedAgentsSession{}); err == nil {
		t.Fatal("want an error for an object not decoded from a response")
	}
}

// sse writes frames and flushes.
func sse(w http.ResponseWriter, frames ...string) {
	for _, f := range frames {
		_, _ = io.WriteString(w, f)
	}
	w.(http.Flusher).Flush()
}

func frame(typ, id string, seq int) string {
	data := fmt.Sprintf(`{"type":%q,"id":%q,"sequence":%d,"processed_at":"2026-11-08T00:00:00Z"}`, typ, id, seq)
	if seq == 0 {
		data = fmt.Sprintf(`{"type":%q,"id":%q}`, typ, id)
	}
	return fmt.Sprintf("event: %s\ndata: %s\n\n", typ, data)
}

func TestStreamEventsResumes(t *testing.T) {
	reconnectBackoff, maxReconnectBackoff = time.Millisecond, time.Millisecond
	conn := 0
	c, rec := newTestClient(t, func(w http.ResponseWriter, r request) {
		conn++
		w.Header().Set("Content-Type", "text/event-stream")
		switch conn {
		case 1: // two events of sequence 1, an announcement, then the connection drops
			sse(w, frame("session.status_running", "sesst_1_run", 1), frame("user.message", "evt_1", 1), frame("session.status_idle", "sesst_x", 0))
		case 2: // the server resumes after sequence 0: replays sequence 1
			sse(w, frame("session.status_running", "sesst_1_run", 1), frame("user.message", "evt_1", 1),
				frame("session.status_idle", "sesst_x", 1), frame("agent.message", "evt_2", 2), "event: ping\ndata: {}\n\n")
		case 3:
			sse(w, frame("session.status_idle", "sesst_2_idle", 2))
		default:
			writeJSON(w, 404, map[string]any{"type": "error", "error": map[string]any{"type": "not_found_error", "message": "gone"}})
		}
	})
	stream := c.Beta.Sessions.Events.StreamEvents(context.Background(), "ses_1", anthropic.BetaSessionEventStreamParams{})
	var got []string
	for stream.Next() {
		got = append(got, stream.Current().ID)
	}
	var apiErr *Error
	if !errors.As(stream.Err(), &apiErr) || apiErr.StatusCode != 404 {
		t.Fatalf("stream error %v", stream.Err())
	}
	if fmt.Sprint(got) != "[sesst_1_run evt_1 sesst_x evt_2 sesst_2_idle]" {
		t.Fatalf("events %v", got)
	}
	reqs := rec.all()
	if len(reqs) != 4 || reqs[0].Header.Get("Last-Event-ID") != "" || reqs[1].Header.Get("Last-Event-ID") != "0" || reqs[2].Header.Get("Last-Event-ID") != "1" {
		t.Fatalf("Last-Event-ID %q %q %q (%d requests)", reqs[0].Header.Get("Last-Event-ID"), reqs[1].Header.Get("Last-Event-ID"), reqs[2].Header.Get("Last-Event-ID"), len(reqs))
	}
	if got := reqs[0].Header.Get("Anthropic-Beta"); got != "managed-agents-2026-04-01" || reqs[0].Path != "/v1/sessions/ses_1/events/stream" {
		t.Fatalf("anthropic-beta %q path %s", got, reqs[0].Path)
	}
}

func TestStreamEventsGivesUp(t *testing.T) {
	reconnectBackoff, maxReconnectBackoff = time.Millisecond, time.Millisecond
	c, rec := newTestClient(t, func(w http.ResponseWriter, r request) {
		w.Header().Set("Content-Type", "text/event-stream")
		sse(w) // every connection ends at once
	})
	stream := c.Beta.Sessions.Events.StreamEvents(context.Background(), "ses_1", anthropic.BetaSessionEventStreamParams{})
	if stream.Next() {
		t.Fatal("unexpected event")
	}
	if err := stream.Err(); err == nil || !strings.Contains(err.Error(), "not resumed after 5 attempts") {
		t.Fatalf("err %v", err)
	}
	if n := len(rec.all()); n != 1+maxReconnects {
		t.Fatalf("%d connections", n)
	}
}

func TestStreamEventsStopsOnContext(t *testing.T) {
	reconnectBackoff, maxReconnectBackoff = time.Hour, time.Hour
	ctx, cancel := context.WithCancel(context.Background())
	c, _ := newTestClient(t, func(w http.ResponseWriter, r request) {
		w.Header().Set("Content-Type", "text/event-stream")
		sse(w, frame("user.message", "evt_1", 1))
		cancel()
	})
	stream := c.Beta.Sessions.Events.StreamEvents(ctx, "ses_1", anthropic.BetaSessionEventStreamParams{})
	for stream.Next() {
	}
	if !errors.Is(stream.Err(), context.Canceled) {
		t.Fatalf("err %v", stream.Err())
	}
}

// anchorServer simulates a queued input whose executor frames are written
// before the caller subscribes: POST events appends frames to a log and
// answers with the cursor (nil: none); the stream replays the log after
// Last-Event-ID, and with no header it sends nothing (a live-only stream
// opened after the send sees no past frame).
type anchorServer struct {
	log      []string // frames, sequence i+1
	cursor   *int
	sentBody string
	drops    int // connections to cut right after the headers
	conns    int
}

func (a *anchorServer) handler(w http.ResponseWriter, r request) {
	switch {
	case r.Method == http.MethodPost:
		a.sentBody = r.Body
		before := len(a.log)
		a.log = append(a.log,
			frame("user.message", "evt_in", before+1),
			frame("agent.message", "evt_out", before+2))
		cursor := "null"
		if a.cursor != nil {
			cursor = fmt.Sprint(*a.cursor)
		}
		body := `{"data":[{"type":"user.message","id":"evt_in","content":[{"type":"text","text":"hi"}],"processed_at":"2026-11-08T00:00:00Z"`
		if a.cursor != nil {
			body += `,"resume_cursor":` + cursor
		}
		w.Header().Set("Content-Type", "application/json")
		_, _ = io.WriteString(w, body+"}]}")
	default:
		a.conns++
		w.Header().Set("Content-Type", "text/event-stream")
		if a.conns <= a.drops {
			sse(w) // the connection ends before any frame
			return
		}
		last := r.Header.Get("Last-Event-ID")
		if last == "" {
			sse(w) // live only: the frames were written before
			return
		}
		var after int
		_, _ = fmt.Sscan(last, &after)
		sse(w, a.log[after:]...)
	}
}

func anchorSend() anthropic.BetaSessionEventSendParams {
	return anthropic.BetaSessionEventSendParams{Events: []anthropic.BetaManagedAgentsEventParamsUnion{{
		OfUserMessage: &anthropic.BetaManagedAgentsUserMessageEventParams{
			Content: []anthropic.BetaManagedAgentsUserMessageEventParamsContentUnion{{OfText: &anthropic.BetaManagedAgentsTextBlockParam{Text: "hi"}}},
		},
	}}}
}

func drain(t *testing.T, s *SentStream) []string {
	t.Helper()
	var got []string
	for s.Stream.Next() {
		got = append(got, s.Stream.Current().ID)
		if len(got) == 2 {
			break // the test log has two frames after the cursor
		}
	}
	return got
}

// The naive pattern (send, then StreamEvents live-only) loses the frames the
// executor wrote before the stream opened; SendAndStream starts at the cursor
// read before the send and gets them.
func TestSendAndStreamKeepsFramesWrittenBeforeSubscribe(t *testing.T) {
	reconnectBackoff, maxReconnectBackoff = time.Millisecond, time.Millisecond
	zero := 0
	srv := &anchorServer{cursor: &zero}
	c, rec := newTestClient(t, srv.handler)
	ctx := context.Background()

	if _, err := c.Beta.Sessions.Events.Send(ctx, "ses_1", anchorSend()); err != nil {
		t.Fatal(err)
	}
	naive := c.Beta.Sessions.Events.StreamEvents(ctx, "ses_1", anthropic.BetaSessionEventStreamParams{})
	if naive.Next() {
		t.Fatalf("a live-only stream after the send must miss the early frames, got %s", naive.Current().ID)
	}
	_ = naive.Close()

	srv.log, srv.conns = nil, 0
	got, err := c.Beta.Sessions.Events.SendAndStream(ctx, "ses_1", anchorSend(), anthropic.BetaSessionEventStreamParams{})
	if err != nil {
		t.Fatal(err)
	}
	defer got.Stream.Close()
	if ids := drain(t, got); fmt.Sprint(ids) != "[evt_in evt_out]" {
		t.Fatalf("frames %v (stream err %v)", ids, got.Stream.Err())
	}
	if got.Replayed || got.Sent == nil || got.Sent.Data[0].ID != "evt_in" {
		t.Fatalf("result %+v", got)
	}
	reqs := rec.all()
	last := reqs[len(reqs)-1]
	if last.Method != http.MethodGet || last.Header.Get("Last-Event-ID") != "0" {
		t.Fatalf("stream request %s Last-Event-ID %q (cursor 0 must still be sent)", last.Method, last.Header.Get("Last-Event-ID"))
	}
}

// A drop before the first durable frame reconnects from the cursor, not
// live-only.
func TestSendAndStreamReconnectKeepsTheCursor(t *testing.T) {
	reconnectBackoff, maxReconnectBackoff = time.Millisecond, time.Millisecond
	seven := 7
	srv := &anchorServer{cursor: &seven, drops: 2, log: make([]string, 7)}
	for i := range srv.log {
		srv.log[i] = frame("agent.message", fmt.Sprintf("old_%d", i+1), i+1)
	}
	c, rec := newTestClient(t, srv.handler)
	got, err := c.Beta.Sessions.Events.SendAndStream(context.Background(), "ses_1", anchorSend(), anthropic.BetaSessionEventStreamParams{})
	if err != nil {
		t.Fatal(err)
	}
	defer got.Stream.Close()
	if ids := drain(t, got); fmt.Sprint(ids) != "[evt_in evt_out]" {
		t.Fatalf("frames %v (stream err %v)", ids, got.Stream.Err())
	}
	var sent []string
	for _, r := range rec.all()[1:] {
		sent = append(sent, r.Header.Get("Last-Event-ID"))
	}
	if fmt.Sprint(sent) != "[7 7 7]" {
		t.Fatalf("Last-Event-ID per connection %v", sent)
	}
}

// Without a cursor the stream replays from the start and says so.
func TestSendAndStreamWithoutCursorReplaysFromStart(t *testing.T) {
	srv := &anchorServer{}
	c, rec := newTestClient(t, srv.handler)
	got, err := c.Beta.Sessions.Events.SendAndStream(context.Background(), "ses_1", anchorSend(), anthropic.BetaSessionEventStreamParams{})
	if err != nil {
		t.Fatal(err)
	}
	defer got.Stream.Close()
	if ids := drain(t, got); fmt.Sprint(ids) != "[evt_in evt_out]" {
		t.Fatalf("frames %v (stream err %v)", ids, got.Stream.Err())
	}
	if !got.Replayed {
		t.Fatal("Replayed must be true without a cursor")
	}
	reqs := rec.all()
	if h := reqs[len(reqs)-1].Header.Get("Last-Event-ID"); h != "0" {
		t.Fatalf("Last-Event-ID %q", h)
	}
}

// A send with no user.message (an interrupt) has no cursor to read and
// streams from the server's default position.
func TestSendAndStreamWithoutUserMessageIsLiveOnly(t *testing.T) {
	c, rec := newTestClient(t, func(w http.ResponseWriter, r request) {
		if r.Method == http.MethodPost {
			w.Header().Set("Content-Type", "application/json")
			_, _ = io.WriteString(w, `{"data":[{"type":"user.interrupt","id":"evt_i","processed_at":"2026-11-08T00:00:00Z"}]}`)
			return
		}
		w.Header().Set("Content-Type", "text/event-stream")
		sse(w, frame("session.status_idle", "sesst_1", 1))
	})
	params := anthropic.BetaSessionEventSendParams{Events: []anthropic.BetaManagedAgentsEventParamsUnion{{
		OfUserInterrupt: &anthropic.BetaManagedAgentsUserInterruptEventParams{},
	}}}
	got, err := c.Beta.Sessions.Events.SendAndStream(context.Background(), "ses_1", params, anthropic.BetaSessionEventStreamParams{})
	if err != nil {
		t.Fatal(err)
	}
	defer got.Stream.Close()
	if !got.Stream.Next() || got.Replayed {
		t.Fatalf("stream err %v replayed %v", got.Stream.Err(), got.Replayed)
	}
	reqs := rec.all()
	if h := reqs[len(reqs)-1].Header.Get("Last-Event-ID"); h != "" {
		t.Fatalf("Last-Event-ID %q, want none", h)
	}
}

// A send error comes back with no stream and no stream request.
func TestSendAndStreamSendErrorOpensNoStream(t *testing.T) {
	c, rec := newTestClient(t, func(w http.ResponseWriter, r request) {
		writeJSON(w, 400, map[string]any{"type": "error", "error": map[string]any{"type": "invalid_request_error", "message": "bad"}})
	})
	got, err := c.Beta.Sessions.Events.SendAndStream(context.Background(), "ses_1", anchorSend(), anthropic.BetaSessionEventStreamParams{})
	if err == nil || got != nil {
		t.Fatalf("got %v err %v", got, err)
	}
	if n := len(rec.all()); n != 1 {
		t.Fatalf("%d requests", n)
	}
}

// A workspace's persistent machine (a person's computer) needs no agent:
// New sends persistent and machine_pool_id only, List filters persistent,
// Pause, Resume and Delete address the machine alone.
func TestWorkspacePersistentMachineWithoutAgent(t *testing.T) {
	machine := map[string]any{"id": "mch_1", "type": "machine", "org_id": "org_1"}
	c, rec := newTestClient(t, func(w http.ResponseWriter, req request) {
		switch {
		case req.Method == http.MethodGet:
			writeJSON(w, 200, map[string]any{"data": []any{machine}, "next_page": nil})
		case strings.HasSuffix(req.Path, "/pause"), strings.HasSuffix(req.Path, "/resume"):
			writeJSON(w, 200, map[string]any{"type": "machine_power_status", "machine_id": "mch_1",
				"connection_state": "online", "power_state": "running"})
		case req.Method == http.MethodDelete:
			writeJSON(w, 200, map[string]any{"id": "mch_1", "type": "machine_deleted"})
		default:
			writeJSON(w, 200, machine)
		}
	})
	ctx := context.Background()
	created, err := c.Beta.Machines.New(ctx, MachineNewParams{
		Persistent: Ptr(true), MachinePoolID: Ptr("mpo_1"), Template: Ptr("base-2c4g"),
	}, WithIdempotencyKey("buy-1"))
	if err != nil || created.ID != "mch_1" {
		t.Fatalf("New = %+v, %v", created, err)
	}
	if _, err := c.Beta.Machines.List(ctx, MachineListParams{Persistent: Ptr(true)}); err != nil {
		t.Fatal(err)
	}
	if _, err := c.Beta.Machines.Pause(ctx, "mch_1"); err != nil {
		t.Fatal(err)
	}
	if _, err := c.Beta.Machines.Resume(ctx, "mch_1"); err != nil {
		t.Fatal(err)
	}
	if _, err := c.Beta.Machines.Delete(ctx, "mch_1", MachineDeleteParams{}); err != nil {
		t.Fatal(err)
	}
	reqs := rec.all()
	want := []string{"POST /v1/machines", "GET /v1/machines", "POST /v1/machines/mch_1/pause",
		"POST /v1/machines/mch_1/resume", "DELETE /v1/machines/mch_1"}
	if len(reqs) != len(want) {
		t.Fatalf("requests = %+v", reqs)
	}
	for i, r := range reqs {
		if got := r.Method + " " + r.Path; got != want[i] {
			t.Errorf("request %d = %s, want %s", i, got, want[i])
		}
	}
	if strings.TrimSpace(reqs[0].Body) != `{"machine_pool_id":"mpo_1","persistent":true,"template":"base-2c4g"}` {
		t.Errorf("create body = %s", reqs[0].Body)
	}
	if reqs[1].Query != "persistent=true" || reqs[4].Query != "" {
		t.Errorf("queries = %q, %q", reqs[1].Query, reqs[4].Query)
	}
}

// Bring-your-own model providers: provider, model and grant calls hit the
// organization-level paths, and the grants hang off the official Beta.Models.
func TestModelProviderEndpoints(t *testing.T) {
	c, rec := newTestClient(t, func(w http.ResponseWriter, req request) {
		if req.Method == http.MethodDelete {
			writeJSON(w, 200, map[string]any{"id": "x", "type": "deleted"})
			return
		}
		if req.Method == http.MethodGet && !strings.Contains(req.Path, "/mp_1/models/") && !strings.HasSuffix(req.Path, "/mp_1") {
			writeJSON(w, 200, map[string]any{"data": []any{}, "next_page": nil})
			return
		}
		writeJSON(w, 200, map[string]any{"id": "mp_1"})
	})
	ctx := context.Background()
	_, err := c.Beta.ModelProviders.New(ctx, ModelProviderNewParams{
		ID: "mp_1", BaseURL: "https://llm.example.com/v1", APIFormat: "openai-chat-completions", APIKey: Ptr("k"),
	})
	if err != nil {
		t.Fatal(err)
	}
	calls := []func() error{
		func() error { _, err := c.Beta.ModelProviders.List(ctx); return err },
		func() error { _, err := c.Beta.ModelProviders.Get(ctx, "mp_1"); return err },
		func() error { _, err := c.Beta.ModelProviders.Delete(ctx, "mp_1"); return err },
		func() error { _, err := c.Beta.ModelProviders.Models.List(ctx, "mp_1"); return err },
		func() error { _, err := c.Beta.ModelProviders.Models.Get(ctx, "mp_1", "m_1"); return err },
		func() error { _, err := c.Beta.ModelProviders.Models.Delete(ctx, "mp_1", "m_1"); return err },
		func() error { _, err := c.Beta.Models.Grants.List(ctx, "m_1"); return err },
		func() error { _, err := c.Beta.Models.Grants.Delete(ctx, "m_1", "wrkspc_1"); return err },
	}
	for i, call := range calls {
		if err := call(); err != nil {
			t.Fatalf("call %d: %v", i, err)
		}
	}
	want := []string{"POST /v1/model_providers", "GET /v1/model_providers", "GET /v1/model_providers/mp_1",
		"DELETE /v1/model_providers/mp_1", "GET /v1/model_providers/mp_1/models",
		"GET /v1/model_providers/mp_1/models/m_1", "DELETE /v1/model_providers/mp_1/models/m_1",
		"GET /v1/models/m_1/grants", "DELETE /v1/models/m_1/grants/wrkspc_1"}
	reqs := rec.all()
	if len(reqs) != len(want) {
		t.Fatalf("requests = %+v", reqs)
	}
	for i, r := range reqs {
		if got := r.Method + " " + r.Path; got != want[i] {
			t.Errorf("request %d = %s, want %s", i, got, want[i])
		}
	}
}

// Sessions.Forks.New sends the fork with an Idempotency-Key (one per call,
// kept across the client's retries; WithIdempotencyKey replaces it) and answers
// the official session, whose forked_from SessionExtensions reads.
func TestSessionForkSendsAKeyAndReadsTheLineage(t *testing.T) {
	c, rec := newTestClient(t, func(w http.ResponseWriter, r request) {
		writeJSON(w, 200, map[string]any{"type": "session", "id": "sesn_fork", "status": "idle",
			"forked_from": map[string]any{"session_id": "sesn_src", "through_input_id": "ain_1",
				"before_input_id": nil, "inherited_through_sequence": 4}})
	})
	through := "ain_1"
	s, err := c.Beta.Sessions.Forks.New(context.Background(), "sesn_src", SessionForkNewParams{ThroughInputID: &through})
	if err != nil {
		t.Fatal(err)
	}
	req := rec.all()[0]
	if req.Method != "POST" || req.Path != "/v1/sessions/sesn_src/fork" || strings.TrimSpace(req.Body) != `{"through_input_id":"ain_1"}` {
		t.Fatalf("request %+v", req)
	}
	if req.Header.Get("Idempotency-Key") == "" {
		t.Fatal("no Idempotency-Key")
	}
	ext, err := SessionExtensions(s)
	if err != nil {
		t.Fatal(err)
	}
	if s.ID != "sesn_fork" || ext.ForkedFrom == nil || ext.ForkedFrom.SessionID != "sesn_src" ||
		ext.ForkedFrom.InheritedThroughSequence != 4 || *ext.ForkedFrom.ThroughInputID != "ain_1" {
		t.Fatalf("session %s, lineage %+v", s.ID, ext.ForkedFrom)
	}
	if _, err := c.Beta.Sessions.Forks.New(context.Background(), "sesn_src", SessionForkNewParams{},
		WithIdempotencyKey("draft-1")); err != nil {
		t.Fatal(err)
	}
	if got := rec.all()[1].Header.Get("Idempotency-Key"); got != "draft-1" {
		t.Fatalf("explicit key %q", got)
	}
}

// WebSearches.New and WebFetches.New send the input as the body with an
// Idempotency-Key (kept across the client's retries, so a retried call is not
// charged twice) and answer the typed objects.
func TestWebSearchAndFetch(t *testing.T) {
	c, rec := newTestClient(t, func(w http.ResponseWriter, r request) {
		if r.Path == "/v1/web_searches" {
			writeJSON(w, 200, map[string]any{"id": "wsrch_1", "type": "web_search", "created_at": "2026-11-24T08:00:00Z",
				"query": "mcp", "provider": "tavily", "results": []any{map[string]any{"rank": 1, "url": "https://a.example/",
					"title": "A"}}, "usage": map[string]any{"web_search_requests": 1}})
			return
		}
		writeJSON(w, 200, map[string]any{"id": "wfetch_1", "type": "web_fetch", "created_at": "2026-11-24T08:00:00Z",
			"url": "https://example.com/", "final_url": "https://example.com/", "title": "Example", "content_type": "text/html",
			"format": "markdown", "content": "# Example", "truncated": false, "content_chars": 9,
			"usage": map[string]any{"web_fetch_requests": 1}})
	})
	n := 2
	s, err := c.Beta.WebSearches.New(context.Background(), WebSearchNewParams{Query: "mcp", NumResults: &n})
	if err != nil {
		t.Fatal(err)
	}
	if s.ID != "wsrch_1" || len(s.Results) != 1 || s.Results[0].Rank != 1 || s.Usage.WebSearchRequests != 1 {
		t.Fatalf("search %+v", s)
	}
	f, err := c.Beta.WebFetches.New(context.Background(), WebFetchNewParams{URL: "https://example.com/"},
		WithIdempotencyKey("fetch-1"))
	if err != nil {
		t.Fatal(err)
	}
	if f.ID != "wfetch_1" || f.Content != "# Example" || f.ContentChars != 9 || f.Usage.WebFetchRequests != 1 {
		t.Fatalf("fetch %+v", f)
	}
	reqs := rec.all()
	if reqs[0].Method != "POST" || strings.TrimSpace(reqs[0].Body) != `{"num_results":2,"query":"mcp"}` ||
		reqs[0].Header.Get("Idempotency-Key") == "" {
		t.Fatalf("search request %+v", reqs[0])
	}
	if reqs[1].Path != "/v1/web_fetches" || strings.TrimSpace(reqs[1].Body) != `{"url":"https://example.com/"}` ||
		reqs[1].Header.Get("Idempotency-Key") != "fetch-1" {
		t.Fatalf("fetch request %+v", reqs[1])
	}
}
