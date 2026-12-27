//! Scan 1 folder được user drop vào.
//! Mỗi folder con = 1 invoice = 1 bộ hồ sơ.
//!
//! ─────────── Rework M2 (HANDOFF v5) ───────────
//!  - BỎ yêu cầu file xlsx "HANG NHAP/HANG XUAT" (tool tự build từ invoice + master_data).
//!    Folder hợp lệ chỉ cần: Invoice + (tùy loại) AWB / Thông báo hàng đến.
//!  - Mã loại hình DETECT TỪ TÊN FOLDER (không còn lấy từ tên file xlsx):
//!      format "<mã folder> - AWB <số AWB> - <mã loại hình>"  (vd "LG26122109 - AWB 1397407631 - E11")
//!      → split " - ", phần CUỐI = mã loại hình.
//!      · >3 phần → vẫn lấy phần cuối + WARNING (vẫn cho upload).
//!      · không tách được mã → folder INVALID (bỏ khỏi batch upload).
//!  - Loại (nhập/xuất) do USER chọn ở popup (dropdown) — KHÔNG auto-detect từ mã loại hình.
//!
//! ─────────── EXPORT folder con ───────────
//!  - 1 file PDF (Invoice merged, tên = số invoice VD 13774357.pdf)
//!
//! ─────────── IMPORT folder con ───────────
//!  - 1 file "*_SCI.pdf"  → Commercial Invoice → MAIN pdf + derive invoice_no
//!  - 1 file "*AWB*.pdf"  → Airway Bill
//!  - 1 file "*TBHD*" / "thong bao hang den*" (.docx/.doc/.pdf) → Arrival Notice
//!
//! Nếu folder không đủ file hợp lệ HOẶC không parse được mã loại hình → đưa vào `invalid`.

use crate::models::{Carrier, ExtraFile, FileRole, FlowType, LogLevel, ScanError, ScanResult,
                    ScannedFolder};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

pub fn scan_folder(root: &Path, flow: FlowType) -> ScanResult {
    let mut valid = Vec::new();
    let mut invalid = Vec::new();

    if is_leaf_folder(root) {
        scan_one_leaf(root, flow, &mut valid, &mut invalid);
        return ScanResult { valid, invalid };
    }

    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() { continue; }
            if is_leaf_folder(&path) {
                scan_one_leaf(&path, flow, &mut valid, &mut invalid);
            } else {
                if let Ok(sub) = std::fs::read_dir(&path) {
                    for e2 in sub.flatten() {
                        let p2 = e2.path();
                        if p2.is_dir() && is_leaf_folder(&p2) {
                            scan_one_leaf(&p2, flow, &mut valid, &mut invalid);
                        }
                    }
                }
            }
        }
    }

    ScanResult { valid, invalid }
}

fn is_leaf_folder(path: &Path) -> bool {
    if let Ok(entries) = std::fs::read_dir(path) {
        for e in entries.flatten() {
            if e.path().is_file() { return true; }
        }
    }
    false
}

fn is_junk_file(name_lc: &str) -> bool {
    name_lc == "thumbs.db" || name_lc == ".ds_store" || name_lc == "desktop.ini"
        || name_lc.starts_with("~$") || name_lc.ends_with(".tmp") || name_lc.starts_with(".")
}

/// Strip dấu tiếng Việt + lowercase để match tên file lộn xộn.
/// "Thông báo hàng đến" → "thong bao hang den", "TBHĐ" → "tbhd".
pub fn normalize_vn(s: &str) -> String {
    s.chars().map(|c| match c {
        'à'|'á'|'ả'|'ã'|'ạ'|'ă'|'ằ'|'ắ'|'ẳ'|'ẵ'|'ặ'|'â'|'ầ'|'ấ'|'ẩ'|'ẫ'|'ậ'
        |'À'|'Á'|'Ả'|'Ã'|'Ạ'|'Ă'|'Ằ'|'Ắ'|'Ẳ'|'Ẵ'|'Ặ'|'Â'|'Ầ'|'Ấ'|'Ẩ'|'Ẫ'|'Ậ' => 'a',
        'è'|'é'|'ẻ'|'ẽ'|'ẹ'|'ê'|'ề'|'ế'|'ể'|'ễ'|'ệ'
        |'È'|'É'|'Ẻ'|'Ẽ'|'Ẹ'|'Ê'|'Ề'|'Ế'|'Ể'|'Ễ'|'Ệ' => 'e',
        'ì'|'í'|'ỉ'|'ĩ'|'ị'|'Ì'|'Í'|'Ỉ'|'Ĩ'|'Ị' => 'i',
        'ò'|'ó'|'ỏ'|'õ'|'ọ'|'ô'|'ồ'|'ố'|'ổ'|'ỗ'|'ộ'|'ơ'|'ờ'|'ớ'|'ở'|'ỡ'|'ợ'
        |'Ò'|'Ó'|'Ỏ'|'Õ'|'Ọ'|'Ô'|'Ồ'|'Ố'|'Ổ'|'Ỗ'|'Ộ'|'Ơ'|'Ờ'|'Ớ'|'Ở'|'Ỡ'|'Ợ' => 'o',
        'ù'|'ú'|'ủ'|'ũ'|'ụ'|'ư'|'ừ'|'ứ'|'ử'|'ữ'|'ự'
        |'Ù'|'Ú'|'Ủ'|'Ũ'|'Ụ'|'Ư'|'Ừ'|'Ứ'|'Ử'|'Ữ'|'Ự' => 'u',
        'ỳ'|'ý'|'ỷ'|'ỹ'|'ỵ'|'Ỳ'|'Ý'|'Ỷ'|'Ỹ'|'Ỵ' => 'y',
        'đ'|'Đ' => 'd',
        c => c.to_ascii_lowercase(),
    }).collect()
}

