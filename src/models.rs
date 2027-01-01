use serde::{Deserialize, Serialize};

/// Luồng nghiệp vụ: Nhập khẩu hay Xuất khẩu
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FlowType {
    Import,
    Export,
}

impl FlowType {
    pub fn as_str(&self) -> &'static str {
        match self {
            FlowType::Import => "IMPORT",
            FlowType::Export => "EXPORT",
        }
    }
    pub fn from_str(s: &str) -> Self {
        match s {
            "EXPORT" => FlowType::Export,
            _ => FlowType::Import,
        }
    }
    pub fn label_vi(&self) -> &'static str {
        match self {
            FlowType::Import => "Nhập khẩu",
            FlowType::Export => "Xuất khẩu",
        }
    }
    pub fn icon(&self) -> &'static str {
        match self {
            FlowType::Import => "📥",
            FlowType::Export => "📤",
        }
    }
}

/// Patch 37.32: Vai trò của 1 file phụ trong bộ hồ sơ IMPORT.
/// EXPORT chỉ có 1 file merged → không dùng cấu trúc này.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileRole {
    /// Commercial Invoice (filename có "_SCI")
    Sci,
    /// Airway Bill (filename có "AWB" / "WAYBILL")
    Awb,
    /// Thông báo hàng đến (filename có "thong bao hang den" / "TBHD") — .docx/.doc/.pdf
    Notice,
    /// Patch 37.63.28: Danh sách hàng xlsx (EXPORT "HANG XUAT..." / IMPORT "HANG NHAP...").
    /// ECUS automation cần file này để pick trong form "Danh sách hàng".
    Xlsx,
}

impl FileRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Sci => "SCI",
            Self::Awb => "AWB",
            Self::Notice => "NOTICE",
            Self::Xlsx => "XLSX",
        }
    }
    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_uppercase().as_str() {
            "SCI" => Some(Self::Sci),
            "AWB" => Some(Self::Awb),
            "NOTICE" => Some(Self::Notice),
            "XLSX" => Some(Self::Xlsx),
            _ => None,
        }
    }
}

/// Patch 37.32: 1 file phụ (role + path). Serialize thành JSON để lưu DB.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtraFile {
    pub role: FileRole,
    pub path: String,
}

/// Trạng thái xử lý của 1 Invoice.
///
/// Patch 37.63: THÊM variant `Warning` — AI đã trích xuất xong nhưng cross-check
/// (ví dụ số vận đơn trên AWB vs SCI vs Notice không khớp) báo lỗi. Invoice ở
/// trạng thái này KHÔNG được chọn vào batch ECUS tự động (WORKER role filter out).
/// USER cần vào Đối chiếu để verify thủ công rồi mới cho qua.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InvoiceStatus {
    Uploaded,
    Queued,
    AiProcessing,
    /// AI đã trích xuất xong nhưng OCR (bước xử lý data còn lại) CHƯA xong → chưa tạo tờ khai được.
    AiDoneWaitOcr,
    /// OCR xong trước nhưng model AI CHƯA trả data.
    OcrDoneWaitAi,
    Ready,
    /// Patch 37.63: AI xong nhưng cross-check không đạt (vd. số vận đơn mismatch)
    Warning,
    EcusProcessing,
    Done,
    Error,
    /// HANDOFF v6 (Phase #4): USER đã bấm "Xác nhận import" + xác nhận → invoice
    /// không cho trích xuất / tạo tờ khai / xác nhận lại nữa. Chỉ xóa (USER) /
    /// reset (WORKER) được.
    Imported,
}

