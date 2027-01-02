use crate::db::Db;
use crate::folder_scanner::{fmt_size, scan_folder};
use crate::hotkeys::{HotkeyAction, Hotkeys};
use crate::models::*;
use crate::sysmon::{fmt_speed, SysMon};
use crate::{overlay, worker};
use egui::{Color32, RichText};
use egui_extras::{Column, TableBuilder};
use parking_lot::Mutex;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

const MAX_LOG_LINES: usize = 500;

/// Patch 37.63.42: payload data cho popup "🏁 Hoàn tất tạo tờ khai" ở USER tool.
#[derive(Debug, Clone)]
pub struct EcusBatchResult {
    pub success_count: i32,
    pub failed_count: i32,
    pub first_error_invoice_no: Option<String>,
    pub first_error_message: Option<String>,
    pub total_ms: i64,
    pub received_at: std::time::Instant,
}

pub struct ToKhaiApp {
    db: Db,
    worker: worker::Worker,
    hotkeys: Option<Hotkeys>,

    current_flow: FlowType,
    rows_all: Vec<InvoiceRow>,
    auto_mode: AutoMode,
    /// Checkbox cột "AI" — invoice chọn để chạy AI lấy data
    selected_ai: HashSet<i64>,
    /// Checkbox cột "Tờ khai" — invoice chọn để tạo tờ khai trên ECUS
    selected_ecus: HashSet<i64>,
    active_jobs: Vec<ActiveJob>,
    worker_state: WorkerState,

    log_lines: Vec<(LogLevel, String)>,
    log_filter: String,
    log_concise: bool, // Patch 37.31: ẩn bớt dòng debug/nội bộ cho log gọn
    search_query: String,
    filter_status: Option<InvoiceStatus>,
    /// Patch 37.42: Filter theo flow (XK/NK). None = tất cả
    filter_flow: Option<FlowType>,

    // Dialogs
    pending_scan: Option<PendingScan>,
    pending_delete: Option<Vec<i64>>,
    pending_force: Option<Vec<i64>>,
    pending_overwrite: Option<PendingOverwrite>,
    pending_flow_choice: Option<Vec<PathBuf>>,
    /// Popup lỗi khi ECUS5 chưa mở (pre-flight check cho Auto mode / Xử lý ECUS)
    ecus_not_running_popup: bool,
    /// true khi popup là do form tờ khai chưa mở (chạy từ step nhưng chưa mở form EDA/IDA)
    ecus_form_not_open: bool,
    /// Patch 37.44: Popup khi ECUS5 version không support (UI đã update).
    /// Chứa version string nếu Some. None = không show.
    ecus_version_unsupported_popup: Option<String>,
    /// Popup hỏi bắt đầu từ step nào khi chọn 1 invoice (ids, force, is_auto)
    pending_step_choice: Option<(Vec<i64>, bool, bool)>,
    /// Patch 37.18: Popup cảnh báo khi có invoice đã "Done" trong selection
    /// (all_ids, done_ids, is_auto) — người dùng chọn: tạo lại tất cả / bỏ qua đã Done / huỷ
    pending_done_confirm: Option<(Vec<i64>, Vec<i64>, bool)>,
    /// Patch 37.20: Popup kết quả sau khi auto mode kết thúc
    auto_result_popup: Option<AutoResult>,
    /// Session đang chạy (AI + ECUS phase) — hiển thị modal tiến trình khi Some
    current_session: Option<JobSession>,
    /// Khi Auto mode đang chạy → UI thu nhỏ thành floating draggable popup
    mini_mode: bool,
    last_auto_tick: std::time::Instant,
    about_dialog: bool,
    view_data_dialog: Option<ViewDataDialog>,
    skip_ecus: bool,
    /// Patch 37.12: Bắt đầu automation từ step nào (mặc định = Full)
    ecus_start_step: EcusStartStep,

    // Patch 37.63.57 (Phase #13): Multi-toast stack — hiển thị đồng thời tối
    // đa 5 toast, mới ở trên, cũ đẩy xuống dưới, mỗi toast tự fade sau 4s.
    toasts: Vec<(std::time::Instant, String, Color32)>,
    // Patch 37.63.57 (Phase #13): Merge job_done noti của cùng JOB (upload
    // NK+XK → backend fire 2 events). Lưu timestamp + batch_id noti gần nhất
    // để UserNotificationLive handler merge nếu arrives < 5s.
    last_batch_notif_at: Option<std::time::Instant>,
    // Patch 37.63.60 (Phase #16): Merge noti theo JOB — không theo time window.
    // Khi upload JOB có NK+XK → backend fire 2 batch_done events (NK trước, XK
    // sau). Tool KNOW tổng số invoice của JOB (session.ids.len()). Khi batch 1
    // về (succ+err < expected) → ACCUMULATE, KHÔNG fire noti. Khi batch kế về
    // đủ expected → fire 1 merged noti "✅ Hoàn tất N hồ sơ" (N = tổng JOB).
    // Reset khi session mới được tạo hoặc notified_owner.
    pending_batch_accum: Option<(i32, i32, i32)>,  // (succ, err, total)
    overlay: Arc<Mutex<OverlaySnapshot>>,
    sysmon: SysMon,

    last_theme: Option<dark_light::Mode>,
    last_theme_check: std::time::Instant,
    is_dark: bool,
    /// User chọn manual: "light" | "dark" | "system" (default)
    pub theme_override: ThemeMode,

    // Drag state
    drop_hover: bool,

    // Auth state
    auth: Option<crate::auth::AuthData>,
    auth_screens: crate::auth_screens::AuthState,
    /// Session expired popup countdown: Some(seconds_left) từ 3→0
    session_expired_at: Option<std::time::Instant>,

    // ─── Patch 37.63: Role-based UI ───
    /// Role UI đang dùng (parse từ auth.user.role). Default User (restricted).
    pub ui_role: UiRole,
    /// Patch 37.63: state scheduler khi role = Worker.
    pub scheduler_state: WorkerScheduler,
    /// Patch 37.63: state modal Đối chiếu (role = User bấm nút Đối chiếu).
    pub reconcile_state: Option<ReconcileDialog>,
    /// Patch 37.63: last tick để UI gửi SchedulerTick mỗi vài giây.
    last_scheduler_tick: std::time::Instant,

    // ─── Patch 37.63: Notification cho USER role ───
    /// Danh sách notification chưa đọc (fetched sau login/startup).
    /// None = chưa fetch lần nào; Some(empty vec) = fetched rồi, không có gì.
    pub pending_notifications: Option<Vec<crate::api_client::UserNotification>>,
    /// Popup đang show notification? (user sẽ dismiss = mark-all-read)
    pub notification_popup_open: bool,
    /// Instant của lần cuối fetch invoices + notifications (để tránh spam fetch).
    pub last_user_sync_at: Option<std::time::Instant>,

    // ─── Patch 37.63.1: WORKER force-process selection ───
    /// IDs invoice WORKER chọn để force xử lý (bỏ qua scheduler).
    /// CHỈ enable khi scheduler_state = Idle. Khi Running/Sleeping → clear.
    pub selected_worker_force: HashSet<i64>,

    // ─── Patch 37.63.2: USER role — invoice list fetched từ server ───
    /// Invoices của user (từ `/api/user/invoices`) — USER role render từ đây,
    /// KHÔNG dùng `rows_all` (local SQLite). Vì USER chạy tool trên máy riêng,
    /// không phải máy có local DB chứa invoice (những invoice đó ở backend server).
    pub server_invoices: Vec<crate::api_client::UserInvoiceRow>,

    // ─── Patch 37.63.12: USER auto-upload sau drop ───
    pub pending_user_auto_upload: Option<std::time::Instant>,

    // ─── HANDOFF v5 (M1/M4): master data modal + trạng thái tạo tờ khai USER ───
    /// Modal "Quản lý Master Data" (nút 🗂).
    pub master_modal: crate::master_modal::MasterModalState,
    /// USER đã bấm "Tạo tờ khai" và JOB đang chạy → khóa tick (R-M4-5).
    /// Reset khi bấm Ngưng hoặc nhận EcusBatchDone.
    pub user_job_active: bool,

    // ─── Patch 37.63.6: USER delete selection + shift-click anchor ───
    /// IDs invoice USER tick chọn để xóa.
    pub selected_user_delete: HashSet<i64>,
    /// Row index gần nhất user click (không shift) — làm anchor cho shift-click range select.
    pub user_last_click_idx: Option<usize>,
    /// Popup confirm xóa — chứa snapshot IDs lúc user bấm nút Xóa.
    pub pending_user_delete: Option<Vec<i64>>,

    // ─── Patch 37.63.15: POPUP khi xóa bị chặn vì invoice đang xử lý ───
    /// Danh sách invoice_no bị backend từ chối xóa vì đang processing.
    /// Hiển thị modal lớn — user biết chờ xong rồi thử lại.
    pub processing_blocked_popup: Option<Vec<String>>,

    // ─── Phase #13: POPUP khi USER bấm Tạo tờ khai mà WORKER chưa cấu hình folder ───
    /// true → hiện modal "WORKER chưa cấu hình folder tờ khai".
    pub worker_not_configured_popup: bool,

    // ─── Patch 37.63.15: WORKER periodic poll ───
    /// Instant lần cuối sync_worker_state_once chạy (dùng để poll mỗi 30s).
    pub last_worker_sync_at: Option<std::time::Instant>,

    // ─── Patch 37.63.35: popup cấu hình Scheduler khi bấm Bắt đầu ───
    /// Dialog setup: (delay_min_str, start_min_str, error_msg). None = chưa mở.
    pub scheduler_setup_dialog: Option<(String, String, Option<String>)>,

    // ─── Patch 37.63.36: flag track viewport AlwaysOnTop khi có job session chạy ───
    /// True khi đã send ViewportCommand::WindowLevel(AlwaysOnTop). Dùng để tránh
    /// gửi command lặp mỗi frame + biết khi nào phải trả về Normal.
    pub session_viewport_pinned: bool,

    // ─── Patch 37.63.42: USER modal popup khi WORKER hoàn tất batch ECUS ───
    /// (success_count, failed_count, first_err_invoice_no, first_err_message, total_ms)
    /// None = không hiển thị. Khi WS event "ecus_batch_done" đến → set = Some,
    /// REPLACE giá trị cũ (modal mới luôn hiện thay cho cái chưa đóng).
    pub ecus_batch_result_popup: Option<EcusBatchResult>,
    /// Phase #20: kết quả JOB đến TRONG KHI USER đang mở modal Đối chiếu → hoãn, không
    /// hiển thị đè. Khi đóng Đối chiếu sẽ chuyển sang ecus_batch_result_popup để hiện.
    pub pending_ecus_result: Option<EcusBatchResult>,
    /// Phase #24: xác nhận đánh dấu đối chiếu — (invoice_no, status). Some → hiện popup xác nhận.
    pub tokhai_mark_confirm: Option<(String, Option<String>)>,

    // ─── Patch 37.63.30: cờ yêu cầu focus cửa sổ tool sau ECUS xong ───
    /// True khi pipeline ECUS vừa xong → update() sẽ call ctx.send_viewport_cmd(Focus)
    /// để kéo tool WORKER ra foreground (ECUS5 window đang active).
    pub pending_focus_request: bool,

    // ─── Patch 37.63.19: USER AI data JSON viewer dialog ───
    /// Dialog xem JSON AI data (click vào folder badge khi has_ai_data=true).
    /// (invoice_no, data đã fetch | None = đang loading | Some(Err) = lỗi)
    pub ai_data_dialog: Option<AiDataDialog>,
    /// Sender callback từ thread fetch về UI (invoice_no, Result<Value>)
    pub ai_data_rx: Option<std::sync::mpsc::Receiver<(String, Result<serde_json::Value, String>)>>,
    // HANDOFF v5: channel cho modal Đối chiếu (model + ảnh trang).
    pub reconcile_rx: Option<std::sync::mpsc::Receiver<ReconcileMsg>>,
    pub reconcile_tx: Option<std::sync::mpsc::Sender<ReconcileMsg>>,
}

/// Patch 37.63.19: state của dialog xem JSON AI data.
#[derive(Debug, Clone)]
pub struct AiDataDialog {
    pub invoice_no: String,
    pub folder_name: String,
    pub state: AiDataState,
}

#[derive(Debug, Clone)]
pub enum AiDataState {
    Loading,
    Loaded(serde_json::Value),
    Failed(String),
}

/// Patch 37.63 / HANDOFF v5: state modal Đối chiếu.
/// Không derive Clone (giữ TextureHandle + channel) — render dùng take/put-back.
pub struct ReconcileDialog {
    pub invoice_id: i64,
    pub invoice_no: String,
    pub model: Option<crate::models::ReconcileModel>,
    pub loading: bool,
    pub error: Option<String>,
    pub selected_key: Option<String>,
    pub cur_doc: Option<String>,
    pub cur_page: i32,
    /// cache texture ảnh trang theo (doc, page).
    pub page_tex: std::collections::HashMap<(String, i32), egui::TextureHandle>,
    /// (doc,page) đang fetch dở để tránh gọi trùng.
    pub pending: std::collections::HashSet<(String, i32)>,
    /// highlight đang active (bbox + mốc thời gian để animate).
    pub hi: Option<ReconcileHi>,
    /// true → frame sau sẽ scroll tới bbox (sau khi texture sẵn sàng).
    pub scroll_once: bool,
    /// hệ số zoom ảnh preview (mặc định 1.25).
    pub zoom: f32,
    /// số lần xoay 90° THEO CHIỀU KIM ĐỒNG HỒ cho preview (0..3) — để thử canh highlight.
    pub rot: u8,
    /// true → ép cột form bên trái cuộn về ĐẦU TRANG (áp dụng khi vừa mở modal; egui nhớ
    /// offset cũ theo id nên lần mở sau bị tụt xuống nếu không reset).
    pub reset_scroll: bool,
    /// Phase #15: true → chế độ "Đối chiếu tờ khai nháp" — pane TRÁI render bảng .xlsx
    /// (ToKhaiHQ...) thay vì form AI-data. Pane PHẢI vẫn là PDF nguồn.
    pub draft_mode: bool,
    /// Phase #15: flow ("IMPORT"/"EXPORT").
    pub draft_flow: String,
    /// Phase #24: cuộn tờ khai trái theo TRANG (mỗi nấc cuộn → 1 trang).
    /// Trang đang nhắm tới (0-based). Offset mục tiêu/hiện tại để animate.
    pub tk_page_idx: usize,
    /// Đỉnh (content-space Y) của từng trang tờ khai, dựng lại mỗi frame khi render.
    pub tk_page_tops: Vec<f32>,
    /// Offset cuộn đang animate tới đỉnh trang tk_page_idx (None = không animate).
    pub tk_target_off: Option<f32>,
    /// Tích luỹ delta cuộn (không còn dùng cho ngưỡng — giữ để tương thích).
    pub tk_scroll_accum: f32,
    /// Offset cuộn đang hiển thị (để lerp mượt về tk_target_off).
    pub tk_anim_off: f32,
    /// Phase #25: đang trong 1 "cử chỉ cuộn" → đã snap 1 trang, giữ tới khi ngừng cuộn
    /// (1 lần cuộn dài/ngắn bao nhiêu cũng chỉ qua đúng 1 trang).
    pub tk_gesture_active: bool,
}

/// Highlight bbox đang hiển thị bên phải.
pub struct ReconcileHi {
    pub doc: String,
    pub page: i32,
    pub bbox: [i32; 4],         // [x,y,w,h] px @150 DPI
    pub started: std::time::Instant,
    /// Điểm định vị (0..100) của field/ô → màu khung highlight (xanh ≥90 / cam ≥50 / đỏ).
    pub score: i32,
}

/// Kết quả async gửi về từ thread fetch (model / ảnh trang).
pub enum ReconcileMsg {
    Model(std::result::Result<crate::models::ReconcileModel, String>),
    Page { doc: String, page: i32, bytes: std::result::Result<Vec<u8>, String> },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ThemeMode { System, Light, Dark }

/// Chế độ tự động tạo tờ khai.
/// Off: thủ công (user click "Xử lý" mỗi lần)
/// Running: tự động — khi có invoice Ready, tool tự chạy ECUS automation
/// Paused: đang tạm dừng, chưa tắt hẳn (có thể resume)
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AutoMode { Off, Running, Paused }

struct PendingScan {
    flow: FlowType,
    result: ScanResult,
}

struct ViewDataDialog {
    invoice_no: String,
    status_text: String,
    pretty_json: String,
    error_message: Option<String>,
}

struct PendingOverwrite {
    flow: FlowType,
    duplicates: Vec<ScannedFolder>,
    fresh: Vec<ScannedFolder>,
}

/// Session theo dõi 1 lượt "Xử lý đã chọn" hoặc "Tự động tạo tờ khai".
/// Giữ state đủ để render modal tiến trình + "Chi tiết" panel.
pub struct JobSession {
    pub ids: Vec<i64>,
    pub started_at: std::time::Instant,
    pub skip_ecus: bool,
    pub show_details: bool,

    // AI phase state (cập nhật qua WorkerMsg::JobProgress)
    pub ai_batch_id: Option<i64>,
    pub ai_stage: String,
    pub ai_succeeded: i32,
    pub ai_errored: i32,
    pub ai_total: i32,
    pub ai_finished: bool,

    // ECUS automation state (cập nhật qua WorkerMsg::EcusProgress)
    pub current_ecus_invoice: Option<String>,
    pub current_ecus_idx: usize,
    pub current_ecus_total: usize,
    pub current_ecus_step: String,
    /// Patch 37.18: Step-level progress — field thứ mấy trong tờ khai
    pub current_step_idx: usize,
    pub current_step_total: usize,
    /// Patch 37.18: Data đang nhập (e.g. "B11", "USD")
    pub current_step_data: String,

    // Snapshot invoice statuses (cập nhật mỗi khi rows_all reload) — cho "Chi tiết"
    pub invoice_times: std::collections::HashMap<i64, std::time::Instant>, // start time cho từng invoice ECUS
    pub finished_at: Option<std::time::Instant>,

    /// Patch 37.63.44: Invoice ID đã gửi DownloadAndRunEcus (vào wave ECUS) — DEDUP
    /// để tránh fire trùng khi BatchDoneSyncHint đến sau PipelineFinished.
    pub processed_ids: std::collections::HashSet<i64>,

    /// Patch 37.63.44: Đang có 1 wave ECUS chạy (Process cmd) — chờ xong mới trigger
    /// wave tiếp theo. Set true khi gửi DownloadAndRunEcus, set false khi PipelineFinished.
    pub ecus_running: bool,

    /// Patch 37.63.44: Đã gửi WorkerCmd::NotifyEcusBatchDone (chỉ 1 lần per session).
    pub notified_owner: bool,
}

/// Patch 37.20: Kết quả sau khi auto mode chạy xong — hiển thị trong popup kết thúc.
pub struct AutoResult {
    pub total_elapsed: std::time::Duration,
    pub n_success: usize,
    pub n_error: usize,
    pub n_total: usize,
    /// Thời gian xử lý từng invoice (giây) — để tính median
    pub durations_sec: Vec<u64>,
    pub shown_at: std::time::Instant,
}

impl AutoResult {
    /// Trung vị (median) thời gian xử lý 1 invoice — giây
    pub fn median_sec(&self) -> u64 {
        if self.durations_sec.is_empty() { return 0; }
        let mut v = self.durations_sec.clone();
        v.sort();
        let n = v.len();
        if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2 }
    }
    pub fn avg_sec(&self) -> u64 {
        if self.durations_sec.is_empty() { return 0; }
        self.durations_sec.iter().sum::<u64>() / self.durations_sec.len() as u64
    }
}

fn fmt_mmss(secs: u64) -> String {
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

impl JobSession {
    pub fn new(ids: Vec<i64>, skip_ecus: bool) -> Self {
        let total = ids.len();
        Self {
            ids, skip_ecus, show_details: false,
            started_at: std::time::Instant::now(),
            ai_batch_id: None,
            ai_stage: "waiting".into(),
            ai_succeeded: 0, ai_errored: 0, ai_total: total as i32,
            ai_finished: false,
            current_ecus_invoice: None,
            current_ecus_idx: 0,
            current_ecus_total: total,
            current_ecus_step: String::new(),
            current_step_idx: 0,
            current_step_total: 0,
            current_step_data: String::new(),
            invoice_times: std::collections::HashMap::new(),
            finished_at: None,
            processed_ids: std::collections::HashSet::new(),
            ecus_running: false,
            notified_owner: false,
        }
    }

    /// Tổng phút:giây đã trôi qua kể từ lúc bắt đầu
    pub fn elapsed_str(&self) -> String {
        let secs = self.started_at.elapsed().as_secs();
        format!("{:02}:{:02}", secs / 60, secs % 60)
    }
}

/// Patch 37.63.17: log pipeline INTERNAL (từ worker thread) không nên hiện cho USER role,
/// vì USER không xử lý pipeline — backend tự làm. Lọc theo prefix emoji + từ khóa.
/// Patch 37.63.58 (Phase #14): Post-process notifications fetched từ REST
/// `get_notifications` để fix 2 vấn đề backend:
///  1. Title "AI đã trích xuất 0 hồ sơ" khi backend gửi total=0 → rewrite
///     thành "AI đã trích xuất xong" (bỏ số 0 cho đỡ nhiễu).
///  2. Nhiều noti batch_* cùng JOB (upload NK + XK → 2 batches riêng → 2 noti)
///     → merge thành 1 noti với total = sum.
/// Group window: notifs cùng notif_type trong cửa sổ 15s theo created_at.
fn post_process_fetched_notifications(
    items: Vec<crate::api_client::UserNotification>,
) -> Vec<crate::api_client::UserNotification> {
    use crate::api_client::UserNotification;
    if items.len() <= 1 {
        // Chỉ fix "0 hồ sơ" cho noti đơn
        return items.into_iter().map(fix_zero_in_title).collect();
    }
    // Backend trả items theo created_at DESC (mới nhất đầu). Giữ thứ tự đó.
    // Group: duyệt theo thứ tự, mỗi noti so với prev → nếu cùng notif_type
    // (bất kỳ loại batch_*) và chênh lệch time < 15s → cùng group.
    let mut out: Vec<UserNotification> = Vec::new();
    for n in items.into_iter() {
        let is_batch = matches!(n.notif_type.as_str(),
            "batch_done" | "batch_warning" | "batch_error");
        let mut merged = false;
        if is_batch {
            if let Some(last) = out.last_mut() {
                let last_is_batch = matches!(last.notif_type.as_str(),
                    "batch_done" | "batch_warning" | "batch_error");
                // Phase #15: nới window 15s → 300s (5 phút) vì backend fire
                // NK batch done rồi XK batch done có thể cách nhau 30-60s+
                // (AI process từng flow sequential).
                if last_is_batch && notifs_within_window(last, &n, 300) {
                    let (ls, le, lt) = parse_batch_counts(&last.title,
                        &last.notif_type);
                    let (ns, ne, nt) = parse_batch_counts(&n.title, &n.notif_type);
                    let succ = ls + ns;
                    let err  = le + ne;
                    let total = (lt + nt).max(succ + err);
                    rewrite_batch_notif(last, succ, err, total);
                    merged = true;
                }
            }
        }
        if !merged {
            out.push(fix_zero_in_title(n));
        }
    }
    out
}

fn notifs_within_window(
    a: &crate::api_client::UserNotification,
    b: &crate::api_client::UserNotification,
    secs: i64,
) -> bool {
    let ta = a.created_at.as_deref().and_then(parse_any_ts);
    let tb = b.created_at.as_deref().and_then(parse_any_ts);
    match (ta, tb) {
        (Some(x), Some(y)) => (x - y).abs() <= secs,
        _ => false,
    }
}

fn parse_any_ts(s: &str) -> Option<i64> {
    // ISO8601 UTC (backend) hoặc "YYYY-MM-DD HH:MM:SS" (local synthesized)
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(dt.timestamp());
    }
    if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        return Some(dt.and_utc().timestamp());
    }
    None
}

fn rewrite_batch_notif(
    n: &mut crate::api_client::UserNotification,
    succ: i32, err: i32, total: i32,
) {
    let (nt, title, body) = if err == 0 {
        ("batch_done".to_string(),
         if total > 0 { format!("✅ Hoàn tất {} hồ sơ", total) }
         else { "✅ AI đã trích xuất xong".to_string() },
         "AI đã trích xuất xong (gộp các batch của JOB).".to_string())
    } else if succ == 0 {
        ("batch_error".to_string(),
         if err > 0 { format!("❌ Thất bại {} hồ sơ", err) }
         else { "❌ Có lỗi khi trích xuất".to_string() },
         "Xem chi tiết lỗi trong ứng dụng.".to_string())
    } else {
        ("batch_warning".to_string(),
         format!("⚠ Hoàn tất {}/{}", succ, total),
         format!("Có {} lỗi, {} thành công.", err, succ))
    };
    n.notif_type = nt;
    n.title = title;
    n.body = Some(body);
}

/// Phase #14: khi ghép live noti + REST noti, có thể 1 JOB hiện ra 2 lần
/// (live "✅ Hoàn tất 3" + REST "AI đã trích xuất 3"). Gộp các notifs liên
/// tiếp nếu cùng nhóm batch_* và created_at trong 15s.
fn dedupe_adjacent_notifs(
    items: Vec<crate::api_client::UserNotification>,
) -> Vec<crate::api_client::UserNotification> {
    let mut out: Vec<crate::api_client::UserNotification> = Vec::new();
    for n in items.into_iter() {
        let is_batch = matches!(n.notif_type.as_str(),
            "batch_done" | "batch_warning" | "batch_error");
        let mut merged = false;
        if is_batch {
            if let Some(last) = out.last_mut() {
                let last_is_batch = matches!(last.notif_type.as_str(),
                    "batch_done" | "batch_warning" | "batch_error");
                // Phase #15: nới window 15s → 300s (cùng JOB nhưng NK+XK batch cách nhau)
                if last_is_batch && notifs_within_window(last, &n, 300) {
                    let (ls, le, lt) = parse_batch_counts(&last.title,
                        &last.notif_type);
                    let (ns, ne, nt) = parse_batch_counts(&n.title, &n.notif_type);
                    // Lấy max thay vì sum — vì REST+LIVE có thể cùng mô tả 1 batch
                    // (không phải 2 batch khác nhau như NK+XK).
                    // Heuristic: nếu 1 trong 2 số = 0 → dùng số kia (live thường
                    // có số đúng, REST có 0). Nếu cả 2 đều > 0 và khác → sum.
                    let succ = if ls == 0 { ns } else if ns == 0 { ls }
                              else if ls == ns { ls } else { ls + ns };
                    let err  = if le == 0 { ne } else if ne == 0 { le }
                              else if le == ne { le } else { le + ne };
                    let total_raw = if lt == 0 { nt } else if nt == 0 { lt }
                                   else if lt == nt { lt } else { lt + nt };
                    let total = total_raw.max(succ + err);
                    rewrite_batch_notif(last, succ, err, total);
                    merged = true;
                }
            }
        }
        if !merged {
            out.push(n);
        }
    }
    out
}

fn fix_zero_in_title(mut n: crate::api_client::UserNotification) -> crate::api_client::UserNotification {
    // Fix các title backend hay gửi "0 hồ sơ":
    //  - "AI đã trích xuất 0 hồ sơ" → "AI đã trích xuất xong"
    //  - "✅ Hoàn tất 0 hồ sơ"       → "✅ AI đã trích xuất xong"
    if n.title.contains("0 hồ sơ") {
        // Thử lấy count thật từ parse — nếu vẫn 0 → drop số luôn
        let (_s, _e, t) = parse_batch_counts(&n.title, &n.notif_type);
        if t == 0 {
            // Replace "0 hồ sơ" bằng "xong" cho đỡ vô nghĩa
            n.title = n.title.replace("0 hồ sơ", "xong");
            // Dọn khoảng trắng dư
            n.title = n.title.replace("  ", " ").trim().to_string();
        }
    }
    n
}

/// Patch 37.63.57 (Phase #13): Parse count từ title noti batch_* để merge
/// nhiều noti cùng JOB. Format dự kiến:
///  - "✅ Hoàn tất N hồ sơ"  → (N, 0, N)
///  - "⚠ Hoàn tất S/T"       → (S, T-S, T)
///  - "❌ Thất bại E hồ sơ"  → (0, E, E)
/// Fallback: (0, 0, 0) nếu parse fail.
fn parse_batch_counts(title: &str, notif_type: &str) -> (i32, i32, i32) {
    // Hàm helper: extract tất cả cụm digit
    fn extract_nums(s: &str) -> Vec<i32> {
        let mut out = Vec::new();
        let mut cur = String::new();
        for c in s.chars() {
            if c.is_ascii_digit() {
                cur.push(c);
            } else if !cur.is_empty() {
                if let Ok(n) = cur.parse::<i32>() { out.push(n); }
                cur.clear();
            }
        }
        if !cur.is_empty() {
            if let Ok(n) = cur.parse::<i32>() { out.push(n); }
        }
        out
    }
    let nums = extract_nums(title);
    match notif_type {
        "batch_done" => {
            // "Hoàn tất N hồ sơ" → N succ, 0 err, N total
            let n = nums.first().copied().unwrap_or(0);
            (n, 0, n)
        }
        "batch_error" => {
            let n = nums.first().copied().unwrap_or(0);
            (0, n, n)
        }
        "batch_warning" => {
            // "Hoàn tất S/T" → S succ, T-S err, T total
            let s = nums.first().copied().unwrap_or(0);
            let t = nums.get(1).copied().unwrap_or(s);
            (s, (t - s).max(0), t)
        }
        _ => (0, 0, 0),
    }
}

fn is_internal_pipeline_log(msg: &str) -> bool {
    // Các prefix emoji/từ khóa của log pipeline nội bộ
    const INTERNAL_PREFIXES: &[&str] = &[
        "🟡 Đánh dấu",      // pre_queue_selected
        "🔀 Batch ",         // split flow parallel
        "📦 Batch upload",   // batch_upload_phase
        "⏳ Subscribe JOB",  // subscribe_batch
        "📤 JOB ",           // batch submitted
        "⏳ JOB ",            // Anthropic reading PDF…
        "⏹ Scheduler",       // WORKER scheduler
        "▶ Scheduler",       // WORKER scheduler
        "🔧 RECOVERY",       // auto-recovery orphan
        "Đã reset",         // reset message
    ];
    for p in INTERNAL_PREFIXES {
        if msg.starts_with(p) { return true; }
    }
    false
}