/// Kết quả parse mã loại hình từ tên folder.
#[derive(Debug, Clone, Default)]
pub struct FolderCode {
    /// Mã loại hình (uppercase) nếu tách được, None nếu sai format.
    pub code: Option<String>,
    /// Cảnh báo (vd folder >3 phần) — vẫn cho upload.
    pub warning: Option<String>,
}

/// Parse mã loại hình từ TÊN FOLDER theo format:
///   "<mã folder> - AWB <số AWB> - <mã loại hình>"  (vd "LG26122109 - AWB 1397407631 - E11").
///
/// Quy tắc (HANDOFF v5 §Upload):
///   - Split theo " - ", bỏ phần rỗng, lấy phần CUỐI làm mã loại hình.
///   - Cần ≥2 phần (có separator " - ") và phần cuối giống mã loại hình (vd E11/E42/B11/G21).
///   - >3 phần → vẫn lấy phần cuối + set `warning`.
///   - Không tách được mã (không có separator / phần cuối không hợp lệ) → `code = None`.
pub fn parse_ma_loai_hinh_from_folder(folder_name: &str) -> FolderCode {
    let parts: Vec<&str> = folder_name
        .split(" - ")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() < 2 {
        return FolderCode::default(); // không có separator " - " → không tách được mã
    }
    let last = *parts.last().unwrap();
    // Mã loại hình: bỏ mọi khoảng trắng nội bộ, uppercase.
    let token: String = last.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_uppercase();
    // Validate dạng mã loại hình ECUS: bắt đầu bằng chữ, 2..=6 ký tự alnum, có ít nhất 1 chữ số.
    // Khớp E11 / E15 / E42 / E52 / B11 / G21 ... loại trừ chuỗi chữ thuần hay số thuần.
    let valid = (2..=6).contains(&token.len())
        && token.chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false)
        && token.chars().all(|c| c.is_ascii_alphanumeric())
        && token.chars().any(|c| c.is_ascii_digit());
    if !valid {
        return FolderCode::default();
    }
    let warning = if parts.len() > 3 {
        Some(format!(
            "Tên folder có {} phần (chuẩn 3: '<mã> - AWB <số> - <mã loại hình>') — lấy mã loại hình phần cuối = {}",
            parts.len(), token
        ))
    } else {
        None
    };
    FolderCode { code: Some(token), warning }
}

fn scan_one_leaf(
    folder: &Path,
    flow: FlowType,
    valid: &mut Vec<ScannedFolder>,
    invalid: &mut Vec<ScanError>,
) {
    match flow {
        FlowType::Export => scan_leaf_export(folder, valid, invalid),
        FlowType::Import => scan_leaf_import(folder, valid, invalid),
    }
}

