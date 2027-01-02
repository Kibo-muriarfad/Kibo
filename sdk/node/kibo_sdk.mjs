// Zero-dependency Node.js (ESM) SDK for Kibo's `http_read` + `ui_tab` IPC protocol.
import readline from "node:readline";

export const DEFAULT_CHUNK_BYTES = 512 * 1024;
export const MAX_CHUNK_BYTES = 1024 * 1024;
export const DEFAULT_MAX_BODY_BYTES = 32 * 1024 * 1024;

export const ui = {
  column: (children, gap = 8) => ({ type: "column", gap, children }),
  row: (children, gap = 8) => ({ type: "row", gap, children }),
  card: (children, title = undefined) => ({
    type: "card",
    ...(title !== undefined ? { title } : {}),
    children,
  }),
  scrollable: (child, maxHeight = undefined) => ({
    type: "scrollable",
    ...(maxHeight !== undefined ? { max_height: maxHeight } : {}),
    child,
  }),
  splitPane: (left, right, ratio = 0.5) => ({
    type: "split_pane",
    left,
    right,
    ratio,
  }),
  text: (value, { muted = false, monospace = false } = {}) => ({
    type: "text",
    value,
    muted,
    monospace,
  }),
  heading: (value, level = 2) => ({ type: "heading", value, level }),
  badge: (label, tone = "neutral") => ({ type: "badge", label, tone }),
  button: (id, label, { primary = false, disabled = false } = {}) => ({
    type: "button",
    id,
    label,
    primary,
    disabled,
  }),
  textInput: (id, value = "", placeholder = "") => ({
    type: "text_input",
    id,
    value,
    placeholder,
  }),
  checkbox: (id, label, checked = false) => ({
    type: "checkbox",
    id,
    label,
    checked,
  }),
  toggler: (id, label, checked = false) => ({
    type: "toggler",
    id,
    label,
    checked,
  }),
  table: (id, columns, rows, emptyText = undefined) => ({
    type: "table",
    id,
    columns,
    rows,
    ...(emptyText !== undefined ? { empty_text: emptyText } : {}),
  }),
  codeBlock: (content, maxLines = undefined) => ({
    type: "code_block",
    content,
    ...(maxLines !== undefined ? { max_lines: maxLines } : {}),
  }),
  keyValue: (items) => ({ type: "key_value", items }),
  progress: (value, label = undefined) => ({
    type: "progress",
    value,
    ...(label !== undefined ? { label } : {}),
  }),
  divider: () => ({ type: "divider" }),
};

export class KiboExtension {
  constructor() {
    this.handlers = new Map();
    this.pending = new Map();
    this._nextRpcId = 1;
    this.extensionId = "";
    this.projectName = "";
    this.projectProfile = "standard";
  }

  onInit(fn) {
    this.handlers.set("kibo.init", fn);
    return this;
  }

  onHttpCompleted(fn) {
    this.handlers.set("event.http_completed", fn);
    return this;
  }

  onUiEvent(fn) {
    this.handlers.set("ui.event", fn);
    return this;
  }

  _write(obj) {
    try {
      process.stdout.write(`${JSON.stringify(obj)}\n`);
    } catch (err) {
      if (err?.code !== "EPIPE") {
        process.stderr.write(`[kibo-sdk] write error: ${err?.message || err}\n`);
      }
    }
  }

  notify(method, params) {
    this._write({ jsonrpc: "2.0", method, params });
  }

  render(root, { surfaceId = "main", title = "" } = {}) {
    this.notify("ui.render", { surface_id: surfaceId, title, root });
  }

  appendTableRows(tableId, rows, { surfaceId = "main", maxRows = undefined } = {}) {
    this.notify("ui.append_table_rows", {
      surface_id: surfaceId,
      table_id: tableId,
      rows,
      ...(maxRows !== undefined ? { max_rows: maxRows } : {}),
    });
  }

  toast(message, level = "info") {
    this.notify("ui.toast", { level, message });
  }

  log(message) {
    this.notify("log.output", { message });
  }

  logError(message) {
    this.notify("log.error", { message });
  }

