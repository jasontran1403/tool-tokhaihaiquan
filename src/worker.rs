//! Worker thread xử lý pipeline Invoice.
//!
//! Patch 37.32:
//!  - batch_upload_phase() giờ GROUP invoices theo flow (EXPORT, IMPORT) và
//!    gửi 2 batch riêng biệt (vì backend dùng prompt khác nhau cho mỗi flow).
//!    Trước đây code chỉ gửi 1 flow, flow còn lại bị silent-skip → bug.
//!  - Mỗi item giờ có nhiều file (SCI + AWB + NOTICE với IMPORT; 1 merged với EXPORT).

use crate::api_client::{ApiClient, BatchFile, BatchItemMeta, build_import_files};
use crate::db::Db;
use crate::models::*;
use crate::ws_client::{self, WsEvent};
use anyhow::Result;
use crossbeam_channel::{Receiver, Sender};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
pub struct WsHub {
    pending: Arc<Mutex<HashMap<i64, Sender<WsEvent>>>>,
    buffered: Arc<Mutex<HashMap<i64, Vec<WsEvent>>>>,
}

impl WsHub {
    pub fn subscribe_batch(&self, batch_id: i64) -> Receiver<WsEvent> {
        let (tx, rx) = crossbeam_channel::unbounded();
        let buffered = self.buffered.lock().remove(&batch_id).unwrap_or_default();
        for ev in buffered { let _ = tx.send(ev); }
        self.pending.lock().insert(batch_id, tx);
        rx
    }
    pub fn unsubscribe_batch(&self, batch_id: i64) { self.pending.lock().remove(&batch_id); }
    pub fn deliver(&self, event: WsEvent) {
        let Some(batch_id) = event.batch_id else {
            tracing::debug!("WS event bỏ qua (không có batch_id): {}", event.event);
            return;
        };
        let guard = self.pending.lock();
        if let Some(tx) = guard.get(&batch_id) {
            let _ = tx.send(event);
        } else {
            drop(guard);
            let mut buf = self.buffered.lock();
            let entry = buf.entry(batch_id).or_default();
            if entry.len() < 50 { entry.push(event); }
        }
    }
}

pub struct Worker {
    pub cmd_tx: Sender<WorkerCmd>,
    pub msg_rx: Receiver<WorkerMsg>,
    pub overlay: Arc<Mutex<OverlaySnapshot>>,
    pub token_handle: std::sync::Arc<std::sync::RwLock<Option<String>>>,
    pub stopped: Arc<AtomicBool>,
    /// Patch 37.37: Batch_id của các JOB đang chạy trên Anthropic Batches API.
    /// Insert khi upload_batch thành công, remove khi job_done hoặc timeout.
    /// UI dùng để gửi cancel khi user bấm Ngưng.
    pub active_batch_ids: Arc<Mutex<HashSet<i64>>>,
    /// Patch 37.63 Phase B: user_id của user đang login (để WS handler filter event).
    /// Set khi login xong, None khi logout. Nếu None → WS handler broadcast cho mọi event.
    pub user_id_handle: std::sync::Arc<std::sync::RwLock<Option<i64>>>,
    /// HANDOFF v5 (M4): tool hiện đang ở role WORKER (hoặc ADMIN) — mới tự chạy ECUS khi
    /// nhận WS create_tokhai_request. app.rs set theo role lúc login. Mặc định false (USER).
    pub is_worker: Arc<AtomicBool>,
}

/// Patch 37.38: Kết quả của cancel action — UI dùng để log chính xác và refresh.
pub struct CancelResult {
    /// Số batch đã gửi lệnh cancel tới backend/Anthropic.
    pub n_batches: usize,
    /// Số invoice reset về "Chờ tạo tờ khai" (đã có ai_data_json).
    pub n_reset_ready: usize,
    /// Số invoice reset về "Chờ xử lý" (chưa có ai_data_json).
    pub n_reset_uploaded: usize,
}

impl Worker {
    /// Patch 37.38: Hủy tất cả batch Anthropic còn đang chạy + **reset local DB**.
    ///
    /// Vì khi user bấm Ngưng:
    ///   - `stopped=true` → `wait_job_done_and_save` exit ngay, không đợi job_done
    ///   - Backend sau đó broadcast job_done nhưng Rust đã unsubscribe → bị drop
    ///   - Local DB vẫn giữ invoice ở status `ai_processing` → UI hiển thị "Đang xử lý data" vĩnh viễn
    ///   → user phải bấm "Reset kẹt" bằng tay.
    ///
    /// Fix: Reset invoice LOCALLY dựa trên state của chính nó:
    ///   - Có `ai_data_json`  → status=ready  ("Chờ tạo tờ khai")
    ///   - Không có           → status=uploaded ("Chờ xử lý")
    ///
    /// Sau đó fire-and-forget POST cancel tới backend (để Anthropic ngừng charge).
    pub fn cancel_active_batches(&self) -> CancelResult {
        // Snapshot + clear active set (tránh race với worker thread)
        let ids: Vec<i64> = {
            let mut set = self.active_batch_ids.lock();
            let v: Vec<i64> = set.iter().copied().collect();
            set.clear();
            v
        };

        // 1) Reset local DB NGAY (mở connection mới — WAL cho phép concurrent).
        // Patch 37.39: LUÔN reset invoice ở queued/ai_processing, kể cả khi
        // active_batch_ids rỗng (user bấm cancel trước khi batch đầu tiên submit,
        // nhưng tool đã pre-queued invoices).
        let (mut n_ready, mut n_uploaded) = (0usize, 0usize);
        match Db::open() {
            Ok(db) => {
                match db.reset_in_progress_invoices() {
                    Ok((r, u)) => { n_ready = r; n_uploaded = u; }
                    Err(e) => tracing::warn!("Reset in-progress fail: {}", e),
                }
            }
            Err(e) => tracing::warn!("Cancel: open DB fail: {}", e),
        }

        // Nếu không có batch nào live và cũng không reset gì → bỏ qua cancel HTTP
        if ids.is_empty() && n_ready == 0 && n_uploaded == 0 {
            return CancelResult { n_batches: 0, n_reset_ready: 0, n_reset_uploaded: 0 };
        }
        if ids.is_empty() {
            // Có reset nhưng không có batch live → chỉ cần báo UI, không cần HTTP cancel
            return CancelResult { n_batches: 0, n_reset_ready: n_ready, n_reset_uploaded: n_uploaded };
        }

        // 2) Fire-and-forget POST cancel tới backend (stop Anthropic billing).
        // Log kết quả qua ui_log để user thấy trong UI log panel (không chỉ tracing stdout).
        let token = self.token_handle.read().unwrap().clone();
        let ids_for_http = ids.clone();
        thread::Builder::new().name("cancel-batches".into()).spawn(move || {
            let client = match ApiClient::new() {
                Ok(c) => c,
                Err(e) => {
                    ui_log(LogLevel::Error, format!("Cancel HTTP init fail: {}", e));
                    return;
                }
            };
            client.set_token(token);
            for id in ids_for_http {
                match client.cancel_batch(id) {
                    Ok(_) => ui_log(LogLevel::Success,
                        format!("🛑 Backend đã nhận lệnh cancel JOB #{} (forward tới Anthropic)", id)),
                    Err(e) => ui_log(LogLevel::Error,
                        format!("❌ Cancel JOB #{} fail: {} — kiểm tra backend endpoint /api/ecus/batch/{{id}}/cancel có tồn tại không", id, e)),
                }
            }
        }).ok();

        CancelResult { n_batches: ids.len(), n_reset_ready: n_ready, n_reset_uploaded: n_uploaded }
    }
}

pub fn spawn() -> Worker {
    let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<WorkerCmd>();
    let (msg_tx, msg_rx) = crossbeam_channel::unbounded::<WorkerMsg>();
    let _ = crate::models::UI_LOG_TX.set(msg_tx.clone());
    let overlay: Arc<Mutex<OverlaySnapshot>> = Arc::new(Mutex::new(OverlaySnapshot::default()));
    let token_handle: std::sync::Arc<std::sync::RwLock<Option<String>>> =
        std::sync::Arc::new(std::sync::RwLock::new(None));
    let stopped = Arc::new(AtomicBool::new(false));
    // Patch 37.37: Shared set of active Anthropic batch_ids (cho cancel feature)
    let active_batch_ids: Arc<Mutex<HashSet<i64>>> = Arc::new(Mutex::new(HashSet::new()));
    // Patch 37.63 Phase B: user_id handle (set khi login)
    let user_id_handle: std::sync::Arc<std::sync::RwLock<Option<i64>>> =
        std::sync::Arc::new(std::sync::RwLock::new(None));
    // HANDOFF v5 (M4): role worker flag (set bởi app.rs lúc login).
    let is_worker = Arc::new(AtomicBool::new(false));

    let overlay_clone = overlay.clone();
    let token_clone = token_handle.clone();
    let stopped_clone = stopped.clone();
    let active_clone = active_batch_ids.clone();
    let user_id_clone = user_id_handle.clone();
    let is_worker_clone = is_worker.clone();
    // Patch 37.63.23: clone cmd_tx cho worker tự enqueue cmd mới (ví dụ DownloadAndRunEcus
    // sau khi tải xong file, self-enqueue WorkerCmd::Process để chạy pipeline ECUS).
    let cmd_tx_self = cmd_tx.clone();
    thread::Builder::new().name("worker".into())
        .spawn(move || run_loop(cmd_rx, cmd_tx_self, msg_tx, overlay_clone, token_clone, stopped_clone, active_clone, user_id_clone, is_worker_clone))
        .expect("spawn worker");

    Worker { cmd_tx, msg_rx, overlay, token_handle, stopped, active_batch_ids, user_id_handle, is_worker }
}

