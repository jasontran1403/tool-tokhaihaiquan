//! Patch 37.63.39: Timing instrumentation cho ECUS automation.
//!
//! Ghi log chi tiết mỗi step/field vào file .txt:
//!   - ms tìm control (FIND)
//!   - ms thao tác điền/chọn/click (ACTION)
//!   - ms chờ dialog/sleep (WAIT)
//!   - ms toàn step (FULL)
//!
//! Output path: `%TEMP%/tokhai_tool/ecus_timing/timing-YYYY-MM-DD.txt`
//! (trên macOS/Linux: `/tmp/tokhai_tool/ecus_timing/...`)
//!
//! Format log:
//! ```text
//! ═══════════════════════════════════════════════════════════════
//! [01:34:22.145] ▶ START invoice=13774357 flow=EXPORT xlsx=HANG_XUAT_E42_...xlsx
//! ═══════════════════════════════════════════════════════════════
//! [01:34:22.198] ✓ FIND      53ms  step=open_eda.menu           field=MenuBar.ToKhai
//! [01:34:22.251] ✓ ACTION    51ms  step=open_eda.menu           field=MenuBar.ToKhai
//! [01:34:24.112] ✓ WAIT    1861ms  step=open_eda.wait_form      field=Form.EDA
//! [01:34:24.215] ✓ FIND     103ms  step=vander.so_van_don       field=Edit.SoVanDon
//! [01:34:24.267] ✓ ACTION    52ms  step=vander.so_van_don       field=Edit.SoVanDon · value=1Z403V...
//! ...
//! ---------------------------------------------------------------
//! [01:34:58.901] ■ END invoice=13774357 outcome=OK stt=1100 total=36756ms steps=47
//! ```
//!
//! ## Cách wire vào step hiện tại
//!
//! ```rust
//! use crate::{timed_find, timed_action, timed_wait};
//!
//! // Pattern thường gặp: tìm control rồi set giá trị
//! let edit = timed_find!("vander.so_van_don", "Edit.SoVanDon", {
//!     locator::find_edit(hwnd, "Số vận đơn")
//! })?;
//!
//! timed_action!("vander.so_van_don", "Edit.SoVanDon",
//!     format!("value={}", &data.so_van_don), {
//!     edit.set_value(&data.so_van_don)
//! })?;
//!
//! // Pattern chờ: dialog/sleep
//! timed_wait!("ghi.wait_success_dialog", "Dialog.DaGhi", {
//!     dialog::wait_for_title(hwnd, "Đã ghi thành công", Duration::from_secs(30))
//! })?;
//! ```
//!
//! ## Cách wrap 1 pipeline invoice
//!
//! Trong `automation_mod::run` (hoặc nơi loop invoice ở worker), gọi:
//! ```rust
//! timing::begin_invoice(&invoice_no, flow.as_str(),
//!     &format!("xlsx={}", xlsx_path.map(|p| p.display().to_string()).unwrap_or_default()));
//!
//! let result = /* ... run pipeline ... */;
//!
//! let (outcome, stt) = match &result {
//!     Ok(r) => ("OK", r.so_to_khai.as_deref()),
//!     Err(e) => ("ERR", None),
//! };
//! timing::end_invoice(outcome, stt);
//! ```

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

/// Loại step được log.
#[derive(Clone, Copy)]
pub enum StepKind {
    /// Tìm UI control (FindWindow, find_edit, find_button, ...)
    Find,
    /// Thao tác lên control (set_value, click, invoke, select, ...)
    Action,
    /// Chờ (sleep hoặc poll dialog/control xuất hiện)
    Wait,
    /// Tổng 1 step full (find + action gộp, hoặc 1 hành động nguyên tử)
    Full,
}

impl StepKind {
    fn tag(self) -> &'static str {
        match self {
            StepKind::Find   => "FIND  ",
            StepKind::Action => "ACTION",
            StepKind::Wait   => "WAIT  ",
            StepKind::Full   => "FULL  ",
        }
    }
}

struct SessionState {
    file: Option<File>,
    current_invoice: Option<String>,
    invoice_started_at: Option<Instant>,
    step_count: u32,
    /// Path của file log đang mở — reopen khi sang ngày khác.
    opened_path: Option<PathBuf>,
}

