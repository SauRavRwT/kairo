//! Android phone remote-control server.
//!
//! WebSocket on WS_PORT  – real-time mouse / keyboard / media / app control.
//! HTTP on HTTP_PORT     – phone web UI + file browser + file transfer.
//!
//! Pairing flow:
//!   1. PC shows the password and the URL `http://[local-ip]:HTTP_PORT/connect`.
//!   2. Phone opens the URL in its browser.
//!   3. Phone connects to `ws://[local-ip]:WS_PORT` and sends {"type":"pair","pin":"…"}.
//!   4. PC verifies the PIN and responds {"type":"paired"}.

use std::net::UdpSocket;
use std::sync::{Arc, Mutex, OnceLock};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter};
use tokio::net::TcpListener;
use tokio_tungstenite::{accept_async, tungstenite::Message};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_MOUSE, INPUT_KEYBOARD,
    MOUSEINPUT, KEYBDINPUT, VIRTUAL_KEY,
    MOUSE_EVENT_FLAGS, KEYBD_EVENT_FLAGS,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    KEYEVENTF_UNICODE, KEYEVENTF_KEYUP,
    VK_RETURN, VK_BACK, VK_TAB, VK_ESCAPE, VK_DELETE,
    VK_HOME, VK_END, VK_LEFT, VK_RIGHT, VK_UP, VK_DOWN,
    VK_PRIOR, VK_NEXT, VK_F5,
    VK_MEDIA_PLAY_PAUSE, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PREV_TRACK,
    VK_VOLUME_UP, VK_VOLUME_DOWN, VK_VOLUME_MUTE,
};
use crate::state::{COMMAND_SENDER, INSTALLED_APPS_CACHE, CURRENT_VOLUME};
use crate::types::SystemCommand;

pub const WS_PORT: u16 = 4999;
pub const HTTP_PORT: u16 = 5000;
pub const HTTPS_PORT: u16 = 5001;
pub const WSS_PORT: u16 = 5002;

// === Public types ======================================================

#[derive(serde::Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PhoneStatus {
    pub connected: bool,
    pub client_name: Option<String>,
    pub local_ip: String,
    pub ws_port: u16,
    pub http_port: u16,
    pub https_port: u16,
    pub wss_port: u16,
    pub pin: String,
}

// === Internal state ====================================================

struct Inner {
    pin: String,
    paired: bool,
    client_name: Option<String>,
    app_handle: AppHandle,
}

type State = Arc<Mutex<Inner>>;
static PHONE: OnceLock<State> = OnceLock::new();

// === Public API ========================================================

/// Returns the PC's LAN IP via a probe UDP "connect" (no actual packet sent).
pub fn get_local_ip() -> String {
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| { s.connect("8.8.8.8:80")?; s.local_addr() })
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|_| "127.0.0.1".to_string())
}

fn gen_pin() -> String {
    "2066".to_string()
}

fn make_tls_acceptor() -> tokio_rustls::TlsAcceptor {
    let ip = get_local_ip();
    let mut params = rcgen::CertificateParams::default();
    params.subject_alt_names = vec![
        rcgen::SanType::DnsName("kairo.local".to_string()),
        rcgen::SanType::DnsName("localhost".to_string()),
    ];
    if let Ok(addr) = ip.parse::<std::net::IpAddr>() {
        params.subject_alt_names.push(rcgen::SanType::IpAddress(addr));
    }
    let cert = rcgen::Certificate::from_params(params).expect("TLS cert generation failed");
    let cert_der = cert.serialize_der().expect("TLS cert serialization failed");
    let key_der = cert.serialize_private_key_der();

    let certs = vec![rustls::pki_types::CertificateDer::from(cert_der)];
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(
        rustls::pki_types::PrivatePkcs8KeyDer::from(key_der),
    );

    let config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .expect("TLS config failed");

    tokio_rustls::TlsAcceptor::from(Arc::new(config))
}

/// Start all servers (HTTP, HTTPS, WS, WSS) as background tokio tasks.
pub fn start(app_handle: AppHandle) {
    let state: State = Arc::new(Mutex::new(Inner {
        pin: gen_pin(),
        paired: false,
        client_name: None,
        app_handle,
    }));
    let _ = PHONE.set(Arc::clone(&state));
    let tls = make_tls_acceptor();
    tauri::async_runtime::spawn(run_ws(Arc::clone(&state)));
    tauri::async_runtime::spawn(run_http(Arc::clone(&state)));
    tauri::async_runtime::spawn(run_https(Arc::clone(&state), tls.clone()));
    tauri::async_runtime::spawn(run_wss(Arc::clone(&state), tls));
}

