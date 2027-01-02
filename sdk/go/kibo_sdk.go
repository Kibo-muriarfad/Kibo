// Package kibosdk provides a zero-dependency Go SDK for building Kibo
// out-of-process IPC extensions (`http_read` + dynamic `ui_tab`).
package kibosdk

import (
	"bufio"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"strings"
	"sync"
)

const (
	JSONRPCVersion = "2.0"

	// MaxFrameBytes supports NDJSON lines up to 16 MiB.
	MaxFrameBytes = 16 * 1024 * 1024

	// DefaultMaxBodyBytes caps total bytes buffered by ReadFull* (32 MiB).
	DefaultMaxBodyBytes = 32 * 1024 * 1024

	// DefaultChunkBytes is the default chunk size requested from http_read.get_body_*.
	DefaultChunkBytes = 512 * 1024

	// MaxChunkBytes is the maximum raw byte chunk size accepted by Kibo (1 MiB).
	MaxChunkBytes = 1024 * 1024
)

// BadgeTone controls visual styling of badges and table rows in Kibo's UI.
type BadgeTone string

const (
	ToneNeutral BadgeTone = "neutral"
	ToneInfo    BadgeTone = "info"
	ToneSuccess BadgeTone = "success"
	ToneWarning BadgeTone = "warning"
	ToneDanger  BadgeTone = "danger"
)

type TableColumn struct {
	ID    string  `json:"id"`
	Label string  `json:"label"`
	Width *uint16 `json:"width,omitempty"`
}

type TableRow struct {
	ID    string    `json:"id"`
	Cells []string  `json:"cells"`
	Tone  BadgeTone `json:"tone,omitempty"`
}

type KeyValueItem struct {
	Key   string `json:"key"`
	Value string `json:"value"`
}

type UiNode map[string]any

func Uint16Ptr(v uint16) *uint16 { return &v }

func Column(children []UiNode, gap uint16) UiNode {
	if gap == 0 {
		gap = 8
	}
	return UiNode{"type": "column", "gap": gap, "children": children}
}

func Row(children []UiNode, gap uint16) UiNode {
	if gap == 0 {
		gap = 8
	}
	return UiNode{"type": "row", "gap": gap, "children": children}
}

func Card(children []UiNode, title string) UiNode {
	n := UiNode{"type": "card", "children": children}
	if title != "" {
		n["title"] = title
	}
	return n
}

func Scrollable(child UiNode, maxHeight uint16) UiNode {
	n := UiNode{"type": "scrollable", "child": child}
	if maxHeight > 0 {
		n["max_height"] = maxHeight
	}
	return n
}

func SplitPane(left, right UiNode, ratio float32) UiNode {
	if ratio <= 0 || ratio >= 1 {
		ratio = 0.5
	}
	return UiNode{"type": "split_pane", "left": left, "right": right, "ratio": ratio}
}

func Text(value string, muted, monospace bool) UiNode {
	return UiNode{"type": "text", "value": value, "muted": muted, "monospace": monospace}
}

func Heading(value string, level uint8) UiNode {
	if level == 0 {
		level = 2
	}
	return UiNode{"type": "heading", "value": value, "level": level}
}

func Badge(label string, tone BadgeTone) UiNode {
	if tone == "" {
		tone = ToneNeutral
	}
	return UiNode{"type": "badge", "label": label, "tone": tone}
}

func Button(id, label string, primary, disabled bool) UiNode {
	return UiNode{"type": "button", "id": id, "label": label, "primary": primary, "disabled": disabled}
}

func TextInput(id, value, placeholder string) UiNode {
	return UiNode{"type": "text_input", "id": id, "value": value, "placeholder": placeholder}
}

func Checkbox(id, label string, checked bool) UiNode {
	return UiNode{"type": "checkbox", "id": id, "label": label, "checked": checked}
}

func Toggler(id, label string, checked bool) UiNode {
	return UiNode{"type": "toggler", "id": id, "label": label, "checked": checked}
}

func Table(id string, columns []TableColumn, rows []TableRow, emptyText string) UiNode {
	if rows == nil {
		rows = []TableRow{}
	}
	n := UiNode{"type": "table", "id": id, "columns": columns, "rows": rows}
	if emptyText != "" {
		n["empty_text"] = emptyText
	}
	return n
}

func CodeBlock(content string, maxLines int) UiNode {
	n := UiNode{"type": "code_block", "content": content}
	if maxLines > 0 {
		n["max_lines"] = maxLines
	}
	return n
}

func KeyValue(items []KeyValueItem) UiNode {
	return UiNode{"type": "key_value", "items": items}
}

