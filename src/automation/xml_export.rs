//! HANDOFF v6 — Phase XML Export
//!
//! Sau khi JOB ECUS (tạo tờ khai) xong, nếu có invoice `status=done` + có STT,
//! mở ECUS5 "Export, import dữ liệu CX" → tick từng STT → bấm "Export tờ khai..."
//! → ECUS sinh file `ECUS5VNACCS2018_ToKhai__STT<stt>.xml` vào `export_folder_default`.
//!
//! Chạy từng flow (EXPORT/IMPORT) riêng: đổi radio "Tờ khai xuất"/"Tờ khai nhập",
//! lặp lại thao tác. XONG rồi đóng form + trả về danh sách `(invoice_no, xml_path)`.
//!
//! Tạm thời KHÔNG scroll grid (user confirm sẽ bổ sung Accessibility Insights
//! của scrollbar sau). Chỉ tick các row hiện ra trong snapshot đầu tiên.
//!
//! Popup chain sau Export:
//!   1. "Chọn thư mục"                 → click "Chọn" (AccessKey Alt+c)
//!   2. "Thông báo — Kết quả Thực Hiện"→ click "Đóng" (AccessKey Alt+n)
//!   3. "Thông báo — mở thư mục?"      → click "No" (AccessKey Alt+n)
//!
//! Bảng items của grid name-pattern: `Số TT Row{n}`, `Lựa chọn Row{n}` (DataItem 50029).
//!   - ValuePattern.get_value() → đọc STT (số như "1034")
//!   - InvokePattern.invoke()   → toggle checkbox "Lựa chọn"

use anyhow::{anyhow, Result};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use crate::automation::locator::{get_rect, Locator, Rect};
use crate::models::{ui_log, ui_log_info, FlowType, LogLevel};
use crate::automation::timing::{self, StepKind};
use crate::automation::ecus::mouse_click_abs;

/// 1 invoice sẽ được export XML.
#[derive(Debug, Clone)]
pub struct XmlExportItem {
    pub invoice_no: String,
    pub so_to_khai: String, // STT đã lưu sau JOB ECUS, vd "1034"
    pub flow: FlowType,
}