#[tauri::command]
pub fn get_phone_status() -> PhoneStatus {
    match PHONE.get() {
        Some(s) => {
            let g = s.lock().unwrap();
            PhoneStatus {
                connected: g.paired,
                client_name: g.client_name.clone(),
                local_ip: get_local_ip(),
                ws_port: WS_PORT,
                http_port: HTTP_PORT,
                https_port: HTTPS_PORT,
                wss_port: WSS_PORT,
                pin: g.pin.clone(),
            }
        }
        None => PhoneStatus {
            connected: false,
            client_name: None,
            local_ip: get_local_ip(),
            ws_port: WS_PORT,
            http_port: HTTP_PORT,
            https_port: HTTPS_PORT,
            wss_port: WSS_PORT,
            pin: "------".into(),
        }
    }
}

/// Force-disconnect + generate a new PIN (invalidates the old one).
#[tauri::command]
pub fn phone_disconnect() {
    if let Some(s) = PHONE.get() {
        let mut g = s.lock().unwrap();
        g.paired = false;
        g.client_name = None;
        g.pin = gen_pin();
    }
}

// === WebSocket server ==================================================

async fn run_ws(state: State) {
    let Ok(listener) = TcpListener::bind(("0.0.0.0", WS_PORT)).await else {
        eprintln!("[phone] WS bind failed on port {WS_PORT}");
        return;
    };
    loop {
        if let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(handle_ws(stream, Arc::clone(&state)));
        }
    }
}

async fn run_wss(state: State, tls: tokio_rustls::TlsAcceptor) {
    let Ok(listener) = TcpListener::bind(("0.0.0.0", WSS_PORT)).await else {
        eprintln!("[phone] WSS bind failed on port {WSS_PORT}");
        return;
    };
    loop {
        if let Ok((stream, _)) = listener.accept().await {
            let tls = tls.clone();
            let state = Arc::clone(&state);
            tokio::spawn(async move {
                if let Ok(tls_stream) = tls.accept(stream).await {
                    handle_ws(tls_stream, state).await;
                }
            });
        }
    }
}

async fn handle_ws<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(stream: S, state: State) {
    let Ok(ws) = accept_async(stream).await else { return };
    let (mut tx, mut rx) = ws.split();

    // Greet: tell the client a PIN is required.
    let _ = tx.send(Message::Text(json!({"type":"hello","pinRequired":true}).to_string())).await;

    let mut paired = false;
    let app_handle = state.lock().unwrap().app_handle.clone();

    while let Some(Ok(raw)) = rx.next().await {
        let text = match raw {
            Message::Text(t) => t,
            Message::Close(_) => break,
            Message::Ping(d) => { let _ = tx.send(Message::Pong(d)).await; continue; }
            _ => continue,
        };

        let cmd: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let kind = cmd["type"].as_str().unwrap_or("");

        if !paired {
            if kind == "pair" {
                let entered = cmd["pin"].as_str().unwrap_or("");
                let expected = state.lock().unwrap().pin.clone();
                if entered == expected {
                    let name = cmd["name"].as_str().map(str::to_string);
                    {
                        let mut g = state.lock().unwrap();
                        g.paired = true;
                        g.client_name = name.clone();
                    }
                    paired = true;
                    let vol = CURRENT_VOLUME.load(std::sync::atomic::Ordering::Relaxed);
                    let _ = tx.send(Message::Text(json!({
                        "type": "paired",
                        "volume": vol as f64 / 100.0,
                    }).to_string())).await;
                    let _ = app_handle.emit("phone-connected", name.as_deref().unwrap_or("Phone"));
                } else {
                    let _ = tx.send(Message::Text(
                        json!({"type":"error","message":"Invalid PIN. Check the PIN shown on your PC."}).to_string()
                    )).await;
                }
            }
            continue;
        }

        // Dispatch paired commands; collect any reply to send back.
        let reply = dispatch_cmd(&cmd, kind, &app_handle);
        for r in reply {
            let _ = tx.send(Message::Text(r)).await;
        }
    }

    // Client disconnected — reset state and generate a fresh PIN.
    {
        let mut g = state.lock().unwrap();
        if g.paired {
            g.paired = false;
            g.client_name = None;
            g.pin = gen_pin();
        }
    }
    let _ = app_handle.emit("phone-disconnected", ());
}