func Progress(value float32, label string) UiNode {
	if value < 0 {
		value = 0
	}
	if value > 1 {
		value = 1
	}
	n := UiNode{"type": "progress", "value": value}
	if label != "" {
		n["label"] = label
	}
	return n
}

func Divider() UiNode {
	return UiNode{"type": "divider"}
}

type InitParams struct {
	APIVersion     uint32 `json:"api_version"`
	KiboVersion    string `json:"kibo_version"`
	ExtensionID    string `json:"extension_id"`
	ProjectName    string `json:"project_name"`
	ProjectProfile string `json:"project_profile"`
}

type HttpExchangeEvent struct {
	Index             int        `json:"index"`
	TransactionID     *string    `json:"transaction_id,omitempty"`
	Method            string     `json:"method"`
	URL               string     `json:"url"`
	Host              string     `json:"host"`
	Path              string     `json:"path"`
	Status            uint16     `json:"status"`
	ContentType       string     `json:"content_type"`
	RequestBytes      int        `json:"request_bytes"`
	ResponseBytes     int        `json:"response_bytes"`
	InScope           bool       `json:"in_scope"`
	SourceTool        string     `json:"source_tool"`
	RequestHeaders    [][]string `json:"request_headers"`
	ResponseHeaders   [][]string `json:"response_headers"`
	RequestPreview    string     `json:"request_preview"`
	ResponsePreview   string     `json:"response_preview"`
	RequestTruncated  bool       `json:"request_truncated"`
	ResponseTruncated bool       `json:"response_truncated"`
}

type UiEventParams struct {
	SurfaceID string  `json:"surface_id"`
	ActionID  string  `json:"action_id"`
	Kind      string  `json:"kind"`
	Value     *string `json:"value,omitempty"`
	Checked   *bool   `json:"checked,omitempty"`
	RowID     *string `json:"row_id,omitempty"`
}

type BodyChunkResult struct {
	Index      int    `json:"index"`
	Side       string `json:"side"`
	Offset     int    `json:"offset"`
	Length     int    `json:"length"`
	TotalBytes int    `json:"total_bytes"`
	EOF        bool   `json:"eof"`
	Encoding   string `json:"encoding"`
	Body       string `json:"body"`
}

func (c *BodyChunkResult) DecodeBytes() ([]byte, error) {
	if c.Encoding == "base64" {
		return base64.StdEncoding.DecodeString(c.Body)
	}
	return []byte(c.Body), nil
}

type RPCError struct {
	Code    int    `json:"code"`
	Message string `json:"message"`
}

func (e *RPCError) Error() string {
	return fmt.Sprintf("RPC %d: %s", e.Code, e.Message)
}

type rpcInbound struct {
	ID     json.RawMessage `json:"id,omitempty"`
	Method string          `json:"method,omitempty"`
	Params json.RawMessage `json:"params,omitempty"`
	Result json.RawMessage `json:"result,omitempty"`
	Error  *RPCError       `json:"error,omitempty"`
}

type rpcNotification struct {
	JSONRPC string `json:"jsonrpc"`
	Method  string `json:"method"`
	Params  any    `json:"params"`
}

type rpcRequest struct {
	JSONRPC string `json:"jsonrpc"`
	ID      int64  `json:"id"`
	Method  string `json:"method"`
	Params  any    `json:"params"`
}

type rpcCallback func(result json.RawMessage, rpcErr *RPCError)

type Extension struct {
	ExtensionID    string
	ProjectName    string
	ProjectProfile string

	mu      sync.Mutex
	out     io.Writer
	nextID  int64
	pending map[int64]rpcCallback

	onInit          func(InitParams)
	onHttpCompleted func(HttpExchangeEvent)
	onUiEvent       func(UiEventParams)
}

func New() *Extension {
	return &Extension{
		ProjectProfile: "standard",
		out:            os.Stdout,
		nextID:         1,
		pending:        make(map[int64]rpcCallback),
	}
}

func (e *Extension) OnInit(fn func(InitParams))                 { e.onInit = fn }
func (e *Extension) OnHttpCompleted(fn func(HttpExchangeEvent)) { e.onHttpCompleted = fn }
func (e *Extension) OnUiEvent(fn func(UiEventParams))           { e.onUiEvent = fn }

func (e *Extension) writeFrame(v any) {
	b, err := json.Marshal(v)
	if err != nil {
		fmt.Fprintf(os.Stderr, "[kibo-sdk] marshal error: %v\n", err)
		return
	}
	b = append(b, '\n')
	e.mu.Lock()
	defer e.mu.Unlock()
	if e.out != nil {
		if _, err := e.out.Write(b); err != nil {
			fmt.Fprintf(os.Stderr, "[kibo-sdk] write error: %v\n", err)
		}
	}
}

