package main

import (
	"bytes"
	"encoding/base64"
	"encoding/json"
	"strings"
	"testing"

	kibosdk "github.com/Kibo-muriarfad/Kibo/sdk/go"
)

func TestInspectExchangeDetectsCorsAndCookies(t *testing.T) {
	ev := kibosdk.HttpExchangeEvent{
		Index:   7,
		Method:  "GET",
		URL:     "https://api.example.test/v1/profile",
		Host:    "api.example.test",
		Path:    "/v1/profile",
		Status:  200,
		InScope: true,
		RequestHeaders: [][]string{
			{"Origin", "https://attacker.example"},
		},
		ResponseHeaders: [][]string{
			{"Access-Control-Allow-Origin", "https://attacker.example"},
			{"Access-Control-Allow-Credentials", "true"},
			{"Set-Cookie", "session_id=supersecretvalue12345; Path=/"},
		},
	}

	findings := InspectExchange(ev)
	if len(findings) != 2 {
		t.Fatalf("expected 2 findings (reflected CORS + insecure session cookie), got %d: %+v", len(findings), findings)
	}
	if findings[0].Kind != "Reflected CORS Origin + Credentials" || findings[0].Severity != "high" {
		t.Errorf("unexpected CORS finding: %+v", findings[0])
	}
	if findings[1].Kind != "Cookie Missing Security Flags" || findings[1].Severity != "medium" {
		t.Errorf("unexpected cookie finding: %+v", findings[1])
	}
	if strings.Contains(findings[1].Evidence, "supersecretvalue12345") {
		t.Errorf("cookie value must be redacted in evidence, got: %s", findings[1].Evidence)
	}
}

func TestJsonRpcHttpReadAndDynamicUiTab(t *testing.T) {
	ext := kibosdk.New()
	NewAuditor(ext)

	chunkB64 := base64.StdEncoding.EncodeToString([]byte("HTTP/1.1 200 OK\r\n\r\nfull-response-payload"))
	input := strings.Join([]string{
		`{"jsonrpc":"2.0","method":"kibo.init","params":{"api_version":1,"kibo_version":"0.0.1","extension_id":"kibo.cors-auditor-go","project_name":"Demo","project_profile":"standard"}}`,
		`{"jsonrpc":"2.0","method":"event.http_completed","params":{"index":12,"method":"GET","url":"https://app.example.test/me","host":"app.example.test","path":"/me","status":200,"in_scope":true,"response_truncated":true,"response_headers":[["Access-Control-Allow-Origin","*"],["Access-Control-Allow-Credentials","true"]]}}`,
		`{"jsonrpc":"2.0","id":1,"result":{"index":12,"side":"response","offset":0,"length":40,"total_bytes":40,"eof":true,"encoding":"base64","body":"` + chunkB64 + `"}}`,
		`{"jsonrpc":"2.0","method":"ui.event","params":{"surface_id":"main","action_id":"clear","kind":"click"}}`,
	}, "\n") + "\n"

	var out bytes.Buffer
	if err := ext.RunIO(strings.NewReader(input), &out); err != nil {
		t.Fatalf("RunIO failed: %v", err)
	}

	lines := strings.Split(strings.TrimSpace(out.String()), "\n")
	methods := map[string]int{}
	allowed := map[string]bool{
		"log.output":                 true,
		"log.error":                  true,
		"http_read.get_body_request": true,
		"http_read.get_body_response": true,
		"ui.render":                  true,
		"ui.append_table_rows":       true,
		"ui.toast":                   true,
	}
	for _, line := range lines {
		var frame struct {
			JSONRPC string `json:"jsonrpc"`
			Method  string `json:"method"`
		}
		if err := json.Unmarshal([]byte(line), &frame); err != nil {
			t.Fatalf("invalid NDJSON output line %q: %v", line, err)
		}
		if frame.JSONRPC != "2.0" {
			t.Errorf("expected jsonrpc 2.0, got %q", frame.JSONRPC)
		}
		if !allowed[frame.Method] {
			t.Errorf("emitted disallowed RPC method %q", frame.Method)
		}
		methods[frame.Method]++
	}

	for _, required := range []string{"log.output", "ui.render", "ui.toast", "http_read.get_body_response"} {
		if methods[required] == 0 {
			t.Errorf("expected at least one %q frame, got counts: %+v", required, methods)
		}
	}
}
