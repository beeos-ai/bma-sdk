package bmasdk

import (
	"encoding/json"
	"testing"

	"github.com/anthropics/anthropic-sdk-go/v2"
)

func TestEventExtensionsErrorCode(t *testing.T) {
	for _, c := range []struct{ raw, want string }{
		{`{"type":"session.error","id":"e1","sequence":7,"error":{"type":"api_error","message":"m","code":"brain_unavailable"}}`, "brain_unavailable"},
		{`{"type":"session.status_idle","id":"e2","sequence":8,"stop_reason":{"type":"end_turn"},"error_code":"output_limit_reached"}`, "output_limit_reached"},
		{`{"type":"agent.message","id":"e3","sequence":9,"content":[]}`, ""},
	} {
		var ev anthropic.BetaManagedAgentsSessionEventUnion
		if err := json.Unmarshal([]byte(c.raw), &ev); err != nil {
			t.Fatal(err)
		}
		ext, err := EventExtensions(ev)
		if err != nil || ext.ErrorCode != c.want || ext.Sequence == 0 {
			t.Fatalf("%s: got %+v, %v; want code %q", c.raw, ext, err, c.want)
		}
	}
}