func (e *Extension) Notify(method string, params any) {
	e.writeFrame(rpcNotification{
		JSONRPC: JSONRPCVersion,
		Method:  method,
		Params:  params,
	})
}

func (e *Extension) Render(root UiNode, surfaceID, title string) {
	if surfaceID == "" {
		surfaceID = "main"
	}
	e.Notify("ui.render", map[string]any{
		"surface_id": surfaceID,
		"title":      title,
		"root":       root,
	})
}

func (e *Extension) AppendTableRows(tableID string, rows []TableRow, surfaceID string, maxRows int) {
	if surfaceID == "" {
		surfaceID = "main"
	}
	payload := map[string]any{
		"surface_id": surfaceID,
		"table_id":   tableID,
		"rows":       rows,
	}
	if maxRows > 0 {
		payload["max_rows"] = maxRows
	}
	e.Notify("ui.append_table_rows", payload)
}

func (e *Extension) Toast(message, level string) {
	if level == "" {
		level = "info"
	}
	e.Notify("ui.toast", map[string]string{"level": level, "message": message})
}

func (e *Extension) Log(message string) {
	e.Notify("log.output", map[string]string{"message": message})
}

func (e *Extension) LogError(message string) {
	e.Notify("log.error", map[string]string{"message": message})
}

func (e *Extension) call(method string, params any, cb rpcCallback) int64 {
	e.mu.Lock()
	id := e.nextID
	e.nextID++
	if cb != nil {
		e.pending[id] = cb
	}
	e.mu.Unlock()

	e.writeFrame(rpcRequest{
		JSONRPC: JSONRPCVersion,
		ID:      id,
		Method:  method,
		Params:  params,
	})
	return id
}

func buildBodyParams(index, offset, length int, encoding string) map[string]any {
	if offset < 0 {
		offset = 0
	}
	if length <= 0 {
		length = DefaultChunkBytes
	}
	if length > MaxChunkBytes {
		length = MaxChunkBytes
	}
	p := map[string]any{
		"index":  index,
		"offset": offset,
		"len":    length,
	}
	if encoding != "" {
		p["encoding"] = encoding
	}
	return p
}

func (e *Extension) GetBodyRequest(index, offset, length int, encoding string, cb func(*BodyChunkResult, *RPCError)) int64 {
	return e.call("http_read.get_body_request", buildBodyParams(index, offset, length, encoding), func(raw json.RawMessage, rpcErr *RPCError) {
		if cb == nil {
			return
		}
		if rpcErr != nil {
			cb(nil, rpcErr)
			return
		}
		var res BodyChunkResult
		if err := json.Unmarshal(raw, &res); err != nil {
			cb(nil, &RPCError{Code: -32700, Message: err.Error()})
			return
		}
		cb(&res, nil)
	})
}

func (e *Extension) GetBodyResponse(index, offset, length int, encoding string, cb func(*BodyChunkResult, *RPCError)) int64 {
	return e.call("http_read.get_body_response", buildBodyParams(index, offset, length, encoding), func(raw json.RawMessage, rpcErr *RPCError) {
		if cb == nil {
			return
		}
		if rpcErr != nil {
			cb(nil, rpcErr)
			return
		}
		var res BodyChunkResult
		if err := json.Unmarshal(raw, &res); err != nil {
			cb(nil, &RPCError{Code: -32700, Message: err.Error()})
			return
		}
		cb(&res, nil)
	})
}

func (e *Extension) readFull(method string, index int, maxBytes int, cb func([]byte, error)) {
	if maxBytes <= 0 {
		maxBytes = DefaultMaxBodyBytes
	}
	var buf []byte
	var fetch func(offset int)
	fetch = func(offset int) {
		e.call(method, buildBodyParams(index, offset, DefaultChunkBytes, "base64"), func(raw json.RawMessage, rpcErr *RPCError) {
			if rpcErr != nil {
				cb(nil, rpcErr)
				return
			}
			var chunk BodyChunkResult
			if err := json.Unmarshal(raw, &chunk); err != nil {
				cb(nil, err)
				return
			}
			decoded, err := chunk.DecodeBytes()
			if err != nil {
				cb(nil, err)
				return
			}
			if len(buf)+len(decoded) > maxBytes {
				cb(nil, fmt.Errorf("body exceeded maxBytes limit (%d bytes)", maxBytes))
				return
			}
			buf = append(buf, decoded...)
			if chunk.EOF || chunk.Length == 0 {
				cb(buf, nil)
				return
			}
			nextOffset := chunk.Offset + chunk.Length
			if nextOffset <= offset {
				cb(nil, fmt.Errorf("body reader stalled at offset %d with eof=false", offset))
				return
			}
			fetch(nextOffset)
		})
	}
	fetch(0)
}

