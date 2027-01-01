use crate::models::{Carrier, ExtraFile, FlowType, Invoice, InvoiceRow, InvoiceStatus};
use anyhow::Result;
use rusqlite::{params, Connection};
use std::path::PathBuf;

pub struct Db {
    conn: Connection,
}

impl Db {
    pub fn open() -> Result<Self> {
        let db_path = Self::db_path()?;
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let conn = Connection::open(&db_path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.execute_batch(include_str!("../migrations/001_init.sql"))?;
        // Migrations: ALTER cho DB cũ (ignore error nếu đã có)
        let _ = conn.execute("ALTER TABLE invoices ADD COLUMN cross_warning TEXT", []);
        let _ = conn.execute("ALTER TABLE invoices ADD COLUMN batch_id INTEGER", []);
        // Patch 37.32 (IMPORT support)
        let _ = conn.execute("ALTER TABLE invoices ADD COLUMN extra_files TEXT", []);
        let _ = conn.execute("ALTER TABLE invoices ADD COLUMN ma_loai_hinh TEXT", []);
        // Patch 37.62: STT tờ khai ECUS cấp sau Click Ghi thành công
        let _ = conn.execute("ALTER TABLE invoices ADD COLUMN so_to_khai TEXT", []);
        // HANDOFF v6 — Phase XML Export: path file .xml ECUS5 sinh ra sau khi Export tờ khai
        let _ = conn.execute("ALTER TABLE invoices ADD COLUMN tokhai_xml_path TEXT", []);
        tracing::info!("DB opened at {:?} (WAL mode)", db_path);
        Ok(Self { conn })
    }

    pub fn db_path() -> Result<PathBuf> {
        if let Some(base) = dirs::data_local_dir() {
            let dir = base.join("tokhai_tool");
            return Ok(dir.join("tokhai.db"));
        }
        let exe = std::env::current_exe()?;
        let dir = exe.parent().unwrap().to_path_buf();
        Ok(dir.join("tokhai.db"))
    }

    pub fn insert_invoice(&self, inv: &Invoice) -> Result<i64> {
        let extra_files_json = if inv.extra_files.is_empty() {
            None
        } else {
            Some(serde_json::to_string(&inv.extra_files)?)
        };
        self.conn.execute(
            "INSERT INTO invoices (
                flow, invoice_no, folder_name, folder_path, pdf_path, xlsx_path,
                carrier, status, split_count, ai_data_json, error_message,
                current_step, progress_pct,
                extra_files, ma_loai_hinh
            ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
            params![
                inv.flow.as_str(),
                inv.invoice_no,
                inv.folder_name,
                inv.folder_path,
                inv.pdf_path,
                inv.xlsx_path,
                inv.carrier.as_str(),
                inv.status.as_str(),
                inv.split_count,
                inv.ai_data_json,
                inv.error_message,
                inv.current_step,
                inv.progress_pct,
                extra_files_json,
                inv.ma_loai_hinh,
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn folder_exists(&self, folder_path: &str) -> Result<Option<i64>> {
        let mut stmt = self.conn.prepare("SELECT id FROM invoices WHERE folder_path = ?1")?;
        let mut rows = stmt.query(params![folder_path])?;
        if let Some(r) = rows.next()? { Ok(Some(r.get(0)?)) } else { Ok(None) }
    }

    /// HANDOFF v5: status (string) của invoice theo folder_path — dùng để quyết định
    /// có cho GHI ĐÈ khi user load lại folder không (chặn khi đang "ecus_processing").
    pub fn status_by_folder_path(&self, folder_path: &str) -> Result<Option<String>> {
        let mut stmt = self.conn.prepare("SELECT status FROM invoices WHERE folder_path = ?1")?;
        let mut rows = stmt.query(params![folder_path])?;
        if let Some(r) = rows.next()? { Ok(Some(r.get(0)?)) } else { Ok(None) }
    }

    /// Patch 37.63.13: Upsert theo invoice_no (từ backend sync). Backend không có
    /// folder_path local → ta set folder_path = "backend://<invoice_no>" để WORKER
    /// biết row này đến từ sync (chưa download file). ECUS processing sẽ cần download
    /// file từ backend trước — phase sau.
    ///
    /// Trả về (inserted_count, updated_count).
    pub fn upsert_from_backend(&self,
        invoice_no: &str, flow: &str, folder_name: &str,
        carrier: &str, status: &str, has_ai_data: bool,
    ) -> Result<(usize, usize)> {
        // Check exists by invoice_no (unique key)
        let existing_id: Option<i64> = self.conn.query_row(
            "SELECT id FROM invoices WHERE invoice_no = ?1",
            params![invoice_no], |r| r.get(0),
        ).ok();
        if let Some(_id) = existing_id {
            // UPDATE status chỉ nếu status backend "cao hơn" (vd done thắng uploaded)
            let n = self.conn.execute(
                "UPDATE invoices SET status = ?1 WHERE invoice_no = ?2",
                params![status, invoice_no],
            )?;
            Ok((0, n))
        } else {
            // INSERT new row với folder_path placeholder
            let placeholder_path = format!("backend://{}", invoice_no);
            let _ = has_ai_data; // reserved for future (set ai_data_json)
            self.conn.execute(
                "INSERT INTO invoices (
                    flow, invoice_no, folder_name, folder_path, pdf_path, xlsx_path,
                    carrier, status, split_count, ai_data_json, error_message,
                    current_step, progress_pct, extra_files, ma_loai_hinh
                ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,NULL,NULL,NULL,NULL,NULL,NULL,NULL)",
                params![
                    flow, invoice_no, folder_name,
                    placeholder_path,
                    "", // pdf_path empty
                    Option::<String>::None, // xlsx_path
                    carrier, status,
                ],
            )?;
            Ok((1, 0))
        }
    }

    /// Patch 37.63.23: sau khi WORKER tool download xong file từ backend về temp local,
    /// gọi hàm này để update local DB: `folder_path` thành temp dir thật + `pdf_path`
    /// thành file xlsx/pdf main. Sau đó pipeline ECUS sẽ dùng path thật.
    pub fn set_download_result(&self, id: i64, folder_path: &str, pdf_path: &str,
                               xlsx_path: Option<&str>,
                               extra_files_json: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE invoices SET folder_path = ?1, pdf_path = ?2, xlsx_path = ?3,
                                 extra_files = ?4
             WHERE id = ?5",
            params![folder_path, pdf_path, xlsx_path, extra_files_json, id],
        )?;
        Ok(())
    }

    /// Chỉ cập nhật xlsx_path (HANG NHAP/XUAT.xlsx tải từ server) — không đụng field khác.
    pub fn set_xlsx_path(&self, id: i64, xlsx_path: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE invoices SET xlsx_path = ?1 WHERE id = ?2",
            params![xlsx_path, id],
        )?;
        Ok(())
    }

    /// Patch 37.63.23: trả về IDs của các invoice có folder_path = "backend://..." —
    /// tức là mới sync từ backend, chưa download file về.
    pub fn invoices_needing_download(&self) -> Result<Vec<(i64, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, invoice_no FROM invoices WHERE folder_path LIKE 'backend://%'"
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for r in rows { if let Ok(x) = r { out.push(x); } }
        Ok(out)
    }

    pub fn delete_by_folder_path(&self, folder_path: &str) -> Result<usize> {
        let n = self.conn.execute("DELETE FROM invoices WHERE folder_path = ?1", params![folder_path])?;
        Ok(n)
    }

    pub fn set_batch_id(&self, id: i64, batch_id: i64) -> Result<()> {
        self.conn.execute("UPDATE invoices SET batch_id = ?1 WHERE id = ?2", params![batch_id, id])?;
        Ok(())
    }

    pub fn set_ai_data_by_invoice_no(&self, invoice_no: &str, data_json: &str) -> Result<usize> {
        let n = self.conn.execute(
            "UPDATE invoices SET ai_data_json = ?1, status='ready',
                    current_step='ready', progress_pct=100.0, error_message=NULL
             WHERE invoice_no = ?2",
            params![data_json, invoice_no],
        )?;
        Ok(n)
    }

    pub fn set_error_by_invoice_no(&self, invoice_no: &str, err: &str) -> Result<usize> {
        let n = self.conn.execute(
            "UPDATE invoices SET status='error', error_message=?1 WHERE invoice_no = ?2",
            params![err, invoice_no],
        )?;
        Ok(n)
    }

    pub fn has_cross_warning(&self, id: i64) -> Result<bool> {
        let v: Option<String> = self.conn.query_row(
            "SELECT cross_warning FROM invoices WHERE id = ?1",
            params![id], |r| r.get(0),
        ).ok().flatten();
        Ok(v.map(|s| !s.is_empty()).unwrap_or(false))
    }

    /// Patch 37.63.25: clear tất cả cross_warning flag — chạy khi app start cho setup
    /// 1-WORKER (không có tranh chấp). Cross_warning từ phase trước đã block pipeline
    /// ECUS → cần clear để chạy được.
    pub fn clear_all_cross_warnings(&self) -> Result<usize> {
        let n = self.conn.execute(
            "UPDATE invoices SET cross_warning = NULL WHERE cross_warning IS NOT NULL",
            [],
        )?;
        Ok(n)
    }

    pub fn set_cross_warning(&self, invoice_no: &str, warning: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE invoices SET cross_warning = ?1 WHERE invoice_no = ?2",
            params![warning, invoice_no],
        )?;
        Ok(())
    }