impl ToKhaiApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_fonts(&cc.egui_ctx);
        setup_style(&cc.egui_ctx);
        // Force maximize ngay khi start (vì viewport.with_maximized đôi khi không đủ trên Win11)
        cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));

        let db = Db::open().expect("open DB");
        let recovered = db.mark_orphans_as_ready().unwrap_or(0);
        // Patch 37.63.25: setup 1-WORKER → clear cross_warning flag để không block pipeline.
        let cleared_warnings = db.clear_all_cross_warnings().unwrap_or(0);
        if cleared_warnings > 0 {
            tracing::info!("Cleared {} cross_warning flags (1-worker setup)", cleared_warnings);
        }
        let worker = worker::spawn();
        let overlay = worker.overlay.clone();

        let hotkeys = Hotkeys::register().ok();
        let is_dark = matches!(dark_light::detect(), dark_light::Mode::Dark);

        let mut app = Self {
            db,
            worker,
            hotkeys,
            current_flow: FlowType::Export,
            rows_all: Vec::new(),
            auto_mode: AutoMode::Off,
            selected_ai: HashSet::new(),
            selected_ecus: HashSet::new(),
            active_jobs: Vec::new(),
            worker_state: WorkerState::Idle,
            log_lines: Vec::new(),
            log_filter: String::new(),
            log_concise: true, // Patch 37.31: mặc định log gọn
            search_query: String::new(),
            filter_status: None,
            filter_flow: None, // Patch 37.42
            pending_scan: None,
            pending_delete: None,
            pending_force: None,
            pending_overwrite: None,
            pending_flow_choice: None,
            ecus_not_running_popup: false,
            ecus_form_not_open: false,
            ecus_version_unsupported_popup: None,
            pending_step_choice: None,
            pending_done_confirm: None,
            auto_result_popup: None,
            current_session: None,
            mini_mode: false,
            last_auto_tick: std::time::Instant::now(),
            about_dialog: false,
            view_data_dialog: None,
            skip_ecus: true, // mặc định bật: test AI trước, không chạy ECUS
            ecus_start_step: EcusStartStep::Full,
            toasts: Vec::new(),
            last_batch_notif_at: None,
            pending_batch_accum: None,
            overlay,
            sysmon: SysMon::new(),
            last_theme: Some(dark_light::detect()),
            last_theme_check: std::time::Instant::now(),
            is_dark,
            theme_override: ThemeMode::System,
            drop_hover: false,
            auth: crate::auth::load_auth(),
            auth_screens: crate::auth_screens::AuthState::default(),
            session_expired_at: None,
            // Patch 37.63
            ui_role: UiRole::User,
            scheduler_state: WorkerScheduler::Idle,
            reconcile_state: None,
            last_scheduler_tick: std::time::Instant::now(),
            pending_notifications: None,
            notification_popup_open: false,
            last_user_sync_at: None,
            selected_worker_force: HashSet::new(),
            server_invoices: Vec::new(),
            master_modal: crate::master_modal::MasterModalState::default(),
            user_job_active: false,
            selected_user_delete: HashSet::new(),
            user_last_click_idx: None,
            pending_user_delete: None,
            pending_user_auto_upload: None,
            processing_blocked_popup: None,
            worker_not_configured_popup: false,
            last_worker_sync_at: None,
            ai_data_dialog: None,
            ai_data_rx: None,
            reconcile_rx: None,
            reconcile_tx: None,
            pending_focus_request: false,
            scheduler_setup_dialog: None,
            session_viewport_pinned: false,
            ecus_batch_result_popup: None,
            pending_ecus_result: None,
            tokhai_mark_confirm: None,
        };
        // Patch 37.63: parse role từ auth đã load (nếu có)
        app.refresh_ui_role_from_auth();
        // Patch 37.63: fetch notifications + invoice state 1 lần lúc tool mở lên
        app.sync_user_state_once();
        // Patch 37.63.13: nếu role WORKER → sync từ backend luôn
        app.sync_worker_state_once();
        // Patch 37.63.14 → 37.63.21: nếu role USER + local có invoice Uploaded CHƯA CÓ
        // trên server → kick auto-upload. Phải loại các invoice đã có trên server (ngay
        // cả khi local còn status=Uploaded cũ) để tránh re-upload sai → backend overwrite
        // entity + xóa aiDataJson.
        if matches!(app.ui_role, UiRole::User) {
            let server_nos: std::collections::HashSet<String> = app.server_invoices.iter()
                .map(|s| s.invoice_no.clone()).collect();
            let unsynced = app.rows_all.iter()
                .filter(|r| r.status == InvoiceStatus::Uploaded)
                .filter(|r| !server_nos.contains(&r.invoice_no))
                .count();
            if unsynced > 0 {
                app.pending_user_auto_upload = Some(std::time::Instant::now());
                app.push_log(LogLevel::Info, format!(
                    "🔁 Phát hiện {} invoice chưa đồng bộ server — sẽ tự upload lại", unsynced));
            }
        }

        // Validate saved auth
        if let Some(saved) = app.auth.clone() {
            let base_url = std::env::var("ECUS_API_BASE_URL")
                .unwrap_or_else(|_| "https://ghoul-helpful-salmon.ngrok-free.app".to_string());
            if let Ok(client) = crate::auth::AuthClient::new(&base_url) {
                match client.check_token(&saved.token) {
                    Ok(_) => {
                        *app.worker.token_handle.write().unwrap() = Some(saved.token.clone());

                        // RECOVERY: query backend cho mỗi invoice stuck → lấy result nếu đã done
                        if let Ok(api) = crate::api_client::ApiClient::new() {
                            api.set_token(Some(saved.token.clone()));
                            let orphans = app.db.orphans_invoice_nos().unwrap_or_default();
                            let mut n_recovered = 0usize;
                            let mut n_still_pending = 0usize;
                            for (inv_id, inv_no) in &orphans {
                                match api.get_status(inv_no) {
                                    Ok(s) if s.status == "done" => {
                                        // Backend đã xong → fetch data + save
                                        if let Ok(data) = api.get_data(inv_no) {
                                            if let Ok(json) = serde_json::to_string(&data) {
                                                let _ = app.db.set_ai_data(*inv_id, inv_no, &json);
                                                let _ = app.db.set_status(*inv_id,
                                                    InvoiceStatus::Ready,
                                                    Some("recovered"), Some(100.0), None);
                                                n_recovered += 1;
                                            }
                                        }
                                    }
                                    Ok(s) if s.status == "error" => {
                                        let _ = app.db.set_status(*inv_id, InvoiceStatus::Error,
                                            None, None, Some(&s.message.unwrap_or_default()));
                                    }
                                    _ => { n_still_pending += 1; }
                                }
                            }
                            if n_recovered > 0 || n_still_pending > 0 {
                                app.push_log(LogLevel::Success, format!(
                                    "🔄 Recovery: {} invoice đã lấy lại data, {} vẫn đang xử lý",
                                    n_recovered, n_still_pending
                                ));
                            }
                        }
                    }
                    Err(e) => {
                        tracing::warn!("Saved JWT invalid: {} → clear auth", e);
                        let _ = crate::auth::clear_auth();
                        app.auth = None;
                    }
                }
            }
            // Patch 37.63.15: SAU KHI token validate OK (hoặc fail → clear) → nếu còn auth,
            // chạy sync lại vì sync chạy trước (ở new ctor) có thể fail do token chưa đẩy
            // vào ApiClient đúng lúc, hoặc endpoint chưa sẵn sàng. Lặp lần nữa an toàn.
            if app.auth.is_some() {
                // Patch 37.63.33: silent sync (bỏ log noise, chỉ log khi có thay đổi)
                app.sync_user_state_once();
                app.sync_worker_state_once();
            }
        }

        app.reload_rows();

        // Patch 37.63.21: chỉ hiện log RECOVERY cho WORKER/ADMIN role.
        // USER role không chạy pipeline local, "recovery" là ảo — local DB chỉ là cache.
        // sync_user_state_once đã upsert_from_backend để local = server. Hiện log sẽ
        // misleading USER (nghĩ có lỗi mà thực ra không).
        if recovered > 0 && !matches!(app.ui_role, UiRole::User) {
            app.push_log(LogLevel::Warn, format!(
                "🔧 RECOVERY: {} invoice bị kẹt từ phiên trước → đã reset", recovered
            ));
            app.flash(format!("Khôi phục {} invoice", recovered), Color32::from_rgb(230, 170, 60));
        }
        app
    }

    fn check_theme(&mut self, ctx: &egui::Context) {
        if self.last_theme_check.elapsed().as_secs() < 3 { return; }
        self.last_theme_check = std::time::Instant::now();
        let now = dark_light::detect();
        if Some(now) != self.last_theme {
            self.last_theme = Some(now);
            self.is_dark = matches!(now, dark_light::Mode::Dark);
            apply_system_theme(ctx);
            self.push_log(LogLevel::Info, format!("🎨 Theme: {:?}", now));
        }
    }

    fn reload_rows(&mut self) {
        self.rows_all = self.db.list_all_rows().unwrap_or_default();
    }

    fn current_rows(&self) -> &Vec<InvoiceRow> {
        &self.rows_all
    }

    pub fn filtered_rows(&self) -> Vec<&InvoiceRow> {
        let q = self.search_query.trim().to_lowercase();
        self.current_rows()
            .iter()
            .filter(|r| {
                if !q.is_empty() {
                    let hay = format!("{} {} {}",
                        r.invoice_no, r.folder_name, r.carrier.as_str()).to_lowercase();
                    if !hay.contains(&q) { return false; }
                }
                if let Some(s) = self.filter_status {
                    if r.status != s { return false; }
                }
                // Patch 37.42: Filter theo flow (XK/NK)
                if let Some(f) = self.filter_flow {
                    if r.flow != f { return false; }
                }
                true
            })
            .collect()
    }

    fn push_log(&mut self, lvl: LogLevel, msg: impl Into<String>) {
        let ts = chrono::Local::now().format("%H:%M:%S").to_string();
        let msg_str: String = msg.into();
        // Patch 37.44: Detect lỗi ECUS_VERSION_UNSUPPORTED → trigger popup
        if let Some(idx) = msg_str.find("ECUS_VERSION_UNSUPPORTED:") {
            let after = &msg_str[idx + "ECUS_VERSION_UNSUPPORTED:".len()..];
            // Lấy token tới whitespace đầu tiên hoặc hết chuỗi
            let end = after.find(char::is_whitespace).unwrap_or(after.len());
            let ver = after[..end].trim().to_string();
            if !ver.is_empty() && self.ecus_version_unsupported_popup.is_none() {
                self.ecus_version_unsupported_popup = Some(ver);
            }
        }
        self.log_lines.push((lvl, format!("[{}] {}", ts, msg_str)));
        if self.log_lines.len() > MAX_LOG_LINES {
            self.log_lines.drain(..self.log_lines.len() - MAX_LOG_LINES);
        }
    }

    pub fn flash(&mut self, msg: impl Into<String>, color: Color32) {
        // Patch 37.63.57 (Phase #13): push vào stack, cap 5 toast cùng lúc;
        // nếu stack full → drop toast cũ nhất.
        let entry = (std::time::Instant::now(), msg.into(), color);
        self.toasts.push(entry);
        const MAX_TOASTS: usize = 5;
        if self.toasts.len() > MAX_TOASTS {
            let drain_n = self.toasts.len() - MAX_TOASTS;
            self.toasts.drain(..drain_n);
        }
    }

    // ───── Patch 37.63: helpers cho app_user / app_worker ─────

    /// Parse role từ `auth.user.role` và cập nhật `ui_role`.
    pub fn refresh_ui_role_from_auth(&mut self) {
        let new_role = self.auth.as_ref()
            .and_then(|a| a.user.role.clone())
            .map(|s| UiRole::from_str(&s))
            .unwrap_or(UiRole::User);
        // HANDOFF v5 (M4): báo worker thread biết role (chỉ WORKER/ADMIN mới tự chạy ECUS
        // khi nhận WS create_tokhai_request).
        let is_worker = matches!(new_role, UiRole::Worker | UiRole::Admin);
        self.worker.is_worker.store(is_worker, std::sync::atomic::Ordering::SeqCst);
        if new_role != self.ui_role {
            self.ui_role = new_role;
            tracing::info!("UI role: {}", new_role.label_vi());
        }
        // Phase #13: khi là WORKER, report trạng thái cấu hình folder tờ khai lên backend
        // để USER pre-check được trước khi tạo tờ khai.
        if is_worker {
            self.spawn_report_worker_config();
        }
    }

    /// Phase #13: gửi (ngầm) trạng thái cấu hình folder export tờ khai của WORKER lên backend.
    pub fn spawn_report_worker_config(&self) {
        let Some(auth) = self.auth.clone() else { return; };
        std::thread::spawn(move || {
            let cfg = crate::config::load_worker_config();
            let configured = cfg.tokhai_export_dir.as_ref()
                .map(|s| !s.trim().is_empty()).unwrap_or(false);
            let path = cfg.tokhai_export_dir.unwrap_or_default();
            if let Ok(api) = crate::api_client::ApiClient::new() {
                api.set_token(Some(auth.token));
                if let Err(e) = api.worker_report_config(configured, &path) {
                    tracing::warn!("worker_report_config fail: {}", e);
                }
            }
        });
    }

    pub fn is_dark(&self) -> bool { self.is_dark }

    /// Patch 37.63.2: dùng display_rows → USER lấy từ server, Admin/Worker lấy local.
    pub fn rows_all_len(&self) -> usize { self.display_rows().len() }

    /// Trả (done, warning, error, pending_or_processing)
    pub fn rows_summary(&self) -> (usize, usize, usize, usize) {
        let mut done = 0;
        let mut warn = 0;
        let mut err = 0;
        let mut rest = 0;
        for r in self.display_rows().iter() {
            match r.status {
                InvoiceStatus::Done => done += 1,
                InvoiceStatus::Error => err += 1,
                InvoiceStatus::Warning => warn += 1,
                _ => rest += 1,
            }
            if r.cross_warning.is_some() && r.status != InvoiceStatus::Warning {
                warn += 1;
            }
        }
        (done, warn, err, rest)
    }

    /// Patch 37.63.2: Lọc + search trên display_rows (USER=server, Admin/Worker=local).
    pub fn filtered_rows_cloned(&self) -> Vec<InvoiceRow> {
        let q = self.search_query.trim().to_lowercase();
        self.display_rows().into_iter().filter(|r| {
            if !q.is_empty() {
                let hay = format!("{} {} {}",
                    r.invoice_no, r.folder_name, r.carrier.as_str()).to_lowercase();
                if !hay.contains(&q) { return false; }
            }
            if let Some(s) = self.filter_status {
                if r.status != s { return false; }
            }
            if let Some(f) = self.filter_flow {
                if r.flow != f { return false; }
            }
            true
        }).collect()
    }

    pub fn active_jobs_is_empty(&self) -> bool { self.active_jobs.is_empty() }

    /// Patch 37.63: Filter + Search bar (shared giữa USER & WORKER)
    /// Patch 37.63.33: input có fixed height 30px khớp với các nút bên cạnh.
    pub fn ui_filter_search(&mut self, ui: &mut egui::Ui) {
        // Patch 37.63.35: dùng egui::Frame wrap TextEdit để control bg + border + padding
        // thủ công → placeholder text CHẮC CHẮN căn giữa dọc (trước đây .vertical_align
        // không đủ vì TextEdit tự add padding 4px không đối xứng với desired_rows=1).
        egui::Frame::none()
            .fill(ui.style().visuals.extreme_bg_color)
            .stroke(ui.style().visuals.widgets.inactive.bg_stroke)
            .rounding(4.0_f32)
            .inner_margin(egui::Margin::symmetric(8.0_f32, 6.0_f32))
            .show(ui, |ui| {
                ui.set_min_size(egui::vec2(204.0_f32, 18.0_f32));
                ui.add(
                    egui::TextEdit::singleline(&mut self.search_query)
                        .hint_text("🔍 Tìm invoice / folder...")
                        .desired_width(204.0_f32)
                        .frame(false)
                        .vertical_align(egui::Align::Center),
                );
            });
        ui.separator();
        let active_count = self.filter_flow.is_some() as usize
                         + self.filter_status.is_some() as usize;
        let label = if active_count > 0 {
            format!("🔧 Filter ●{}", active_count)
        } else {
            "🔧 Filter".to_string()
        };
        let mut btn_text = egui::RichText::new(label);
        if active_count > 0 {
            btn_text = btn_text.color(Color32::from_rgb(90, 160, 240)).strong();
        }
        ui.menu_button(btn_text, |ui| {
            ui.set_min_width(220.0);
            let flow_label = match self.filter_flow {
                None => "Tất cả".to_string(),
                Some(FlowType::Export) => "📤 Xuất khẩu".to_string(),
                Some(FlowType::Import) => "📥 Nhập khẩu".to_string(),
            };
            ui.menu_button(format!("Theo Loại: {}", flow_label), |ui| {
                if ui.selectable_label(self.filter_flow.is_none(), "Tất cả").clicked() {
                    self.filter_flow = None; ui.close_menu();
                }
                if ui.selectable_label(self.filter_flow == Some(FlowType::Export),
                    "📤 Xuất khẩu").clicked() {
                    self.filter_flow = Some(FlowType::Export); ui.close_menu();
                }
                if ui.selectable_label(self.filter_flow == Some(FlowType::Import),
                    "📥 Nhập khẩu").clicked() {
                    self.filter_flow = Some(FlowType::Import); ui.close_menu();
                }
            });
            let status_label = match self.filter_status {
                None => "Tất cả".to_string(),
                Some(s) => s.label_vi().to_string(),
            };
            ui.menu_button(format!("Theo Trạng thái: {}", status_label), |ui| {
                if ui.selectable_label(self.filter_status.is_none(), "Tất cả").clicked() {
                    self.filter_status = None; ui.close_menu();
                }
                for s in [
                    InvoiceStatus::Uploaded, InvoiceStatus::Queued,
                    InvoiceStatus::AiProcessing, InvoiceStatus::Ready,
                    InvoiceStatus::Warning,
                    InvoiceStatus::EcusProcessing, InvoiceStatus::Done,
                    InvoiceStatus::Error,
                ] {
                    if ui.selectable_label(self.filter_status == Some(s),
                        s.label_vi()).clicked() {
                        self.filter_status = Some(s); ui.close_menu();
                    }
                }
            });
            if active_count > 0 {
                ui.separator();
                if ui.button("🔄 Reset filter").clicked() {
                    self.filter_flow = None;
                    self.filter_status = None;
                    ui.close_menu();
                }
            }
        });
    }

    /// Patch 37.63.19: USER click badge folder → mở dialog JSON AI data.
    /// Spawn thread fetch ngầm (không block UI), kết quả gửi qua mpsc channel.
    pub fn open_ai_data_dialog(&mut self, invoice_no: &str, folder_name: &str) {
        let Some(auth) = self.auth.clone() else { return; };
        self.ai_data_dialog = Some(AiDataDialog {
            invoice_no: invoice_no.to_string(),
            folder_name: folder_name.to_string(),
            state: AiDataState::Loading,
        });
        let (tx, rx) = std::sync::mpsc::channel();
        self.ai_data_rx = Some(rx);
        let inv_no = invoice_no.to_string();
        std::thread::spawn(move || {
            let r = (|| -> Result<serde_json::Value, String> {
                let api = crate::api_client::ApiClient::new()
                    .map_err(|e| format!("API init: {}", e))?;
                api.set_token(Some(auth.token.clone()));
                api.get_my_invoice_ai_data(&inv_no).map_err(|e| e.to_string())
            })();
            let _ = tx.send((inv_no, r));
        });
    }

    /// Drain ai_data result nếu có sẵn — gọi từ update loop.
    pub fn drain_ai_data_result(&mut self) {
        let Some(rx) = self.ai_data_rx.as_ref() else { return; };
        while let Ok((no, res)) = rx.try_recv() {
            if let Some(dlg) = self.ai_data_dialog.as_mut() {
                if dlg.invoice_no == no {
                    dlg.state = match res {
                        Ok(v) => AiDataState::Loaded(v),
                        Err(e) => AiDataState::Failed(e),
                    };
                }
            }
        }
    }

    /// Patch 37.63: mở modal Đối chiếu.
    pub fn open_reconcile(&mut self, id: i64, invoice_no: &str) {
        let Some(auth) = self.auth.clone() else { return; };
        self.reconcile_state = Some(ReconcileDialog {
            invoice_id: id,
            invoice_no: invoice_no.to_string(),
            model: None, loading: true, error: None,
            selected_key: None, cur_doc: None, cur_page: 0,
            page_tex: std::collections::HashMap::new(),
            pending: std::collections::HashSet::new(),
            hi: None, scroll_once: false, zoom: 1.25, rot: 0,
            reset_scroll: true,
            draft_mode: false, draft_flow: String::new(),
            tk_page_idx: 0, tk_page_tops: Vec::new(),
            tk_target_off: None, tk_scroll_accum: 0.0, tk_anim_off: 0.0, tk_gesture_active: false,
        });
        let (tx, rx) = std::sync::mpsc::channel();
        self.reconcile_tx = Some(tx.clone());
        self.reconcile_rx = Some(rx);
        let inv = invoice_no.to_string();
        std::thread::spawn(move || {
            let r = (|| -> std::result::Result<crate::models::ReconcileModel, String> {
                let api = crate::api_client::ApiClient::new().map_err(|e| e.to_string())?;
                api.set_token(Some(auth.token.clone()));
                api.get_reconcile(&inv).map_err(|e| e.to_string())
            })();
            let _ = tx.send(ReconcileMsg::Model(r));
        });
    }

    /// Phase #15: Đối chiếu TỜ KHAI NHÁP — pane trái = bảng .xlsx (ToKhaiHQ...), pane phải
    /// = PDF nguồn (invoice [+ awb + tbhđ nếu NK]). Lấy PDF nguồn qua get_reconcile như cũ;
    /// file .xlsx lấy từ Desktop/NHAP|XUAT/<no>/ (nếu chưa có thì tải từ server về).
    pub fn open_reconcile_draft(&mut self, id: i64, invoice_no: &str, flow: crate::models::FlowType) {
        let Some(auth) = self.auth.clone() else { return; };
        let flow_s = flow.as_str().to_string();
        self.reconcile_state = Some(ReconcileDialog {
            invoice_id: id,
            invoice_no: invoice_no.to_string(),
            model: None, loading: true, error: None,
            selected_key: None, cur_doc: None, cur_page: 0,
            page_tex: std::collections::HashMap::new(),
            pending: std::collections::HashSet::new(),
            hi: None, scroll_once: false, zoom: 1.25, rot: 0,
            reset_scroll: true,
            draft_mode: true, draft_flow: flow_s,
            tk_page_idx: 0, tk_page_tops: Vec::new(),
            tk_target_off: None, tk_scroll_accum: 0.0, tk_anim_off: 0.0, tk_gesture_active: false,
        });
        let (tx, rx) = std::sync::mpsc::channel();
        self.reconcile_tx = Some(tx.clone());
        self.reconcile_rx = Some(rx);
        // 1 thread: model /draft (docs nguồn pane phải + field có tokhai_bbox + meta tờ khai).
        let inv = invoice_no.to_string();
        std::thread::spawn(move || {
            let r = (|| -> std::result::Result<crate::models::ReconcileModel, String> {
                let api = crate::api_client::ApiClient::new().map_err(|e| e.to_string())?;
                api.set_token(Some(auth.token.clone()));
                api.get_reconcile_draft(&inv).map_err(|e| e.to_string())
            })();
            let _ = tx.send(ReconcileMsg::Model(r));
        });
    }

    /// Phase: tìm invoice đủ điều kiện đối chiếu nháp (status=Done) LIỀN trước/sau `cur_id`
    /// trong danh sách ĐANG HIỂN THỊ (cùng thứ tự bảng). dir=-1 prev, +1 next. None nếu đã ở
    /// đầu/cuối hoặc chỉ có 1 (không wrap để tránh nhảy bất ngờ). Dùng cho phím ← / → trong modal.
    pub fn reconcile_draft_neighbor(
        &self,
        cur_id: i64,
        dir: i32,
    ) -> Option<(i64, String, crate::models::FlowType)> {
        let rows: Vec<crate::models::InvoiceRow> = self
            .filtered_rows_cloned()
            .into_iter()
            .filter(|r| r.status == crate::models::InvoiceStatus::Done)
            .collect();
        let cur = rows.iter().position(|r| r.id == cur_id)?;
        let target = cur as i32 + dir;
        if target < 0 || target >= rows.len() as i32 {
            return None;
        }
        let r = &rows[target as usize];
        Some((r.id, r.invoice_no.clone(), r.flow))
    }

    /// Phase #22: USER đánh dấu kết quả đối chiếu tờ khai nháp → lưu DB + cập nhật UI.
    pub fn action_mark_tokhai_reconcile(&mut self, invoice_no: &str, status: Option<&str>) {
        let Some(auth) = self.auth.clone() else { return; };
        // Cập nhật ngay model đang mở + row để UI phản hồi tức thì.
        if let Some(dlg) = self.reconcile_state.as_mut() {
            if let Some(m) = dlg.model.as_mut() {
                m.tokhai_reconcile_status = status.map(|s| s.to_string());
            }
        }
        for r in self.server_invoices.iter_mut() {
            if r.invoice_no == invoice_no {
                r.tokhai_reconcile_status = status.map(|s| s.to_string());
            }
        }
        let inv = invoice_no.to_string();
        let st = status.map(|s| s.to_string());
        std::thread::spawn(move || {
            if let Ok(api) = crate::api_client::ApiClient::new() {
                api.set_token(Some(auth.token));
                if let Err(e) = api.mark_tokhai_reconcile(&inv, st.as_deref()) {
                    tracing::warn!("mark_tokhai_reconcile fail: {}", e);
                }
            }
        });
    }

    /// Yêu cầu tải ảnh 1 trang chứng từ (nếu chưa cache / chưa đang fetch).
    pub fn request_reconcile_page(&mut self, doc: &str, page: i32) {
        let Some(auth) = self.auth.clone() else { return; };
        let Some(tx) = self.reconcile_tx.clone() else { return; };
        let key = (doc.to_string(), page);
        let inv;
        {
            let Some(dlg) = self.reconcile_state.as_mut() else { return; };
            if dlg.page_tex.contains_key(&key) || dlg.pending.contains(&key) { return; }
            dlg.pending.insert(key.clone());
            inv = dlg.invoice_no.clone();
        }
        let doc_s = doc.to_string();
        std::thread::spawn(move || {
            let r = (|| -> std::result::Result<Vec<u8>, String> {
                let api = crate::api_client::ApiClient::new().map_err(|e| e.to_string())?;
                api.set_token(Some(auth.token.clone()));
                api.get_reconcile_page(&inv, &doc_s, page).map_err(|e| e.to_string())
            })();
            let _ = tx.send(ReconcileMsg::Page { doc: doc_s, page, bytes: r });
        });
    }

    /// Drain kết quả async modal Đối chiếu — gọi từ update loop (có ctx để nạp texture).
    pub fn drain_reconcile_result(&mut self, ctx: &egui::Context) {
        let msgs: Vec<ReconcileMsg> = match self.reconcile_rx.as_ref() {
            Some(rx) => { let mut v = Vec::new(); while let Ok(m) = rx.try_recv() { v.push(m); } v }
            None => return,
        };
        if msgs.is_empty() { return; }
        let Some(dlg) = self.reconcile_state.as_mut() else { return; };
        for m in msgs {
            match m {
                ReconcileMsg::Model(r) => {
                    dlg.loading = false;
                    match r {
                        Ok(model) => dlg.model = Some(model),
                        Err(e) => dlg.error = Some(e),
                    }
                }
                ReconcileMsg::Page { doc, page, bytes } => {
                    let key = (doc.clone(), page);
                    dlg.pending.remove(&key);
                    if let Ok(b) = bytes {
                        if let Ok(img) = image::load_from_memory(&b) {
                            let rgba = img.to_rgba8();
                            let (w, h) = (rgba.width() as usize, rgba.height() as usize);
                            let ci = egui::ColorImage::from_rgba_unmultiplied([w, h], rgba.as_raw());
                            let tex = ctx.load_texture(
                                format!("recon-{}-{}", doc, page), ci, egui::TextureOptions::LINEAR);
                            dlg.page_tex.insert(key, tex);
                            ctx.request_repaint();
                        }
                    }
                }
            }
        }
    }

    /// Patch 37.63 → 37.63.35: user click Bắt đầu → mở popup cấu hình delay + start_min.
    /// Patch 37.63.44: Trigger wave ECUS tiếp theo nếu có invoice ready chưa xử lý.
    /// Được gọi từ BatchDoneSyncHint (AI batch done) + PipelineFinished (ECUS wave done).
    ///
    /// Return true nếu đã gửi 1 wave; false nếu không có ready hoặc session finalized.
    /// Nếu KHÔNG còn ready VÀ tất cả session.ids đã final (Done/Error/Warning) → finalize +
    /// gửi WorkerCmd::NotifyEcusBatchDone.
    fn trigger_next_ecus_wave(&mut self) {
        // Chỉ WORKER role dùng session cho ECUS
        if self.ui_role != UiRole::Worker { return; }
        let Some(session) = self.current_session.as_mut() else { return; };
        if session.ecus_running { return; }  // đang chạy wave, chờ
        if session.notified_owner { return; } // đã finalize

        // Tìm ready IDs chưa processed trong session (giữ nguyên thứ tự group: Export trước)
        let mut ready: Vec<(i64, u8)> = session.ids.iter()
            .filter(|id| !session.processed_ids.contains(id))
            .filter_map(|id| {
                self.rows_all.iter().find(|r| r.id == *id).and_then(|r| {
                    // AI xong (xlsx sẵn) là chạy ECUS được — không chờ OCR.
                    if r.status.is_ready_to_create() {
                        let rank = if r.flow == FlowType::Export { 0u8 } else { 1u8 };
                        Some((*id, rank))
                    } else { None }
                })
            })
            .collect();
        ready.sort_by_key(|(_, r)| *r);
        let wave_ids: Vec<i64> = ready.into_iter().map(|(id, _)| id).collect();

        if !wave_ids.is_empty() {
            // Mark processed TRƯỚC khi gửi (dedup đảm bảo không fire lại)
            for id in &wave_ids { session.processed_ids.insert(*id); }
            session.ecus_running = true;
            self.push_log(LogLevel::Success, format!(
                "▶ Wave ECUS: {} invoice (sort Export→Import)", wave_ids.len()));
            self.worker.stopped.store(false, std::sync::atomic::Ordering::SeqCst);
            let _ = self.worker.cmd_tx.send(WorkerCmd::DownloadAndRunEcus(wave_ids));
            return;
        }

        // Không có wave mới → check tất cả session.ids đã final chưa
        let final_count = session.ids.iter().filter(|id| {
            self.rows_all.iter().find(|r| r.id == **id).map(|r| matches!(r.status,
                InvoiceStatus::Done | InvoiceStatus::Error | InvoiceStatus::Warning))
                .unwrap_or(false)
        }).count();
        let total = session.ids.len();

        if final_count == total {
            // JOB hoàn toàn xong — finalize + notify
            let total_ms = session.started_at.elapsed().as_millis() as i64;
            let session_ids = session.ids.clone();
            let mut success_count = 0i32;
            let mut failed_count = 0i32;
            let mut first_err_no: Option<String> = None;
            let mut first_err_msg: Option<String> = None;
            for id in &session_ids {
                if let Some(r) = self.rows_all.iter().find(|r| r.id == *id) {
                    match r.status {
                        InvoiceStatus::Done => success_count += 1,
                        InvoiceStatus::Error => {
                            failed_count += 1;
                            if first_err_no.is_none() {
                                first_err_no = Some(r.invoice_no.clone());
                                first_err_msg = r.error_message.clone();
                            }
                        }
                        _ => {}
                    }
                }
            }
            session.notified_owner = true;
            session.finished_at = Some(std::time::Instant::now());
            // Patch 37.63.62 (Phase #18): JOB kết thúc thực sự (notified_owner) →
            // clean temp folder tokhai_tool_sanitized_xlsx. Xóa VĨNH VIỄN,
            // không confirm. Log số file đã xóa qua tracing.
            let n_cleaned = crate::automation::xlsx_sanitize::clean_sanitized_folder();
            if n_cleaned > 0 {
                self.push_log(LogLevel::Info, format!(
                    "🧹 Dọn {} file sanitized tạm (JOB done)", n_cleaned));
            }
            // owner_id: scope rộng có thể 1 batch nhiều owner — dùng auth hiện tại (WORKER
            // tự tạo job cho mình, hoặc nếu scheduler thì invoice có nhiều owner thì cần
            // group riêng). Hiện tại chỉ send cho owner của invoice đầu tiên — backend
            // tự broadcast tới owner có invoice_no khớp qua logic `sendToAll`.
            // Đúng hơn: worker đã có fn notify_owners_ecus_batch_done group theo owner.
            // Reuse bằng cách KHÔNG tự compute stats ở đây, mà delegate: gửi 1
            // cmd đơn giản rồi worker.rs làm phần group+notify.
            let owner_id = self.auth.as_ref().map(|a| a.user.id).unwrap_or(0);
            self.push_log(LogLevel::Success, format!(
                "🏁 JOB hoàn tất: {} thành công, {} lỗi · tổng {}ms",
                success_count, failed_count, total_ms));
            let _ = self.worker.cmd_tx.send(WorkerCmd::NotifyEcusBatchDone {
                owner_id, success_count, failed_count,
                first_error_invoice_no: first_err_no,
                first_error_message: first_err_msg,
                total_ms,
            });
        } else {
            // Còn invoice AI chưa xong — chờ BatchDoneSyncHint tiếp theo
            let waiting = total - final_count;
            self.push_log(LogLevel::Info, format!(
                "⏳ Chờ {}/{} invoice còn lại (AI chưa xong hoặc ECUS pending)",
                waiting, total));
        }
    }

    pub fn action_scheduler_start(&mut self) {
        self.scheduler_setup_dialog = Some(("30".to_string(), "0".to_string(), None));
    }

    /// Patch 37.63.35: popup confirm → validate + gửi command với params.
    pub fn action_scheduler_start_confirmed(&mut self, delay_min: u32, start_min: u32) {
        let _ = self.worker.cmd_tx.send(WorkerCmd::SchedulerStart { delay_min, start_min });
        self.scheduler_setup_dialog = None;
        self.push_log(LogLevel::Success, format!(
            "▶ Scheduler bắt đầu — quét mỗi {} phút, mốc phút {}",
            delay_min, start_min
        ));
    }

    // ═══════════ HANDOFF v5 (M1 — R-M1-2): upload master data ═══════════
    /// Bắt đầu upload file master (đã chọn trong modal) với loại md_type ("nhap"|"xuat").
    /// Chạy trên thread riêng; kết quả về qua master_modal.rx.
    pub fn start_master_upload(&mut self, md_type: &str) {
        let Some(path) = self.master_modal.picked.clone() else { return; };
        let Some(auth) = self.auth.clone() else {
            self.master_modal.result = Some(Err("Chưa đăng nhập".into()));
            return;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        self.master_modal.rx = Some(rx);
        self.master_modal.busy = true;
        self.master_modal.result = None;
        let md_type = md_type.to_string();
        std::thread::spawn(move || {
            let r = (|| -> Result<String, String> {
                let api = crate::api_client::ApiClient::new().map_err(|e| e.to_string())?;
                api.set_token(Some(auth.token.clone()));
                let res = api.upload_master_data(&md_type, &path).map_err(|e| e.to_string())?;
                let mut s = format!("Đã thêm {}, cập nhật {}, lỗi {}",
                    res.inserted, res.updated, res.errors.len());
                if !res.errors.is_empty() {
                    s.push_str("\n\nChi tiết lỗi (tối đa 20):\n");
                    for e in res.errors.iter().take(20) {
                        s.push('•'); s.push(' '); s.push_str(e); s.push('\n');
                    }
                }
                Ok(s)
            })();
            let _ = tx.send(r);
        });
    }

    // ═══════════ HANDOFF v5 (M4 — R-M4-4/R-M4-7): tạo / ngưng tờ khai ═══════════
    /// USER bấm "Tạo tờ khai" cho các invoice đã tick.
    pub fn action_user_create_tokhai(&mut self) {
        let Some(auth) = self.auth.clone() else { return; };
        let sel = self.selected_user_delete.clone();
        if sel.is_empty() {
            self.flash("Chưa chọn invoice nào để tạo tờ khai", Color32::from_rgb(230, 150, 60));
            return;
        }
        // CHỈ gửi invoice đã xử lý xong data (Ready). Tick ids → invoice_nos (lọc Ready)
        // → backend ids (từ server_invoices; local id ≠ backend id).
        let rows = self.display_rows();
        let sel_nos: std::collections::HashSet<String> = rows.iter()
            .filter(|r| sel.contains(&r.id) && r.status.is_ready_to_create())
            .map(|r| r.invoice_no.clone()).filter(|s| !s.is_empty()).collect();
        if sel_nos.is_empty() {
            self.flash("Chỉ tạo được tờ khai cho invoice đã trích xuất xong (có xlsx)",
                       Color32::from_rgb(230, 150, 60));
            return;
        }
        let ids: Vec<i64> = self.server_invoices.iter()
            .filter(|r| sel_nos.contains(&r.invoice_no))
            .map(|r| r.id).collect();
        if ids.is_empty() {
            self.push_log(LogLevel::Warn, "⚠ Không map được invoice với server — thử đồng bộ lại rồi tạo");
            return;
        }
        let api = match crate::api_client::ApiClient::new() {
            Ok(a) => a,
            Err(e) => { self.push_log(LogLevel::Error, format!("ApiClient init fail: {}", e)); return; }
        };
        api.set_token(Some(auth.token));
        // Phase #13: pre-check WORKER đã cấu hình folder export tờ khai chưa.
        // Chưa cấu hình → popup, KHÔNG gửi tạo. Lỗi network khi check → cho qua
        // (không chặn vì check lỗi), create sẽ tự báo lỗi nếu có.
        match api.user_worker_config_status() {
            Ok(false) => {
                self.worker_not_configured_popup = true;
                self.push_log(LogLevel::Warn,
                    "⚠ WORKER chưa cấu hình folder tờ khai — không thể tạo");
                return;
            }
            Ok(true) => {}
            Err(e) => {
                tracing::warn!("check worker config status fail (bỏ qua, vẫn tạo): {}", e);
            }
        }
        match api.create_tokhai(&ids) {
            Ok(res) => {
                self.user_job_active = res.queued > 0;
                let mut msg = format!("✅ Đã gửi {} tờ khai cho worker", res.queued);
                if !res.skipped.is_empty() {
                    msg.push_str(&format!(" · bỏ qua {} thiếu dữ liệu", res.skipped.len()));
                    for s in res.skipped.iter().take(10) {
                        self.push_log(LogLevel::Warn,
                            format!("⏭ Bỏ qua {}: {}", s.invoice_no, s.reason));
                    }
                }
                self.push_log(LogLevel::Success, msg.clone());
                self.flash(msg, Color32::from_rgb(90, 180, 110));
                self.selected_user_delete.clear();
                self.user_last_click_idx = None;
                self.sync_user_state_once();
            }
            Err(e) => {
                self.push_log(LogLevel::Error, format!("Tạo tờ khai lỗi: {}", e));
                self.flash(format!("Lỗi tạo tờ khai: {}", e), Color32::from_rgb(220, 90, 90));
            }
        }
    }

    /// USER chọn invoice LỖI → bấm "Xử lý lại": backend reset error→ready rồi gửi lại worker.
    pub fn action_user_reprocess_errors(&mut self) {
        let Some(auth) = self.auth.clone() else { return; };
        let sel = self.selected_user_delete.clone();
        let rows = self.display_rows();
        let sel_nos: std::collections::HashSet<String> = rows.iter()
            .filter(|r| sel.contains(&r.id) && r.status == InvoiceStatus::Error)
            .map(|r| r.invoice_no.clone()).filter(|s| !s.is_empty()).collect();
        if sel_nos.is_empty() {
            self.flash("Chọn invoice đang LỖI để xử lý lại", Color32::from_rgb(230, 150, 60));
            return;
        }
        let ids: Vec<i64> = self.server_invoices.iter()
            .filter(|r| sel_nos.contains(&r.invoice_no))
            .map(|r| r.id).collect();
        if ids.is_empty() {
            self.push_log(LogLevel::Warn, "⚠ Không map được invoice với server — đồng bộ lại rồi thử");
            return;
        }
        let api = match crate::api_client::ApiClient::new() {
            Ok(a) => a,
            Err(e) => { self.push_log(LogLevel::Error, format!("ApiClient init fail: {}", e)); return; }
        };
        api.set_token(Some(auth.token));
        match api.reprocess_tokhai(&ids) {
            Ok(res) => {
                self.user_job_active = res.queued > 0;
                let mut msg = format!("🔄 Đã gửi xử lý lại {} tờ khai", res.queued);
                if !res.skipped.is_empty() {
                    msg.push_str(&format!(" · bỏ qua {}", res.skipped.len()));
                    for s in res.skipped.iter().take(10) {
                        self.push_log(LogLevel::Warn, format!("⏭ Bỏ qua {}: {}", s.invoice_no, s.reason));
                    }
                }
                self.push_log(LogLevel::Success, msg.clone());
                self.flash(msg, Color32::from_rgb(90, 180, 110));
                self.selected_user_delete.clear();
                self.user_last_click_idx = None;
                self.sync_user_state_once();
            }
            Err(e) => {
                self.push_log(LogLevel::Error, format!("Xử lý lại lỗi: {}", e));
                self.flash(format!("Lỗi xử lý lại: {}", e), Color32::from_rgb(220, 90, 90));
            }
        }
    }

    /// USER bấm "Ngưng" — ngưng JOB (tick rỗng = ngưng toàn bộ của user).
    pub fn action_user_stop_tokhai(&mut self) {
        let Some(auth) = self.auth.clone() else { return; };
        let sel = self.selected_user_delete.clone();
        let nos: Vec<String> = if sel.is_empty() {
            Vec::new() // [] = ngưng toàn bộ
        } else {
            let rows = self.display_rows();
            rows.iter().filter(|r| sel.contains(&r.id))
                .map(|r| r.invoice_no.clone()).filter(|s| !s.is_empty()).collect()
        };
        let api = match crate::api_client::ApiClient::new() {
            Ok(a) => a,
            Err(e) => { self.push_log(LogLevel::Error, format!("ApiClient init fail: {}", e)); return; }
        };
        api.set_token(Some(auth.token));
        match api.stop_tokhai(&nos) {
            Ok(n) => {
                self.user_job_active = false;
                self.push_log(LogLevel::Warn, format!("⏹ Đã ngưng — rollback {} tờ về chờ làm", n));
                self.flash(format!("Đã ngưng, {} tờ về chờ làm", n), Color32::from_rgb(230, 160, 60));
                self.sync_user_state_once();
            }
            Err(e) => {
                self.push_log(LogLevel::Error, format!("Ngưng lỗi: {}", e));
                self.flash(format!("Lỗi ngưng: {}", e), Color32::from_rgb(220, 90, 90));
            }
        }
    }

    /// Patch 37.63.6: USER user bấm nút Xóa → open confirm popup.
    pub fn action_user_delete_prompt(&mut self) {
        if self.selected_user_delete.is_empty() {
            self.flash("Chưa chọn invoice nào", Color32::from_rgb(220, 160, 70));
            return;
        }
        let ids: Vec<i64> = self.selected_user_delete.iter().copied().collect();
        self.pending_user_delete = Some(ids);
    }

    /// Patch 37.63.14: User confirm → xóa qua backend bằng invoice_no.
    ///
    /// Flow:
    ///   1) Map selected IDs (local hoặc server) → invoice_no qua display_rows (merged list)
    ///   2) Gửi invoice_nos lên backend: xóa cả DB + folder storage trên server
    ///   3) Backend trả về:
    ///       - deleted_invoice_nos: xóa thành công → client xóa local
    ///       - not_found_invoice_nos: backend không có (local-only, chưa upload success)
    ///         → client CŨNG xóa local (coi như sạch)
    ///       - processing_invoice_nos: backend chặn → client GIỮ local, báo user chờ
    ///   4) Reload local rows + sync_user_state_once để refetch server list
    ///
    /// **KHÔNG đụng vào folder gốc trên máy USER**: file user drop vẫn nằm nguyên trên
    /// Desktop. Chỉ xóa:
    ///   - DB local (Mac SQLite)
    ///   - DB backend (EcusInvoiceEntity) + storage folder (server upload dir)
    pub fn action_user_delete_confirmed(&mut self) {
        let Some(ids) = self.pending_user_delete.take() else { return; };
        let Some(auth) = self.auth.clone() else { return; };
        if ids.is_empty() { return; }

        // Map ID → invoice_no qua display_rows (có thể là server row hoặc local row)
        let rows = self.display_rows();
        let selected_set: std::collections::HashSet<i64> = ids.iter().copied().collect();
        let invoice_nos: Vec<String> = rows.iter()
            .filter(|r| selected_set.contains(&r.id))
            .map(|r| r.invoice_no.clone())
            .filter(|s| !s.is_empty())
            .collect::<std::collections::HashSet<_>>()
            .into_iter().collect();

        if invoice_nos.is_empty() {
            self.push_log(LogLevel::Warn, "⚠ Không map được invoice_no từ selection — bỏ qua");
            return;
        }

        let api = match crate::api_client::ApiClient::new() {
            Ok(a) => a,
            Err(e) => {
                self.push_log(LogLevel::Error, format!("ApiClient init fail: {}", e));
                return;
            }
        };
        api.set_token(Some(auth.token));

        match api.delete_my_invoices_by_no(&invoice_nos) {
            Ok(res) => {
                // Xóa local: cả cái backend xóa + cái backend not_found (local-only)
                let mut to_delete_local: Vec<String> = Vec::new();
                to_delete_local.extend(res.deleted_invoice_nos.iter().cloned());
                to_delete_local.extend(res.not_found_invoice_nos.iter().cloned());
                let n_local = if !to_delete_local.is_empty() {
                    self.db.delete_by_invoice_nos(&to_delete_local).unwrap_or(0)
                } else { 0 };

                self.push_log(LogLevel::Success, format!(
                    "🗑 Server: xóa {} ∙ không có {} ∙ chặn {} | Local xóa {} rows",
                    res.deleted, res.not_found_invoice_nos.len(),
                    res.processing_blocked, n_local
                ));

                if res.processing_blocked > 0 {
                    self.push_log(LogLevel::Warn, format!(
                        "⚠ {} invoice đang xử lý — chưa xóa: {}",
                        res.processing_blocked,
                        res.processing_invoice_nos.join(", ")
                    ));
                    // Patch 37.63.15: MỞ POPUP LỚN liệt kê invoice bị chặn — user chờ xong rồi thử lại.
                    self.processing_blocked_popup = Some(res.processing_invoice_nos.clone());
                } else {
                    self.flash(format!("Đã xóa {} invoice",
                        res.deleted + res.not_found_invoice_nos.len()),
                        Color32::from_rgb(90, 180, 110));
                }

                self.selected_user_delete.clear();
                self.user_last_click_idx = None;
                self.reload_rows();
                // Refetch server list để UI đồng bộ
                self.sync_user_state_once();
            }
            Err(e) => {
                self.push_log(LogLevel::Error, format!("Xóa thất bại: {}", e));
                self.flash(format!("Lỗi xóa: {}", e), Color32::from_rgb(220, 90, 90));
            }
        }
    }

    /// Patch 37.63.6: Toggle 1 invoice trong selection. Nếu `shift_held` + có anchor → range select.
    pub fn user_toggle_select(&mut self, idx: usize, id: i64, shift_held: bool) {
        if shift_held {
            if let Some(anchor) = self.user_last_click_idx {
                let (lo, hi) = if anchor <= idx { (anchor, idx) } else { (idx, anchor) };
                let rows = self.filtered_rows_cloned();
                for (i, r) in rows.iter().enumerate() {
                    if i >= lo && i <= hi {
                        self.selected_user_delete.insert(r.id);
                    }
                }
                return;
            }
        }
        if self.selected_user_delete.contains(&id) {
            self.selected_user_delete.remove(&id);
        } else {
            self.selected_user_delete.insert(id);
        }
        self.user_last_click_idx = Some(idx);
    }

    /// Patch 37.63.6: tick/untick all trong filtered rows.
    pub fn user_toggle_select_all(&mut self, select: bool) {
        let rows = self.filtered_rows_cloned();
        if select {
            for r in &rows { self.selected_user_delete.insert(r.id); }
        } else {
            for r in &rows { self.selected_user_delete.remove(&r.id); }
        }
    }

    /// Patch 37.63: user click Stop.
    pub fn action_scheduler_stop(&mut self) {
        let _ = self.worker.cmd_tx.send(WorkerCmd::SchedulerStop);
        self.scheduler_state = WorkerScheduler::Idle;
        self.push_log(LogLevel::Warn, "⏹ Scheduler WORKER: STOP");
    }

    /// Patch 37.63.11: Public accessors cho app_user / app_worker modules.
    pub fn auth_clone_ref(&self) -> Option<crate::auth::AuthData> { self.auth.clone() }

    /// Patch 37.63.12: Set theme + APPLY visuals NGAY (trước đây chỉ set is_dark → bug
    /// panel không đổi màu vì ctx.visuals vẫn giữ cũ).
    pub fn set_theme_public(&mut self, ctx: &egui::Context, mode: ThemeMode) {
        self.theme_override = mode;
        let dark = match mode {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::System => matches!(dark_light::detect(), dark_light::Mode::Dark),
        };
        self.is_dark = dark;
        ctx.set_visuals(if dark { egui::Visuals::dark() } else { egui::Visuals::light() });
    }
    pub fn open_about_public(&mut self) { self.about_dialog = true; }
    pub fn action_logout_public(&mut self) {
        let _ = crate::auth::clear_auth();
        *self.worker.token_handle.write().unwrap() = None;
        self.auth = None;
        self.auth_screens = crate::auth_screens::AuthState::default();
        self.push_log(LogLevel::Info, "👋 Đã đăng xuất");
    }

    /// Patch 37.63.10: WORKER xóa invoice local (chỉ local SQLite, không đụng backend).
    /// Dùng để clean up các invoice kẹt từ phiên cũ (vd sau khi USER xóa backend
    /// nhưng WORKER vẫn còn trong local DB — những entry stale).
    pub fn action_worker_delete_local(&mut self) {
        if self.scheduler_state != WorkerScheduler::Idle {
            self.flash("Dừng scheduler trước khi xóa local",
                       Color32::from_rgb(220, 160, 70));
            return;
        }
        let ids: Vec<i64> = self.selected_worker_force.iter().copied().collect();
        if ids.is_empty() {
            self.flash("Chọn ít nhất 1 invoice", Color32::from_rgb(220, 160, 70));
            return;
        }
        self.push_log(LogLevel::Info, format!(
            "🗑 Xóa local {} invoice (không đụng backend)", ids.len()
        ));
        let _ = self.worker.cmd_tx.send(WorkerCmd::Delete(ids));
        self.selected_worker_force.clear();
    }

    /// Patch 37.63.1: WORKER user bấm "⚡ Force xử lý đã chọn".
    /// Chỉ hoạt động khi scheduler_state = Idle. Khi đang chạy (Running/Sleeping) → refuse.
    /// Force = xử lý ngay các invoice đã tick, không chờ mốc 30 phút.
    /// Reuse WorkerCmd::Process giống Admin flow: force=true + skip_ecus=false + start=Full.
    /// Patch 37.63.20: WORKER bấm "▶ Tạo tờ khai" cho invoice ở trạng thái Ready
    /// (AI đã trích xuất xong). Tool local chạy ECUS5 automation Windows.
    ///
    /// **Yêu cầu** (tạm thời, sẽ hoàn thiện ở phase sau):
    ///   - File gốc của invoice phải có TRÊN MÁY WORKER (folder_path trong local SQLite
    ///     phải trỏ tới nơi thật). Nếu folder_path = "backend://<inv_no>" placeholder →
    ///     tool báo lỗi và yêu cầu phase 21 (download file từ backend) implement.
    ///   - ECUS5 app đang chạy (visible, không minimize).
    ///
    /// Crash resume:
    ///   - Status DB chuyển `ready → ecus_processing` khi bắt đầu, `done` khi tạo xong
    ///     (có số tờ khai), hoặc `error` nếu lỗi.
    ///   - Tool khởi động lại → `db.mark_orphans_as_ready()` reset mọi `ecus_processing`
    ///     chưa complete thành `ready` → user bấm lại để tạo từ đầu.
    /// Patch 37.63.33: WORKER Reset các invoice đã chọn (thay Reset ALL).
    /// Backend xóa DB + file + broadcast WS invoice_deleted → USER tool tự clear local.
    pub fn action_worker_reset_selected(&mut self) {
        let Some(auth) = self.auth.clone() else { return; };
        let invoice_nos: Vec<String> = self.filtered_rows().iter()
            .filter(|r| self.selected_worker_force.contains(&r.id))
            .map(|r| r.invoice_no.clone())
            .collect::<std::collections::HashSet<_>>()
            .into_iter().collect();
        if invoice_nos.is_empty() {
            self.flash("Chưa chọn invoice nào", Color32::from_rgb(220, 160, 70));
            return;
        }
        let api = match crate::api_client::ApiClient::new() {
            Ok(a) => a, Err(_) => return,
        };
        api.set_token(Some(auth.token));
        match api.worker_delete_selected(&invoice_nos) {
            Ok(n) => {
                // Local SQLite xóa luôn (WS invoice_deleted cũng xóa nhưng self call cho nhanh)
                let _ = self.db.delete_by_invoice_nos(&invoice_nos);
                // Xóa temp folder cho mỗi invoice
                for no in &invoice_nos {
                    let p = std::env::temp_dir().join("tokhai_tool").join("ecus_dl").join(no);
                    if p.exists() { let _ = std::fs::remove_dir_all(&p); }
                }
                self.push_log(LogLevel::Success, format!("Đã xóa {} invoice", n));
                self.flash(format!("Đã xóa {} invoice", n), Color32::from_rgb(90, 180, 110));
                self.selected_worker_force.clear();
                self.reload_rows();
            }
            Err(e) => {
                self.push_log(LogLevel::Error, format!("Xóa lỗi: {}", e));
            }
        }
    }

    /// WORKER export master data cho ECUS5: gom hàng NHẬP/XUẤT của TẤT CẢ invoice đang có
    /// theo flow, khử trùng Mã SP → .xlsx, cho user chọn nơi lưu.
    pub fn action_worker_export_master(&mut self, flow: &str) {
        let Some(auth) = self.auth.clone() else { return; };
        let label = if flow.eq_ignore_ascii_case("IMPORT") { "NHẬP" } else { "XUẤT" };
        let api = match crate::api_client::ApiClient::new() {
            Ok(a) => a,
            Err(e) => { self.flash(format!("API lỗi: {}", e), Color32::from_rgb(220, 90, 90)); return; }
        };
        api.set_token(Some(auth.token));
        self.push_log(LogLevel::Info, format!("Đang export master hàng {}...", label));
        match api.worker_export_master(flow) {
            Ok(bytes) => {
                if bytes.is_empty() {
                    self.flash(format!("Không có dữ liệu hàng {} để export", label),
                        Color32::from_rgb(220, 160, 70));
                    return;
                }
                let default_name = if flow.eq_ignore_ascii_case("IMPORT") {
                    "MASTER HANG NHAP - ECUS5.xlsx"
                } else { "MASTER HANG XUAT - ECUS5.xlsx" };
                match rfd::FileDialog::new()
                    .set_file_name(default_name)
                    .add_filter("Excel", &["xlsx"])
                    .save_file()
                {
                    Some(path) => match std::fs::write(&path, &bytes) {
                        Ok(_) => {
                            self.push_log(LogLevel::Success,
                                format!("Đã export master hàng {} → {}", label, path.display()));
                            self.flash(format!("Đã export master hàng {}", label),
                                Color32::from_rgb(90, 180, 110));
                        }
                        Err(e) => self.flash(format!("Ghi file lỗi: {}", e),
                            Color32::from_rgb(220, 90, 90)),
                    },
                    None => { /* user hủy dialog */ }
                }
            }
            Err(e) => {
                self.push_log(LogLevel::Error, format!("Export master lỗi: {}", e));
                self.flash(format!("Export lỗi: {}", e), Color32::from_rgb(220, 90, 90));
            }
        }
    }

    /// Patch 37.63.27: WORKER bấm "Reset ALL" (dev-only) → xóa toàn bộ:
    ///  - Backend: invoice + batch + notification + storage folder
    ///  - Local WORKER SQLite: tất cả invoice
    ///  - Local WORKER temp folder tải file (tokhai_tool/ecus_dl)
    ///  - USER tool (qua WS invoice_deleted) tự clear local của mình
    pub fn action_worker_reset_all(&mut self) {
        let Some(auth) = self.auth.clone() else { return; };
        let api = match crate::api_client::ApiClient::new() {
            Ok(a) => a,
            Err(e) => {
                self.push_log(LogLevel::Error, format!("ApiClient init fail: {}", e));
                return;
            }
        };
        api.set_token(Some(auth.token));
        match api.worker_reset_all() {
            Ok((nv, nb, nn)) => {
                self.push_log(LogLevel::Success, format!(
                    "☢ Reset backend: {} invoice, {} batch, {} notification đã xóa",
                    nv, nb, nn
                ));
                // Xóa local SQLite
                let n_local = self.db.list_all_rows()
                    .map(|rows| {
                        let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
                        self.db.delete_many(&ids).unwrap_or(0)
                    })
                    .unwrap_or(0);
                self.push_log(LogLevel::Info, format!(
                    "🗑 Local WORKER xóa {} invoice", n_local));
                // Xóa temp folder tải file
                let temp_root = std::env::temp_dir().join("tokhai_tool").join("ecus_dl");
                if temp_root.exists() {
                    let _ = std::fs::remove_dir_all(&temp_root);
                    self.push_log(LogLevel::Info, format!(
                        "🗑 Xóa temp folder: {}", temp_root.display()));
                }
                self.selected_worker_force.clear();
                self.reload_rows();
                self.flash("Reset toàn bộ thành công", Color32::from_rgb(90, 180, 110));
            }
            Err(e) => {
                self.push_log(LogLevel::Error, format!("Reset fail: {}", e));
                self.flash(format!("Reset lỗi: {}", e), Color32::from_rgb(220, 90, 90));
            }
        }
    }

    pub fn action_worker_start_ecus(&mut self) {
        if self.scheduler_state != WorkerScheduler::Idle {
            self.flash("Dừng scheduler trước khi tạo tờ khai thủ công",
                       Color32::from_rgb(220, 160, 70));
            return;
        }
        // Patch 37.63.26: cho phép retry invoice Error (lỗi ECUS lần trước, có thể do
        // thiếu file xlsx đã fix ở phase 26). Pipeline sẽ reset status trong batch.
        let ids: Vec<i64> = self.filtered_rows().iter()
            .filter(|r| (r.status.is_ready_to_create() || r.status == InvoiceStatus::Error)
                && self.selected_worker_force.contains(&r.id))
            .map(|r| r.id).collect();
        if ids.is_empty() {
            self.flash("Không có invoice Sẵn sàng/Lỗi nào được chọn",
                       Color32::from_rgb(220, 160, 70));
            return;
        }
        // Reset status Error → Ready cho các invoice được retry
        for id in &ids {
            if let Ok(Some(inv)) = self.db.get_invoice(*id) {
                if inv.status == InvoiceStatus::Error {
                    let _ = self.db.set_status(*id, InvoiceStatus::Ready, None, None, None);
                }
            }
        }
        // Patch 37.63.23: Gửi DownloadAndRunEcus — worker thread sẽ tự download file
        // nào còn ở backend (folder_path = "backend://...") TRƯỚC khi chạy ECUS, rồi
        // self-enqueue Process. File đã prefetched trước đó thì skip download luôn.
        let n_need_dl = ids.iter().filter(|id| {
            self.db.get_invoice(**id).ok().flatten()
                .map(|r| r.folder_path.starts_with("backend://")).unwrap_or(false)
        }).count();
        self.push_log(LogLevel::Info, format!(
            "▶ Bắt đầu tạo tờ khai cho {} invoice ({} cần tải file về)",
            ids.len(), n_need_dl
        ));
        // Patch 37.63.29: mở popup tiến trình JOB (session modal) cho WORKER.
        // Reset stop flag + create session với skip_ecus=false (chạy ECUS full).
        self.worker.stopped.store(false, std::sync::atomic::Ordering::SeqCst);
        self.current_session = Some(JobSession::new(ids.clone(), false));
        self.pending_batch_accum = None; // Phase #16: reset JOB-merge counter
        let _ = self.worker.cmd_tx.send(WorkerCmd::DownloadAndRunEcus(ids));
        self.selected_worker_force.clear();
    }

    pub fn action_worker_force_process(&mut self) {
        if self.scheduler_state != WorkerScheduler::Idle {
            self.flash(
                "Không thể force khi scheduler đang chạy — bấm Stop trước",
                Color32::from_rgb(220, 160, 70),
            );
            return;
        }
        // Patch 37.63.18: map selected local IDs → invoice_nos (vì backend ID có thể
        // khác local ID sau upsert_from_backend). Gửi lên backend endpoint trigger
        // submit — backend sẽ tạo batch + chạy AI. WORKER KHÔNG chạy pipeline local
        // (vì không có file — file ở backend storage từ lúc USER upload).
        let targets: Vec<(i64, String)> = self.filtered_rows()
            .iter()
            .filter(|r| self.selected_worker_force.contains(&r.id)
                && r.status == InvoiceStatus::Uploaded)  // chỉ submit cái chưa xử lý
            .map(|r| (r.id, r.invoice_no.clone()))
            .collect();
        if targets.is_empty() {
            self.flash("Chọn ít nhất 1 invoice ở trạng thái 'Chờ xử lý'",
                       Color32::from_rgb(220, 160, 70));
            return;
        }
        let invoice_nos: Vec<String> = targets.iter().map(|(_, no)| no.clone())
            .collect::<std::collections::HashSet<_>>().into_iter().collect();
        // HANDOFF v5: cập nhật trạng thái LOCAL ngay → "Đang xử lý data" (optimistic UI),
        // backend sẽ đồng bộ lại khi AI xong (BatchDoneSyncHint).
        for (id, _) in &targets {
            let _ = self.db.set_status(*id, InvoiceStatus::AiProcessing,
                Some("ai_submit"), Some(20.0), None);
        }
        self.reload_rows();
        self.push_log(LogLevel::Info, format!(
            "⚡ WORKER Trích xuất data: yêu cầu backend xử lý {} invoice",
            invoice_nos.len()
        ));
        let _ = self.worker.cmd_tx.send(WorkerCmd::WorkerTriggerSubmit(invoice_nos));
        self.selected_worker_force.clear();
    }

    /// Patch 37.63: Fetch state + notifications 1 lần (lúc login hoặc startup).
    /// Gọi sync trên UI thread — chấp nhận delay ~1s vì chỉ 1 lần.
    pub fn sync_user_state_once(&mut self) {
        let Some(auth) = self.auth.clone() else { return; };
        // Patch 37.63 Phase B: cập nhật user_id_handle trong worker để WS filter
        *self.worker.user_id_handle.write().unwrap() = Some(auth.user.id);
        // Chỉ fetch cho USER (ADMIN/WORKER dùng flow khác)
        if self.ui_role != UiRole::User { return; }

        let api = match crate::api_client::ApiClient::new() {
            Ok(a) => a,
            Err(e) => {
                self.push_log(LogLevel::Warn, format!("ApiClient init fail: {}", e));
                return;
            }
        };
        api.set_token(Some(auth.token.clone()));

        // 1) Fetch notifications chưa đọc
        match api.get_notifications(true) {
            Ok(resp) => {
                let unread = resp.unread_count;
                // Patch 37.63.58 (Phase #14): giữ lại các LIVE noti (id=-1) đã
                // append từ WS event trước khi REPLACE với REST data, vì REST
                // data có thể dùng title cũ "AI đã trích xuất 0 hồ sơ" (backend
                // bug), còn live noti dùng title "✅ Hoàn tất N hồ sơ" (worker.rs
                // tự format với N đúng).
                let live_notifs: Vec<_> = self.pending_notifications.as_ref()
                    .map(|v| v.iter().filter(|n| n.id == -1).cloned().collect())
                    .unwrap_or_default();
                // Post-process REST items → fix "0 hồ sơ" + merge NK+XK cùng JOB
                let mut items = post_process_fetched_notifications(resp.items);
                // Prepend live notifs (mới hơn) để user thấy TRƯỚC REST.
                let mut combined = Vec::with_capacity(live_notifs.len() + items.len());
                combined.extend(live_notifs);
                combined.append(&mut items);
                // Dedup theo (title, created_at window 5s) để tránh khi live noti
                // + REST noti cùng JOB cùng xuất hiện.
                let combined = dedupe_adjacent_notifs(combined);
                self.pending_notifications = Some(combined);
                if unread > 0 {
                    self.notification_popup_open = true;
                    self.push_log(LogLevel::Info, format!(
                        "🔔 {} thông báo chưa đọc", unread
                    ));
                }
            }
            Err(e) => {
                self.push_log(LogLevel::Warn, format!(
                    "Fetch notifications fail: {}", e
                ));
            }
        }

        // 2) Fetch invoices → lưu vào server_invoices (USER UI render từ đây).
        match api.get_my_invoices() {
            Ok(list) => {
                tracing::debug!("USER sync: {} hồ sơ", list.len());
                // Patch 37.63.21: UPSERT LOCAL SQLite theo server rows.
                // Trước đây bug: local DB giữ status cũ (queued/ai_processing) khi tool
                // mở lại → mark_orphans_as_ready reset về uploaded → auto-upload lại →
                // backend overwrite entity + xóa aiDataJson. Giờ local = mirror server.
                // Patch 37.63.41: HARD RECONCILE — nếu invoice LOCAL không có trong
                // server response → xóa local. Fix bug: WORKER reset khi USER offline
                // → broadcast WS miss → USER login lại vẫn thấy invoice đã xóa.
                let server_nos: std::collections::HashSet<String> = list.iter()
                    .map(|s| s.invoice_no.clone()).collect();
                let local_nos: Vec<String> = self.db.list_all_invoice_nos()
                    .unwrap_or_default();
                let to_delete: Vec<String> = local_nos.into_iter()
                    .filter(|n| !server_nos.contains(n)).collect();
                if !to_delete.is_empty() {
                    let n = self.db.delete_by_invoice_nos(&to_delete).unwrap_or(0);
                    self.push_log(LogLevel::Info, format!(
                        "🗑 Sync reconcile: xóa {} invoice local không còn trên server", n));
                }

                for s in &list {
                    let carrier = s.carrier.as_deref().unwrap_or("N/A");
                    let _ = self.db.upsert_from_backend(
                        &s.invoice_no, &s.flow, &s.folder_name,
                        carrier, &s.status, s.has_ai_data,
                    );
                }
                self.server_invoices = list;
                self.reload_rows();
            }
            Err(e) => {
                self.push_log(LogLevel::Warn, format!(
                    "Fetch invoices fail: {}", e
                ));
            }
        }
        self.last_user_sync_at = Some(std::time::Instant::now());
    }

    /// Patch 37.63.13 → 37.63.15: WORKER fetch all backend invoices → upsert local SQLite.
    ///
    /// Gọi tại:
    ///   - Sau login (nếu role=WORKER)
    ///   - Startup khi restore session (sau khi token được validate OK)
    ///   - Mỗi khi nhận WS NewUpload event
    ///   - Polling mỗi 30s (fallback nếu WS miss)
    ///
    /// LOUD LOGGING: log mọi attempt + lý do skip để debug (Patch 37.63.15).
    pub fn sync_worker_state_once(&mut self) {
        self.last_worker_sync_at = Some(std::time::Instant::now());
        if self.ui_role != UiRole::Worker {
            tracing::debug!("sync_worker_state_once: skip (role={:?})", self.ui_role);
            return;
        }
        let Some(auth) = self.auth.clone() else {
            self.push_log(LogLevel::Warn,
                "⚠ WORKER sync skip: chưa đăng nhập (auth=None)");
            return;
        };
        let api = match crate::api_client::ApiClient::new() {
            Ok(a) => a, Err(e) => {
                self.push_log(LogLevel::Error, format!("WORKER sync: ApiClient init fail: {}", e));
                return;
            }
        };
        api.set_token(Some(auth.token.clone()));
        match api.worker_get_all_invoices() {
            Ok(list) => {
                let mut inserted = 0usize;
                let mut updated = 0usize;
                for row in &list {
                    let carrier = row.carrier.as_deref().unwrap_or("N/A");
                    match self.db.upsert_from_backend(
                        &row.invoice_no, &row.flow, &row.folder_name,
                        carrier, &row.status, row.has_ai_data,
                    ) {
                        Ok((i, u)) => { inserted += i; updated += u; }
                        Err(e) => tracing::warn!("upsert fail {}: {}", row.invoice_no, e),
                    }
                }
                if inserted > 0 || updated > 0 {
                    // Patch 37.63.33: chỉ log khi có invoice MỚI (updated là noise)
                    if inserted > 0 {
                        self.push_log(LogLevel::Success, format!(
                            "🆕 Đồng bộ {} invoice mới từ server", inserted
                        ));
                    } else {
                        tracing::debug!("worker sync: {} invoice cập nhật", updated);
                    }
                    self.reload_rows();
                    // Patch 37.63.23: ngay sau sync, nếu có invoice chưa có file local
                    // (folder_path = "backend://...") → tự động prefetch file (chỉ
                    // download, KHÔNG trigger ECUS). Khi user bấm "Tạo tờ khai" sau đó,
                    // file đã có sẵn → chạy nhanh.
                    if let Ok(need_dl) = self.db.invoices_needing_download() {
                        // Chỉ prefetch khi AI model ĐÃ trả data (has_ai_data=true). Khi AI chưa
                        // xong thì xlsx/tờ khai chưa tồn tại → tải sớm chỉ tổ WARN "chưa có xlsx"
                        // + tải thừa. Bỏ qua invoice mà sync hiện tại báo has_ai_data=false; khi
                        // AI xong, sync kế tiếp (has_ai_data=true) sẽ tải.
                        let not_ready: std::collections::HashSet<&str> = list.iter()
                            .filter(|r| !r.has_ai_data)
                            .map(|r| r.invoice_no.as_str())
                            .collect();
                        let need_dl: Vec<(i64, String)> = need_dl.into_iter()
                            .filter(|(_, no)| !not_ready.contains(no.as_str()))
                            .collect();
                        if !need_dl.is_empty() {
                            let dl_ids: Vec<i64> = need_dl.iter().map(|(id, _)| *id).collect();
                            self.push_log(LogLevel::Info, format!(
                                "⬇ Tự động tải file về máy cho {} invoice mới...", dl_ids.len()
                            ));
                            let _ = self.worker.cmd_tx.send(WorkerCmd::DownloadFiles(dl_ids));
                        }
                    }
                } else if list.is_empty() {
                    // Patch 37.63.15: luôn log để user biết sync CHẠY mà backend trống
                    self.push_log(LogLevel::Info,
                        "🔄 WORKER sync: backend chưa có invoice nào");
                } else {
                    tracing::debug!("worker sync: {} invoice, không có thay đổi", list.len());
                }
            }
            Err(e) => {
                self.push_log(LogLevel::Error, format!(
                    "❌ WORKER sync fail: {} (backend endpoint /api/worker/invoices/all)", e
                ));
            }
        }
    }

    // Patch 37.63.16: BỎ polling định kỳ. Sync chỉ chạy tại event:
    //   - new() (startup)
    //   - sau validate token (startup)
    //   - sau login thành công
    //   - khi nhận WS new_upload (USER upload success → broadcast tới WORKER)
    //   - khi nhận WS invoice_deleted (USER delete success → broadcast tới WORKER)
    // KHÔNG polling vì tốn request + ngrok quota. Tin vào WS.

    /// Patch 37.63.2: USER role — convert server_invoices → InvoiceRow để render chung.
    pub fn user_rows_from_server(&self) -> Vec<InvoiceRow> {
        self.server_invoices.iter().map(|s| {
            // Patch 37.63.32: data cũ (Phase 30 trước Phase 31 apply backend) lưu
            // so_to_khai vào error_message với prefix "so_to_khai=". Parse ra để
            // hiển thị đúng badge thay vì hiện trong cột Chi tiết/Lỗi.
            let (so_tk_from_field, err_cleaned) = match (&s.so_to_khai, &s.error_message) {
                (Some(stt), _) if !stt.is_empty() =>
                    (Some(stt.clone()), s.error_message.clone()),
                (_, Some(em)) if em.starts_with("so_to_khai=") =>
                    (Some(em.trim_start_matches("so_to_khai=").to_string()), None),
                _ => (s.so_to_khai.clone(), s.error_message.clone()),
            };
            InvoiceRow {
                id: s.id,
                flow: FlowType::from_str(&s.flow),
                invoice_no: s.invoice_no.clone(),
                folder_name: s.folder_name.clone(),
                carrier: s.carrier.as_deref().map(Carrier::from_str).unwrap_or(Carrier::Unknown),
                status: InvoiceStatus::from_str(&s.status),
                split_count: None,
                // Patch 37.63.7: forward progress từ WS update vào InvoiceRow để UI render
                current_step: s.current_step.clone(),
                progress_pct: s.progress_pct,
                error_message: err_cleaned,
                done_at: s.processed_at.clone(),
                pdf_path: String::new(),
                has_ai_data: s.has_ai_data,
                cross_warning: None,
                so_to_khai: so_tk_from_field,  // Patch 37.63.32
                tokhai_reconcile_status: s.tokhai_reconcile_status.clone(), // Phase #22
            }
        }).collect()
    }

    /// Patch 37.63.14: USER role — MERGE server + local-not-in-server, ưu tiên server
    /// khi trùng invoice_no.
    ///
    /// Lý do: USER làm việc dựa trên SERVER là nguồn chính (sau upload backend lưu để
    /// WORKER xử lý). Local SQLite chỉ là buffer tạm giữa lúc drop → upload chưa xong.
    /// Khi server đã có → ưu tiên hiển thị theo server (có status real từ AI/ECUS),
    /// local-only row chỉ hiện trong lúc upload đang chạy.
    ///
    /// Cho WORKER/ADMIN: vẫn render từ rows_all (local SQLite) như cũ, vì WORKER đã
    /// sync từ backend qua sync_worker_state_once (upsert_from_backend).
    pub fn display_rows(&self) -> Vec<InvoiceRow> {
        match self.ui_role {
            UiRole::User => {
                let server_rows = self.user_rows_from_server();
                if server_rows.is_empty() && self.rows_all.is_empty() {
                    return Vec::new();
                }
                let server_nos: std::collections::HashSet<String> = server_rows.iter()
                    .map(|r| r.invoice_no.clone()).collect();
                let mut merged: Vec<InvoiceRow> = Vec::with_capacity(
                    server_rows.len() + self.rows_all.len()
                );
                merged.extend(server_rows.into_iter());
                // Local rows chưa có trên server (đang upload hoặc upload fail)
                for r in self.rows_all.iter() {
                    if !server_nos.contains(&r.invoice_no) {
                        merged.push(r.clone());
                    }
                }
                merged
            }
            _ => self.rows_all.clone(),
        }
    }

    /// Patch 37.63: user bấm OK trên notification popup → mark-all-read + đóng popup.
    pub fn dismiss_notification_popup(&mut self) {
        self.notification_popup_open = false;
        self.pending_notifications = None;
        if let Some(auth) = self.auth.clone() {
            std::thread::spawn(move || {
                if let Ok(api) = crate::api_client::ApiClient::new() {
                    api.set_token(Some(auth.token));
                    let _ = api.mark_all_notifications_read();
                }
            });
        }
    }

    fn drain_messages(&mut self) {
        while let Ok(m) = self.worker.msg_rx.try_recv() {
            match m {
                WorkerMsg::InvoiceChanged(_) | WorkerMsg::AllChanged => self.reload_rows(),
                WorkerMsg::Log { level, message } => {
                    // Patch 37.63.17: filter log pipeline INTERNAL cho USER role — user
                    // không quan tâm Queued / Subscribe JOB / Batch upload… vì backend
                    // tự xử lý AI. Chỉ log những thứ user-facing (upload success / lỗi).
                    if self.ui_role == UiRole::User && is_internal_pipeline_log(&message) {
                        tracing::debug!("USER log (filtered): {}", message);
                    } else {
                        self.push_log(level, message);
                    }
                }
                WorkerMsg::ActiveJobsChanged(jobs) => {
                    let was_running = self.worker_state == WorkerState::Running;
                    self.worker_state = if jobs.is_empty() {
                        WorkerState::Idle
                    } else {
                        WorkerState::Running
                    };
                    self.active_jobs = jobs.clone();

                    // Patch 37.63.56 (Phase #12): Khi wave kết thúc (jobs rỗng) nhưng
                    // auto mode còn invoice pending (wave kế tiếp sắp trigger), restore
                    // overlay với placeholder "⏳ Chuyển wave..." để popup KHÔNG flash
                    // biến mất ở gap chuyển wave (user quan sát: tạo xong XK → chuyển NK
                    // thì popup tiến trình mất luôn dù vẫn đang chạy).
                    // Khi wave kế tiếp bắt đầu, worker sẽ overwrite overlay bằng dummy
                    // thật. Nếu không có wave kế → ActiveJobsChanged(empty) tới lần nữa
                    // sau trigger_next_ecus_wave kiểm tra hết → auto-stop clear sạch.
                    // Patch 37.63.58 (Phase #14): Mở rộng điều kiện Phase #12 — trước đây
                    // chỉ check auto_mode == Running nhưng WORKER role dùng SCHEDULER chứ
                    // không phải auto_mode → gap giữa wave XK → NK vẫn mất popup.
                    // Giờ: giữ placeholder nếu BẤT KỲ 1 trong các signal này đang live:
                    //   - auto_mode == Running (USER role)
                    //   - scheduler_state == Running (WORKER role, scheduler đang scan)
                    //   - current_session chưa notified_owner (JOB đang trong pipeline)
                    //   - session.ids còn invoice chưa final (Ready / processing)
                    let has_live_session = match self.current_session.as_ref() {
                        Some(s) => !s.notified_owner && s.finished_at.is_none(),
                        None => false,
                    };
                    let scheduler_running = matches!(self.scheduler_state,
                        WorkerScheduler::Running | WorkerScheduler::Sleeping { .. });
                    let auto_running = self.auto_mode == AutoMode::Running;
                    let in_wave_gap = jobs.is_empty()
                        && (auto_running || scheduler_running || has_live_session);
                    if in_wave_gap {
                        // Patch 37.63.59 (Phase #15): check pending bằng session.ids
                        // ƯU TIÊN hơn selected_ecus. Lý do: auto_tick ở app.rs
                        // (line ~2653) REMOVE invoices khỏi selected_ecus NGAY khi
                        // queue Process cmd. Giữa 2 wave, selected_ecus rỗng
                        // → has_pending_any = false → placeholder không hiện.
                        // Giải pháp: dùng session.ids (chưa bị xóa, còn đủ invoice
                        // NK + XK của JOB) làm nguồn pending authoritative.
                        let has_pending_any = self.rows_all.iter().any(|r| {
                            let is_live = r.has_ai_data
                                && r.cross_warning.is_none()
                                && !matches!(r.status,
                                    InvoiceStatus::Done | InvoiceStatus::Error);
                            // Nếu có session đang live → dùng session.ids
                            // (chứa tất cả invoice NK+XK của JOB hiện tại,
                            //  không bị clear giữa wave)
                            if let Some(s) = self.current_session.as_ref() {
                                s.ids.contains(&r.id) && is_live
                            } else if auto_running {
                                // Fallback: nếu không có session nhưng auto đang chạy
                                self.selected_ecus.contains(&r.id) && is_live
                            } else {
                                is_live
                            }
                        });
                        if has_pending_any {
                            use crate::models::{ActiveJob, JobStage};
                            let placeholder = ActiveJob {
                                invoice_no: String::new(),
                                stage: JobStage::EcusAutomation,
                                progress_pct: None,
                                message: Some("⏳ Chuyển wave kế tiếp...".into()),
                            };
                            self.overlay.lock().active_jobs = vec![placeholder.clone()];
                            // Keep worker_state = Running để UI không chuyển sang Idle giữa wave
                            self.worker_state = WorkerState::Running;
                            self.active_jobs = vec![placeholder];
                        }
                    }
                    // Khi worker chuyển từ Running → Idle
                    if was_running && self.worker_state == WorkerState::Idle {
                        // Patch 37.63.61 (Phase #17): CHỈ set finished_at khi TẤT CẢ
                        // invoice của JOB đã final (Done/Error/Warning). Trước đây set
                        // mỗi lần worker Idle giữa wave → UI show modal "JOB hoàn tất"
                        // SỚM với stats 4/7, rồi tool mở lại ECUS5 làm tiếp wave XK →
                        // user nhìn thấy JOB "xong" giả. Giờ: chỉ final khi hết wave.
                        if let Some(s_ids) = self.current_session.as_ref()
                            .map(|s| s.ids.clone())
                        {
                            let all_final = s_ids.iter().all(|id| {
                                self.rows_all.iter().find(|r| r.id == *id)
                                    .map(|r| matches!(r.status,
                                        InvoiceStatus::Done
                                        | InvoiceStatus::Error
                                        | InvoiceStatus::Warning))
                                    .unwrap_or(false)
                            });
                            if all_final {
                                if let Some(s) = self.current_session.as_mut() {
                                    if !s.skip_ecus && s.finished_at.is_none() {
                                        s.finished_at = Some(std::time::Instant::now());
                                    }
                                }
                            } else {
                                // Giữa wave — log để debug
                                let remaining = s_ids.iter().filter(|id| {
                                    self.rows_all.iter().find(|r| r.id == **id)
                                        .map(|r| !matches!(r.status,
                                            InvoiceStatus::Done
                                            | InvoiceStatus::Error
                                            | InvoiceStatus::Warning))
                                        .unwrap_or(false)
                                }).count();
                                self.push_log(LogLevel::Info, format!(
                                    "⏳ Wave kết thúc nhưng JOB còn {}/{} invoice pending — chưa final",
                                    remaining, s_ids.len()));
                            }
                        }
                        // Patch 37.20: Nếu đang auto mode → check còn invoice nào không.
                        // Nếu còn → auto_tick. Nếu HẾT → auto-stop + show popup kết quả.
                        if self.auto_mode == AutoMode::Running {
                            // Patch 37.48: STOP ON ERROR — nếu invoice vừa chạy bị Error,
                            // dừng auto để user manual fix (không skip sang invoice khác gây cascade fail).
                            let last_was_error = self.current_session.as_ref()
                                .and_then(|s| s.current_ecus_invoice.as_ref())
                                .and_then(|inv_no| self.rows_all.iter().find(|r| &r.invoice_no == inv_no))
                                .map(|r| matches!(r.status, InvoiceStatus::Error))
                                .unwrap_or(false);
                            if last_was_error {
                                self.push_log(LogLevel::Error, format!(
                                    "🛑 AUTO DỪNG: invoice vừa chạy bị LỖI → tool dừng để tránh \
                                     ảnh hưởng invoice tiếp theo. Vui lòng check ECUS5 (đóng dialog còn mở), \
                                     fix tay rồi bấm Tự động lại."));
                                self.auto_mode = AutoMode::Off;
                                self.worker.stopped.store(true, std::sync::atomic::Ordering::SeqCst);
                                let _ = self.worker.cmd_tx.send(WorkerCmd::StopAll);
                                self.current_session = None;
                                // Patch 37.48.1: Clear active_jobs + overlay
                                self.active_jobs.clear();
                                self.overlay.lock().active_jobs.clear();
                                self.flash(
                                    "⏹ Auto DỪNG do lỗi — check ECUS5, fix tay rồi chạy lại",
                                    Color32::from_rgb(220, 90, 90));
                                return;
                            }
                            let remaining = self.rows_all.iter()
                                .filter(|r| self.selected_ecus.contains(&r.id)
                                         && r.has_ai_data
                                         && r.cross_warning.is_none()
                                         && !r.status.is_processing())
                                .count();
                            if remaining == 0 {
                                // Hết — dừng auto + show popup kết quả
                                self.finish_auto_with_result();
                            } else if self.last_auto_tick.elapsed().as_secs() > 2 {
                                self.last_auto_tick = std::time::Instant::now();
                                self.auto_tick();
                            }
                        }
                    }
                }
                WorkerMsg::SessionExpired => {
                    if self.session_expired_at.is_none() {
                        self.session_expired_at = Some(std::time::Instant::now());
                        self.push_log(LogLevel::Error, "🔒 Phiên đăng nhập đã hết hạn");
                    }
                }
                WorkerMsg::JobProgress { batch_id, stage, succeeded, errored, total, finished } => {
                    if let Some(s) = self.current_session.as_mut() {
                        // Patch 37.35: New batch_id in same session (XK → NK) → reset
                        // finished flag từ batch trước để popup tiếp tục hiển thị.
                        let is_new_batch = s.ai_batch_id.is_some() && s.ai_batch_id != Some(batch_id);
                        if is_new_batch {
                            s.ai_finished = false;
                            s.finished_at = None;
                            s.ai_succeeded = 0;
                            s.ai_errored = 0;
                        }
                        s.ai_batch_id = Some(batch_id);
                        s.ai_stage = stage;
                        s.ai_succeeded = succeeded;
                        s.ai_errored = errored;
                        if total > 0 { s.ai_total = total; }
                        s.ai_finished = finished;
                        // Patch 37.35: KHÔNG set finished_at theo per-batch finish nữa.
                        // Chỉ set khi nhận WorkerMsg::PipelineFinished từ worker (tất cả batch xong).
                        // Trước đây batch XK xong là auto-close popup → batch NK sau đó mất popup.
                    }
                }
                // Patch 37.35: Worker báo hết toàn bộ pipeline (sau khi mọi batch + ECUS stage xong)
                // → set finished_at trigger auto-close modal.
                WorkerMsg::PipelineFinished => {
                    // Patch 37.63.44: WAVE xong → clear ecus_running, check trigger wave kế
                    // hoặc finalize nếu tất cả session.ids đã final.
                    if let Some(s) = self.current_session.as_mut() {
                        s.ecus_running = false;
                    }
                    // Sync state từ backend lần nữa để rows_all cập nhật status sau ECUS
                    if self.ui_role == UiRole::Worker {
                        self.sync_worker_state_once();
                        self.pending_focus_request = true;
                        self.trigger_next_ecus_wave();
                    }
                    // Chú ý: KHÔNG set finished_at ở đây. finished_at chỉ set bởi
                    // trigger_next_ecus_wave() khi tất cả invoice final → notify_owner.
                }
                // Patch 37.63: Scheduler state change từ worker
                WorkerMsg::SchedulerStateChanged(new_state) => {
                    self.scheduler_state = new_state;
                    // Patch 37.63.1: clear force selection khi scheduler rời Idle
                    if !matches!(new_state, WorkerScheduler::Idle) {
                        self.selected_worker_force.clear();
                    }
                    // Patch 37.63.38: khi scheduler vào Running (bắt đầu scan mới)
                    // → tự đóng result modal JOB cũ (nếu còn mở) để nhường chỗ.
                    if matches!(new_state, WorkerScheduler::Running) {
                        if let Some(s) = self.current_session.as_ref() {
                            if s.finished_at.is_some() {
                                self.current_session = None;
                                self.push_log(LogLevel::Info,
                                    "ℹ Tự đóng modal kết quả JOB cũ — bắt đầu scan mới");
                            }
                        }
                    }
                    self.push_log(LogLevel::Info, format!(
                        "🕒 Scheduler → {}", new_state.label_vi()
                    ));
                }
                WorkerMsg::SchedulerScanned { xk, nk, warning_skipped } => {
                    self.push_log(LogLevel::Info, format!(
                        "🔎 Scan: {} XK + {} NK | skip {} WARNING",
                        xk, nk, warning_skipped
                    ));
                }
                WorkerMsg::InvoiceDeleted { owner_id, ids, invoice_nos } => {
                    // Patch 37.63.8 → 37.63.17: USER đã xóa → sync.
                    //  - WORKER role: xóa local SQLite (ưu tiên match bằng invoice_no vì
                    //    backend ID ≠ local ID sau upsert_from_backend), reload rows_all,
                    //    clear selection.
                    //  - USER role (chính chủ): log xác nhận; sync đã handle qua đường khác.
                    let is_me = self.auth.as_ref()
                        .map(|a| a.user.id == owner_id).unwrap_or(false);
                    if self.ui_role == UiRole::Worker {
                        let n_by_no = if !invoice_nos.is_empty() {
                            self.db.delete_by_invoice_nos(&invoice_nos).unwrap_or(0)
                        } else { 0 };
                        let n_by_id = if !ids.is_empty() && n_by_no == 0 {
                            // Fallback cũ: chỉ dùng id nếu backend không gửi invoice_nos.
                            self.db.delete_many(&ids).unwrap_or(0)
                        } else { 0 };
                        let n = n_by_no + n_by_id;
                        self.push_log(LogLevel::Info, format!(
                            "🗑 Sync: USER#{} xóa {} invoice → local gỡ {}",
                            owner_id,
                            invoice_nos.len().max(ids.len()), n
                        ));
                        for id in &ids {
                            self.selected_worker_force.remove(id);
                        }
                        self.reload_rows();
                    } else if is_me {
                        // Patch 37.63.35: USER nhận invoice_deleted của chính mình
                        // (ví dụ WORKER bấm Reset) → PHẢI xóa local SQLite + reload UI,
                        // không chỉ log. Trước đây chỉ log → UI USER vẫn hiển thị.
                        if !invoice_nos.is_empty() {
                            let n = self.db.delete_by_invoice_nos(&invoice_nos).unwrap_or(0);
                            // Xóa server_invoices cache (UI render từ merge)
                            self.server_invoices.retain(|s| !invoice_nos.contains(&s.invoice_no));
                            self.selected_user_delete.clear();
                            self.reload_rows();
                            self.push_log(LogLevel::Info, format!(
                                "🗑 Server đã xóa {} invoice (local gỡ {})",
                                invoice_nos.len(), n
                            ));
                        }
                    }
                }
                WorkerMsg::UserInvoiceProgress { owner_id, invoice_id, invoice_no, step, pct, stage } => {
                    // Patch 37.63.7 → 37.63.31: USER role nhận progress realtime từ WORKER
                    let is_me = self.auth.as_ref()
                        .map(|a| a.user.id == owner_id).unwrap_or(false);
                    if self.ui_role == UiRole::User && is_me {
                        let became_done = stage == "done";
                        if let Some(inv) = self.server_invoices.iter_mut()
                            .find(|i| i.id == invoice_id)
                        {
                            inv.current_step = Some(step.clone());
                            inv.progress_pct = Some(pct);
                            if !stage.is_empty() && inv.status != stage {
                                inv.status = stage.clone();
                            }
                        }
                        if pct == 0.0 || pct >= 100.0 || (pct as i32) % 20 == 0 {
                            self.push_log(LogLevel::Info, format!(
                                "📡 #{} — {} ({:.0}%)", invoice_no, step, pct
                            ));
                        }
                        // Patch 37.63.31: khi WORKER báo DONE → force sync để chắc chắn
                        // backend status chuyển + fetch lại ai_data/so_to_khai.
                        if became_done {
                            self.push_log(LogLevel::Success, format!(
                                "✅ #{} — Tờ khai đã tạo xong", invoice_no));
                            self.sync_user_state_once();
                        }
                    }
                }
                WorkerMsg::EcusBatchDone { owner_id, success_count, failed_count,
                    first_error_invoice_no, first_error_message, total_ms } => {
                    // Patch 37.63.42: Chỉ USER (chính chủ) mới render popup kết quả.
                    let is_me = self.auth.as_ref()
                        .map(|a| a.user.id == owner_id).unwrap_or(false);
                    if is_me && self.ui_role == UiRole::User {
                        // HANDOFF v5 (M4): JOB xong → mở khóa tick lại.
                        self.user_job_active = false;
                        let res = EcusBatchResult {
                            success_count, failed_count,
                            first_error_invoice_no: first_error_invoice_no.clone(),
                            first_error_message: first_error_message.clone(),
                            total_ms,
                            received_at: std::time::Instant::now(),
                        };
                        // Phase #20: nếu USER đang mở modal Đối chiếu → HOÃN (không đè lên);
                        // sẽ hiện khi đóng Đối chiếu. Ngược lại hiện ngay.
                        if self.reconcile_state.is_some() {
                            self.pending_ecus_result = Some(res);
                        } else {
                            self.ecus_batch_result_popup = Some(res);
                        }
                        self.push_log(LogLevel::Success, format!(
                            "🏁 WORKER đã hoàn tất batch: {} thành công, {} lỗi",
                            success_count, failed_count));
                        // Trigger sync để UI table cũng cập nhật trạng thái mới nhất
                        self.sync_user_state_once();
                    }
                    let _ = (first_error_invoice_no, first_error_message, total_ms);
                }
                WorkerMsg::BatchDoneSyncHint { owner_id, batch_id } => {
                    // Patch 37.63.19: Backend báo 1 AI batch xong → cần refresh state.
                    //  - WORKER: sync_worker_state_once để cập nhật status ready/warning
                    //    của mọi invoice trong batch.
                    //  - USER (owner match): sync_user_state_once để refresh row (status
                    //    + has_ai_data) → UI render folder badge khi click xem JSON.
                    let is_me = self.auth.as_ref()
                        .map(|a| a.user.id == owner_id).unwrap_or(false);
                    tracing::debug!("BatchDoneSyncHint batch={} owner={}", batch_id, owner_id);
                    match self.ui_role {
                        UiRole::Worker => {
                            // HANDOFF v5: AI xong = "Trích xuất data" xong (status→ready +
                            // server đã build HANG NHAP/XUAT.xlsx). CHỈ đồng bộ state,
                            // KHÔNG tự chạy ECUS. Tạo tờ khai là phase riêng (nút "Tạo tờ khai"
                            // → DownloadAndRunEcus: tải xlsx đã build + chạy ECUS).
                            self.push_log(LogLevel::Info, format!(
                                "✅ Batch #{} xong — đã trích xuất data + build xlsx trên server (bấm 'Tạo tờ khai' để chạy ECUS)",
                                batch_id
                            ));
                            self.sync_worker_state_once();
                        }
                        UiRole::User if is_me => {
                            self.sync_user_state_once();
                        }
                        _ => {}
                    }
                }
                WorkerMsg::EcusWaveStarting { ids } => {
                    // USER bấm tạo tờ khai → WORKER chạy wave ECUS (DownloadAndRunEcus trực tiếp).
                    // Mở session để hiện popup tiến trình. Đánh dấu processed + ecus_running để
                    // trigger_next_ecus_wave (khi PipelineFinished) KHÔNG chạy lại chính các ids này.
                    if self.ui_role == UiRole::Worker && self.current_session.is_none() {
                        self.worker.stopped.store(false, std::sync::atomic::Ordering::SeqCst);
                        let mut sess = JobSession::new(ids.clone(), false);
                        for id in &ids { sess.processed_ids.insert(*id); }
                        sess.ecus_running = true;
                        self.current_session = Some(sess);
                        self.pending_batch_accum = None;
                    }
                }
                WorkerMsg::OcrStatusChanged { owner_id } => {
                    // OCR 1 hồ sơ xong (hoặc đổi trạng thái tổng hợp) → refetch để nhãn live.
                    // Không log để tránh spam (OCR nhiều hồ sơ).
                    let is_me = self.auth.as_ref()
                        .map(|a| a.user.id == owner_id).unwrap_or(false);
                    match self.ui_role {
                        UiRole::Worker => self.sync_worker_state_once(),
                        UiRole::User if is_me => self.sync_user_state_once(),
                        _ => {}
                    }
                }
                WorkerMsg::NewUpload { owner_id, flow, folder_name, count } => {
                    // Patch 37.63.3: Nhận event upload mới từ backend
                    let is_me = self.auth.as_ref()
                        .map(|a| a.user.id == owner_id).unwrap_or(false);
                    match self.ui_role {
                        UiRole::User if is_me => {
                            // Chính chủ upload → refetch list ngay để UI có folder mới
                            self.push_log(LogLevel::Success, format!(
                                "📁 Upload mới nhận: {} ({} file, {})",
                                folder_name, count, flow
                            ));
                            self.sync_user_state_once();
                        }
                        UiRole::Worker => {
                            // Worker thấy upload mới của user X — log + scheduler tự xử lý
                            // (logic tick đã set next_scan_at=0 nếu đang Sleeping)
                            self.push_log(LogLevel::Info, format!(
                                "📨 USER#{} upload {} file '{}' ({})",
                                owner_id, count, folder_name, flow
                            ));
                            // Patch 37.63.13: fetch backend + upsert → UI hiện ngay
                            self.sync_worker_state_once();
                        }
                        _ => {} // USER khác hoặc Admin: bỏ qua
                    }
                }
                WorkerMsg::UserNotificationLive(live) => {
                    // Patch 37.63 Phase B: append live notification + show toast + open popup
                    self.push_log(LogLevel::Success, format!(
                        "🔔 {} — {}", live.title, live.body
                    ));
                    // Patch 37.63.2: refetch invoice list để UI user update ngay
                    if self.ui_role == UiRole::User {
                        self.sync_user_state_once();
                    }

                    // Patch 37.63.60 (Phase #16): MERGE THEO JOB — không theo time window.
                    // Khi user upload JOB có NK+XK → backend split thành 2 batch request,
                    // fire 2 job_done events. Tool KNOW tổng số invoice của JOB =
                    // current_session.ids.len(). Accumulate counts cho đến khi đủ
                    // expected → fire 1 noti; chưa đủ → suppress (chờ batch kế).
                    let is_batch = matches!(live.notif_type.as_str(),
                        "batch_done" | "batch_warning" | "batch_error");
                    if is_batch {
                        if let Some(session) = self.current_session.as_ref() {
                            let expected = session.ids.len() as i32;
                            let (ps, pe, pt) = self.pending_batch_accum.unwrap_or((0, 0, 0));
                            let new_accum = (
                                ps + live.succ,
                                pe + live.err,
                                pt + live.total,
                            );
                            let received = new_accum.0 + new_accum.1;
                            self.pending_batch_accum = Some(new_accum);

                            if received < expected {
                                // Chưa đủ invoice của JOB → suppress noti, chờ batch kế
                                self.push_log(LogLevel::Info, format!(
                                    "⏳ JOB: {}/{} hồ sơ đã trích xuất, chờ batch kế",
                                    received, expected));
                                return;
                            }
                            // Đủ expected → fire 1 merged noti với tổng
                            let (succ, err, total) = new_accum;
                            let (nt, title, body) = if err == 0 {
                                ("batch_done".to_string(),
                                 format!("✅ Hoàn tất {} hồ sơ", total),
                                 format!("AI đã trích xuất xong {} hồ sơ của JOB.", total))
                            } else if succ == 0 {
                                ("batch_error".to_string(),
                                 format!("❌ Thất bại {} hồ sơ", err),
                                 "Xem chi tiết lỗi trong ứng dụng.".to_string())
                            } else {
                                ("batch_warning".to_string(),
                                 format!("⚠ Hoàn tất {}/{}", succ, total),
                                 format!("Có {} lỗi, {} thành công.", err, succ))
                            };
                            // Reset accum cho JOB kế tiếp
                            self.pending_batch_accum = None;
                            let synthesized = crate::api_client::UserNotification {
                                id: -1,
                                notif_type: nt,
                                title: title.clone(),
                                body: Some(body),
                                payload_json: live.batch_id
                                    .map(|b| format!("{{\"batch_id\":{}}}", b)),
                                created_at: Some(chrono::Utc::now().to_rfc3339()),
                                read_at: None,
                            };
                            if let Some(list) = self.pending_notifications.as_mut() {
                                list.insert(0, synthesized);
                            } else {
                                self.pending_notifications = Some(vec![synthesized]);
                            }
                            self.last_batch_notif_at = Some(std::time::Instant::now());
                            self.flash(title, egui::Color32::from_rgb(90, 180, 110));
                            self.notification_popup_open = true;
                            return;
                        }
                        // Không có session → fallthrough: fire noti như cũ
                    }

                    // Convert UserNotifLive → api_client::UserNotification shape để
                    // append chung vào pending_notifications list (UI render cùng component).
                    let synthesized = crate::api_client::UserNotification {
                        id: -1, // -1 = live event, chưa có ID trong DB
                        notif_type: live.notif_type.clone(),
                        title: live.title.clone(),
                        body: Some(live.body.clone()),
                        payload_json: live.batch_id.map(|b| format!("{{\"batch_id\":{}}}", b)),
                        created_at: Some(chrono::Utc::now().to_rfc3339()),
                        read_at: None,
                    };
                    if let Some(list) = self.pending_notifications.as_mut() {
                        list.insert(0, synthesized);
                    } else {
                        self.pending_notifications = Some(vec![synthesized]);
                    }
                    if is_batch {
                        self.last_batch_notif_at = Some(std::time::Instant::now());
                    }
                    // Toast góc dưới + mở popup
                    self.flash(live.title.clone(), egui::Color32::from_rgb(90, 180, 110));
                    self.notification_popup_open = true;
                }
                WorkerMsg::EcusProgress { invoice_no, idx, total, step, step_idx, step_total, step_data } => {
                    if let Some(s) = self.current_session.as_mut() {
                        if s.current_ecus_invoice.as_deref() != Some(invoice_no.as_str()) {
                            // Chuyển sang invoice mới → ghi lại start time
                            if let Some(inv) = self.rows_all.iter().find(|r| r.invoice_no == invoice_no) {
                                s.invoice_times.entry(inv.id).or_insert_with(std::time::Instant::now);
                            }
                        }
                        s.current_ecus_invoice = Some(invoice_no);
                        s.current_ecus_idx = idx;
                        s.current_ecus_total = total;
                        s.current_ecus_step = step;
                        // Patch 37.18: Step-level progress + data
                        s.current_step_idx = step_idx;
                        s.current_step_total = step_total;
                        s.current_step_data = step_data;
                    }
                }
            }
        }
        // Patch 37.63.36: BỎ auto-close 5s — user cần đọc kết quả (STT, lỗi).
        // Modal chỉ đóng khi user bấm "✓ Đóng" hoặc nút X.
        // (Trước đây 5s quá ngắn, body stale phase labels → UX khó hiểu.)
    }

    // ───────── Actions ─────────

    pub fn action_add_folder(&mut self, _default_flow: FlowType) {
        let folder = rfd::FileDialog::new()
            .set_title("Chọn folder chứa bộ hồ sơ")
            .pick_folder();

        let Some(folder) = folder else { return; };
        // Dùng chung popup chọn flow như drag-drop
        self.pending_flow_choice = Some(vec![folder]);
    }

    fn handle_dropped_path(&mut self, flow: FlowType, path: PathBuf) {
        let result = scan_folder(&path, flow);
        if result.valid.is_empty() && result.invalid.is_empty() {
            self.flash("Không tìm thấy folder hồ sơ hợp lệ", Color32::from_rgb(230, 150, 60));
            return;
        }
        self.pending_scan = Some(PendingScan { flow, result });
    }

    fn confirm_add_folders(&mut self, flow: FlowType, folders: Vec<ScannedFolder>) {
        if folders.is_empty() { return; }

        // Tách: folder mới / folder trùng cho ghi đè / folder trùng ĐANG tạo tờ khai (chặn).
        // HANDOFF v5: invoice đang "ecus_processing" KHÔNG cho ghi đè (WORKER đang chiếm
        // chuột/bàn phím chạy ECUS) → bỏ qua + báo, tránh phá ngang.
        let mut duplicates = Vec::new();
        let mut fresh = Vec::new();
        let mut blocked = 0usize;
        for f in folders {
            match self.db.folder_exists(&f.folder_path) {
                Ok(Some(_)) => {
                    let st = self.db.status_by_folder_path(&f.folder_path)
                        .ok().flatten().unwrap_or_default();
                    if st == "ecus_processing" { blocked += 1; }
                    else { duplicates.push(f); }
                }
                _ => fresh.push(f),
            }
        }

        if blocked > 0 {
            self.flash(
                format!("⛔ {} hồ sơ đang tạo tờ khai — không ghi đè, thử lại sau khi xong", blocked),
                Color32::from_rgb(220, 120, 60),
            );
        }

        if duplicates.is_empty() {
            // Không còn trùng (hoặc chỉ toàn đang-tạo-tờ-khai) → add thẳng phần mới.
            if !fresh.is_empty() { self.send_add_folders(flow, fresh, false); }
        } else {
            // Có trùng cho ghi đè → show popup confirm.
            self.pending_overwrite = Some(PendingOverwrite { flow, duplicates, fresh });
        }
    }

    fn send_add_folders(&mut self, flow: FlowType, folders: Vec<ScannedFolder>, overwrite: bool) {
        let n = folders.len();
        if n == 0 { return; }
        let _ = self.worker.cmd_tx.send(WorkerCmd::AddFolders(flow, folders, overwrite));
        self.flash(format!("Đã thêm {} invoice vào {}", n, flow.label_vi()),
                   Color32::from_rgb(90, 180, 110));
        // Patch 37.63.12: USER role → auto upload lên backend ngay sau khi add local.
        // Sau 300ms để AddFolders handler kịp insert DB, lấy IDs mới nhất gửi Process.
        if self.ui_role == UiRole::User {
            self.pending_user_auto_upload = Some(std::time::Instant::now());
        }
    }

    /// Patch 37.63.12: Chạy auto-upload cho USER sau khi add folder.
    /// Được gọi từ drain_messages định kỳ — delay 500ms để DB insert xong rồi mới upload.
    pub fn try_user_auto_upload(&mut self) {
        let Some(started) = self.pending_user_auto_upload else { return; };
        if started.elapsed().as_millis() < 500 { return; }
        self.pending_user_auto_upload = None;
        // Patch 37.63.21: CHỈ upload invoice CHƯA CÓ TRÊN SERVER (invoice_no không nằm
        // trong server_invoices). Tránh re-upload cái đã xử lý xong → backend overwrite
        // entity + xóa aiDataJson.
        let server_nos: std::collections::HashSet<String> = self.server_invoices.iter()
            .map(|s| s.invoice_no.clone()).collect();
        let ids: Vec<i64> = self.rows_all.iter()
            .filter(|r| r.status == InvoiceStatus::Uploaded)
            .filter(|r| !server_nos.contains(&r.invoice_no))
            .map(|r| r.id).collect();
        if ids.is_empty() { return; }
        self.push_log(LogLevel::Info, format!(
            "☁ Chuẩn bị upload {} invoice mới lên server (bỏ qua {} đã có)",
            ids.len(),
            self.rows_all.iter().filter(|r| r.status == InvoiceStatus::Uploaded).count() - ids.len()
        ));
        // Phase #14: tạo sẵn folder tờ khai trên Desktop/<NHAP|XUAT>/<invoice_no>/ cho mỗi
        // invoice mới upload (để sau chứa file tờ khai WORKER đẩy về).
        for r in self.rows_all.iter().filter(|r| ids.contains(&r.id)) {
            let _ = crate::config::ensure_user_tokhai_dir(r.flow.as_str(), &r.invoice_no);
        }
        let _ = self.worker.cmd_tx.send(WorkerCmd::UploadOnly(ids));
    }

    fn action_process(&mut self, force: bool) {
        // Lấy ids theo thứ tự trong table filtered
        let selected_ids: Vec<i64> = self.filtered_rows()
            .iter()
            .filter(|r| self.selected_ai.contains(&r.id) && r.status.is_selectable())
            .map(|r| r.id)
            .collect();

        if selected_ids.is_empty() {
            self.flash("Chọn ít nhất 1 invoice (không phải đang processing)",
                       Color32::from_rgb(220, 150, 60));
            return;
        }

        // Pre-flight: nếu sẽ chạy ECUS automation thật → ECUS5 phải đang mở + không minimize
        if !self.skip_ecus {
            match crate::sysmon::check_ecus5_window_state() {
                crate::sysmon::EcusWindowState::NotRunning => {
                    self.ecus_not_running_popup = true;
                    return;
                }
                crate::sysmon::EcusWindowState::Minimized => {
                    self.flash(
                        "⚠ ECUS5 đang thu nhỏ — mở (restore) cửa sổ trước khi chạy",
                        Color32::from_rgb(220, 150, 60));
                    return;
                }
                crate::sysmon::EcusWindowState::Visible => {}
            }
        }

        // Nếu có invoice đã done → hỏi force
        let has_done: Vec<i64> = self.filtered_rows()
            .iter()
            .filter(|r| self.selected_ai.contains(&r.id) && r.status == InvoiceStatus::Done)
            .map(|r| r.id)
            .collect();

        if !has_done.is_empty() && !force {
            self.pending_force = Some(selected_ids);
            return;
        }

        // Nếu ECUS enabled → hiện popup hỏi bắt đầu từ step nào
        if !self.skip_ecus {
            self.pending_step_choice = Some((selected_ids, force, false));
            return;
        }

        // skip_ecus=true → chạy luôn (chỉ AI, không cần chọn step)
        self.start_processing(selected_ids, force, EcusStartStep::Full);
    }

    /// Thực sự bắt đầu xử lý sau khi đã chọn step
    fn start_processing(&mut self, selected_ids: Vec<i64>, force: bool, start_step: EcusStartStep) {
        self.ecus_start_step = start_step;
        self.push_log(LogLevel::Info, format!(
            "▶ Xử lý {} invoice (force={}, skip_ecus={}, step={})",
            selected_ids.len(), force, self.skip_ecus, start_step.label()
        ));
        // Reset stop flag TRƯỚC khi gửi Process (nếu user vừa Stop xong rồi start lại)
        self.worker.stopped.store(false, std::sync::atomic::Ordering::SeqCst);
        // Mở session hiển thị modal tiến trình
        self.current_session = Some(JobSession::new(selected_ids.clone(), self.skip_ecus));
        self.pending_batch_accum = None; // Phase #16: reset JOB-merge counter
        // Bỏ chọn checkbox sau khi đã submit (invoice đang được xử lý)
        for id in &selected_ids {
            self.selected_ai.remove(id);
            self.selected_ecus.remove(id);
        }
        let _ = self.worker.cmd_tx.send(WorkerCmd::Process(selected_ids, force, self.skip_ecus, self.ecus_start_step));
    }

    fn action_stop(&mut self) {
        // Set TRỰC TIẾP atomic → có hiệu lực ngay, không đợi worker rảnh cmd channel
        self.worker.stopped.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = self.worker.cmd_tx.send(WorkerCmd::StopAll);   // belt-and-suspenders
        // Patch 37.38+39: Cancel Anthropic batch + reset invoice status LOCALLY
        // (không chờ job_done từ backend vì stopped=true làm wait_job_done thoát sớm).
        let r = self.worker.cancel_active_batches();
        if r.n_batches > 0 || r.n_reset_ready > 0 || r.n_reset_uploaded > 0 {
            let cancel_part = if r.n_batches > 0 {
                format!("🛑 Đã gửi hủy {} JOB tới Anthropic • ", r.n_batches)
            } else {
                String::from("🛑 ")
            };
            self.push_log(LogLevel::Warn, format!(
                "{}reset {} invoice về 'Chờ tạo tờ khai' + {} về 'Chờ xử lý'",
                cancel_part, r.n_reset_ready, r.n_reset_uploaded
            ));
            // Refresh UI từ DB (cancel đã update DB trực tiếp)
            self.reload_rows();
        }
        self.flash("Yêu cầu dừng", Color32::from_rgb(220, 90, 90));
    }

    /// Reset các invoice đang kẹt ở processing state (queued / ai_processing / ecus_processing)
    /// → về Uploaded để user có thể click xử lý lại.
    ///
    /// Dùng khi backend crash giữa chừng hoặc mất kết nối trước khi gửi được job_done,
    /// invoice bị "treo" ở trạng thái processing vĩnh viễn.
    fn action_reset_stuck(&mut self) {
        let stuck_ids: Vec<i64> = self.rows_all.iter()
            .filter(|r| r.status.is_processing())
            .map(|r| r.id)
            .collect();
        if stuck_ids.is_empty() {
            self.flash("Không có invoice nào bị kẹt", Color32::GRAY);
            return;
        }
        let n = stuck_ids.len();
        for id in &stuck_ids {
            let _ = self.db.reset_to_uploaded(*id);
        }
        self.reload_rows();
        self.push_log(LogLevel::Warn,
            format!("🔄 Manually reset {} invoice bị kẹt về 'Chưa xử lý'", n));
        self.flash(format!("Đã reset {} invoice kẹt", n),
                   Color32::from_rgb(220, 160, 70));
    }

    /// Enter mini mode: shrink window + hide decorations + always-on-top,
    /// vị trí GÓC PHẢI TRÊN, size vừa đủ.
    /// Đồng thời bring ECUS5 lên foreground để user thấy automation chạy.
    fn enter_mini_mode(&mut self, ctx: &egui::Context) {
        if self.mini_mode { return; }
        self.mini_mode = true;

        // Patch 37.58: Giảm width 40% (560→336) + bỏ progress bar
        const MINI_W: f32 = 336.0;
        const MINI_H: f32 = 285.0;

        // Tính x theo LOGICAL pixel (OuterPosition dùng logical/points).
        // GetSystemMetrics trả PHYSICAL pixel → phải chia cho pixels_per_point
        // (DPI scale). Nếu không, trên monitor 125% scaling popup bị đẩy ngoài màn hình.
        let scale = ctx.pixels_per_point().max(1.0);
        let screen_w_logical = screen_width() / scale;
        let x = (screen_w_logical - MINI_W - 30.0).max(20.0);

        // 1. Un-maximize TRƯỚC — Windows refuse shrink maximized window
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
        // 2. Ẩn title bar + border
        ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
        // 3. Set size
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(MINI_W, MINI_H)));
        // 4. Luôn đè trên cùng
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
        // 5. GÓC PHẢI TRÊN — logical coords, đã chia DPI scale
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(x, 40.0)));

        // 6. Keyboard block DISABLED — hook WH_KEYBOARD_LL gây freeze "Not Responding"
        //    do chạy sync trên UI thread. Cần dedicated thread + message loop để làm đúng.
        //    Workaround: user tự ý thức không gõ bàn phím trong lúc auto chạy.
    }

    /// Exit mini mode: restore full window + decorations + unpin.
    /// Patch 37.63.37: KHÔNG clear session nữa — vì có thể exit do all_done
    /// (user cần đọc result modal). Caller nào cần stop thì tự clear session.
    fn exit_mini_mode(&mut self, ctx: &egui::Context) {
        if !self.mini_mode { return; }
        self.mini_mode = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::Normal));
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
        // Gỡ keyboard hook nếu từng cài (defensive — tránh hook sót từ session cũ)
        #[cfg(windows)]
        uninstall_keyboard_block();
    }

    /// Bắt đầu / tiếp tục chế độ tự động
    fn action_auto_start(&mut self) {
        // Phải có ít nhất 1 invoice tick ở cột "Tờ khai" và đã có AI data
        let have_ready: usize = self.rows_all.iter()
            .filter(|r| self.selected_ecus.contains(&r.id)
                     && r.has_ai_data
                     && r.cross_warning.is_none()
                     && !r.status.is_processing())
            .count();
        if have_ready == 0 {
            self.flash(
                "Chưa có invoice nào được chọn ở cột 'Tờ khai' (cần có AI data trước)",
                Color32::from_rgb(220, 150, 60));
            return;
        }
        // Pre-flight: Auto mode luôn chạy ECUS automation thật.
        // ECUS5 phải đang mở VÀ KHÔNG bị minimize.
        match crate::sysmon::check_ecus5_window_state() {
            crate::sysmon::EcusWindowState::NotRunning => {
                self.ecus_not_running_popup = true;
                return;
            }
            crate::sysmon::EcusWindowState::Minimized => {
                self.flash(
                    "⚠ ECUS5 đang thu nhỏ — vui lòng mở (restore) cửa sổ ECUS5 trước khi chạy auto",
                    Color32::from_rgb(220, 150, 60));
                return;
            }
            crate::sysmon::EcusWindowState::Visible => {} // OK
        }
        // Hiện popup hỏi bắt đầu từ step nào
        let ids: Vec<i64> = self.rows_all.iter()
            .filter(|r| self.selected_ecus.contains(&r.id)
                     && r.has_ai_data
                     && r.cross_warning.is_none()
                     && !r.status.is_processing())
            .map(|r| r.id)
            .collect();
        // Patch 37.18: Check Done invoices → show popup trước
        let done_ids: Vec<i64> = self.rows_all.iter()
            .filter(|r| ids.contains(&r.id) && r.status == InvoiceStatus::Done)
            .map(|r| r.id)
            .collect();
        if !done_ids.is_empty() {
            self.pending_done_confirm = Some((ids, done_ids, true));
            return;
        }
        self.pending_step_choice = Some((ids, false, true));
    }

    /// Thực sự bắt đầu auto mode sau khi chọn step
    fn start_auto_mode(&mut self) {
        self.auto_mode = AutoMode::Running;
        self.push_log(LogLevel::Success, format!(
            "⚡ Bật chế độ TỰ ĐỘNG tạo tờ khai (bắt đầu từ: {})", self.ecus_start_step.label()));
        self.flash("Chế độ TỰ ĐỘNG đã bật", Color32::from_rgb(130, 90, 220));
        self.auto_tick();
    }

    fn action_auto_pause(&mut self) {
        self.auto_mode = AutoMode::Paused;
        self.push_log(LogLevel::Warn, "⏸ Tạm dừng chế độ tự động");
    }

    /// Patch 37.20: Kết thúc auto mode + hiển thị popup kết quả (tổng tgian, median per invoice).
    /// Gọi khi all invoices done + auto_mode đang Running.
    fn finish_auto_with_result(&mut self) {
        // Patch 37.63.62 (Phase #18): JOB auto done → clean sanitized folder.
        let n_cleaned = crate::automation::xlsx_sanitize::clean_sanitized_folder();
        if n_cleaned > 0 {
            self.push_log(LogLevel::Info, format!(
                "🧹 Dọn {} file sanitized tạm (Auto JOB done)", n_cleaned));
        }
        // Snapshot stats từ session hiện tại
        let Some(s) = self.current_session.as_ref() else {
            self.auto_mode = AutoMode::Off;
            return;
        };
        let total_elapsed = s.started_at.elapsed();
        let n_total = s.ids.len();
        // Count success/error từ rows_all theo status cuối
        let mut n_success = 0usize;
        let mut n_error = 0usize;
        let mut durations_sec: Vec<u64> = Vec::new();
        // Sort invoice_times theo thời gian start để tính duration giữa các invoice liên tiếp
        let mut starts: Vec<(i64, std::time::Instant)> = s.invoice_times.iter()
            .map(|(k, v)| (*k, *v)).collect();
        starts.sort_by_key(|&(_, t)| t);
        for (i, (id, t_start)) in starts.iter().enumerate() {
            let t_end = starts.get(i + 1).map(|(_, t)| *t)
                .unwrap_or_else(|| s.finished_at.unwrap_or_else(std::time::Instant::now));
            let dur = t_end.saturating_duration_since(*t_start).as_secs();
            durations_sec.push(dur);
            if let Some(r) = self.rows_all.iter().find(|r| r.id == *id) {
                match r.status {
                    InvoiceStatus::Done => n_success += 1,
                    InvoiceStatus::Error => n_error += 1,
                    _ => {}
                }
            }
        }
        self.auto_result_popup = Some(AutoResult {
            total_elapsed, n_success, n_error, n_total, durations_sec,
            shown_at: std::time::Instant::now(),
        });
        self.push_log(LogLevel::Success, format!(
            "🏁 AUTO hoàn tất: {}/{} thành công · tổng {}",
            n_success, n_total, fmt_mmss(total_elapsed.as_secs())
        ));
        // Tắt auto mode → mini_popup sẽ tự đóng ở reconcile (should_be_mini false)
        self.auto_mode = AutoMode::Off;
        // Đóng session modal (nếu có) để popup kết quả hiển thị riêng
        self.current_session = None;
    }

    fn action_auto_stop(&mut self) {
        self.auto_mode = AutoMode::Off;
        // Patch 37.63.37: exit_mini_mode không còn clear session, nên stop manual
        // phải tự clear ở đây để session dừng hẳn + modal biến mất ngay.
        self.current_session = None;
        self.push_log(LogLevel::Info, "⏹ Tắt chế độ tự động");
        // Set TRỰC TIẾP atomic → ECUS loop break ngay sau invoice hiện tại,
        // KHÔNG đợi queued process cmd xử lý xong.
        self.worker.stopped.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = self.worker.cmd_tx.send(WorkerCmd::StopAll);
        // Patch 37.38+39: Cancel Anthropic batch + reset invoice status LOCALLY
        let r = self.worker.cancel_active_batches();
        if r.n_batches > 0 || r.n_reset_ready > 0 || r.n_reset_uploaded > 0 {
            let cancel_part = if r.n_batches > 0 {
                format!("🛑 Đã gửi hủy {} JOB tới Anthropic • ", r.n_batches)
            } else { String::from("🛑 ") };
            self.push_log(LogLevel::Warn, format!(
                "{}reset {} invoice về 'Chờ tạo tờ khai' + {} về 'Chờ xử lý'",
                cancel_part, r.n_reset_ready, r.n_reset_uploaded
            ));
            self.reload_rows();
        }
        // Patch 37.45: Ngưng = tắt SẠCH. Đóng session modal + auto_result_popup
        // (nếu lỡ trigger) để UI không chạy thêm step và không hiện popup dư.
        self.current_session = None;
        self.auto_result_popup = None;
        // Patch 37.48.1: Clear active_jobs ngay để ui_active_card tắt +
        // overlay viewport (góc phải trên "TOOL — Đang xử lý") tự đóng.
        // Worker có thể bị stuck ở UIA call nên không kịp clear overlay.active_jobs.
        self.active_jobs.clear();
        self.overlay.lock().active_jobs.clear();
    }

    /// Khi auto_mode = Running + worker idle → xử lý các invoice trong `selected_ecus` đã sẵn sàng
    fn auto_tick(&mut self) {
        if self.auto_mode != AutoMode::Running { return; }
        if self.worker_state == WorkerState::Running { return; }

        // Chỉ chạy ECUS cho invoice user đã tick "Tờ khai" + có AI data + không bị cross-warning
        // Include cả Error status (retry) và Done status (rerun) — chỉ loại Processing
        let ids: Vec<i64> = self.rows_all.iter()
            .filter(|r| self.selected_ecus.contains(&r.id))
            .filter(|r| r.has_ai_data && r.cross_warning.is_none())
            .filter(|r| !r.status.is_processing())
            .map(|r| r.id)
            .collect();

        if ids.is_empty() {
            // Hết việc → tự tắt Auto mode để thoát mini-popup
            self.auto_mode = AutoMode::Off;
            self.push_log(LogLevel::Success, "⚡ AUTO: hết invoice để xử lý, tắt chế độ tự động");
            return;
        }

        self.push_log(LogLevel::Info,
            format!("⚡ AUTO: tạo tờ khai cho {} invoice", ids.len()));
        // Reset stop flag TRƯỚC khi gửi Process
        self.worker.stopped.store(false, std::sync::atomic::Ordering::SeqCst);
        // Mở session hiển thị modal tiến trình Auto (false = không skip_ecus)
        self.current_session = Some(JobSession::new(ids.clone(), false));
        self.pending_batch_accum = None; // Phase #16: reset JOB-merge counter
        // Bỏ chọn checkbox Tờ khai sau khi đã queue
        for id in &ids {
            self.selected_ecus.remove(id);
        }
        // Tạo tờ khai → skip_ecus=false (chạy ECUS thật)
        // Dùng start_step từ UI ComboBox (mặc định Full)
        let _ = self.worker.cmd_tx.send(WorkerCmd::Process(ids, false, false, self.ecus_start_step));
    }

    fn action_delete(&mut self) {
        // Xoá = union 2 checkbox (user có thể tick 1 trong 2 → xoá được)
        let ids: Vec<i64> = self.filtered_rows()
            .iter()
            .filter(|r| (self.selected_ai.contains(&r.id) || self.selected_ecus.contains(&r.id))
                && !r.status.is_processing())
            .map(|r| r.id)
            .collect();
        if ids.is_empty() {
            self.flash("Không có invoice nào được chọn (hoặc đang processing)",
                       Color32::from_rgb(220, 150, 60));
            return;
        }
        self.pending_delete = Some(ids);
    }

    fn confirm_delete(&mut self, ids: Vec<i64>) {
        // Lấy invoice_no trước khi xoá DB (để clean cache file + gọi backend DELETE)
        let invoice_nos = self.db.get_invoice_nos(&ids).unwrap_or_default();

        // Gọi backend DELETE để xoá luôn trên server (non-blocking, không fail nếu lỗi)
        if !invoice_nos.is_empty() {
            let base_url = std::env::var("ECUS_API_BASE_URL")
                .unwrap_or_else(|_| "https://ghoul-helpful-salmon.ngrok-free.app".to_string());
            let token = self.auth.as_ref().map(|a| a.token.clone());
            let invoice_nos_clone = invoice_nos.clone();
            std::thread::spawn(move || {
                if let Ok(client) = crate::api_client::ApiClient::new() {
                    client.set_token(token);
                    for inv_no in &invoice_nos_clone {
                        if let Err(e) = client.delete_invoice(inv_no) {
                            tracing::warn!("Delete backend {} lỗi: {}", inv_no, e);
                        }
                    }
                }
                drop(base_url);
            });
        }

        match self.db.delete_many(&ids) {
            Ok(n) => {
                for id in &ids {
                    self.selected_ai.remove(id);
                    self.selected_ecus.remove(id);
                }

                // Xoá cache files trong %APPDATA%\tokhai_tool\assets\{invoice_no}\
                let mut n_cleaned = 0usize;
                if let Some(base) = dirs::data_local_dir() {
                    let assets_root = base.join("tokhai_tool").join("assets");
                    for inv_no in &invoice_nos {
                        let dir = assets_root.join(inv_no);
                        if dir.exists() {
                            match std::fs::remove_dir_all(&dir) {
                                Ok(_) => n_cleaned += 1,
                                Err(e) => tracing::warn!("Xoá cache {} lỗi: {}", dir.display(), e),
                            }
                        }
                    }
                }

                self.reload_rows();
                self.push_log(LogLevel::Info, format!(
                    "🗑 Xoá {} invoice + clean {} folder cache file",
                    n, n_cleaned
                ));
                self.flash(format!("Xoá {} invoice", n), Color32::from_rgb(220, 90, 90));
            }
            Err(e) => {
                self.push_log(LogLevel::Error, format!("Xoá fail: {}", e));
            }
        }
    }

    // ───────── Rendering ─────────

    fn ui_drop_zone(&mut self, ui: &mut egui::Ui) {
        let flow = self.current_flow;
        let hover = self.drop_hover;
        let height = 72.0;
        let (rect, resp) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), height),
            egui::Sense::click(),
        );

        let bg = if hover {
            Color32::from_rgba_unmultiplied(70, 130, 220, 40)
        } else if self.is_dark {
            Color32::from_rgb(35, 40, 48)
        } else {
            Color32::from_rgb(240, 244, 250)
        };
        let border_col = if hover {
            Color32::from_rgb(70, 130, 220)
        } else {
            Color32::from_gray(if self.is_dark { 80 } else { 180 })
        };

        ui.painter().rect(
            rect,
            8.0,
            bg,
            egui::Stroke::new(if hover { 2.5_f32 } else { 1.5_f32 }, border_col),
        );

        let text_color = if self.is_dark {
            Color32::from_rgb(200, 210, 220)
        } else {
            Color32::from_rgb(70, 90, 120)
        };

        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            format!("🗂  Kéo thả folder hồ sơ ({}) vào đây,  hoặc click để chọn",
                    flow.label_vi()),
            egui::FontId::proportional(14.5),
            text_color,
        );

        if resp.clicked() {
            self.action_add_folder(flow);
        }
    }

    fn ui_toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let n_ai = self.selected_ai.len();
            let n_ecus = self.selected_ecus.len();
            let n_selected = n_ai + n_ecus; // tổng để enable nút Xoá
            let is_running = self.worker_state == WorkerState::Running;

            // Mutual disable: chọn AI → tắt nút Auto. Chọn ECUS → tắt 2 nút AI.
            let can_run_ai = n_ai > 0 && n_ecus == 0 && !is_running;
            let can_run_auto = n_ecus > 0 && n_ai == 0 && !is_running;

            ui.add_enabled_ui(can_run_ai, |ui| {
                let btn = ui.button(RichText::new("▶  Xử lý đã chọn").size(14.0)
                    .color(Color32::from_rgb(60, 180, 90)));
                if n_ecus > 0 {
                    btn.clone().on_disabled_hover_text(
                        "Đang có invoice chọn ở cột 'Tờ khai' — bỏ chọn trước nếu muốn xử lý AI");
                }
                if btn.clicked() { self.action_process(false); }
            });
            ui.add_enabled_ui(can_run_ai, |ui| {
                let btn = ui.button(RichText::new("↻  Force xử lý lại").size(14.0)
                    .color(Color32::from_rgb(220, 160, 70)));
                if n_ecus > 0 {
                    btn.clone().on_disabled_hover_text(
                        "Đang có invoice chọn ở cột 'Tờ khai' — bỏ chọn trước nếu muốn force AI");
                }
                if btn.clicked() { self.action_process(true); }
            });

            // Auto mode — thay cho nút Dừng
            match self.auto_mode {
                AutoMode::Off => {
                    ui.add_enabled_ui(can_run_auto, |ui| {
                        let btn = ui.button(RichText::new("⚡  Tự động tạo tờ khai").size(14.0)
                            .color(Color32::from_rgb(130, 90, 220)));
                        if n_ai > 0 {
                            btn.clone().on_disabled_hover_text(
                                "Đang có invoice chọn ở cột 'AI' — bỏ chọn trước nếu muốn Auto");
                        }
                        if btn.clicked() { self.action_auto_start(); }
                    });
                }
                AutoMode::Running => {
                    if ui.button(RichText::new("⏸  Tạm dừng tự động").size(14.0)
                        .color(Color32::from_rgb(220, 160, 70))).clicked() {
                        self.action_auto_pause();
                    }
                    if ui.button(RichText::new("⏹  Ngưng tự động").size(14.0)
                        .color(Color32::from_rgb(220, 90, 90))).clicked() {
                        self.action_auto_stop();
                    }
                }
                AutoMode::Paused => {
                    if ui.button(RichText::new("▶  Tiếp tục tự động").size(14.0)
                        .color(Color32::from_rgb(130, 90, 220))).clicked() {
                        self.action_auto_start();
                    }
                    if ui.button(RichText::new("⏹  Ngưng tự động").size(14.0)
                        .color(Color32::from_rgb(220, 90, 90))).clicked() {
                        self.action_auto_stop();
                    }
                }
            }

            ui.separator();

            ui.checkbox(&mut self.skip_ecus, "Chỉ chạy AI (bỏ qua ECUS)")
                .on_hover_text("Chỉ gọi model AI extract data, không chạy ECUS automation.\n\
                    Dùng để test AI trước. Sau khi verify data xong, bỏ tick để chạy full flow.");

            // Patch 37.13: ComboBox "Bắt đầu từ" đã chuyển sang popup khi bấm Xử lý/Tự động

            ui.separator();

            ui.add_enabled_ui(n_selected > 0, |ui| {
                if ui.button(RichText::new("🗑  Xoá").size(14.0)
                    .color(Color32::from_rgb(200, 100, 140))).clicked() {
                    self.action_delete();
                }
            });

            // Nút Reset kẹt — chỉ enable khi có invoice đang processing
            let n_stuck = self.rows_all.iter().filter(|r| r.status.is_processing()).count();
            ui.add_enabled_ui(n_stuck > 0, |ui| {
                let btn = ui.button(RichText::new(format!("🔄  Reset kẹt ({})", n_stuck)).size(14.0)
                    .color(Color32::from_rgb(220, 160, 70)))
                    .on_hover_text("Reset các invoice đang ở trạng thái processing (queued/ai_processing/ecus_processing)\n\
                        về 'Chưa xử lý'. Dùng khi backend crash hoặc mất kết nối giữa chừng.");
                if btn.clicked() {
                    self.action_reset_stuck();
                }
            });

            ui.separator();

            ui.label(RichText::new(format!(
                "AI: {} • Tờ khai: {}",
                self.selected_ai.len(), self.selected_ecus.len()
            )).color(Color32::GRAY));

            // Search
            // Patch 37.63.35: Frame wrap để placeholder căn giữa (giống ui_filter_search).
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                egui::Frame::none()
                    .fill(ui.style().visuals.extreme_bg_color)
                    .stroke(ui.style().visuals.widgets.inactive.bg_stroke)
                    .rounding(4.0_f32)
                    .inner_margin(egui::Margin::symmetric(8.0_f32, 6.0_f32))
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.search_query)
                                .desired_width(180.0_f32)
                                .frame(false)
                                .hint_text("🔍 Tìm invoice / folder...")
                                .vertical_align(egui::Align::Center),
                        );
                    });
                ui.separator();
                // Patch 37.42: Filter menu với 2 sub-menu (Loại + Trạng thái)
                let active_count = self.filter_flow.is_some() as usize
                                 + self.filter_status.is_some() as usize;
                let label = if active_count > 0 {
                    format!("🔧 Filter ●{}", active_count)
                } else {
                    "🔧 Filter".to_string()
                };
                let btn_color = if active_count > 0 {
                    Some(Color32::from_rgb(90, 160, 240))
                } else { None };
                let mut btn_text = RichText::new(label);
                if let Some(c) = btn_color { btn_text = btn_text.color(c).strong(); }
                ui.menu_button(btn_text, |ui| {
                    ui.set_min_width(220.0);

                    // ── Sub-menu: Theo Loại ──
                    let flow_label = match self.filter_flow {
                        None => "Tất cả".to_string(),
                        Some(FlowType::Export) => "📤 Xuất khẩu".to_string(),
                        Some(FlowType::Import) => "📥 Nhập khẩu".to_string(),
                    };
                    ui.menu_button(format!("Theo Loại: {}", flow_label), |ui| {
                        if ui.selectable_label(self.filter_flow.is_none(), "Tất cả").clicked() {
                            self.filter_flow = None; ui.close_menu();
                        }
                        if ui.selectable_label(self.filter_flow == Some(FlowType::Export),
                            "📤 Xuất khẩu").clicked() {
                            self.filter_flow = Some(FlowType::Export); ui.close_menu();
                        }
                        if ui.selectable_label(self.filter_flow == Some(FlowType::Import),
                            "📥 Nhập khẩu").clicked() {
                            self.filter_flow = Some(FlowType::Import); ui.close_menu();
                        }
                    });

                    // ── Sub-menu: Theo Trạng thái ──
                    let status_label = match self.filter_status {
                        None => "Tất cả".to_string(),
                        Some(s) => s.label_vi().to_string(),
                    };
                    ui.menu_button(format!("Theo Trạng thái: {}", status_label), |ui| {
                        if ui.selectable_label(self.filter_status.is_none(), "Tất cả").clicked() {
                            self.filter_status = None; ui.close_menu();
                        }
                        for s in [
                            InvoiceStatus::Uploaded, InvoiceStatus::Queued,
                            InvoiceStatus::AiProcessing, InvoiceStatus::Ready,
                            InvoiceStatus::EcusProcessing, InvoiceStatus::Done,
                            InvoiceStatus::Error,
                        ] {
                            if ui.selectable_label(self.filter_status == Some(s),
                                s.label_vi()).clicked() {
                                self.filter_status = Some(s); ui.close_menu();
                            }
                        }
                    });

                    // ── Reset tất cả ──
                    if active_count > 0 {
                        ui.separator();
                        if ui.button("🔄 Reset filter").clicked() {
                            self.filter_flow = None;
                            self.filter_status = None;
                            ui.close_menu();
                        }
                    }
                });
            });
        });
    }

    pub fn ui_active_card(&mut self, ui: &mut egui::Ui) {
        if self.active_jobs.is_empty() { return; }
        let frame = egui::Frame::group(ui.style())
            .fill(if self.is_dark {
                Color32::from_rgb(28, 42, 58)
            } else {
                Color32::from_rgb(230, 240, 255)
            })
            .rounding(6.0)
            .inner_margin(10.0);

        frame.show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("⚙  Đang xử lý").size(14.0).strong()
                    .color(Color32::from_rgb(70, 130, 220)));
                ui.label(format!("({} job)", self.active_jobs.len()));
            });
            ui.add_space(4.0);
            for job in &self.active_jobs {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("• {}", job.invoice_no)).monospace());
                    ui.label(RichText::new(job.stage.label_vi())
                        .color(Color32::from_rgb(220, 180, 60)));
                    if let Some(step) = &job.message {
                        ui.label(RichText::new(step).small().color(Color32::GRAY));
                    }
                    if let Some(pct) = job.progress_pct {
                        ui.add(egui::ProgressBar::new(pct / 100.0)
                            .desired_width(150.0)
                            .text(format!("{:.0}%", pct)));
                    }
                });
            }
        });
    }

    fn ui_table(&mut self, ui: &mut egui::Ui) {
        let text_h = egui::TextStyle::Body.resolve(ui.style()).size + 10.0;
        let filtered: Vec<InvoiceRow> = self.filtered_rows().into_iter().cloned().collect();
        let is_dark = self.is_dark;

        // Tính state checkbox header (tri-state) cho mỗi cột
        let (eligible_ai, eligible_ecus): (Vec<i64>, Vec<i64>) = {
            let mut ai_ids = Vec::new();
            let mut ecus_ids = Vec::new();
            for row in &filtered {
                if row.cross_warning.is_some() { continue; }
                if row.status.is_selectable() {
                    ai_ids.push(row.id);
                }
                // Patch 37.21: "Chọn tất cả" cột Tờ khai PHẢI khớp điều kiện per-row
                // (Ready | Error | Done + đã có AI data). Trước đây chỉ gom Ready nên
                // sau khi tạo tờ khai thành công (Done) hoặc thất bại (Error) thì nút
                // chọn tất cả không chọn được nữa. Giờ luôn chọn được để tạo lại / retry.
                let ecus_retryable = matches!(row.status,
                    InvoiceStatus::Ready | InvoiceStatus::Error | InvoiceStatus::Done);
                if ecus_retryable && row.has_ai_data {
                    ecus_ids.push(row.id);
                }
            }
            (ai_ids, ecus_ids)
        };
        let all_ai = !eligible_ai.is_empty()
            && eligible_ai.iter().all(|id| self.selected_ai.contains(id));
        let all_ecus = !eligible_ecus.is_empty()
            && eligible_ecus.iter().all(|id| self.selected_ecus.contains(id));

        TableBuilder::new(ui)
            .striped(true)
            .resizable(true)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::exact(80.0))                      // Chọn AI
            .column(Column::exact(80.0))                      // Chọn Tờ khai
            .column(Column::initial(100.0).at_least(80.0))   // Dạng (flow)
            .column(Column::initial(140.0).at_least(110.0))  // Số Invoice
            .column(Column::initial(290.0).at_least(180.0))  // Folder
            // Carrier + Tách bỏ hiển thị — carrier vẫn còn trong AI JSON payload
            .column(Column::initial(170.0))                   // Trạng thái
            .column(Column::remainder().at_least(160.0))      // Chi tiết/Tiến độ
            .header(32.0, |mut header| {
                // Header AI checkbox
                header.col(|ui| {
                    ui.vertical(|ui| {
                        let mut on = all_ai;
                        if ui.checkbox(&mut on, "")
                            .on_hover_text("Chọn/bỏ chọn tất cả để chạy AI")
                            .changed()
                        {
                            if on { self.selected_ai.extend(eligible_ai.iter().copied()); }
                            else { for id in &eligible_ai { self.selected_ai.remove(id); } }
                        }
                        ui.label(RichText::new("AI").size(10.0).color(Color32::from_rgb(130, 170, 230)));
                    });
                });
                // Header ECUS checkbox
                header.col(|ui| {
                    ui.vertical(|ui| {
                        let mut on = all_ecus;
                        if ui.checkbox(&mut on, "")
                            .on_hover_text("Chọn/bỏ chọn tất cả để tạo tờ khai")
                            .changed()
                        {
                            if on { self.selected_ecus.extend(eligible_ecus.iter().copied()); }
                            else { for id in &eligible_ecus { self.selected_ecus.remove(id); } }
                        }
                        ui.label(RichText::new("Tờ khai").size(10.0).color(Color32::from_rgb(130, 200, 150)));
                    });
                });
                header.col(|ui| { ui.strong("Dạng"); });
                header.col(|ui| { ui.strong("Số Invoice"); });
                header.col(|ui| { ui.strong("Folder"); });
                header.col(|ui| { ui.strong("Trạng thái"); });
                header.col(|ui| { ui.strong("Chi tiết / Tiến độ"); });
            })
            .body(|mut body| {
                for row in &filtered {
                    body.row(text_h, |mut tr| {
                        // (tint background per row không có API trực tiếp trong egui 0.28;
                        //  dùng màu text status thay thế để phân biệt visually)
                        let _tint = row.status.row_tint(is_dark);
                        let selectable = row.status.is_selectable();

                        let has_warning = row.cross_warning.is_some();
                        // Cell 1: Checkbox AI (enable nếu selectable + no warning)
                        tr.col(|ui| {
                            let can_ai = selectable && !has_warning;
                            ui.add_enabled_ui(can_ai, |ui| {
                                let mut on = self.selected_ai.contains(&row.id);
                                if ui.checkbox(&mut on, "")
                                    .on_hover_text("Chọn để chạy AI lấy data")
                                    .changed()
                                {
                                    if on { self.selected_ai.insert(row.id); }
                                    else { self.selected_ai.remove(&row.id); }
                                }
                            });
                            if has_warning {
                                self.selected_ai.remove(&row.id);
                                ui.label(RichText::new("🚨").color(Color32::from_rgb(230, 80, 80)))
                                    .on_hover_text(row.cross_warning.as_deref().unwrap_or("Trùng"));
                            } else if !selectable {
                                ui.label("🔒").on_hover_text("Đang xử lý");
                            }
                        });
                        // Cell 2: Checkbox Tờ khai — cho chọn khi:
                        //   - status = Ready (AI xong, chưa làm tờ khai) — bình thường
                        //   - status = Error + có AI data — retry sau khi ECUS fail
                        //   - status = Done + có AI data — rerun (overwrite tờ khai cũ)
                        tr.col(|ui| {
                            let retryable = matches!(row.status,
                                InvoiceStatus::Ready | InvoiceStatus::Error | InvoiceStatus::Done);
                            let can_ecus = retryable && row.has_ai_data && !has_warning;
                            ui.add_enabled_ui(can_ecus, |ui| {
                                let mut on = self.selected_ecus.contains(&row.id);
                                let hover = match row.status {
                                    _ if !can_ecus && !row.has_ai_data => "Chưa có AI data — chạy AI trước",
                                    _ if has_warning => "Có cảnh báo trùng — không xử lý",
                                    InvoiceStatus::Ready => "Chọn để tạo tờ khai HQ",
                                    InvoiceStatus::Error => "Lỗi lần trước — chọn để thử lại",
                                    InvoiceStatus::Done => "Đã tạo rồi — chọn để tạo lại (ghi đè)",
                                    _ => "Đang xử lý",
                                };
                                if ui.checkbox(&mut on, "")
                                    .on_hover_text(hover)
                                    .changed()
                                {
                                    if on { self.selected_ecus.insert(row.id); }
                                    else { self.selected_ecus.remove(&row.id); }
                                }
                            });
                        });
                        tr.col(|ui| {
                            // Cột Dạng
                            let (icon, text, color) = match row.flow {
                                FlowType::Import => ("📥", "Nhập khẩu", Color32::from_rgb(100, 140, 210)),
                                FlowType::Export => ("📤", "Xuất khẩu", Color32::from_rgb(70, 180, 110)),
                            };
                            ui.label(RichText::new(format!("{} {}", icon, text))
                                .color(color).size(12.0).strong());
                        });
                        // ── Số Invoice column ──
                        // Nếu có AI data → badge clickable mở view data.
                        // Nếu chưa có → số thường monospace.
                        tr.col(|ui| {
                            if row.has_ai_data {
                                let label = format!("👁 #{}", row.invoice_no);
                                let btn = egui::Button::new(RichText::new(label)
                                    .color(Color32::from_rgb(70, 160, 230)).strong())
                                    .fill(Color32::from_rgba_unmultiplied(70, 130, 180, 60))
                                    .rounding(6.0);
                                if ui.add(btn)
                                    .on_hover_text("AI đã trích xuất xong — click để xem data")
                                    .clicked()
                                {
                                    self.open_view_data(row.id, &row.invoice_no);
                                }
                            } else {
                                ui.monospace(&row.invoice_no);
                            }
                        });
                        tr.col(|ui| {
                            ui.label(&row.folder_name)
                                .on_hover_text(&row.pdf_path);
                        });
                        // ── Trạng thái column — CHỈ status text (không có badge data) ──
                        // Patch 37.62: nếu status = Done và có so_to_khai → render badge
                        // "📋 Tờ khai #<số>" thay cho "Đã tạo tờ khai" generic.
                        tr.col(|ui| {
                            if row.cross_warning.is_some() {
                                ui.label(RichText::new("TRÙNG")
                                    .color(Color32::from_rgb(230, 80, 80)).strong());
                            } else if row.status == InvoiceStatus::Done {
                                if let Some(ref stt) = row.so_to_khai {
                                    // Badge "Tờ khai #<số>" — xanh lá đậm, bold
                                    let badge_bg = Color32::from_rgb(90, 180, 110);
                                    let badge_fg = Color32::WHITE;
                                    egui::Frame::none()
                                        .fill(badge_bg)
                                        .rounding(4.0)
                                        .inner_margin(egui::Margin::symmetric(8.0, 2.0))
                                        .show(ui, |ui| {
                                            ui.label(RichText::new(format!("📋 Tờ khai #{}", stt))
                                                .color(badge_fg).strong().size(12.5));
                                        });
                                } else {
                                    let fg = row.status.label_color(is_dark);
                                    ui.label(RichText::new(row.status.label_vi())
                                        .color(fg).strong());
                                }
                            } else {
                                let fg = row.status.label_color(is_dark);
                                ui.label(RichText::new(row.status.label_vi())
                                    .color(fg).strong());
                            }
                        });
                        tr.col(|ui| {
                            if let Some(w) = &row.cross_warning {
                                ui.label(RichText::new(format!("🚨 {}", w))
                                    .color(Color32::from_rgb(230, 80, 80)).small());
                            } else if let Some(err) = &row.error_message {
                                ui.label(RichText::new(format!("⚠ {}", err))
                                    .color(Color32::from_rgb(230, 100, 100))
                                    .small());
                            } else if let Some(step) = &row.current_step {
                                ui.horizontal(|ui| {
                                    if let Some(pct) = row.progress_pct {
                                        ui.add(egui::ProgressBar::new(pct / 100.0)
                                            .desired_width(80.0)
                                            .text(format!("{:.0}%", pct)));
                                    }
                                    ui.label(RichText::new(step).small().color(Color32::GRAY));
                                });
                            } else if let Some(done) = &row.done_at {
                                ui.label(RichText::new(format!("✓ {}", done))
                                    .color(Color32::from_rgb(90, 180, 110)).small());
                            }
                        });
                    });
                }
            });
    }

    pub fn ui_scan_confirm(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.pending_scan.take() else { return; };
        let mut decision: Option<bool> = None;

        egui::Window::new(format!("⚠ Xác nhận thêm vào {}", pending.flow.label_vi()))
            .collapsible(false).resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .fixed_size([600.0, 440.0])
            .show(ctx, |ui| {
                let total_size: u64 = pending.result.valid.iter()
                    .map(|f| f.total_size_bytes).sum();
                ui.label(RichText::new(format!(
                    "📁 {} folder hợp lệ  •  {} folder thiếu file  •  Tổng: {}",
                    pending.result.valid.len(),
                    pending.result.invalid.len(),
                    fmt_size(total_size),
                )).size(14.0));
                ui.add_space(6.0);

                if !pending.result.valid.is_empty() {
                    ui.label(RichText::new("✓ Folder hợp lệ (sẽ upload):").strong()
                        .color(Color32::from_rgb(90, 180, 110)));
                    egui::ScrollArea::vertical().id_source("valid")
                        .max_height(160.0).show(ui, |ui| {
                        for f in &pending.result.valid {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(f.carrier.as_str()).monospace()
                                    .color(Color32::from_rgb(90, 160, 220)));
                                ui.label(&f.folder_name);
                                ui.label(RichText::new(format!("({})", fmt_size(f.total_size_bytes)))
                                    .small().color(Color32::GRAY));
                            });
                        }
                    });
                }

                if !pending.result.invalid.is_empty() {
                    ui.add_space(6.0);
                    ui.label(RichText::new("⚠ Folder bị bỏ qua (thiếu file bắt buộc):").strong()
                        .color(Color32::from_rgb(230, 170, 60)));
                    egui::ScrollArea::vertical().id_source("invalid")
                        .max_height(100.0).show(ui, |ui| {
                        for e in &pending.result.invalid {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("✗").color(Color32::from_rgb(230, 100, 100)));
                                ui.label(&e.folder_name);
                                ui.label(RichText::new(format!("— {}", e.reason))
                                    .small().color(Color32::GRAY));
                            });
                        }
                    });
                }

                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let can_add = !pending.result.valid.is_empty();
                    ui.add_enabled_ui(can_add, |ui| {
                        if ui.button(RichText::new(format!(
                            "✅ Thêm {} invoice",
                            pending.result.valid.len()
                        )).size(14.0).color(Color32::from_rgb(60, 180, 90))).clicked() {
                            decision = Some(true);
                        }
                    });
                    if ui.button(RichText::new("❌ Huỷ").size(14.0)).clicked() {
                        decision = Some(false);
                    }
                });
            });

        match decision {
            Some(true) => {
                self.confirm_add_folders(pending.flow, pending.result.valid.clone());
            }
            Some(false) => {}
            None => { self.pending_scan = Some(pending); }
        }
    }

    fn ui_delete_confirm(&mut self, ctx: &egui::Context) {
        let Some(ids) = self.pending_delete.take() else { return; };
        let mut decision: Option<bool> = None;

        egui::Window::new("🗑  Xác nhận xoá")
            .collapsible(false).resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .fixed_size([460.0, 220.0])
            .show(ctx, |ui| {
                ui.label(RichText::new(format!("Xoá {} invoice khỏi danh sách?", ids.len()))
                    .size(14.0).strong());
                ui.label(RichText::new("⚠ File gốc trên máy KHÔNG bị xoá, chỉ xoá khỏi tool.")
                    .color(Color32::from_rgb(230, 170, 60)));
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("🗑  Xoá").color(Color32::from_rgb(230, 100, 100))
                        .size(14.0)).clicked() {
                        decision = Some(true);
                    }
                    if ui.button(RichText::new("Huỷ").size(14.0)).clicked() {
                        decision = Some(false);
                    }
                });
            });

        match decision {
            Some(true) => self.confirm_delete(ids),
            Some(false) => {}
            None => self.pending_delete = Some(ids),
        }
    }

    /// Modal tiến trình JOB (hiển thị khi current_session = Some).
    /// Show cả AI phase (batch Anthropic) + ECUS automation phase trong cùng 1 card.
    /// Có nút "Chi tiết" expand ra list per-invoice: status, time, error.
    pub fn ui_job_session_modal(&mut self, ctx: &egui::Context) {
        // Patch 37.63.36: pin / unpin cửa sổ tool AlwaysOnTop theo session state.
        //   - có session + chưa pin → pin + Focus (user thấy progress trên ECUS5)
        //   - hết session + đang pin → trả về Normal (user tiếp tục dùng app khác)
        let has_session = self.current_session.is_some();
        if has_session && !self.session_viewport_pinned {
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                egui::WindowLevel::AlwaysOnTop));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            self.session_viewport_pinned = true;
        } else if !has_session && self.session_viewport_pinned {
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                egui::WindowLevel::Normal));
            self.session_viewport_pinned = false;
        }

        if !has_session { return; }

        let mut close_now = false;
        let mut toggle_details = false;

        // Copy data ra để tránh borrow conflict khi render rows_all
        let (
            session_ids, skip_ecus, elapsed, batch_id, ai_stage, ai_done, ai_err, ai_total,
            ai_finished, cur_inv, cur_idx, cur_tot, cur_step, show_details, finished_at,
            step_idx, step_total, step_data,
        );
        {
            let s = self.current_session.as_ref().unwrap();
            session_ids = s.ids.clone();
            skip_ecus = s.skip_ecus;
            elapsed = s.elapsed_str();
            batch_id = s.ai_batch_id;
            ai_stage = s.ai_stage.clone();
            ai_done = s.ai_succeeded;
            ai_err = s.ai_errored;
            ai_total = s.ai_total;
            ai_finished = s.ai_finished;
            cur_inv = s.current_ecus_invoice.clone();
            cur_idx = s.current_ecus_idx;
            cur_tot = s.current_ecus_total;
            cur_step = s.current_ecus_step.clone();
            show_details = s.show_details;
            finished_at = s.finished_at;
            // Patch 37.18
            step_idx = s.current_step_idx;
            step_total = s.current_step_total;
            step_data = s.current_step_data.clone();
        }

        let all_done = finished_at.is_some();
        // Patch 37.35: Label mới cho AI-only phase — nói rõ đang đọc hồ sơ nào.
        let title = if all_done {
            "✅  JOB hoàn tất"
        } else if skip_ecus {
            "📊  Đang xử lý data từ hồ sơ (AWB / Invoice / Thông báo hàng đến)"
        } else {
            "⚡  Đang xử lý JOB"
        };

        // Patch 37.35: Đếm breakdown theo flow (XK/NK) cho header label.
        let (n_export_sel, n_import_sel) = {
            let mut xk = 0usize; let mut nk = 0usize;
            for id in &session_ids {
                if let Some(row) = self.rows_all.iter().find(|r| r.id == *id) {
                    match row.flow {
                        FlowType::Export => xk += 1,
                        FlowType::Import => nk += 1,
                    }
                }
            }
            (xk, nk)
        };

        // Patch 37.63.36 → 37.63.38: khi all_done precompute SUMMARY STATS (count + durations).
        // KHÔNG còn render list từng hồ sơ.
        let (done_count, err_count, warn_count, total_sec, avg_sec, median_sec): (usize, usize, usize, u64, u64, u64) = {
            let mut done = 0usize;
            let mut err = 0usize;
            let mut warn = 0usize;
            for id in &session_ids {
                if let Some(r) = self.rows_all.iter().find(|r| r.id == *id) {
                    match r.status {
                        InvoiceStatus::Done => done += 1,
                        InvoiceStatus::Error => err += 1,
                        InvoiceStatus::Warning => warn += 1,
                        _ => {}
                    }
                }
            }
            // Duration tổng từ started_at → finished_at
            let (total, avg, median) = if let Some(s) = self.current_session.as_ref() {
                let t_end = s.finished_at.unwrap_or_else(std::time::Instant::now);
                let total = t_end.saturating_duration_since(s.started_at).as_secs();
                // Tính per-invoice durations từ invoice_times (cộng hệ thống AI + ECUS mỗi invoice).
                // Dùng approach: sort theo start time, dur = next_start - this_start (invoice cuối → finished_at).
                let mut starts: Vec<std::time::Instant> = s.invoice_times.values().copied().collect();
                starts.sort();
                let mut durs: Vec<u64> = Vec::new();
                for (i, t_start) in starts.iter().enumerate() {
                    let t_next = starts.get(i + 1).copied().unwrap_or(t_end);
                    durs.push(t_next.saturating_duration_since(*t_start).as_secs());
                }
                let avg = if durs.is_empty() { 0 } else {
                    durs.iter().sum::<u64>() / durs.len() as u64
                };
                let median = if durs.is_empty() { 0 } else {
                    let mut sorted = durs.clone();
                    sorted.sort();
                    let mid = sorted.len() / 2;
                    if sorted.len() % 2 == 0 {
                        (sorted[mid - 1] + sorted[mid]) / 2
                    } else {
                        sorted[mid]
                    }
                };
                (total, avg, median)
            } else { (0, 0, 0) };
            (done, err, warn, total, avg, median)
        };

        // Patch 37.63.38: khi done → modal cố định 480×380 GIỮA màn hình.
        let window_size = if all_done {
            [480.0_f32, 380.0_f32]
        } else if show_details {
            [560.0_f32, 480.0_f32]
        } else {
            [460.0_f32, 300.0_f32]
        };

        // Patch 37.63.31 → 37.63.38: progress hiển thị top-right, result modal GIỮA màn hình.
        let (anchor_align, anchor_offset) = if all_done {
            (egui::Align2::CENTER_CENTER, egui::vec2(0.0_f32, 0.0_f32))
        } else {
            (egui::Align2::RIGHT_TOP, egui::vec2(-50.0_f32, 50.0_f32))
        };
        egui::Window::new(title)
            .collapsible(false).resizable(false)
            .anchor(anchor_align, anchor_offset)
            .order(egui::Order::Foreground)
            .fixed_size(window_size)
            .show(ctx, |ui| {
                // Patch 37.63.41: all_done mode — BỎ header row X + bỏ add_space,
                // "🏁 Hoàn tất" render sát window title để gọn.
                if !all_done {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("⏱ {}", elapsed))
                            .color(Color32::from_rgb(140, 170, 200)));
                        if let Some(bid) = batch_id {
                            ui.separator();
                            ui.label(RichText::new(format!("JOB #{}", bid)).strong());
                        }
                        ui.separator();
                        let breakdown = if n_export_sel > 0 && n_import_sel > 0 {
                            format!("{} invoice ({} XK + {} NK)",
                                session_ids.len(), n_export_sel, n_import_sel)
                        } else {
                            format!("{} invoice", session_ids.len())
                        };
                        ui.label(RichText::new(breakdown)
                            .color(Color32::from_rgb(140, 170, 200)));

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button(RichText::new("✕").size(14.0)
                                .color(Color32::from_rgb(220, 90, 90))).clicked() {
                                close_now = true;
                            }
                        });
                    });
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(8.0);
                }

                // ── Patch 37.63.36 → 37.63.38: all_done → render STATS (no detail list, no timer).
                if all_done {
                    let fmt = |sec: u64| -> String {
                        let m = sec / 60; let s = sec % 60;
                        if m > 0 { format!("{}m {:02}s", m, s) } else { format!("{}s", s) }
                    };

                    // Patch 37.63.41: "🏁 Hoàn tất" sát top (bỏ add_space + bỏ dòng X).
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("🏁  Hoàn tất").size(20.0).strong()
                            .color(Color32::from_rgb(90, 200, 120)));
                    });
                    ui.add_space(10.0_f32);

                    // Grid 2 cột: metric name | value
                    egui::Grid::new("job_result_stats")
                        .num_columns(2)
                        .spacing([24.0_f32, 12.0_f32])
                        .min_col_width(200.0_f32)
                        .show(ui, |ui| {
                            let label_color = Color32::from_rgb(160, 170, 190);
                            let val_size = 15.0_f32;

                            ui.label(RichText::new("Tổng số tờ khai xử lý")
                                .size(13.0).color(label_color));
                            ui.label(RichText::new(session_ids.len().to_string())
                                .size(val_size).strong()
                                .color(Color32::from_rgb(220, 230, 250)));
                            ui.end_row();

                            ui.label(RichText::new("✅ Thành công")
                                .size(13.0).color(label_color));
                            ui.label(RichText::new(done_count.to_string())
                                .size(val_size).strong()
                                .color(Color32::from_rgb(90, 200, 120)));
                            ui.end_row();

                            // Patch 37.63.41: chỉ show hàng Lỗi khi err_count > 0
                            if err_count > 0 {
                                ui.label(RichText::new("❌ Lỗi")
                                    .size(13.0).color(label_color));
                                ui.label(RichText::new(err_count.to_string())
                                    .size(val_size).strong()
                                    .color(Color32::from_rgb(230, 100, 100)));
                                ui.end_row();
                            }

                            if warn_count > 0 {
                                ui.label(RichText::new("⚠ Cảnh báo")
                                    .size(13.0).color(label_color));
                                ui.label(RichText::new(warn_count.to_string())
                                    .size(val_size).strong()
                                    .color(Color32::from_rgb(230, 170, 60)));
                                ui.end_row();
                            }

                            ui.label(RichText::new("⏱ Tổng thời gian")
                                .size(13.0).color(label_color));
                            ui.label(RichText::new(fmt(total_sec))
                                .size(val_size).strong()
                                .color(Color32::from_rgb(140, 190, 240)));
                            ui.end_row();

                            ui.label(RichText::new("Trung bình / tờ khai")
                                .size(13.0).color(label_color));
                            ui.label(RichText::new(fmt(avg_sec))
                                .size(val_size).strong()
                                .color(Color32::from_rgb(200, 210, 230)));
                            ui.end_row();

                            ui.label(RichText::new("Trung vị / tờ khai")
                                .size(13.0).color(label_color));
                            ui.label(RichText::new(fmt(median_sec))
                                .size(val_size).strong()
                                .color(Color32::from_rgb(200, 210, 230)));
                            ui.end_row();
                        });

                    ui.add_space(20.0_f32);
                    ui.separator();
                    ui.add_space(10.0_f32);

                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(egui::Button::new(
                                    RichText::new("✓ Đóng").size(13.5).strong()
                                        .color(Color32::WHITE))
                                    .fill(Color32::from_rgb(34, 139, 94))
                                    .min_size(egui::vec2(110.0_f32, 34.0_f32))
                                    .rounding(6.0_f32))
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked() { close_now = true; }
                            ui.add_space(8.0_f32);
                            ui.label(RichText::new("Tự đóng khi scheduler scan tiếp theo")
                                .size(11.0).color(Color32::GRAY).italics());
                        });
                    });

                    return;
                }

                // ── AI phase (Patch 37.36)
                // Anthropic Batches API trả kết quả toàn bộ batch 1 lần (không stream per-item),
                // nên không có progress "X/Y" thật trong lúc chờ. Chỉ hiển thị stage label.
                // Khi batch done thì ai_done/ai_total mới có ý nghĩa — in ngắn gọn ở cuối stage.
                let batch_total_hint = if ai_total > 0 { ai_total } else {
                    // Fallback: suy từ breakdown của flow hiện tại (XK trước, NK sau)
                    if n_export_sel > 0 { n_export_sel as i32 } else { n_import_sel as i32 }
                };
                let ai_label = match ai_stage.as_str() {
                    "submitted" => format!("AI: đã gửi lên Anthropic ({} invoice), chờ model đọc…", batch_total_hint),
                    "in_progress" => format!("AI: đang đọc PDF ({} invoice trong batch)…", batch_total_hint),
                    "done" => format!("AI: xong — {} thành công{}",
                        ai_done,
                        if ai_err > 0 { format!(", {} lỗi", ai_err) } else { String::new() }),
                    _ => "AI: chờ khởi tạo…".to_string(),
                };
                ui.label(RichText::new(ai_label).size(14.0).strong());
                // Spinner indeterminate khi đang chờ (submitted/in_progress) — không giả progress.
                if matches!(ai_stage.as_str(), "submitted" | "in_progress") {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(14.0));
                        ui.label(RichText::new("Batches API xử lý song song & trả về 1 lượt")
                            .size(11.0).color(Color32::from_rgb(140, 160, 190)));
                    });
                }

                // ── ECUS phase (nếu không skip)
                if !skip_ecus {
                    ui.add_space(14.0);
                    ui.separator();
                    ui.add_space(8.0);
                    let ecus_label = if !ai_finished {
                        "ECUS: đang chờ AI xong…".to_string()
                    } else if let Some(inv) = &cur_inv {
                        format!("ECUS: đang tạo tờ khai cho #{}  ({}/{})", inv, cur_idx, cur_tot)
                    } else if all_done {
                        "ECUS: hoàn tất".to_string()
                    } else {
                        "ECUS: chuẩn bị…".to_string()
                    };
                    ui.label(RichText::new(ecus_label).size(14.0).strong());
                    if !cur_step.is_empty() {
                        ui.add_space(3.0);
                        // Patch 37.18: step name + data (e.g. "↳ Mã loại hình → B11")
                        let step_line = if step_data.is_empty() {
                            format!("↳ {}", cur_step)
                        } else {
                            format!("↳ {} → {}", cur_step, step_data)
                        };
                        ui.label(RichText::new(step_line)
                            .color(Color32::from_rgb(140, 170, 200)));
                    }
                    // Patch 37.18: Progress bar HAI mức
                    //   - Dòng 1: tổng invoice trong batch (cur_idx / cur_tot)
                    //   - Dòng 2: step hiện tại trong invoice đang chạy (step_idx / step_total)
                    let ecus_pct = if cur_tot > 0 { cur_idx as f32 / cur_tot as f32 } else { 0.0 };
                    ui.add_space(4.0);
                    ui.add(egui::ProgressBar::new(ecus_pct)
                        .desired_width(if show_details { 680.0 } else { 500.0 })
                        .text(format!("Invoice {}/{}", cur_idx, cur_tot)));
                    if step_total > 0 {
                        ui.add_space(2.0);
                        let step_pct = (step_idx as f32 / step_total as f32).min(1.0);
                        ui.add(egui::ProgressBar::new(step_pct)
                            .desired_width(if show_details { 680.0 } else { 500.0 })
                            .text(format!("Step {}/{}", step_idx, step_total)));
                    }
                }

                ui.add_space(12.0);

                // ── Nút Chi tiết + Đóng
                ui.horizontal(|ui| {
                    let det_label = if show_details { "▲ Ẩn chi tiết" } else { "▼ Chi tiết" };
                    if ui.button(RichText::new(det_label).size(13.0)).clicked() {
                        toggle_details = true;
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if all_done {
                            if ui.button(RichText::new("✓ Đóng").size(13.0)
                                .color(Color32::from_rgb(90, 180, 110))).clicked() {
                                close_now = true;
                            }
                            let sec_left = 5_u64.saturating_sub(finished_at.unwrap().elapsed().as_secs());
                            ui.label(RichText::new(format!("tự đóng sau {}s", sec_left))
                                .color(Color32::GRAY).size(11.0));
                        } else {
                            if ui.button(RichText::new("Thu nhỏ").size(13.0)).clicked() {
                                close_now = true;   // chỉ đóng modal, session vẫn chạy nền
                            }
                        }
                    });
                });

                // ── Chi tiết panel (per-invoice list)
                if show_details {
                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(6.0);
                    ui.label(RichText::new("Chi tiết từng invoice:").strong());
                    ui.add_space(4.0);

                    egui::ScrollArea::vertical()
                        .max_height(220.0)
                        .show(ui, |ui| {
                            use egui_extras::{Column as EC, TableBuilder as TB};
                            TB::new(ui)
                                .striped(true)
                                .column(EC::exact(130.0))   // invoice_no
                                .column(EC::exact(130.0))   // status
                                .column(EC::exact(80.0))    // time
                                .column(EC::remainder())    // message
                                .header(22.0, |mut h| {
                                    h.col(|ui| { ui.strong("Invoice"); });
                                    h.col(|ui| { ui.strong("Trạng thái"); });
                                    h.col(|ui| { ui.strong("Thời gian"); });
                                    h.col(|ui| { ui.strong("Ghi chú"); });
                                })
                                .body(|mut body| {
                                    // lookup rows by session ids, giữ thứ tự ids
                                    for id in &session_ids {
                                        let Some(r) = self.rows_all.iter().find(|r| r.id == *id) else { continue; };
                                        // Patch 37.62: popup kết quả — nếu Done + có STT → hiện "📋 Tờ khai #<số>"
                                        let done_label: String = match &r.so_to_khai {
                                            Some(stt) => format!("📋 Tờ khai #{}", stt),
                                            None => "✅ Đã tạo tờ khai".to_string(),
                                        };
                                        let (status_label, status_color): (String, Color32) = match r.status {
                                            InvoiceStatus::Done => (done_label, Color32::from_rgb(90, 180, 110)),
                                            InvoiceStatus::Ready => ("☑ Sẵn sàng ECUS".into(), Color32::from_rgb(130, 180, 250)),
                                            InvoiceStatus::EcusProcessing => ("⚙ Đang tạo…".into(), Color32::from_rgb(220, 160, 70)),
                                            InvoiceStatus::AiProcessing | InvoiceStatus::Queued =>
                                                ("🔄 Đang chờ AI".into(), Color32::from_rgb(220, 160, 70)),
                                            InvoiceStatus::Error => ("❌ Lỗi".into(), Color32::from_rgb(220, 90, 90)),
                                            _ => ("…".into(), Color32::GRAY),
                                        };
                                        let time_str = self.current_session.as_ref()
                                            .and_then(|s| s.invoice_times.get(id))
                                            .map(|t| format!("{}s", t.elapsed().as_secs()))
                                            .unwrap_or_else(|| "—".into());
                                        let msg = r.error_message.clone().unwrap_or_default();

                                        body.row(20.0, |mut row| {
                                            row.col(|ui| { ui.label(&r.invoice_no); });
                                            row.col(|ui| {
                                                ui.label(RichText::new(status_label).color(status_color));
                                            });
                                            row.col(|ui| { ui.label(time_str); });
                                            row.col(|ui| {
                                                ui.label(RichText::new(msg)
                                                    .color(Color32::from_rgb(200, 100, 100))
                                                    .size(11.5));
                                            });
                                        });
                                    }
                                });
                        });
                }
            });

        if toggle_details {
            if let Some(s) = self.current_session.as_mut() {
                s.show_details = !s.show_details;
            }
        }
        if close_now {
            self.current_session = None;
        }
        // Repaint để đồng hồ elapsed đếm mượt
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
    }

    /// Render floating mini popup trong mini_mode (thay cho toàn bộ main UI).
    /// Luôn ở góc phải trên màn hình, always-on-top, drag được.
    /// 2 nút: Tạm dừng/Tiếp tục (toggle) và Ngưng tự động.
    fn ui_mini_popup(&mut self, ctx: &egui::Context) {
        // Snapshot data từ session để render
        let (elapsed, batch_id, ai_err, ai_total, cur_inv, cur_idx, cur_tot, cur_step,
             step_idx, step_total, step_data);
        if let Some(s) = self.current_session.as_ref() {
            elapsed = s.elapsed_str();
            batch_id = s.ai_batch_id;
            ai_err = s.ai_errored;
            ai_total = s.ai_total;
            cur_inv = s.current_ecus_invoice.clone();
            cur_idx = s.current_ecus_idx;
            cur_tot = s.current_ecus_total;
            cur_step = s.current_ecus_step.clone();
            step_idx = s.current_step_idx;
            step_total = s.current_step_total;
            step_data = s.current_step_data.clone();
        } else {
            elapsed = "00:00".into();
            batch_id = None;
            ai_err = 0; ai_total = 0;
            cur_inv = None; cur_idx = 0; cur_tot = 0; cur_step = String::new();
            step_idx = 0; step_total = 0; step_data = String::new();
        }

        // ── Patch 37.19: Theme-aware colors ──
        let is_dark = self.is_dark;
        let bg_color = if is_dark {
            Color32::from_rgb(28, 32, 42)       // dark navy
        } else {
            Color32::from_rgb(252, 252, 254)    // off-white
        };
        let text_primary = if is_dark {
            Color32::from_rgb(230, 235, 245)
        } else {
            Color32::from_rgb(25, 30, 42)       // dark text cho light theme
        };
        let text_secondary = if is_dark {
            Color32::from_rgb(170, 185, 210)
        } else {
            Color32::from_rgb(85, 95, 115)
        };
        // Title bar: tím đậm hơn cho light theme (contrast tốt với white text),
        // nhẹ hơn cho dark theme (không bị chói).
        let title_bar_color = if is_dark {
            Color32::from_rgb(110, 75, 190)      // tím medium cho dark theme
        } else {
            Color32::from_rgb(120, 82, 210)      // tím đậm hơn chút cho light theme
        };
        let border_color = title_bar_color;

        egui::CentralPanel::default()
            .frame(egui::Frame::default()
                .fill(bg_color)
                .stroke(egui::Stroke::new(1.5_f32, border_color))
                .inner_margin(egui::Margin::same(0.0)))
            .show(ctx, |ui| {
                // ═══ Title bar (drag handle) + nút Ngưng tự động inline ═══
                // Patch 37.19: Bỏ label "Đang chạy" (form hiện = đang chạy),
                //              đưa nút Ngưng tự động lên header ở vị trí phải.
                let bar = egui::Frame::default()
                    .fill(title_bar_color)
                    .inner_margin(egui::Margin::symmetric(14.0, 6.0));
                let mut stop_clicked = false;
                let bar_resp = bar.show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("⚡  ĐANG TỰ ĐỘNG TẠO TỜ KHAI")
                            .size(13.5).strong().color(Color32::WHITE));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            // Nút Ngưng tự động ngay trên header
                            if ui.add(egui::Button::new(RichText::new("⏹  Ngưng tự động")
                                .size(12.5).color(Color32::WHITE).strong())
                                .fill(Color32::from_rgb(220, 90, 90))
                                .min_size(egui::vec2(140.0, 26.0))
                                .rounding(4.0))
                                .clicked()
                            {
                                stop_clicked = true;
                            }
                        });
                    });
                }).response;
                if stop_clicked {
                    self.action_auto_stop();
                    ctx.request_repaint();
                    return;
                }
                // Patch 37.21: Drag CHỈ ở phần bên trái (title area), KHÔNG overlay nút Stop.
                // Nút Stop nằm bên phải, chiếm ~160px (140 button + 20 padding).
                // Interact đè lên button → eat click; nên drag_rect = bar - right 170px.
                let drag_rect = egui::Rect::from_min_max(
                    bar_resp.rect.min,
                    egui::pos2(bar_resp.rect.right() - 170.0, bar_resp.rect.bottom()),
                );
                let drag_resp = ui.interact(drag_rect, egui::Id::new("mini_drag"),
                    egui::Sense::drag());
                if drag_resp.drag_started() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }

                ui.add_space(10.0);

                // ═══ Thông tin JOB ═══
                ui.horizontal(|ui| {
                    ui.add_space(16.0);
                    ui.label(RichText::new(format!("⏱  {}", elapsed))
                        .size(13.0).color(text_secondary));
                    if let Some(bid) = batch_id {
                        ui.separator();
                        ui.label(RichText::new(format!("JOB #{}", bid))
                            .size(13.0).color(text_primary).strong());
                    }
                    ui.separator();
                    ui.label(RichText::new(format!("{} invoice", ai_total))
                        .size(13.0).color(text_secondary));
                });

                ui.add_space(10.0);

                // ═══ Invoice hiện tại + bước ═══
                ui.horizontal(|ui| {
                    ui.add_space(16.0);
                    let label = if let Some(inv) = &cur_inv {
                        format!("📄 Invoice #{}   ({}/{})", inv, cur_idx, cur_tot)
                    } else {
                        format!("⏳ Chuẩn bị...  ({} invoice)", ai_total)
                    };
                    ui.label(RichText::new(label).size(14.5).strong().color(text_primary));
                });
                if !cur_step.is_empty() {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.add_space(32.0);
                        // Patch 37.58: Gộp "Step X/Y" inline (thay cho progress bar đã bỏ)
                        let step_prefix = if step_total > 0 {
                            format!("↳ Step {}/{}: ", step_idx, step_total)
                        } else {
                            "↳ ".to_string()
                        };
                        let step_line = if step_data.is_empty() {
                            format!("{}{}", step_prefix, cur_step)
                        } else {
                            format!("{}{} → {}", step_prefix, cur_step, step_data)
                        };
                        ui.label(RichText::new(step_line)
                            .size(12.5).color(text_secondary));
                    });
                }

                ui.add_space(8.0);
                // Patch 37.58: BỎ 2 progress bar để popup gọn, không che dialog ECUS.
                if ai_err > 0 {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.add_space(16.0);
                        ui.label(RichText::new(format!("⚠ {} lỗi trong batch", ai_err))
                            .color(Color32::from_rgb(230, 150, 70)).size(12.0));
                    });
                }

                ui.add_space(8.0);

                // ═══ Patch 36: CPU + RAM usage ═══
                // Patch 37.19: bỏ nút Ngưng tự động ở bottom (đã chuyển lên header).
                self.sysmon.refresh();
                let s = &self.sysmon.snapshot;
                let mem_pct_sys = if s.total_mem_mb > 0.0 {
                    s.used_mem_mb / s.total_mem_mb * 100.0
                } else { 0.0 };

                ui.horizontal(|ui| {
                    ui.add_space(16.0);
                    ui.label(RichText::new(format!(
                        "📊 Tool: CPU {:.1}%  ·  RAM {:.0} MB",
                        s.proc_cpu, s.proc_mem_mb
                    )).size(11.5).color(text_secondary));
                });
                ui.horizontal(|ui| {
                    ui.add_space(16.0);
                    ui.label(RichText::new(format!(
                        "🖥 Máy: CPU {:.1}%  ·  RAM {:.1}/{:.1} GB ({:.0}%)",
                        s.cpu_global, s.used_mem_mb / 1024.0, s.total_mem_mb / 1024.0, mem_pct_sys
                    )).size(11.5).color(text_secondary));
                });

                // Bottom padding ~10px — Patch 37.19 yêu cầu Máy: CPU cách đáy ~10px
                ui.add_space(10.0);
            });

        ctx.request_repaint_after(std::time::Duration::from_millis(500));
    }

    /// Patch 37.20: Popup kết quả sau khi auto mode kết thúc.
    /// Hiển thị: tổng thời gian · success/error · median + avg tgian xử lý 1 invoice.
    fn ui_auto_result_popup(&mut self, ctx: &egui::Context) {
        let Some(res) = self.auto_result_popup.as_ref() else { return; };
        let mut close = false;

        let total_s = res.total_elapsed.as_secs();
        let median_s = res.median_sec();
        let avg_s = res.avg_sec();
        let n_success = res.n_success;
        let n_error = res.n_error;
        let n_total = res.n_total;

        egui::Window::new("🏁  Hoàn tất tạo tờ khai tự động")
            .collapsible(false).resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .fixed_size([480.0, 300.0])
            .show(ctx, |ui| {
                ui.add_space(8.0);
                ui.vertical_centered(|ui| {
                    ui.heading(RichText::new(format!(
                        "{} / {} tờ khai thành công",
                        n_success, n_total
                    )).color(if n_error == 0 {
                        Color32::from_rgb(90, 180, 110)
                    } else {
                        Color32::from_rgb(220, 160, 70)
                    }));
                    if n_error > 0 {
                        ui.add_space(4.0);
                        ui.label(RichText::new(format!("⚠ {} tờ khai lỗi", n_error))
                            .color(Color32::from_rgb(220, 90, 90)).size(13.5));
                    }
                });
                ui.add_space(14.0);
                ui.separator();
                ui.add_space(8.0);

                // Stats grid — 2 cột
                egui::Grid::new("auto_result_grid")
                    .num_columns(2).spacing([20.0, 8.0])
                    .striped(true)
                    .show(ui, |ui| {
                        ui.label(RichText::new("⏱  Tổng thời gian:").size(13.5));
                        ui.label(RichText::new(fmt_mmss(total_s)).size(13.5).strong()
                            .color(Color32::from_rgb(130, 180, 250)));
                        ui.end_row();

                        ui.label(RichText::new("📊  Trung vị / invoice:").size(13.5));
                        ui.label(RichText::new(fmt_mmss(median_s)).size(13.5).strong());
                        ui.end_row();

                        ui.label(RichText::new("📈  Trung bình / invoice:").size(13.5));
                        ui.label(RichText::new(fmt_mmss(avg_s)).size(13.5));
                        ui.end_row();

                        ui.label(RichText::new("📄  Số tờ khai:").size(13.5));
                        ui.label(RichText::new(format!("{}", n_total)).size(13.5));
                        ui.end_row();
                    });

                ui.add_space(16.0);
                ui.vertical_centered(|ui| {
                    if ui.add(egui::Button::new(RichText::new("✓  Đóng").size(14.0)
                        .color(Color32::WHITE).strong())
                        .fill(Color32::from_rgb(90, 180, 110))
                        .min_size(egui::vec2(140.0, 34.0)))
                        .clicked()
                    {
                        close = true;
                    }
                    ui.add_space(4.0);
                    // Auto-close sau 30s để tránh popup đứng mãi
                    let sec_left = 30_u64.saturating_sub(res.shown_at.elapsed().as_secs());
                    ui.label(RichText::new(format!("tự đóng sau {}s", sec_left))
                        .color(Color32::GRAY).size(11.0));
                    if sec_left == 0 { close = true; }
                });
            });

        if close {
            self.auto_result_popup = None;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
    }

    /// Patch 37.18: Popup xác nhận khi có invoice đã "Done" trong selection.
    /// 3 lựa chọn:
    ///   - "Tạo lại tất cả" (bao gồm invoice đã Done — force)
    ///   - "Bỏ qua invoice đã tạo" (chỉ chạy invoice chưa Done)
    ///   - "Huỷ" (đóng popup, không làm gì)
    /// Nếu TẤT CẢ invoice chọn đều đã Done và user chọn "Bỏ qua" → không có gì để chạy, chỉ đóng popup.
    fn ui_done_confirm_popup(&mut self, ctx: &egui::Context) {
        let Some((all_ids, done_ids, is_auto)) = self.pending_done_confirm.take() else { return; };
        let mut decision: Option<&str> = None;  // "redo_all" | "skip_done" | "cancel"

        // Lấy invoice_no list để hiển thị cho user
        let done_nos: Vec<String> = self.rows_all.iter()
            .filter(|r| done_ids.contains(&r.id))
            .map(|r| format!("#{}", r.invoice_no))
            .collect();
        let all_are_done = done_ids.len() == all_ids.len();

        egui::Window::new("⚠  Invoice đã tạo tờ khai")
            .collapsible(false).resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .fixed_size([520.0, 320.0])
            .show(ctx, |ui| {
                ui.add_space(6.0);
                ui.vertical_centered(|ui| {
                    ui.heading(RichText::new(format!(
                        "{} invoice đã tạo tờ khai thành công",
                        done_ids.len()
                    )).color(Color32::from_rgb(220, 160, 70)));
                });
                ui.add_space(10.0);

                // List invoice đã done (tối đa 5, còn lại show "..." )
                let shown: Vec<_> = done_nos.iter().take(5).cloned().collect();
                let extra = done_nos.len().saturating_sub(5);
                let list_str = if extra > 0 {
                    format!("{} + {} khác", shown.join(", "), extra)
                } else {
                    shown.join(", ")
                };
                ui.label(RichText::new(list_str).size(13.0)
                    .color(Color32::from_rgb(130, 180, 250)));

                ui.add_space(12.0);
                if all_are_done {
                    ui.label(RichText::new(
                        "Tất cả invoice bạn chọn đều đã tạo tờ khai rồi. \
                         Chọn 'Tạo lại tất cả' để chạy ghi đè, hoặc 'Huỷ' để bỏ qua."
                    ).size(13.0));
                } else {
                    ui.label(RichText::new(format!(
                        "Còn {} invoice chưa tạo. Bạn muốn:",
                        all_ids.len() - done_ids.len()
                    )).size(13.0));
                }

                ui.add_space(14.0);
                ui.vertical(|ui| {
                    if ui.add_sized([480.0, 32.0],
                        egui::Button::new(RichText::new("↻  Tạo lại tất cả (bao gồm đã Done)").size(13.5)
                            .color(Color32::from_rgb(220, 160, 70)))
                    ).clicked() { decision = Some("redo_all"); }
                    ui.add_space(4.0);
                    if !all_are_done {
                        if ui.add_sized([480.0, 32.0],
                            egui::Button::new(RichText::new("⏭  Bỏ qua invoice đã tạo, chỉ chạy invoice mới").size(13.5)
                                .color(Color32::from_rgb(130, 180, 250)))
                        ).clicked() { decision = Some("skip_done"); }
                        ui.add_space(4.0);
                    }
                    if ui.add_sized([480.0, 32.0],
                        egui::Button::new(RichText::new("✕  Huỷ").size(13.5)
                            .color(Color32::from_rgb(180, 180, 180)))
                    ).clicked() { decision = Some("cancel"); }
                });
            });

        match decision {
            Some("redo_all") => {
                // Force = true, chạy tất cả
                if is_auto {
                    self.pending_step_choice = Some((all_ids, true, true));
                } else {
                    self.pending_step_choice = Some((all_ids, true, false));
                }
            }
            Some("skip_done") => {
                let non_done: Vec<i64> = all_ids.iter()
                    .filter(|id| !done_ids.contains(id))
                    .copied()
                    .collect();
                if non_done.is_empty() {
                    self.flash("Không có invoice nào để chạy", Color32::from_rgb(180, 180, 180));
                } else {
                    self.pending_step_choice = Some((non_done, false, is_auto));
                }
            }
            Some("cancel") => {}
            _ => { self.pending_done_confirm = Some((all_ids, done_ids, is_auto)); }
        }
    }

    /// Popup hỏi bắt đầu từ step nào khi chạy ECUS automation.
    fn ui_step_choice_popup(&mut self, ctx: &egui::Context) {
        let Some((ids, force, is_auto)) = self.pending_step_choice.take() else { return; };
        let mut chosen: Option<EcusStartStep> = None;
        let mut cancelled = false;

        egui::Window::new("🚀  Bắt đầu từ bước nào?")
            .collapsible(false).resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .fixed_size([420.0, 300.0])
            .show(ctx, |ui| {
                ui.add_space(6.0);
                ui.label(RichText::new(format!(
                    "Chạy {} invoice. Chọn bước bắt đầu:",
                    ids.len()
                )).size(14.0));
                ui.add_space(10.0);

                for &step in EcusStartStep::all() {
                    let label = match step {
                        EcusStartStep::Full => "▶  Từ đầu (tạo mới tờ khai)",
                        EcusStartStep::VanDon => "📦  Vận đơn",
                        EcusStartStep::HoaDon => "🧾  Hóa đơn",
                        EcusStartStep::VanChuyen => "🚢  Vận chuyển (chỉ Xuất)",
                        EcusStartStep::DanhSachHang => "📋  Danh sách hàng (Import Excel)",
                    };
                    if ui.add_sized(
                        [380.0, 32.0],
                        egui::Button::new(RichText::new(label).size(14.0))
                    ).clicked() {
                        chosen = Some(step);
                    }
                    ui.add_space(2.0);
                }

                ui.add_space(8.0);
                if ui.button(RichText::new("Huỷ").size(13.0)
                    .color(Color32::from_rgb(180, 180, 180))).clicked() {
                    cancelled = true;
                }
            });

        if let Some(step) = chosen {
            // Nếu chạy từ step (không phải Full) → check form tờ khai đã mở chưa
            if step != EcusStartStep::Full {
                if !crate::sysmon::is_ecus5_form_open() {
                    self.ecus_not_running_popup = true;
                    self.ecus_form_not_open = true;
                    return;
                }
            }
            self.ecus_start_step = step;
            if is_auto {
                self.start_auto_mode();
            } else {
                self.start_processing(ids, force, step);
            }
        } else if !cancelled {
            // Chưa chọn gì → giữ popup mở
            self.pending_step_choice = Some((ids, force, is_auto));
        }
        // cancelled → popup đóng, không làm gì
    }

    /// Popup cảnh báo khi user bấm Auto / Xử lý ECUS mà ECUS5-VNACCS chưa mở,
    /// hoặc khi chạy từ step nhưng form tờ khai chưa mở.
    pub fn ui_ecus_not_running_popup(&mut self, ctx: &egui::Context) {
        if !self.ecus_not_running_popup { return; }
        let mut close = false;
        let is_form_check = self.ecus_form_not_open;

        let title = if is_form_check {
            "⚠ Chưa mở form Tờ khai"
        } else {
            "⚠ ECUS5 chưa mở"
        };

        egui::Window::new(title)
            .collapsible(false).resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .fixed_size([480.0, 240.0])
            .show(ctx, |ui| {
                ui.add_space(6.0);
                if is_form_check {
                    // Case: ECUS5 đang chạy nhưng form tờ khai chưa mở → chạy từ step không hợp lý
                    ui.vertical_centered(|ui| {
                        ui.heading(RichText::new("Chưa mở form Tờ khai trên ECUS5")
                            .color(Color32::from_rgb(220, 150, 60)));
                    });
                    ui.add_space(10.0);
                    ui.label(RichText::new(
                        "Bạn đang chọn chạy từ bước cụ thể (không phải 'Từ đầu').\n\
                         Điều này yêu cầu form 'Tờ khai xuất khẩu' hoặc 'Tờ khai nhập khẩu' \
                         đã được mở sẵn trên ECUS5."
                    ).size(13.5));
                    ui.add_space(6.0);
                    ui.label(RichText::new(
                        "Vui lòng mở form tờ khai trước (menu Tờ khai → Đăng ký mới), \
                         hoặc chọn 'Từ đầu' ở ComboBox bắt đầu từ."
                    ).color(Color32::from_rgb(150, 160, 180)).size(12.5));
                } else {
                    // Case: ECUS5 chưa mở
                    ui.vertical_centered(|ui| {
                        ui.heading(RichText::new("Chưa phát hiện ECUS5-VNACCS đang chạy")
                            .color(Color32::from_rgb(220, 90, 90)));
                    });
                    ui.add_space(10.0);
                    ui.label(RichText::new(
                        "Vui lòng mở ECUS5-VNACCS 2018 (Thái Sơn) và đăng nhập vào \
                         hệ thống trước khi bấm 'Tự động tạo tờ khai' hoặc 'Xử lý đã chọn'."
                    ).size(13.5));
                    ui.add_space(6.0);
                    ui.label(RichText::new(
                        "Nếu bạn chỉ muốn chạy AI đọc PDF (không tạo tờ khai), \
                         hãy tick ☑ 'Chỉ chạy AI (bỏ qua ECUS)' trên toolbar."
                    ).color(Color32::from_rgb(150, 160, 180)).size(12.5));
                }
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("🔄  Kiểm tra lại").size(14.0)
                        .color(Color32::from_rgb(130, 180, 250))).clicked() {
                        if is_form_check {
                            if crate::sysmon::is_ecus5_form_open() {
                                close = true;
                                self.flash("Đã phát hiện form tờ khai — bấm lại nút Auto/Xử lý",
                                           Color32::from_rgb(90, 180, 110));
                            } else {
                                self.flash("Vẫn chưa thấy form tờ khai — mở form trên ECUS5 và thử lại",
                                           Color32::from_rgb(220, 150, 60));
                            }
                        } else {
                            if crate::sysmon::is_ecus5_running() {
                                close = true;
                                self.flash("Đã phát hiện ECUS5 — bấm lại nút Auto/Xử lý",
                                           Color32::from_rgb(90, 180, 110));
                            } else {
                                self.flash("Vẫn chưa thấy ECUS5 — mở app và thử lại",
                                           Color32::from_rgb(220, 150, 60));
                            }
                        }
                    }
                    if ui.button(RichText::new("Đóng").size(14.0)).clicked() {
                        close = true;
                    }
                });
            });

        if close {
            self.ecus_not_running_popup = false;
            self.ecus_form_not_open = false;
        }
    }

    /// Patch 37.44: Popup khi ECUS5 bản mới hơn tool support — yêu cầu IT update tool.
    pub fn ui_ecus_version_unsupported_popup(&mut self, ctx: &egui::Context) {
        let Some(ver) = self.ecus_version_unsupported_popup.clone() else { return; };
        let mut close = false;
        egui::Window::new("⚠ ECUS5 đã cập nhật giao diện mới")
            .collapsible(false).resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .fixed_size([520.0, 260.0])
            .show(ctx, |ui| {
                ui.add_space(8.0);
                ui.vertical_centered(|ui| {
                    ui.heading(RichText::new("ECUS5 đã cập nhật phiên bản mới")
                        .color(Color32::from_rgb(220, 90, 90)));
                });
                ui.add_space(12.0);
                ui.label(RichText::new(format!(
                    "Phát hiện ECUS5-VNACCS phiên bản: {}\n\
                     Tool hiện chỉ hỗ trợ: 6.0.264, 6.0.268.",
                    ver
                )).size(13.5));
                ui.add_space(8.0);
                ui.label(RichText::new(
                    "Giao diện dialog 'Nhập danh sách hàng từ file Excel' có thể đã \
                     thay đổi ở bản này → tool không thể tự động nhập dữ liệu.\n\n\
                     Vui lòng liên hệ IT để cập nhật tool (gửi screenshot dialog + \
                     thông tin version để IT update locator mới)."
                ).color(Color32::from_rgb(200, 200, 210)).size(12.5));
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Đã hiểu — Đóng").size(14.0)
                        .color(Color32::from_rgb(220, 150, 60))).clicked() {
                        close = true;
                    }
                });
            });
        if close { self.ecus_version_unsupported_popup = None; }
    }

    fn ui_force_confirm(&mut self, ctx: &egui::Context) {
        let Some(ids) = self.pending_force.take() else { return; };
        let mut decision: Option<bool> = None;

        egui::Window::new("↻  Xác nhận Force xử lý lại")
            .collapsible(false).resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .fixed_size([460.0, 200.0])
            .show(ctx, |ui| {
                ui.label(RichText::new(format!(
                    "Có {} invoice đã Done. Chạy lại sẽ xoá data AI cũ + chạy lại ECUS.",
                    ids.len()
                )).size(14.0));
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("↻ Chạy lại").size(14.0)
                        .color(Color32::from_rgb(220, 160, 70))).clicked() {
                        decision = Some(true);
                    }
                    if ui.button(RichText::new("Huỷ").size(14.0)).clicked() {
                        decision = Some(false);
                    }
                });
            });

        match decision {
            Some(true) => {
                if !self.skip_ecus {
                    // Hỏi step trước khi chạy
                    self.pending_step_choice = Some((ids, true, false));
                } else {
                    self.start_processing(ids, true, EcusStartStep::Full);
                }
            }
            Some(false) => {}
            None => self.pending_force = Some(ids),
        }
    }

    pub fn ui_overwrite_confirm(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.pending_overwrite.take() else { return; };
        let flow = pending.flow;
        let duplicates = pending.duplicates;
        let fresh = pending.fresh;
        let n_dup = duplicates.len();
        let n_fresh = fresh.len();
        let mut decision: Option<&str> = None;

        egui::Window::new(format!("⚠ Có {} folder đã tồn tại", n_dup))
            .collapsible(false).resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .default_width(560.0)
            .show(ctx, |ui| {
                ui.label(RichText::new("Các folder sau đã có trong hệ thống:")
                    .size(13.0).strong());
                ui.add_space(6.0);

                egui::ScrollArea::vertical()
                    .max_height(220.0)
                    .show(ui, |ui| {
                        for f in &duplicates {
                            ui.horizontal(|ui| {
                                ui.label("•");
                                ui.label(RichText::new(&f.folder_name).monospace()
                                    .color(Color32::from_rgb(220, 160, 70)));
                                ui.label(RichText::new(format!("(invoice #{})", &f.tentative_invoice_no))
                                    .small().color(Color32::GRAY));
                            });
                        }
                    });

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(6.0);

                if n_fresh > 0 {
                    ui.label(RichText::new(format!("+ {} folder mới chưa có", n_fresh))
                        .color(Color32::from_rgb(90, 180, 110)));
                }
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    if ui.button(RichText::new(format!("⚠  Ghi đè ({} trùng + {} mới)", n_dup, n_fresh))
                        .size(13.0).color(Color32::from_rgb(220, 160, 70))).clicked() {
                        decision = Some("overwrite");
                    }
                    if ui.button(RichText::new(format!("Chỉ thêm {} mới (bỏ qua trùng)", n_fresh))
                        .size(13.0)).clicked() {
                        decision = Some("skip");
                    }
                    if ui.button(RichText::new("Huỷ").size(13.0)).clicked() {
                        decision = Some("cancel");
                    }
                });

                ui.add_space(4.0);
                ui.label(RichText::new(
                    "Ghi đè: xoá data AI/trạng thái cũ, reset về \"chưa xử lý\". \
                     Bỏ qua trùng: giữ nguyên invoice cũ, chỉ thêm mới."
                ).small().color(Color32::GRAY));
            });

        match decision {
            Some("overwrite") => {
                // Gửi tất cả (trùng + mới) với overwrite=true
                let mut all = duplicates;
                all.extend(fresh);
                self.send_add_folders(flow, all, true);
            }
            Some("skip") => {
                // Chỉ gửi folder mới
                self.send_add_folders(flow, fresh, false);
            }
            Some("cancel") => {} // không làm gì
            None => {
                // User chưa click gì → giữ dialog
                self.pending_overwrite = Some(PendingOverwrite { flow, duplicates, fresh });
            }
            _ => {}
        }
    }

    pub fn open_view_data(&mut self, invoice_id: i64, invoice_no: &str) {
        let (pretty, err) = match self.db.get_ai_data_json(invoice_id) {
            Ok(Some(raw)) if !raw.is_empty() => {
                match serde_json::from_str::<serde_json::Value>(&raw)
                    .and_then(|v| serde_json::to_string_pretty(&v))
                {
                    Ok(p) => (p, None),
                    Err(_) => (raw, Some("JSON malformed — hiển thị raw".into())),
                }
            }
            Ok(_) => (String::new(), Some("Invoice chưa có AI data (chưa xử lý hoặc còn đang chạy)".into())),
            Err(e) => (String::new(), Some(format!("Đọc DB lỗi: {}", e))),
        };
        self.view_data_dialog = Some(ViewDataDialog {
            invoice_no: invoice_no.to_string(),
            status_text: "AI data (từ Claude Batches API)".into(),
            pretty_json: pretty,
            error_message: err,
        });
    }

    pub fn ui_view_data(&mut self, ctx: &egui::Context) {
        let Some(dlg) = &self.view_data_dialog else { return; };
        let invoice_no = dlg.invoice_no.clone();
        let status_text = dlg.status_text.clone();
        let json = dlg.pretty_json.clone();
        let err = dlg.error_message.clone();
        let mut open = true;

        egui::Window::new(format!("👁 AI Data — Invoice #{}", invoice_no))
            .open(&mut open).collapsible(false).resizable(true)
            .default_size(egui::vec2(720.0, 560.0))
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.label(RichText::new(&status_text).color(Color32::GRAY).small());
                ui.add_space(6.0);

                if let Some(e) = &err {
                    ui.colored_label(Color32::from_rgb(230, 170, 60), format!("⚠ {}", e));
                    ui.add_space(6.0);
                }

                if !json.is_empty() {
                    ui.horizontal(|ui| {
                        if ui.button("📋 Copy JSON").clicked() {
                            ui.output_mut(|o| o.copied_text = json.clone());
                        }
                        ui.label(RichText::new(format!("{} ký tự", json.len())).small().color(Color32::GRAY));
                    });
                    ui.separator();
                    egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut json.as_str())
                                .code_editor()
                                .desired_width(f32::INFINITY)
                                .desired_rows(24)
                        );
                    });
                }
            });
        if !open { self.view_data_dialog = None; }
    }

    fn ui_session_expired(&mut self, ctx: &egui::Context, started: std::time::Instant) {
        let elapsed = started.elapsed().as_secs();
        let remaining = 3i64 - elapsed as i64;
        let countdown_text = if remaining > 0 {
            format!("Sẽ chuyển về đăng nhập trong {}s...", remaining)
        } else {
            "Đang chuyển...".to_string()
        };

        egui::Window::new("🔒 Phiên hết hạn")
            .collapsible(false).resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(8.0);
                    ui.heading(RichText::new("Phiên đăng nhập hết hạn")
                        .color(Color32::from_rgb(220, 90, 90)));
                    ui.add_space(6.0);
                    ui.label("Vui lòng đăng nhập lại");
                    ui.add_space(12.0);
                    ui.label(RichText::new(&countdown_text).size(16.0)
                        .color(Color32::from_rgb(230, 170, 60)));
                    ui.add_space(8.0);
                });
            });
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
    }

    pub fn ui_header_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("🛃  Tool nhập Tờ khai Hải quan")
                .size(13.0).color(Color32::from_rgb(70, 130, 180)).strong());

            ui.add_space(14.0);
            ui.separator();

            let total = self.rows_all.len();
            let n_imp = self.rows_all.iter().filter(|r| r.flow == FlowType::Import).count();
            let n_exp = self.rows_all.iter().filter(|r| r.flow == FlowType::Export).count();
            ui.label(RichText::new(format!("📊 Tổng {}  (📥 {} nhập, 📤 {} xuất)",
                total, n_imp, n_exp))
                .size(12.0).color(Color32::from_rgb(150, 170, 200)));

            ui.add_space(12.0);
            if ui.button(RichText::new("📁 Thêm folder").size(12.0)).clicked() {
                // Add folder sẽ hỏi flow qua popup chọn khi drop,
                // click button này thì mặc định hỏi file picker + popup flow
                self.action_add_folder(FlowType::Export); // default; popup sẽ override
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Logout button
                if ui.button(RichText::new("🚪  Đăng xuất").size(12.0)).clicked() {
                    self.action_logout();
                }
                ui.separator();

                // Theme toggle (3 options)
                let (sun_fill, moon_fill, sys_fill) = match self.theme_override {
                    ThemeMode::Light => (Color32::from_rgb(230, 170, 60), Color32::TRANSPARENT, Color32::TRANSPARENT),
                    ThemeMode::Dark => (Color32::TRANSPARENT, Color32::from_rgb(130, 130, 200), Color32::TRANSPARENT),
                    ThemeMode::System => (Color32::TRANSPARENT, Color32::TRANSPARENT, Color32::from_rgb(100, 180, 130)),
                };
                if ui.add(egui::Button::new("🖥").fill(sys_fill))
                    .on_hover_text("Theo hệ thống").clicked() {
                    self.theme_override = ThemeMode::System; self.apply_theme(ui.ctx());
                }
                if ui.add(egui::Button::new("🌙").fill(moon_fill))
                    .on_hover_text("Tối").clicked() {
                    self.theme_override = ThemeMode::Dark; self.apply_theme(ui.ctx());
                }
                if ui.add(egui::Button::new("☀").fill(sun_fill))
                    .on_hover_text("Sáng").clicked() {
                    self.theme_override = ThemeMode::Light; self.apply_theme(ui.ctx());
                }
                ui.separator();

                // User info
                if let Some(auth) = &self.auth {
                    let name = auth.user.full_name.as_deref()
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&auth.user.username);
                    ui.label(RichText::new(format!("👤 {}", name))
                        .size(12.0).color(Color32::from_rgb(100, 180, 130)).strong());
                }
            });
        });
    }

    fn apply_theme(&mut self, ctx: &egui::Context) {
        let dark = match self.theme_override {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::System => matches!(dark_light::detect(), dark_light::Mode::Dark),
        };
        self.is_dark = dark;
        ctx.set_visuals(if dark { egui::Visuals::dark() } else { egui::Visuals::light() });
    }

    fn action_logout(&mut self) {
        let _ = crate::auth::clear_auth();
        *self.worker.token_handle.write().unwrap() = None;
        self.auth = None;
        self.auth_screens = crate::auth_screens::AuthState::default();
        self.push_log(LogLevel::Info, "👋 Đã đăng xuất");
    }

    fn ui_about(&mut self, ctx: &egui::Context) {
        if !self.about_dialog { return; }
        let mut open = true;
        egui::Window::new("Phím tắt")
            .open(&mut open).collapsible(false).resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .fixed_size([380.0, 180.0])
            .show(ctx, |ui| {
                ui.add_space(4.0);
                ui.heading("Phím tắt toàn cục");
                ui.add_space(6.0);
                for a in [HotkeyAction::Start, HotkeyAction::PauseResume, HotkeyAction::Stop] {
                    ui.monospace(a.label());
                }
                ui.add_space(4.0);
            });
        self.about_dialog = open;
    }

    pub fn ui_toast(&mut self, ctx: &egui::Context) {
        // Patch 37.63.57 (Phase #13): Render stacked toasts — mới nhất ở trên,
        // cũ đẩy xuống dưới, mỗi toast tự fade sau 4s.
        const TOAST_LIFE: std::time::Duration = std::time::Duration::from_secs(4);
        // Drop expired
        self.toasts.retain(|(t, _, _)| t.elapsed() < TOAST_LIFE);
        if self.toasts.is_empty() { return; }

        // Render: toasts vẽ ngược chiều — toast MỚI NHẤT (cuối Vec) ở TRÊN, các
        // toast cũ đẩy xuống dưới.
        let mut y_offset = 50.0_f32;
        let toasts_snapshot: Vec<_> = self.toasts.iter().rev().cloned().collect();
        for (idx, (started, msg, color)) in toasts_snapshot.iter().enumerate() {
            let remain = TOAST_LIFE.saturating_sub(started.elapsed());
            let fade = (remain.as_secs_f32() / TOAST_LIFE.as_secs_f32()).clamp(0.0, 1.0);
            let alpha = (0.55 + 0.35 * fade).clamp(0.0, 0.95);
            let area_id = format!("toast_{}", idx);
            egui::Area::new(area_id.into())
                .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, y_offset))
                .show(ctx, |ui| {
                    egui::Frame::popup(ui.style())
                        .fill(color.linear_multiply(alpha))
                        .rounding(8.0).inner_margin(12.0)
                        .show(ui, |ui| {
                            ui.label(RichText::new(msg).color(Color32::WHITE).strong());
                        });
                });
            y_offset += 56.0;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }

    /// Patch 37.63.57 (Phase #13): số noti chưa đọc, dùng cho badge nút 🔔.
    pub fn pending_notifications_count(&self) -> usize {
        self.pending_notifications.as_ref().map(|v| v.len()).unwrap_or(0)
    }

    /// Patch 37.63.57 (Phase #13): mở popup noti thủ công (từ nút 🔔ở toolbar).
    /// Nếu pending list rỗng → vẫn mở popup để user thấy "chưa có thông báo".
    pub fn open_notification_popup(&mut self) {
        if self.pending_notifications.is_none() {
            self.pending_notifications = Some(Vec::new());
        }
        self.notification_popup_open = true;
    }

    /// Patch 37.31: Dòng log "nhiễu" (chi tiết nội bộ/debug) — ẩn khi bật chế độ Gọn.
    /// Giữ lại: [field], 📣 popup phát hiện, 🎯 rule, WARN/ERROR, kết quả, mốc tiến độ.
    fn log_is_noise(line: &str) -> bool {
        // Dòng tiến độ field "[ECUS] ... = X (NN%)" trùng với dòng [field] → ẩn.
        // (Vẫn giữ các mốc không có " = " như "Scroll xuống cuối form (89%)".)
        if line.contains("[ECUS]") && line.contains(" = ") && line.contains("%)") {
            return true;
        }
        const NOISE: &[&str] = &[
            "handle_all_popups",          // bắt đầu scan / scan lần / không còn popup
            "🔹 [",                       // strategy [1/5]...
            "   ↳",                        // sub-step của strategy
            "Strategy ",                   // ✅ Strategy n/n
            "handle_popup DONE",
            "🔍 [debug]",                  // dump cửa sổ
            "   • '",                      // từng dòng dump cửa sổ
            "[open_dialog] Step",          // các bước nhỏ của file dialog
            "popup #",                     // dòng text popup lặp lại
            "[block_input]",
            "[scroll_form_to_",            // chi tiết kéo thanh trượt
            "[focus_grid]",
            "[sheet] Found dropdown",
            "[sheet] Dropdown mở",
            "[header] matched via",
            "[header] keyboard",
            "[header] ValuePattern",
        ];
        NOISE.iter().any(|p| line.contains(p))
    }

    /// Patch 37.31: 1 dòng có được hiển thị không (theo filter + chế độ Gọn).
    fn log_line_shown(line: &str, filter: &str, concise: bool) -> bool {
        if !filter.is_empty() && !line.to_lowercase().contains(filter) { return false; }
        if concise && Self::log_is_noise(line) { return false; }
        true
    }

    pub fn ui_log(&mut self, ui: &mut egui::Ui) {
        // Patch 37.63.20: dùng Button có min_size đồng height với text_edit_singleline
        // (~26px) thay vì small_button bị hẹp, gây mất cân đối với input.
        let btn_size = egui::vec2(0.0_f32, 26.0_f32);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Log").strong());
            ui.separator();
            // Patch 37.63.35: Frame wrap để hint_text "Lọc..." căn giữa đúng (trước
            // đây add_sized + vertical_align không đủ).
            egui::Frame::none()
                .fill(ui.style().visuals.extreme_bg_color)
                .stroke(ui.style().visuals.widgets.inactive.bg_stroke)
                .rounding(4.0_f32)
                .inner_margin(egui::Margin::symmetric(8.0_f32, 5.0_f32))
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.log_filter)
                            .desired_width(200.0_f32)
                            .frame(false)
                            .hint_text("Lọc log...")
                            .vertical_align(egui::Align::Center),
                    );
                });
            ui.checkbox(&mut self.log_concise, "Gọn");
            if ui.add(egui::Button::new(RichText::new("📋 Copy tất cả").size(12.5))
                    .min_size(btn_size).rounding(4.0_f32)).clicked()
            {
                let filter = self.log_filter.to_lowercase();
                let concise = self.log_concise;
                let mut all = String::new();
                for (lvl, line) in self.log_lines.iter() {
                    if !Self::log_line_shown(line, &filter, concise) { continue; }
                    if !all.is_empty() { all.push('\n'); }
                    all.push_str(&format!("{} {}", lvl.tag(), line));
                }
                ui.ctx().output_mut(|o| o.copied_text = all);
            }
            if ui.add(egui::Button::new(RichText::new("Xoá log").size(12.5))
                    .min_size(btn_size).rounding(4.0_f32)).clicked()
            {
                self.log_lines.clear();
            }
        });
        ui.separator();

        let filter = self.log_filter.to_lowercase();
        let concise = self.log_concise;
        egui::ScrollArea::vertical().auto_shrink([false; 2]).stick_to_bottom(true).show(ui, |ui| {
            for (lvl, line) in self.log_lines.iter() {
                if !Self::log_line_shown(line, &filter, concise) { continue; }
                ui.horizontal(|ui| {
                    ui.label(RichText::new(lvl.tag()).color(lvl.color()).monospace().small());
                    ui.label(RichText::new(line).monospace().small());
                });
            }
        });
    }

    pub fn ui_status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let (c, t) = match self.worker_state {
                WorkerState::Idle => (Color32::GRAY, "Rảnh"),
                WorkerState::Running => (Color32::from_rgb(60, 180, 90), "Đang chạy"),
            };
            ui.label(RichText::new("●").color(c).size(16.0));
            ui.label(RichText::new(t).strong());
            ui.separator();

            let rows = self.current_rows();
            let total = rows.len();
            let done = rows.iter().filter(|r| r.status == InvoiceStatus::Done).count();
            let err = rows.iter().filter(|r| r.status == InvoiceStatus::Error).count();
            let proc = rows.iter().filter(|r| r.status.is_processing()).count();
            ui.label(format!("{}: {} • ✓{} • ⚙{} • ⚠{}",
                self.current_flow.label_vi(), total, done, proc, err));

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button(RichText::new("ℹ About / Phím tắt").size(11.0))
                    .on_hover_text("Thông tin + phím tắt").clicked() {
                    self.about_dialog = true;
                }
            });
        });
    }

    fn ui_resource(&mut self, ui: &mut egui::Ui) {
        self.sysmon.refresh();
        let s = &self.sysmon.snapshot;
        ui.horizontal(|ui| {
            ui.label(RichText::new("📊").size(14.0));
            ui.label(RichText::new("App").strong().color(Color32::from_rgb(140, 200, 255)));
            ui.label(format!("RAM {:.0} MB", s.proc_mem_mb));
            ui.label(format!("CPU {:.1}%", s.proc_cpu));
            ui.separator();
            ui.label(RichText::new("Máy").strong().color(Color32::from_rgb(220, 200, 140)));
            let mem_pct = if s.total_mem_mb > 0.0 { s.used_mem_mb/s.total_mem_mb*100.0 } else { 0.0 };
            ui.label(format!("RAM {:.1}/{:.1} GB ({:.0}%)",
                s.used_mem_mb/1024.0, s.total_mem_mb/1024.0, mem_pct));
            ui.label(format!("CPU {:.1}%", s.cpu_global));
            ui.separator();
            ui.label(RichText::new("Net").strong().color(Color32::from_rgb(180, 220, 180)));
            ui.label(format!("↓ {}  ↑ {}", fmt_speed(s.net_rx_kbps), fmt_speed(s.net_tx_kbps)));
        });
    }

    pub fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect()
        });
        self.drop_hover = ctx.input(|i| !i.raw.hovered_files.is_empty());

        if dropped.is_empty() { return; }

        // HANDOFF v5 (M1): nếu modal Master Data đang mở → nhận FILE .xlsx (không phải folder).
        if self.master_modal.open {
            if let Some(file) = dropped.iter().find(|p| {
                p.is_file()
                    && p.extension().and_then(|e| e.to_str())
                        .map(|e| matches!(e.to_ascii_lowercase().as_str(),
                                          "xlsx" | "xlsb" | "xls" | "xlsm"))
                        .unwrap_or(false)
            }) {
                self.master_modal.picked = Some(file.to_path_buf());
                self.master_modal.result = None;
                self.flash("Đã chọn file master — chọn loại để nạp", Color32::from_rgb(90, 180, 110));
                return;
            }
            self.flash("Master Data chỉ nhận file Excel (.xlsx/.xlsb/.xls/.xlsm)",
                       Color32::from_rgb(230, 150, 60));
            return;
        }

        let dirs: Vec<PathBuf> = dropped.into_iter().filter(|p| p.is_dir()).collect();
        if dirs.is_empty() {
            self.flash("Chỉ chấp nhận FOLDER (không phải file)", Color32::from_rgb(230, 150, 60));
            return;
        }

        // Show popup chọn flow Nhập khẩu / Xuất khẩu
        self.pending_flow_choice = Some(dirs);
    }

    /// Scan tất cả dirs theo flow đã chọn, gộp result, show confirm popup
    fn scan_dirs_for_flow(&mut self, flow: FlowType, dirs: Vec<PathBuf>) {
        let mut combined = crate::models::ScanResult { valid: vec![], invalid: vec![] };
        for p in &dirs {
            let r = scan_folder(p, flow);
            combined.valid.extend(r.valid);
            combined.invalid.extend(r.invalid);
        }
        if combined.valid.is_empty() && combined.invalid.is_empty() {
            self.flash("Không tìm thấy folder hồ sơ hợp lệ", Color32::from_rgb(230, 150, 60));
            return;
        }
        self.current_flow = flow;
        self.pending_scan = Some(PendingScan { flow, result: combined });
    }

    pub fn ui_flow_choice_popup(&mut self, ctx: &egui::Context) {
        let Some(dirs) = self.pending_flow_choice.take() else { return; };
        let mut decision: Option<Option<FlowType>> = None;
        let n = dirs.len();

        egui::Window::new("📁 Chọn luồng xử lý")
            .collapsible(false).resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(6.0);
                    ui.label(RichText::new(format!("Bạn vừa thả {} folder.", n))
                        .size(13.0));
                    ui.label("Chọn luồng để xử lý:");
                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        if ui.add_sized([150.0, 42.0], egui::Button::new(
                            RichText::new("📥 NHẬP KHẨU").size(14.0)
                                .color(Color32::WHITE).strong()
                        ).fill(Color32::from_rgb(100, 140, 210))).clicked() {
                            decision = Some(Some(FlowType::Import));
                        }
                        ui.add_space(8.0);
                        if ui.add_sized([150.0, 42.0], egui::Button::new(
                            RichText::new("📤 XUẤT KHẨU").size(14.0)
                                .color(Color32::WHITE).strong()
                        ).fill(Color32::from_rgb(70, 180, 110))).clicked() {
                            decision = Some(Some(FlowType::Export));
                        }
                    });
                    ui.add_space(8.0);
                    if ui.button("Huỷ").clicked() { decision = Some(None); }
                    ui.add_space(4.0);
                });
            });

        match decision {
            Some(Some(flow)) => self.scan_dirs_for_flow(flow, dirs),
            Some(None) => {} // cancel
            None => self.pending_flow_choice = Some(dirs), // giữ popup
        }
    }
}

