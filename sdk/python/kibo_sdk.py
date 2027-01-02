"""Zero-dependency Python 3 SDK for building Kibo out-of-process IPC extensions
(`http_read` + dynamic `ui_tab`)."""

from __future__ import annotations

import base64
import json
import sys
from typing import Any, Callable, Dict, List, Optional

DEFAULT_CHUNK_BYTES = 512 * 1024
MAX_CHUNK_BYTES = 1024 * 1024
DEFAULT_MAX_BODY_BYTES = 32 * 1024 * 1024

RpcCallback = Callable[[Optional[Dict[str, Any]], Optional[Dict[str, Any]]], None]
BodyCallback = Callable[[Optional[bytes], Optional[str]], None]


class ui:
    """Declarative UI node builders matching Kibo's native Iced renderer."""

    @staticmethod
    def column(children: List[Dict[str, Any]], gap: int = 8) -> Dict[str, Any]:
        return {"type": "column", "gap": gap, "children": children}

    @staticmethod
    def row(children: List[Dict[str, Any]], gap: int = 8) -> Dict[str, Any]:
        return {"type": "row", "gap": gap, "children": children}

    @staticmethod
    def card(children: List[Dict[str, Any]], title: Optional[str] = None) -> Dict[str, Any]:
        node: Dict[str, Any] = {"type": "card", "children": children}
        if title is not None:
            node["title"] = title
        return node

    @staticmethod
    def scrollable(child: Dict[str, Any], max_height: Optional[int] = None) -> Dict[str, Any]:
        node: Dict[str, Any] = {"type": "scrollable", "child": child}
        if max_height is not None:
            node["max_height"] = max_height
        return node

    @staticmethod
    def split_pane(
        left: Dict[str, Any], right: Dict[str, Any], ratio: float = 0.5
    ) -> Dict[str, Any]:
        return {"type": "split_pane", "left": left, "right": right, "ratio": ratio}

    @staticmethod
    def text(value: str, muted: bool = False, monospace: bool = False) -> Dict[str, Any]:
        return {"type": "text", "value": value, "muted": muted, "monospace": monospace}

    @staticmethod
    def heading(value: str, level: int = 2) -> Dict[str, Any]:
        return {"type": "heading", "value": value, "level": level}

    @staticmethod
    def badge(label: str, tone: str = "neutral") -> Dict[str, Any]:
        return {"type": "badge", "label": label, "tone": tone}

    @staticmethod
    def button(
        id: str, label: str, primary: bool = False, disabled: bool = False
    ) -> Dict[str, Any]:
        return {
            "type": "button",
            "id": id,
            "label": label,
            "primary": primary,
            "disabled": disabled,
        }

    @staticmethod
    def text_input(id: str, value: str = "", placeholder: str = "") -> Dict[str, Any]:
        return {
            "type": "text_input",
            "id": id,
            "value": value,
            "placeholder": placeholder,
        }

    @staticmethod
    def checkbox(id: str, label: str, checked: bool = False) -> Dict[str, Any]:
        return {"type": "checkbox", "id": id, "label": label, "checked": checked}

    @staticmethod
    def toggler(id: str, label: str, checked: bool = False) -> Dict[str, Any]:
        return {"type": "toggler", "id": id, "label": label, "checked": checked}

    @staticmethod
    def table(
        id: str,
        columns: List[Dict[str, Any]],
        rows: List[Dict[str, Any]],
        empty_text: Optional[str] = None,
    ) -> Dict[str, Any]:
        node: Dict[str, Any] = {
            "type": "table",
            "id": id,
            "columns": columns,
            "rows": rows,
        }
        if empty_text is not None:
            node["empty_text"] = empty_text
        return node

    @staticmethod
    def code_block(content: str, max_lines: Optional[int] = None) -> Dict[str, Any]:
        node: Dict[str, Any] = {"type": "code_block", "content": content}
        if max_lines is not None:
            node["max_lines"] = max_lines
        return node

    @staticmethod
    def key_value(items: List[Dict[str, str]]) -> Dict[str, Any]:
        return {"type": "key_value", "items": items}

    @staticmethod
    def progress(value: float, label: Optional[str] = None) -> Dict[str, Any]:
        node: Dict[str, Any] = {"type": "progress", "value": value}
        if label is not None:
            node["label"] = label
        return node

    @staticmethod
    def divider() -> Dict[str, Any]:
        return {"type": "divider"}