    /// Patch 37.63.41: Trả về tất cả invoice_no trong local DB — dùng cho hard reconcile
    /// sau sync server (xóa local không có trong server response).
    pub fn list_all_invoice_nos(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare("SELECT invoice_no FROM invoices")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows { if let Ok(s) = r { out.push(s); } }
        Ok(out)
    }

    pub fn get_invoice_nos(&self, ids: &[i64]) -> Result<Vec<String>> {
        if ids.is_empty() { return Ok(vec![]); }
        let placeholders = (1..=ids.len()).map(|i| format!("?{}", i)).collect::<Vec<_>>().join(",");
        let sql = format!("SELECT invoice_no FROM invoices WHERE id IN ({})", placeholders);
        let mut stmt = self.conn.prepare(&sql)?;
        let params_vec: Vec<&dyn rusqlite::ToSql> = ids.iter().map(|i| i as &dyn rusqlite::ToSql).collect();
        let rows = stmt.query_map(&*params_vec, |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_rows(&self, flow: FlowType) -> Result<Vec<InvoiceRow>> {
        let all = self.list_all_rows()?;
        Ok(all.into_iter().filter(|r| r.flow == flow).collect())
    }

    pub fn list_all_rows(&self) -> Result<Vec<InvoiceRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, flow, invoice_no, folder_name, carrier, status, split_count,
                    current_step, progress_pct, error_message, done_at, pdf_path,
                    ai_data_json, cross_warning, so_to_khai
             FROM invoices
             ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let ai_data: Option<String> = r.get(12)?;
            Ok(InvoiceRow {
                id: r.get(0)?,
                flow: FlowType::from_str(&r.get::<_, String>(1)?),
                invoice_no: r.get(2)?,
                folder_name: r.get(3)?,
                carrier: Carrier::from_str(&r.get::<_, String>(4)?),
                status: InvoiceStatus::from_str(&r.get::<_, String>(5)?),
                split_count: r.get(6)?,
                current_step: r.get(7)?,
                progress_pct: r.get(8)?,
                error_message: r.get(9)?,
                done_at: r.get(10)?,
                pdf_path: r.get(11)?,
                has_ai_data: ai_data.as_ref().map(|s| !s.is_empty()).unwrap_or(false),
                cross_warning: r.get(13)?,
                so_to_khai: r.get(14)?, // Patch 37.62
                tokhai_reconcile_status: None, // Phase #22: server-only (local SQLite không lưu)
            })
        })?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_ai_data_json(&self, id: i64) -> Result<Option<String>> {
        let v: Option<String> = self.conn.query_row(
            "SELECT ai_data_json FROM invoices WHERE id = ?1",
            params![id], |r| r.get(0),
        ).ok().flatten();
        Ok(v)
    }

