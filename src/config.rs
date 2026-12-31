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
