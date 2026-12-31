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
}

/// Default khi user chưa cấu hình (ECUS cài mặc định hay đặt ECUSDATA ở gốc C:).
pub const DEFAULT_TOKHAI_EXPORT_DIR: &str = r"C:\ECUSDATA\Tempts";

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