func (e *Extension) ReadFullRequest(index int, cb func([]byte, error)) {
	e.readFull("http_read.get_body_request", index, DefaultMaxBodyBytes, cb)
}

func (e *Extension) ReadFullResponse(index int, cb func([]byte, error)) {
	e.readFull("http_read.get_body_response", index, DefaultMaxBodyBytes, cb)
}

func (e *Extension) Run() error {
	return e.RunIO(os.Stdin, os.Stdout)
}

func (e *Extension) RunIO(r io.Reader, w io.Writer) error {
	e.mu.Lock()
	e.out = w
	e.mu.Unlock()

	reader := bufio.NewReaderSize(r, 64*1024)
	var lineBuf []byte
	skipping := false
	for {
		frag, err := reader.ReadBytes('\n')
		if len(frag) > 0 {
			if skipping {
				if frag[len(frag)-1] == '\n' {
					skipping = false
				}
			} else if len(lineBuf)+len(frag) > MaxFrameBytes {
				e.LogError(fmt.Sprintf("Skipping oversized frame (> %d bytes)", MaxFrameBytes))
				lineBuf = lineBuf[:0]
				if frag[len(frag)-1] != '\n' {
					skipping = true
				}
			} else {
				lineBuf = append(lineBuf, frag...)
				if err == nil || err == io.EOF {
					line := strings.TrimSpace(string(lineBuf))
					lineBuf = lineBuf[:0]
					if line != "" {
						var msg rpcInbound
						if jerr := json.Unmarshal([]byte(line), &msg); jerr != nil {
							e.LogError(fmt.Sprintf("Invalid JSON from host: %v", jerr))
						} else {
							e.dispatch(msg)
						}
					}
				}
			}
		}
		if err != nil {
			if err == io.EOF {
				if len(lineBuf) > 0 && !skipping {
					line := strings.TrimSpace(string(lineBuf))
					if line != "" {
						var msg rpcInbound
						if jerr := json.Unmarshal([]byte(line), &msg); jerr != nil {
							e.LogError(fmt.Sprintf("Invalid JSON from host: %v", jerr))
						} else {
							e.dispatch(msg)
						}
					}
				}
				e.failPending(&RPCError{Code: -32000, Message: "host closed stdin (EOF)"})
				return nil
			}
			e.failPending(&RPCError{Code: -32000, Message: fmt.Sprintf("stdin read error: %v", err)})
			return err
		}
	}
}

func (e *Extension) failPending(rpcErr *RPCError) {
	e.mu.Lock()
	pending := e.pending
	e.pending = make(map[int64]rpcCallback)
	e.mu.Unlock()
	for _, cb := range pending {
		if cb != nil {
			cb(nil, rpcErr)
		}
	}
}

func (e *Extension) dispatch(msg rpcInbound) {
	hasID := len(msg.ID) > 0 && string(msg.ID) != "null"

	if msg.Method == "" && hasID {
		var id int64
		if err := json.Unmarshal(msg.ID, &id); err == nil {
			e.mu.Lock()
			cb := e.pending[id]
			delete(e.pending, id)
			e.mu.Unlock()
			if cb != nil {
				cb(msg.Result, msg.Error)
			}
		}
		return
	}

	switch msg.Method {
	case "kibo.init":
		var p InitParams
		if err := json.Unmarshal(msg.Params, &p); err != nil {
			e.LogError(fmt.Sprintf("Invalid kibo.init params: %v", err))
			return
		}
		e.ExtensionID = p.ExtensionID
		e.ProjectName = p.ProjectName
		if p.ProjectProfile != "" {
			e.ProjectProfile = p.ProjectProfile
		}
		if e.onInit != nil {
			e.onInit(p)
		}

	case "event.http_completed":
		if e.onHttpCompleted == nil {
			return
		}
		var ev HttpExchangeEvent
		if err := json.Unmarshal(msg.Params, &ev); err != nil {
			e.LogError(fmt.Sprintf("Invalid event.http_completed params: %v", err))
			return
		}
		e.onHttpCompleted(ev)

	case "ui.event":
		if e.onUiEvent == nil {
			return
		}
		var ev UiEventParams
		if err := json.Unmarshal(msg.Params, &ev); err != nil {
			e.LogError(fmt.Sprintf("Invalid ui.event params: %v", err))
			return
		}
		e.onUiEvent(ev)
	}
}
