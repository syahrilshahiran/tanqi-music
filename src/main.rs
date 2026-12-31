// Prevents an extra console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ui;

// The webview host: dioxus-desktop under either name (see the `desktop` and `mobile` features).
#[cfg(feature = "desktop")]
pub use dioxus::desktop as host;
#[cfg(feature = "mobile")]
pub use dioxus::mobile as host;

use app_lib::audio::stream;
use host::{wry::http::Response, Config};
use std::borrow::Cow;

const MAIN_CSS: &str = include_str!(concat!(env!("OUT_DIR"), "/main.css"));
const BOOT_JS: &str = include_str!("../assets/boot.js");
const KEYS_JS: &str = include_str!("../assets/keys.js");
const PIECES_JS: &str = include_str!("../assets/pieces.js");
const ENGINE_JS: &str = include_str!("../assets/engine.js");
const REORDER_JS: &str = include_str!("../assets/reorder.js");
const DISMISS_JS: &str = include_str!("../assets/dismiss.js");
const DRAWER_JS: &str = include_str!("../assets/drawer.js");
const PREVIEW_JS: &str = include_str!("../assets/preview.js");

fn main() {
    // WebKitGTK's DMA-BUF renderer path has a long-standing bug on many
    // Linux GPU/driver combos where hardware-accelerated video stutters.
    // Must be set before WebKit initializes.
    #[cfg(target_os = "linux")]
    std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");

    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    app_lib::init_backend();

    let head = format!(
        "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1, viewport-fit=cover\"><style>{MAIN_CSS}</style><script>{BOOT_JS}</script><script>{KEYS_JS}</script><script>{PIECES_JS}</script><script>{ENGINE_JS}</script><script>{REORDER_JS}</script><script>{DISMISS_JS}</script><script>{DRAWER_JS}</script><script>{PREVIEW_JS}</script>"
    );

    let mut cfg = Config::new().with_custom_head(head).with_asynchronous_custom_protocol("tq", |_id, request, responder| {
        let uri = request.uri().to_string();
        app_lib::runtime().spawn(async move {
            responder.respond(handle_protocol(&uri).await);
        });
    });

    #[cfg(feature = "desktop")]
    {
        use host::{LogicalSize, WindowBuilder};
        let window = WindowBuilder::new()
            .with_title("Tanqi")
            // Transparent so the mini player can float without a backdrop; the full app paints its own.
            .with_transparent(true)
            .with_inner_size(LogicalSize::new(1200.0, 800.0))
            // Small enough to check the phone layout (< 960px wide) in a desktop window.
            .with_min_inner_size(LogicalSize::new(360.0, 560.0));
        cfg = cfg.with_window(window).with_menu(None);

        // The window / taskbar icon. An icon that fails to decode is not worth
        // stopping for: the window just keeps the default one.
        match host::icon_from_memory(include_bytes!("../icons/128x128@2x.png")) {
            Ok(icon) => cfg = cfg.with_icon(icon),
            Err(e) => log::warn!("couldn't load the window icon: {e}"),
        }
    }

    #[cfg(feature = "desktop")]
    let launcher = dioxus::LaunchBuilder::desktop();
    #[cfg(feature = "mobile")]
    let launcher = dioxus::LaunchBuilder::mobile();
    launcher.with_cfg(cfg).launch(ui::App);
}

fn respond(status: u16, mime: &str, body: Vec<u8>) -> Response<Cow<'static, [u8]>> {
    Response::builder()
        .status(status)
        .header("Content-Type", mime)
        .header("Access-Control-Allow-Origin", "*")
        .body(Cow::Owned(body))
        .unwrap()
}

fn query_param(uri: &str, key: &str) -> Option<String> {
    let q = uri.split_once('?')?.1;
    q.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then(|| urlencoding::decode(v).map(|c| c.into_owned()).ok()).flatten()
    })
}

fn mime_for(path: &str) -> &'static str {
    match path.rsplit('.').next().map(|e| e.to_lowercase()).as_deref() {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("flac") => "audio/flac",
        Some("wav") => "audio/wav",
        Some("mp3") => "audio/mpeg",
        Some("m4a") | Some("aac") => "audio/mp4",
        Some("ogg") => "audio/ogg",
        _ => "application/octet-stream",
    }
}

