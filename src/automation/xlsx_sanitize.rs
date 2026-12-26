//! Patch 37.59 (v2) — Làm sạch file .xlsx trước khi đưa cho ECUS5 import.
//!
//! GemBox.Spreadsheet (lib ECUS5 dùng để đọc xlsx) throw 2 lỗi khi file có
//! pivot cache link tới external file bị stripped:
//!
//!   1. `Value cannot be null. Parameter name: id` — Relationship trong
//!      `pivotCacheDefinition1.xml.rels` thiếu `Id`/`Target` (externalLinkPath
//!      bị cắt xén).
//!   2. `Object reference not set to an instance of an object` ở
//!      `RelationshipCollection.get_Item` — GemBox lookup `r:id` trong rels
//!      đã empty sau fix pass 1.
//!
//! Chiến lược: khi phát hiện pivot cache có rels broken, XÓA HOÀN TOÀN
//! pivot cache khỏi workbook (pivot cache không cần cho ECUS import — tool
//! chỉ đọc sheet "Import Ecus"):
//!
//!   - Drop entries: `xl/pivotCache/...`
//!   - `[Content_Types].xml`: remove `<Override ... PartName="/xl/pivotCache/..."/>`
//!   - `xl/_rels/workbook.xml.rels`: remove `<Relationship>` của pivotCache
//!   - `xl/workbook.xml`: remove `<pivotCaches>...</pivotCaches>` element
//!
//! File đầu ra ghi vào temp dir với suffix `.ecus_safe.xlsx`.
//! File đã OK (no broken pivot cache) → trả về path gốc, không touch.

use anyhow::{Context, Result};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Public entry: nếu file cần sanitize → trả về path file mới; nếu OK → trả path gốc.
pub fn sanitize_if_needed(input: &Path) -> Result<PathBuf> {
    let bytes = std::fs::read(input)
        .with_context(|| format!("Đọc xlsx fail: {}", input.display()))?;

    // Pass 1: scan — có pivot cache rels nào broken không?
    let has_broken = {
        let reader = std::io::Cursor::new(&bytes);
        let mut zip = zip::ZipArchive::new(reader)
            .with_context(|| format!("Mở xlsx như ZIP fail: {}", input.display()))?;
        let mut found = false;
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i)?;
            let name = entry.name().to_string();
            if name.starts_with("xl/pivotCache/") && name.ends_with(".rels") {
                let mut s = String::new();
                if entry.read_to_string(&mut s).is_ok() && has_broken_relationship(&s) {
                    found = true;
                    break;
                }
            }
        }
        found
    };

    if !has_broken {
        return Ok(input.to_path_buf());
    }

    // Pass 2: rebuild file WITHOUT pivot cache
    let out_dir = std::env::temp_dir().join("tokhai_tool_sanitized_xlsx");
    std::fs::create_dir_all(&out_dir)
        .with_context(|| format!("Tạo dir sanitize: {}", out_dir.display()))?;
    let stem = input
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "sanitized".to_string());
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let out_path = out_dir.join(format!("{}.ecus_safe.{}.xlsx", stem, ts));

    let out_file = std::fs::File::create(&out_path)
        .with_context(|| format!("Tạo file sanitize: {}", out_path.display()))?;
    let mut writer = zip::ZipWriter::new(out_file);
    let opts = zip::write::FileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);

    let reader = std::io::Cursor::new(&bytes);
    let mut zip = zip::ZipArchive::new(reader)?;
    let mut dropped = 0usize;
    let mut fixed_files: Vec<String> = Vec::new();
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let name = entry.name().to_string();

        // Drop toàn bộ pivot cache
        if name.starts_with("xl/pivotCache/") {
            dropped += 1;
            continue;
        }

        let mut data = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut data)?;

        // Rewrite các file reference pivot cache
        let patched: Option<Vec<u8>> = match name.as_str() {
            "[Content_Types].xml" => {
                let s = String::from_utf8_lossy(&data).to_string();
                let new = strip_pivot_overrides(&s);
                if new != s { Some(new.into_bytes()) } else { None }
            }
            "xl/_rels/workbook.xml.rels" => {
                let s = String::from_utf8_lossy(&data).to_string();
                let new = strip_pivot_rels(&s);
                if new != s { Some(new.into_bytes()) } else { None }
            }
            "xl/workbook.xml" => {
                let s = String::from_utf8_lossy(&data).to_string();
                let new = strip_pivot_caches_elem(&s);
                if new != s { Some(new.into_bytes()) } else { None }
            }
            _ => None,
        };

        writer.start_file(&name, opts)?;
        if let Some(fixed) = patched {
            writer.write_all(&fixed)?;
            fixed_files.push(name);
        } else {
            writer.write_all(&data)?;
        }
    }
    writer.finish()?;

    tracing::info!(
        "[xlsx_sanitize] Dropped {} pivot cache entries, fixed {} ref file(s): {:?} → {}",
        dropped, fixed_files.len(), fixed_files, out_path.display()
    );
    Ok(out_path)
}