impl InvoiceStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Uploaded => "uploaded",
            Self::Queued => "queued",
            Self::AiProcessing => "ai_processing",
            Self::AiDoneWaitOcr => "ai_done_cho_ocr",
            Self::OcrDoneWaitAi => "ocr_done_cho_model",
            Self::Ready => "ready",
            Self::Warning => "warning",
            Self::EcusProcessing => "ecus_processing",
            Self::Done => "done",
            Self::Error => "error",
            Self::Imported => "imported",
        }
    }
    pub fn from_str(s: &str) -> Self {
        match s {
            "queued" => Self::Queued,
            "ai_processing" => Self::AiProcessing,
            "ai_done_cho_ocr" => Self::AiDoneWaitOcr,
            "ocr_done_cho_model" => Self::OcrDoneWaitAi,
            "ready" => Self::Ready,
            "warning" => Self::Warning,
            "ecus_processing" => Self::EcusProcessing,
            "done" => Self::Done,
            "error" => Self::Error,
            "imported" => Self::Imported,
            _ => Self::Uploaded,
        }
    }
    pub fn label_vi(&self) -> &'static str {
        match self {
            Self::Uploaded => "Chờ xử lý",
            Self::Queued => "Đang xử lý data",
            Self::AiProcessing => "Đang xử lý data",
            Self::AiDoneWaitOcr => "Model AI đã trích xuất · chờ OCR",
            Self::OcrDoneWaitAi => "Đã OCR · chờ model AI",
            Self::Ready => "Chờ tạo tờ khai",
            Self::Warning => "Cảnh báo (mismatch)",
            Self::EcusProcessing => "Đang tạo tờ khai",
            Self::Done => "Đã tạo tờ khai thành công",
            Self::Error => "Tạo tờ khai lỗi",
            Self::Imported => "Đã import",
        }
    }
    pub fn is_selectable(&self) -> bool {
        // AiDoneWaitOcr = AI xong (xlsx sẵn) → chọn được để tạo tờ khai, dù OCR chưa xong.
        // Phase #4: Imported KHÔNG cho chọn để xử lý lại / xác nhận lại.
        matches!(self, Self::Uploaded | Self::Ready | Self::Done | Self::Error
            | Self::AiDoneWaitOcr)
    }

    /// Đủ điều kiện TẠO TỜ KHAI? = AI đã xong (xlsx sẵn). OCR (chỉ phục vụ highlight đối chiếu)
    /// KHÔNG cần cho việc tạo tờ khai, nên "ai_done_cho_ocr" cũng tạo được.
    pub fn is_ready_to_create(&self) -> bool {
        matches!(self, Self::Ready | Self::AiDoneWaitOcr)
    }
    pub fn is_processing(&self) -> bool {
        matches!(self, Self::Queued | Self::AiProcessing | Self::EcusProcessing
            | Self::AiDoneWaitOcr | Self::OcrDoneWaitAi)
    }

    /// Phase #4: Invoice đã import → KHÔNG cho trích xuất lại / tạo tờ khai / xác nhận
    /// import lại. Chỉ cho xóa (USER) / reset (WORKER).
    pub fn is_imported(&self) -> bool {
        matches!(self, Self::Imported)
    }
    /// Phase #4: Done + đã đối chiếu nháp mới được bấm "Xác nhận import".
    /// (Điều kiện về reconcile_status check riêng ở app_user.)
    pub fn can_be_confirmed(&self) -> bool {
        matches!(self, Self::Done)
    }
    /// Patch 37.63: Warning invoice → WORKER skip ECUS, cho AI chạy bình thường.
    pub fn is_warning(&self) -> bool {
        matches!(self, Self::Warning)
    }
    pub fn row_tint(&self, is_dark: bool) -> Option<egui::Color32> {
        use egui::Color32 as C;
        let (light, dark) = match self {
            Self::Uploaded => return None,
            Self::Queued => (C::from_rgb(255, 243, 205), C::from_rgb(85, 70, 30)),
            Self::AiProcessing => (C::from_rgb(255, 225, 150), C::from_rgb(110, 85, 25)),
            Self::AiDoneWaitOcr => (C::from_rgb(255, 236, 190), C::from_rgb(95, 80, 30)),
            Self::OcrDoneWaitAi => (C::from_rgb(230, 235, 255), C::from_rgb(50, 60, 95)),
            Self::Ready => (C::from_rgb(220, 240, 220), C::from_rgb(40, 70, 40)),
            Self::Warning => (C::from_rgb(255, 230, 190), C::from_rgb(120, 85, 20)),
            Self::EcusProcessing => (C::from_rgb(205, 230, 255), C::from_rgb(35, 65, 100)),
            Self::Done => (C::from_rgb(190, 230, 190), C::from_rgb(35, 85, 40)),
            Self::Error => (C::from_rgb(255, 215, 215), C::from_rgb(110, 40, 40)),
            Self::Imported => (C::from_rgb(200, 220, 255), C::from_rgb(45, 60, 110)),
        };
        Some(if is_dark { dark } else { light })
    }
    pub fn label_color(&self, is_dark: bool) -> egui::Color32 {
        use egui::Color32 as C;
        let (light, dark) = match self {
            Self::Uploaded => (C::from_rgb(90, 90, 100), C::from_rgb(180, 180, 190)),
            Self::Queued => (C::from_rgb(130, 95, 20), C::from_rgb(230, 190, 80)),
            Self::AiProcessing => (C::from_rgb(160, 100, 20), C::from_rgb(240, 180, 60)),
            Self::AiDoneWaitOcr => (C::from_rgb(150, 110, 30), C::from_rgb(235, 190, 90)),
            Self::OcrDoneWaitAi => (C::from_rgb(60, 80, 160), C::from_rgb(150, 175, 240)),
            Self::Ready => (C::from_rgb(40, 110, 50), C::from_rgb(140, 220, 150)),
            Self::Warning => (C::from_rgb(180, 110, 30), C::from_rgb(255, 180, 60)),
            Self::EcusProcessing => (C::from_rgb(30, 85, 160), C::from_rgb(130, 180, 240)),
            Self::Done => (C::from_rgb(30, 110, 40), C::from_rgb(100, 220, 120)),
            Self::Error => (C::from_rgb(170, 40, 40), C::from_rgb(240, 120, 120)),
            Self::Imported => (C::from_rgb(50, 70, 150), C::from_rgb(160, 185, 245)),
        };
        if is_dark { dark } else { light }
    }
}