#[derive(Debug, Clone)]
pub struct XmlExportOk {
    pub invoice_no: String,
    pub so_to_khai: String,
    pub flow: FlowType,
    pub xml_path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct XmlExportFail {
    pub invoice_no: String,
    pub so_to_khai: String,
    pub flow: FlowType,
    pub reason: String,
}

#[derive(Debug, Default)]
pub struct XmlExportResult {
    pub succeeded: Vec<XmlExportOk>,
    pub failed: Vec<XmlExportFail>,
}

/// Menu item ở đâu mở form — cho Samtec (chế xuất) là "2. Export, import dữ liệu CX".
/// Nếu sau này khách khác dùng SXXK thì đổi sang "1. Export, import dữ liệu SXXK, KD".
const MENU_HE_THONG: &str = "Hệ thống";
const MENU_PARENT: &str = "17. Export, import dữ liệu";
const MENU_ITEM_CX: &str = "2. Export, import dữ liệu CX";

const WINDOW_TITLE: &str = "Export, Import tờ khai";

/// Timeout poll file XML sau khi nhấn Export (ECUS ghi file có thể mất 1-5s cho 1 tờ).
const XML_FILE_WAIT_TIMEOUT: Duration = Duration::from_secs(30);
const XML_FILE_POLL_INTERVAL: Duration = Duration::from_millis(200); // Phase #10: 500→200ms

/// Pattern tên file ECUS5 sinh ra sau Export: `ECUS5VNACCS2018_ToKhai__STT<stt>.xml`
fn xml_file_name_for_stt(stt: &str) -> String {
    format!("ECUS5VNACCS2018_ToKhai__STT{}.xml", stt.trim())
}

/// Entry point — gọi từ worker sau khi ECUS JOB xong.
///
/// `main_window`: Locator của window chính ECUS5 (attach qua title "ECUS5-VNACCS 2018 ...").
/// `items`:       danh sách invoice `done` có STT, đã group theo flow sẵn cũng được.
/// `export_folder_default`: path mặc định mà ECUS5 đã config — worker scan file ở đây.
///
/// Trả `XmlExportResult` với succeeded có `xml_path` tuyệt đối → worker upload lên BE.
pub fn export_xml_for_job(
    main_window: &Locator,
    items: Vec<XmlExportItem>,
    export_folder_default: &Path,
    progress: &dyn Fn(&str, f32),
) -> Result<XmlExportResult> {
    let t0 = Instant::now();
    let mut result = XmlExportResult::default();

    if items.is_empty() {
        ui_log_info("[xml_export] Không có invoice nào cần export XML, skip phase.");
        return Ok(result);
    }
    if !export_folder_default.is_dir() {
        return Err(anyhow!(
            "Thư mục export XML không tồn tại: {}",
            export_folder_default.display()
        ));
    }

    // Split theo flow (giữ thứ tự: XUẤT trước, NHẬP sau — giống worker flow)
    let (xk, nk): (Vec<_>, Vec<_>) = items
        .into_iter()
        .partition(|it| matches!(it.flow, FlowType::Export));

    progress("XML: mở form Export/Import", 0.0);
    let form = open_export_import_window(main_window)?;
    maximize_form(&form)?;
    // Phase #10: Prewarm snapshot NGAY sau maximize — tránh 3-4s lag ở find_by_name_exact
    // đầu tiên khi tick Row0. Snapshot build đồng bộ ở đây rồi cache in-memory của Locator.
    prewarm_form_snapshot(&form);

    // Chụp snapshot file đã có TRƯỚC khi export để loại trừ file cũ
    let files_before: HashSet<PathBuf> = scan_xml_files(export_folder_default)?;

    // ── Vòng 1: EXPORT (XK) ──
    if !xk.is_empty() {
        let tag = format!("XK ({} tờ)", xk.len());
        progress(&format!("XML: bắt đầu {}", tag), 10.0);
        let t_xk = Instant::now();
        let r_xk = run_one_flow(
            &form,
            FlowType::Export,
            &xk,
            export_folder_default,
            &files_before,
            progress,
            0.10,
            0.50,
        )?;
        let xk_ms = t_xk.elapsed().as_millis();
        timing::record_step("xml.flow", "EXPORT", StepKind::Full, xk_ms, true,
            &format!("items={} ok={} fail={}", xk.len(), r_xk.succeeded.len(), r_xk.failed.len()));
        ui_log_info(format!("[xml_export] Flow XK xong trong {}ms", xk_ms));
        result.succeeded.extend(r_xk.succeeded);
        result.failed.extend(r_xk.failed);
    }

    // ── Vòng 2: IMPORT (NK) ──
    if !nk.is_empty() {
        let tag = format!("NK ({} tờ)", nk.len());
        progress(&format!("XML: bắt đầu {}", tag), 50.0);
        let files_after_xk: HashSet<PathBuf> = scan_xml_files(export_folder_default)?;
        let t_nk = Instant::now();
        let r_nk = run_one_flow(
            &form,
            FlowType::Import,
            &nk,
            export_folder_default,
            &files_after_xk,
            progress,
            0.50,
            0.95,
        )?;
        let nk_ms = t_nk.elapsed().as_millis();
        timing::record_step("xml.flow", "IMPORT", StepKind::Full, nk_ms, true,
            &format!("items={} ok={} fail={}", nk.len(), r_nk.succeeded.len(), r_nk.failed.len()));
        ui_log_info(format!("[xml_export] Flow NK xong trong {}ms", nk_ms));
        result.succeeded.extend(r_nk.succeeded);
        result.failed.extend(r_nk.failed);
    }

    // Đóng form — dùng button "Đóng" ở footer hoặc Close của title bar
    if let Err(e) = close_form(&form) {
        ui_log(
            LogLevel::Warn,
            format!("[xml_export] Đóng form không thành công: {}", e),
        );
    }

    progress("XML: hoàn tất", 100.0);
    timing::record_step(
        "xml_export_for_job",
        "all",
        StepKind::Full,
        t0.elapsed().as_millis(),
        true,
        &format!("ok={} fail={}", result.succeeded.len(), result.failed.len()),
    );
    ui_log(
        LogLevel::Success,
        format!(
            "[xml_export] XONG trong {}ms: {} thành công, {} thất bại",
            t0.elapsed().as_millis(),
            result.succeeded.len(),
            result.failed.len()
        ),
    );
    Ok(result)
}

/// Thao tác 1 flow (XK hoặc NK): tick radio → tick từng row theo STT → Export →
/// handle popups → poll file XML mới xuất hiện → map STT ↔ invoice_no.
fn run_one_flow(
    form: &Locator,
    flow: FlowType,
    items: &[XmlExportItem],
    export_folder: &Path,
    files_before: &HashSet<PathBuf>,
    progress: &dyn Fn(&str, f32),
    pct_start: f32,
    pct_end: f32,
) -> Result<XmlExportResult> {
    let mut out = XmlExportResult::default();
    let radio_name = match flow {
        FlowType::Export => "Tờ khai xuất",
        FlowType::Import => "Tờ khai nhập",
    };
    progress(
        &format!("XML: chọn radio '{}'", radio_name),
        lerp(pct_start, pct_end, 0.05),
    );
    click_radio(form, radio_name)?;
    // Phase #10: Thay sleep(800) cứng bằng POLL chờ Row0 xuất hiện.
    // ECUS5 reload grid từ DB — thời gian biến thiên theo số tờ khai (vài trăm ms → 2s).
    // Poll tới khi Row0 visible (hoặc timeout 2.5s), giảm overhead ~500ms khi grid reload nhanh.
    let t_reload = Instant::now();
    // Phase #11: Poll NHẸ bằng exists_by_name_live (find_first 1 element, short-circuit)
    // thay vì invalidate_snapshot_full()+find_by_name_exact() — vốn build lại FULL
    // snapshot (find_all Descendants) MỖI vòng lặp ~3-4s (đó là lý do log cũ reload
    // 5592ms dù deadline 2500ms: 1 vòng build đã vượt deadline). Deadline nới lên 3.5s
    // vì giờ mỗi poll rẻ; poll interval 60ms.
    let reload_deadline = Instant::now() + Duration::from_millis(3500);
    let mut reload_ok = false;
    while Instant::now() < reload_deadline {
        if form.exists_by_name_live("Số TT Row0") {
            reload_ok = true;
            break;
        }
        thread::sleep(Duration::from_millis(60));
    }
    // Build snapshot ĐÚNG 1 LẦN sau khi grid đã sẵn sàng → tick loop (page 0) dùng lại
    // thay vì rebuild thừa thêm 1 lần nữa.
    form.invalidate_snapshot_full();
    let _ = form.find_by_name_exact("Số TT Row0");
    let reload_ms = t_reload.elapsed().as_millis();
    timing::record_step("xml.radio_reload", radio_name, StepKind::Wait,
        reload_ms, reload_ok,
        &format!("poll Row0 visible={}", reload_ok));
    if !reload_ok {
        ui_log(LogLevel::Warn, format!(
            "[xml_export/{:?}] Sau radio '{}' không thấy Row0 sau 2.5s — có thể grid trống",
            flow, radio_name));
    } else {
        ui_log_info(format!(
            "[xml_export/{:?}] Grid reload xong ({}ms) sau click radio", flow, reload_ms));
    }

    // Tick từng row có STT trùng
    let stts_wanted: HashSet<String> = items
        .iter()
        .map(|it| it.so_to_khai.trim().to_string())
        .collect();
    let mut ticked: HashSet<String> = HashSet::new();

    progress(
        &format!("XML: duyệt grid, cần tick {} STT", stts_wanted.len()),
        lerp(pct_start, pct_end, 0.15),
    );

    // HANDOFF v6: Loop tick + scroll — mỗi "page":
    //   1. Snapshot grid → tick các row visible có STT trong stts_wanted
    //   2. Nếu còn STT chưa tick + scrollbar chưa ở đáy → click "Page down" → refresh
    //   3. Exit khi đã đủ STT hoặc scrollbar ở đáy hoặc đã duyệt MAX_PAGES (safety).
    const MAX_PAGES: usize = 50; // 50 page × ~30 rows = 1500 invoice — quá đủ
    let mut page = 0usize;
    let mut total_found = 0usize;
    let t_tick_loop = Instant::now();
    loop {
        // Phase #11: page 0 dùng lại snapshot vừa warm ở radio_reload (tránh rebuild
        // thừa ~3-4s). page>=1 vừa scroll → snapshot stale → mới cần invalidate.
        if page > 0 {
            form.invalidate_snapshot_full();
        }
        let found = tick_rows_by_stt(form, &stts_wanted, &mut ticked)?;
        total_found += found;
        ui_log_info(format!(
            "[xml_export/{:?}] page {} — tick {} rows (tổng {}/{})",
            flow, page, found, ticked.len(), stts_wanted.len()
        ));

        // Đã đủ STT → dừng
        if ticked.len() >= stts_wanted.len() { break; }
        // Safety: đã duyệt quá nhiều page
        page += 1;
        if page >= MAX_PAGES {
            ui_log(LogLevel::Warn, format!(
                "[xml_export/{:?}] Đã scan {} page nhưng chỉ tick được {}/{} STT — dừng",
                flow, page, ticked.len(), stts_wanted.len()));
            break;
        }

        // Thử scroll 1 trang xuống. Nếu fail (không có scrollbar / đã ở đáy) → break.
        if !scroll_grid_page_down(form)? {
            ui_log_info(format!(
                "[xml_export/{:?}] Scrollbar ở đáy hoặc không có — dừng scan",
                flow));
            break;
        }
        // Phase #11: invalidate snapshot được xử lý ở ĐẦU vòng lặp (khi page>0) —
        // không invalidate lại ở đây để tránh gọi 2 lần (scroll_grid_page_down cũng
        // đã sleep 300ms + detect thumb movement nên grid đã render xong).
    }
    let tick_loop_ms = t_tick_loop.elapsed().as_millis();
    timing::record_step("xml.tick_loop", radio_name, StepKind::Full,
        tick_loop_ms, true,
        &format!("pages={} ticked={}/{}", page + 1, ticked.len(), stts_wanted.len()));
    ui_log_info(format!(
        "[xml_export/{:?}] Tick loop xong trong {}ms ({} pages, {}/{} STT)",
        flow, tick_loop_ms, page + 1, ticked.len(), stts_wanted.len()));
    let _ = total_found;

    // Những STT không tìm thấy → fail, ghi lý do
    let not_found: Vec<&XmlExportItem> = items
        .iter()
        .filter(|it| !ticked.contains(it.so_to_khai.trim()))
        .collect();
    for nf in &not_found {
        out.failed.push(XmlExportFail {
            invoice_no: nf.invoice_no.clone(),
            so_to_khai: nf.so_to_khai.clone(),
            flow: nf.flow,
            reason: format!(
                "Không tìm thấy STT {} trong grid ECUS (flow={:?})",
                nf.so_to_khai, flow
            ),
        });
    }

    if ticked.is_empty() {
        ui_log(
            LogLevel::Warn,
            format!(
                "[xml_export/{:?}] Không tick được STT nào — skip Export cho flow này",
                flow
            ),
        );
        return Ok(out);
    }

    // Click "Export tờ khai..."
    progress(
        &format!("XML: click 'Export tờ khai...' ({} STT)", ticked.len()),
        lerp(pct_start, pct_end, 0.40),
    );
    let t_popups = Instant::now();
    click_button(form, "Export tờ khai...")?;

    // Popup 1: "Chọn thư mục" — click "Chọn"
    // Phase #11: gộp wait + attach (trước đây quét 2 lần) + quét top-level (rẻ).
    let dlg_choose = wait_and_attach_dialog("Chọn thư mục", Duration::from_secs(8))?;
    click_button_window(&dlg_choose, "Chọn")?;

    // Popup 2: "Thông báo" — "Kết quả Thực Hiện" — click "Đóng"
    let dlg_ketqua = wait_and_attach_dialog("Thông báo", Duration::from_secs(15))?;
    click_button_window(&dlg_ketqua, "Đóng")?;

    // Popup 3: "Thông báo" — "Đã Export... Bạn có muốn mở thư mục..." — click "No"
    let dlg_open = wait_and_attach_dialog("Thông báo", Duration::from_secs(8))?;
    click_button_window(&dlg_open, "No")?;
    let popups_ms = t_popups.elapsed().as_millis();
    timing::record_step("xml.popups_flow", "Export+3popups", StepKind::Full,
        popups_ms, true, &format!("{} STT", ticked.len()));
    ui_log_info(format!(
        "[xml_export/{:?}] Popup flow xong trong {}ms ({} STT)", flow, popups_ms, ticked.len()));

    // Poll folder — chờ file XML mới xuất hiện (tạo ra sau files_before)
    progress(
        &format!("XML: chờ file XML mới xuất hiện trong {}", export_folder.display()),
        lerp(pct_start, pct_end, 0.70),
    );
    let t_files = Instant::now();
    let new_files = wait_for_new_files(
        export_folder,
        files_before,
        ticked.len(),
        XML_FILE_WAIT_TIMEOUT,
    )?;
    let files_ms = t_files.elapsed().as_millis();
    timing::record_step("xml.wait_files", "XML.new_files", StepKind::Wait,
        files_ms, true, &format!("expected={} got={}", ticked.len(), new_files.len()));

    // Map STT → invoice_no
    let stt_to_inv: HashMap<String, &XmlExportItem> = items
        .iter()
        .map(|it| (it.so_to_khai.trim().to_string(), it))
        .collect();

    for f in new_files {
        if let Some(stt) = extract_stt_from_filename(&f) {
            if let Some(inv) = stt_to_inv.get(&stt) {
                out.succeeded.push(XmlExportOk {
                    invoice_no: inv.invoice_no.clone(),
                    so_to_khai: inv.so_to_khai.clone(),
                    flow: inv.flow,
                    xml_path: f,
                });
            } else {
                ui_log(
                    LogLevel::Warn,
                    format!(
                        "[xml_export] File {} (STT {}) không nằm trong JOB — bỏ qua",
                        f.display(),
                        stt
                    ),
                );
            }
        }
    }

    // STT đã tick nhưng không tìm thấy file → báo fail
    let seen_stts: HashSet<String> =
        out.succeeded.iter().map(|s| s.so_to_khai.clone()).collect();
    for stt in ticked.iter() {
        if !seen_stts.contains(stt) {
            if let Some(inv) = stt_to_inv.get(stt) {
                out.failed.push(XmlExportFail {
                    invoice_no: inv.invoice_no.clone(),
                    so_to_khai: inv.so_to_khai.clone(),
                    flow: inv.flow,
                    reason: format!(
                        "Đã tick + Export nhưng không thấy file {} trong {} sau {}s",
                        xml_file_name_for_stt(stt),
                        export_folder.display(),
                        XML_FILE_WAIT_TIMEOUT.as_secs()
                    ),
                });
            }
        }
    }

    Ok(out)
}

// ───────────────────── UIA helpers ─────────────────────

/// Mở menu Hệ thống → 17. Export, import dữ liệu → 2. Export, import dữ liệu CX
///
/// Phase #10: giảm sleep cứng + thêm timing chi tiết cho mỗi bước.
fn open_export_import_window(main_window: &Locator) -> Result<Locator> {
    let t_total = Instant::now();
    ui_log_info("[xml_export] Mở menu Hệ thống → 17. Export, import dữ liệu → 2. CX");

    let t_focus = Instant::now();
    main_window.focus_main()?;
    thread::sleep(Duration::from_millis(50)); // Phase #10: 80→50ms
    timing::record_step("xml.open_window", "Main.focus", StepKind::Action,
        t_focus.elapsed().as_millis(), true, "");

    let t_alth = Instant::now();
    crate::automation::ecus::send_alt_combo(crate::automation::ecus::VK_H)?;
    thread::sleep(Duration::from_millis(150)); // Phase #10: 250→150ms
    timing::record_step("xml.open_window", "Menu.Alt+H", StepKind::Action,
        t_alth.elapsed().as_millis(), true, "");

    let t_m17 = Instant::now();
    main_window.invoke_name(MENU_PARENT)?;
    thread::sleep(Duration::from_millis(120)); // Phase #10: 300→120ms
    timing::record_step("xml.open_window", "Menu.17", StepKind::Action,
        t_m17.elapsed().as_millis(), true, "");

    let t_cx = Instant::now();
    main_window.invoke_name(MENU_ITEM_CX)?;
    // Phase #10: 500ms sleep cứng → BỎ, attach_with_retry dưới đã poll 80ms
    timing::record_step("xml.open_window", "Menu.2.CX", StepKind::Action,
        t_cx.elapsed().as_millis(), true, "");

    let t_attach = Instant::now();
    let form = attach_with_retry(WINDOW_TITLE, Duration::from_secs(8))?;
    let attach_ms = t_attach.elapsed().as_millis();
    timing::record_step("xml.open_window", "Form.ExportImport.attach", StepKind::Wait,
        attach_ms, true, "");

    let total_ms = t_total.elapsed().as_millis();
    ui_log_info(format!(
        "[xml_export] Attach form OK (attach {}ms, tổng {}ms)", attach_ms, total_ms));
    timing::record_step("xml.open_window", "Form.ExportImport", StepKind::Full,
        total_ms, true, "");
    Ok(form)
}

fn attach_with_retry(title: &str, timeout: Duration) -> Result<Locator> {
    let deadline = Instant::now() + timeout;
    let mut last: Option<String> = None;
    while Instant::now() < deadline {
        match Locator::attach(title) {
            Ok(w) => return Ok(w),
            Err(e) => last = Some(e.to_string()),
        }
        thread::sleep(Duration::from_millis(80)); // Phase #10: 250→80ms
    }
    Err(anyhow!(
        "Không attach được window '{}' trong {}s (last: {:?})",
        title,
        timeout.as_secs(),
        last
    ))
}

/// Phase #12: Dò + attach dialog (gộp wait + attach 1 lần).
///
/// BÀI HỌC Phase #11: đổi sang quét TOP-LEVEL (root.children của desktop) + get_name từng
/// cửa sổ → chậm và NGUY HIỂM: get_name trên 1 cửa sổ lạ/treo của máy (browser, IDE…) có
/// thể BLOCK cả phút → bước "click No" chờ >60s. Quay lại quét trong CÂY ECUS
/// (`Locator::attach` → find_descendant_window_contains) — chỉ duyệt vài cửa sổ con của
/// ECUS (dialog của chính nó), responsive, không treo.
///
/// Tối ưu giữ lại: GỘP wait + attach (poll `Locator::attach` trả LUÔN Locator khi thấy →
/// 1 lần quét/poll thay vì 2 như bản gốc). Poll 120ms. Ghi timing "xml.wait_window" như cũ.
fn wait_and_attach_dialog(title: &str, timeout: Duration) -> Result<Locator> {
    let t0 = Instant::now();
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(loc) = Locator::attach_dialog(title) {
            timing::record_step("xml.wait_window", title, StepKind::Wait,
                t0.elapsed().as_millis(), true, "attach");
            return Ok(loc);
        }
        if Instant::now() >= deadline {
            timing::record_step("xml.wait_window", title, StepKind::Wait,
                t0.elapsed().as_millis(), false, "timeout");
            return Err(anyhow!(
                "Không attach được dialog '{}' trong {}s", title, timeout.as_secs()));
        }
        thread::sleep(Duration::from_millis(120));
    }
}