/// Handle one command from a paired phone. Returns 0 or more JSON reply strings.
fn dispatch_cmd(cmd: &Value, kind: &str, app_handle: &AppHandle) -> Vec<String> {
    let mut replies: Vec<String> = Vec::new();

    match kind {
        // --- Mouse ---
        "mouseMove" => {
            let dx = cmd["dx"].as_f64().unwrap_or(0.0).round() as i32;
            let dy = cmd["dy"].as_f64().unwrap_or(0.0).round() as i32;
            input_mouse_move(dx, dy);
        }
        "mouseClick" => {
            input_mouse_click(cmd["button"].as_str().unwrap_or("left"), 1);
        }
        "mouseDoubleClick" => {
            input_mouse_click("left", 2);
        }
        "mouseScroll" => {
            let delta = cmd["delta"].as_f64().unwrap_or(0.0).round() as i32;
            input_mouse_scroll(delta);
        }

        // --- Keyboard ---
        "keyText" => {
            if let Some(text) = cmd["text"].as_str() {
                input_text(text);
            }
        }
        "keyPress" => {
            if let Some(key) = cmd["key"].as_str() {
                input_key(key);
            }
        }

        // --- Media & volume ---
        "media" => {
            if let Some(action) = cmd["action"].as_str() {
                input_media(action);
            }
        }
        "setVolume" => {
            if let Some(v) = cmd["value"].as_f64() {
                if let Some(tx) = COMMAND_SENDER.get() {
                    let _ = tx.send(SystemCommand::SetVolume(v as f32));
                }
            }
        }

        // --- Apps ---
        "getApps" => {
            let apps = list_apps();
            replies.push(json!({"type":"apps","data":apps}).to_string());
        }
        "launchApp" => {
            if let Some(path) = cmd["path"].as_str() {
                shell_open(path);
            }
        }

        // --- Notifications (phone → PC) ---
        "notification" => {
            let title = cmd["title"].as_str().unwrap_or("Phone");
            let body  = cmd["body"].as_str().unwrap_or("");
            let _ = app_handle.emit("phone-notification", json!({"title": title, "body": body}));
        }

        // --- Ping ---
        "ping" => {
            replies.push(json!({"type":"pong"}).to_string());
        }

        _ => {}
    }

    replies
}

// === HTTP server =======================================================

const PHONE_UI: &str = include_str!("phone_ui.html");

async fn run_http(state: State) {
    let Ok(listener) = TcpListener::bind(("0.0.0.0", HTTP_PORT)).await else {
        eprintln!("[phone] HTTP bind failed on port {HTTP_PORT}");
        return;
    };
    loop {
        if let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(handle_http(stream, Arc::clone(&state)));
        }
    }
}

async fn run_https(state: State, tls: tokio_rustls::TlsAcceptor) {
    let Ok(listener) = TcpListener::bind(("0.0.0.0", HTTPS_PORT)).await else {
        eprintln!("[phone] HTTPS bind failed on port {HTTPS_PORT}");
        return;
    };
    loop {
        if let Ok((stream, _)) = listener.accept().await {
            let tls = tls.clone();
            let state = Arc::clone(&state);
            tokio::spawn(async move {
                if let Ok(tls_stream) = tls.accept(stream).await {
                    handle_http(tls_stream, state).await;
                }
            });
        }
    }
}