fn run_loop(
    cmd_rx: Receiver<WorkerCmd>,
    cmd_tx_self: Sender<WorkerCmd>,
    msg_tx: Sender<WorkerMsg>,
    overlay: Arc<Mutex<OverlaySnapshot>>,
    token_handle: std::sync::Arc<std::sync::RwLock<Option<String>>>,
    stopped: Arc<AtomicBool>,
    active_batch_ids: Arc<Mutex<HashSet<i64>>>,
    user_id_handle: std::sync::Arc<std::sync::RwLock<Option<i64>>>,
    is_worker: Arc<AtomicBool>,
) {
    let db = match Db::open() {
        Ok(d) => d,
        Err(e) => {
            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Error,
                message: format!("Worker: không mở được DB: {}", e) });
            return;
        }
    };

    let api = match ApiClient::new() {
        Ok(a) => Some(a),
        Err(e) => {
            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                message: format!("API client fail init: {} — sẽ dùng mock", e) });
            None
        }
    };

    let (ws_tx, ws_rx) = crossbeam_channel::unbounded::<WsEvent>();
    if let Some(ref api) = api {
        ws_client::spawn_ws_listener(api.base_url().to_string(), ws_tx);
        let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
            message: "📡 Đã kết nối".to_string() });
    }

    let ws_hub = WsHub::default();
    {
        let msg_tx = msg_tx.clone();
        let hub = ws_hub.clone();
        let user_id_handle_ws = user_id_handle.clone();
        // HANDOFF v5 (M4): ws-handler cần enqueue cmd + đọc role + set stopped khi
        // nhận create_tokhai_request / stop_tokhai từ backend.
        let cmd_tx_ws = cmd_tx_self.clone();
        let is_worker_ws = is_worker.clone();
        let stopped_ws = stopped.clone();
        let token_handle_ws = token_handle.clone();
        thread::Builder::new().name("ws-handler".into()).spawn(move || {
            while let Ok(ev) = ws_rx.recv() {
                tracing::debug!("WS event: {:?}", ev);

                // ───── Patch 37.63.17: filter OWNERSHIP CHỈ cho notification live ─────
                // BUG trước đây: filter "continue" cả khi owner_id != mình → WORKER bỏ qua
                // MỌI event của USER khác (new_upload, invoice_deleted…) → không sync được.
                //
                // Fix: filter CHỈ áp dụng cho việc emit `UserNotificationLive` (thông báo
                // popup cho USER role). Các event system-wide (new_upload, invoice_deleted,
                // ecus_progress) PHẢI đi tiếp cho handler chuyên biệt bên dưới xử lý,
                // vì WORKER cần nhận mọi upload/delete của mọi user để sync state.
                let current_user_id = *user_id_handle_ws.read().unwrap();
                let matched_owner_for_notif: Option<i64> = if let Some(uid) = current_user_id {
                    let evt_owner = ev.owner_id;
                    let item_owner = ev.invoices.as_ref().and_then(|invs| {
                        invs.iter().find_map(|i| i.owner_id)
                    });
                    evt_owner.filter(|&o| o == uid)
                        .or_else(|| item_owner.filter(|&o| o == uid))
                } else { None };

                if current_user_id.is_some() {
                    if matched_owner_for_notif.is_some() && ev.event == "job_done" {
                        let succ = ev.succeeded.unwrap_or(0);
                        let err = ev.errored.unwrap_or(0);
                        let total_raw = ev.total.unwrap_or(0);
                        // Phase #13 fix "0 hồ sơ": backend đôi khi gửi total=0 cho batch
                        // chỉ có XK hoặc chỉ có NK → fallback dùng succ+err.
                        let total = if total_raw <= 0 { succ + err } else { total_raw };
                        let (nt, title, body) = if err == 0 {
                            ("batch_done".to_string(),
                             format!("✅ Hoàn tất {} hồ sơ", total),
                             "AI đã trích xuất xong.".to_string())
                        } else if succ == 0 {
                            ("batch_error".to_string(),
                             format!("❌ Thất bại {} hồ sơ", err),
                             "Xem chi tiết lỗi trong ứng dụng.".to_string())
                        } else {
                            ("batch_warning".to_string(),
                             format!("⚠ Hoàn tất {}/{}", succ, total),
                             format!("Có {} lỗi, {} thành công.", err, succ))
                        };
                        let _ = msg_tx.send(WorkerMsg::UserNotificationLive(
                            crate::models::UserNotifLive {
                                notif_type: nt,
                                title,
                                body,
                                batch_id: ev.batch_id,
                                // Phase #13: carry raw totals cho app.rs merge NK+XK
                                total,
                                succ,
                                err,
                            }
                        ));
                    }
                }

                // Patch 37.63.8 → 37.63.17 + Phase #3: handle invoice_deleted event
                // (USER xóa → WORKER sync local; WORKER reset → USER sync Desktop).
                if ev.event == "invoice_deleted" {
                    let owner_id = ev.owner_id.unwrap_or(0);
                    let ids = ev.invoice_ids.clone().unwrap_or_default();
                    let invoice_nos = ev.invoice_nos.clone().unwrap_or_default();
                    let xml_files = ev.xml_files.clone().unwrap_or_default();

                    let is_worker = is_worker_ws.load(Ordering::SeqCst);

                    if is_worker {
                        // Phase #3: WORKER side — xóa folder cache download
                        // %LOCALAPPDATA%/tokhai_tool/invoices/<no>/ (HANG NHAP/XUAT,
                        // pdf, tờ khai .xls, XML đều nằm trong folder này).
                        for no in &invoice_nos {
                            if crate::config::delete_worker_invoice_cache(no) {
                                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
                                    message: format!("🗑 Đã xóa cache WORKER cho {}", no) });
                            }
                        }
                    } else {
                        // USER side:
                        // 1) Phase #14: xóa folder tờ khai Desktop/NHAP|XUAT/<no>/
                        //    (chứa ToKhaiHQ7N_.pdf / ToKhaiHQ7X_.pdf đã download).
                        for no in &invoice_nos {
                            if crate::config::delete_user_tokhai_dirs(no) > 0 {
                                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
                                    message: format!("🗑 Đã xóa folder tờ khai cho {}", no) });
                            }
                        }
                        // 2) Phase #3: xóa các file .xml sibling ở Desktop/<NHAP|XUAT>/.
                        //    BE gửi chính xác {invoice_no, flow, file_name} → delete đúng file.
                        for x in &xml_files {
                            if crate::config::delete_user_xml_file(&x.flow, &x.file_name) {
                                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
                                    message: format!("🗑 Đã xóa XML {} ({})",
                                                     x.file_name, x.invoice_no) });
                            } else {
                                // Fallback: nếu flow mismatch hoặc empty → quét cả 2.
                                let n = crate::config::delete_user_xml_file_any_flow(&x.file_name);
                                if n > 0 {
                                    let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
                                        message: format!("🗑 Đã xóa XML {} (fallback)", x.file_name) });
                                }
                            }
                        }
                    }

                    if !ids.is_empty() || !invoice_nos.is_empty() {
                        let _ = msg_tx.send(WorkerMsg::InvoiceDeleted {
                            owner_id, ids, invoice_nos,
                        });
                    }
                    hub.deliver(ev);
                    continue;
                }

                // Phase #14: tokhai_ready — WORKER đã đẩy file tờ khai lên server. USER (chính
                // chủ) fetch file về Desktop/<NHAP|XUAT>/<invoice_no>/.
                if ev.event == "tokhai_ready" {
                    let is_user = !is_worker_ws.load(Ordering::SeqCst);
                    let mine = current_user_id.is_some() && ev.owner_id == current_user_id;
                    if is_user && mine {
                        let no = ev.invoice_no.clone().unwrap_or_default();
                        let flow = ev.flow.clone().unwrap_or_default();
                        // Phase #19: server trả bản PDF (đã convert) → lưu .pdf về Desktop.
                        let fname = if crate::config::flow_folder(&flow) == "XUAT" {
                            "ToKhaiHQ7X_.pdf".to_string()
                        } else {
                            "ToKhaiHQ7N_.pdf".to_string()
                        };
                        let token = token_handle_ws.read().unwrap().clone();
                        let msg_tx2 = msg_tx.clone();
                        if !no.is_empty() {
                            thread::Builder::new().name("tokhai-fetch".into()).spawn(move || {
                                let api = match ApiClient::new() { Ok(a) => a, Err(_) => return };
                                api.set_token(token);
                                match api.user_download_tokhai(&no) {
                                    Ok(bytes) => {
                                        if let Some(dir) =
                                            crate::config::ensure_user_tokhai_dir(&flow, &no)
                                        {
                                            let dst = dir.join(&fname);
                                            match std::fs::write(&dst, &bytes) {
                                                Ok(_) => { let _ = msg_tx2.send(WorkerMsg::Log {
                                                    level: LogLevel::Success,
                                                    message: format!("📥 Đã nhận file tờ khai {} → {}",
                                                        no, dst.display()) }); }
                                                Err(e) => { let _ = msg_tx2.send(WorkerMsg::Log {
                                                    level: LogLevel::Warn,
                                                    message: format!("⚠ Ghi file tờ khai {} fail: {}",
                                                        no, e) }); }
                                            }
                                        }
                                    }
                                    Err(e) => { let _ = msg_tx2.send(WorkerMsg::Log {
                                        level: LogLevel::Warn,
                                        message: format!("⚠ Tải file tờ khai {} fail: {}", no, e) }); }
                                }
                            }).ok();
                        }
                    }
                    hub.deliver(ev);
                    continue;
                }

                // HANDOFF v6 (Phase #4): invoice_imported — USER đã "Xác nhận import".
                // BE đã xóa XML của incorrect + mark status=imported. Client side:
                //   - USER: xóa các deleted_xml_files ở Desktop/<flow>/
                //   - Cả 2: refetch list invoice để thấy status "Đã import".
                if ev.event == "invoice_imported" {
                    let is_user = !is_worker_ws.load(Ordering::SeqCst);
                    let mine = current_user_id.is_some() && ev.owner_id == current_user_id;
                    let deleted_xml = ev.deleted_xml_files.clone().unwrap_or_default();
                    if is_user && mine {
                        for x in &deleted_xml {
                            if crate::config::delete_user_xml_file(&x.flow, &x.file_name)
                                || crate::config::delete_user_xml_file_any_flow(&x.file_name) > 0
                            {
                                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
                                    message: format!("🗑 Xóa XML incorrect {} ({})",
                                                     x.file_name, x.invoice_no) });
                            }
                        }
                    }
                    let _ = msg_tx.send(WorkerMsg::AllChanged);
                    hub.deliver(ev);
                    continue;
                }

                // HANDOFF v6 (Phase #4): invoice_reset — USER reset invoice incorrect về
                // uploaded. BE đã xóa XML + xlsx + tờ khai .xls; GIỮ file upload gốc.
                // Client side cần:
                //   - USER: xóa folder Desktop/<flow>/<no>/ + XML sibling
                //   - WORKER: xóa cache folder invoices/<no>/
                if ev.event == "invoice_reset" {
                    let is_user = !is_worker_ws.load(Ordering::SeqCst);
                    let mine = current_user_id.is_some() && ev.owner_id == current_user_id;
                    let invoice_nos = ev.invoice_nos.clone().unwrap_or_default();
                    let deleted_xml = ev.deleted_xml_files.clone().unwrap_or_default();
                    if is_user && mine {
                        for no in &invoice_nos {
                            if crate::config::delete_user_tokhai_dirs(no) > 0 {
                                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
                                    message: format!("🗑 Reset: xóa folder tờ khai {}", no) });
                            }
                        }
                        for x in &deleted_xml {
                            if crate::config::delete_user_xml_file(&x.flow, &x.file_name)
                                || crate::config::delete_user_xml_file_any_flow(&x.file_name) > 0
                            {
                                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
                                    message: format!("🗑 Reset: xóa XML {} ({})",
                                                     x.file_name, x.invoice_no) });
                            }
                        }
                    } else if is_worker_ws.load(Ordering::SeqCst) {
                        for no in &invoice_nos {
                            if crate::config::delete_worker_invoice_cache(no) {
                                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
                                    message: format!("🗑 Reset: xóa cache WORKER {}", no) });
                            }
                        }
                    }
                    let _ = msg_tx.send(WorkerMsg::AllChanged);
                    hub.deliver(ev);
                    continue;
                }

                // HANDOFF v6 — Phase XML Export: tokhai_xml_ready — WORKER đã đẩy file .xml
                // tờ khai lên server. USER (chính chủ) fetch file về Desktop/<NHAP|XUAT>/
                // (sibling với folder invoice, KHÔNG vào trong folder invoice).
                if ev.event == "tokhai_xml_ready" {
                    let is_user = !is_worker_ws.load(Ordering::SeqCst);
                    let mine = current_user_id.is_some() && ev.owner_id == current_user_id;
                    if is_user && mine {
                        let no = ev.invoice_no.clone().unwrap_or_default();
                        let flow = ev.flow.clone().unwrap_or_default();
                        let fname = ev.file_name.clone().unwrap_or_default();
                        let token = token_handle_ws.read().unwrap().clone();
                        let msg_tx2 = msg_tx.clone();
                        if !no.is_empty() && !fname.is_empty() {
                            thread::Builder::new().name("tokhai-xml-fetch".into()).spawn(move || {
                                let api = match ApiClient::new() { Ok(a) => a, Err(_) => return };
                                api.set_token(token);
                                match api.user_download_tokhai_xml(&no) {
                                    Ok(bytes) => {
                                        if let Some(dir) =
                                            crate::config::ensure_user_xml_dir(&flow)
                                        {
                                            let dst = dir.join(&fname);
                                            match std::fs::write(&dst, &bytes) {
                                                Ok(_) => { let _ = msg_tx2.send(WorkerMsg::Log {
                                                    level: LogLevel::Success,
                                                    message: format!("📥 Đã nhận XML tờ khai {} → {}",
                                                        no, dst.display()) }); }
                                                Err(e) => { let _ = msg_tx2.send(WorkerMsg::Log {
                                                    level: LogLevel::Warn,
                                                    message: format!("⚠ Ghi XML {} fail: {}", no, e) }); }
                                            }
                                        } else {
                                            let _ = msg_tx2.send(WorkerMsg::Log {
                                                level: LogLevel::Warn,
                                                message: format!("⚠ Không xác định được Desktop folder cho XML {}", no),
                                            });
                                        }
                                    }
                                    Err(e) => { let _ = msg_tx2.send(WorkerMsg::Log {
                                        level: LogLevel::Warn,
                                        message: format!("⚠ Tải XML {} fail: {}", no, e) }); }
                                }
                            }).ok();
                        }
                    }
                    hub.deliver(ev);
                    continue;
                }

                // Patch 37.63.7: handle ecus_progress event (WORKER → USER relay)
                if ev.event == "ecus_progress" {
                    if let (Some(owner_id), Some(invoice_id)) = (ev.owner_id, ev.invoice_id) {
                        let _ = msg_tx.send(WorkerMsg::UserInvoiceProgress {
                            owner_id,
                            invoice_id,
                            invoice_no: ev.invoice_no.clone().unwrap_or_default(),
                            step: ev.step.clone().unwrap_or_default(),
                            pct: ev.pct.unwrap_or(0.0),
                            stage: ev.stage.clone().unwrap_or_default(),
                        });
                    }
                    hub.deliver(ev);
                    continue;
                }

                // OCR queue đổi trạng thái tổng hợp 1 hồ sơ → báo app refetch để nhãn live.
                if ev.event == "ocr_status" {
                    let owner_id = ev.owner_id.unwrap_or(0);
                    let _ = msg_tx.send(WorkerMsg::OcrStatusChanged { owner_id });
                    hub.deliver(ev);
                    continue;
                }
                // ocr_queue chỉ là chỉ báo hàng đợi (đang OCR … còn N chờ) — relay cho UI.
                if ev.event == "ocr_queue" {
                    hub.deliver(ev);
                    continue;
                }

                // Patch 37.63.42: ecus_batch_done — WORKER finish batch → USER popup
                if ev.event == "ecus_batch_done" {
                    let _ = msg_tx.send(WorkerMsg::EcusBatchDone {
                        owner_id: ev.owner_id.unwrap_or(0),
                        success_count: ev.success_count.unwrap_or(0),
                        failed_count: ev.failed_count.unwrap_or(0),
                        first_error_invoice_no: ev.first_error_invoice_no.clone(),
                        first_error_message: ev.first_error_message.clone(),
                        total_ms: ev.total_ms.unwrap_or(0),
                    });
                    continue;
                }

                // ───── HANDOFF v5 (tối ưu upload): tiến độ nạp master data ─────
                if ev.event == "master_upload_progress" {
                    let me = *user_id_handle_ws.read().unwrap();
                    if me.is_none() || me == ev.owner_id {
                        let done = ev.succeeded.unwrap_or(0).max(0) as u64;
                        let total = ev.total.unwrap_or(0).max(0) as u64;
                        *crate::master_modal::MASTER_UPLOAD_PROGRESS.lock() = Some((done, total));
                    }
                    continue;
                }

                // ───── HANDOFF v5 (M4): USER bấm "Tạo tờ khai" → WORKER chạy ECUS ─────
                if ev.event == "create_tokhai_request" {
                    if is_worker_ws.load(Ordering::SeqCst) {
                        let nos = ev.invoice_nos.clone().unwrap_or_default();
                        // Map invoice_no (backend) → local SQLite id (local ID ≠ backend ID).
                        let local_ids: Vec<i64> = match Db::open() {
                            Ok(dbx) => dbx.list_all_rows().unwrap_or_default().into_iter()
                                .filter(|r| nos.contains(&r.invoice_no))
                                .map(|r| r.id).collect(),
                            Err(_) => Vec::new(),
                        };
                        if local_ids.is_empty() {
                            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                                message: format!("Nhận create_tokhai_request nhưng chưa map được invoice local: {:?}", nos) });
                        } else if ECUS_WORK.lock().active {
                            // Đang chạy 1 wave → tải file (thread riêng để không chẹn ws-handler)
                            // rồi NỐI vào cuối nhóm cùng loại trong hàng đợi đang chạy.
                            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
                                message: format!("➕ Thêm {} invoice vào JOB đang chạy (tải file...)",
                                    local_ids.len()) });
                            let token = token_handle_ws.read().unwrap().clone();
                            let msg_tx2 = msg_tx.clone();
                            let cmd_tx2 = cmd_tx_ws.clone();
                            let stopped2 = stopped_ws.clone();
                            let ids2 = local_ids.clone();
                            thread::Builder::new().name("ecus-inject".into()).spawn(move || {
                                let dbx = match Db::open() { Ok(d) => d, Err(_) => return };
                                let api = match ApiClient::new() { Ok(a) => a, Err(_) => return };
                                api.set_token(token);
                                let ok = do_download_files(&dbx, &api, &ids2, &msg_tx2);
                                let mut injected = 0usize;
                                let mut orphans: Vec<i64> = Vec::new();
                                for id in ok {
                                    let flow = dbx.get_invoice(id).ok().flatten().map(|i| i.flow);
                                    let Some(flow) = flow else { continue; };
                                    if try_inject_ecus(id, flow) { injected += 1; }
                                    else { orphans.push(id); }
                                }
                                if injected > 0 {
                                    let _ = msg_tx2.send(WorkerMsg::Log { level: LogLevel::Success,
                                        message: format!("➕ Đã nối {} invoice vào cuối hàng đợi (theo loại)", injected) });
                                    let _ = msg_tx2.send(WorkerMsg::AllChanged);
                                }
                                // Wave kết thúc ngay lúc đang tải → khởi động wave mới cho phần còn lại.
                                if !orphans.is_empty() {
                                    stopped2.store(false, Ordering::SeqCst);
                                    let _ = cmd_tx2.send(WorkerCmd::DownloadAndRunEcus(orphans));
                                }
                            }).ok();
                        } else {
                            // Không có wave → chạy wave mới qua main loop.
                            stopped_ws.store(false, Ordering::SeqCst);
                            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
                                message: format!("📥 Nhận lệnh tạo tờ khai: {} invoice → tải file + chạy ECUS",
                                    local_ids.len()) });
                            // Mở session để app hiện popup "ĐANG TỰ ĐỘNG TẠO TỜ KHAI".
                            let _ = msg_tx.send(WorkerMsg::EcusWaveStarting { ids: local_ids.clone() });
                            let _ = cmd_tx_ws.send(WorkerCmd::DownloadAndRunEcus(local_ids));
                        }
                    }
                    hub.deliver(ev);
                    continue;
                }

                // ───── HANDOFF v5 (M4): USER bấm "Ngưng" → WORKER ngưng JOB ─────
                if ev.event == "stop_tokhai" {
                    if is_worker_ws.load(Ordering::SeqCst) {
                        stopped_ws.store(true, Ordering::SeqCst);
                        let _ = cmd_tx_ws.send(WorkerCmd::StopAll);
                        let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                            message: "⏹ Nhận lệnh NGƯNG tạo tờ khai từ USER — dừng JOB".to_string() });
                    }
                    hub.deliver(ev);
                    continue;
                }

                // Patch 37.63.3: handle new_upload event (backend báo có USER vừa upload).
                if ev.event == "new_upload" {
                    let owner_id = ev.owner_id.unwrap_or(0);
                    let flow = ev.flow.clone().unwrap_or_default();
                    let folder = ev.folder_name.clone().unwrap_or_default();
                    let count = ev.invoice_ids.as_ref().map(|v| v.len()).unwrap_or(0);
                    let _ = msg_tx.send(WorkerMsg::NewUpload {
                        owner_id, flow: flow.clone(),
                        folder_name: folder.clone(), count,
                    });
                    // WORKER scheduler side-effect: nếu đang Running + Sleeping (chờ mốc 30p)
                    // → bật sớm lịch scan ngay lần tick tới. Nếu đang job_running → skip.
                    {
                        let mut st = SCHEDULER_STATE.lock();
                        if st.active && !st.job_running && st.next_scan_at_unix > 0 {
                            st.next_scan_at_unix = 0;  // tick tới sẽ fire
                            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
                                message: format!("📨 Có upload mới ({} file, {}) → sẽ quét ngay lần tick tới", count, flow) });
                        } else if st.active && st.job_running {
                            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
                                message: format!("📨 Có upload mới ({} file, {}) — chờ job hiện tại xong rồi quét", count, flow) });
                        }
                        // Idle hoặc không active → NewUpload msg đã bắn, UI tự xử lý log
                    }
                    hub.deliver(ev);
                    continue;
                }

                // Patch 37.63.19: khi batch AI xong (job_done) → gửi hint cho app
                // để trigger sync_worker_state_once / sync_user_state_once. Trước đây
                // Phase 18 WORKER không subscribe batch (vì không chạy pipeline), nên
                // không biết khi nào AI xong. USER tool cũng cần refresh row sau AI
                // (status chuyển ready, has_ai_data=true).
                if ev.event == "job_done" {
                    let owner_id = ev.owner_id.unwrap_or(0);
                    let batch_id = ev.batch_id.unwrap_or(0);
                    let _ = msg_tx.send(WorkerMsg::BatchDoneSyncHint { owner_id, batch_id });
                }

                match ev.event.as_str() {
                    "job_progress" | "job_done" => {}
                    _ => {
                        let st = ev.status.clone().unwrap_or_default();
                        let icon = match st.as_str() {
                            "done" => "✅", "error" => "❌", "processing" => "🔄",
                            _ => "📡",
                        };
                        let label = ev.invoice_no.clone().unwrap_or_else(|| {
                            ev.batch_id.map(|b| format!("JOB#{}", b)).unwrap_or_else(|| "?".into())
                        });
                        let mut msg = format!("{} WS {} → {}", icon, label, st);
                        if let Some(em) = &ev.message { msg.push_str(&format!(" ({})", em)); }
                        let _ = msg_tx.send(WorkerMsg::Log {
                            level: if st == "error" { LogLevel::Error } else { LogLevel::Info },
                            message: msg,
                        });
                    }
                }
                let _ = msg_tx.send(WorkerMsg::AllChanged);
                hub.deliver(ev);
            }
        }).ok();
    }

    // ───── HANDOFF v5: THREAD NỀN quét scheduler (chạy NGẦM) ─────
    // Quét local DB + gọi API submit AI cho hồ sơ chưa xử lý. CHỈ gọi API (không đụng
    // chuột/bàn phím) → vẫn chạy được khi main thread đang chiếm chuột/bàn phím để tạo
    // tờ khai (ECUS). Timing qua SCHEDULER_STATE (set bởi SchedulerStart/Stop/new_upload).
    {
        let msg_tx = msg_tx.clone();
        let token = token_handle.clone();
        thread::Builder::new().name("scheduler-scan".into()).spawn(move || {
            loop {
                thread::sleep(Duration::from_secs(5));
                let due = {
                    let st = SCHEDULER_STATE.lock();
                    st.active && st.next_scan_at_unix > 0
                        && chrono::Utc::now().timestamp() >= st.next_scan_at_unix
                };
                if !due { continue; }
                // Đặt mốc kế tiếp NGAY để tránh quét trùng lần sau.
                let next = {
                    let mut st = SCHEDULER_STATE.lock();
                    let n = app_next_tick_unix(st.delay_min, st.start_min);
                    st.next_scan_at_unix = n;
                    n
                };
                let db = match Db::open() { Ok(d) => d, Err(_) => continue };
                let rows = db.list_all_rows().unwrap_or_default();
                let uploaded_nos: Vec<String> = rows.iter()
                    .filter(|r| r.status == InvoiceStatus::Uploaded)
                    .map(|r| r.invoice_no.clone()).collect();
                let xk = rows.iter().filter(|r| r.flow == FlowType::Export
                    && matches!(r.status, InvoiceStatus::Uploaded | InvoiceStatus::Ready)).count();
                let nk = rows.iter().filter(|r| r.flow == FlowType::Import
                    && matches!(r.status, InvoiceStatus::Uploaded | InvoiceStatus::Ready)).count();
                let _ = msg_tx.send(WorkerMsg::SchedulerScanned { xk, nk, warning_skipped: 0 });
                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
                    message: format!("🔎 Quét ngầm: {} hồ sơ chưa trích xuất → gửi AI", uploaded_nos.len()) });
                if !uploaded_nos.is_empty() {
                    if let Ok(api) = ApiClient::new() {
                        api.set_token(token.read().unwrap().clone());
                        match api.worker_submit_invoices(&uploaded_nos) {
                            Ok((trig, skip, _)) => {
                                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Success,
                                    message: format!("✓ Quét ngầm: backend nhận {} (bỏ qua {})", trig, skip) });
                            }
                            Err(e) => {
                                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                                    message: format!("⚠ Quét ngầm submit fail: {}", e) });
                            }
                        }
                    }
                }
                let _ = msg_tx.send(WorkerMsg::SchedulerStateChanged(
                    WorkerScheduler::Sleeping { next_scan_at_unix: next }));
            }
        }).ok();
    }

    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            WorkerCmd::AddFolders(flow, folders, overwrite) => {
                handle_add_folders(&db, flow, folders, overwrite, &msg_tx);
            }
            WorkerCmd::Process(ids, force, skip_ecus, start_step) => {
                if let Some(api_ref) = api.as_ref() {
                    api_ref.set_token(token_handle.read().unwrap().clone());
                }
                // Patch 37.63.42: track ids + start time để sau PipelineFinished gom stats
                // theo owner_id và notify USER.
                let pipeline_start = std::time::Instant::now();
                let pipeline_ids = ids.clone();

                // Patch 37.39: PRE-MARK tất cả invoice được chọn sang Queued NGAY lập tức
                // (trước khi split theo flow). Đảm bảo UI hiển thị đồng loạt "Đang xử lý data"
                // cho cả XK + NK, không phải chờ XK upload xong mới đến lượt NK.
                // Flag force=true → cũng xoá ai_data_json để batch upload gửi lại lên AI.
                match db.pre_queue_selected(&ids, force) {
                    Ok(n) if n > 0 => {
                        let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
                            message: format!("🟡 Đánh dấu {} invoice sang 'Đang xử lý data'", n) });
                        let _ = msg_tx.send(WorkerMsg::AllChanged);
                    }
                    Ok(_) => {}
                    Err(e) => tracing::warn!("pre_queue_selected fail: {}", e),
                }

                // Patch 37.58: SUBMIT SONG SONG — thay vì tuần tự.
                let (export_ids, import_ids) = split_ids_by_flow(&db, &ids);
                let api_ref = api.as_ref();
                std::thread::scope(|scope| {
                    let export_handle = (!export_ids.is_empty()).then(|| {
                        let msg_tx_t = msg_tx.clone();
                        let ws_hub_t = ws_hub.clone();
                        let stopped_t = stopped.clone();
                        let active_batch_ids_t = active_batch_ids.clone();
                        let ids_t = export_ids.clone();
                        scope.spawn(move || {
                            if stopped_t.load(Ordering::SeqCst) { return; }
                            let _ = msg_tx_t.send(WorkerMsg::Log {
                                level: LogLevel::Info,
                                message: format!("🔀 Batch XUẤT khẩu: {} invoice (song song)", ids_t.len()),
                            });
                            match Db::open() {
                                Ok(db_t) => run_upload_and_wait(&db_t, api_ref, &ws_hub_t, &ids_t, force,
                                                                &msg_tx_t, &stopped_t, &active_batch_ids_t),
                                Err(e) => { let _ = msg_tx_t.send(WorkerMsg::Log { level: LogLevel::Error,
                                    message: format!("❌ Export thread mở DB fail: {}", e) }); }
                            }
                        })
                    });
                    let import_handle = (!import_ids.is_empty()).then(|| {
                        let msg_tx_t = msg_tx.clone();
                        let ws_hub_t = ws_hub.clone();
                        let stopped_t = stopped.clone();
                        let active_batch_ids_t = active_batch_ids.clone();
                        let ids_t = import_ids.clone();
                        scope.spawn(move || {
                            if stopped_t.load(Ordering::SeqCst) { return; }
                            let _ = msg_tx_t.send(WorkerMsg::Log {
                                level: LogLevel::Info,
                                message: format!("🔀 Batch NHẬP khẩu: {} invoice (song song)", ids_t.len()),
                            });
                            match Db::open() {
                                Ok(db_t) => run_upload_and_wait(&db_t, api_ref, &ws_hub_t, &ids_t, force,
                                                                &msg_tx_t, &stopped_t, &active_batch_ids_t),
                                Err(e) => { let _ = msg_tx_t.send(WorkerMsg::Log { level: LogLevel::Error,
                                    message: format!("❌ Import thread mở DB fail: {}", e) }); }
                            }
                        })
                    });
                    if let Some(h) = export_handle { let _ = h.join(); }
                    if let Some(h) = import_handle { let _ = h.join(); }
                });

                // Stage C: ECUS automation (giữ nguyên — order xuất trước nhập sau đã có)
                handle_ecus_stage(&db, ids, skip_ecus, start_step, &msg_tx, &overlay, &stopped,
                                  api.as_ref());

                // Patch 37.35: Báo cho UI biết wave hiện tại (1 batch Process) đã xong.
                // Patch 37.63.44: KHÔNG tự notify owner ở đây nữa — app.rs quản lý session
                // nhiều wave, chỉ notify khi SESSION tổng hoàn tất (all ids final). App.rs
                // sẽ gửi WorkerCmd::NotifyEcusBatchDone khi đến lúc.
                let _ = (pipeline_start, pipeline_ids); // dùng chỗ khác nếu cần sau này
                let _ = msg_tx.send(WorkerMsg::PipelineFinished);
            }

            // Patch 37.63.44: app yêu cầu notify backend sau khi JOB tổng hoàn tất.
            WorkerCmd::NotifyEcusBatchDone { owner_id, success_count, failed_count,
                first_error_invoice_no, first_error_message, total_ms } => {
                if let Some(api_ref) = api.as_ref() {
                    match api_ref.worker_notify_ecus_batch_done(
                        owner_id, success_count, failed_count,
                        first_error_invoice_no.as_deref(),
                        first_error_message.as_deref(),
                        total_ms,
                    ) {
                        Ok(_) => {
                            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Success,
                                message: format!("📣 Notify owner={}: {} thành công, {} lỗi (JOB {}ms)",
                                    owner_id, success_count, failed_count, total_ms) });
                        }
                        Err(e) => {
                            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                                message: format!("[notify] API fail owner={}: {}", owner_id, e) });
                        }
                    }
                }
            }
            WorkerCmd::StopAll => {
                stopped.store(true, Ordering::SeqCst);
                // HANDOFF v5 (M4): Ngưng → reset loại đang chạy (wave mới mặc định xuất trước).
                *CURRENT_ECUS_FLOW.lock() = None;
                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                    message: "Yêu cầu dừng tất cả job đang chạy".into() });
            }
            WorkerCmd::Delete(ids) => {
                // Patch 37.63.10: THỰC SỰ xóa local SQLite (trước giờ chỉ log).
                // Mở DB mutable connection riêng vì db trong scope là &Db immutable.
                match Db::open() {
                    Ok(mut db_mut) => match db_mut.delete_many(&ids) {
                        Ok(n) => {
                            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Success,
                                message: format!("🗑 Xóa local: {} invoice (yêu cầu {})", n, ids.len()) });
                            let _ = msg_tx.send(WorkerMsg::AllChanged);
                        }
                        Err(e) => {
                            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Error,
                                message: format!("Xóa local fail: {}", e) });
                        }
                    },
                    Err(e) => {
                        let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Error,
                            message: format!("Mở DB fail khi xóa: {}", e) });
                    }
                }
            }

            // ───── Patch 37.63: Worker scheduler (30 min quét 1 lần) ─────
            //
            // Logic:
            //   SchedulerStart → đặt scheduler_active=true, báo UI state=Sleeping{next}
            //   SchedulerStop  → scheduler_active=false, báo UI state=Idle
            //   SchedulerTick  → nếu active & chưa running & now >= next_scan_at → start JOB
            //                    (JOB thật sẽ gắn sau khi API `/api/worker/pending` sẵn sàng)
            //
            // State hiện tại chỉ giữ trong closure qua static Mutex (đủ cho skeleton).
            WorkerCmd::SchedulerStart { delay_min, start_min } => {
                let mut st = SCHEDULER_STATE.lock();
                st.active = true;
                st.delay_min = delay_min;
                st.start_min = start_min;
                if !st.job_running {
                    let next = app_next_tick_unix(delay_min, start_min);
                    st.next_scan_at_unix = next;
                    let _ = msg_tx.send(WorkerMsg::SchedulerStateChanged(
                        WorkerScheduler::Sleeping { next_scan_at_unix: next }));
                    let dt = chrono::DateTime::from_timestamp(next, 0)
                        .map(|d| d.with_timezone(&chrono::Local).format("%H:%M").to_string())
                        .unwrap_or_default();
                    let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Success,
                        message: format!("▶ Scheduler bắt đầu — quét mỗi {} phút, lần tới lúc {}",
                            delay_min, dt) });
                }
            }
            WorkerCmd::SchedulerStop => {
                let mut st = SCHEDULER_STATE.lock();
                st.active = false;
                st.next_scan_at_unix = 0;
                let _ = msg_tx.send(WorkerMsg::SchedulerStateChanged(WorkerScheduler::Idle));
                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                    message: "⏹ Scheduler WORKER STOP".into() });
            }
            WorkerCmd::SchedulerTick => {
                // HANDOFF v5: việc QUÉT + submit AI giờ chạy trên THREAD NỀN "scheduler-scan"
                // (chỉ gọi API, không đụng chuột/bàn phím) → vẫn quét được KHI main thread
                // đang chạy ECUS tạo tờ khai. SchedulerTick trên main loop không làm gì nữa.
            }

            // ─── Patch 37.63.18 ───
            WorkerCmd::UploadOnly(ids) => {
                // USER tool upload-only: file lên backend, status="uploaded", KHÔNG submit AI.
                if let Some(api_ref) = api.as_ref() {
                    api_ref.set_token(token_handle.read().unwrap().clone());
                }
                let (export_ids, import_ids) = split_ids_by_flow(&db, &ids);
                let api_ref = api.as_ref();
                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
                    message: format!("☁ USER upload-only {} invoice (không trigger AI)", ids.len()) });
                for (lbl, grp) in [("EXPORT", &export_ids), ("IMPORT", &import_ids)] {
                    if grp.is_empty() { continue; }
                    match api_ref {
                        Some(api_c) => {
                            match batch_upload_phase_with_options(&db, api_c, grp, false, &msg_tx, false) {
                                Ok(Some(bid)) => {
                                    let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Success,
                                        message: format!("✓ Upload {} xong → batch #{} (chờ WORKER trigger AI)",
                                            lbl, bid) });
                                }
                                Ok(None) => {}
                                Err(e) => {
                                    let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Error,
                                        message: format!("❌ Upload {} fail: {}", lbl, e) });
                                }
                            }
                        }
                        None => {
                            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Error,
                                message: "ApiClient chưa khởi tạo".into() });
                        }
                    }
                }
                let _ = msg_tx.send(WorkerMsg::AllChanged);
            }

            WorkerCmd::DownloadFiles(ids) => {
                // Patch 37.63.23: chỉ download, không trigger ECUS.
                if let Some(api_ref) = api.as_ref() {
                    api_ref.set_token(token_handle.read().unwrap().clone());
                }
                if let Some(api_c) = api.as_ref() {
                    let _ = do_download_files(&db, api_c, &ids, &msg_tx);
                    let _ = msg_tx.send(WorkerMsg::AllChanged);
                }
            }

            WorkerCmd::DownloadAndRunEcus(ids) => {
                if let Some(api_ref) = api.as_ref() {
                    api_ref.set_token(token_handle.read().unwrap().clone());
                }
                if let Some(api_c) = api.as_ref() {
                    let ok_ids = do_download_files(&db, api_c, &ids, &msg_tx);
                    let _ = msg_tx.send(WorkerMsg::AllChanged);
                    if !ok_ids.is_empty() {
                        let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
                            message: format!("▶ Bắt đầu ECUS automation cho {} invoice",
                                ok_ids.len()) });
                        let _ = cmd_tx_self.send(WorkerCmd::Process(
                            ok_ids, false, false, crate::models::EcusStartStep::Full));
                    }
                }
            }

            WorkerCmd::WorkerTriggerSubmit(invoice_nos) => {
                // WORKER trigger backend submit AI cho các invoice uploaded.
                if invoice_nos.is_empty() { continue; }
                if let Some(api_ref) = api.as_ref() {
                    api_ref.set_token(token_handle.read().unwrap().clone());
                }
                let n = invoice_nos.len();
                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
                    message: format!("🚀 Yêu cầu backend xử lý {} invoice...", n) });
                match api.as_ref() {
                    Some(api_c) => {
                        match api_c.worker_submit_invoices(&invoice_nos) {
                            Ok((triggered, skipped, reasons)) => {
                                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Success,
                                    message: format!("✓ Backend đã nhận: {} xử lý, {} bỏ qua",
                                        triggered, skipped) });
                                if !reasons.is_empty() {
                                    let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                                        message: format!("⚠ Bỏ qua: {}", reasons.join(", ")) });
                                }
                            }
                            Err(e) => {
                                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Error,
                                    message: format!("❌ Trigger submit fail: {}", e) });
                            }
                        }
                    }
                    None => {
                        let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Error,
                            message: "ApiClient chưa khởi tạo".into() });
                    }
                }
            }
        }
    }
}

