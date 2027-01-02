#!/usr/bin/env python3
"""Example Kibo IPC Extension (Python): Passive Security Header Auditor with dynamic UI tab."""

from __future__ import annotations

import os
import sys
from pathlib import Path
from typing import Any, Dict, List, Set

SDK_DIR = Path(__file__).resolve().parents[2] / "python"
sys.path.insert(0, str(SDK_DIR))

from kibo_sdk import KiboExtension, ui  # noqa: E402

BASE_REQUIRED_HEADERS = [
    "content-security-policy",
    "x-frame-options",
    "x-content-type-options",
]

ext = KiboExtension()
findings: List[Dict[str, Any]] = []
seen_keys: Set[str] = set()
filter_query = ""
in_scope_only = False


def render_ui() -> None:
    q = filter_query.strip().lower()
    rows = []
    for item in findings:
        if in_scope_only and not item.get("in_scope", True):
            continue
        haystack = f"{item['host']} {item['path']} {item['missing']}".lower()
        if q and q not in haystack:
            continue
        rows.append(
            {
                "id": item["id"],
                "cells": [
                    item["method"],
                    item["host"],
                    item["path"],
                    str(item["status"]),
                    item["missing"],
                ],
                "tone": "warning" if item["count"] >= 3 else "info",
            }
        )

    root = ui.column(
        [
            ui.row(
                [
                    ui.heading("Security Header Auditor", level=2),
                    ui.badge(
                        f"{len(rows)} shown / {len(findings)} total",
                        tone="warning" if rows else "success",
                    ),
                    ui.badge(f"Project: {ext.project_name or 'Untitled'}", tone="neutral"),
                ],
                gap=8,
            ),
            ui.row(
                [
                    ui.text_input(
                        "filter",
                        value=filter_query,
                        placeholder="Filter host, path, or missing header...",
                    ),
                    ui.toggler("in_scope_only", "In-scope only", checked=in_scope_only),
                    ui.button("clear", "Clear findings"),
                ],
                gap=8,
            ),
            ui.divider(),
            ui.table(
                id="findings_table",
                columns=[
                    {"id": "method", "label": "Method", "width": 70},
                    {"id": "host", "label": "Host", "width": 170},
                    {"id": "path", "label": "Path", "width": 200},
                    {"id": "status", "label": "Status", "width": 64},
                    {"id": "missing", "label": "Missing Headers"},
                ],
                rows=rows,
                empty_text="No missing security headers detected yet. Browse through Kibo Proxy or click 'Scan history'.",
            ),
        ],
        gap=8,
    )
    ext.render(root, surface_id="main", title="Security Header Auditor")


@ext.on_init
def handle_init(params: Dict[str, Any]) -> None:
    ext.log(
        f"Security Header Auditor ready for project '{ext.project_name}' "
        f"(api_version={params.get('api_version', 1)}, pid={os.getpid()})"
    )
    render_ui()


@ext.on_http_completed
def handle_http(event: Dict[str, Any]) -> None:
    url = event.get("url", "")
    headers = {k.lower(): v for k, v in event.get("response_headers", [])}
    required = list(BASE_REQUIRED_HEADERS)
    if url.lower().startswith("https://"):
        required.insert(1, "strict-transport-security")

    missing = [h for h in required if h not in headers]
    if not missing:
        return

    host = event.get("host", "")
    path = event.get("path", "/")
    method = event.get("method", "GET")
    status = event.get("status", 0)
    in_scope = bool(event.get("in_scope", False))
    key = f"{method}:{host}{path}"
    if key in seen_keys:
        return
    seen_keys.add(key)

    missing_csv = ", ".join(missing)
    findings.append(
        {
            "id": key,
            "method": method,
            "host": host,
            "path": path,
            "status": status,
            "missing": missing_csv,
            "count": len(missing),
            "in_scope": in_scope,
        }
    )
    ext.log(f"[{'MEDIUM' if len(missing) >= 3 else 'LOW'}] {method} {url} missing: {missing_csv}")
    render_ui()


@ext.on_ui_event
def handle_ui_event(event: Dict[str, Any]) -> None:
    global filter_query, in_scope_only
    action_id = event.get("action_id")
    if action_id == "filter":
        filter_query = event.get("value") or ""
        render_ui()
    elif action_id == "in_scope_only":
        in_scope_only = bool(event.get("checked", False))
        render_ui()
    elif action_id == "clear":
        findings.clear()
        seen_keys.clear()
        ext.toast("Cleared Security Header Auditor findings", level="info")
        render_ui()


if __name__ == "__main__":
    ext.run()