class KiboExtension:
    """NDJSON JSON-RPC 2.0 client for Kibo's `http_read` + `ui_tab` IPC protocol."""

    def __init__(self) -> None:
        self._handlers: Dict[str, Callable[[Dict[str, Any]], Any]] = {}
        self._pending: Dict[int, RpcCallback] = {}
        self._next_rpc_id: int = 1
        self.project_name: str = ""
        self.project_profile: str = "standard"
        self.extension_id: str = ""

    def on_init(self, fn: Callable[[Dict[str, Any]], None]):
        self._handlers["kibo.init"] = fn
        return fn

    def on_http_completed(self, fn: Callable[[Dict[str, Any]], None]):
        self._handlers["event.http_completed"] = fn
        return fn

    def on_ui_event(self, fn: Callable[[Dict[str, Any]], None]):
        self._handlers["ui.event"] = fn
        return fn

    def _write(self, obj: Dict[str, Any]) -> None:
        try:
            sys.stdout.write(json.dumps(obj, ensure_ascii=False) + "\n")
            sys.stdout.flush()
        except BrokenPipeError:
            pass

    def notify(self, method: str, params: Dict[str, Any]) -> None:
        self._write({"jsonrpc": "2.0", "method": method, "params": params})

    def render(
        self, root: Dict[str, Any], surface_id: str = "main", title: str = ""
    ) -> None:
        self.notify("ui.render", {"surface_id": surface_id, "title": title, "root": root})

    def append_table_rows(
        self,
        table_id: str,
        rows: List[Dict[str, Any]],
        surface_id: str = "main",
        max_rows: Optional[int] = None,
    ) -> None:
        params: Dict[str, Any] = {
            "surface_id": surface_id,
            "table_id": table_id,
            "rows": rows,
        }
        if max_rows is not None:
            params["max_rows"] = max_rows
        self.notify("ui.append_table_rows", params)

    def toast(self, message: str, level: str = "info") -> None:
        self.notify("ui.toast", {"level": level, "message": message})

    def log(self, message: str) -> None:
        self.notify("log.output", {"message": message})

    def log_error(self, message: str) -> None:
        self.notify("log.error", {"message": message})

    def _call(
        self,
        method: str,
        params: Dict[str, Any],
        callback: RpcCallback,
    ) -> int:
        rpc_id = self._next_rpc_id
        self._next_rpc_id += 1
        self._pending[rpc_id] = callback
        self._write(
            {
                "jsonrpc": "2.0",
                "id": rpc_id,
                "method": method,
                "params": params,
            }
        )
        return rpc_id

    def get_body_request(
        self,
        index: int,
        callback: RpcCallback,
        offset: int = 0,
        length: int = DEFAULT_CHUNK_BYTES,
        encoding: Optional[str] = None,
    ) -> int:
        params: Dict[str, Any] = {
            "index": index,
            "offset": max(0, int(offset)),
            "len": max(1, min(int(length), MAX_CHUNK_BYTES)),
        }
        if encoding is not None:
            params["encoding"] = encoding
        return self._call("http_read.get_body_request", params, callback)

    def get_body_response(
        self,
        index: int,
        callback: RpcCallback,
        offset: int = 0,
        length: int = DEFAULT_CHUNK_BYTES,
        encoding: Optional[str] = None,
    ) -> int:
        params: Dict[str, Any] = {
            "index": index,
            "offset": max(0, int(offset)),
            "len": max(1, min(int(length), MAX_CHUNK_BYTES)),
        }
        if encoding is not None:
            params["encoding"] = encoding
        return self._call("http_read.get_body_response", params, callback)

    def _read_full(
        self,
        method: str,
        index: int,
        callback: BodyCallback,
        chunk_size: int = DEFAULT_CHUNK_BYTES,
        encoding: str = "base64",
        max_bytes: int = DEFAULT_MAX_BODY_BYTES,
    ) -> None:
        buf = bytearray()
        step = max(1, min(int(chunk_size), MAX_CHUNK_BYTES))
        cap = max(1, int(max_bytes))

        def fetch(offset: int) -> None:
            def on_reply(
                result: Optional[Dict[str, Any]],
                error: Optional[Dict[str, Any]],
            ) -> None:
                if error is not None:
                    callback(None, f"RPC {error.get('code')}: {error.get('message')}")
                    return
                if not result:
                    callback(None, "Empty RPC result")
                    return
                raw_body = result.get("body", "")
                if result.get("encoding") == "base64":
                    chunk = base64.b64decode(raw_body)
                else:
                    chunk = raw_body.encode("utf-8", errors="replace")
                if len(buf) + len(chunk) > cap:
                    callback(None, f"Body exceeded max_bytes limit ({cap} bytes)")
                    return
                buf.extend(chunk)
                if result.get("eof", True) or result.get("length", 0) == 0:
                    callback(bytes(buf), None)
                else:
                    next_offset = int(result.get("offset", offset)) + int(
                        result.get("length", len(chunk))
                    )
                    if next_offset <= offset:
                        callback(
                            None,
                            f"Body reader stalled at offset {offset} with eof=false",
                        )
                        return
                    fetch(next_offset)

            self._call(
                method,
                {
                    "index": index,
                    "offset": offset,
                    "len": step,
                    "encoding": encoding,
                },
                on_reply,
            )

        fetch(0)

    def read_full_request(
        self,
        index: int,
        callback: BodyCallback,
        chunk_size: int = DEFAULT_CHUNK_BYTES,
        max_bytes: int = DEFAULT_MAX_BODY_BYTES,
    ) -> None:
        self._read_full(
            "http_read.get_body_request",
            index,
            callback,
            chunk_size,
            max_bytes=max_bytes,
        )

    def read_full_response(
        self,
        index: int,
        callback: BodyCallback,
        chunk_size: int = DEFAULT_CHUNK_BYTES,
        max_bytes: int = DEFAULT_MAX_BODY_BYTES,
    ) -> None:
        self._read_full(
            "http_read.get_body_response",
            index,
            callback,
            chunk_size,
            max_bytes=max_bytes,
        )

    def _fail_pending(self, message: str) -> None:
        pending = list(self._pending.items())
        self._pending.clear()
        err = {"code": -32000, "message": message}
        for msg_id, cb in pending:
            try:
                cb(None, err)
            except Exception as exc:  # pragma: no cover
                self.log_error(f"RPC callback error for id={msg_id}: {exc}")

    def run(self) -> None:
        try:
            for raw_line in sys.stdin:
                line = raw_line.strip()
                if not line:
                    continue
                try:
                    msg = json.loads(line)
                except json.JSONDecodeError as exc:
                    self.log_error(f"Invalid JSON from host: {exc}")
                    continue

                method = msg.get("method")
                msg_id = msg.get("id")

                if method is None and msg_id is not None:
                    cb = self._pending.pop(msg_id, None)
                    if cb is not None:
                        try:
                            cb(msg.get("result"), msg.get("error"))
                        except Exception as exc:  # pragma: no cover
                            self.log_error(f"RPC callback error for id={msg_id}: {exc}")
                    continue

                params = msg.get("params") or {}
                if method == "kibo.init":
                    self.extension_id = params.get("extension_id", "")
                    self.project_name = params.get("project_name", "")
                    self.project_profile = params.get("project_profile", "standard")

                handler = self._handlers.get(method)
                if handler is None:
                    continue

                try:
                    handler(params)
                except Exception as exc:  # pragma: no cover
                    self.log_error(f"Handler error for {method}: {exc}")
        finally:
            self._fail_pending("Host closed stdin (EOF)")