// ───── Patch 37.63: Scheduler state (static) ─────

struct SchedulerState {
    active: bool,
    job_running: bool,
    next_scan_at_unix: i64,
    /// Patch 37.63.35: cấu hình do user set khi bấm Bắt đầu (popup).
    delay_min: u32,   // 5..=120
    start_min: u32,   // 0..=59
}

static SCHEDULER_STATE: parking_lot::Mutex<SchedulerState> =
    parking_lot::Mutex::new(SchedulerState {
        active: false,
        job_running: false,
        next_scan_at_unix: 0,
        delay_min: 30,
        start_min: 0,
    });

/// HANDOFF v5 (M4 bổ sung): flow của invoice ECUS vừa xử lý gần nhất. Khi USER thêm
/// invoice giữa chừng (wave mới), sort "loại đang chạy hiện tại" lên trước để ECUS ít
/// phải switch form IDA/EDA. Reset None khi Ngưng (StopAll) → wave mới mặc định xuất trước.
static CURRENT_ECUS_FLOW: parking_lot::Mutex<Option<FlowType>> = parking_lot::Mutex::new(None);

/// HANDOFF v5 (M4 bổ sung): HÀNG ĐỢI ECUS ĐANG CHẠY — dùng chung giữa worker thread
/// (handle_ecus_stage drain) và ws-handler thread (USER thêm invoice giữa chừng → append).
/// Khi đang chạy, invoice mới được NỐI VÀO CUỐI NHÓM CÙNG LOẠI (xuất chèn trước nhập đầu
/// tiên, nhập push cuối) → ví dụ đang 4X3N chạy tới X2, thêm 1X2N → thành 5X5N liên tục.
/// `active` + `queue` chung 1 lock để tránh race lúc wave kết thúc đúng lúc append.
struct EcusWork {
    active: bool,
    queue: VecDeque<(i64, FlowType)>,
}
static ECUS_WORK: parking_lot::Mutex<EcusWork> =
    parking_lot::Mutex::new(EcusWork { active: false, queue: VecDeque::new() });

