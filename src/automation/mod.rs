//! ECUS Automation module.
//! Chỉ hoạt động trên Windows (dùng UI Automation API).
//! Trên các platform khác → stub trả Err.

pub mod flight_rules;
// Patch 37.59: sanitize xlsx trước khi đưa cho ECUS5 (fix GemBox "Value cannot be null")
pub mod xlsx_sanitize;

#[cfg(windows)]
pub mod dialog;
#[cfg(windows)]
pub mod ecus;
#[cfg(windows)]
pub mod locator;

use crate::api_client::AiExtractData;
use crate::models::{EcusStartStep, FinalAction, FlowType};
use anyhow::Result;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

/// Entry point: xử lý 1 tờ khai theo flow (IDA cho Import, EDA cho Export).
/// Patch 37.18: Thêm final_action — hành động cuối sau khi tạo xong (đóng form / TK Mới / chuyển flow).
#[cfg(windows)]
pub fn run(
    flow: FlowType,
    data: &AiExtractData,
    xlsx_path: Option<&Path>,
    start_step: EcusStartStep,
    final_action: FinalAction,
    stopped: Arc<AtomicBool>,
    progress: impl Fn(&str, f32),
) -> Result<ecus::EcusResult> {
    // Patch 37.59: sanitize xlsx trước khi gọi pipeline — fix GemBox.Spreadsheet throw
    // "Value cannot be null. Parameter name: id" trên file có Relationship broken
    // (thiếu Id/Target), ví dụ template có pivotCache link tới externalLinkPath bị stripped.
    // Sanitize chỉ tạo file copy khi thực sự cần fix, nếu file đã OK thì trả về path gốc.
    let sanitized_owned: Option<std::path::PathBuf> = match xlsx_path {
        Some(p) => match xlsx_sanitize::sanitize_if_needed(p) {
            Ok(fixed) => {
                if fixed != p {
                    tracing::info!("[xlsx_sanitize] Dùng file sanitized: {}", fixed.display());
                }
                Some(fixed)
            }
            Err(e) => {
                tracing::warn!("[xlsx_sanitize] Sanitize fail ({}), dùng file gốc", e);
                Some(p.to_path_buf())
            }
        },
        None => None,
    };
    let xlsx_ref: Option<&Path> = sanitized_owned.as_deref();

    match flow {
        FlowType::Export => {
            let xlsx = xlsx_ref
                .ok_or_else(|| anyhow::anyhow!("Export cần file HANG XUAT xlsx"))?;
            ecus::run_export_pipeline(data, xlsx, start_step, final_action, stopped, progress)
        }
        FlowType::Import => ecus::run_import_pipeline(data, xlsx_ref, start_step, final_action, stopped, progress),
    }
}

#[cfg(not(windows))]
pub fn run(
    _flow: FlowType,
    _data: &AiExtractData,
    _xlsx_path: Option<&Path>,
    _start_step: EcusStartStep,
    _final_action: FinalAction,
    _stopped: Arc<AtomicBool>,
    _progress: impl Fn(&str, f32),
) -> Result<StubResult> {
    Err(anyhow::anyhow!(
        "ECUS automation chỉ hoạt động trên Windows"
    ))
}

/// Patch 37.63: StubResult có cùng shape cơ bản với EcusResult để worker.rs compile
/// được trên macOS/Linux (role USER không cần ECUS, chỉ cần UI). Luôn trả None.
#[cfg(not(windows))]
pub struct StubResult {
    pub so_to_khai: Option<String>,
    pub saved_ok: bool,
}

#[cfg(not(windows))]
impl Default for StubResult {
    fn default() -> Self {
        Self { so_to_khai: None, saved_ok: false }
    }
}