/// Maximize form con (button 'Maximize' trong title bar — Name="Maximize")
fn maximize_form(form: &Locator) -> Result<()> {
    let t0 = Instant::now();
    if let Err(e) = form.invoke_name("Maximize") {
        ui_log(
            LogLevel::Warn,
            format!("[xml_export] Click Maximize fail (form có thể đã max): {}", e),
        );
    }
    thread::sleep(Duration::from_millis(200)); // Phase #10: 250→200ms
    timing::record_step("xml.maximize", "Form.Maximize", StepKind::Action,
        t0.elapsed().as_millis(), true, "");
    Ok(())
}

/// Phase #10: Prewarm snapshot của form Export/Import — dummy find_by_name_exact
/// để UIA scan toàn bộ descendants + build snapshot in-memory. Sau đó mọi find
/// tiếp theo khớp qua snapshot (~0ms) thay vì mỗi lần 3-4s.
///
/// Giống `prewarm_form_snapshot` trong ecus.rs. Tránh 4s lag ở find_by_name_exact
/// đầu tiên khi tick Row0 hoặc wait radio.
fn prewarm_form_snapshot(form: &Locator) {
    let t0 = Instant::now();
    // Radio button "Tờ khai nhập" tồn tại ở cả 2 flow → dùng làm dummy find
    let _ = form.find_by_name_exact("Tờ khai nhập");
    let ms = t0.elapsed().as_millis();
    timing::record_step("xml.prewarm", "Form.snapshot_build", StepKind::Wait,
        ms, true, "dummy find 'Tờ khai nhập'");
    ui_log_info(format!("[xml_export] Prewarm snapshot xong ({}ms)", ms));
}