impl eframe::App for ToKhaiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.request_repaint_after(std::time::Duration::from_millis(120));
        self.check_theme(ctx);
        self.drain_messages();
        // Patch 37.63.12: USER auto-upload trigger (delayed sau drop)
        self.try_user_auto_upload();
        // Patch 37.63.19: USER ai_data dialog fetch result drain
        self.drain_ai_data_result();
        self.drain_reconcile_result(ctx);
        // Patch 37.63.30: kéo tool ra foreground sau khi ECUS xong (user cần thấy popup
        // kết quả JOB thay vì bị ECUS5 che).
        if self.pending_focus_request {
            self.pending_focus_request = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                egui::WindowLevel::AlwaysOnTop));
            // Sau 300ms sẽ reset về Normal (tránh tool luôn luôn on-top)
            let ctx_clone = ctx.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                ctx_clone.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                    egui::WindowLevel::Normal));
                ctx_clone.request_repaint();
            });
        }

        // Auth gate: nếu chưa đăng nhập → show auth screens, không render main UI
        if self.auth.is_none() {
            let base_url = std::env::var("ECUS_API_BASE_URL")
                .unwrap_or_else(|_| "https://ghoul-helpful-salmon.ngrok-free.app".to_string());
            if let Some(auth_data) = crate::auth_screens::show(ctx, &mut self.auth_screens, &base_url) {
                // Push token tới api_client qua token_handle
                let worker_token = self.worker.token_handle.clone();
                *worker_token.write().unwrap() = Some(auth_data.token.clone());
                let role_label = auth_data.user.role.as_deref().unwrap_or("USER");
                self.push_log(LogLevel::Success, format!(
                    "✓ Đăng nhập thành công: {} (role: {})",
                    auth_data.user.full_name.as_deref().unwrap_or(&auth_data.user.username),
                    role_label,
                ));
                self.auth = Some(auth_data);
                // Patch 37.63: update UI role NGAY sau login
                self.refresh_ui_role_from_auth();
                // Patch 37.63: fetch notifications + state ngay sau login
                self.sync_user_state_once();
                // Patch 37.63.13: nếu role WORKER → fetch backend invoices + upsert local
                self.sync_worker_state_once();
            }
            return;
        }

        // Session expired countdown
        if let Some(started) = self.session_expired_at {
            self.ui_session_expired(ctx, started);
            let elapsed = started.elapsed().as_secs();
            if elapsed >= 3 {
                // Clear auth + file
                let _ = crate::auth::clear_auth();
                let token_handle = self.worker.token_handle.clone();
                *token_handle.write().unwrap() = None;
                self.auth = None;
                self.session_expired_at = None;
                self.auth_screens = crate::auth_screens::AuthState::default();
                self.push_log(LogLevel::Warn, "Đã đăng xuất do phiên hết hạn");
            }
            return;
        }

        self.handle_dropped_files(ctx);

        if let Some(hk) = &self.hotkeys {
            if let Some(act) = hk.poll() {
                match act {
                    HotkeyAction::Start => self.action_auto_start(),
                    HotkeyAction::PauseResume => {
                        match self.auto_mode {
                            AutoMode::Running => self.action_auto_pause(),
                            AutoMode::Paused => self.action_auto_start(),
                            AutoMode::Off => self.action_auto_start(),
                        }
                    }
                    HotkeyAction::Stop => self.action_auto_stop(),
                }
            }
        }

        // ── Reconcile mini_mode vs auto_mode ──
        // Vào mini mode khi Auto đang Running/Paused.
        // Ra khi Off (user bấm Stop / finished).
        //
        // Patch 37.63.37: ngoài auto_mode, còn phải vào mini_mode khi WORKER có
        // session ECUS đang chạy (session.is_some() + !skip_ecus + chưa all_done).
        // Lý do: ECUS5 chỉ nhận input khi là foreground window. Nếu tool WORKER
        // chiếm full screen + AlwaysOnTop → ECUS5 bị che → automation click không
        // tới form được. Thu nhỏ tool về góc phải (mini_popup) để lộ ECUS5 ra.
        // Khi all_done → exit mini_mode để show result modal full-size cho user đọc.
        let worker_session_running = {
            if let Some(s) = self.current_session.as_ref() {
                !s.skip_ecus && s.finished_at.is_none() && self.ui_role == UiRole::Worker
            } else { false }
        };
        let should_be_mini = matches!(self.auto_mode, AutoMode::Running | AutoMode::Paused)
                           || worker_session_running;
        if should_be_mini && !self.mini_mode { self.enter_mini_mode(ctx); }
        if !should_be_mini && self.mini_mode { self.exit_mini_mode(ctx); }

        // Trong mini mode: chỉ render mini popup, bỏ qua header/toolbar/log/table
        if self.mini_mode {
            self.ui_mini_popup(ctx);
            return;
        }

        overlay::render_overlay(ctx, self.overlay.clone());

        // ───── Patch 37.63: Dispatch theo role ─────
        match self.ui_role {
            UiRole::User => {
                crate::app_user::render(self, ctx);
                return;
            }
            UiRole::Worker => {
                // Mỗi 3s gửi SchedulerTick cho worker (nó tự check have hạn chưa)
                if self.last_scheduler_tick.elapsed().as_secs() >= 3
                    && matches!(self.scheduler_state,
                                WorkerScheduler::Sleeping { .. } | WorkerScheduler::Running)
                {
                    self.last_scheduler_tick = std::time::Instant::now();
                    let _ = self.worker.cmd_tx.send(WorkerCmd::SchedulerTick);
                }
                crate::app_worker::render(self, ctx);
                return;
            }
            UiRole::Admin => {
                // Fallthrough: layout cũ (giữ nguyên) bên dưới
            }
        }

        egui::TopBottomPanel::top("header").exact_height(38.0).show(ctx, |ui| {
            ui.add_space(4.0);
            self.ui_header_bar(ui);
        });
        egui::TopBottomPanel::top("toolbar").exact_height(42.0).show(ctx, |ui| {
            ui.add_space(4.0);
            self.ui_toolbar(ui);
        });

        egui::TopBottomPanel::bottom("status").exact_height(28.0).show(ctx, |ui| {
            self.ui_status_bar(ui);
        });
        egui::TopBottomPanel::bottom("resources").exact_height(30.0).show(ctx, |ui| {
            self.ui_resource(ui);
        });
        egui::TopBottomPanel::bottom("log").resizable(true)
            .default_height(160.0).min_height(80.0)
            .show(ctx, |ui| { self.ui_log(ui); });

        egui::CentralPanel::default().show(ctx, |ui| {
            if !self.active_jobs.is_empty() {
                self.ui_active_card(ui);
                ui.add_space(6.0);
            }
            self.ui_table(ui);
        });

        self.ui_flow_choice_popup(ctx);
        self.ui_scan_confirm(ctx);
        self.ui_overwrite_confirm(ctx);
        self.ui_delete_confirm(ctx);
        self.ui_force_confirm(ctx);
        self.ui_done_confirm_popup(ctx);  // Patch 37.18
        self.ui_auto_result_popup(ctx);   // Patch 37.20
        self.ui_step_choice_popup(ctx);
        self.ui_ecus_not_running_popup(ctx);
        self.ui_ecus_version_unsupported_popup(ctx);  // Patch 37.44
        // Chỉ render modal session cho trường hợp NOT mini (= Xử lý đã chọn với skip_ecus).
        // Mini popup đã lo cho Auto mode.
        if !self.mini_mode {
            self.ui_job_session_modal(ctx);
        }
        self.ui_about(ctx);
        self.ui_view_data(ctx);
        self.ui_toast(ctx);
    }
}

