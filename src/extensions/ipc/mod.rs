//! Out-of-process multi-language IPC extension runtime (read-only `http_read` + dynamic `ui_tab`).
pub mod manifest;
pub mod protocol;
pub mod runtime;
pub mod ui_tree;

pub use manifest::{
    API_VERSION, DEFAULT_INLINE_BODY_BYTES, ExtensionManifest, MAX_INLINE_BODY_BYTES, Permission,
    SubscriptionFilter,
};
pub use protocol::{
    HostAction, HttpExchangeEvent, InitParams, UiEventParams, slice_exchange_body_chunk,
};
pub use runtime::{
    ExtensionHost, ExtensionStatus, ExtensionUiSurface, MAX_IPC_LINE_BYTES, MAX_STDERR_LINE_BYTES,
    NeedsTrustApproval, compute_extension_digest, detect_sandbox_mode, sanitize_toast_message,
};
pub use ui_tree::{BadgeTone, KeyValueItem, TableColumn, TableRow, UiEventKind, UiNode};