// ───────── Patch 37.63: UI Role (USER / WORKER / ADMIN) ─────────

/// Vai trò UI: quyết định layout + hành động cho phép.
///
/// Parse từ `auth.user.role` (backend trả "USER"/"WORKER"/"ADMIN").
/// Fallback: nếu thiếu/role không rõ → User (restricted layout) để an toàn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiRole {
    /// USER: upload folder, xem invoice CỦA MÌNH, nút Đối chiếu (read-only).
    /// Không thấy checkbox chọn, không thấy nút xử lý/auto.
    User,
    /// WORKER: xem invoice CỦA TẤT CẢ user. Có nút Start/Stop scheduler 30 phút.
    /// Khi Start → quét DB, chạy AI batch + ECUS cho invoice chưa xử lý (skip WARNING ở ECUS).
    Worker,
    /// ADMIN: layout cũ (full control thủ công). Giữ nguyên code hiện tại.
    Admin,
}

impl UiRole {
    pub fn from_str(s: &str) -> Self {
        match s.to_ascii_uppercase().as_str() {
            "ADMIN" => Self::Admin,
            "WORKER" => Self::Worker,
            _ => Self::User,
        }
    }
    pub fn label_vi(self) -> &'static str {
        match self {
            Self::User => "Người dùng",
            Self::Worker => "Worker",
            Self::Admin => "Quản trị",
        }
    }
    pub fn badge_color(self) -> egui::Color32 {
        use egui::Color32 as C;
        match self {
            Self::User => C::from_rgb(90, 160, 220),
            Self::Worker => C::from_rgb(140, 95, 220),
            Self::Admin => C::from_rgb(220, 120, 60),
        }
    }
}

// ───────── Patch 37.63: Worker Scheduler State ─────────

/// Trạng thái scheduler của tool khi chạy ở role WORKER.
///
/// Flow:
///   Idle → user bấm Start → Sleeping{until = now + 30min} → tick đến giờ → Running
///   → xong JOB → Sleeping tới mốc 30 phút TIẾP THEO (ví dụ 9:49 xong thì chờ 9:50 OR
///   mốc kế).
///   user bấm Stop → quay về Idle (không tick nữa).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerScheduler {
    /// Scheduler chưa được bật — không scan.
    Idle,
    /// Đang trong JOB (quét + AI + ECUS chạy). Không nhận JOB mới.
    Running,
    /// Đã Start nhưng tạm thời idle giữa các lần scan.
    /// `next_scan_at_unix` = Unix timestamp của mốc 30 phút tiếp theo (tròn phút).
    Sleeping { next_scan_at_unix: i64 },
}