// ───────── Fonts & Style ─────────

fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    #[cfg(feature = "embed_font")]
    {
        const F: &[u8] = include_bytes!("../assets/font.ttf");
        fonts.font_data.insert("vi".into(), egui::FontData::from_static(F));
        inject(&mut fonts, "vi");
    }
    #[cfg(not(feature = "embed_font"))]
    {
        if let Some(path) = find_font_file() {
            if let Ok(bytes) = std::fs::read(&path) {
                fonts.font_data.insert("vi".into(), egui::FontData::from_owned(bytes));
                inject(&mut fonts, "vi");
            }
        }
        #[cfg(windows)]
        {
            // Font chữ Latin/Việt (ưu tiên trước)
            for sys in ["C:/Windows/Fonts/segoeui.ttf", "C:/Windows/Fonts/arial.ttf"] {
                if std::path::Path::new(sys).exists() {
                    if let Ok(bytes) = std::fs::read(sys) {
                        fonts.font_data.insert("sys".into(), egui::FontData::from_owned(bytes));
                        inject(&mut fonts, "sys");
                        break;
                    }
                }
            }
            // Font SYMBOL fallback: đứng SAU "sys" trong priority list để chỉ dùng
            // cho các ký tự Latin font không có (✓, ✔, ⚡, ⚙, ⚠, 🔄, 📊, …).
            // seguisym.ttf = Segoe UI Symbol (geometric + arrows + checks)
            // seguiemj.ttf = Segoe UI Emoji (fallback cuối cho emoji monochrome)
            for (name, path) in [
                ("sym", "C:/Windows/Fonts/seguisym.ttf"),
                ("emj", "C:/Windows/Fonts/seguiemj.ttf"),
            ] {
                if std::path::Path::new(path).exists() {
                    if let Ok(bytes) = std::fs::read(path) {
                        fonts.font_data.insert(name.into(), egui::FontData::from_owned(bytes));
                        append_fallback(&mut fonts, name);
                    }
                }
            }
        }
        // Patch 37.63.2: Font cho macOS
        #[cfg(target_os = "macos")]
        {
            // Font chính (Vietnamese ok via Unicode support)
            for sys in [
                "/System/Library/Fonts/Helvetica.ttc",
                "/System/Library/Fonts/HelveticaNeue.ttc",
                "/Library/Fonts/Arial.ttf",
                "/System/Library/Fonts/Supplemental/Arial.ttf",
            ] {
                if std::path::Path::new(sys).exists() {
                    if let Ok(bytes) = std::fs::read(sys) {
                        fonts.font_data.insert("sys".into(), egui::FontData::from_owned(bytes));
                        inject(&mut fonts, "sys");
                        break;
                    }
                }
            }
            // Symbol / emoji fallback
            for (name, path) in [
                ("sym", "/System/Library/Fonts/Apple Symbols.ttf"),
                ("emj", "/System/Library/Fonts/Apple Color Emoji.ttc"),
            ] {
                if std::path::Path::new(path).exists() {
                    if let Ok(bytes) = std::fs::read(path) {
                        fonts.font_data.insert(name.into(), egui::FontData::from_owned(bytes));
                        append_fallback(&mut fonts, name);
                    }
                }
            }
        }
        // Patch 37.63.2: Font cho Linux (vd Ubuntu)
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            for sys in [
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
                "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
                "/usr/share/fonts/TTF/DejaVuSans.ttf",
            ] {
                if std::path::Path::new(sys).exists() {
                    if let Ok(bytes) = std::fs::read(sys) {
                        fonts.font_data.insert("sys".into(), egui::FontData::from_owned(bytes));
                        inject(&mut fonts, "sys");
                        break;
                    }
                }
            }
            for (name, path) in [
                ("emj", "/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf"),
                ("sym", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"),
            ] {
                if std::path::Path::new(path).exists() {
                    if let Ok(bytes) = std::fs::read(path) {
                        fonts.font_data.insert(name.into(), egui::FontData::from_owned(bytes));
                        append_fallback(&mut fonts, name);
                    }
                }
            }
        }
    }
    ctx.set_fonts(fonts);
}

