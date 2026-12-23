//! Scan 1 folder được user drop vào.
//! Mỗi folder con = 1 invoice = 1 bộ hồ sơ.
//!
//! ─────────── EXPORT folder con ───────────
//!  - 1 file PDF merged (tên = số invoice, VD: 13774357.pdf)
//!  - 1 file "HANG XUAT *.xlsx"
//!
//! ─────────── IMPORT folder con (Patch 37.32) ───────────
//!  - 1 file "*_SCI.pdf"        → Commercial Invoice → MAIN pdf + derive invoice_no
//!  - 1 file "*AWB*.pdf"        → Airway Bill
//!  - 1 file "*TBHD*" / "thong bao hang den*"  (.docx/.doc/.pdf) → Arrival Notice
//!  - 1 file "HANG NHAP_<CODE>_*.xlsx" → ma_loai_hinh (CODE) + template import
//!
//! Nếu folder không đủ file hợp lệ → đưa vào `invalid`.

use crate::models::{Carrier, ExtraFile, FileRole, FlowType, ScanError, ScanResult, ScannedFolder};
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

/// Patch 37.63.4: Strip dấu tiếng Việt + lowercase để match tên file lộn xộn.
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

// ───────────────── EXPORT (giữ nguyên logic cũ) ─────────────────
fn scan_leaf_export(
    folder: &Path,
    valid: &mut Vec<ScannedFolder>,
    invalid: &mut Vec<ScanError>,
) {
    let folder_name = folder.file_name().map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| folder.to_string_lossy().to_string());
    let folder_path = folder.to_string_lossy().to_string();

    let mut pdf: Option<PathBuf> = None;
    let mut xlsx: Option<PathBuf> = None;
    let mut total_size: u64 = 0;

    for e in WalkDir::new(folder).max_depth(2).into_iter().flatten() {
        if !e.file_type().is_file() { continue; }
        let path = e.path();
        let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        if is_junk_file(&name) { continue; }
        total_size += e.metadata().map(|m| m.len()).unwrap_or(0);

        if name.ends_with(".pdf") && pdf.is_none() {
            pdf = Some(path.to_path_buf());
        } else if name.ends_with(".xlsx") && name.contains("hang xuat") && xlsx.is_none() {
            xlsx = Some(path.to_path_buf());
        }
    }

    // Patch 37.63.4: Strict — cần CẢ 2 file. Thiếu file nào → list cụ thể.
    let mut missing: Vec<&str> = Vec::new();
    if pdf.is_none() { missing.push("Invoice"); }
    if xlsx.is_none() { missing.push("Danh sách hàng"); }
    if !missing.is_empty() {
        invalid.push(ScanError {
            folder_name, folder_path,
            reason: format!("Thiếu file: {}", missing.join(", ")),
        });
        return;
    }
    let pdf_path = pdf.unwrap();

    let tentative_invoice_no = pdf_path.file_stem().map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| folder_name.clone());

    let carrier_from_name = Carrier::from_str(&folder_name);
    let carrier = if carrier_from_name != Carrier::Unknown {
        carrier_from_name
    } else {
        detect_carrier_from_pdf(&pdf_path)
    };

    valid.push(ScannedFolder {
        folder_name, folder_path,
        pdf_path: pdf_path.to_string_lossy().to_string(),
        xlsx_path: xlsx.map(|p| p.to_string_lossy().to_string()),
        tentative_invoice_no, carrier,
        total_size_bytes: total_size,
        extra_files: vec![],
        ma_loai_hinh: None,
    });
}

// ───────────────── IMPORT (Patch 37.32) ─────────────────

/// Parse mã loại hình từ tên file xlsx: "HANG NHAP_E11_..." / "HANGNHAP E11..." → "E11".
/// Return uppercase CODE hoặc None nếu không match.
pub fn parse_ma_loai_hinh(filename: &str) -> Option<String> {
    // Chuẩn hoá: lowercase, bỏ "hang nhap" / "hangnhap" prefix, lấy token đầu tiên.
    let lc = filename.to_lowercase();
    let stripped = if let Some(rest) = lc.strip_prefix("hang nhap") {
        rest
    } else if let Some(rest) = lc.strip_prefix("hangnhap") {
        rest
    } else if let Some(rest) = lc.strip_prefix("hang_nhap") {
        rest
    } else {
        return None;
    };
    // Bỏ ký tự separator đầu (_ / - / space)
    let trimmed = stripped.trim_start_matches(|c: char| c == '_' || c == '-' || c == ' ');
    // Lấy token alphanumeric đầu tiên
    let end = trimmed.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(trimmed.len());
    let token = &trimmed[..end];
    if token.is_empty() { None } else { Some(token.to_uppercase()) }
}