/// Thử NỐI 1 invoice vào hàng đợi ECUS đang chạy (atomic check+insert). Trả về:
///   true  = đã nối vào wave đang chạy (append cuối nhóm cùng loại).
///   false = wave đã kết thúc → caller phải khởi động wave mới cho invoice này.
fn try_inject_ecus(id: i64, flow: FlowType) -> bool {
    let mut w = ECUS_WORK.lock();
    if !w.active { return false; }
    match flow {
        // Xuất: chèn ngay TRƯỚC invoice nhập đầu tiên (= nối cuối nhóm xuất).
        FlowType::Export => {
            let pos = w.queue.iter().position(|(_, f)| *f == FlowType::Import)
                .unwrap_or(w.queue.len());
            w.queue.insert(pos, (id, flow));
        }
        // Nhập: nối cuối hàng đợi.
        FlowType::Import => w.queue.push_back((id, flow)),
    }
    true
}

/// Gọi khi JOB (scan + AI + ECUS) đã xong — quay lại Sleeping tới mốc 30 phút kế tiếp.
#[allow(dead_code)]
fn finish_scheduler_job(msg_tx: &Sender<WorkerMsg>) {
    let active = {
        let mut st = SCHEDULER_STATE.lock();
        st.job_running = false;
        if !st.active {
            // User đã Stop trong lúc JOB chạy → về Idle, không đặt next
            let _ = msg_tx.send(WorkerMsg::SchedulerStateChanged(WorkerScheduler::Idle));
            return;
        }
        let next = app_next_tick_unix(st.delay_min, st.start_min);
        st.next_scan_at_unix = next;
        st.active
    };
    if active {
        let next_at = SCHEDULER_STATE.lock().next_scan_at_unix;
        let _ = msg_tx.send(WorkerMsg::SchedulerStateChanged(
            WorkerScheduler::Sleeping { next_scan_at_unix: next_at }));
    }
}