/// Thêm font vào CUỐI family list (dùng làm fallback cho ký tự font trước không có)
fn append_fallback(fonts: &mut egui::FontDefinitions, name: &str) {
    fonts.families.entry(egui::FontFamily::Proportional).or_default().push(name.into());
    fonts.families.entry(egui::FontFamily::Monospace).or_default().push(name.into());
}

fn inject(fonts: &mut egui::FontDefinitions, name: &str) {
    fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, name.into());
    fonts.families.entry(egui::FontFamily::Monospace).or_default().insert(0, name.into());
}

fn find_font_file() -> Option<std::path::PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    for n in ["font.ttf", "NotoSans-Regular.ttf", "arial.ttf"] {
        let p = dir.join(n);
        if p.exists() { return Some(p); }
    }
    None
}

fn setup_style(ctx: &egui::Context) {
    use egui::{FontFamily, FontId, TextStyle};
    let mut st = (*ctx.style()).clone();
    st.text_styles.insert(TextStyle::Small, FontId::new(12.0, FontFamily::Proportional));
    st.text_styles.insert(TextStyle::Body, FontId::new(14.5, FontFamily::Proportional));
    st.text_styles.insert(TextStyle::Button, FontId::new(14.5, FontFamily::Proportional));
    st.text_styles.insert(TextStyle::Heading, FontId::new(19.0, FontFamily::Proportional));
    st.text_styles.insert(TextStyle::Monospace, FontId::new(13.5, FontFamily::Monospace));
    st.spacing.item_spacing = egui::vec2(10.0, 8.0);
    st.spacing.button_padding = egui::vec2(12.0, 7.0);
    st.spacing.interact_size.y = 28.0;
    ctx.set_style(st);
    ctx.set_zoom_factor(1.1);
    apply_system_theme(ctx);
}

