#!/usr/bin/env node
// Example Kibo IPC Extension (Node.js ESM): API Endpoint Mapper with dynamic UI tab + chunked http_read.
import { KiboExtension, ui } from "../../node/kibo_sdk.mjs";

const ext = new KiboExtension();
const endpoints = new Map();
let totalRequests = 0;
let inScopeOnly = false;
let hostFilter = "";

function extractQueryParams(rawUrl) {
  try {
    const parsed = new URL(rawUrl);
    return [...new Set([...parsed.searchParams.keys()])];
  } catch {
    return [];
  }
}

function extractBodyText(rawHttp) {
  if (!rawHttp) return "";
  const sep = rawHttp.indexOf("\r\n\r\n");
  if (sep !== -1) return rawHttp.slice(sep + 4);
  const lfSep = rawHttp.indexOf("\n\n");
  if (lfSep !== -1) return rawHttp.slice(lfSep + 2);
  return rawHttp;
}

function extractJsonKeys(text) {
  const trimmed = (text || "").trim();
  if (!trimmed.startsWith("{")) return [];
  try {
    const parsed = JSON.parse(trimmed);
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
      return Object.keys(parsed).slice(0, 12);
    }
  } catch {
    // Non-JSON or truncated payload
  }
  return [];
}

function formatEndpointRow(ep) {
  const qStr = ep.queryParams.size ? [...ep.queryParams].join(", ") : "-";
  const keysStr = ep.reqKeys.size || ep.respKeys.size
    ? `req:[${[...ep.reqKeys].join(",")}] resp:[${[...ep.respKeys].join(",")}]`
    : "-";
  return {
    id: ep.id,
    cells: [ep.method, ep.host, ep.path, String(ep.lastStatus), qStr, keysStr, String(ep.hits)],
    tone: ep.lastStatus >= 500 ? "danger" : ep.lastStatus >= 400 ? "warning" : "success",
  };
}

function buildRows() {
  const q = hostFilter.trim().toLowerCase();
  const rows = [];
  for (const ep of endpoints.values()) {
    if (inScopeOnly && !ep.inScope) continue;
    const hay = `${ep.host} ${ep.path} ${[...ep.queryParams].join(" ")} ${[...ep.reqKeys].join(" ")} ${[...ep.respKeys].join(" ")}`.toLowerCase();
    if (q && !hay.includes(q)) continue;
    rows.push(formatEndpointRow(ep));
  }
  return rows;
}

function renderFull() {
  const rows = buildRows();
  const ratio = Math.min(1, endpoints.size / 50);
  const root = ui.column(
    [
      ui.row([
        ui.heading("API Endpoint Mapper (Node.js)", 2),
        ui.badge(`${endpoints.size} unique endpoints`, "info"),
        ui.badge(`${totalRequests} JSON requests`, "neutral"),
      ]),
      ui.keyValue([
        { key: "Active Project", value: ext.projectName || "Untitled" },
        { key: "Profile", value: ext.projectProfile || "standard" },
      ]),
      ui.progress(ratio, `Discovery coverage (${endpoints.size}/50 target endpoints)`),
      ui.row([
        ui.textInput("host_filter", hostFilter, "Filter host, path, query, or JSON key..."),
        ui.toggler("in_scope", "In-scope only", inScopeOnly),
        ui.button("reset", "Reset map"),
      ]),
      ui.divider(),
      ui.table(
        "api_table",
        [
          { id: "method", label: "Method", width: 68 },
          { id: "host", label: "Host", width: 150 },
          { id: "path", label: "Path", width: 185 },
          { id: "status", label: "Status", width: 58 },
          { id: "params", label: "Query", width: 110 },
          { id: "keys", label: "JSON Keys", width: 180 },
          { id: "hits", label: "Hits", width: 48 },
        ],
        rows,
        "No JSON API traffic observed yet."
      ),
    ],
    8
  );
  ext.render(root, { surfaceId: "main", title: "API Endpoint Mapper" });
}

ext.onInit((params) => {
  ext.log(
    `API Endpoint Mapper (Node.js) ready for project '${ext.projectName}' (api_version=${params.api_version ?? 1})`
  );
  renderFull();
});

ext.onHttpCompleted(async (ev) => {
  totalRequests += 1;
  const method = ev.method || "GET";
  const host = ev.host || "";
  const path = ev.path || "/";
  const status = ev.status || 0;
  const key = `${method}:${host}${path}`;
  const queryParams = extractQueryParams(ev.url || "");

  let reqText = ev.request_preview || "";
  if (ev.request_truncated) {
    try {
      const fullReq = await ext.readFullRequest(ev.index);
      reqText = extractBodyText(fullReq.toString("utf8"));
    } catch (err) {
      ext.logError(`http_read.get_body_request(#${ev.index}) failed: ${err.message}`);
    }
  }

  let respText = ev.response_preview || "";
  if (ev.response_truncated) {
    try {
      const fullResp = await ext.readFullResponse(ev.index);
      respText = extractBodyText(fullResp.toString("utf8"));
    } catch (err) {
      ext.logError(`http_read.get_body_response(#${ev.index}) failed: ${err.message}`);
    }
  }

  const reqKeys = extractJsonKeys(reqText);
  const respKeys = extractJsonKeys(respText);

  const existing = endpoints.get(key);
  if (existing) {
    existing.hits += 1;
    existing.lastStatus = status;
    for (const p of queryParams) existing.queryParams.add(p);
    for (const k of reqKeys) existing.reqKeys.add(k);
    for (const k of respKeys) existing.respKeys.add(k);
    renderFull();
    return;
  }

  const ep = {
    id: key,
    method,
    host,
    path,
    lastStatus: status,
    hits: 1,
    inScope: Boolean(ev.in_scope),
    queryParams: new Set(queryParams),
    reqKeys: new Set(reqKeys),
    respKeys: new Set(respKeys),
  };
  endpoints.set(key, ep);

  const qStr = ep.queryParams.size ? ` query=[${[...ep.queryParams].join(",")}]` : "";
  const reqStr = ep.reqKeys.size ? ` req_keys=[${[...ep.reqKeys].join(",")}]` : "";
  const respStr = ep.respKeys.size ? ` resp_keys=[${[...ep.respKeys].join(",")}]` : "";
  ext.log(
    `[API #${endpoints.size}/${totalRequests}] ${method} ${host}${path} -> HTTP ${status}${qStr}${reqStr}${respStr}`
  );

  if (!hostFilter.trim() && (!inScopeOnly || ep.inScope)) {
    ext.appendTableRows("api_table", [formatEndpointRow(ep)]);
  } else {
    renderFull();
  }
});

ext.onUiEvent((ev) => {
  if (ev.action_id === "host_filter") {
    hostFilter = ev.value || "";
    renderFull();
  } else if (ev.action_id === "in_scope") {
    inScopeOnly = Boolean(ev.checked);
    renderFull();
  } else if (ev.action_id === "reset") {
    endpoints.clear();
    totalRequests = 0;
    ext.toast("API Endpoint Mapper cleared", "info");
    renderFull();
  }
});

ext.run();