static STATE: Mutex<SessionState> = Mutex::new(SessionState {
    file: None,
    current_invoice: None,
    invoice_started_at: None,
    step_count: 0,
    opened_path: None,
});

/// Thư mục chứa log timing.
pub fn log_dir() -> PathBuf {
    let base = std::env::temp_dir().join("tokhai_tool").join("ecus_timing");
    let _ = std::fs::create_dir_all(&base);
    base
}

/// Đường dẫn file log cho ngày hiện tại (rotation theo ngày).
pub fn log_file_today() -> PathBuf {
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    log_dir().join(format!("timing-{}.txt", today))
}

fn ensure_file(st: &mut SessionState) {
    let target = log_file_today();
    let need_reopen = match &st.opened_path {
        None => true,
        Some(p) => *p != target,
    };
    if need_reopen {
        st.file = OpenOptions::new()
            .create(true).append(true).open(&target).ok();
        st.opened_path = Some(target);
    }
}

/// Đánh dấu bắt đầu xử lý 1 invoice — in tiêu đề + reset counter.
pub fn begin_invoice(invoice_no: &str, flow: &str, extra: &str) {
    let mut st = match STATE.lock() { Ok(g) => g, Err(p) => p.into_inner() };
    ensure_file(&mut st);
    st.current_invoice = Some(invoice_no.to_string());
    st.invoice_started_at = Some(Instant::now());
    st.step_count = 0;
    if let Some(f) = st.file.as_mut() {
        let ts = chrono::Local::now().format("%H:%M:%S%.3f");
        let _ = writeln!(f, "");
        let _ = writeln!(f, "═══════════════════════════════════════════════════════════════");
        let _ = writeln!(f, "[{}] ▶ START invoice={} flow={}{}",
            ts, invoice_no, flow,
            if extra.is_empty() { String::new() } else { format!(" {}", extra) });
        let _ = writeln!(f, "═══════════════════════════════════════════════════════════════");
        let _ = f.flush();
    }
}

/// Đánh dấu kết thúc xử lý invoice — in footer + flush.
pub fn end_invoice(outcome: &str, so_to_khai: Option<&str>) {
    let mut st = match STATE.lock() { Ok(g) => g, Err(p) => p.into_inner() };
    let total_ms = st.invoice_started_at
        .map(|t| t.elapsed().as_millis()).unwrap_or(0);
    let inv = st.current_invoice.clone().unwrap_or_else(|| "<none>".into());
    let count = st.step_count;
    ensure_file(&mut st);
    if let Some(f) = st.file.as_mut() {
        let ts = chrono::Local::now().format("%H:%M:%S%.3f");
        let stt = so_to_khai.unwrap_or("-");
        let _ = writeln!(f, "---------------------------------------------------------------");
        let _ = writeln!(f, "[{}] ■ END invoice={} outcome={} stt={} total={}ms steps={}",
            ts, inv, outcome, stt, total_ms, count);
        let _ = f.flush();
    }
    st.current_invoice = None;
    st.invoice_started_at = None;
    st.step_count = 0;
}

/// Ghi 1 bản ghi step. Thường gọi gián tiếp qua macro `timed_find!` / `timed_action!` / `timed_wait!`.
pub fn record_step(step: &str, field: &str, kind: StepKind, ms: u128, ok: bool, note: &str) {
    let mut st = match STATE.lock() { Ok(g) => g, Err(p) => p.into_inner() };
    ensure_file(&mut st);
    st.step_count += 1;
    if let Some(f) = st.file.as_mut() {
        let ts = chrono::Local::now().format("%H:%M:%S%.3f");
        let status = if ok { "✓" } else { "✗" };
        let note_s = if note.is_empty() { String::new() } else { format!(" · {}", note) };
        let _ = writeln!(
            f, "[{}] {} {} {:>7}ms  step={:<28} field={}{}",
            ts, status, kind.tag(), ms, step, field, note_s
        );
        // KHÔNG flush mỗi dòng — flush ở end_invoice để tiết kiệm I/O.
        // Trường hợp crash: dữ liệu mất tối đa 1 invoice.
    }
}

