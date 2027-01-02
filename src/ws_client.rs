//! WebSocket client cho real-time status update từ backend.
//! Subscribe vào ws://host/api/ecus/ws → nhận event khi AI xong
//! → push vào channel để worker/UI update ngay.

use crossbeam_channel::Sender;
use serde::Deserialize;
use std::thread;
use std::time::Duration;

/// Event backend push qua WS.
///
/// Types:
///   - "status_changed" (per-invoice, legacy): invoice_no + status + optional data
///   - "job_progress" (per-batch): batch_id + stage + succeeded/errored/total
///   - "job_done" (per-batch): batch_id + invoices[] với full data cho từng invoice
#[derive(Debug, Clone, Deserialize)]
pub struct WsEvent {
    pub event: String,
    // Per-invoice fields
    #[serde(default)]
    pub invoice_no: Option<String>,
    pub status: Option<String>,
    pub message: Option<String>,
    #[serde(default)]
    pub data: Option<serde_json::Value>,
    // Per-batch (job) fields
    #[serde(default)]
    pub batch_id: Option<i64>,
    #[serde(default)]
    pub stage: Option<String>,
    #[serde(default)]
    pub total: Option<i32>,
    #[serde(default)]
    pub succeeded: Option<i32>,
    #[serde(default)]
    pub errored: Option<i32>,
    #[serde(default)]
    pub invoices: Option<Vec<WsInvoiceResult>>,
    /// Patch 37.63: owner_id của batch (nếu backend gắn). USER tool filter local.
    #[serde(default)]
    pub owner_id: Option<i64>,
    /// Patch 37.63.3: flow khi event = "new_upload"
    #[serde(default)]
    pub flow: Option<String>,
    /// Phase #14: tên file tờ khai khi event = "tokhai_ready"
    #[serde(default)]
    pub file_name: Option<String>,
    /// Patch 37.63.3: folder_name khi event = "new_upload"
    #[serde(default)]
    pub folder_name: Option<String>,
    /// Patch 37.63.3: invoice_ids khi event = "new_upload" hoặc "invoice_deleted"
    #[serde(default)]
    pub invoice_ids: Option<Vec<i64>>,
    /// Patch 37.63.17: invoice_nos khi event = "invoice_deleted" — WORKER dùng để
    /// match local SQLite (local ID ≠ backend ID sau upsert_from_backend).
    #[serde(default)]
    pub invoice_nos: Option<Vec<String>>,
    /// HANDOFF v6 (Phase #3): xml_files khi event = "invoice_deleted" — USER dùng để
    /// xóa file .xml ở Desktop/<NHAP|XUAT>/ (sibling với folder invoice).
    #[serde(default)]
    pub xml_files: Option<Vec<WsXmlFileInfo>>,
    /// HANDOFF v6 (Phase #4): deleted_xml_files khi event = "invoice_imported" hoặc
    /// "invoice_reset" — USER xóa file .xml tương ứng ở Desktop/<NHAP|XUAT>/.
    #[serde(default)]
    pub deleted_xml_files: Option<Vec<WsXmlFileInfo>>,
    /// Patch 37.63.7: fields cho event = "ecus_progress"
    #[serde(default)]
    pub invoice_id: Option<i64>,
    #[serde(default)]
    pub step: Option<String>,
    #[serde(default)]
    pub pct: Option<f32>,
    /// Patch 37.63.42: fields cho event = "ecus_batch_done"
    #[serde(default)]
    pub success_count: Option<i32>,
    #[serde(default)]
    pub failed_count: Option<i32>,
    #[serde(default)]
    pub first_error_invoice_no: Option<String>,
    #[serde(default)]
    pub first_error_message: Option<String>,
    #[serde(default)]
    pub total_ms: Option<i64>,
}

/// HANDOFF v6 (Phase #3): 1 file .xml trong event invoice_deleted.
#[derive(Debug, Clone, Deserialize)]
pub struct WsXmlFileInfo {
    pub invoice_no: String,
    pub flow: String,      // "EXPORT" | "IMPORT"
    pub file_name: String, // vd "ECUS5VNACCS2018_ToKhai__STT1034.xml"
}

/// 1 invoice trong event job_done
#[derive(Debug, Clone, Deserialize)]
pub struct WsInvoiceResult {
    pub invoice_no: String,
    pub status: String,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub data: Option<serde_json::Value>,
    /// Patch 37.63: owner_id per-item (backend gắn nếu batch có nhiều user mix)
    #[serde(default)]
    pub owner_id: Option<i64>,
}

pub fn spawn_ws_listener(base_url: String, tx: Sender<WsEvent>) {
    thread::Builder::new()
        .name("ws-listener".into())
        .spawn(move || {
            let ws_url = base_url
                .replace("http://", "ws://")
                .replace("https://", "wss://")
                + "/api/ecus/ws";

            loop {
                match connect_and_listen(&ws_url, &tx) {
                    Ok(_) => {
                        tracing::info!("WS closed normally, reconnecting in 5s");
                    }
                    Err(e) => {
                        tracing::warn!("WS error: {} — reconnect in 5s", e);
                    }
                }
                thread::sleep(Duration::from_secs(5));
            }
        })
        .ok();
}

/// Chu kỳ heartbeat: cứ HEARTBEAT_SECS không có traffic thì tự gửi 1 Ping để GIỮ KẾT NỐI.
/// Backend (Spring/Tomcat) đóng session idle (CloseStatus 1006) khi không có frame nào →
/// trước đây tool reconnect liên tục lúc UI để idle. Client tự ping (frame từ client) reset
/// idle-timer phía server → kết nối sống, không còn connect/disconnect lặp.
const HEARTBEAT_SECS: u64 = 10;

fn connect_and_listen(ws_url: &str, tx: &Sender<WsEvent>) -> Result<(), tungstenite::Error> {
    let (mut socket, _resp) = tungstenite::connect(ws_url)?;
    tracing::info!("WS connected: {}", ws_url);

    // Đặt read-timeout lên TCP stream bên dưới → socket.read() tự "thức dậy" mỗi
    // HEARTBEAT_SECS (trả Io WouldBlock/TimedOut) để vòng lặp gửi Ping, thay vì block vô hạn.
    let to = Duration::from_secs(HEARTBEAT_SECS);
    match socket.get_ref() {
        tungstenite::stream::MaybeTlsStream::Plain(s) => { let _ = s.set_read_timeout(Some(to)); }
        tungstenite::stream::MaybeTlsStream::Rustls(s) => { let _ = s.sock.set_read_timeout(Some(to)); }
        _ => {}
    }

    let mut last_ping = std::time::Instant::now();
    loop {
        match socket.read() {
            Ok(tungstenite::Message::Text(txt)) => {
                if let Ok(ev) = serde_json::from_str::<WsEvent>(&txt) {
                    if tx.send(ev).is_err() {
                        return Ok(()); // receiver dropped → exit
                    }
                }
            }
            Ok(tungstenite::Message::Close(_)) => {
                return Ok(());
            }
            Ok(tungstenite::Message::Ping(data)) => {
                let _ = socket.send(tungstenite::Message::Pong(data));
            }
            Ok(_) => {}
            // read-timeout (idle) → không phải lỗi: gửi heartbeat Ping rồi tiếp tục.
            Err(tungstenite::Error::Io(e))
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                if last_ping.elapsed() >= to {
                    socket.send(tungstenite::Message::Ping(Vec::new()))?; // fail → reconnect
                    last_ping = std::time::Instant::now();
                }
            }
            Err(e) => return Err(e),
        }
    }
}