fn click_radio(form: &Locator, name: &str) -> Result<()> {
    let t0 = Instant::now();
    form.invoke_name(name)
        .map_err(|e| anyhow!("Click radio '{}' fail: {}", name, e))?;
    thread::sleep(Duration::from_millis(100)); // Phase #10: 150→100ms
    timing::record_step("xml.radio", name, StepKind::Action,
        t0.elapsed().as_millis(), true, "");
    Ok(())
}

/// HANDOFF v6 Phase #9: Click button bằng MOUSE (không UIA Invoke).
///
/// Lý do: UIA Invoke trên button mở modal dialog (vd "Export tờ khai..." → popup
/// "Chọn thư mục") bị BLOCK tới khi modal đóng → timeout với error
/// "SetWindowsHookEx() succeeded but hooked target is not responding" sau ~60s.
/// Cùng pattern đã dùng cho "Ghi", "Chọn tập tin..." trong ecus.rs.
fn click_button(form: &Locator, name: &str) -> Result<()> {
    let t_find = Instant::now();
    let el = form.find_by_name_exact(name)
        .map_err(|e| anyhow!("Click button '{}' find fail: {}", name, e))?;
    let find_ms = t_find.elapsed().as_millis();
    let r = get_rect(&el)
        .map_err(|e| anyhow!("Click button '{}' get_rect fail: {}", name, e))?;
    let cx = r.x + r.w / 2;
    let cy = r.y + r.h / 2;
    let t_act = Instant::now();
    mouse_click_abs(cx, cy);
    thread::sleep(Duration::from_millis(200)); // Phase #10: 250→200ms
    let act_ms = t_act.elapsed().as_millis();
    ui_log_info(format!(
        "[xml_export] Mouse click '{}' ({},{}) | find {}ms, action {}ms",
        name, cx, cy, find_ms, act_ms));
    timing::record_step("xml.click_button", name, StepKind::Find, find_ms, true, "");
    timing::record_step("xml.click_button", name, StepKind::Action, act_ms, true, "");
    Ok(())
}