/// Patch 37.63.35: Mốc tiếp theo dựa trên delay_min + start_min do user set.
/// Ví dụ delay=15, start=59 → mốc kế tiếp = phút 59 (nếu chưa qua), hoặc 14, 29, 44...
/// Ví dụ delay=10, start=0 (bây giờ 14:52) → mốc kế = 15:00.
/// Logic: tìm phút t > now_minute (hoặc sang giờ sau) thỏa (t - start_min) % delay_min == 0.
fn app_next_tick_unix(delay_min: u32, start_min: u32) -> i64 {
    use chrono::{Timelike, Datelike, TimeZone};
    let now = chrono::Local::now();
    let delay = delay_min.max(1) as i64;
    let start = (start_min as i64) % 60;
    // Thời điểm bắt đầu của giờ hiện tại
    let hour_base = chrono::Local
        .with_ymd_and_hms(now.year(), now.month(), now.day(), now.hour(), 0, 0)
        .single().unwrap_or(now);
    // Tìm mốc >= now + 1 phút (ít nhất 1 phút sau)
    let min_from_now = (now.minute() as i64) + 1;
    // Mốc tính từ hour_base theo công thức start + k*delay (có thể vượt 60 → sang giờ sau)
    let mut k: i64 = 0;
    loop {
        let candidate_offset = start + k * delay;
        if candidate_offset >= min_from_now {
            let next_ts = hour_base.timestamp() + candidate_offset * 60;
            return next_ts;
        }
        k += 1;
        if candidate_offset > 24 * 60 { break; } // safety
    }
    // Fallback: 30 phút sau
    now.timestamp() + 30 * 60
}

/// Legacy: giữ cho backward compat (còn được gọi ở vài chỗ cũ).
#[allow(dead_code)]
fn app_next_half_hour_mark_unix() -> i64 {
    use chrono::{Timelike, Datelike, TimeZone};
    let now = chrono::Local::now();
    let min = now.minute();
    let target_min: i64 = if min < 30 { 30 } else { 60 };
    let base = chrono::Local
        .with_ymd_and_hms(now.year(), now.month(), now.day(), now.hour(), 0, 0)
        .single()
        .unwrap_or(now);
    let next = base + chrono::Duration::minutes(target_min);
    next.timestamp()
}

/// Patch 37.32: Split IDs theo flow (preserve order trong từng group).
fn split_ids_by_flow(db: &Db, ids: &[i64]) -> (Vec<i64>, Vec<i64>) {
    let mut export = Vec::new();
    let mut import = Vec::new();
    for id in ids {
        if let Ok(Some(inv)) = db.get_invoice(*id) {
            match inv.flow {
                FlowType::Export => export.push(*id),
                FlowType::Import => import.push(*id),
            }
        }
    }
    (export, import)
}

/// Helper: upload 1 batch (của 1 flow duy nhất) + chờ job_done.
/// Patch 37.37: Track batch_id vào `active_batch_ids` để UI có thể gửi cancel.
fn run_upload_and_wait(
    db: &Db,
    api: Option<&ApiClient>,
    ws_hub: &WsHub,
    ids: &[i64],
    force: bool,
    msg_tx: &Sender<WorkerMsg>,
    stopped: &Arc<AtomicBool>,
    active_batch_ids: &Arc<Mutex<HashSet<i64>>>,
) {
    let batch_id: Option<i64> = if let Some(api_ref) = api {
        batch_upload_phase(db, api_ref, ids, force, msg_tx).ok().flatten()
    } else { None };

    if let Some(bid) = batch_id {
        active_batch_ids.lock().insert(bid);
        wait_job_done_and_save(ws_hub, bid, db, msg_tx, stopped);
        active_batch_ids.lock().remove(&bid);
    }
}

/// Gom invoice chưa có AI data vào 1 batch (CÙNG FLOW), upload lên backend.
/// Trả về Some(batch_id) nếu đã submit thành công.
fn batch_upload_phase(
    db: &Db,
    api: &ApiClient,
    ids: &[i64],
    force: bool,
    msg_tx: &Sender<WorkerMsg>,
) -> Result<Option<i64>> {
    // Backward compat: legacy call → autostart=true (chạy AI ngay sau upload).
    batch_upload_phase_with_options(db, api, ids, force, msg_tx, true)
}

fn batch_upload_phase_with_options(
    db: &Db,
    api: &ApiClient,
    ids: &[i64],
    force: bool,
    msg_tx: &Sender<WorkerMsg>,
    autostart: bool,
) -> Result<Option<i64>> {
    let mut items: Vec<BatchItemMeta> = Vec::new();
    let mut item_ids: Vec<i64> = Vec::new();
    let mut flow_opt: Option<FlowType> = None;

    for id in ids {
        let inv = match db.get_invoice(*id) {
            Ok(Some(i)) => i, _ => continue,
        };

        // Patch 37.63.25: BỎ check cross-user warning (chỉ có 1 WORKER). Có thể bật lại
        // phase sau khi hỗ trợ multi-worker. Giữ comment để tham khảo.
        // if db.has_cross_warning(inv.id).unwrap_or(false) {
        //     let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
        //         message: format!("⛔ Bỏ qua {} (có cross-user warning)", inv.invoice_no) });
        //     continue;
        // }
        if inv.ai_data_json.is_some() && !force { continue; }
        if force && inv.ai_data_json.is_some() { let _ = db.reset_to_uploaded(inv.id); }

        if let Some(f) = flow_opt {
            if f != inv.flow {
                // Assert không xảy ra vì caller đã split by flow
                tracing::warn!("batch_upload_phase got mixed flows: {:?} vs {:?}", f, inv.flow);
                continue;
            }
        } else { flow_opt = Some(inv.flow); }

        // Patch 37.32 → 37.63.28: Build files list per flow.
        // EXPORT CẦN CẢ 2 file: pdf (invoice merged) + xlsx (HANG XUAT danh sách hàng).
        // Trước đây chỉ gửi pdf → backend lưu 1 file → WORKER download thiếu xlsx → ECUS fail.
        let files = match inv.flow {
            FlowType::Export => {
                let mut v = vec![BatchFile {
                    role: FileRole::Sci,
                    path: PathBuf::from(&inv.pdf_path),
                }];
                if let Some(xlsx) = inv.xlsx_path.as_ref().filter(|s| !s.is_empty()) {
                    v.push(BatchFile {
                        role: FileRole::Xlsx,
                        path: PathBuf::from(xlsx),
                    });
                }
                v
            }
            FlowType::Import => {
                // Patch 37.63.49 (Phase #5 BUG FIX): Trước đây build_import_files chỉ gửi
                // SCI pdf + extras (AWB + Notice) → xlsx HANG NHAP bị BỎ SÓT khỏi upload.
                // Backend không có xlsx → WORKER download thiếu → inv.xlsx_path=None →
                // Phase #1 báo "Thiếu xlsx HANG NHAP". Giống fix cho EXPORT ở comment L884.
                // Mirror strategy EXPORT: nếu inv.xlsx_path có giá trị thì add vào files.
                let mut v = build_import_files(&PathBuf::from(&inv.pdf_path), &inv.extra_files);
                if let Some(xlsx) = inv.xlsx_path.as_ref().filter(|s| !s.is_empty()) {
                    v.push(BatchFile {
                        role: FileRole::Xlsx,
                        path: PathBuf::from(xlsx),
                    });
                }
                v
            }
        };

        items.push(BatchItemMeta {
            folder_name: inv.folder_name.clone(),
            carrier: inv.carrier,
            tentative_invoice_no: inv.invoice_no.clone(),
            files,
            ma_loai_hinh: inv.ma_loai_hinh.clone(),
        });
        item_ids.push(inv.id);

        let _ = db.set_status(inv.id, InvoiceStatus::Queued, Some("batch_upload"), Some(5.0), None);
        let _ = msg_tx.send(WorkerMsg::InvoiceChanged(inv.id));
    }

    if items.is_empty() { return Ok(None); }
    let flow = flow_opt.unwrap_or(FlowType::Export);
    let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
        message: format!("📦 Batch upload {} invoice ({}) lên backend → Anthropic Batches API",
                         items.len(), flow.as_str()) });

    let mut returned_batch_id: Option<i64> = None;
    match api.upload_batch_with_options(flow, &items, autostart) {
        Ok(resp) => {
            if resp.success {
                returned_batch_id = resp.batch_id;
                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Success,
                    message: format!("✓ JOB #{} đã submit ({} invoice){}",
                        resp.batch_id.unwrap_or(0),
                        resp.invoice_count.unwrap_or(0),
                        resp.skipped.as_ref().filter(|s| !s.is_empty())
                            .map(|s| format!(", skipped: {}", s.join(", "))).unwrap_or_default()) });
                for w in &resp.warnings {
                    let _ = db.set_cross_warning(&w.invoice_no, &w.message);
                    let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                        message: format!("🚨 CẢNH BÁO: Invoice #{} {} — SẼ KHÔNG cho xử lý",
                                         w.invoice_no, w.message) });
                }
                let warning_invs: std::collections::HashSet<String> =
                    resp.warnings.iter().map(|w| w.invoice_no.clone()).collect();
                for id in &item_ids {
                    if let Ok(Some(inv)) = db.get_invoice(*id) {
                        if warning_invs.contains(&inv.invoice_no) { continue; }
                    }
                    let _ = db.set_status(*id, InvoiceStatus::AiProcessing,
                        Some("batch_processing"), Some(30.0), None);
                    let _ = msg_tx.send(WorkerMsg::InvoiceChanged(*id));
                }
            } else {
                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Error,
                    message: format!("❌ Batch upload fail: {}", resp.message.unwrap_or_default()) });
            }
        }
        Err(e) => {
            if e.downcast_ref::<crate::api_client::Unauthorized>().is_some() {
                let _ = msg_tx.send(WorkerMsg::SessionExpired);
                return Ok(None);
            }
            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Error,
                message: format!("❌ Batch upload lỗi: {}", e) });
        }
    }

    if let Some(bid) = returned_batch_id {
        for id in &item_ids { let _ = db.set_batch_id(*id, bid); }
    }
    Ok(returned_batch_id)
}

fn persist_invoice_files(
    invoice_no: &str,
    pdf_src: &str,
    xlsx_src: Option<&str>,
    extras_src: &[ExtraFile],
) -> (Option<String>, Option<String>, Vec<ExtraFile>) {
    let base_dir = dirs::data_local_dir()
        .map(|p| p.join("tokhai_tool").join("assets").join(invoice_no));
    let Some(dir) = base_dir else {
        tracing::warn!("Không xác định được local data dir");
        return (None, None, Vec::new());
    };
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!("Không tạo được storage dir {}: {}", dir.display(), e);
        return (None, None, Vec::new());
    }

    let copy_one = |src_str: &str| -> Option<String> {
        let src = std::path::Path::new(src_str);
        let fname = src.file_name().map(|s| s.to_os_string())
            .unwrap_or_else(|| format!("{}.bin", invoice_no).into());
        let dst = dir.join(&fname);
        match std::fs::copy(src, &dst) {
            Ok(_) => Some(dst.to_string_lossy().to_string()),
            Err(e) => { tracing::warn!("Copy {} fail: {}", src_str, e); None }
        }
    };

    let pdf_dst = copy_one(pdf_src);
    let xlsx_dst = xlsx_src.and_then(|s| copy_one(s));
    let extras_dst: Vec<ExtraFile> = extras_src.iter().filter_map(|ef| {
        copy_one(&ef.path).map(|p| ExtraFile { role: ef.role, path: p })
    }).collect();

    (pdf_dst, xlsx_dst, extras_dst)
}

