//! Hardened floating native WebView preview window (`wry 0.58`) with automatic
//! fallback when the OS WebView runtime or `native-webview` feature is unavailable.
//!
//! Security hardening (GHSA-6whj-2m9g-cwhv):
//! - Separate floating window (never embedded over Iced widgets).
//! - Isolated temporary `WebContext` data directory deleted when the window closes.
//! - Custom protocol `kibo-render://local/...` serving ONLY sanitized in-memory
//!   Proxy History assets with strict CSP + `X-Content-Type-Options: nosniff`,
//!   returning `403 Forbidden` for any unknown or traversal path.
//! - `with_navigation_handler` enforces [`is_safe_render_url`].
//! - Popups, downloads, devtools, and IPC (`with_ipc_handler`) are completely disabled.
//! - Windows WebView2 disables background networking, sync, proxy, and autofill.
//! - Dropping the preview window on close drops `WebView` + `WebContext` + temp dir.

use super::render_sanitize::OfflineAssetStore;
#[cfg(feature = "native-webview")]
use super::render_sanitize::{
    DOCUMENT_ASSET_KEY, KIBO_RENDER_ORIGIN, KIBO_RENDER_SCHEME, STRICT_CSP, is_safe_render_url,
    sanitize_html,
};

#[cfg(all(feature = "native-webview", not(target_os = "macos")))]
const MAX_ACTIVE_PREVIEWS: usize = 2;

#[cfg(all(feature = "native-webview", not(target_os = "macos")))]
static ACTIVE_PREVIEWS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[cfg(all(feature = "native-webview", not(target_os = "macos")))]
struct PreviewGuard;

#[cfg(all(feature = "native-webview", not(target_os = "macos")))]
impl Drop for PreviewGuard {
    fn drop(&mut self) {
        ACTIVE_PREVIEWS.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}

/// Opens a hardened floating native WebView window displaying `raw_html` using ONLY
/// `assets` from Kibo's in-memory Proxy History.
///
/// Waits briefly for WebView initialization so the caller receives `Err(reason)` and can
/// fall back cleanly to the inline `render.rs` view if initialization fails.
#[cfg(feature = "native-webview")]
pub(crate) fn open_safe_preview(
    title: String,
    raw_html: String,
    base_url: Option<String>,
    mut assets: OfflineAssetStore,
    _allow_js: bool,
) -> Result<(), String> {
    // Safe Render always enforces JS off to stay synchronized with `STRICT_CSP` (`default-src 'none'`).
    let allow_js = false;
    let sanitized = sanitize_html(&raw_html, base_url.as_deref(), &assets, allow_js);
    assets.insert_document(sanitized);

    #[cfg(target_os = "macos")]
    {
        let _ = (title, assets);
        return Err(
            "Native WKWebView preview window requires main-thread AppKit dispatch; using Safe Render inline fallback."
                .to_owned(),
        );
    }

    #[cfg(not(target_os = "macos"))]
    {
        use std::sync::atomic::Ordering;
        use std::time::Duration;

        let prev = ACTIVE_PREVIEWS.fetch_add(1, Ordering::AcqRel);
        if prev >= MAX_ACTIVE_PREVIEWS {
            ACTIVE_PREVIEWS.fetch_sub(1, Ordering::AcqRel);
            return Err(format!(
                "Maximum of {MAX_ACTIVE_PREVIEWS} Safe WebView preview windows already open; close one or use inline Render."
            ));
        }
        let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);
        let guard = PreviewGuard;
        let spawn_res = kibo::core::resource_pool::spawn_managed(
            kibo::core::resource_pool::ThreadClass::Ui,
            "kibo-safe-webview",
            move || {
                let _guard = guard;
                if let Err(err) = run_preview_window(title, assets, &init_tx) {
                    let _ = init_tx.try_send(Err(err.clone()));
                    eprintln!("[kibo safe webview fallback] {err}");
                }
            },
        );
        if let Err(e) = spawn_res {
            ACTIVE_PREVIEWS.fetch_sub(1, Ordering::AcqRel);
            return Err(format!("Failed to spawn WebView preview thread: {e}"));
        }
        match init_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => Err(err),
            Err(_) => Err(
                "Timed out waiting for Safe WebView initialization; using inline Render fallback."
                    .to_owned(),
            ),
        }
    }
}

#[cfg(not(feature = "native-webview"))]
pub(crate) fn open_safe_preview(
    _title: String,
    _raw_html: String,
    _base_url: Option<String>,
    _assets: OfflineAssetStore,
    _allow_js: bool,
) -> Result<(), String> {
    Err("Native WebView feature is disabled; using Safe Render inline fallback.".to_owned())
}