fn click_button_window(window: &Locator, name: &str) -> Result<()> {
    let t_find = Instant::now();
    let el = window.find_by_name_exact(name)
        .map_err(|e| anyhow!("Click button '{}' trong window find fail: {}", name, e))?;
    let find_ms = t_find.elapsed().as_millis();
    let r = get_rect(&el)
        .map_err(|e| anyhow!("Click button '{}' trong window get_rect fail: {}", name, e))?;
    let cx = r.x + r.w / 2;
    let cy = r.y + r.h / 2;
    let t_act = Instant::now();
    mouse_click_abs(cx, cy);
    thread::sleep(Duration::from_millis(200)); // Phase #10: 250→200ms
    let act_ms = t_act.elapsed().as_millis();
    ui_log_info(format!(
        "[xml_export] Mouse click '{}' (window) ({},{}) | find {}ms, action {}ms",
        name, cx, cy, find_ms, act_ms));
    timing::record_step("xml.click_button_window", name, StepKind::Find, find_ms, true, "");
    timing::record_step("xml.click_button_window", name, StepKind::Action, act_ms, true, "");
    Ok(())
}

fn close_form(form: &Locator) -> Result<()> {
    // Thử button "Đóng" ở footer trước
    if form.invoke_name("Đóng").is_ok() {
        thread::sleep(Duration::from_millis(200));
        return Ok(());
    }
    // Fallback: Close của title bar
    form.invoke_name("Close")?;
    Ok(())
}