fn handle_add_folders(
    db: &Db,
    flow: FlowType,
    folders: Vec<ScannedFolder>,
    overwrite_duplicates: bool,
    msg_tx: &Sender<WorkerMsg>,
) {
    let mut n_added = 0usize;
    let mut n_dup = 0usize;
    let mut n_overwritten = 0usize;

    for f in folders {
        match db.folder_exists(&f.folder_path) {
            Ok(Some(_)) => {
                if overwrite_duplicates {
                    // HANDOFF v5: KHÔNG ghi đè hồ sơ đang tạo tờ khai (ECUS đang chạy).
                    if let Ok(Some(st)) = db.status_by_folder_path(&f.folder_path) {
                        if st == "ecus_processing" {
                            tracing::warn!("Bỏ qua ghi đè (đang tạo tờ khai): {}", f.folder_path);
                            n_dup += 1;
                            continue;
                        }
                    }
                    if let Err(e) = db.delete_by_folder_path(&f.folder_path) {
                        tracing::warn!("delete_by_folder_path fail: {}", e);
                        n_dup += 1;
                        continue;
                    }
                    if let Some(base) = dirs::data_local_dir() {
                        let cache_dir = base.join("tokhai_tool").join("assets")
                            .join(&f.tentative_invoice_no);
                        let _ = std::fs::remove_dir_all(&cache_dir);
                    }
                    n_overwritten += 1;
                } else { n_dup += 1; continue; }
            }
            Ok(None) => {}
            Err(e) => { tracing::warn!("folder_exists fail: {}", e); }
        }

        let (persisted_pdf, persisted_xlsx, persisted_extras) =
            persist_invoice_files(&f.tentative_invoice_no, &f.pdf_path,
                                  f.xlsx_path.as_deref(), &f.extra_files);

        let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let inv = Invoice {
            id: 0, flow,
            invoice_no: f.tentative_invoice_no.clone(),
            folder_name: f.folder_name.clone(),
            folder_path: f.folder_path.clone(),
            pdf_path: persisted_pdf.unwrap_or_else(|| f.pdf_path.clone()),
            xlsx_path: persisted_xlsx.or_else(|| f.xlsx_path.clone()),
            carrier: f.carrier,
            status: InvoiceStatus::Uploaded,
            split_count: None,
            ai_data_json: None,
            error_message: None,
            current_step: None,
            progress_pct: None,
            created_at: now.clone(), updated_at: now, done_at: None,
            extra_files: if persisted_extras.is_empty() { f.extra_files.clone() } else { persisted_extras },
            ma_loai_hinh: f.ma_loai_hinh.clone(),
            so_to_khai: None, // Patch 37.62: khởi tạo rỗng, ECUS cấp sau Click Ghi
        };

        match db.insert_invoice(&inv) {
            Ok(_id) => n_added += 1,
            Err(e) => { tracing::warn!("insert_invoice fail: {}", e); }
        }
    }

    let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Success,
        message: format!("📁 Thêm {} mới, ghi đè {}, bỏ qua trùng {}",
                         n_added - n_overwritten, n_overwritten, n_dup) });
    let _ = msg_tx.send(WorkerMsg::AllChanged);
}

fn wait_job_done_and_save(
    ws_hub: &WsHub,
    batch_id: i64,
    db: &Db,
    msg_tx: &Sender<WorkerMsg>,
    stopped: &Arc<AtomicBool>,
) {
    let rx = ws_hub.subscribe_batch(batch_id);
    let deadline = Instant::now() + Duration::from_secs(900);
    let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
        message: format!("⏳ Subscribe JOB #{} — chờ Anthropic Batches API", batch_id) });

    struct Guard<'a> { hub: &'a WsHub, bid: i64 }
    impl Drop for Guard<'_> { fn drop(&mut self) { self.hub.unsubscribe_batch(self.bid); } }
    let _guard = Guard { hub: ws_hub, bid: batch_id };

    // Patch 37.36: Chỉ log 1 dòng khi chuyển stage (submitted → in_progress).
    // Bỏ log X/Y done vì Anthropic Batches API trả toàn bộ 1 lúc, các giá trị X/Y
    // luôn là 0/N trong lúc chờ → log spam không có giá trị.
    let mut last_logged_stage: Option<String> = None;

    loop {
        if stopped.load(Ordering::SeqCst) { return; }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Error,
                message: format!("❌ JOB #{} timeout 15 phút", batch_id) });
            return;
        }

        match rx.recv_timeout(remaining.min(Duration::from_secs(30))) {
            Ok(ev) => match ev.event.as_str() {
                "job_progress" => {
                    let stage = ev.stage.as_deref().unwrap_or("?").to_string();
                    let done = ev.succeeded.unwrap_or(0);
                    let err = ev.errored.unwrap_or(0);
                    let total = ev.total.unwrap_or(0);
                    // Forward cho UI modal (modal dùng stage + total để hiển thị label)
                    let _ = msg_tx.send(WorkerMsg::JobProgress {
                        batch_id, stage: stage.clone(),
                        succeeded: done, errored: err, total, finished: false,
                    });
                    // Patch 37.36: Chỉ log khi stage thực sự chuyển, bỏ X/Y done spam
                    if last_logged_stage.as_deref() != Some(stage.as_str()) {
                        last_logged_stage = Some(stage.clone());
                        let msg = match stage.as_str() {
                            "submitted" => format!("📤 JOB #{} đã gửi, chờ Anthropic xử lý", batch_id),
                            "in_progress" => format!("⏳ JOB #{} Anthropic đang đọc PDF", batch_id),
                            _ => format!("📊 JOB #{} stage: {}", batch_id, stage),
                        };
                        let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info, message: msg });
                    }
                }
                "job_done" => {
                    let invoices = ev.invoices.unwrap_or_default();
                    let total = invoices.len();
                    let mut n_done = 0usize;
                    let mut n_err = 0usize;
                    for inv in invoices {
                        match inv.status.as_str() {
                            "done" => {
                                if let Some(data) = inv.data {
                                    if let Ok(json) = serde_json::to_string(&data) {
                                        let _ = db.set_ai_data_by_invoice_no(&inv.invoice_no, &json);
                                        n_done += 1;
                                    }
                                }
                            }
                            "error" => {
                                let msg = inv.message.unwrap_or_else(|| "Unknown error".into());
                                let _ = db.set_error_by_invoice_no(&inv.invoice_no, &msg);
                                n_err += 1;
                            }
                            _ => {}
                        }
                    }
                    let _ = msg_tx.send(WorkerMsg::AllChanged);
                    let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Success,
                        message: format!("✅ JOB #{} DONE — {} thành công, {} lỗi (tổng {})",
                                         batch_id, n_done, n_err, total) });
                    let _ = msg_tx.send(WorkerMsg::JobProgress {
                        batch_id, stage: "done".into(),
                        succeeded: n_done as i32, errored: n_err as i32,
                        total: total as i32, finished: true,
                    });
                    return;
                }
                _ => continue,
            },
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
            Err(_) => return,
        }
    }
}

