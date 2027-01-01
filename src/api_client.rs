//! HTTP client gọi backend Spring Boot.
//! Thiết kế ĐỒNG BỘ (blocking) — gọi từ worker thread, không block UI.
//!
//! API endpoints:
//!   POST /api/ecus/upload           — upload 1 PDF (multipart, legacy)
//!   POST /api/ecus/batch            — upload batch nhiều file (export merged / import multi)
//!   GET  /api/ecus/batch/{id}
//!   GET  /api/ecus/status?inv={no}
//!   GET  /api/ecus/data?inv={no}
//!   POST /api/ecus/reprocess?inv={no}
//!   DELETE /api/ecus/invoice/{no}

use crate::models::{Carrier, ExtraFile, FileRole, FlowType};
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

const DEFAULT_BASE_URL: &str = "https://ghoul-helpful-salmon.ngrok-free.app";
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(120);
const POLL_TIMEOUT: Duration = Duration::from_secs(30);

pub struct ApiClient {
    base_url: String,
    http: reqwest::blocking::Client,
    token: std::sync::Arc<std::sync::RwLock<Option<String>>>,
}

#[derive(Debug)]
pub struct Unauthorized;
impl std::fmt::Display for Unauthorized {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Phiên đăng nhập hết hạn")
    }
}
impl std::error::Error for Unauthorized {}

#[derive(Debug, Serialize)]
pub struct UploadMeta {
    pub flow: String,
    pub folder_name: String,
    pub carrier: String,
    pub tentative_invoice_no: String,
}