/// Duyệt grid theo name pattern `Số TT Row{n}` / `Lựa chọn Row{n}` — tick những row
/// có STT trùng `stts_wanted`. Trả số rows đã tick thành công.
///
/// TẠM THỜI không scroll — chỉ duyệt rows mà snapshot hiện tại thấy được.
fn tick_rows_by_stt(
    form: &Locator,
    stts_wanted: &HashSet<String>,
    ticked: &mut HashSet<String>,
) -> Result<usize> {
    let mut n_ticked = 0;
    // Phase #11: Lấy CHÍNH XÁC các row index tồn tại từ snapshot (đã warm ở
    // radio_reload / đầu vòng tick) thay vì probe 0..500 rồi ăn 1 lần find_first
    // not-found (full tree traversal ~1-2s) ở row cuối+1. Name pattern "Số TT Row12"
    // → parse ra 12.
    let mut row_idxs: Vec<usize> = form
        .names_with_prefix_snapshot("Số TT Row")
        .iter()
        .filter_map(|n| n.trim_start_matches("Số TT Row").trim().parse::<usize>().ok())
        .collect();
    row_idxs.sort_unstable();
    row_idxs.dedup();
    if row_idxs.is_empty() {
        ui_log(
            LogLevel::Warn,
            "[xml_export] Grid trống — không có row nào để tick".to_string(),
        );
        return Ok(0);
    }
    for i in row_idxs {
        let stt_name = format!("Số TT Row{}", i);
        let tick_name = format!("Lựa chọn Row{}", i);

        // Đọc STT — Name="Số TT Row{n}" là DataItem có ValuePattern
        let stt_value = match form.get_value_by_name(&stt_name) {
            Ok(v) => v.trim().to_string(),
            Err(_) => continue, // row biến mất giữa chừng → bỏ qua
        };
        if stt_value.is_empty() {
            continue;
        }
        if !stts_wanted.contains(&stt_value) {
            continue;
        }
        if ticked.contains(&stt_value) {
            continue; // đã tick ở row trùng trước đó (không nên, nhưng an toàn)
        }
        // HANDOFF v6 Phase #9: Tick checkbox bằng MOUSE CLICK vào rect của cell.
        //
        // InvokePattern trên VB6 True DB Grid checkbox KHÔNG toggle thực sự (chỉ set
        // focus) → cell hiển thị value = "False" dù log báo success. User confirm qua
        // screenshot: sau Tick Row0 STT=1187, cột 'Lựa chọn' vẫn là "False".
        //
        // Mouse click mô phỏng đúng thao tác người dùng: click vào cell → VB6 toggle
        // value True ↔ False. Check xong verify bằng get_value (nếu sau click value
        // vẫn không đổi → log warn + skip, nhưng không fail cả job).
        let ticked_ok = match form.find_by_name_exact(&tick_name) {
            Ok(el) => {
                match get_rect(&el) {
                    Ok(r) => {
                        let cx = r.x + r.w / 2;
                        let cy = r.y + r.h / 2;
                        // Đọc value TRƯỚC click để detect toggle
                        let before = Locator::get_value(&el).unwrap_or_default();
                        mouse_click_abs(cx, cy);
                        thread::sleep(Duration::from_millis(120)); // VB6 commit state
                        // Verify: đọc value SAU click
                        let after = Locator::get_value(&el).unwrap_or_default();
                        let toggled = before.trim() != after.trim();
                        let is_true = after.trim().eq_ignore_ascii_case("true")
                            || after.trim() == "1"
                            || after.trim() == "✓";
                        if toggled || is_true {
                            ui_log_info(format!(
                                "[xml_export] Tick Row{} STT={} (click {},{}) | '{}' → '{}'",
                                i, stt_value, cx, cy, before, after
                            ));
                            true
                        } else {
                            // Click nhưng không toggle → thử ValuePattern set "True" fallback
                            ui_log(LogLevel::Warn, format!(
                                "[xml_export] Mouse click Row{} không toggle ('{}' → '{}'), \
                                 thử ValuePattern set True", i, before, after));
                            if Locator::set_value(&el, "True").is_ok() {
                                thread::sleep(Duration::from_millis(120));
                                let after2 = Locator::get_value(&el).unwrap_or_default();
                                let ok = after2.trim().eq_ignore_ascii_case("true")
                                    || after2.trim() == "1";
                                if ok {
                                    ui_log_info(format!(
                                        "[xml_export] Tick Row{} STT={} qua ValuePattern fallback",
                                        i, stt_value));
                                }
                                ok
                            } else {
                                false
                            }
                        }
                    }
                    Err(e) => {
                        ui_log(LogLevel::Warn, format!(
                            "[xml_export] Tick Row{} STT={} get_rect fail: {}",
                            i, stt_value, e));
                        false
                    }
                }
            }
            Err(e) => {
                ui_log(LogLevel::Warn, format!(
                    "[xml_export] Tick Row{} STT={} find '{}' fail: {}",
                    i, stt_value, tick_name, e));
                false
            }
        };
        if ticked_ok {
            ticked.insert(stt_value.clone());
            n_ticked += 1;
        }
    }
    Ok(n_ticked)
}