/// Có Relationship nào thiếu Id hoặc Target không?
fn has_broken_relationship(xml: &str) -> bool {
    for frag in xml.split("<Relationship").skip(1) {
        let attrs = extract_tag_attrs(frag);
        if !attr_present(attrs, "Id") || !attr_present(attrs, "Target") {
            return true;
        }
    }
    false
}

/// `[Content_Types].xml`: remove `<Override ... PartName="/xl/pivotCache/..."/>`
fn strip_pivot_overrides(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut remaining = xml;
    while let Some(start) = remaining.find("<Override") {
        out.push_str(&remaining[..start]);
        let after = &remaining[start..];
        let tag_end = find_tag_end(after);
        let tag = &after[..tag_end];
        if !tag_contains_partname_prefix(tag, "/xl/pivotCache/") {
            out.push_str(tag);
        }
        remaining = &after[tag_end..];
    }
    out.push_str(remaining);
    out
}

/// `xl/_rels/workbook.xml.rels`: remove `<Relationship ...>` liên quan pivotCache
fn strip_pivot_rels(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut remaining = xml;
    while let Some(start) = remaining.find("<Relationship") {
        out.push_str(&remaining[..start]);
        let after = &remaining[start..];
        let tag_end = find_tag_end(after);
        let tag = &after[..tag_end];
        // Remove nếu Type chứa "pivotCache" (pivotCacheDefinition / pivotCacheRecords)
        // hoặc Target trỏ tới "pivotCache/"
        if !tag.contains("pivotCache") {
            out.push_str(tag);
        }
        remaining = &after[tag_end..];
    }
    out.push_str(remaining);
    out
}

/// `xl/workbook.xml`: remove `<pivotCaches>...</pivotCaches>` (và prefix `x:`)
fn strip_pivot_caches_elem(xml: &str) -> String {
    let mut out = xml.to_string();
    for prefix in ["", "x:"] {
        let open = format!("<{}pivotCaches", prefix);
        let close = format!("</{}pivotCaches>", prefix);
        loop {
            let Some(start) = out.find(&open) else { break };
            // Thử self-closing trước
            let after = &out[start..];
            let self_close_pos = after.find("/>");
            let close_pos = after.find(&close);
            let gt_pos = after.find('>');

            // Nếu có `/>` trước `>` và trước `</pivotCaches>` → self-closing
            let is_self_closing = match (self_close_pos, gt_pos) {
                (Some(sc), Some(gt)) => sc < gt + 1,
                _ => false,
            };

            let end_pos = if is_self_closing {
                start + self_close_pos.unwrap() + 2
            } else if let Some(c) = close_pos {
                start + c + close.len()
            } else {
                // Open tag nhưng không có close → bỏ qua luôn tag open để tránh vòng lặp vô hạn
                let gt = gt_pos.unwrap_or(0);
                start + gt + 1
            };
            out.replace_range(start..end_pos, "");
        }
    }
    out
}

/// Tìm end của tag: ưu tiên "/>" (self-closing), fallback ">".
fn find_tag_end(s: &str) -> usize {
    let end_self = s.find("/>");
    let end_open = s.find('>');
    match (end_self, end_open) {
        (Some(a), Some(b)) if a < b => a + 2,
        (_, Some(o)) => o + 1,
        (Some(s), None) => s + 2,
        (None, None) => s.len(),
    }
}