#[derive(Debug, Deserialize)]
pub struct UploadResponse {
    pub success: bool,
    pub job_id: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct StatusResponse {
    pub status: String,
    pub progress_pct: Option<f32>,
    pub message: Option<String>,
}

// ───── Patch 37.63: Notification + User invoices DTO ─────

#[derive(Debug, Deserialize, Clone)]
pub struct UserNotification {
    pub id: i64,
    #[serde(rename = "type")]
    pub notif_type: String,
    pub title: String,
    pub body: Option<String>,
    pub payload_json: Option<String>,
    pub created_at: Option<String>,
    pub read_at: Option<String>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct NotificationListResponse {
    pub unread_count: i64,
    pub items: Vec<UserNotification>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct UserInvoiceRow {
    pub id: i64,
    pub invoice_no: String,
    pub flow: String,
    pub folder_name: String,
    pub carrier: Option<String>,
    pub status: String,
    pub owner_id: Option<i64>,
    pub has_ai_data: bool,
    pub error_message: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub processed_at: Option<String>,
    pub ma_loai_hinh: Option<String>,
    // Patch 37.63.31: số tờ khai sau khi WORKER tạo xong (null nếu chưa).
    #[serde(default)]
    pub so_to_khai: Option<String>,
    // HANDOFF v5 (M4): invoice đang bị khóa (đã bấm Tạo tờ khai, trong queue/đang chạy).
    #[serde(default)]
    pub locked_for_processing: bool,
    // Phase #22: kết quả đối chiếu tờ khai nháp (null | correct | incorrect).
    #[serde(default)]
    pub tokhai_reconcile_status: Option<String>,
    // Patch 37.63.7: field runtime (không từ backend, update bởi WS)
    #[serde(default)]
    pub current_step: Option<String>,
    #[serde(default)]
    pub progress_pct: Option<f32>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct UserSummary {
    pub unread_notifications: i64,
    pub processing_invoices: i64,
}

/// Patch 37.63.23: metadata của 1 file trong invoice (để WORKER biết download).
#[derive(Debug, Deserialize, Clone)]
pub struct WorkerInvoiceFileMeta {
    pub index: i32,
    pub name: String,
    pub role: String,
    #[serde(default)]
    pub size: i64,
}

#[derive(Debug, Deserialize, Clone)]
pub struct WorkerInvoiceFilesList {
    pub invoice_no: String,
    pub flow: String,
    pub folder_name: String,
    pub files: Vec<WorkerInvoiceFileMeta>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct DeleteBatchResult {
    pub deleted: usize,
    pub skipped: usize,
    #[serde(default)]
    pub failed_ids: Vec<i64>,
}

/// Patch 37.63.14: Response từ `/api/user/invoices/delete-batch` khi gọi bằng invoice_nos.
///   - `deleted_invoice_nos`: xóa thành công ở backend → client xóa local tương ứng.
///   - `not_found_invoice_nos`: backend không có (local-only, chưa upload success) → client
///     CŨNG xóa local (coi như sạch).
///   - `processing_invoice_nos`: backend chặn vì đang xử lý (ai_processing/ecus_processing)
///     → client GIỮ local, báo user chờ xử lý xong.
#[derive(Debug, Deserialize, Clone, Default)]
pub struct DeleteByNoResult {
    pub deleted: usize,
    pub skipped: usize,
    #[serde(default)]
    pub processing_blocked: usize,
    #[serde(default)]
    pub deleted_invoice_nos: Vec<String>,
    #[serde(default)]
    pub not_found_invoice_nos: Vec<String>,
    #[serde(default)]
    pub processing_invoice_nos: Vec<String>,
}

/// Patch 37.32: 1 file trong batch item với role (EXPORT = MAIN; IMPORT = SCI/AWB/NOTICE).
#[derive(Debug, Clone)]
pub struct BatchFile {
    pub role: FileRole,
    pub path: PathBuf,
}

/// Metadata cho 1 item trong batch upload.
/// Patch 37.32: thêm `files` (list) + `ma_loai_hinh` cho IMPORT.
#[derive(Debug, Clone)]
pub struct BatchItemMeta {
    pub folder_name: String,
    pub carrier: Carrier,
    pub tentative_invoice_no: String,
    /// IMPORT: nhiều file (SCI + AWB + NOTICE). EXPORT: 1 file (MAIN merged).
    pub files: Vec<BatchFile>,
    /// IMPORT: mã loại hình parse từ tên xlsx. EXPORT: None.
    pub ma_loai_hinh: Option<String>,
}

impl BatchItemMeta {
    /// Helper: build từ 1 file duy nhất (EXPORT style). Role mặc định = SCI (backend sẽ hiểu dựa trên flow).
    pub fn single_file(folder_name: String, carrier: Carrier, tentative_invoice_no: String, pdf_path: PathBuf) -> Self {
        Self {
            folder_name, carrier, tentative_invoice_no,
            files: vec![BatchFile { role: FileRole::Sci, path: pdf_path }],
            ma_loai_hinh: None,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct BatchWarning {
    pub invoice_no: String,
    pub existing_folder: Option<String>,
    pub existing_status: Option<String>,
    pub message: String,
}

#[derive(Debug, Deserialize)]
pub struct BatchCreateResponse {
    pub success: bool,
    pub batch_id: Option<i64>,
    pub invoice_count: Option<i32>,
    pub skipped: Option<Vec<String>>,
    pub message: Option<String>,
    #[serde(default)]
    pub warnings: Vec<BatchWarning>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct BatchInvoiceInfo {
    pub invoice_no: String,
    pub status: String,
    pub error: Option<String>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct BatchDetailResponse {
    pub found: bool,
    pub id: Option<i64>,
    pub anthropic_batch_id: Option<String>,
    pub status: Option<String>,
    pub invoice_count: Option<i32>,
    pub done_count: Option<i32>,
    pub error_count: Option<i32>,
    pub pending_count: Option<i32>,
    pub error_message: Option<String>,
    pub invoices: Option<Vec<BatchInvoiceInfo>>,
}

/// Payload AI trả về sau khi extract xong.
///
/// Patch 37.32:
///   - Field cũ (EXPORT) giữ nguyên tên.
///   - Field IMPORT thêm vào cuối, tất cả `Option<T>` + `#[serde(default)]`.
///   - `skip_serializing_if = "Option::is_none"` / `"String::is_empty"` để khi
///     Rust serialize JSON (lưu DB), **field thiếu sẽ không xuất hiện** (không ghi null) —
///     invoice XK chỉ có field XK, invoice NK chỉ có field NK.
///   - `ship_to_company` đổi về `String` (không Option) + skip khi empty — để
///     `ecus.rs::process_export` dùng `&data.ship_to_company` không cần sửa.
///
/// Backend trim so_hoa_don + so_van_don (strip ALL whitespace) trước khi lưu DB.
#[derive(Debug, Deserialize, Serialize, Clone, Default)]
pub struct AiExtractData {
    pub invoice_no: String,
    pub carrier: String,
    pub so_van_don: String,

    // Người XK/NK (Export: importer Mỹ; Import: lấy phần company TOP của SCI = Samtec, Inc.)
    pub nguoi_nk_ten: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nguoi_nk_diachi_1: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nguoi_nk_diachi_2: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nguoi_nk_diachi_3: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nguoi_nk_diachi_4: Option<String>,
    pub nguoi_nk_ma_nuoc: String,

    // EXPORT only — "" với IMPORT (skip khi empty)
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ship_to_company: String,

    // Hóa đơn (dùng cho cả 2 flow)
    pub so_hoa_don: String,
    pub dieu_kien_gia: String,
    pub tong_tri_gia_hd: f64,
    pub ma_dong_tien_hd: String,
    pub tri_gia_tinh_thue: f64,
    pub ma_dong_tien_ttt: String,
    #[serde(default)]
    pub freight: f64,

    // Kiện / trọng lượng
    pub so_kien: i32,
    pub tong_trong_luong_kg: f64,

    // Ngày (dd/MM/yyyy)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ngay_hoa_don: Option<String>,

    // ───────── Patch 37.32: IMPORT only (None với EXPORT, skip khi None) ─────────
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ma_loai_hinh: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_from_short: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ngay_gui: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ngay_hang_den: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ngay_khoi_hanh: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dia_diem_luu_kho: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phuong_tien_vc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dia_diem_do_hang: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dia_diem_xep_hang: Option<String>,
}

impl ApiClient {
    pub fn new() -> Result<Self> {
        let base_url = std::env::var("ECUS_API_BASE_URL")
            .unwrap_or_else(|_| DEFAULT_BASE_URL.to_string())
            .trim_end_matches('/').to_string();
        let http = reqwest::blocking::Client::builder()
            .timeout(UPLOAD_TIMEOUT).build()?;
        tracing::info!("API client → {}", base_url);
        Ok(Self { base_url, http, token: std::sync::Arc::new(std::sync::RwLock::new(None)) })
    }

    pub fn base_url(&self) -> &str { &self.base_url }
    pub fn set_token(&self, token: Option<String>) { *self.token.write().unwrap() = token; }
    pub fn token_handle(&self) -> std::sync::Arc<std::sync::RwLock<Option<String>>> { self.token.clone() }

    fn with_auth(&self, req: reqwest::blocking::RequestBuilder) -> reqwest::blocking::RequestBuilder {
        if let Some(tok) = self.token.read().unwrap().as_ref() {
            req.header("Authorization", format!("Bearer {}", tok))
        } else { req }
    }

    fn check_unauthorized(resp: &reqwest::blocking::Response) -> Option<anyhow::Error> {
        if resp.status().as_u16() == 401 { return Some(anyhow::Error::new(Unauthorized)); }
        None
    }

    /// LEGACY: Upload 1 PDF (chưa dùng). Kept for backward compat.
    pub fn upload_pdf(
        &self,
        flow: FlowType, folder_name: &str, carrier: Carrier,
        tentative_invoice_no: &str, pdf_path: &Path,
    ) -> Result<UploadResponse> {
        let url = format!("{}/api/ecus/upload", self.base_url);
        let file_name = pdf_path.file_name().map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "file.pdf".into());
        let file_bytes = std::fs::read(pdf_path).map_err(|e| anyhow!("Không đọc được PDF: {}", e))?;
        let form = reqwest::blocking::multipart::Form::new()
            .text("flow", flow.as_str().to_string())
            .text("folder_name", folder_name.to_string())
            .text("carrier", carrier.as_str().to_string())
            .text("tentative_invoice_no", tentative_invoice_no.to_string())
            .part("file", reqwest::blocking::multipart::Part::bytes(file_bytes)
                .file_name(file_name).mime_str("application/pdf")?);
        let resp = self.with_auth(self.http.post(&url).timeout(UPLOAD_TIMEOUT).multipart(form))
            .send().map_err(|e| anyhow!("Upload fail: {}", e))?;
        if let Some(e) = Self::check_unauthorized(&resp) { return Err(e); }
        if !resp.status().is_success() {
            return Err(anyhow!("Backend HTTP {} - {}", resp.status(), resp.text().unwrap_or_default()));
        }
        Ok(resp.json().map_err(|e| anyhow!("Parse JSON lỗi: {}", e))?)
    }

    pub fn get_status(&self, invoice_no: &str) -> Result<StatusResponse> {
        let url = format!("{}/api/ecus/status?inv={}", self.base_url, urlencoding(invoice_no));
        let resp = self.with_auth(self.http.get(&url).timeout(POLL_TIMEOUT)).send()?;
        if let Some(e) = Self::check_unauthorized(&resp) { return Err(e); }
        if !resp.status().is_success() { return Err(anyhow!("Backend HTTP {}", resp.status())); }
        Ok(resp.json()?)
    }

    pub fn get_data(&self, invoice_no: &str) -> Result<AiExtractData> {
        let url = format!("{}/api/ecus/data?inv={}", self.base_url, urlencoding(invoice_no));
        let resp = self.with_auth(self.http.get(&url).timeout(POLL_TIMEOUT)).send()?;
        if let Some(e) = Self::check_unauthorized(&resp) { return Err(e); }
        if !resp.status().is_success() { return Err(anyhow!("Backend HTTP {}", resp.status())); }
        Ok(resp.json()?)
    }

    /// Patch 37.32: Upload batch multi-file-per-invoice.
    ///
    /// items[] JSON (mỗi item):
    /// ```json
    /// {
    ///   "folderName": "...",
    ///   "carrier": "DHL",
    ///   "tentativeInvoiceNo": "B13770432",
    ///   "maLoaiHinh": "E11",          // null cho EXPORT
    ///   "files": [
    ///     {"partName":"file_0_0","role":"SCI","fileName":"B13770432_SCI.pdf"},
    ///     {"partName":"file_0_1","role":"AWB","fileName":"1266921773_AWB_...pdf"},
    ///     {"partName":"file_0_2","role":"NOTICE","fileName":"TBHD_....docx"}
    ///   ]
    /// }
    /// ```
    ///
    /// Form parts: file_{i}_{j} (i=index invoice, j=index file trong invoice).
    pub fn upload_batch(&self, flow: FlowType, items: &[BatchItemMeta]) -> Result<BatchCreateResponse> {
        // Backward compat: default autostart=true (chạy AI ngay).
        self.upload_batch_with_options(flow, items, true)
    }

    /// Patch 37.63.18: upload với kiểm soát autostart. USER = false (chỉ lưu file,
    /// WORKER sẽ trigger AI sau); WORKER = true.
    pub fn upload_batch_with_options(&self, flow: FlowType, items: &[BatchItemMeta],
                                     autostart: bool) -> Result<BatchCreateResponse> {
        let url = format!("{}/api/ecus/batch?autostart={}", self.base_url, autostart);

        // Build items JSON
        let items_json: Vec<serde_json::Value> = items.iter().enumerate().map(|(i, it)| {
            let files: Vec<serde_json::Value> = it.files.iter().enumerate().map(|(j, bf)| {
                let fname = bf.path.file_name().map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| format!("inv_{}_{}", i, j));
                serde_json::json!({
                    "partName": format!("file_{}_{}", i, j),
                    "role": bf.role.as_str(),
                    "fileName": fname,
                })
            }).collect();
            let mut obj = serde_json::json!({
                "folderName": it.folder_name,
                "carrier": it.carrier.as_str(),
                "tentativeInvoiceNo": it.tentative_invoice_no,
                "files": files,
            });
            if let Some(mlh) = &it.ma_loai_hinh {
                obj["maLoaiHinh"] = serde_json::Value::String(mlh.clone());
            }
            // Backward compat: giữ `filePartName` = partName của file đầu tiên
            if !it.files.is_empty() {
                obj["filePartName"] = serde_json::Value::String(format!("file_{}_0", i));
            }
            obj
        }).collect();
        let items_text = serde_json::to_string(&items_json)?;

        let mut form = reqwest::blocking::multipart::Form::new()
            .text("flow", flow.as_str().to_string())
            .text("items", items_text);

        for (i, it) in items.iter().enumerate() {
            for (j, bf) in it.files.iter().enumerate() {
                let bytes = std::fs::read(&bf.path)
                    .map_err(|e| anyhow!("Không đọc được file {}: {}", bf.path.display(), e))?;
                let fname = bf.path.file_name().map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| format!("inv_{}_{}.bin", i, j));
                let mime = guess_mime(&fname);
                form = form.part(
                    format!("file_{}_{}", i, j),
                    reqwest::blocking::multipart::Part::bytes(bytes)
                        .file_name(fname).mime_str(mime)?,
                );
            }
        }

        let resp = self.with_auth(self.http.post(&url).timeout(Duration::from_secs(300)).multipart(form))
            .send().map_err(|e| anyhow!("Batch upload fail: {}", e))?;
        if let Some(e) = Self::check_unauthorized(&resp) { return Err(e); }
        if !resp.status().is_success() {
            return Err(anyhow!("Backend HTTP {} - {}", resp.status(), resp.text().unwrap_or_default()));
        }
        Ok(resp.json()?)
    }

    pub fn get_batch(&self, batch_id: i64) -> Result<BatchDetailResponse> {
        let url = format!("{}/api/ecus/batch/{}", self.base_url, batch_id);
        let resp = self.with_auth(self.http.get(&url).timeout(POLL_TIMEOUT)).send()?;
        if let Some(e) = Self::check_unauthorized(&resp) { return Err(e); }
        if !resp.status().is_success() { return Err(anyhow!("Backend HTTP {}", resp.status())); }
        Ok(resp.json()?)
    }

    pub fn delete_invoice(&self, invoice_no: &str) -> Result<()> {
        let url = format!("{}/api/ecus/invoice/{}", self.base_url, urlencoding(invoice_no));
        let resp = self.with_auth(self.http.delete(&url).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Delete fail: {}", e))?;
        if let Some(e) = Self::check_unauthorized(&resp) { return Err(e); }
        if !resp.status().is_success() {
            let text = resp.text().unwrap_or_default();
            return Err(anyhow!("HTTP: {}", text));
        }
        Ok(())
    }

    /// Patch 37.37: Hủy 1 Anthropic batch đang chạy (được proxy qua backend).
    /// Backend sẽ POST /v1/messages/batches/{id}/cancel lên Anthropic +
    /// mark invoice pending trong batch này thành error "Đã hủy".
    pub fn cancel_batch(&self, batch_id: i64) -> Result<()> {
        let url = format!("{}/api/ecus/batch/{}/cancel", self.base_url, batch_id);
        let resp = self.with_auth(self.http.post(&url).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Cancel fail: {}", e))?;
        if let Some(e) = Self::check_unauthorized(&resp) { return Err(e); }
        if !resp.status().is_success() {
            let txt = resp.text().unwrap_or_default();
            return Err(anyhow!("Cancel HTTP: {}", txt));
        }
        Ok(())
    }

    pub fn reprocess(&self, invoice_no: &str) -> Result<()> {
        let url = format!("{}/api/ecus/reprocess?inv={}", self.base_url, urlencoding(invoice_no));
        let resp = self.with_auth(self.http.post(&url).timeout(POLL_TIMEOUT)).send()?;
        if let Some(e) = Self::check_unauthorized(&resp) { return Err(e); }
        if !resp.status().is_success() { return Err(anyhow!("Backend HTTP {}", resp.status())); }
        Ok(())
    }

    pub fn ping(&self) -> bool {
        let url = format!("{}/actuator/health", self.base_url);
        self.http.get(&url).timeout(Duration::from_secs(3)).send()
            .map(|r| r.status().is_success()).unwrap_or(false)
    }

    // ───── Patch 37.63: USER endpoints ─────

    /// Lấy tất cả invoice của user đang đăng nhập (dùng JWT).
    /// Gọi 1 lần lúc tool mở lên / đăng nhập → sync state vào local DB.
    pub fn get_my_invoices(&self) -> Result<Vec<UserInvoiceRow>> {
        let url = format!("{}/api/user/invoices", self.base_url);
        let resp = self.with_auth(self.http.get(&url).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        let api: GenericApiResponse<Vec<UserInvoiceRow>> = resp.json()
            .map_err(|e| anyhow!("JSON: {}", e))?;
        if !api.success { return Err(anyhow!("{}", api.message.unwrap_or_default())); }
        Ok(api.data.unwrap_or_default())
    }

    /// Lấy notifications. Default = chỉ unread.
    pub fn get_notifications(&self, unread_only: bool) -> Result<NotificationListResponse> {
        let url = format!("{}/api/user/notifications?unread={}", self.base_url, unread_only);
        let resp = self.with_auth(self.http.get(&url).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        let api: GenericApiResponse<NotificationListResponse> = resp.json()
            .map_err(|e| anyhow!("JSON: {}", e))?;
        if !api.success { return Err(anyhow!("{}", api.message.unwrap_or_default())); }
        api.data.ok_or_else(|| anyhow!("Backend không trả data"))
    }

    /// Mark 1 notification đã đọc.
    pub fn mark_notification_read(&self, id: i64) -> Result<()> {
        let url = format!("{}/api/user/notifications/{}/read", self.base_url, id);
        let resp = self.with_auth(self.http.post(&url).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        if !resp.status().is_success() {
            return Err(anyhow!("HTTP {}", resp.status()));
        }
        Ok(())
    }

    /// Mark tất cả notification đã đọc (gọi sau khi user xem xong popup).
    pub fn mark_all_notifications_read(&self) -> Result<()> {
        let url = format!("{}/api/user/notifications/read-all", self.base_url);
        let resp = self.with_auth(self.http.post(&url).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        if !resp.status().is_success() {
            return Err(anyhow!("HTTP {}", resp.status()));
        }
        Ok(())
    }

    /// Patch 37.63.6: Xóa 1 invoice (chỉ của chính user).
    pub fn delete_my_invoice(&self, id: i64) -> Result<()> {
        let url = format!("{}/api/user/invoices/{}", self.base_url, id);
        let resp = self.with_auth(self.http.delete(&url).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        if !resp.status().is_success() {
            return Err(anyhow!("HTTP {}", resp.status()));
        }
        Ok(())
    }

    /// Patch 37.63.6: Xóa batch nhiều invoice 1 lúc. Trả về (deleted, skipped).
    pub fn delete_my_invoices_batch(&self, ids: &[i64]) -> Result<(usize, usize)> {
        let url = format!("{}/api/user/invoices/delete-batch", self.base_url);
        let body = serde_json::json!({ "ids": ids });
        let resp = self.with_auth(self.http.post(&url).json(&body).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        let api: GenericApiResponse<DeleteBatchResult> = resp.json()
            .map_err(|e| anyhow!("JSON: {}", e))?;
        if !api.success { return Err(anyhow!("{}", api.message.unwrap_or_default())); }
        let d = api.data.ok_or_else(|| anyhow!("Backend không trả data"))?;
        Ok((d.deleted, d.skipped))
    }

    /// Patch 37.63.14: Xóa batch bằng invoice_nos (chuỗi). Dùng thay cho `delete_my_invoices_batch`
    /// vì ID local SQLite của tool USER ≠ ID backend — nên không thể dùng ID. invoice_no là KEY
    /// chung (local lưu tentative_invoice_no, backend lưu invoice_no — same value).
    ///
    /// Trả về cả danh sách invoice_no đã xóa + danh sách backend không tìm thấy
    /// (local-only, chưa upload success) — client dùng cả hai list để xóa local.
    pub fn delete_my_invoices_by_no(&self, invoice_nos: &[String]) -> Result<DeleteByNoResult> {
        let url = format!("{}/api/user/invoices/delete-batch", self.base_url);
        let body = serde_json::json!({ "invoice_nos": invoice_nos });
        let resp = self.with_auth(self.http.post(&url).json(&body).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        let api: GenericApiResponse<DeleteByNoResult> = resp.json()
            .map_err(|e| anyhow!("JSON: {}", e))?;
        if !api.success { return Err(anyhow!("{}", api.message.unwrap_or_default())); }
        Ok(api.data.unwrap_or_default())
    }

    /// Patch 37.63.23: WORKER list file metadata của 1 invoice (chuẩn bị download).
    pub fn worker_list_invoice_files(&self, invoice_no: &str)
        -> Result<WorkerInvoiceFilesList>
    {
        let url = format!("{}/api/worker/invoice/{}/files", self.base_url, invoice_no);
        let resp = self.with_auth(self.http.get(&url).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        let api: GenericApiResponse<WorkerInvoiceFilesList> = resp.json()
            .map_err(|e| anyhow!("JSON: {}", e))?;
        if !api.success { return Err(anyhow!("{}", api.message.unwrap_or_default())); }
        api.data.ok_or_else(|| anyhow!("empty data"))
    }

    /// Patch 37.63.33: WORKER xóa các invoice đã chọn (cross-user). Trả về count đã xóa.
    pub fn worker_delete_selected(&self, invoice_nos: &[String]) -> Result<i64> {
        let url = format!("{}/api/worker/invoices/delete-selected", self.base_url);
        let body = serde_json::json!({ "invoice_nos": invoice_nos });
        let resp = self.with_auth(self.http.post(&url).json(&body).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        let api: GenericApiResponse<serde_json::Value> = resp.json()
            .map_err(|e| anyhow!("JSON: {}", e))?;
        if !api.success { return Err(anyhow!("{}", api.message.unwrap_or_default())); }
        let n = api.data.and_then(|d| d.get("deleted").and_then(|v| v.as_i64())).unwrap_or(0);
        Ok(n)
    }

    /// Patch 37.63.27: WORKER reset toàn bộ data backend (dev-only).
    /// Trả về (invoices, batches, notifications) count đã xóa.
    pub fn worker_reset_all(&self) -> Result<(i64, i64, i64)> {
        let url = format!("{}/api/worker/reset-all", self.base_url);
        let resp = self.with_auth(self.http.post(&url).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        let api: GenericApiResponse<serde_json::Value> = resp.json()
            .map_err(|e| anyhow!("JSON: {}", e))?;
        if !api.success { return Err(anyhow!("{}", api.message.unwrap_or_default())); }
        let d = api.data.unwrap_or(serde_json::Value::Null);
        let nv = d.get("invoices").and_then(|v| v.as_i64()).unwrap_or(0);
        let nb = d.get("batches").and_then(|v| v.as_i64()).unwrap_or(0);
        let nn = d.get("notifications").and_then(|v| v.as_i64()).unwrap_or(0);
        Ok((nv, nb, nn))
    }

    /// Patch 37.63.24: WORKER fetch ai_data_json raw của 1 invoice (bất kể owner).
    /// Lưu vào local SQLite WORKER → pipeline ECUS dùng điền form.
    /// Trả về Some(raw_json_string) nếu có, None nếu chưa có AI data.
    pub fn worker_get_invoice_ai_data_raw(&self, invoice_no: &str) -> Result<Option<String>> {
        let url = format!("{}/api/worker/invoice/{}/ai-data", self.base_url, invoice_no);
        let resp = self.with_auth(self.http.get(&url).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        let api: GenericApiResponse<serde_json::Value> = resp.json()
            .map_err(|e| anyhow!("JSON: {}", e))?;
        if !api.success { return Err(anyhow!("{}", api.message.unwrap_or_default())); }
        let data = api.data.unwrap_or(serde_json::Value::Null);
        // Check has_data: false → chưa có
        if let Some(obj) = data.as_object() {
            if obj.get("has_data") == Some(&serde_json::Value::Bool(false)) {
                return Ok(None);
            }
        }
        Ok(Some(serde_json::to_string(&data).unwrap_or_default()))
    }

    /// Patch 37.63.23: WORKER download 1 file (raw bytes) của invoice theo index.
    pub fn worker_download_file(&self, invoice_no: &str, index: i32) -> Result<Vec<u8>> {
        let url = format!("{}/api/worker/invoice/{}/file/{}",
            self.base_url, invoice_no, index);
        let resp = self.with_auth(self.http.get(&url).timeout(Duration::from_secs(300)))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        if !resp.status().is_success() {
            return Err(anyhow!("HTTP {}: {}",
                resp.status(),
                resp.text().unwrap_or_default()));
        }
        let bytes = resp.bytes().map_err(|e| anyhow!("bytes: {}", e))?;
        Ok(bytes.to_vec())
    }

    /// Tải file HANG NHAP/XUAT.xlsx mà server build khi "Trích xuất data".
    /// Trả (tên file, bytes). None nếu server chưa có xlsx (invoice chưa qua trích xuất).
    pub fn worker_download_xlsx(&self, invoice_no: &str) -> Result<Option<(String, Vec<u8>)>> {
        let meta = self.worker_list_invoice_files(invoice_no)?;
        // Ưu tiên role XLSX; fallback bất kỳ file .xlsx (tên thường chứa "HANG").
        let f = meta.files.iter()
            .find(|f| f.role.eq_ignore_ascii_case("XLSX"))
            .or_else(|| meta.files.iter()
                .find(|f| f.name.to_ascii_lowercase().ends_with(".xlsx")));
        let Some(f) = f else { return Ok(None); };
        let bytes = self.worker_download_file(invoice_no, f.index)?;
        Ok(Some((f.name.clone(), bytes)))
    }

    /// Export master data cho ECUS5: gom hàng NHẬP/XUẤT của TẤT CẢ invoice theo flow
    /// ("IMPORT"/"EXPORT"), khử trùng theo Mã SP. Trả bytes .xlsx.
    pub fn worker_export_master(&self, flow: &str) -> Result<Vec<u8>> {
        let url = format!("{}/api/worker/export-master?flow={}", self.base_url, flow);
        let resp = self.with_auth(self.http.get(&url).timeout(Duration::from_secs(300)))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        if !resp.status().is_success() {
            return Err(anyhow!("HTTP {}: {}", resp.status(), resp.text().unwrap_or_default()));
        }
        Ok(resp.bytes().map_err(|e| anyhow!("bytes: {}", e))?.to_vec())
    }

    /// Patch 37.63.19: USER fetch AI data JSON của 1 invoice. Click badge folder (khi
    /// AI xong) → mở modal hiển thị dữ liệu trích xuất.
    pub fn get_my_invoice_ai_data(&self, invoice_no: &str) -> Result<serde_json::Value> {
        let url = format!("{}/api/user/invoice/{}/ai-data", self.base_url, invoice_no);
        let resp = self.with_auth(self.http.get(&url).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        let api: GenericApiResponse<serde_json::Value> = resp.json()
            .map_err(|e| anyhow!("JSON: {}", e))?;
        if !api.success { return Err(anyhow!("{}", api.message.unwrap_or_default())); }
        Ok(api.data.unwrap_or(serde_json::Value::Null))
    }

    /// HANDOFF v5: lấy model ĐỐI CHIẾU (field + nguồn + score + bbox) cho 1 invoice.
    pub fn get_reconcile(&self, invoice_no: &str) -> Result<crate::models::ReconcileModel> {
        let url = format!("{}/api/user/reconcile/{}", self.base_url, urlencoding(invoice_no));
        // Lần mở đầu BE có thể chạy OCR đồng bộ (AWB/MAIN) nếu chưa có → cho timeout rộng hơn.
        let resp = self.with_auth(self.http.get(&url).timeout(Duration::from_secs(120)))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        if !resp.status().is_success() { return Err(anyhow!("Backend HTTP {}", resp.status())); }
        let api: GenericApiResponse<crate::models::ReconcileModel> = resp.json()
            .map_err(|e| anyhow!("JSON: {}", e))?;
        if !api.success { return Err(anyhow!("{}", api.message.unwrap_or_default())); }
        api.data.ok_or_else(|| anyhow!("Reconcile model rỗng"))
    }

    /// Phase #22: model đối chiếu TỜ KHAI NHÁP (có thêm vị trí field trên file tờ khai + status).
    pub fn get_reconcile_draft(&self, invoice_no: &str) -> Result<crate::models::ReconcileModel> {
        let url = format!("{}/api/user/reconcile/{}/draft", self.base_url, urlencoding(invoice_no));
        let resp = self.with_auth(self.http.get(&url).timeout(Duration::from_secs(120)))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        if !resp.status().is_success() { return Err(anyhow!("Backend HTTP {}", resp.status())); }
        let api: GenericApiResponse<crate::models::ReconcileModel> = resp.json()
            .map_err(|e| anyhow!("JSON: {}", e))?;
        if !api.success { return Err(anyhow!("{}", api.message.unwrap_or_default())); }
        api.data.ok_or_else(|| anyhow!("Reconcile model rỗng"))
    }

    /// Phase #22: lưu kết quả đối chiếu tờ khai nháp (status: "correct"|"incorrect"|None).
    pub fn mark_tokhai_reconcile(&self, invoice_no: &str, status: Option<&str>) -> Result<()> {
        let url = format!("{}/api/user/reconcile/{}/mark", self.base_url, urlencoding(invoice_no));
        let body = serde_json::json!({ "status": status });
        let resp = self.with_auth(self.http.post(&url).json(&body).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        if !resp.status().is_success() { return Err(anyhow!("Backend HTTP {}", resp.status())); }
        Ok(())
    }

    /// HANDOFF v5: tải ảnh PNG 1 trang chứng từ (DPI chuẩn) để preview + overlay bbox.
    pub fn get_reconcile_page(&self, invoice_no: &str, doc: &str, page: i32) -> Result<Vec<u8>> {
        let url = format!("{}/api/user/reconcile/{}/page/{}/{}",
            self.base_url, urlencoding(invoice_no), doc, page);
        let resp = self.with_auth(self.http.get(&url).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        if !resp.status().is_success() { return Err(anyhow!("Backend HTTP {}", resp.status())); }
        Ok(resp.bytes().map_err(|e| anyhow!("Bytes: {}", e))?.to_vec())
    }

    /// Patch 37.63.18: WORKER gọi backend KÍCH HOẠT AI batch cho các invoice đã upload.
    /// Backend sẽ tạo batch gộp theo flow + submitAsync. WORKER không cần upload file
    /// (file đã trên backend storage từ lúc USER upload).
    ///
    /// Response: (triggered, skipped, skipped_reasons).
    pub fn worker_submit_invoices(&self, invoice_nos: &[String])
        -> Result<(usize, usize, Vec<String>)>
    {
        let url = format!("{}/api/worker/invoices/submit", self.base_url);
        let body = serde_json::json!({ "invoice_nos": invoice_nos });
        let resp = self.with_auth(self.http.post(&url).json(&body).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        let api: GenericApiResponse<serde_json::Value> = resp.json()
            .map_err(|e| anyhow!("JSON: {}", e))?;
        if !api.success { return Err(anyhow!("{}", api.message.unwrap_or_default())); }
        let data = api.data.ok_or_else(|| anyhow!("empty data"))?;
        let triggered = data.get("triggered").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let skipped = data.get("skipped").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let reasons = data.get("skipped_reasons")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            .unwrap_or_default();
        Ok((triggered, skipped, reasons))
    }

    /// Patch 37.63.13: WORKER fetch tất cả invoice trên backend (cross-user) để sync local.
    pub fn worker_get_all_invoices(&self) -> Result<Vec<UserInvoiceRow>> {
        let url = format!("{}/api/worker/invoices/all", self.base_url);
        let resp = self.with_auth(self.http.get(&url).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        let api: GenericApiResponse<Vec<UserInvoiceRow>> = resp.json()
            .map_err(|e| anyhow!("JSON: {}", e))?;
        if !api.success { return Err(anyhow!("{}", api.message.unwrap_or_default())); }
        Ok(api.data.unwrap_or_default())
    }

    /// Patch 37.63.30: Mark done + lưu số tờ khai khi ECUS automation xong.
    /// Backend set status=done + broadcast WS cho USER update UI.
    pub fn worker_mark_done_by_no(&self, invoice_no: &str,
                                  so_to_khai: Option<&str>) -> Result<()> {
        let url = format!("{}/api/worker/invoice/by-no/{}/mark-done",
            self.base_url, invoice_no);
        let body = serde_json::json!({ "so_to_khai": so_to_khai.unwrap_or("") });
        let resp = self.with_auth(self.http.post(&url).json(&body)
                .timeout(std::time::Duration::from_secs(10)))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if !resp.status().is_success() {
            return Err(anyhow!("HTTP {}: {}", resp.status(),
                resp.text().unwrap_or_default()));
        }
        Ok(())
    }

    /// Patch 37.63.41: Notify backend sau 1 batch ECUS (do WORKER chạy) HOÀN TẤT,
    /// tính theo từng owner (USER). Backend sẽ:
    ///   - lưu vào user_notifications (type = "ecus_batch_done")
    ///   - broadcast WS user.notification tới owner nếu đang online
    ///   - USER tool nhận → render popup "🏁 Hoàn tất" với stats + first_error
    ///
    /// Backend endpoint (TODO): POST /api/worker/notify-ecus-batch-done
    /// Body: { owner_id, success_count, failed_count,
    ///         first_error_invoice_no, first_error_message, total_ms }
    pub fn worker_notify_ecus_batch_done(
        &self,
        owner_id: i64,
        success_count: i32,
        failed_count: i32,
        first_error_invoice_no: Option<&str>,
        first_error_message: Option<&str>,
        total_ms: i64,
    ) -> Result<()> {
        let url = format!("{}/api/worker/notify-ecus-batch-done", self.base_url);
        let body = serde_json::json!({
            "owner_id": owner_id,
            "success_count": success_count,
            "failed_count": failed_count,
            "first_error_invoice_no": first_error_invoice_no,
            "first_error_message": first_error_message,
            "total_ms": total_ms,
        });
        let resp = self.with_auth(self.http.post(&url).json(&body)
                .timeout(std::time::Duration::from_secs(10)))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if !resp.status().is_success() {
            return Err(anyhow!("HTTP {}: {}", resp.status(),
                resp.text().unwrap_or_default()));
        }
        Ok(())
    }

    /// Patch 37.63.29: POST progress bằng invoice_no (chuỗi) — WORKER local ID có thể
    /// khác backend ID sau upsert_from_backend, nên dùng invoice_no làm key chung.
    pub fn worker_post_progress_by_no(&self, invoice_no: &str,
                                      step: &str, pct: f32, stage: &str) -> Result<()> {
        let url = format!("{}/api/worker/invoice/by-no/{}/progress",
            self.base_url, invoice_no);
        let body = serde_json::json!({
            "step": step, "pct": pct, "stage": stage, "message": null
        });
        let resp = self.with_auth(self.http.post(&url).json(&body)
                .timeout(std::time::Duration::from_secs(5)))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if !resp.status().is_success() {
            return Err(anyhow!("HTTP {}", resp.status()));
        }
        Ok(())
    }

    /// Patch 37.63.7: WORKER tool POST progress ECUS automation lên backend
    /// → backend broadcast WS → USER tool realtime update.
    /// Fire-and-forget: lỗi chỉ log, không panic (progress không critical).
    #[deprecated(note = "Dùng worker_post_progress_by_no — backend ID ≠ local ID")]
    pub fn worker_post_progress(&self, invoice_id: i64,
                                step: &str, pct: f32, stage: &str) -> Result<()> {
        let url = format!("{}/api/worker/invoice/{}/progress", self.base_url, invoice_id);
        let body = serde_json::json!({
            "step": step, "pct": pct, "stage": stage, "message": null
        });
        let resp = self.with_auth(self.http.post(&url).json(&body)
                .timeout(std::time::Duration::from_secs(5)))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if !resp.status().is_success() {
            return Err(anyhow!("HTTP {}", resp.status()));
        }
        Ok(())
    }

    // ═══════════ HANDOFF v5 (M1 — R-M1-2): upload master data ═══════════

    /// Upload 1 file master data (xlsx/xlsb/xls/xlsm) kèm loại ("nhap"|"xuat").
    /// POST /api/master_data/upload (multipart: type + file).
    pub fn upload_master_data(&self, md_type: &str, path: &Path) -> Result<MasterUploadResult> {
        let url = format!("{}/api/master_data/upload", self.base_url);
        let file_name = path.file_name().map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "master.xlsx".into());
        let bytes = std::fs::read(path).map_err(|e| anyhow!("Không đọc được file: {}", e))?;
        let mime = guess_mime(&file_name);
        let form = reqwest::blocking::multipart::Form::new()
            .text("type", md_type.to_string())
            .part("file", reqwest::blocking::multipart::Part::bytes(bytes)
                .file_name(file_name).mime_str(mime)?);
        let resp = self.with_auth(self.http.post(&url).timeout(UPLOAD_TIMEOUT).multipart(form))
            .send().map_err(|e| anyhow!("Upload master fail: {}", e))?;
        if let Some(e) = Self::check_unauthorized(&resp) { return Err(e); }
        if !resp.status().is_success() {
            return Err(anyhow!("Backend HTTP {} - {}", resp.status(), resp.text().unwrap_or_default()));
        }
        let api: GenericApiResponse<MasterUploadResult> = resp.json()
            .map_err(|e| anyhow!("Parse JSON lỗi: {}", e))?;
        if !api.success { return Err(anyhow!("{}", api.message.unwrap_or_default())); }
        Ok(api.data.unwrap_or_default())
    }

    // ═══════════ HANDOFF v5 (M4 — R-M4-4/R-M4-7): create / stop tờ khai ═══════════

    /// USER bấm "Tạo tờ khai": POST /api/user/create_tokhai {invoice_ids}.
    /// Phase #14: WORKER đẩy file tờ khai (.xlsx) đã In TK lên server (multipart).
    pub fn worker_upload_tokhai(&self, invoice_no: &str, file_path: &str) -> Result<()> {
        let url = format!("{}/api/worker/invoice/{}/tokhai", self.base_url, invoice_no);
        let bytes = std::fs::read(file_path)
            .map_err(|e| anyhow!("Đọc file tờ khai '{}' fail: {}", file_path, e))?;
        let fname = std::path::Path::new(file_path).file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "ToKhaiHQ.xlsx".to_string());
        let part = reqwest::blocking::multipart::Part::bytes(bytes).file_name(fname);
        let form = reqwest::blocking::multipart::Form::new().part("file", part);
        let resp = self.with_auth(self.http.post(&url).timeout(UPLOAD_TIMEOUT).multipart(form))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        if !resp.status().is_success() {
            return Err(anyhow!("Upload tờ khai HTTP {}", resp.status()));
        }
        Ok(())
    }

    /// HANDOFF v6 — Phase XML Export: WORKER đẩy file .xml tờ khai ECUS5 vừa export
    /// lên server. BE lưu sibling với pdf/xlsx + broadcast `tokhai_xml_ready` WS.
    /// `flow`: "EXPORT" | "IMPORT" — để BE biết flow folder đích bên USER.
    pub fn worker_upload_tokhai_xml(
        &self,
        invoice_no: &str,
        flow: FlowType,
        xml_path: &std::path::Path,
    ) -> Result<()> {
        let url = format!(
            "{}/api/worker/invoice/{}/tokhai-xml",
            self.base_url, invoice_no
        );
        let flow_str = match flow {
            FlowType::Export => "EXPORT",
            FlowType::Import => "IMPORT",
        };
        let bytes = std::fs::read(xml_path)
            .map_err(|e| anyhow!("Đọc XML '{}' fail: {}", xml_path.display(), e))?;
        let fname = xml_path.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "tokhai.xml".to_string());
        let part = reqwest::blocking::multipart::Part::bytes(bytes).file_name(fname);
        let form = reqwest::blocking::multipart::Form::new()
            .text("flow", flow_str.to_string())
            .part("file", part);
        let resp = self
            .with_auth(self.http.post(&url).timeout(UPLOAD_TIMEOUT).multipart(form))
            .send()
            .map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) {
            return Err(err);
        }
        if !resp.status().is_success() {
            return Err(anyhow!(
                "Upload tờ khai XML HTTP {}: {}",
                resp.status(),
                resp.text().unwrap_or_default()
            ));
        }
        Ok(())
    }

    /// HANDOFF v6 (Phase #4): USER "Xác nhận import" cho 1 nhóm invoice.
    /// BE validate reconcile + sleep 5s + xóa XML incorrect + mark imported + trả file
    /// báo cáo Excel (.xlsx).
    /// Trả về (file_name, bytes) — caller lưu xuống đĩa / mở bằng app liên kết.
    pub fn user_confirm_import(&self, invoice_nos: &[String]) -> Result<(String, Vec<u8>)> {
        let url = format!("{}/api/user/invoices/confirm-import", self.base_url);
        let body = serde_json::json!({ "invoice_nos": invoice_nos });
        let resp = self
            .with_auth(
                self.http.post(&url).json(&body)
                    .timeout(std::time::Duration::from_secs(30)),
            )
            .send()
            .map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        if !resp.status().is_success() {
            return Err(anyhow!(
                "Confirm-import HTTP {}: {}",
                resp.status(),
                resp.text().unwrap_or_default()
            ));
        }
        // Extract file_name from Content-Disposition
        let fname = resp.headers().get(reqwest::header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_filename_from_cd)
            .unwrap_or_else(|| "Bao_cao_import.xlsx".to_string());
        let bytes = resp.bytes().map_err(|e| anyhow!("bytes: {}", e))?;
        Ok((fname, bytes.to_vec()))
    }

    /// HANDOFF v6 (Phase #4): USER reset invoice (thường là sau khi đối chiếu = incorrect)
    /// về status `uploaded`. BE xóa ai_data, xlsx, tờ khai .xls, XML; GIỮ file upload gốc.
    pub fn user_reset_to_uploaded(&self, invoice_nos: &[String]) -> Result<()> {
        let url = format!("{}/api/user/invoices/reset-to-uploaded", self.base_url);
        let body = serde_json::json!({ "invoice_nos": invoice_nos });
        let resp = self
            .with_auth(
                self.http.post(&url).json(&body)
                    .timeout(std::time::Duration::from_secs(15)),
            )
            .send()
            .map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        if !resp.status().is_success() {
            return Err(anyhow!(
                "Reset-to-uploaded HTTP {}: {}",
                resp.status(),
                resp.text().unwrap_or_default()
            ));
        }
        Ok(())
    }

    /// HANDOFF v6 — Phase XML Export: USER tải file .xml tờ khai về (bytes) sau khi
    /// nhận WS `tokhai_xml_ready`.
    pub fn user_download_tokhai_xml(&self, invoice_no: &str) -> Result<Vec<u8>> {
        let url = format!(
            "{}/api/user/invoice/{}/tokhai-xml",
            self.base_url, invoice_no
        );
        let resp = self
            .with_auth(self.http.get(&url).timeout(UPLOAD_TIMEOUT))
            .send()
            .map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) {
            return Err(err);
        }
        if !resp.status().is_success() {
            return Err(anyhow!("Download XML HTTP {}", resp.status()));
        }
        let bytes = resp.bytes().map_err(|e| anyhow!("bytes: {}", e))?;
        Ok(bytes.to_vec())
    }

    /// Phase #19: số trang PDF của tờ khai nháp (backend convert .xls/.xlsx → PDF rồi đếm).
    pub fn user_tokhai_pages(&self, invoice_no: &str) -> Result<i32> {
        let url = format!("{}/api/user/reconcile/{}/tokhai-pages", self.base_url, invoice_no);
        let resp = self.with_auth(self.http.get(&url).timeout(UPLOAD_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        let api: GenericApiResponse<i32> = resp.json().map_err(|e| anyhow!("JSON: {}", e))?;
        if !api.success { return Err(anyhow!("{}", api.message.unwrap_or_default())); }
        Ok(api.data.unwrap_or(0))
    }

    /// Phase #14/#19: USER tải file tờ khai (PDF) của invoice mình về (bytes).
    pub fn user_download_tokhai(&self, invoice_no: &str) -> Result<Vec<u8>> {
        let url = format!("{}/api/user/invoice/{}/tokhai", self.base_url, invoice_no);
        let resp = self.with_auth(self.http.get(&url).timeout(UPLOAD_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        if !resp.status().is_success() {
            return Err(anyhow!("Download tờ khai HTTP {}", resp.status()));
        }
        let bytes = resp.bytes().map_err(|e| anyhow!("Đọc bytes fail: {}", e))?;
        Ok(bytes.to_vec())
    }

    /// Phase #13: WORKER report trạng thái cấu hình folder export tờ khai lên backend
    /// (lưu RAM global vì chỉ 1 account WORKER dùng chung). Gọi khi: xác định role WORKER
    /// + khi user đổi folder bằng nút cấu hình. USER sẽ pre-check trước khi tạo tờ khai.
    pub fn worker_report_config(&self, configured: bool, path: &str) -> Result<()> {
        let url = format!("{}/api/worker/report-config", self.base_url);
        let body = serde_json::json!({ "configured": configured, "path": path });
        let resp = self.with_auth(self.http.post(&url).json(&body).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        Ok(())
    }

    /// Phase #13: USER hỏi backend xem WORKER đã cấu hình folder tờ khai chưa.
    /// true = đã cấu hình → cho tạo tờ khai; false = chưa → USER báo popup.
    pub fn user_worker_config_status(&self) -> Result<bool> {
        let url = format!("{}/api/user/worker_config_status", self.base_url);
        let resp = self.with_auth(self.http.get(&url).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        let api: GenericApiResponse<serde_json::Value> = resp.json()
            .map_err(|e| anyhow!("JSON: {}", e))?;
        if !api.success { return Err(anyhow!("{}", api.message.unwrap_or_default())); }
        let configured = api.data.as_ref()
            .and_then(|d| d.get("configured"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        Ok(configured)
    }

    pub fn create_tokhai(&self, invoice_ids: &[i64]) -> Result<CreateTokhaiResult> {
        let url = format!("{}/api/user/create_tokhai", self.base_url);
        let body = serde_json::json!({ "invoice_ids": invoice_ids });
        let resp = self.with_auth(self.http.post(&url).json(&body).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        let api: GenericApiResponse<CreateTokhaiResult> = resp.json()
            .map_err(|e| anyhow!("JSON: {}", e))?;
        if !api.success { return Err(anyhow!("{}", api.message.unwrap_or_default())); }
        Ok(api.data.unwrap_or_default())
    }

    /// Xử lý lại invoice LỖI: backend reset error→ready rồi queue cho worker (dùng chung
    /// response với create_tokhai).
    pub fn reprocess_tokhai(&self, invoice_ids: &[i64]) -> Result<CreateTokhaiResult> {
        let url = format!("{}/api/user/reprocess_tokhai", self.base_url);
        let body = serde_json::json!({ "invoice_ids": invoice_ids });
        let resp = self.with_auth(self.http.post(&url).json(&body).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        let api: GenericApiResponse<CreateTokhaiResult> = resp.json()
            .map_err(|e| anyhow!("JSON: {}", e))?;
        if !api.success { return Err(anyhow!("{}", api.message.unwrap_or_default())); }
        Ok(api.data.unwrap_or_default())
    }

    /// USER bấm "Ngưng": POST /api/user/stop_tokhai {invoice_nos}. Trả về số tờ rollback.
    pub fn stop_tokhai(&self, invoice_nos: &[String]) -> Result<i64> {
        let url = format!("{}/api/user/stop_tokhai", self.base_url);
        let body = serde_json::json!({ "invoice_nos": invoice_nos });
        let resp = self.with_auth(self.http.post(&url).json(&body).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        let api: GenericApiResponse<serde_json::Value> = resp.json()
            .map_err(|e| anyhow!("JSON: {}", e))?;
        if !api.success { return Err(anyhow!("{}", api.message.unwrap_or_default())); }
        let n = api.data.and_then(|d| d.get("rolled_back").and_then(|v| v.as_i64())).unwrap_or(0);
        Ok(n)
    }

    /// Tổng quan: unread + processing — dùng cho badge ngắn gọn.
    pub fn get_summary(&self) -> Result<UserSummary> {
        let url = format!("{}/api/user/me/summary", self.base_url);
        let resp = self.with_auth(self.http.get(&url).timeout(POLL_TIMEOUT))
            .send().map_err(|e| anyhow!("Network: {}", e))?;
        if let Some(err) = Self::check_unauthorized(&resp) { return Err(err); }
        let api: GenericApiResponse<UserSummary> = resp.json()
            .map_err(|e| anyhow!("JSON: {}", e))?;
        if !api.success { return Err(anyhow!("{}", api.message.unwrap_or_default())); }
        api.data.ok_or_else(|| anyhow!("Backend không trả data"))
    }
}

// Patch 37.63: generic ApiResponse wrapper (match backend ApiResponse<T>).
#[derive(Debug, Deserialize)]
struct GenericApiResponse<T> {
    success: bool,
    message: Option<String>,
    data: Option<T>,
}

// ───────── HANDOFF v5 (M1): kết quả upload master data ─────────
#[derive(Debug, Deserialize, Default, Clone)]
pub struct MasterUploadResult {
    #[serde(default)] pub inserted: i64,
    #[serde(default)] pub updated: i64,
    #[serde(default)] pub errors: Vec<String>,
}

// ───────── HANDOFF v5 (M4): kết quả create tờ khai ─────────
#[derive(Debug, Deserialize, Default, Clone)]
pub struct CreateTokhaiResult {
    #[serde(default)] pub queued: i64,
    #[serde(default)] pub queued_nos: Vec<String>,
    #[serde(default)] pub skipped: Vec<CreateTokhaiSkip>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct CreateTokhaiSkip {
    pub invoice_no: String,
    pub reason: String,
}

/// Convert ExtraFile (DB storage) → BatchFile (upload) for IMPORT.
pub fn build_import_files(main_pdf: &Path, extras: &[ExtraFile]) -> Vec<BatchFile> {
    let mut files = Vec::with_capacity(1 + extras.len());
    files.push(BatchFile { role: FileRole::Sci, path: main_pdf.to_path_buf() });
    for ef in extras {
        files.push(BatchFile { role: ef.role, path: PathBuf::from(&ef.path) });
    }
    files
}

fn guess_mime(name: &str) -> &'static str {
    let lc = name.to_lowercase();
    if lc.ends_with(".pdf") { "application/pdf" }
    else if lc.ends_with(".docx") { "application/vnd.openxmlformats-officedocument.wordprocessingml.document" }
    else if lc.ends_with(".doc") { "application/msword" }
    else if lc.ends_with(".xlsx") { "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" }
    else { "application/octet-stream" }
}

fn urlencoding(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// HANDOFF v6 (Phase #4): parse Content-Disposition để lấy filename. Ưu tiên
/// `filename*=UTF-8''<percent-encoded>` (đúng UTF-8), fallback `filename="..."`.
fn parse_filename_from_cd(cd: &str) -> Option<String> {
    // filename*=UTF-8''<enc>
    if let Some(i) = cd.find("filename*=") {
        let rest = &cd[i + "filename*=".len()..];
        let enc_part = rest.split(';').next().unwrap_or("").trim();
        // UTF-8''<percent-encoded>
        if let Some(eq) = enc_part.find("''") {
            let enc = &enc_part[eq + 2..];
            let decoded = url::form_urlencoded::parse(enc.as_bytes())
                .map(|(k, _)| k.into_owned()).next();
            // form_urlencoded decode không đúng — dùng percent decode
            if let Ok(dec) = percent_decode(enc) {
                return Some(dec);
            }
            if let Some(d) = decoded { return Some(d); }
        }
    }
    // filename="..."
    if let Some(i) = cd.find("filename=") {
        let rest = &cd[i + "filename=".len()..];
        let raw = rest.split(';').next().unwrap_or("").trim();
        let name = raw.trim_matches('"').to_string();
        if !name.is_empty() { return Some(name); }
    }
    None
}

fn percent_decode(s: &str) -> Result<String, std::string::FromUtf8Error> {
    let mut out = Vec::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = hex_val(bytes[i+1]);
            let lo = hex_val(bytes[i+2]);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