fn apply_system_theme(ctx: &egui::Context) {
    match dark_light::detect() {
        dark_light::Mode::Light => ctx.set_visuals(egui::Visuals::light()),
        _ => ctx.set_visuals(egui::Visuals::dark()),
    }
}

// ═══════ Platform helpers (screen width + keyboard block) ═══════

/// Lấy chiều rộng màn hình chính (physical pixel) để tính vị trí popup top-right.
/// LƯU Ý: caller phải chia cho pixels_per_point() để có logical pixel cho egui.
#[cfg(windows)]
fn screen_width() -> f32 {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN};
    unsafe { GetSystemMetrics(SM_CXSCREEN) as f32 }
}
#[cfg(not(windows))]
fn screen_width() -> f32 { 1920.0 }

// ═══════ Low-level keyboard hook — block keyboard khi auto chạy ═══════
//
// Mục đích: khi tool đang auto chạy ECUS, user gõ bàn phím lung tung sẽ phá
// focus / trigger shortcut / nhập ký tự vào field đang được automation điền.
// → cài WH_KEYBOARD_LL hook swallow MỌI keyboard event system-wide.
//
// Mouse vẫn hoạt động → user có thể click Tạm dừng / Ngưng trên popup.
// Gỡ hook ngay khi ra khỏi mini mode (exit_mini_mode).