  _call(method, params) {
    const id = this._nextRpcId++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this._write({ jsonrpc: "2.0", id, method, params });
    });
  }

  getBodyRequest(index, { offset = 0, len = DEFAULT_CHUNK_BYTES, encoding = undefined } = {}) {
    const params = {
      index,
      offset: Math.max(0, Number(offset) || 0),
      len: Math.max(1, Math.min(Number(len) || DEFAULT_CHUNK_BYTES, MAX_CHUNK_BYTES)),
      ...(encoding !== undefined ? { encoding } : {}),
    };
    return this._call("http_read.get_body_request", params);
  }

  getBodyResponse(index, { offset = 0, len = DEFAULT_CHUNK_BYTES, encoding = undefined } = {}) {
    const params = {
      index,
      offset: Math.max(0, Number(offset) || 0),
      len: Math.max(1, Math.min(Number(len) || DEFAULT_CHUNK_BYTES, MAX_CHUNK_BYTES)),
      ...(encoding !== undefined ? { encoding } : {}),
    };
    return this._call("http_read.get_body_response", params);
  }

  async _readFull(
    method,
    index,
    { chunkSize = DEFAULT_CHUNK_BYTES, maxBytes = DEFAULT_MAX_BODY_BYTES } = {},
  ) {
    const step = Math.max(1, Math.min(Number(chunkSize) || DEFAULT_CHUNK_BYTES, MAX_CHUNK_BYTES));
    const cap = Math.max(1, Number(maxBytes) || DEFAULT_MAX_BODY_BYTES);
    const chunks = [];
    let totalBytes = 0;
    let offset = 0;
    while (true) {
      const res = await this._call(method, {
        index,
        offset,
        len: step,
        encoding: "base64",
      });
      const buf =
        res.encoding === "base64"
          ? Buffer.from(res.body || "", "base64")
          : Buffer.from(res.body || "", "utf8");
      totalBytes += buf.length;
      if (totalBytes > cap) {
        throw new Error(`Body exceeded maxBytes limit (${cap} bytes)`);
      }
      chunks.push(buf);
      if (res.eof || !res.length) break;
      const nextOffset = (res.offset ?? offset) + res.length;
      if (nextOffset <= offset) {
        throw new Error(`Body reader stalled at offset ${offset} with eof=false`);
      }
      offset = nextOffset;
    }
    return Buffer.concat(chunks);
  }

  readFullRequest(index, opts = {}) {
    return this._readFull("http_read.get_body_request", index, opts);
  }

  readFullResponse(index, opts = {}) {
    return this._readFull("http_read.get_body_response", index, opts);
  }

  run() {
    process.stdout.on("error", (err) => {
      if (err?.code !== "EPIPE") {
        process.stderr.write(`[kibo-sdk] stdout error: ${err?.message || err}\n`);
      }
    });
    const rl = readline.createInterface({
      input: process.stdin,
      crlfDelay: Infinity,
    });
    rl.on("close", () => {
      const eofErr = new Error("Host closed stdin (EOF)");
      for (const [, entry] of this.pending) {
        entry.reject(eofErr);
      }
      this.pending.clear();
    });
    rl.on("line", (raw) => {
      const line = raw.trim();
      if (!line) return;
      let msg;
      try {
        msg = JSON.parse(line);
      } catch (err) {
        this.logError(`Invalid JSON from host: ${err.message}`);
        return;
      }

      if (msg.method === undefined && msg.id !== undefined) {
        const entry = this.pending.get(msg.id);
        if (entry) {
          this.pending.delete(msg.id);
          if (msg.error) {
            entry.reject(new Error(`RPC ${msg.error.code}: ${msg.error.message}`));
          } else {
            entry.resolve(msg.result);
          }
        }
        return;
      }

      const { method, params = {} } = msg;
      if (method === "kibo.init") {
        this.extensionId = params.extension_id || "";
        this.projectName = params.project_name || "";
        this.projectProfile = params.project_profile || "standard";
      }
      const handler = this.handlers.get(method);
      if (!handler) return;

      Promise.resolve(handler(params)).catch((err) => {
        this.logError(`Handler error for ${method}: ${err?.message || err}`);
      });
    });
  }
}