// ───────────────── EXPORT ─────────────────
// Rework M2: chỉ cần Invoice (PDF). KHÔNG còn yêu cầu xlsx "HANG XUAT".
fn scan_leaf_export(
    folder: &Path,
    valid: &mut Vec<ScannedFolder>,
    invalid: &mut Vec<ScanError>,
) {
    let folder_name = folder.file_name().map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| folder.to_string_lossy().to_string());
    let folder_path = folder.to_string_lossy().to_string();

    let mut pdf: Option<PathBuf> = None;
    let mut total_size: u64 = 0;

    for e in WalkDir::new(folder).max_depth(2).into_iter().flatten() {
        if !e.file_type().is_file() { continue; }
        let path = e.path();
        let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        if is_junk_file(&name) { continue; }
        total_size += e.metadata().map(|m| m.len()).unwrap_or(0);

        // Invoice = file PDF đầu tiên (bỏ qua file xlsx danh sách hàng — tool tự build).
        if name.ends_with(".pdf") && pdf.is_none() {
            pdf = Some(path.to_path_buf());
        }
    }

    // Validate file: cần Invoice (PDF).
    let mut missing: Vec<&str> = Vec::new();
    if pdf.is_none() { missing.push("Invoice (PDF)"); }

    // Validate mã loại hình từ TÊN FOLDER.
    let folder_code = parse_ma_loai_hinh_from_folder(&folder_name);
    finish_leaf(
        folder_name, folder_path, flow_pdf(pdf), None, vec![],
        total_size, missing, folder_code, FlowType::Export, valid, invalid,
    );
}

// ───────────────── IMPORT ─────────────────
// Rework M2: cần SCI + AWB + Thông báo hàng đến. KHÔNG còn yêu cầu xlsx "HANG NHAP".
fn scan_leaf_import(
    folder: &Path,
    valid: &mut Vec<ScannedFolder>,
    invalid: &mut Vec<ScanError>,
) {
    let folder_name = folder.file_name().map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| folder.to_string_lossy().to_string());
    let folder_path = folder.to_string_lossy().to_string();

    let mut sci: Option<PathBuf> = None;
    let mut awb: Option<PathBuf> = None;
    let mut notice: Option<PathBuf> = None;
    let mut total_size: u64 = 0;

    for e in WalkDir::new(folder).max_depth(2).into_iter().flatten() {
        if !e.file_type().is_file() { continue; }
        let path = e.path();
        let name_orig = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let name = name_orig.to_lowercase();
        let name_vn = normalize_vn(&name_orig);
        if is_junk_file(&name) { continue; }
        total_size += e.metadata().map(|m| m.len()).unwrap_or(0);

        // Bỏ qua mọi file xlsx (không còn dùng file "HANG NHAP" của user).
        if name.ends_with(".xlsx") || name.ends_with(".xls") || name.ends_with(".xlsm") {
            continue;
        }

        // Arrival notice: .docx / .doc / .pdf — match sau khi strip dấu VN
        let is_notice_name = name_vn.contains("thong bao hang den")
            || name_vn.contains("thong_bao_hang_den")
            || name_vn.contains("thongbaohangden")
            || name_vn.starts_with("tbhd")
            || name_vn.contains("_tbhd")
            || name_vn.contains(" tbhd")
            || name_vn.contains("arrival notice");
        if is_notice_name && notice.is_none() {
            if name.ends_with(".docx") || name.ends_with(".doc") || name.ends_with(".pdf") {
                notice = Some(path.to_path_buf());
                continue;
            }
        }

        // PDF: phân vào SCI / AWB (strict — các PDF khác bỏ qua).
        if name.ends_with(".pdf") {
            if name.contains("_sci") || name.ends_with("sci.pdf") {
                if sci.is_none() { sci = Some(path.to_path_buf()); }
            } else if name.contains("awb") || name.contains("waybill") {
                if awb.is_none() { awb = Some(path.to_path_buf()); }
            }
        }
    }

    // Validate file: cần SCI + AWB + TBHĐ.
    let mut missing: Vec<&str> = Vec::new();
    if sci.is_none() { missing.push("Commercial Invoice"); }
    if awb.is_none() { missing.push("Airways Bill"); }
    if notice.is_none() { missing.push("TBHĐ"); }

    // Build extras (AWB + NOTICE) nếu file có (chỉ khi folder còn tiếp tục hợp lệ).
    let mut extras: Vec<ExtraFile> = Vec::new();
    if let Some(ref awb_p) = awb {
        extras.push(ExtraFile { role: FileRole::Awb, path: awb_p.to_string_lossy().to_string() });
    }
    if let Some(ref nt) = notice {
        extras.push(ExtraFile { role: FileRole::Notice, path: nt.to_string_lossy().to_string() });
    }

    // Validate mã loại hình từ TÊN FOLDER (KHÔNG còn lấy từ tên xlsx).
    let folder_code = parse_ma_loai_hinh_from_folder(&folder_name);
    finish_leaf(
        folder_name, folder_path, sci, awb, extras,
        total_size, missing, folder_code, FlowType::Import, valid, invalid,
    );
}

/// Dùng lại cho export: wrap option pdf để truyền cùng chữ ký `finish_leaf`.
#[inline]
fn flow_pdf(pdf: Option<PathBuf>) -> Option<PathBuf> { pdf }