/// Flush thủ công — dùng khi muốn đảm bảo log trên đĩa trước khi làm hành động nguy hiểm.
pub fn flush() {
    let mut st = match STATE.lock() { Ok(g) => g, Err(p) => p.into_inner() };
    if let Some(f) = st.file.as_mut() { let _ = f.flush(); }
}

/// Trả về path file log hiện tại — hữu ích để UI hiển thị link "Mở log timing".
pub fn current_log_path() -> PathBuf {
    log_file_today()
}

// ─────────────────────────────────────────────────────────────────────
// Macros — export lên crate root để mọi module đều gọi được.
// ─────────────────────────────────────────────────────────────────────

/// Đo thời gian tìm 1 UI control.
///
/// ```ignore
/// let edit = timed_find!("vander.so_van_don", "Edit.SoVanDon", {
///     locator::find_edit(hwnd, "Số vận đơn")
/// })?;
/// ```
#[macro_export]
macro_rules! timed_find {
    ($step:expr, $field:expr, $body:expr) => {{
        let __t = std::time::Instant::now();
        let __r = $body;
        let __ok = __r.is_ok();
        let __note = match &__r {
            Ok(_) => String::new(),
            Err(e) => format!("err={}", e),
        };
        $crate::automation::timing::record_step(
            $step, $field,
            $crate::automation::timing::StepKind::Find,
            __t.elapsed().as_millis(), __ok, &__note,
        );
        __r
    }};
}

/// Đo thời gian thao tác (click/set_value/select) + kèm note mô tả.
///
/// ```ignore
/// timed_action!("vander.so_van_don", "Edit.SoVanDon",
///     format!("value={}", &data.so_van_don), {
///     edit.set_value(&data.so_van_don)
/// })?;
/// ```
#[macro_export]
macro_rules! timed_action {
    ($step:expr, $field:expr, $note:expr, $body:expr) => {{
        let __t = std::time::Instant::now();
        let __r = $body;
        let __ok = __r.is_ok();
        let __note: String = match &__r {
            Ok(_) => ($note).to_string(),
            Err(e) => format!("{} err={}", $note, e),
        };
        $crate::automation::timing::record_step(
            $step, $field,
            $crate::automation::timing::StepKind::Action,
            __t.elapsed().as_millis(), __ok, &__note,
        );
        __r
    }};
    ($step:expr, $field:expr, $body:expr) => {
        $crate::timed_action!($step, $field, "", $body)
    };
}

/// Đo thời gian chờ (sleep / wait_for_dialog / wait_control_enabled).
///
/// ```ignore
/// timed_wait!("ghi.wait_success", "Dialog.DaGhi", {
///     dialog::wait_for_title(hwnd, "Đã ghi thành công", Duration::from_secs(30))
/// })?;
/// ```
#[macro_export]
macro_rules! timed_wait {
    ($step:expr, $field:expr, $body:expr) => {{
        let __t = std::time::Instant::now();
        let __r = $body;
        let __ok = __r.is_ok();
        let __note = match &__r {
            Ok(_) => String::new(),
            Err(e) => format!("err={}", e),
        };
        $crate::automation::timing::record_step(
            $step, $field,
            $crate::automation::timing::StepKind::Wait,
            __t.elapsed().as_millis(), __ok, &__note,
        );
        __r
    }};
}

/// Đo tổng (find + action gộp) — khi không tách được 2 giai đoạn.
#[macro_export]
macro_rules! timed_full {
    ($step:expr, $field:expr, $note:expr, $body:expr) => {{
        let __t = std::time::Instant::now();
        let __r = $body;
        let __ok = __r.is_ok();
        let __note: String = match &__r {
            Ok(_) => ($note).to_string(),
            Err(e) => format!("{} err={}", $note, e),
        };
        $crate::automation::timing::record_step(
            $step, $field,
            $crate::automation::timing::StepKind::Full,
            __t.elapsed().as_millis(), __ok, &__note,
        );
        __r
    }};
    ($step:expr, $field:expr, $body:expr) => {
        $crate::timed_full!($step, $field, "", $body)
    };
}
