//! Cấu hình cục bộ cho WORKER (per-máy). Mỗi máy chạy WORKER có thể cài ECUS5 ở
//! đường dẫn khác nhau, nên folder export tờ khai ("In TK" ghi ToKhaiHQ7N_/X_ ra đây)
//! phải cho user tự chọn. Lưu JSON trong %LOCALAPPDATA%/tokhai_tool/worker_config.json.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkerConfig {
    /// Folder ECUS5 export file tờ khai khi bấm "In TK" (vd C:\ECUSDATA\Tempts).
    /// None = chưa cấu hình → dùng DEFAULT_TOKHAI_EXPORT_DIR.
    #[serde(default)]
    pub tokhai_export_dir: Option<String>,

    /// HANDOFF v6 — Phase XML Export: folder ECUS5 export file .xml tờ khai khi bấm
    /// "Export tờ khai..." trong window "Export, Import tờ khai". Mặc định theo ECUS5
    /// setting (`C:\Users\<user>\Desktop\ECUSDATA\TemplateXML`). WORKER cần biết
    /// folder này để scan file `ECUS5VNACCS2018_ToKhai__STT<stt>.xml` sau khi export.
    #[serde(default)]
    pub ecus_xml_export_dir: Option<String>,
}

/// Default khi user chưa cấu hình (ECUS cài mặc định hay đặt ECUSDATA ở gốc C:).
pub const DEFAULT_TOKHAI_EXPORT_DIR: &str = r"C:\ECUSDATA\Tempts";

/// HANDOFF v6 — resolve default folder XML export động theo Desktop của user hiện tại:
/// `<Desktop>\ECUSDATA\TemplateXML`. Mỗi máy WORKER có user khác nhau — không hardcode.
/// Fallback `C:\ECUSDATA\TemplateXML` nếu không xác định được Desktop.
pub fn default_ecus_xml_export_dir() -> String {
    dirs::desktop_dir()
        .map(|d| d.join("ECUSDATA").join("TemplateXML")
            .to_string_lossy().to_string())
        .unwrap_or_else(|| r"C:\ECUSDATA\TemplateXML".to_string())
}

fn config_path() -> Option<std::path::PathBuf> {
    dirs::data_local_dir().map(|p| p.join("tokhai_tool").join("worker_config.json"))
}

pub fn load_worker_config() -> WorkerConfig {
    let path = match config_path() {
        Some(p) => p,
        None => return WorkerConfig::default(),
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => WorkerConfig::default(),
    }
}

pub fn save_worker_config(cfg: &WorkerConfig) -> anyhow::Result<()> {
    let path = config_path()
        .ok_or_else(|| anyhow::anyhow!("Không xác định được data_local_dir"))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, serde_json::to_string_pretty(cfg)?)?;
    Ok(())
}

/// Đặt folder export tờ khai (user chọn bằng folder picker) + lưu xuống file.
pub fn set_tokhai_export_dir(dir: &str) -> anyhow::Result<()> {
    let mut cfg = load_worker_config();
    cfg.tokhai_export_dir = Some(dir.to_string());
    save_worker_config(&cfg)
}

/// Lấy folder export tờ khai đang cấu hình, fallback DEFAULT nếu chưa đặt/để trống.
pub fn tokhai_export_dir() -> String {
    load_worker_config()
        .tokhai_export_dir
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_TOKHAI_EXPORT_DIR.to_string())
}

/// Đặt folder ECUS export XML (user chọn bằng folder picker) + lưu xuống file.
pub fn set_ecus_xml_export_dir(dir: &str) -> anyhow::Result<()> {
    let mut cfg = load_worker_config();
    cfg.ecus_xml_export_dir = Some(dir.to_string());
    save_worker_config(&cfg)
}

/// Lấy folder ECUS export XML đang cấu hình, fallback default động theo Desktop user.
pub fn ecus_xml_export_dir() -> String {
    load_worker_config()
        .ecus_xml_export_dir
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_ecus_xml_export_dir)
}

/// True nếu user đã cấu hình XML export dir (không phải fallback).
pub fn ecus_xml_export_dir_configured() -> bool {
    load_worker_config()
        .ecus_xml_export_dir
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
}