    pub fn get_invoice(&self, id: i64) -> Result<Option<Invoice>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, flow, invoice_no, folder_name, folder_path, pdf_path,
                    xlsx_path, carrier, status, split_count, ai_data_json,
                    error_message, current_step, progress_pct,
                    created_at, updated_at, done_at,
                    extra_files, ma_loai_hinh, so_to_khai
             FROM invoices WHERE id = ?1",
        )?;
        let mut rows = stmt.query(params![id])?;
        if let Some(r) = rows.next()? {
            let extras_json: Option<String> = r.get(17)?;
            let extras: Vec<ExtraFile> = extras_json
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default();
            Ok(Some(Invoice {
                id: r.get(0)?,
                flow: FlowType::from_str(&r.get::<_, String>(1)?),
                invoice_no: r.get(2)?,
                folder_name: r.get(3)?,
                folder_path: r.get(4)?,
                pdf_path: r.get(5)?,
                xlsx_path: r.get(6)?,
                carrier: Carrier::from_str(&r.get::<_, String>(7)?),
                status: InvoiceStatus::from_str(&r.get::<_, String>(8)?),
                split_count: r.get(9)?,
                ai_data_json: r.get(10)?,
                error_message: r.get(11)?,
                current_step: r.get(12)?,
                progress_pct: r.get(13)?,
                created_at: r.get(14)?,
                updated_at: r.get(15)?,
                done_at: r.get(16)?,
                extra_files: extras,
                ma_loai_hinh: r.get(18)?,
                so_to_khai: r.get(19)?, // Patch 37.62
            }))
        } else {
            Ok(None)
        }
    }

    /// Patch 37.62: Lưu STT tờ khai sau khi ECUS Click Ghi thành công.
    pub fn set_so_to_khai(&self, id: i64, so: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE invoices SET so_to_khai = ?1, updated_at = CURRENT_TIMESTAMP WHERE id = ?2",
            params![so, id],
        )?;
        Ok(())
    }

    /// HANDOFF v6 — Phase XML Export: Lưu path file .xml tờ khai ECUS5 vừa export.
    pub fn set_tokhai_xml_path_by_no(&self, invoice_no: &str, xml_path: &str) -> Result<usize> {
        let n = self.conn.execute(
            "UPDATE invoices SET tokhai_xml_path = ?1, updated_at = CURRENT_TIMESTAMP
             WHERE invoice_no = ?2",
            params![xml_path, invoice_no],
        )?;
        Ok(n)
    }

    pub fn set_status(
        &self,
        id: i64,
        status: InvoiceStatus,
        step: Option<&str>,
        progress: Option<f32>,
        error: Option<&str>,
    ) -> Result<()> {
        let done_at = if status == InvoiceStatus::Done {
            Some(chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string())
        } else { None };
        self.conn.execute(
            "UPDATE invoices
             SET status = ?2,
                 current_step = COALESCE(?3, current_step),
                 progress_pct = COALESCE(?4, progress_pct),
                 error_message = ?5,
                 updated_at = CURRENT_TIMESTAMP,
                 done_at = COALESCE(?6, done_at)
             WHERE id = ?1",
            params![id, status.as_str(), step, progress, error, done_at],
        )?;
        Ok(())
    }

    pub fn set_ai_data(&self, id: i64, invoice_no: &str, data_json: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE invoices
             SET invoice_no = ?2, ai_data_json = ?3,
                 updated_at = CURRENT_TIMESTAMP
             WHERE id = ?1",
            params![id, invoice_no, data_json],
        )?;
        Ok(())
    }

    /// Patch 37.39: Reset MỌI invoice đang trong AI phase (queued/ai_processing)
    /// về pre-processing state. Dùng khi user cancel — không phân biệt theo batch_id
    /// vì: (a) 1 session có thể gom 2 batch XK+NK, cancel tất cả; (b) có thể có
    /// invoice đã mark queued nhưng chưa được assign batch_id (NK chờ XK xong).
    ///
    /// Logic:
    /// - Có ai_data_json → status=ready ("Chờ tạo tờ khai") — giữ data cũ để ECUS dùng
    /// - Không có ai_data_json → status=uploaded ("Chờ xử lý") — chờ lần xử lý sau
    /// Clear error_message + batch_id.
    /// KHÔNG đụng invoice status=done (đã xử lý xong hoàn toàn).
    /// KHÔNG đụng invoice status=ecus_processing (phase khác, handle riêng).
    ///
    /// Trả về (n_ready, n_uploaded) đã reset.
    pub fn reset_in_progress_invoices(&self) -> Result<(usize, usize)> {
        let n_ready = self.conn.execute(
            "UPDATE invoices
             SET status='ready', current_step='ready', progress_pct=100.0,
                 error_message=NULL, batch_id=NULL,
                 updated_at=CURRENT_TIMESTAMP
             WHERE status IN ('queued','ai_processing') AND ai_data_json IS NOT NULL",
            [],
        )?;
        let n_uploaded = self.conn.execute(
            "UPDATE invoices
             SET status='uploaded', current_step=NULL, progress_pct=NULL,
                 error_message=NULL, batch_id=NULL,
                 updated_at=CURRENT_TIMESTAMP
             WHERE status IN ('queued','ai_processing') AND ai_data_json IS NULL",
            [],
        )?;
        Ok((n_ready, n_uploaded))
    }

    /// Patch 37.39: Pre-mark selected invoice sang Queued để UI hiển thị đồng loạt
    /// "Đang xử lý data" ngay khi user bấm xử lý, không phải chờ batch upload khởi động
    /// cho từng flow.
    ///
    /// Áp dụng cho invoice:
    ///   - Có trong list `ids`
    ///   - Chưa có ai_data_json HOẶC force=true
    ///   - Status không phải done (giữ nguyên)
    ///
    /// Clear error_message + batch_id. Nếu force=true trên invoice đã có data →
    /// cũng xoá ai_data_json để batch upload gửi lại lên AI.
    pub fn pre_queue_selected(&self, ids: &[i64], force: bool) -> Result<usize> {
        if ids.is_empty() { return Ok(0); }
        let placeholders = (1..=ids.len()).map(|i| format!("?{}", i)).collect::<Vec<_>>().join(",");
        let sql = if force {
            format!(
                "UPDATE invoices
                 SET status='queued', current_step='pre_queued', progress_pct=5.0,
                     error_message=NULL, batch_id=NULL,
                     ai_data_json=NULL,
                     updated_at=CURRENT_TIMESTAMP
                 WHERE id IN ({}) AND status != 'done'
                       AND (cross_warning IS NULL OR cross_warning = '')",
                placeholders,
            )
        } else {
            format!(
                "UPDATE invoices
                 SET status='queued', current_step='pre_queued', progress_pct=5.0,
                     error_message=NULL, batch_id=NULL,
                     updated_at=CURRENT_TIMESTAMP
                 WHERE id IN ({}) AND status != 'done' AND ai_data_json IS NULL
                       AND (cross_warning IS NULL OR cross_warning = '')",
                placeholders,
            )
        };
        let params_vec: Vec<&dyn rusqlite::ToSql> = ids.iter().map(|i| i as &dyn rusqlite::ToSql).collect();
        let n = self.conn.execute(&sql, &*params_vec)?;
        Ok(n)
    }

    pub fn reset_to_uploaded(&self, id: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE invoices
             SET status = 'uploaded', current_step = NULL, progress_pct = NULL,
                 error_message = NULL, done_at = NULL,
                 updated_at = CURRENT_TIMESTAMP
             WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    pub fn delete_many(&mut self, ids: &[i64]) -> Result<usize> {
        if ids.is_empty() { return Ok(0); }
        let tx = self.conn.transaction()?;
        let mut n = 0;
        for id in ids {
            tx.execute("DELETE FROM run_log WHERE invoice_id = ?1", params![id])?;
            n += tx.execute("DELETE FROM invoices WHERE id = ?1", params![id])?;
        }
        tx.commit()?;
        Ok(n)
    }

    /// Patch 37.63.14: Xóa local invoice theo `invoice_no` (match với backend sau delete response).
    /// Dùng khi server xóa xong trả về list invoice_no đã xóa → client đồng bộ local.
    pub fn delete_by_invoice_nos(&mut self, nos: &[String]) -> Result<usize> {
        if nos.is_empty() { return Ok(0); }
        let tx = self.conn.transaction()?;
        let mut n = 0;
        for no in nos {
            // Xóa run_log của mọi invoice khớp invoice_no (có thể >1 nếu bị dup, tuy hiếm)
            tx.execute(
                "DELETE FROM run_log WHERE invoice_id IN (SELECT id FROM invoices WHERE invoice_no = ?1)",
                params![no],
            )?;
            n += tx.execute("DELETE FROM invoices WHERE invoice_no = ?1", params![no])?;
        }
        tx.commit()?;
        Ok(n)
    }

    pub fn mark_orphans_as_ready(&self) -> Result<usize> {
        let a = self.conn.execute(
            "UPDATE invoices SET status='ready', current_step=NULL, error_message=NULL
             WHERE status IN ('queued','ai_processing') AND ai_data_json IS NOT NULL",
            [],
        )?;
        let b = self.conn.execute(
            "UPDATE invoices SET status='uploaded', current_step=NULL, error_message=NULL
             WHERE status IN ('queued','ai_processing') AND ai_data_json IS NULL",
            [],
        )?;
        let c = self.conn.execute(
            "UPDATE invoices SET status='ready', current_step=NULL, progress_pct=NULL, error_message=NULL
             WHERE status = 'ecus_processing'",
            [],
        )?;
        Ok(a + b + c)
    }

    pub fn orphans_invoice_nos(&self) -> Result<Vec<(i64, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, invoice_no FROM invoices
             WHERE status IN ('queued','ai_processing') AND ai_data_json IS NULL"
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn log(&self, inv_id: Option<i64>, level: &str, step: Option<&str>, msg: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO run_log (invoice_id, step, level, message) VALUES (?1,?2,?3,?4)",
            params![inv_id, step, level, msg],
        )?;
        Ok(())
    }
}