fn strip_sci_suffix(stem: &str) -> String {
    // Case-insensitive strip trailing "_SCI" / "_sci"
    if stem.len() >= 4 {
        let (head, tail) = stem.split_at(stem.len() - 4);
        if tail.eq_ignore_ascii_case("_sci") {
            return head.to_string();
        }
    }
    stem.to_string()
}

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
    let mut xlsx: Option<PathBuf> = None;
    let mut ma_loai_hinh: Option<String> = None;
    let mut total_size: u64 = 0;

    for e in WalkDir::new(folder).max_depth(2).into_iter().flatten() {
        if !e.file_type().is_file() { continue; }
        let path = e.path();
        let name_orig = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let name = name_orig.to_lowercase();
        // Patch 37.63.4: normalize bỏ dấu để match TBHĐ/Thông báo hàng đến...
        let name_vn = normalize_vn(&name_orig);
        if is_junk_file(&name) { continue; }
        total_size += e.metadata().map(|m| m.len()).unwrap_or(0);

        // xlsx: HANG NHAP → parse ma_loai_hinh
        if name.ends_with(".xlsx") && (name_vn.starts_with("hang nhap")
                                       || name_vn.starts_with("hangnhap")
                                       || name_vn.starts_with("hang_nhap")) {
            if xlsx.is_none() { xlsx = Some(path.to_path_buf()); }
            if ma_loai_hinh.is_none() {
                ma_loai_hinh = parse_ma_loai_hinh(&name_orig);
            }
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

        // PDF: phân vào SCI / AWB (không fallback — strict)
        if name.ends_with(".pdf") {
            if name.contains("_sci") || name.ends_with("sci.pdf") {
                if sci.is_none() { sci = Some(path.to_path_buf()); }
            } else if name.contains("awb") || name.contains("waybill") {
                if awb.is_none() { awb = Some(path.to_path_buf()); }
            }
            // Các PDF khác (ngoài SCI/AWB) → bỏ qua (file rác)
        }
    }

    // Patch 37.63.4: STRICT — cần ĐỦ 4 file. Thiếu file nào → list cụ thể bằng
    // tên hiển thị user-friendly (VD "Thiếu file: Commercial Invoice, TBHĐ").
    let mut missing: Vec<&str> = Vec::new();
    if sci.is_none() { missing.push("Commercial Invoice"); }
    if awb.is_none() { missing.push("Airways Bill"); }
    if notice.is_none() { missing.push("TBHĐ"); }
    if xlsx.is_none() { missing.push("Danh sách hàng nhập"); }
    if !missing.is_empty() {
        invalid.push(ScanError {
            folder_name, folder_path,
            reason: format!("Thiếu file: {}", missing.join(", ")),
        });
        return;
    }
    let main_pdf = sci.clone().unwrap();

    // Derive invoice_no từ tên SCI: "B13770432_SCI.pdf" → "13770432"
    // Patch 37.34: Chỉ giữ chữ số — Commercial Invoice Number trên SCI luôn là
    // thuần số (vd "13770432"), prefix letter trong tên file chỉ là ký hiệu nội
    // bộ phải bỏ trước khi lưu DB, để invoice_no khớp với giá trị AI đọc từ SCI.
    let tentative_invoice_no = {
        let stem = main_pdf.file_stem().map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| folder_name.clone());
        let no_sci = strip_sci_suffix(&stem);
        let digits_only: String = no_sci.chars().filter(|c| c.is_ascii_digit()).collect();
        if digits_only.is_empty() { no_sci } else { digits_only }
    };

    // Build extra_files list (những file ngoài main_pdf)
    let mut extras: Vec<ExtraFile> = Vec::new();
    if let Some(ref awb_p) = awb {
        extras.push(ExtraFile { role: FileRole::Awb, path: awb_p.to_string_lossy().to_string() });
    }
    if let Some(ref nt) = notice {
        extras.push(ExtraFile { role: FileRole::Notice, path: nt.to_string_lossy().to_string() });
    }

    // Carrier: IMPORT thường DHL. Thử tên folder trước, fallback đọc text PDF AWB.
    let carrier_from_name = Carrier::from_str(&folder_name);
    let carrier = if carrier_from_name != Carrier::Unknown {
        carrier_from_name
    } else if let Some(ref awb_p) = awb {
        detect_carrier_from_pdf(awb_p)
    } else {
        detect_carrier_from_pdf(&main_pdf)
    };

    // Patch 37.63.4: 4-file strict → không còn warning thiếu file (đã validate ở trên)
    if ma_loai_hinh.is_none() {
        tracing::warn!("IMPORT {}: không parse được mã loại hình từ tên xlsx (cần 'HANG NHAP_XXX_...')", folder_name);
    }

    valid.push(ScannedFolder {
        folder_name, folder_path,
        pdf_path: main_pdf.to_string_lossy().to_string(),
        xlsx_path: xlsx.map(|p| p.to_string_lossy().to_string()),
        tentative_invoice_no, carrier,
        total_size_bytes: total_size,
        extra_files: extras,
        ma_loai_hinh,
    });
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