/// Lấy portion attributes (từ sau tag name đến trước `/>` hoặc `>`)
fn extract_tag_attrs(s: &str) -> &str {
    let end_self = s.find("/>");
    let end_open = s.find('>');
    let end = match (end_self, end_open) {
        (Some(a), Some(b)) => a.min(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => s.len(),
    };
    &s[..end]
}

/// Attribute có mặt với value không rỗng?
fn attr_present(s: &str, name: &str) -> bool {
    for quote in ['"', '\''] {
        let needle = format!("{}={}", name, quote);
        if let Some(idx) = s.find(&needle) {
            let after = &s[idx + needle.len()..];
            if let Some(end_pos) = after.find(quote) {
                if end_pos > 0 {
                    return true;
                }
            }
        }
    }
    false
}

/// Tag có attribute `PartName="<prefix>..."` không? (`PartName='...'` cũng check)
fn tag_contains_partname_prefix(tag: &str, prefix: &str) -> bool {
    for quote in ['"', '\''] {
        let needle = format!("PartName={}{}", quote, prefix);
        if tag.contains(&needle) {
            return true;
        }
    }
    false
}

/// Patch 37.63.62: Xóa HOÀN TOÀN folder `tokhai_tool_sanitized_xlsx` trong
/// temp dir. Gọi khi JOB kết thúc (scheduler done, auto done, force-process
/// done, create-declaration done) để tránh accumulate file sanitized tạm.
/// - Không hỏi confirm (JOB có thể đang trong quá trình xử lý tiếp theo).
/// - Xóa VĨNH VIỄN (std::fs::remove_dir_all), KHÔNG vào Recycle Bin.
/// - Best-effort: nếu folder đang bị lock bởi process khác (ECUS đang đọc
///   file), log warn và bỏ qua. Lần gọi sau sẽ dọn tiếp.
/// - Trả về số file đã xóa (0 nếu folder không tồn tại).
pub fn clean_sanitized_folder() -> usize {
    let dir = std::env::temp_dir().join("tokhai_tool_sanitized_xlsx");
    if !dir.exists() {
        tracing::debug!("[xlsx_sanitize] clean: folder không tồn tại, skip");
        return 0;
    }
    // Đếm files trước khi xóa
    let n_files = std::fs::read_dir(&dir)
        .map(|rd| rd.filter_map(|e| e.ok())
            .filter(|e| e.path().is_file()).count())
        .unwrap_or(0);
    match std::fs::remove_dir_all(&dir) {
        Ok(_) => {
            tracing::info!(
                "[xlsx_sanitize] clean: đã xóa {} file sanitized từ {}",
                n_files, dir.display());
            // Tạo lại folder rỗng để lần sanitize kế không phải tạo lại
            let _ = std::fs::create_dir_all(&dir);
            n_files
        }
        Err(e) => {
            tracing::warn!(
                "[xlsx_sanitize] clean: không xóa được folder {} ({}). \
                 Có thể file đang bị lock bởi ECUS/process khác. \
                 Lần JOB sau sẽ thử lại.",
                dir.display(), e);
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_broken_relationship() {
        let xml = r#"<Relationship Type="t1" TargetMode="External"/>"#;
        assert!(has_broken_relationship(xml));
    }

    #[test]
    fn healthy_rel_not_broken() {
        let xml = r#"<Relationship Id="rId1" Type="t" Target="a.xml"/>"#;
        assert!(!has_broken_relationship(xml));
    }

    #[test]
    fn strip_overrides_removes_pivot_only() {
        let xml = r#"<Types><Override PartName="/xl/pivotCache/pivotCacheDefinition1.xml" ContentType="x"/><Override PartName="/xl/workbook.xml" ContentType="y"/></Types>"#;
        let out = strip_pivot_overrides(xml);
        assert!(!out.contains("pivotCache"));
        assert!(out.contains("/xl/workbook.xml"));
    }

    #[test]
    fn strip_rels_removes_pivot_only() {
        let xml = r#"<Relationships><Relationship Id="r1" Type="t/pivotCacheDefinition" Target="pivotCache/x.xml"/><Relationship Id="r2" Type="t/worksheet" Target="sheet1.xml"/></Relationships>"#;
        let out = strip_pivot_rels(xml);
        assert!(!out.contains("pivotCache"));
        assert!(out.contains(r#"Id="r2""#));
    }

    #[test]
    fn strip_pivot_caches_removes_block() {
        let xml = r#"<workbook><sheets/><pivotCaches><pivotCache cacheId="0" r:id="rId12"/></pivotCaches><definedNames/></workbook>"#;
        let out = strip_pivot_caches_elem(xml);
        assert!(!out.contains("pivotCache"));
        assert!(out.contains("<sheets"));
        assert!(out.contains("<definedNames"));
    }

    #[test]
    fn strip_pivot_caches_prefix_variant() {
        let xml = r#"<x:workbook><x:pivotCaches><x:pivotCache cacheId="0"/></x:pivotCaches></x:workbook>"#;
        let out = strip_pivot_caches_elem(xml);
        assert!(!out.contains("pivotCache"));
    }
}