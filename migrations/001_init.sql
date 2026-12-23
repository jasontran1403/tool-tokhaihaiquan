-- Bảng chính: invoices (mỗi row = 1 bộ hồ sơ = 1 folder con của user)
CREATE TABLE IF NOT EXISTS invoices (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    flow            TEXT    NOT NULL,              -- IMPORT | EXPORT
    invoice_no      TEXT    NOT NULL,
    folder_name     TEXT    NOT NULL,
    folder_path     TEXT    NOT NULL UNIQUE,       -- path tuyệt đối trên máy user
    pdf_path        TEXT    NOT NULL,              -- MAIN pdf (EXPORT: merged; IMPORT: SCI)
    xlsx_path       TEXT,                           -- Required cho EXPORT, cho IMPORT = HANG NHAP_...
    carrier         TEXT    NOT NULL DEFAULT 'N/A',
    status          TEXT    NOT NULL DEFAULT 'uploaded',
    split_count     INTEGER,
    ai_data_json    TEXT,
    error_message   TEXT,
    current_step    TEXT,
    progress_pct    REAL,
    created_at      TEXT    NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at      TEXT    NOT NULL DEFAULT CURRENT_TIMESTAMP,
    done_at         TEXT,
    -- Warning từ backend: invoice_no này trùng với folder/user khác đã xử lý
    cross_warning   TEXT,
    -- ───────── Patch 37.32 (IMPORT support) ─────────
    -- JSON array of {"role":"SCI|AWB|NOTICE","path":"..."} — các file phụ ngoài pdf_path.
    -- Chỉ dùng cho IMPORT (export giữ 1 file merged → extra_files = NULL).
    extra_files     TEXT,
    -- Mã loại hình (IMPORT only): parse từ tên file xlsx "HANG NHAP_E11_..." → "E11".
    ma_loai_hinh    TEXT
);

CREATE INDEX IF NOT EXISTS idx_inv_flow ON invoices(flow);
CREATE INDEX IF NOT EXISTS idx_inv_status ON invoices(status);
CREATE INDEX IF NOT EXISTS idx_inv_invno ON invoices(invoice_no);

CREATE TABLE IF NOT EXISTS run_log (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    invoice_id INTEGER,
    step       TEXT,
    level      TEXT,
    message    TEXT,
    ts         TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