/// `tq://localhost/file?path=..` gives local audio and cover art as they are, `/pcm?path=..` a stretch of a song as
/// samples (see `audio::stream`), and `/outline?path=..` its waveform and length.
async fn handle_protocol(uri: &str) -> Response<Cow<'static, [u8]>> {
    let path = uri.split_once("//").map(|(_, r)| r).and_then(|r| r.find('/').map(|i| &r[i..])).unwrap_or("/");
    let route = path.split('?').next().unwrap_or("/");
    match route {
        "/file" => {
            let Some(file) = query_param(uri, "path") else {
                return respond(400, "text/plain", b"missing path".to_vec());
            };
            let mime = mime_for(&file);
            if mime == "application/octet-stream" {
                return respond(403, "text/plain", b"not a servable file type".to_vec());
            }
            match tokio::fs::read(&file).await {
                // The body of a failure is what the player shows (`get` in engine.js).
                Ok(bytes) if mime.starts_with("audio/") && app_lib::audio::is_web_page(&bytes) => {
                    log::warn!("{file} holds a web page, not audio");
                    respond(502, "text/plain", app_lib::audio::WEB_PAGE_MESSAGE.into())
                }
                Ok(bytes) => respond(200, mime, bytes),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    respond(404, "text/plain", b"the file isn't there. It may have moved, or its drive or network share isn't connected.".to_vec())
                }
                Err(e) => respond(404, "text/plain", e.to_string().into_bytes()),
            }
        }
        "/pcm" | "/outline" => {
            let (Some(file), number) = (query_param(uri, "path"), |key| query_param(uri, key).and_then(|v| v.parse::<u64>().ok())) else {
                return respond(400, "text/plain", b"missing path".to_vec());
            };
            if !mime_for(&file).starts_with("audio/") {
                return respond(403, "text/plain", b"not a servable file type".to_vec());
            }
            if route == "/outline" {
                let turn = number("turn");
                return match blocking(move || app_lib::commands::outline(&file, turn)).await {
                    Ok(o) => respond(200, "application/json", serde_json::to_vec(&o).unwrap_or_default()),
                    Err(e) => respond(500, "text/plain", e.into_bytes()),
                };
            }
            let (Some(rate @ 8_000..=768_000), Some(from), Some(frames)) = (number("rate"), number("from"), number("frames")) else {
                return respond(400, "text/plain", b"missing rate, from or frames".to_vec());
            };
            let frames = frames.min(rate * MAX_PIECE_SECONDS) as usize;
            app_lib::runtime().spawn(async {
                tokio::time::sleep(stream::IDLE + std::time::Duration::from_secs(1)).await;
                stream::close_idle();
            });
            match blocking(move || stream::piece(&file, rate as u32, from, frames).map(|p| p.to_bytes())).await {
                Ok(bytes) => respond(200, "application/octet-stream", bytes),
                // engine.js then has the webview decode the file from `/file`, which also has the reasons in words.
                Err(stream::Refused::Unsuitable(why)) => {
                    log::info!("{why}: left to the webview to decode");
                    respond(415, "text/plain", why.into_bytes())
                }
                Err(stream::Refused::Failed(why)) => respond(500, "text/plain", why.into_bytes()),
            }
        }
        _ => respond(404, "text/plain", b"not found".to_vec()),
    }
}

const MAX_PIECE_SECONDS: u64 = 60;

/// Decoding is work, which the async threads are not for.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(f).await.expect("decoding panicked")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(path: &std::path::Path) -> (u16, String) {
        let uri = format!("tq://localhost/file?path={}", urlencoding::encode(path.to_str().unwrap()));
        let r = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(handle_protocol(&uri));
        (r.status().as_u16(), String::from_utf8_lossy(r.body()).into_owned())
    }

    #[test]
    fn a_web_page_named_like_a_song_is_refused_with_a_reason() {
        let dir = std::env::temp_dir().join(format!("tanqi-protocol-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (page, song, gone) = (dir.join("page.flac"), dir.join("song.flac"), dir.join("gone.flac"));
        std::fs::write(&page, "<!DOCTYPE html><title>Sign in</title>").unwrap();
        std::fs::write(&song, "fLaC and the rest").unwrap();
        let got = (get(&page), get(&song), get(&gone));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(got.0, (502, app_lib::audio::WEB_PAGE_MESSAGE.to_string()));
        assert_eq!(got.1, (200, "fLaC and the rest".to_string()));
        assert_eq!(got.2 .0, 404);
        assert!(got.2 .1.contains("isn't there"), "{}", got.2 .1);
    }
}
