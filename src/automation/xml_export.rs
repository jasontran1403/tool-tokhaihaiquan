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
const XML_FILE_POLL_INTERVAL: Duration = Duration::from_millis(500);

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

    // Chụp snapshot file đã có TRƯỚC khi export để loại trừ file cũ
    let files_before: HashSet<PathBuf> = scan_xml_files(export_folder_default)?;

    // ── Vòng 1: EXPORT (XK) ──
    if !xk.is_empty() {
        let tag = format!("XK ({} tờ)", xk.len());
        progress(&format!("XML: bắt đầu {}", tag), 10.0);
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
        result.succeeded.extend(r_xk.succeeded);
        result.failed.extend(r_xk.failed);
    }

    // ── Vòng 2: IMPORT (NK) ──
    if !nk.is_empty() {
        let tag = format!("NK ({} tờ)", nk.len());
        progress(&format!("XML: bắt đầu {}", tag), 50.0);
        // Refresh files_before (đã bao gồm file XK vừa tạo)
        let files_after_xk: HashSet<PathBuf> = scan_xml_files(export_folder_default)?;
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
    // Đợi grid reload sau khi đổi radio (ECUS5 reload từ DB).
    thread::sleep(Duration::from_millis(800));
    // Refresh snapshot sau reload
    form.invalidate_snapshot_full();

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
    loop {
        form.invalidate_snapshot_full(); // force re-scan sau scroll (snapshot stale)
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
        // Đợi ECUS5 reload rows sau scroll
        thread::sleep(Duration::from_millis(400));
    }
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
    click_button(form, "Export tờ khai...")?;

    // Popup 1: "Chọn thư mục" — click "Chọn"
    wait_for_window("Chọn thư mục", Duration::from_secs(8))?;
    let dlg_choose = Locator::attach("Chọn thư mục")
        .map_err(|e| anyhow!("Không attach được dialog 'Chọn thư mục': {}", e))?;
    click_button_window(&dlg_choose, "Chọn")?;

    // Popup 2: "Thông báo" — "Kết quả Thực Hiện" — click "Đóng"
    wait_for_window("Thông báo", Duration::from_secs(15))?;
    let dlg_ketqua = Locator::attach("Thông báo")
        .map_err(|e| anyhow!("Không attach được dialog 'Thông báo' (Kết quả): {}", e))?;
    click_button_window(&dlg_ketqua, "Đóng")?;

    // Popup 3: "Thông báo" — "Đã Export... Bạn có muốn mở thư mục..." — click "No"
    wait_for_window("Thông báo", Duration::from_secs(8))?;
    let dlg_open = Locator::attach("Thông báo")
        .map_err(|e| anyhow!("Không attach được dialog 'Thông báo' (mở folder): {}", e))?;
    click_button_window(&dlg_open, "No")?;

    // Poll folder — chờ file XML mới xuất hiện (tạo ra sau files_before)
    progress(
        &format!("XML: chờ file XML mới xuất hiện trong {}", export_folder.display()),
        lerp(pct_start, pct_end, 0.70),
    );
    let new_files = wait_for_new_files(
        export_folder,
        files_before,
        ticked.len(),
        XML_FILE_WAIT_TIMEOUT,
    )?;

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
fn open_export_import_window(main_window: &Locator) -> Result<Locator> {
    ui_log_info("[xml_export] Mở menu Hệ thống → 17. Export, import dữ liệu → 2. CX");
    // Menu "Hệ thống" có AccessKey Alt+h theo Accessibility Insights
    main_window.focus_main()?;
    thread::sleep(Duration::from_millis(80));
    // Alt+H
    crate::automation::ecus::send_alt_combo(crate::automation::ecus::VK_H)?;
    thread::sleep(Duration::from_millis(250));
    // Click menu item 17
    main_window.invoke_name(MENU_PARENT)?;
    thread::sleep(Duration::from_millis(300));
    // Click submenu item 2 CX
    main_window.invoke_name(MENU_ITEM_CX)?;
    thread::sleep(Duration::from_millis(500));

    // Attach form con
    let form = attach_with_retry(WINDOW_TITLE, Duration::from_secs(8))?;
    ui_log_info("[xml_export] Attach form 'Export, Import tờ khai' OK");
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
        thread::sleep(Duration::from_millis(250));
    }
    Err(anyhow!(
        "Không attach được window '{}' trong {}s (last: {:?})",
        title,
        timeout.as_secs(),
        last
    ))
}

fn wait_for_window(title: &str, timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if Locator::attach(title).is_ok() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(150));
    }
    Err(anyhow!(
        "Timeout {}s chờ window '{}'",
        timeout.as_secs(),
        title
    ))
}