#[cfg(windows)]
mod kbd_block {
    use std::sync::atomic::{AtomicIsize, Ordering};
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx,
        HHOOK, KBDLLHOOKSTRUCT, WH_KEYBOARD_LL,
    };

    static HOOK_HANDLE: AtomicIsize = AtomicIsize::new(0);

    /// Flag trong KBDLLHOOKSTRUCT.flags — bit 0x10 = sự kiện do SendInput/keybd_event sinh ra
    /// (KHÔNG phải user gõ phím thật). Automation của mình dùng SendInput nên có flag này.
    const LLKHF_INJECTED: u32 = 0x10;

    unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 {
            // Kiểm tra cờ INJECTED — nếu là phím automation gửi qua SendInput → CHO QUA.
            // Trước đây chặn luôn → F2, Enter, text từ automation bị swallow → ECUS fail.
            let p = lparam.0 as *const KBDLLHOOKSTRUCT;
            if !p.is_null() {
                let flags = unsafe { (*p).flags.0 };
                if flags & LLKHF_INJECTED != 0 {
                    // Phím INJECTED (từ SendInput) → pass through, không chặn
                    return unsafe { CallNextHookEx(None, code, wparam, lparam) };
                }
            }
            // Phím user gõ thật → block
            LRESULT(1)
        } else {
            unsafe { CallNextHookEx(None, code, wparam, lparam) }
        }
    }

    pub fn install() {
        if HOOK_HANDLE.load(Ordering::SeqCst) != 0 {
            return;   // đã cài rồi
        }
        unsafe {
            match SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), None, 0) {
                Ok(h) => {
                    HOOK_HANDLE.store(h.0 as isize, Ordering::SeqCst);
                    tracing::info!("Keyboard block installed (chỉ chặn user keys, cho SendInput qua)");
                }
                Err(e) => {
                    tracing::warn!("Không cài được keyboard hook: {:?}", e);
                }
            }
        }
    }

    pub fn uninstall() {
        let h = HOOK_HANDLE.swap(0, Ordering::SeqCst);
        if h != 0 {
            unsafe { let _ = UnhookWindowsHookEx(HHOOK(h)); }
            tracing::info!("Keyboard block uninstalled");
        }
    }
}