impl WorkerScheduler {
    pub fn label_vi(self) -> &'static str {
        match self {
            Self::Idle => "DỪNG",
            Self::Running => "ĐANG CHẠY",
            Self::Sleeping { .. } => "CHỜ LỊCH",
        }
    }
    pub fn badge_color(self) -> egui::Color32 {
        use egui::Color32 as C;
        match self {
            Self::Idle => C::from_rgb(140, 140, 150),
            Self::Running => C::from_rgb(90, 180, 110),
            Self::Sleeping { .. } => C::from_rgb(90, 160, 230),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Carrier {
    Ups,
    Dhl,
    Fedex,
    Unknown,
}

impl Carrier {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Ups => "UPS",
            Self::Dhl => "DHL",
            Self::Fedex => "FEDEX",
            Self::Unknown => "N/A",
        }
    }
    pub fn from_str(s: &str) -> Self {
        let u = s.to_uppercase();
        if u.contains("UPS") { return Self::Ups; }
        if u.contains("DHL") { return Self::Dhl; }
        if u.contains("FEDEX") || u.contains("FED EX") { return Self::Fedex; }
        Self::Unknown
    }
    pub fn delivery_code(&self) -> Option<&'static str> {
        match self {
            Self::Ups => Some("06DSED2"),
            Self::Dhl => Some("06DSED1"),
            Self::Fedex => Some("06DSEDA"),
            Self::Unknown => None,
        }
    }
    pub fn flight_prefix(&self, weekday_mon1: u8) -> Option<&'static str> {
        match self {
            Self::Ups => Some("OZ0736"),
            Self::Dhl => Some("LD0562"),
            Self::Fedex => match weekday_mon1 {
                1..=4 => Some("FX6091"),
                5 => Some("FX6067"),
                6 => Some("FX6065"),
                _ => Some("FX6091"),
            },
            Self::Unknown => None,
        }
    }
}

/// 1 Invoice = 1 bộ hồ sơ (1 folder con) từ máy user
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Invoice {
    pub id: i64,
    pub flow: FlowType,
    pub invoice_no: String,
    pub folder_name: String,
    pub folder_path: String,
    pub pdf_path: String,
    pub xlsx_path: Option<String>,
    pub carrier: Carrier,
    pub status: InvoiceStatus,
    pub split_count: Option<u32>,
    pub ai_data_json: Option<String>,
    pub error_message: Option<String>,
    pub current_step: Option<String>,
    pub progress_pct: Option<f32>,
    pub created_at: String,
    pub updated_at: String,
    pub done_at: Option<String>,
    /// Patch 37.32: Các file phụ của IMPORT (SCI/AWB/NOTICE). Empty với EXPORT.
    #[serde(default)]
    pub extra_files: Vec<ExtraFile>,
    /// Patch 37.32: Mã loại hình (IMPORT only), parse từ tên file xlsx "HANG NHAP_E11_...".
    #[serde(default)]
    pub ma_loai_hinh: Option<String>,
    /// Patch 37.62: Số thứ tự tờ khai (STT) do ECUS5 cấp sau khi Click Ghi thành công.
    /// Đọc từ edit cạnh label "STT:" ở top-right form (cả EDA lẫn IDA).
    /// Dùng để UI hiện badge "Tờ khai #<số>" thay cho "Đã tạo tờ khai" generic.
    #[serde(default)]
    pub so_to_khai: Option<String>,
}