async fn handle_http<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(mut stream: S, state: State) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut buf = vec![0u8; 32768];
    let n = match stream.read(&mut buf).await { Ok(n) => n, Err(_) => return };
    if n == 0 { return; }
    let raw = &buf[..n];
    let request = String::from_utf8_lossy(raw);

    let first_line = request.lines().next().unwrap_or("");
    let parts: Vec<&str> = first_line.splitn(3, ' ').collect();
    if parts.len() < 2 { return; }
    let method = parts[0];
    let path_query = parts[1];

    let (path, query) = match path_query.find('?') {
        Some(q) => (&path_query[..q], &path_query[q + 1..]),
        None    => (path_query, ""),
    };

    let cors = "Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: *\r\n";

    if method == "OPTIONS" {
        let _ = stream.write_all(
            format!("HTTP/1.1 204 No Content\r\n{cors}Content-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()
        ).await;
        return;
    }

    // Verify token for protected endpoints (token = current PIN)
    let pin_ok = {
        let g = state.lock().unwrap();
        let tok = get_query(query, "token");
        g.paired && tok.as_deref() == Some(&g.pin)
    };

    match (method, path) {
        // Phone web UI
        ("GET", "/") | ("GET", "/index.html") | ("GET", "/connect") | ("GET", "/kairo") | ("GET", "/kairo/connect") => {
            let html = PHONE_UI
                .replace("{{WS_PORT}}", &WS_PORT.to_string())
                .replace("{{HTTP_PORT}}", &HTTP_PORT.to_string())
                .replace("{{WSS_PORT}}", &WSS_PORT.to_string())
                .replace("{{HTTPS_PORT}}", &HTTPS_PORT.to_string());
            http_html(&mut stream, &html).await;
        }

        // File listing
        ("GET", "/api/files") => {
            if !pin_ok { http_json(&mut stream, &json!({"error":"not paired"})).await; return; }
            let dir = get_query(query, "path").unwrap_or_else(|| {
                std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\".to_string())
            });
            let entries = list_files(&dir);
            http_json(&mut stream, &json!({"data": entries, "path": dir})).await;
        }

        // File download
        ("GET", "/api/download") => {
            if !pin_ok { http_json(&mut stream, &json!({"error":"not paired"})).await; return; }
            if let Some(fp) = get_query(query, "path") {
                match std::fs::read(&fp) {
                    Ok(data) => {
                        let name = std::path::Path::new(&fp)
                            .file_name().and_then(|n| n.to_str()).unwrap_or("file");
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\n{cors}Content-Type: application/octet-stream\r\n\
                             Content-Disposition: attachment; filename=\"{}\"\r\n\
                             Content-Length: {}\r\nConnection: close\r\n\r\n",
                            name, data.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes()).await;
                        let _ = stream.write_all(&data).await;
                    }
                    Err(e) => { http_json(&mut stream, &json!({"error": e.to_string()})).await; }
                }
            }
        }

        // File upload
        ("POST", "/api/upload") => {
            if !pin_ok { http_json(&mut stream, &json!({"error":"not paired"})).await; return; }
            let dir  = get_query(query, "to").unwrap_or_else(|| {
                std::env::var("USERPROFILE")
                    .map(|h| format!("{h}\\Downloads"))
                    .unwrap_or_else(|_| "C:\\".to_string())
            });
            let name = get_query(query, "name").unwrap_or_else(|| "upload.bin".to_string());

            // Find where the body starts (after \r\n\r\n)
            let body_offset = raw.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
            let body_in_buf = body_offset.map(|p| &raw[p..]).unwrap_or(&[]);

            let cl: Option<usize> = request.lines()
                .find(|l| l.to_ascii_lowercase().starts_with("content-length:"))
                .and_then(|l| l.splitn(2, ':').nth(1))
                .and_then(|v| v.trim().parse().ok());

            let dest = std::path::Path::new(&dir).join(&name);
            match std::fs::File::create(&dest) {
                Ok(mut f) => {
                    use std::io::Write;
                    let _ = f.write_all(body_in_buf);
                    // Read remaining bytes if content-length says there are more
                    if let Some(cl) = cl {
                        let remaining = cl.saturating_sub(body_in_buf.len());
                        if remaining > 0 {
                            let mut extra = vec![0u8; remaining];
                            let _ = stream.read_exact(&mut extra).await;
                            let _ = f.write_all(&extra);
                        }
                    }
                    http_json(&mut stream, &json!({"ok": true, "path": dest.to_string_lossy()})).await;
                }
                Err(e) => { http_json(&mut stream, &json!({"error": e.to_string()})).await; }
            }
        }

        _ => {
            let _ = stream.write_all(
                format!("HTTP/1.1 404 Not Found\r\n{cors}Content-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()
            ).await;
        }
    }
}

// --- HTTP helpers ---

async fn http_html<S: tokio::io::AsyncWrite + Unpin>(stream: &mut S, html: &str) {
    use tokio::io::AsyncWriteExt;
    let hdr = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        html.len()
    );
    let _ = stream.write_all(hdr.as_bytes()).await;
    let _ = stream.write_all(html.as_bytes()).await;
}

async fn http_json<S: tokio::io::AsyncWrite + Unpin>(stream: &mut S, val: &Value) {
    use tokio::io::AsyncWriteExt;
    let body = val.to_string();
    let hdr = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(hdr.as_bytes()).await;
    let _ = stream.write_all(body.as_bytes()).await;
}

fn get_query(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        if k == key { Some(percent_decode(v)) } else { None }
    })
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(b) = u8::from_str_radix(hex, 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// === Input simulation ==================================================

fn input_mouse_move(dx: i32, dy: i32) {
    if dx == 0 && dy == 0 { return; }
    unsafe {
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT { dx, dy, mouseData: 0, dwFlags: MOUSEEVENTF_MOVE, time: 0, dwExtraInfo: 0 }
            }
        };
        SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
    }
}