fn handle_ecus_stage(
    db: &Db,
    ids: Vec<i64>,
    skip_ecus: bool,
    start_step: crate::models::EcusStartStep,
    msg_tx: &Sender<WorkerMsg>,
    overlay: &Arc<Mutex<OverlaySnapshot>>,
    stopped: &Arc<AtomicBool>,
    api_ref: Option<&ApiClient>,
) {
    // HANDOFF v5 (M4): nạp hàng đợi ECUS dùng chung (sort theo LOẠI ĐANG CHẠY nếu có,
    // mặc định xuất trước nhập sau). Vòng lặp drain hàng đợi này + USER có thể NỐI thêm
    // invoice giữa chừng (ws-handler → try_inject_ecus) → vòng lặp tự đọc được ngay.
    let initial: VecDeque<(i64, FlowType)> = {
        let current = *CURRENT_ECUS_FLOW.lock();
        let mut ranked: Vec<(i64, FlowType, u8)> = ids.iter().filter_map(|id| {
            match db.get_invoice(*id) {
                Ok(Some(inv)) => {
                    let rank = match (current, inv.flow) {
                        (Some(cur), f) => if f == cur { 0u8 } else { 1u8 },
                        (None, FlowType::Export) => 0u8,
                        (None, FlowType::Import) => 1u8,
                    };
                    Some((*id, inv.flow, rank))
                }
                _ => None,
            }
        }).collect();
        ranked.sort_by_key(|(_, _, r)| *r);
        ranked.into_iter().map(|(id, f, _)| (id, f)).collect()
    };
    {
        let mut w = ECUS_WORK.lock();
        w.queue = initial;
        w.active = true;
    }

    overlay.lock().done = 0;

    {
        let dummy = ActiveJob {
            invoice_no: String::new(),
            stage: JobStage::EcusAutomation,
            progress_pct: None,
            message: Some("Khởi tạo pipeline...".into()),
        };
        overlay.lock().active_jobs = vec![dummy.clone()];
        let _ = msg_tx.send(WorkerMsg::ActiveJobsChanged(vec![dummy]));
    }

    let mut processed = 0usize;
    loop {
        if stopped.load(Ordering::SeqCst) {
            { let mut w = ECUS_WORK.lock(); w.active = false; w.queue.clear(); }
            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                message: "⏸ Dừng pipeline xử lý".into() });
            break;
        }

        // Lấy invoice kế tiếp (user có thể vừa nối thêm vào cuối nhóm cùng loại).
        let id: i64 = {
            let mut w = ECUS_WORK.lock();
            match w.queue.pop_front() {
                Some((id, _)) => id,
                None => { w.active = false; break; } // hết hàng đợi → kết thúc wave
            }
        };
        let idx = processed;          // 0-based (giữ ngữ nghĩa như vòng for cũ)
        processed += 1;
        let total = { let w = ECUS_WORK.lock(); processed + w.queue.len() };
        overlay.lock().total = total;

        let inv = match db.get_invoice(id) {
            Ok(Some(i)) => i, _ => continue,
        };
        // Patch 37.63.25: BỎ check cross-user warning (xem comment ở batch_upload_phase).
        // if db.has_cross_warning(inv.id).unwrap_or(false) { continue; }
        if inv.ai_data_json.is_none() {
            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                message: format!("⏭ Bỏ qua {} (chưa có AI data)", inv.invoice_no) });
            continue;
        }

        if skip_ecus {
            let _ = db.set_status(inv.id, InvoiceStatus::Ready,
                Some("ai_done_skip_ecus"), Some(100.0), None);
            let _ = msg_tx.send(WorkerMsg::InvoiceChanged(inv.id));
            overlay.lock().done = idx + 1;
            continue;
        }

        // HANDOFF v5 (M4): ghi nhận loại đang chạy → wave sau (user thêm giữa chừng) nối tiếp.
        *CURRENT_ECUS_FLOW.lock() = Some(inv.flow);

        let _ = db.set_status(inv.id, InvoiceStatus::EcusProcessing,
            Some("ecus_open_form"), Some(70.0), None);
        let _ = msg_tx.send(WorkerMsg::InvoiceChanged(inv.id));

        // Patch 37.63.54 (Phase #10): IDA có nhiều step hơn EDA (TTC + TTC2 + DSH + Ghi).
        // Trước đây = 10 → log hiển thị "Step 18/10" (overshoot). Đếm thực tế từ process_import:
        // ~6 nhóm 1 + 3 section người XK + 7 vận đơn + 1 switch TTC2 + ~8 TTC2 fields +
        // 1 switch DSH + 1 switch back + 1 Ghi ≈ 28. Để buffer an toàn = 30.
        let step_total_estimate: usize = if inv.flow == FlowType::Export { 17 } else { 30 };
        let _ = msg_tx.send(WorkerMsg::EcusProgress {
            invoice_no: inv.invoice_no.clone(), idx: idx + 1, total,
            step: "Mở form ECUS".into(), step_idx: 0,
            step_total: step_total_estimate, step_data: String::new(),
        });
        let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
            message: format!("▶ [{}/{}] ECUS automation: {}", idx + 1, total, inv.invoice_no) });

        let ai_data: crate::api_client::AiExtractData = match &inv.ai_data_json {
            Some(json) => match serde_json::from_str(json) {
                Ok(d) => d,
                Err(e) => {
                    let _ = db.set_status(inv.id, InvoiceStatus::Error, None, None,
                        Some(&format!("Parse AI data lỗi: {}", e)));
                    let _ = msg_tx.send(WorkerMsg::InvoiceChanged(inv.id));
                    continue;
                }
            },
            None => continue,
        };

        let xlsx_path_opt = inv.xlsx_path.clone().map(std::path::PathBuf::from);
        if inv.flow == FlowType::Export && xlsx_path_opt.is_none() {
            let _ = db.set_status(inv.id, InvoiceStatus::Error, None, None,
                Some("Chưa tải được file HANG XUAT.xlsx từ server (server build khi Trích xuất data) — bấm Tạo tờ khai lại"));
            let _ = msg_tx.send(WorkerMsg::InvoiceChanged(inv.id));
            continue;
        }
        // Patch 37.63.45: Trước đây IMPORT chỉ validate xlsx trong folder_scanner (strict,
        // thiếu xlsx → invoice bị đưa vào invalid). Nhưng khi download từ backend, nếu
        // backend chưa có file "HANG NHAP_<CODE>_*.xlsx" thì xlsx_path = None → pipeline
        // vẫn chạy và SKIP tab "Danh sách hàng" hoàn toàn → tờ khai NK trống hàng
        // (bug BUG C user báo). Giờ fail-fast với thông báo rõ để user biết cần upload.
        if inv.flow == FlowType::Import && xlsx_path_opt.is_none() {
            let _ = db.set_status(inv.id, InvoiceStatus::Error, None, None,
                Some("Chưa tải được file HANG NHAP.xlsx từ server (server build khi Trích xuất data) — bấm Tạo tờ khai lại"));
            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Error,
                message: format!("❌ {} (NK): chưa có HANG NHAP.xlsx tải về từ server. File được build khi 'Trích xuất data'; bấm 'Tạo tờ khai' để tải + chạy lại", inv.invoice_no) });
            let _ = msg_tx.send(WorkerMsg::InvoiceChanged(inv.id));
            continue;
        }

        let final_action = {
            let mut next_flow: Option<FlowType> = None;
            // HANDOFF v5 (M4): peek hàng đợi động để biết flow kế tiếp (user có thể vừa nối).
            let pending: Vec<i64> = { ECUS_WORK.lock().queue.iter().map(|(id, _)| *id).collect() };
            for next_id in pending {
                if let Ok(Some(ni)) = db.get_invoice(next_id) {
                    if ni.ai_data_json.is_some() && !db.has_cross_warning(ni.id).unwrap_or(false) {
                        next_flow = Some(ni.flow);
                        break;
                    }
                }
            }
            match next_flow {
                // Patch 37.63.57 (Phase #13): Revert về CloseForm khi KHÔNG còn invoice
                // nào trong batch. User feedback: tạo xong tất cả XK rồi, form EDA KHÔNG
                // đóng → form rỗng vẫn còn trên màn hình giữa các JOB → UX khó chịu.
                // Trade-off: next JOB open_eda sẽ pay ~22s để build form mới.
                // Phase #9 ưu tiên tốc độ, Phase #13 ưu tiên UX: khi JOB xong là đóng form sạch.
                None => FinalAction::CloseForm,
                Some(nf) if nf == inv.flow => FinalAction::NewDeclaration,
                Some(nf) => FinalAction::SwitchFlow(nf),
            }
        };
        let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
            message: format!("  [queue] Final action sau invoice này: {:?}", final_action) });

        let msg_tx_c = msg_tx.clone();
        let inv_no_c = inv.invoice_no.clone();
        let total_c = total;
        let idx_c = idx + 1;
        let _inv_id_c = inv.id;
        let step_counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let step_counter_c = step_counter.clone();
        let progress_cb = move |step: &str, pct: f32| {
            let s_idx = step_counter_c.fetch_add(1, Ordering::SeqCst) + 1;
            let (step_name, step_data) = if let Some(eq_pos) = step.find(" = ") {
                (step[..eq_pos].to_string(), step[eq_pos + 3..].to_string())
            } else {
                (step.to_string(), String::new())
            };
            let _ = msg_tx_c.send(WorkerMsg::Log { level: LogLevel::Info,
                message: format!("  [ECUS] {} ({:.0}%)", step, pct) });
            let _ = msg_tx_c.send(WorkerMsg::EcusProgress {
                invoice_no: inv_no_c.clone(), idx: idx_c, total: total_c,
                step: step_name.clone(), step_idx: s_idx,
                step_total: step_total_estimate, step_data,
            });
            // Patch 37.63.7 → 37.63.29: POST progress by invoice_no (local ID ≠ backend ID).
            if let Some(api) = api_ref {
                if let Err(e) = api.worker_post_progress_by_no(
                    &inv_no_c, &step_name, pct, "ecus_processing")
                {
                    tracing::debug!("worker_post_progress fail (ignored): {}", e);
                }
            }
        };

        // Patch 37.63.39: pass invoice_no để timing log ghi đúng tên hồ sơ.
        match crate::automation::run(&inv.invoice_no, inv.flow, &ai_data,
                                      xlsx_path_opt.as_deref(),
                                      start_step, final_action, stopped.clone(), progress_cb) {
            Ok(result) => {
                // Patch 37.62: lưu STT (nếu đọc được) trước khi set status Done,
                // để UI reload invoice với so_to_khai.
                if let Some(ref stt) = result.so_to_khai {
                    if let Err(e) = db.set_so_to_khai(inv.id, stt) {
                        tracing::warn!("set_so_to_khai fail: {}", e);
                    }
                }
                let _ = db.set_status(inv.id, InvoiceStatus::Done,
                    Some("save_draft"), Some(100.0), None);
                let _ = msg_tx.send(WorkerMsg::InvoiceChanged(inv.id));
                // Patch 37.63.9 → 37.63.30: POST mark-done với so_to_khai để backend
                // chắc chắn chuyển status + broadcast WS cho USER update UI.
                if let Some(api) = api_ref {
                    let stt = result.so_to_khai.as_deref();
                    match api.worker_mark_done_by_no(&inv.invoice_no, stt) {
                        Ok(_) => {
                            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
                                message: format!("✓ Backend sync done {} (STT: {})",
                                    inv.invoice_no, stt.unwrap_or("?")) });
                        }
                        Err(e) => {
                            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                                message: format!("⚠ Backend mark-done {} fail: {} \
                                    (USER có thể vẫn thấy 'chờ tạo tờ khai')",
                                    inv.invoice_no, e) });
                        }
                    }
                }
                // Phase #14: đẩy file tờ khai (.xlsx) đã In TK lên server → server broadcast
                // tokhai_ready cho USER (chính chủ) fetch về Desktop.
                if let Some(ref tkf) = result.tokhai_file {
                    if let Some(api) = api_ref {
                        match api.worker_upload_tokhai(&inv.invoice_no, tkf) {
                            Ok(_) => { let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
                                message: format!("📤 Đã đẩy file tờ khai {} lên server", inv.invoice_no) }); }
                            Err(e) => { let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                                message: format!("⚠ Đẩy file tờ khai {} lên server fail: {}", inv.invoice_no, e) }); }
                        }
                    }
                }
                let stt_suffix = result.so_to_khai
                    .as_ref()
                    .map(|s| format!(" (STT #{})", s))
                    .unwrap_or_default();
                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Success,
                    message: format!("✅ Tạo tờ khai HQ cho {} xong{}", inv.invoice_no, stt_suffix) });
                overlay.lock().done = idx + 1;
            }
            Err(e) => {
                let err_msg = e.to_string();
                let _ = db.set_status(inv.id, InvoiceStatus::Error, None, None,
                    Some(&err_msg));
                let _ = msg_tx.send(WorkerMsg::InvoiceChanged(inv.id));
                // Patch 37.63.9 → 37.63.29: POST error by invoice_no
                if let Some(api) = api_ref {
                    let _ = api.worker_post_progress_by_no(&inv.invoice_no,
                        "error", 0.0, "error");
                }
                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Error,
                    message: format!("❌ {} lỗi ECUS: {}", inv.invoice_no, err_msg) });
                // Patch 37.63.52 (Phase #8): User confirm — khi 1 invoice lỗi thì
                // DỪNG TOÀN JOB, không tự động chạy invoice kế tiếp. Lý do: lỗi
                // thường cần user can thiệp thủ công (data xlsx sai, popup lạ…).
                // Nếu auto chạy tiếp, form có thể còn dirty state → lỗi dây chuyền
                // như log 16:50-16:58 (ERR liên tiếp: open_eda fail "Không tìm thấy form").
                // Set stopped=true → check_stopped() trong các invoice sau sẽ fail
                // ngay → pipeline dừng sạch. User reset trạng thái + Bắt đầu lại.
                stopped.store(true, Ordering::SeqCst);
                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                    message: "⏸ DỪNG JOB — invoice lỗi, user cần can thiệp thủ công trước khi retry".to_string() });
                break; // thoát loop invoices
            }
        }
    }

    // HANDOFF v6 — Phase XML Export: sau khi TẤT CẢ invoice trong wave xong ECUS,
    // mở menu "Export, import dữ liệu CX" → tick theo STT → Export file .xml →
    // upload lên BE. CHỈ chạy nếu wave KHÔNG bị stopped và có ít nhất 1 invoice
    // `done` có STT. Không cần attach MAIN window thêm (sẽ dùng attach trong module).
    if !stopped.load(Ordering::SeqCst) {
        xml_export_phase(db, &ids, msg_tx, api_ref);
    } else {
        let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
            message: "⏭ Skip phase XML Export vì đang bị dừng".into() });
    }

    // HANDOFF v5 (M4): đảm bảo wave đóng (mọi nhánh break — lỗi/stop/hết hàng đợi).
    { let mut w = ECUS_WORK.lock(); w.active = false; w.queue.clear(); }
    overlay.lock().active_jobs.clear();
    let _ = msg_tx.send(WorkerMsg::ActiveJobsChanged(vec![]));
    let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Success,
        message: "──── Kết thúc đợt xử lý ────".into() });
}

/// HANDOFF v6 — Phase XML Export: xuất file .xml cho các invoice `done` (có STT)
/// của wave vừa xong. Gom theo flow (XK/NK) → tự mở ECUS5 menu "Export, import
/// dữ liệu CX" → tick theo STT → Export. Upload từng file .xml lên BE.
#[cfg(windows)]
fn xml_export_phase(
    db: &Db,
    wave_ids: &[i64],
    msg_tx: &Sender<WorkerMsg>,
    api_ref: Option<&ApiClient>,
) {
    use crate::automation::{export_xml_for_job, XmlExportItem};
    use crate::automation::locator::Locator;

    let items: Vec<XmlExportItem> = wave_ids
        .iter()
        .filter_map(|id| db.get_invoice(*id).ok().flatten())
        .filter(|inv| {
            inv.status == crate::models::InvoiceStatus::Done
                && inv.so_to_khai.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false)
        })
        .map(|inv| XmlExportItem {
            invoice_no: inv.invoice_no.clone(),
            so_to_khai: inv.so_to_khai.unwrap_or_default().trim().to_string(),
            flow: inv.flow,
        })
        .collect();

    if items.is_empty() {
        let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
            message: "⏭ XML Export: không có invoice done có STT, skip".into() });
        return;
    }

    let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
        message: format!("📤 XML Export: bắt đầu cho {} tờ khai", items.len()) });

    let export_folder_str = crate::config::ecus_xml_export_dir();
    let export_folder = std::path::PathBuf::from(&export_folder_str);
    if !export_folder.is_dir() {
        let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Error,
            message: format!("❌ XML Export folder không tồn tại: {} — configure lại trong Cài đặt WORKER",
                             export_folder_str) });
        return;
    }

    // Attach main ECUS5 window
    let main_win = match Locator::attach_main_only() {
        Ok(w) => w,
        Err(e) => {
            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Error,
                message: format!("❌ XML Export: không attach được ECUS5: {}", e) });
            return;
        }
    };

    let msg_tx_c = msg_tx.clone();
    let progress = move |step: &str, pct: f32| {
        let _ = msg_tx_c.send(WorkerMsg::Log { level: LogLevel::Info,
            message: format!("  [XML] {} ({:.0}%)", step, pct) });
    };

    let result = match export_xml_for_job(&main_win, items, &export_folder, &progress) {
        Ok(r) => r,
        Err(e) => {
            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Error,
                message: format!("❌ XML Export phase lỗi: {}", e) });
            return;
        }
    };

    // Upload từng file lên BE
    for ok in &result.succeeded {
        if let Some(api) = api_ref {
            match api.worker_upload_tokhai_xml(&ok.invoice_no, ok.flow, &ok.xml_path) {
                Ok(_) => {
                    let _ = db.set_tokhai_xml_path_by_no(
                        &ok.invoice_no,
                        ok.xml_path.to_string_lossy().as_ref(),
                    );
                    let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Success,
                        message: format!("📤 XML uploaded: {} (STT {})",
                                         ok.invoice_no, ok.so_to_khai) });
                }
                Err(e) => {
                    let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                        message: format!("⚠ Upload XML {} fail: {}", ok.invoice_no, e) });
                }
            }
        }
    }
    for fail in &result.failed {
        let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
            message: format!("⚠ XML Export {} (STT {}) FAIL: {}",
                             fail.invoice_no, fail.so_to_khai, fail.reason) });
    }

    let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Success,
        message: format!("✅ XML Export xong: {} thành công, {} lỗi",
                         result.succeeded.len(), result.failed.len()) });
}

#[cfg(not(windows))]
fn xml_export_phase(
    _db: &Db,
    _wave_ids: &[i64],
    _msg_tx: &Sender<WorkerMsg>,
    _api_ref: Option<&ApiClient>,
) {
    // Stub cho non-Windows — phase này chỉ chạy được khi có ECUS5.
}
/// Patch 37.63.23: tải file từ backend về temp local cho các invoice. Trả về list ID
/// đã download thành công (hoặc đã có file sẵn từ trước). Dùng chung bởi handlers
/// `DownloadFiles` (auto prefetch) và `DownloadAndRunEcus` (user bấm Tạo tờ khai).
/// Folder RIÊNG cho mỗi invoice trên máy WORKER (bền, không phải temp) — nơi gom file cần để
/// chạy ECUS và cũng là nơi export tờ khai ra sau này.
/// `%LOCALAPPDATA%/tokhai_tool/invoices/<invoice_no>/`
fn invoice_work_dir(invoice_no: &str) -> Option<std::path::PathBuf> {
    let dir = dirs::data_local_dir()?
        .join("tokhai_tool").join("invoices").join(invoice_no);
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// Đảm bảo invoice đã có HANG NHAP/XUAT.xlsx (server build khi "Trích xuất data"):
/// nếu xlsx_path local đã trỏ tới file có thật thì thôi; nếu chưa → TẢI từ server về
/// folder riêng của invoice rồi set xlsx_path. Trả Some(path) nếu sẵn sàng.
fn ensure_invoice_xlsx(
    db: &Db, api: &ApiClient, inv: &Invoice, msg_tx: &Sender<WorkerMsg>,
) -> Option<String> {
    // 1) đã có xlsx local hợp lệ → dùng luôn
    if let Some(x) = inv.xlsx_path.as_ref().filter(|s| !s.is_empty()) {
        if std::path::Path::new(x).is_file() { return Some(x.clone()); }
    }
    // 2) folder riêng cho invoice
    let base = match invoice_work_dir(&inv.invoice_no) {
        Some(d) => d,
        None => {
            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                message: format!("⚠ Không tạo được folder riêng cho invoice {}", inv.invoice_no) });
            return None;
        }
    };
    // 3) tải xlsx server build
    match api.worker_download_xlsx(&inv.invoice_no) {
        Ok(Some((name, bytes))) => {
            let dst = base.join(&name);
            if let Err(e) = std::fs::write(&dst, &bytes) {
                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Error,
                    message: format!("❌ Ghi {} fail: {}", name, e) });
                return None;
            }
            let dst_str = dst.to_string_lossy().to_string();
            if let Err(e) = db.set_xlsx_path(inv.id, &dst_str) {
                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                    message: format!("⚠ Set xlsx_path {} fail: {}", inv.invoice_no, e) });
            }
            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Success,
                message: format!("📥 Đã tải {} → folder riêng invoice {}", name, inv.invoice_no) });
            Some(dst_str)
        }
        Ok(None) => {
            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                message: format!("⚠ Server chưa có xlsx cho {} (invoice chưa 'Trích xuất data'?)",
                    inv.invoice_no) });
            None
        }
        Err(e) => {
            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                message: format!("⚠ Tải xlsx {} fail: {}", inv.invoice_no, e) });
            None
        }
    }
}