/// Maximize form con (button 'Maximize' trong title bar — Name="Maximize")
fn maximize_form(form: &Locator) -> Result<()> {
    if let Err(e) = form.invoke_name("Maximize") {
        ui_log(
            LogLevel::Warn,
            format!("[xml_export] Click Maximize fail (form có thể đã max): {}", e),
        );
    }
    thread::sleep(Duration::from_millis(250));
    Ok(())
}

fn click_radio(form: &Locator, name: &str) -> Result<()> {
    // RadioButton có SelectionItemPattern + InvokePattern → invoke là đủ
    form.invoke_name(name)
        .map_err(|e| anyhow!("Click radio '{}' fail: {}", name, e))?;
    thread::sleep(Duration::from_millis(150));
    Ok(())
}

/// HANDOFF v6 Phase #9: Click button bằng MOUSE (không UIA Invoke).
///
/// Lý do: UIA Invoke trên button mở modal dialog (vd "Export tờ khai..." → popup
/// "Chọn thư mục") bị BLOCK tới khi modal đóng → timeout với error
/// "SetWindowsHookEx() succeeded but hooked target is not responding" sau ~60s.
/// Cùng pattern đã dùng cho "Ghi", "Chọn tập tin..." trong ecus.rs.
fn click_button(form: &Locator, name: &str) -> Result<()> {
    let el = form.find_by_name_exact(name)
        .map_err(|e| anyhow!("Click button '{}' find fail: {}", name, e))?;
    let r = get_rect(&el)
        .map_err(|e| anyhow!("Click button '{}' get_rect fail: {}", name, e))?;
    let cx = r.x + r.w / 2;
    let cy = r.y + r.h / 2;
    ui_log_info(format!("[xml_export] Mouse click button '{}' tại ({},{})", name, cx, cy));
    mouse_click_abs(cx, cy);
    thread::sleep(Duration::from_millis(250));
    Ok(())
}

fn click_button_window(window: &Locator, name: &str) -> Result<()> {
    let el = window.find_by_name_exact(name)
        .map_err(|e| anyhow!("Click button '{}' trong window find fail: {}", name, e))?;
    let r = get_rect(&el)
        .map_err(|e| anyhow!("Click button '{}' trong window get_rect fail: {}", name, e))?;
    let cx = r.x + r.w / 2;
    let cy = r.y + r.h / 2;
    ui_log_info(format!("[xml_export] Mouse click button '{}' trong window tại ({},{})", name, cx, cy));
    mouse_click_abs(cx, cy);
    thread::sleep(Duration::from_millis(250));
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
    // ECUS5 mỗi khi refresh có thể đổi index; duyệt 0..N_MAX và ignore row không tồn tại.
    const N_MAX_ROWS: usize = 500;
    for i in 0..N_MAX_ROWS {
        let stt_name = format!("Số TT Row{}", i);
        let tick_name = format!("Lựa chọn Row{}", i);

        // Đọc STT — Name="Số TT Row{n}" là DataItem có ValuePattern
        let stt_value = match form.get_value_by_name(&stt_name) {
            Ok(v) => v.trim().to_string(),
            Err(_) => {
                // Row không tồn tại → out of range → break (các row sau cũng không có)
                // Nhưng chỉ break nếu đã gặp ít nhất 1 row; nếu Row0 chưa có = grid rỗng.
                if i == 0 {
                    ui_log(
                        LogLevel::Warn,
                        "[xml_export] Grid trống — không có row nào để tick".to_string(),
                    );
                }
                break;
            }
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
    // 1. Lấy thumb rect BEFORE. Nếu không có thumb → grid fit viewport, không cần scroll.
    let thumb_before_opt = find_vertical_thumb_rect(form);
    if thumb_before_opt.is_none() {
        ui_log_info("[xml_export] Không tìm thấy thumb scrollbar — grid vừa khung".to_string());
        return Ok(false);
    }
    let thumb_before = thumb_before_opt.unwrap();

    // 2. Invoke "Page down" button.
    if let Err(e) = form.invoke_name("Page down") {
        ui_log_info(format!("[xml_export] Không invoke 'Page down': {} — coi như không có scroll", e));
        return Ok(false);
    }

    // 3. Đợi ECUS5 render rows mới
    thread::sleep(Duration::from_millis(300));

    // 4. Lấy thumb rect AFTER
    let thumb_after = match find_vertical_thumb_rect(form) {
        Some(r) => r,
        None => return Ok(false),
    };

    // 5. So sánh top position — nếu không đổi → đã ở đáy
    let moved = thumb_after.y != thumb_before.y;
    if moved {
        ui_log_info(format!(
            "[xml_export] Scroll OK: thumb y {} → {}",
            thumb_before.y, thumb_after.y
        ));
    } else {
        ui_log_info(format!(
            "[xml_export] Thumb không di chuyển (y={}) — coi như đáy",
            thumb_before.y
        ));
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