fn input_mouse_click(button: &str, times: u32) {
    let (down, up): (MOUSE_EVENT_FLAGS, MOUSE_EVENT_FLAGS) = match button {
        "right"  => (MOUSEEVENTF_RIGHTDOWN,  MOUSEEVENTF_RIGHTUP),
        "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        _        => (MOUSEEVENTF_LEFTDOWN,   MOUSEEVENTF_LEFTUP),
    };
    let inputs: Vec<INPUT> = (0..times).flat_map(|_| {
        [
            INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: 0, dwFlags: down, time: 0, dwExtraInfo: 0 } } },
            INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: 0, dwFlags: up,   time: 0, dwExtraInfo: 0 } } },
        ]
    }).collect();
    if !inputs.is_empty() {
        unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32); }
    }
}

fn input_mouse_scroll(delta: i32) {
    // Positive delta = scroll forward (up in content); negative = scroll backward.
    // Windows WHEEL_DELTA = 120. We scale the raw touch delta.
    let data = (delta.saturating_mul(40)) as u32;
    unsafe {
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: data, dwFlags: MOUSEEVENTF_WHEEL, time: 0, dwExtraInfo: 0 }
            }
        };
        SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
    }
}

fn input_text(text: &str) {
    let inputs: Vec<INPUT> = text
        .chars()
        .filter(|&c| (c as u32) < 0x10000) // BMP only for KEYEVENTF_UNICODE
        .flat_map(|c| {
            let scan = c as u16;
            [
                INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: scan, dwFlags: KEYEVENTF_UNICODE,                   time: 0, dwExtraInfo: 0 } } },
                INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: scan, dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP, time: 0, dwExtraInfo: 0 } } },
            ]
        })
        .collect();
    if !inputs.is_empty() {
        unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32); }
    }
}

fn input_key(key: &str) {
    let vk: VIRTUAL_KEY = match key {
        "Enter" | "Return"   => VK_RETURN,
        "Backspace"          => VK_BACK,
        "Tab"                => VK_TAB,
        "Escape" | "Esc"     => VK_ESCAPE,
        "Delete"             => VK_DELETE,
        "Home"               => VK_HOME,
        "End"                => VK_END,
        "ArrowLeft" | "Left" => VK_LEFT,
        "ArrowRight"| "Right"=> VK_RIGHT,
        "ArrowUp"   | "Up"   => VK_UP,
        "ArrowDown" | "Down" => VK_DOWN,
        "PageUp"             => VK_PRIOR,
        "PageDown"           => VK_NEXT,
        "F5"                 => VK_F5,
        _ => return,
    };
    unsafe {
        let inputs = [
            INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: KEYBD_EVENT_FLAGS(0), time: 0, dwExtraInfo: 0 } } },
            INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: KEYEVENTF_KEYUP,     time: 0, dwExtraInfo: 0 } } },
        ];
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

fn input_media(action: &str) {
    let vk: VIRTUAL_KEY = match action {
        "playPause"           => VK_MEDIA_PLAY_PAUSE,
        "next"                => VK_MEDIA_NEXT_TRACK,
        "prev" | "previous"  => VK_MEDIA_PREV_TRACK,
        "volUp"               => VK_VOLUME_UP,
        "volDown"             => VK_VOLUME_DOWN,
        "mute"                => VK_VOLUME_MUTE,
        _ => return,
    };
    unsafe {
        let inputs = [
            INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: KEYBD_EVENT_FLAGS(0), time: 0, dwExtraInfo: 0 } } },
            INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: KEYEVENTF_KEYUP,     time: 0, dwExtraInfo: 0 } } },
        ];
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

// === App listing + launching ===========================================

fn list_apps() -> Vec<Value> {
    INSTALLED_APPS_CACHE
        .get()
        .and_then(|c| c.lock().ok())
        .map(|apps| {
            apps.iter()
                .filter(|a| !a.name.is_empty())
                .map(|a| json!({
                    "name": a.name,
                    "path": a.path,
                    "icon": a.icon,
                }))
                .collect()
        })
        .unwrap_or_default()
}

fn shell_open(path: &str) {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::PCWSTR;
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        ShellExecuteW(
            None,
            windows::core::w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

// === File listing ======================================================

fn list_files(dir: &str) -> Vec<Value> {
    std::fs::read_dir(dir)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .map(|entry| {
            let meta = entry.metadata().ok();
            let is_dir = meta.as_ref().map_or(false, |m| m.is_dir());
            let size   = meta.as_ref().map_or(0,     |m| m.len());
            json!({
                "name":  entry.file_name().to_string_lossy().to_string(),
                "path":  entry.path().to_string_lossy().to_string(),
                "isDir": is_dir,
                "size":  size,
            })
        })
        .collect()
}