#[cfg(all(feature = "native-webview", not(target_os = "macos")))]
fn run_preview_window(
    title: String,
    assets: OfflineAssetStore,
    init_tx: &std::sync::mpsc::SyncSender<Result<(), String>>,
) -> Result<(), String> {
    use std::sync::Arc;
    use tao::{
        event::{Event, WindowEvent},
        event_loop::{ControlFlow, EventLoopBuilder},
        window::WindowBuilder,
    };
    use wry::{WebContext, WebViewBuilder, http::Response};

    #[cfg(target_os = "windows")]
    use tao::platform::windows::EventLoopBuilderExtWindows as _;
    #[cfg(target_os = "windows")]
    use wry::WebViewBuilderExtWindows as _;

    #[cfg(target_os = "linux")]
    use tao::platform::unix::EventLoopBuilderExtUnix as _;

    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("WAYLAND_DISPLAY").is_some()
            && std::env::var_os("DISPLAY").is_none()
        {
            return Err(
                "Linux Wayland session without X11 detected; using Safe Render inline fallback."
                    .to_owned(),
            );
        }
        gtk::init().map_err(|e| format!("GTK init failed: {e}"))?;
    }

    let temp_dir = tempfile::Builder::new()
        .prefix("kibo-safe-webview-")
        .tempdir()
        .map_err(|e| format!("Failed to create isolated WebView temp dir: {e}"))?;

    let event_loop = {
        let mut builder = EventLoopBuilder::new();
        builder.with_any_thread(true);
        builder.build()
    };

    let window = WindowBuilder::new()
        .with_title(title)
        .with_inner_size(tao::dpi::LogicalSize::new(1024.0, 720.0))
        .build(&event_loop)
        .map_err(|e| format!("Failed to create WebView preview window: {e}"))?;

    let mut context = WebContext::new(Some(temp_dir.path().to_path_buf()));
    let store = Arc::new(assets);

    let builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_custom_protocol(KIBO_RENDER_SCHEME.into(), move |_id, request| {
            let uri = request.uri().to_string();
            if let Some((content_type, body)) = store.get_by_request_uri(&uri) {
                Response::builder()
                    .status(200)
                    .header("Content-Type", content_type.as_str())
                    .header("Content-Security-Policy", STRICT_CSP)
                    .header("X-Content-Type-Options", "nosniff")
                    .body(std::borrow::Cow::Owned(body.clone()))
                    .unwrap_or_else(|_| forbidden_response())
            } else {
                forbidden_response()
            }
        })
        .with_navigation_handler(|url| is_safe_render_url(&url))
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
        .with_download_started_handler(|_, _| false)
        .with_devtools(false)
        .with_url(format!("{KIBO_RENDER_ORIGIN}/{DOCUMENT_ASSET_KEY}"));

    #[cfg(target_os = "windows")]
    let builder = builder.with_additional_browser_args(
        "--disable-background-networking --disable-sync --no-proxy-server --disable-features=AutofillServerCommunication",
    );

    let _webview = builder
        .build(&window)
        .map_err(|e| format!("Failed to initialize native WebView: {e}"))?;

    let _ = init_tx.try_send(Ok(()));

    let mut webview_opt = Some(_webview);
    let mut context_opt = Some(context);
    let mut temp_dir_opt = Some(temp_dir);

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        #[cfg(target_os = "linux")]
        {
            while gtk::events_pending() {
                gtk::main_iteration_do(false);
            }
        }
        if let Event::WindowEvent {
            event: WindowEvent::CloseRequested,
            ..
        } = event
        {
            // Explicitly drop WebView, WebContext, and isolated temp dir so RAM returns to 0.
            drop(webview_opt.take());
            drop(context_opt.take());
            if let Some(dir) = temp_dir_opt.take() {
                let path = dir.keep();
                #[cfg(target_os = "windows")]
                {
                    let mut removed = false;
                    for _ in 0..3 {
                        if std::fs::remove_dir_all(&path).is_ok() {
                            removed = true;
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    if !removed {
                        eprintln!(
                            "[kibo safe webview] Could not immediately remove temp dir {}",
                            path.display()
                        );
                    }
                }
                #[cfg(not(target_os = "windows"))]
                {
                    let _ = std::fs::remove_dir_all(&path);
                }
            }
            *control_flow = ControlFlow::Exit;
        }
    });
}

#[cfg(all(feature = "native-webview", not(target_os = "macos")))]
fn forbidden_response() -> wry::http::Response<std::borrow::Cow<'static, [u8]>> {
    wry::http::Response::builder()
        .status(403)
        .header("X-Content-Type-Options", "nosniff")
        .body(std::borrow::Cow::Borrowed(&[][..]))
        .expect("static 403 response")
}