// ───────────────────── Scroll helpers ─────────────────────

/// Scroll grid xuống 1 trang bằng cách click button "Page down" của scrollbar dọc.
///
/// UIA tree của ECUS5 "Export, Import tờ khai" window:
/// ```
/// window 'Export, Import tờ khai'
///   group 'Kết quả tìm kiếm'
///     pane ''
///       scroll bar ''
///         button 'Line up'
///         thumb 'Position'     ← BoundingRectangle thay đổi khi scroll
///         button 'Page down'   ← click để scroll 1 trang
///         button 'Line down'
/// ```
///
/// Return:
/// - `Ok(true)`  nếu đã scroll (thumb bounding rect di chuyển)
/// - `Ok(false)` nếu không có scrollbar HOẶC đã ở đáy (thumb không di chuyển sau click)
/// - `Err(_)`    nếu lỗi nghiêm trọng khi lấy UIA
fn scroll_grid_page_down(form: &Locator) -> Result<bool> {
    let t0 = Instant::now();
    // 1. Lấy thumb rect BEFORE. Nếu không có thumb → grid fit viewport, không cần scroll.
    let thumb_before_opt = find_vertical_thumb_rect(form);
    if thumb_before_opt.is_none() {
        ui_log_info("[xml_export] Không tìm thấy thumb scrollbar — grid vừa khung".to_string());
        timing::record_step("xml.scroll", "Page down", StepKind::Full,
            t0.elapsed().as_millis(), true, "no_thumb");
        return Ok(false);
    }
    let thumb_before = thumb_before_opt.unwrap();

    // 2. Invoke "Page down" button.
    if let Err(e) = form.invoke_name("Page down") {
        ui_log_info(format!("[xml_export] Không invoke 'Page down': {} — coi như không có scroll", e));
        timing::record_step("xml.scroll", "Page down", StepKind::Full,
            t0.elapsed().as_millis(), false,
            &format!("invoke_fail: {}", e));
        return Ok(false);
    }

    // 3. Đợi ECUS5 render rows mới
    thread::sleep(Duration::from_millis(300));

    // 4. Lấy thumb rect AFTER
    let thumb_after = match find_vertical_thumb_rect(form) {
        Some(r) => r,
        None => {
            timing::record_step("xml.scroll", "Page down", StepKind::Full,
                t0.elapsed().as_millis(), false, "thumb_disappeared");
            return Ok(false);
        }
    };

    // 5. So sánh top position — nếu không đổi → đã ở đáy
    let moved = thumb_after.y != thumb_before.y;
    let ms = t0.elapsed().as_millis();
    if moved {
        ui_log_info(format!(
            "[xml_export] Scroll OK: thumb y {} → {} ({}ms)",
            thumb_before.y, thumb_after.y, ms));
        timing::record_step("xml.scroll", "Page down", StepKind::Full, ms, true,
            &format!("y={}→{}", thumb_before.y, thumb_after.y));
    } else {
        ui_log_info(format!(
            "[xml_export] Thumb không di chuyển (y={}) — coi như đáy ({}ms)",
            thumb_before.y, ms));
        timing::record_step("xml.scroll", "Page down", StepKind::Full, ms, true,
            &format!("at_bottom y={}", thumb_before.y));
    }
    Ok(moved)
}