#[cfg(windows)]
fn install_keyboard_block() { kbd_block::install(); }
#[cfg(windows)]
fn uninstall_keyboard_block() { kbd_block::uninstall(); }

#[cfg(not(windows))]
fn install_keyboard_block() {}
#[cfg(not(windows))]
fn uninstall_keyboard_block() {}
// ───── Patch 37.63: Worker scheduler helper ─────

/// Trả về Unix timestamp của mốc 30 phút tiếp theo (tròn phút).
/// Ví dụ 9:10:23 → trả Unix ứng với 9:30:00. 9:35 → 10:00. 9:00 → 9:30.
/// Luôn ≥ `now + 1 giây` để không fire ngay lập tức.
pub fn next_half_hour_mark_unix() -> i64 {
    use chrono::{Timelike, Datelike, TimeZone};
    let now = chrono::Local::now();
    let min = now.minute();
    // Mốc kế = 30 nếu min < 30, ngược lại = 60 (tức giờ sau :00)
    let target_min: i64 = if min < 30 { 30 } else { 60 };
    let base = chrono::Local
        .with_ymd_and_hms(now.year(), now.month(), now.day(), now.hour(), 0, 0)
        .single()
        .unwrap_or(now);
    let next = base + chrono::Duration::minutes(target_min);
    next.timestamp()
}