/// Hoàn tất 1 leaf: tổng hợp lỗi file + lỗi mã loại hình → push vào valid/invalid.
#[allow(clippy::too_many_arguments)]
fn finish_leaf(
    folder_name: String,
    folder_path: String,
    main_pdf: Option<PathBuf>,
    awb_for_carrier: Option<PathBuf>,
    extras: Vec<ExtraFile>,
    total_size: u64,
    mut missing: Vec<&str>,
    folder_code: FolderCode,
    flow: FlowType,
    valid: &mut Vec<ScannedFolder>,
    invalid: &mut Vec<ScanError>,
) {
    // Gom lý do loại folder: thiếu file + sai format tên folder (không có mã loại hình).
    let mut reasons: Vec<String> = Vec::new();
    if !missing.is_empty() {
        reasons.push(format!("Thiếu file: {}", missing.join(", ")));
    }
    if folder_code.code.is_none() {
        reasons.push("Sai định dạng tên folder — không tách được mã loại hình \
            (cần dạng \"<mã> - AWB <số> - <mã loại hình>\")".to_string());
    }
    if !reasons.is_empty() {
        invalid.push(ScanError {
            folder_name: folder_name.clone(),
            folder_path,
            reason: reasons.join(" · "),
        });
        return;
    }
    missing.clear(); // đã hợp lệ

    // Cảnh báo tên folder >3 phần — vẫn upload, log ra panel trước khi add.
    if let Some(w) = &folder_code.warning {
        crate::models::ui_log(LogLevel::Warn, format!("⚠ {}: {}", folder_name, w));
    }

    let main_pdf = main_pdf.unwrap();

    // invoice_no:
    //   EXPORT → file_stem của PDF.
    //   IMPORT → strip "_SCI" + chỉ giữ chữ số (invoice number trên SCI thuần số).
    let tentative_invoice_no = match flow {
        FlowType::Export => main_pdf.file_stem().map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| folder_name.clone()),
        FlowType::Import => {
            let stem = main_pdf.file_stem().map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| folder_name.clone());
            let no_sci = strip_sci_suffix(&stem);
            let digits_only: String = no_sci.chars().filter(|c| c.is_ascii_digit()).collect();
            if digits_only.is_empty() { no_sci } else { digits_only }
        }
    };

    // Carrier: thử tên folder trước, fallback đọc text PDF (AWB nếu có, else main).
    let carrier_from_name = Carrier::from_str(&folder_name);
    let carrier = if carrier_from_name != Carrier::Unknown {
        carrier_from_name
    } else if let Some(ref awb_p) = awb_for_carrier {
        detect_carrier_from_pdf(awb_p)
    } else {
        detect_carrier_from_pdf(&main_pdf)
    };

    valid.push(ScannedFolder {
        folder_name,
        folder_path,
        pdf_path: main_pdf.to_string_lossy().to_string(),
        xlsx_path: None, // tool tự build HANG NHAP/XUAT.xlsx — không lấy từ folder user
        tentative_invoice_no,
        carrier,
        total_size_bytes: total_size,
        extra_files: extras,
        ma_loai_hinh: folder_code.code, // từ TÊN FOLDER
    });
}

fn strip_sci_suffix(stem: &str) -> String {
    if stem.len() >= 4 {
        let (head, tail) = stem.split_at(stem.len() - 4);
        if tail.eq_ignore_ascii_case("_sci") {
            return head.to_string();
        }
    }
    stem.to_string()
}

/// Đọc nhanh text của PDF để phát hiện carrier.
pub fn detect_carrier_from_pdf(pdf_path: &Path) -> Carrier {
    let bytes = match std::fs::read(pdf_path) {
        Ok(b) => b,
        Err(_) => return Carrier::Unknown,
    };
    let text = std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(&bytes).ok())
        .ok().flatten().unwrap_or_default();
    let up = text.to_uppercase();
    if up.contains("UPS SAVER") || up.contains("UPSWWSAVE") || up.contains("UPS EXPRESS")
        || up.contains("UPS WORLDWIDE") { return Carrier::Ups; }
    if up.contains("DHL EXPRESS") || up.contains(" DHL ") || up.contains("DHL WORLDWIDE")
        || up.contains("DHL-VNPT") { return Carrier::Dhl; }
    if up.contains("FEDEX") || up.contains("FED EX") { return Carrier::Fedex; }
    Carrier::Unknown
}

pub fn fmt_size(bytes: u64) -> String {
    if bytes < 1024 { format!("{} B", bytes) }
    else if bytes < 1024 * 1024 { format!("{:.1} KB", bytes as f64 / 1024.0) }
    else { format!("{:.2} MB", bytes as f64 / 1024.0 / 1024.0) }
}