/// Tìm thumb scrollbar DỌC (vertical) trong form và trả BoundingRectangle.
///
/// Note: trong 1 form có thể có NHIỀU element Name="Position" (scrollbar ngang + dọc
/// mỗi cái có 1 thumb). Ta cần chọn cái DỌC — đặc điểm: height > width (hẹp + cao).
///
/// Với ECUS5, thumb dọc từ screenshot: l=2520, t=276, r=2546, b=630/1350
/// → width ≈ 26, height ≈ 354/1074. Rõ ràng height >> width.
fn find_vertical_thumb_rect(form: &Locator) -> Option<Rect> {
    // Có thể có 1-2 element Name="Position" (scrollbar ngang + dọc). Duyệt tất cả,
    // chọn cái DỌC (height > width) và có height lớn nhất (thumb chính của grid).
    let all = form.find_all_by_name("Position").ok()?;
    let mut best: Option<Rect> = None;
    for el in all.iter() {
        if let Ok(r) = get_rect(el) {
            if r.h > r.w {
                match best.as_ref() {
                    None => best = Some(r),
                    Some(b) if r.h > b.h => best = Some(r),
                    _ => {}
                }
            }
        }
    }
    best
}

// ───────────────────── File-system helpers ─────────────────────

fn scan_xml_files(folder: &Path) -> Result<HashSet<PathBuf>> {
    let mut set = HashSet::new();
    for e in std::fs::read_dir(folder)? {
        let e = e?;
        let p = e.path();
        if p.extension().and_then(|s| s.to_str()).unwrap_or("") == "xml" {
            set.insert(p);
        }
    }
    Ok(set)
}

fn wait_for_new_files(
    folder: &Path,
    before: &HashSet<PathBuf>,
    expected_count: usize,
    timeout: Duration,
) -> Result<Vec<PathBuf>> {
    let deadline = Instant::now() + timeout;
    loop {
        let now_set = scan_xml_files(folder)?;
        let new_files: Vec<PathBuf> =
            now_set.difference(before).cloned().collect();
        if new_files.len() >= expected_count {
            return Ok(new_files);
        }
        if Instant::now() >= deadline {
            ui_log(
                LogLevel::Warn,
                format!(
                    "[xml_export] Timeout chờ {} file XML, chỉ thấy {} file mới",
                    expected_count,
                    new_files.len()
                ),
            );
            return Ok(new_files); // Trả về những gì có
        }
        thread::sleep(XML_FILE_POLL_INTERVAL);
    }
}

/// Parse `ECUS5VNACCS2018_ToKhai__STT1034.xml` → `"1034"`
fn extract_stt_from_filename(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    const PREFIX: &str = "ECUS5VNACCS2018_ToKhai__STT";
    const SUFFIX: &str = ".xml";
    if !name.starts_with(PREFIX) || !name.ends_with(SUFFIX) {
        return None;
    }
    let mid = &name[PREFIX.len()..name.len() - SUFFIX.len()];
    if mid.is_empty() {
        None
    } else {
        Some(mid.to_string())
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_extract_stt() {
        let p = PathBuf::from(r"C:\x\ECUS5VNACCS2018_ToKhai__STT1034.xml");
        assert_eq!(extract_stt_from_filename(&p), Some("1034".to_string()));
        let p2 = PathBuf::from("ECUS5VNACCS2018_ToKhai__STT999999.xml");
        assert_eq!(extract_stt_from_filename(&p2), Some("999999".to_string()));
        let p3 = PathBuf::from("random.xml");
        assert_eq!(extract_stt_from_filename(&p3), None);
    }

    #[test]
    fn test_xml_file_name_for_stt() {
        assert_eq!(
            xml_file_name_for_stt("1034"),
            "ECUS5VNACCS2018_ToKhai__STT1034.xml"
        );
        assert_eq!(
            xml_file_name_for_stt("  1180  "),
            "ECUS5VNACCS2018_ToKhai__STT1180.xml"
        );
    }
}