fn do_download_files(
    db: &Db,
    api: &ApiClient,
    ids: &[i64],
    msg_tx: &Sender<WorkerMsg>,
) -> Vec<i64> {
    let mut ok_ids: Vec<i64> = Vec::new();
    for id in ids {
        let inv = match db.get_invoice(*id) {
            Ok(Some(i)) => i,
            _ => continue,
        };
        // Đã có file local → skip download file. Nhưng VẪN kiểm tra ai_data_json
        // (có thể đã download file từ phase trước, chưa có ai_data). Patch 37.63.24.
        if !inv.folder_path.starts_with("backend://") {
            // Patch 37.63.26: nếu xlsx_path còn trống (download trước Phase 26 không set
            // xlsx_path), re-scan folder tìm file .xlsx + update DB. Pipeline ECUS sẽ
            // pick được file.
            if inv.xlsx_path.is_none() {
                let folder = std::path::Path::new(&inv.folder_path);
                if folder.is_dir() {
                    let mut found_xlsx: Option<std::path::PathBuf> = None;
                    let mut found_pdf: Option<std::path::PathBuf> = None;
                    if let Ok(entries) = std::fs::read_dir(folder) {
                        for e in entries.flatten() {
                            let p = e.path();
                            let ext = p.extension()
                                .map(|x| x.to_string_lossy().to_ascii_lowercase())
                                .unwrap_or_default();
                            if ext == "xlsx" && found_xlsx.is_none() {
                                found_xlsx = Some(p.clone());
                            } else if ext == "pdf" && found_pdf.is_none() {
                                found_pdf = Some(p.clone());
                            }
                        }
                    }
                    if let Some(xlsx) = found_xlsx {
                        let xlsx_str = xlsx.to_string_lossy().to_string();
                        let pdf_str = found_pdf
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_else(|| inv.pdf_path.clone());
                        if let Err(e) = db.set_download_result(*id, &inv.folder_path,
                                &pdf_str, Some(&xlsx_str), None) {
                            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                                message: format!("⚠ Update xlsx_path {} fail: {}",
                                    inv.invoice_no, e) });
                        } else {
                            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
                                message: format!("🔍 Scan folder: xlsx = {}",
                                    xlsx.file_name().map(|n| n.to_string_lossy().to_string())
                                        .unwrap_or_default()) });
                        }
                    }
                }
            }
            if inv.ai_data_json.is_none() {
                match api.worker_get_invoice_ai_data_raw(&inv.invoice_no) {
                    Ok(Some(json)) => {
                        if let Err(e) = db.set_ai_data_by_invoice_no(&inv.invoice_no, &json) {
                            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                                message: format!("⚠ Save AI data {} fail: {}",
                                    inv.invoice_no, e) });
                        } else {
                            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
                                message: format!("📥 Đã tải AI data invoice {}", inv.invoice_no) });
                        }
                    }
                    Ok(None) => { /* server chưa có */ }
                    Err(e) => {
                        let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                            message: format!("⚠ Fetch AI data {} fail: {}",
                                inv.invoice_no, e) });
                    }
                }
            }
            // Đảm bảo có HANG NHAP/XUAT.xlsx (server build khi trích xuất) + folder riêng cho
            // invoice. Folder local của user KHÔNG có xlsx này → phải tải từ server.
            // Đọc lại inv để lấy xlsx_path mới nhất (re-scan ở trên có thể vừa set).
            let fresh = db.get_invoice(*id).ok().flatten();
            ensure_invoice_xlsx(db, api, fresh.as_ref().unwrap_or(&inv), msg_tx);
            ok_ids.push(*id);
            continue;
        }
        let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Info,
            message: format!("⬇ Tải file invoice {}...", inv.invoice_no) });
        let meta = match api.worker_list_invoice_files(&inv.invoice_no) {
            Ok(m) => m,
            Err(e) => {
                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Error,
                    message: format!("❌ List files {} fail: {}", inv.invoice_no, e) });
                continue;
            }
        };
        // Folder RIÊNG, BỀN cho mỗi invoice (không dùng temp) — chứa file tải về + export tờ khai sau.
        let temp_root = match invoice_work_dir(&inv.invoice_no) {
            Some(d) => d,
            None => {
                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Error,
                    message: format!("❌ Tạo folder riêng cho invoice {} fail", inv.invoice_no) });
                continue;
            }
        };
        let mut main_file: Option<std::path::PathBuf> = None;
        let mut xlsx_file: Option<std::path::PathBuf> = None;
        let mut pdf_file: Option<std::path::PathBuf> = None;
        let mut extras: Vec<serde_json::Value> = Vec::new();
        let mut ok = true;
        for f in &meta.files {
            match api.worker_download_file(&inv.invoice_no, f.index) {
                Ok(bytes) => {
                    let fp = temp_root.join(&f.name);
                    if let Err(e) = std::fs::write(&fp, &bytes) {
                        let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Error,
                            message: format!("❌ Ghi {} fail: {}", f.name, e) });
                        ok = false; break;
                    }
                    // Patch 37.63.26: detect theo extension để set đúng xlsx_path / pdf_path.
                    // EXPORT: MAIN thường là .xlsx "HANG XUAT..." → set xlsx_path.
                    // IMPORT: MAIN là .pdf SCI; xlsx riêng ở extras "HANG NHAP..." → set xlsx_path.
                    let is_xlsx = fp.extension()
                        .map(|e| e.eq_ignore_ascii_case("xlsx")).unwrap_or(false);
                    let is_pdf = fp.extension()
                        .map(|e| e.eq_ignore_ascii_case("pdf")).unwrap_or(false);
                    if is_xlsx && xlsx_file.is_none() { xlsx_file = Some(fp.clone()); }
                    if is_pdf && pdf_file.is_none() { pdf_file = Some(fp.clone()); }
                    match f.role.as_str() {
                        "MAIN" | "XLSX" if main_file.is_none() => {
                            main_file = Some(fp.clone());
                        }
                        _ => {}
                    }
                    if f.role != "MAIN" && f.role != "XLSX" {
                        extras.push(serde_json::json!({
                            "role": f.role,
                            "path": fp.to_string_lossy()
                        }));
                    }
                }
                Err(e) => {
                    let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Error,
                        message: format!("❌ Download {} #{} fail: {}",
                            inv.invoice_no, f.index, e) });
                    ok = false; break;
                }
            }
        }
        if !ok { continue; }
        let folder_str = temp_root.to_string_lossy().to_string();
        // pdf_path: ưu tiên file .pdf, fallback main
        let pdf_str = pdf_file.clone()
            .or_else(|| main_file.clone())
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        // xlsx_path: ưu tiên file .xlsx explicit
        let xlsx_str = xlsx_file.as_ref().map(|p| p.to_string_lossy().to_string());
        let extras_json = if extras.is_empty() { None }
            else { Some(serde_json::to_string(&extras).unwrap_or_default()) };
        if let Err(e) = db.set_download_result(*id, &folder_str, &pdf_str,
                xlsx_str.as_deref(), extras_json.as_deref()) {
            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Error,
                message: format!("❌ Update DB inv={} fail: {}", inv.invoice_no, e) });
            continue;
        }
        // Patch 37.63.24: Cũng fetch ai_data_json từ backend + lưu vào local SQLite.
        // Pipeline ECUS cần ai_data để điền form. Nếu local không có → pipeline sẽ
        // nghĩ chưa xử lý → re-upload lên backend → backend từ chối "đã có" → fail.
        match api.worker_get_invoice_ai_data_raw(&inv.invoice_no) {
            Ok(Some(json)) => {
                if let Err(e) = db.set_ai_data_by_invoice_no(&inv.invoice_no, &json) {
                    let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                        message: format!("⚠ Save AI data {} fail: {}", inv.invoice_no, e) });
                }
            }
            Ok(None) => {
                // Invoice chưa qua AI (vẫn status=uploaded) — OK, không cần ai_data
            }
            Err(e) => {
                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                    message: format!("⚠ Fetch AI data {} fail: {}", inv.invoice_no, e) });
            }
        }
        let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Success,
            message: format!("✓ Tải {} file invoice {} → {}",
                meta.files.len(), inv.invoice_no, folder_str) });
        // Chốt chắc có xlsx (nếu list file server lúc này chưa kèm XLSX thì tải bù).
        let fresh = db.get_invoice(*id).ok().flatten();
        ensure_invoice_xlsx(db, api, fresh.as_ref().unwrap_or(&inv), msg_tx);
        ok_ids.push(*id);
    }
    ok_ids
}

/// Patch 37.63.42: Sau 1 batch ECUS automation hoàn tất (nhiều invoice, có thể
/// thuộc nhiều owner khác nhau), gom stats theo owner_id và gọi API để backend
/// save notification + WS broadcast tới USER.
///
/// Flow:
///   1. Fetch invoice list từ backend (worker_get_all_invoices) — có field owner_id
///   2. Filter theo invoice_no của batch này (lấy từ local DB theo ids)
///   3. Group by owner_id
///   4. Mỗi owner: đếm success (status=done) / failed (status=error), lấy first error
///   5. Call worker_notify_ecus_batch_done cho mỗi owner
fn notify_owners_ecus_batch_done(
    db: &Db,
    api: &crate::api_client::ApiClient,
    pipeline_ids: &[i64],
    total_ms: i64,
    msg_tx: &Sender<WorkerMsg>,
) {
    // 1. Lấy invoice_no local của batch
    let batch_nos: Vec<String> = match db.get_invoice_nos(pipeline_ids) {
        Ok(v) => v,
        Err(e) => {
            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                message: format!("[notify] get_invoice_nos fail: {}", e) });
            return;
        }
    };
    if batch_nos.is_empty() { return; }
    let batch_set: std::collections::HashSet<String> = batch_nos.iter().cloned().collect();

    // 2. Fetch toàn bộ invoice từ backend (có owner_id)
    let all = match api.worker_get_all_invoices() {
        Ok(v) => v,
        Err(e) => {
            let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                message: format!("[notify] worker_get_all_invoices fail: {}", e) });
            return;
        }
    };

    // 3. Group invoice (trong batch) by owner_id
    use std::collections::HashMap;
    let mut by_owner: HashMap<i64, Vec<&crate::api_client::UserInvoiceRow>> = HashMap::new();
    for inv in &all {
        if !batch_set.contains(&inv.invoice_no) { continue; }
        let Some(oid) = inv.owner_id else { continue; };
        by_owner.entry(oid).or_default().push(inv);
    }

    // 4+5. Cho mỗi owner: đếm + call API
    for (owner_id, invs) in by_owner {
        let success_count = invs.iter().filter(|i| i.status == "done").count() as i32;
        let failed_count = invs.iter().filter(|i| i.status == "error").count() as i32;
        if success_count == 0 && failed_count == 0 {
            // Không có invoice nào "thuộc batch" đạt done/error — có thể skip hết → bỏ qua notify
            continue;
        }
        let first_err = invs.iter().find(|i| i.status == "error");
        let first_err_no = first_err.map(|i| i.invoice_no.as_str());
        let first_err_msg = first_err.and_then(|i| i.error_message.as_deref());
        match api.worker_notify_ecus_batch_done(
            owner_id, success_count, failed_count, first_err_no, first_err_msg, total_ms,
        ) {
            Ok(_) => {
                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Success,
                    message: format!(
                        "📣 Notify owner={}: {} thành công, {} lỗi (batch {}ms)",
                        owner_id, success_count, failed_count, total_ms) });
            }
            Err(e) => {
                let _ = msg_tx.send(WorkerMsg::Log { level: LogLevel::Warn,
                    message: format!("[notify] API fail owner={}: {}", owner_id, e) });
            }
        }
    }
}