/// Row render trong UI (snapshot từ DB)
#[derive(Debug, Clone)]
pub struct InvoiceRow {
    pub id: i64,
    pub flow: FlowType,
    pub invoice_no: String,
    pub folder_name: String,
    pub carrier: Carrier,
    pub status: InvoiceStatus,
    pub split_count: Option<u32>,
    pub current_step: Option<String>,
    pub progress_pct: Option<f32>,
    pub error_message: Option<String>,
    pub done_at: Option<String>,
    pub pdf_path: String,
    pub has_ai_data: bool,
    pub cross_warning: Option<String>,
    /// Patch 37.62: STT tờ khai (nếu đã tạo thành công).
    pub so_to_khai: Option<String>,
    /// Phase #22: kết quả đối chiếu tờ khai nháp: None | "correct" | "incorrect".
    pub tokhai_reconcile_status: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ScanResult {
    pub valid: Vec<ScannedFolder>,
    pub invalid: Vec<ScanError>,
}

#[derive(Debug, Clone)]
pub struct ScannedFolder {
    pub folder_name: String,
    pub folder_path: String,
    /// MAIN pdf: EXPORT = merged file, IMPORT = SCI
    pub pdf_path: String,
    pub xlsx_path: Option<String>,
    pub tentative_invoice_no: String,
    pub carrier: Carrier,
    pub total_size_bytes: u64,
    /// Patch 37.32: Các file phụ của IMPORT (AWB pdf + arrival notice doc/pdf).
    pub extra_files: Vec<ExtraFile>,
    /// Patch 37.32: Mã loại hình parse từ tên xlsx IMPORT.
    pub ma_loai_hinh: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ScanError {
    pub folder_name: String,
    pub folder_path: String,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EcusStartStep {
    Full,
    DanhSachHang,
    VanDon,
    HoaDon,
    VanChuyen,
}

impl EcusStartStep {
    pub fn label(self) -> &'static str {
        match self {
            Self::Full => "Từ đầu",
            Self::DanhSachHang => "Danh sách hàng (Import Excel)",
            Self::VanDon => "Vận đơn",
            Self::HoaDon => "Hóa đơn",
            Self::VanChuyen => "Vận chuyển (chỉ Xuất)",
        }
    }
    pub fn all() -> &'static [Self] {
        &[Self::Full, Self::DanhSachHang, Self::VanDon, Self::HoaDon, Self::VanChuyen]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinalAction {
    CloseForm,
    NewDeclaration,
    SwitchFlow(FlowType),
}

#[derive(Debug, Clone)]
pub enum WorkerCmd {
    AddFolders(FlowType, Vec<ScannedFolder>, bool),
    Process(Vec<i64>, bool, bool, EcusStartStep),
    StopAll,
    Delete(Vec<i64>),
    /// Patch 37.63 → 37.63.35: bật scheduler WORKER với cấu hình delay + mốc phút bắt đầu.
    ///   - delay_min: cứ bao nhiêu phút quét 1 lần (5..=120)
    ///   - start_min: mốc phút trong giờ bắt đầu (0..=59)
    SchedulerStart { delay_min: u32, start_min: u32 },
    /// Patch 37.63: tắt scheduler WORKER (quay lại Idle).
    SchedulerStop,
    /// Patch 37.63: tick ngay bây giờ — UI gửi mỗi vài giây khi state = Sleeping.
    /// Worker tự check `now >= next_scan_at_unix` → nếu phải thì start JOB.
    /// (không dùng chrono scheduler riêng cho đơn giản + để UI thấy ngay).
    SchedulerTick,
    /// Patch 37.63.18: USER upload-only. Chỉ upload file lên backend với autostart=false
    /// (backend KHÔNG tự submit AI). Không pre_queue local, không subscribe batch.
    /// File được lưu trên server storage, status backend = "uploaded". WORKER sẽ trigger
    /// AI sau (qua Force xử lý hoặc Scheduler tick).
    UploadOnly(Vec<i64>),
    /// Patch 37.63.18: WORKER trigger backend submit AI cho các invoice đã upload.
    /// Không upload file (file đã trên backend). Backend tự tạo batch + submitAsync.
    WorkerTriggerSubmit(Vec<String>),

    /// Patch 37.63.23: Chỉ download file từ backend vào temp dir local + update DB.
    /// KHÔNG trigger ECUS. Dùng cho auto-prefetch sau sync (khi file mới có trên server).
    DownloadFiles(Vec<i64>),
    /// Patch 37.63.23: Download (nếu chưa có) + self-enqueue Process chạy ECUS automation.
    /// Dùng khi user bấm "Tạo tờ khai".
    DownloadAndRunEcus(Vec<i64>),

    /// Patch 37.63.44: app.rs → worker: sau khi SESSION tổng (nhiều wave ECUS) hoàn
    /// tất → worker gọi API backend để notify USER (1 lần duy nhất cho cả JOB).
    NotifyEcusBatchDone {
        owner_id: i64,
        success_count: i32,
        failed_count: i32,
        first_error_invoice_no: Option<String>,
        first_error_message: Option<String>,
        total_ms: i64,
    },
}

#[derive(Debug, Clone)]
pub enum WorkerMsg {
    InvoiceChanged(i64),
    AllChanged,
    Log { level: LogLevel, message: String },
    ActiveJobsChanged(Vec<ActiveJob>),
    SessionExpired,
    JobProgress {
        batch_id: i64,
        stage: String,
        succeeded: i32,
        errored: i32,
        total: i32,
        finished: bool,
    },
    EcusProgress {
        invoice_no: String,
        idx: usize,
        total: usize,
        step: String,
        step_idx: usize,
        step_total: usize,
        step_data: String,
    },
    /// Patch 37.35: Worker báo đã xong TOÀN BỘ pipeline (mọi batch AI + ECUS stage nếu có).
    /// UI dùng signal này để trigger finished_at → auto-close modal.
    /// Không dùng per-batch `JobProgress.finished=true` để trigger close nữa,
    /// vì 1 pipeline có thể có 2 batch (XK + NK) chạy tuần tự.
    PipelineFinished,
    /// Patch 37.63: Worker thông báo state scheduler thay đổi (UI badge).
    SchedulerStateChanged(WorkerScheduler),
    /// Patch 37.63: Worker thông báo đã quét xong + bao nhiêu invoice sẽ xử lý.
    SchedulerScanned { xk: usize, nk: usize, warning_skipped: usize },
    /// Patch 37.63 Phase B: Nhận WS event dành cho USER đang login
    /// → UI append vào `pending_notifications` + show toast.
    UserNotificationLive(UserNotifLive),
    /// Patch 37.63.3: Backend báo có USER vừa upload folder mới.
    /// USER (nếu owner_id = mình) → refetch invoices.
    /// WORKER → nếu scheduler Running + Sleeping đã bật next_scan_at = 0 → trigger scan;
    /// Running + job hoặc Idle → chỉ log.
    NewUpload { owner_id: i64, flow: String, folder_name: String, count: usize },
    /// OCR queue đổi trạng thái tổng hợp (AI+OCR) của 1 hồ sơ → USER/WORKER refetch để
    /// nhãn hồ sơ cập nhật live (chờ OCR → đã OCR → chờ tạo tờ khai).
    OcrStatusChanged { owner_id: i64 },
    /// WORKER nhận lệnh tạo tờ khai từ USER (WS create_tokhai_request) và bắt đầu 1 wave ECUS
    /// → app mở session để hiện popup "ĐANG TỰ ĐỘNG TẠO TỜ KHAI".
    EcusWaveStarting { ids: Vec<i64> },
    /// Patch 37.63.7: Backend relay progress ECUS automation từ WORKER tới USER.
    /// USER tool (owner_id = mình) update bảng realtime (cột Chi tiết/Tiến độ).
    UserInvoiceProgress {
        owner_id: i64,
        invoice_id: i64,
        invoice_no: String,
        step: String,
        pct: f32,
        stage: String,
    },
    /// Patch 37.63.8: Backend báo USER đã xóa invoice.
    /// WORKER tool → xóa khỏi local DB (sync).
    /// USER tool (chính chủ) → đã có sync_user_state_once refetch, nên chỉ log.
    /// Patch 37.63.17: thêm invoice_nos (ưu tiên khi WORKER xóa local — match bằng
    /// invoice_no vì backend ID ≠ local SQLite ID sau upsert_from_backend).
    InvoiceDeleted { owner_id: i64, ids: Vec<i64>, invoice_nos: Vec<String> },

    /// Patch 37.63.19: AI batch xong (backend WS job_done) → hint cho app sync lại.
    ///  - role=Worker: sync_worker_state_once → update status local SQLite
    ///  - role=User + owner_id match: sync_user_state_once → update server_invoices
    BatchDoneSyncHint { owner_id: i64, batch_id: i64 },

    /// Patch 37.63.42: WORKER hoàn tất 1 batch ECUS automation cho các invoice
    /// của 1 owner → backend push WS "ecus_batch_done" → USER tool (chính chủ)
    /// render popup "🏁 Hoàn tất tạo tờ khai" với stats + first_error.
    EcusBatchDone {
        owner_id: i64,
        success_count: i32,
        failed_count: i32,
        first_error_invoice_no: Option<String>,
        first_error_message: Option<String>,
        total_ms: i64,
    },
}

/// Patch 37.63 Phase B: notification realtime khi USER đang online.
/// Khác với UserNotification (REST) — cái này UI dùng để toast + append local list.
#[derive(Debug, Clone)]
pub struct UserNotifLive {
    pub notif_type: String,   // batch_done | batch_warning | batch_error | ecus_done
    pub title: String,
    pub body: String,
    pub batch_id: Option<i64>,
    // Patch 37.63.57 (Phase #13): carry raw counts để app.rs có thể merge
    // nhiều noti job_done của cùng JOB (upload NK+XK → backend fire 2 events)
    // thành 1 noti duy nhất "✅ Hoàn tất N hồ sơ".
    pub total: i32,
    pub succ: i32,
    pub err: i32,
}

#[derive(Debug, Clone)]
pub struct ActiveJob {
    pub invoice_no: String,
    pub stage: JobStage,
    pub progress_pct: Option<f32>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStage {
    Uploading,
    WaitingAi,
    AiExtracting,
    EcusAutomation,
}

impl JobStage {
    pub fn label_vi(&self) -> &'static str {
        match self {
            Self::Uploading => "Đang upload",
            Self::WaitingAi => "Chờ AI",
            Self::AiExtracting => "AI đang đọc PDF",
            Self::EcusAutomation => "Đang nhập ECUS",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum LogLevel { Info, Warn, Error, Success }

impl LogLevel {
    pub fn color(&self) -> egui::Color32 {
        use egui::Color32 as C;
        match self {
            Self::Info => C::from_rgb(180, 180, 190),
            Self::Warn => C::from_rgb(230, 180, 60),
            Self::Error => C::from_rgb(230, 80, 80),
            Self::Success => C::from_rgb(90, 200, 100),
        }
    }
    pub fn tag(&self) -> &'static str {
        match self {
            Self::Info => "INFO ",
            Self::Warn => "WARN ",
            Self::Error => "ERROR",
            Self::Success => "OK   ",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct OverlaySnapshot {
    pub active_jobs: Vec<ActiveJob>,
    pub done: usize,
    pub total: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerState { Idle, Running }

impl WorkerState {
    pub fn label_vi(&self) -> &'static str {
        match self {
            Self::Idle => "Rảnh",
            Self::Running => "Đang chạy",
        }
    }
}

// ═══════ Global UI logger ═══════
use crossbeam_channel::Sender;
use std::sync::OnceLock;

pub static UI_LOG_TX: OnceLock<Sender<WorkerMsg>> = OnceLock::new();

pub fn ui_log(level: LogLevel, message: impl Into<String>) {
    if let Some(tx) = UI_LOG_TX.get() {
        let _ = tx.send(WorkerMsg::Log { level, message: message.into() });
    }
}

pub fn ui_log_info(message: impl Into<String>) {
    ui_log(LogLevel::Info, message);
}

// ───────────────────────── HANDOFF v5: ĐỐI CHIẾU ─────────────────────────
// Mirror của backend ReconcileModel (GET /api/user/reconcile/{invoiceNo}).

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ReconcileModel {
    #[serde(default)] pub invoice_no: String,
    #[serde(default)] pub flow: String,
    #[serde(default)] pub folder_name: String,
    #[serde(default)] pub has_ai_data: bool,
    #[serde(default)] pub docs: Vec<RDoc>,
    #[serde(default)] pub sections: Vec<RSection>,
    #[serde(default)] pub items: Vec<RItem>,
    // Phase #22: meta file tờ khai nháp (chỉ có ở endpoint /draft).
    #[serde(default)] pub tokhai_page_count: i32,
    #[serde(default)] pub tokhai_page_sizes: Vec<[i32; 2]>,
    #[serde(default)] pub tokhai_reconcile_status: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct RItem {
    #[serde(default)] pub idx: i32,
    #[serde(default)] pub part_number: String,
    #[serde(default)] pub description: String,
    #[serde(default)] pub so_luong: String,
    #[serde(default)] pub don_gia: String,
    #[serde(default)] pub tri_gia: String,
    #[serde(default)] pub xuat_xu: String,
    #[serde(default)] pub score: Option<i32>,
    #[serde(default)] pub doc: Option<String>,
    #[serde(default)] pub page: Option<i32>,
    #[serde(default)] pub bbox_part: Option<[i32; 4]>,
    #[serde(default)] pub bbox_description: Option<[i32; 4]>,
    #[serde(default)] pub bbox_so_luong: Option<[i32; 4]>,
    #[serde(default)] pub bbox_tri_gia: Option<[i32; 4]>,
    #[serde(default)] pub bbox_xuat_xu: Option<[i32; 4]>,
    // Score RIÊNG từng ô (0..100) — chấm điểm + màu chấm/highlight theo từng ô.
    #[serde(default)] pub score_part: Option<i32>,
    #[serde(default)] pub score_description: Option<i32>,
    #[serde(default)] pub score_so_luong: Option<i32>,
    #[serde(default)] pub score_tri_gia: Option<i32>,
    #[serde(default)] pub score_xuat_xu: Option<i32>,
}

impl RItem {
    /// bbox + score của 1 ô theo cột (0=#/part,1=part,2=mô tả,3=SL,4=trị giá,5=xuất xứ).
    pub fn cell(&self, col: usize) -> (Option<[i32; 4]>, Option<i32>) {
        match col {
            2 => (self.bbox_description, self.score_description),
            3 => (self.bbox_so_luong, self.score_so_luong),
            4 => (self.bbox_tri_gia, self.score_tri_gia),
            5 => (self.bbox_xuat_xu, self.score_xuat_xu),
            _ => (self.bbox_part, self.score_part), // 0 (#) / 1 (part number)
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct RDoc {
    #[serde(default)] pub id: String,
    #[serde(default)] pub label: String,
    #[serde(default)] pub kind: String,          // pdf | text
    #[serde(default)] pub page_count: i32,
    #[serde(default)] pub page_sizes: Vec<[i32; 2]>, // [w_px, h_px] @150 DPI
    #[serde(default)] pub has_text: bool,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct RSection {
    #[serde(default)] pub title: String,
    #[serde(default)] pub fields: Vec<RField>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct RField {
    #[serde(default)] pub key: String,
    #[serde(default)] pub label: String,
    #[serde(default)] pub value: String,
    #[serde(default)] pub source: String,        // fixed|rule|extract|manual|history|ai
    #[serde(default)] pub note: Option<String>,
    #[serde(default)] pub span: Option<i32>,     // số ô chiếm trong grid (1 mặc định; 2 = rộng gấp đôi)
    #[serde(default)] pub score: Option<i32>,
    #[serde(default)] pub doc: Option<String>,    // SCI|AWB|NOTICE|MAIN
    #[serde(default)] pub page: Option<i32>,
    #[serde(default)] pub bbox: Option<[i32; 4]>, // [x,y,w,h] px @150 DPI
    #[serde(default)] pub alts: Option<Vec<String>>,
    // Phase #22: vị trí field này TRÊN file tờ khai nháp (pane trái). None = không định vị được.
    #[serde(default)] pub tokhai_page: Option<i32>,
    #[serde(default)] pub tokhai_bbox: Option<[i32; 4]>,
    // Phase #25: true → tô XANH (lệch, vd trọng lượng XK bị cắt bớt so với invoice).
    #[serde(default)] pub tk_mismatch: Option<bool>,
}

impl RField {
    /// Nhãn badge nguồn + màu gợi ý (theo ảnh 2).
    pub fn source_label(&self) -> &'static str {
        match self.source.as_str() {
            "fixed" => "Cố định",
            "rule" => "Quy tắc",
            "extract" => "Khi tạo extract",
            "manual" => "Cần nhập",
            "history" => "Lịch sử",
            "ai" => "AI",
            _ => "—",
        }
    }
    /// Có định vị được trong chứng từ (có ảnh để highlight) không.
    pub fn has_locator(&self) -> bool {
        self.doc.is_some() && self.page.is_some() && self.bbox.is_some()
    }
}