// ─────────────────────────────────────────────────────────────────────────
// Phase #14: folder lưu file tờ khai ở máy USER — Desktop/<NHAP|XUAT>/<invoice_no>/.
// Dùng dirs::desktop_dir() nên máy nào cũng trỏ đúng Desktop của user đó.
// ─────────────────────────────────────────────────────────────────────────

/// Map flow ("IMPORT"/"EXPORT" hoặc "NHAP"/"XUAT", bất kể hoa thường) → tên folder con.
pub fn flow_folder(flow: &str) -> &'static str {
    let f = flow.to_uppercase();
    if f.contains("EXPORT") || f.contains("XUAT") || f.contains("XUẤT") {
        "XUAT"
    } else {
        "NHAP"
    }
}

/// Folder của 1 invoice ở USER: Desktop/<NHAP|XUAT>/<invoice_no>/ (chưa chắc tồn tại).
pub fn user_tokhai_dir(flow: &str, invoice_no: &str) -> Option<std::path::PathBuf> {
    Some(dirs::desktop_dir()?.join(flow_folder(flow)).join(invoice_no))
}

/// Tạo (nếu chưa có) folder invoice ở USER. Trả về path.
pub fn ensure_user_tokhai_dir(flow: &str, invoice_no: &str) -> Option<std::path::PathBuf> {
    let dir = user_tokhai_dir(flow, invoice_no)?;
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// HANDOFF v6 — Phase XML Export: folder chứa file .xml ở máy USER.
/// Sibling với các folder invoice: `Desktop/<NHAP|XUAT>/` (chính là root flow folder,
/// không có <invoice_no> subfolder).
pub fn user_xml_dir(flow: &str) -> Option<std::path::PathBuf> {
    Some(dirs::desktop_dir()?.join(flow_folder(flow)))
}

/// Tạo (nếu chưa có) folder XML ở USER và trả về path.
pub fn ensure_user_xml_dir(flow: &str) -> Option<std::path::PathBuf> {
    let dir = user_xml_dir(flow)?;
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// Xóa folder invoice ở CẢ NHAP lẫn XUAT (dùng khi xóa invoice / WORKER reset — không cần biết flow).
/// Trả về số folder đã xóa.
pub fn delete_user_tokhai_dirs(invoice_no: &str) -> usize {
    let mut n = 0;
    if let Some(desk) = dirs::desktop_dir() {
        for sub in ["NHAP", "XUAT"] {
            let dir = desk.join(sub).join(invoice_no);
            if dir.is_dir() && std::fs::remove_dir_all(&dir).is_ok() {
                n += 1;
            }
        }
    }
    n
}

/// HANDOFF v6 (Phase #3): Xóa 1 file .xml ở Desktop/<flow>/<file_name>. Trả true nếu xóa được.
pub fn delete_user_xml_file(flow: &str, file_name: &str) -> bool {
    if file_name.trim().is_empty() { return false; }
    let Some(dir) = user_xml_dir(flow) else { return false; };
    // Chống path traversal: chỉ lấy tên cuối cùng.
    let safe_name = std::path::Path::new(file_name)
        .file_name().map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| file_name.to_string());
    let p = dir.join(&safe_name);
    if p.is_file() {
        std::fs::remove_file(&p).is_ok()
    } else {
        false
    }
}

/// HANDOFF v6 (Phase #3): Quét CẢ NHAP lẫn XUAT, xóa file có tên trùng `file_name`.
/// Dùng khi không chắc flow (vd reset). Trả số file đã xóa.
pub fn delete_user_xml_file_any_flow(file_name: &str) -> usize {
    let mut n = 0;
    for f in ["EXPORT", "IMPORT"] {
        if delete_user_xml_file(f, file_name) { n += 1; }
    }
    n
}

/// HANDOFF v6 (Phase #3): Xóa folder cache invoice của WORKER (file downloaded để feed ECUS).
/// Path: `%LOCALAPPDATA%/tokhai_tool/invoices/<invoice_no>/`. Trả true nếu folder tồn tại
/// và xóa được.
pub fn delete_worker_invoice_cache(invoice_no: &str) -> bool {
    let Some(base) = dirs::data_local_dir() else { return false; };
    let dir = base.join("tokhai_tool").join("invoices").join(invoice_no);
    if dir.is_dir() {
        std::fs::remove_dir_all(&dir).is_ok()
    } else {
        false
    }
}
