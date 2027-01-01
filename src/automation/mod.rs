//! ECUS Automation module.
//! Chỉ hoạt động trên Windows (dùng UI Automation API).
//! Trên các platform khác → stub trả Err.

pub mod flight_rules;
// Patch 37.59: sanitize xlsx trước khi đưa cho ECUS5 (fix GemBox "Value cannot be null")
pub mod xlsx_sanitize;
// Patch 37.63.39: timing instrumentation — ghi log ms per field/step vào file .txt
pub mod timing;

#[cfg(windows)]
pub mod dialog;
#[cfg(windows)]
pub mod ecus;
#[cfg(windows)]
pub mod locator;
// HANDOFF v6 — Phase XML Export: sau khi tất cả invoice trong JOB tạo tờ khai xong,
// mở ECUS5 "Export, import dữ liệu CX" → tick theo STT → Export ra file .xml.
#[cfg(windows)]
pub mod xml_export;

#[cfg(windows)]
#[allow(unused_imports)]
pub use xml_export::{
    export_xml_for_job, XmlExportFail, XmlExportItem, XmlExportOk, XmlExportResult,
};

use crate::api_client::AiExtractData;
use crate::models::{EcusStartStep, FinalAction, FlowType};
use anyhow::Result;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

/// Entry point: xử lý 1 tờ khai theo flow (IDA cho Import, EDA cho Export).
/// Patch 37.18: Thêm final_action — hành động cuối sau khi tạo xong (đóng form / TK Mới / chuyển flow).
/// Patch 37.63.39: Thêm invoice_no — để timing log ghi đúng tên hồ sơ.
#[cfg(windows)]
pub fn run(
    invoice_no: &str,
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

    // Patch 37.63.39: mở session timing cho invoice này.
    let extra = match xlsx_ref {
        Some(p) => format!("xlsx={}", p.file_name()
            .and_then(|s| s.to_str()).unwrap_or("?")),
        None => String::new(),
    };
    timing::begin_invoice(invoice_no, flow.as_str(), &extra);

    let result = match flow {
        FlowType::Export => {
            let xlsx = xlsx_ref
                .ok_or_else(|| anyhow::anyhow!("Export cần file HANG XUAT xlsx"));
            match xlsx {
                Ok(xp) => ecus::run_export_pipeline(data, xp, start_step, final_action, stopped, progress),
                Err(e) => Err(e),
            }
        }
        FlowType::Import => ecus::run_import_pipeline(data, xlsx_ref, start_step, final_action, stopped, progress),
    };

    // Patch 37.63.39: đóng session timing — ghi outcome + STT.
    let (outcome, stt) = match &result {
        Ok(r) => ("OK", r.so_to_khai.as_deref()),
        Err(e) => {
            // Log error ngắn gọn vào footer
            tracing::warn!("[timing] invoice={} err={}", invoice_no, e);
            ("ERR", None)
        }
    };
    timing::end_invoice(outcome, stt);

    result
}

#[cfg(not(windows))]
pub fn run(
    _invoice_no: &str,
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
    /// Phase #14: khớp shape với EcusResult (Windows) để worker.rs compile trên macOS/Linux.
    pub tokhai_file: Option<String>,
}

#[cfg(not(windows))]
impl Default for StubResult {
    fn default() -> Self {
        Self { so_to_khai: None, saved_ok: false, tokhai_file: None }
    }
}
