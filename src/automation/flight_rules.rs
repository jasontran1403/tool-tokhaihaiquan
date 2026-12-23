//! Cross-platform logic — không phụ thuộc UI Automation.
//! Tính mã chuyến bay + mã địa điểm đích cho vận chuyển bảo thuế.

use crate::models::Carrier;
use chrono::{Datelike, Local, NaiveDate, Weekday};

/// Ngày hiện tại format "dd/MM/yyyy"
pub fn today_ddmmyyyy() -> String {
    Local::now().format("%d/%m/%Y").to_string()
}

/// Format phần DDMMM (English month) cho mã chuyến bay: VD "17DEC"
pub fn today_ddmmm_en() -> String {
    format_ddmmm_en(Local::now().date_naive())
}

fn format_ddmmm_en(d: NaiveDate) -> String {
    let months = [
        "JAN", "FEB", "MAR", "APR", "MAY", "JUN",
        "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
    ];
    format!("{:02}{}", d.day(), months[(d.month() - 1) as usize])
}

/// Mã chuyến bay đầy đủ (VD: "OZ0736/17DEC")
pub fn flight_code(carrier: Carrier, date: NaiveDate) -> Option<String> {
    let wd = date.weekday();
    let prefix = match carrier {
        Carrier::Ups => "OZ0736",
        Carrier::Dhl => "LD0562",
        Carrier::Fedex => match wd {
            Weekday::Mon | Weekday::Tue | Weekday::Wed | Weekday::Thu => "FX6091",
            Weekday::Fri => "FX6067",
            Weekday::Sat => "FX6065",
            // Chủ nhật — mặc định dùng weekday code (hiếm khi ship CN)
            Weekday::Sun => "FX6091",
        },
        Carrier::Unknown => return None,
    };
    Some(format!("{}/{}", prefix, format_ddmmm_en(date)))
}

pub fn flight_code_today(carrier: Carrier) -> Option<String> {
    flight_code(carrier, Local::now().date_naive())
}

/// Patch 37.41: Parse "dd/MM/yyyy" → NaiveDate (dùng cho IMPORT fields ngay_hang_den, ngay_khoi_hanh).
pub fn parse_ddmmyyyy(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s.trim(), "%d/%m/%Y").ok()
}

/// Patch 37.41: Convert "dd/MM/yyyy" → "DDMMM" (VD "16/12/2026" → "16DEC") cho IDA
/// phương tiện vận chuyển field (format `{flight_code}/{DDMMM}`).
pub fn ddmmyyyy_to_ddmmm(dd_mm_yyyy: &str) -> Option<String> {
    parse_ddmmyyyy(dd_mm_yyyy).map(format_ddmmm_en)
}

/// Patch 37.41: Compute ngay_khoi_hanh fallback = ngay_hang_den + 3 ngày khi AI không extract được.
/// Trả về dd/MM/yyyy.
pub fn add_days_ddmmyyyy(dd_mm_yyyy: &str, days: i64) -> Option<String> {
    let d = parse_ddmmyyyy(dd_mm_yyyy)?;
    let d2 = d.checked_add_signed(chrono::Duration::days(days))?;
    Some(d2.format("%d/%m/%Y").to_string())
}

/// Patch 37.41: Format phương tiện vận chuyển cho IDA: `{flight_code}/{DDMMM}`.
/// Ví dụ: ("LD0561", "16/12/2026") → "LD0561/16DEC".
pub fn phuong_tien_vc_ida(flight_code: &str, date_dd_mm_yyyy: &str) -> Option<String> {
    if flight_code.trim().is_empty() { return None; }
    let ddmmm = ddmmyyyy_to_ddmmm(date_dd_mm_yyyy)?;
    Some(format!("{}/{}", flight_code.trim(), ddmmm))
}

/// Mã địa điểm đích cho vận chuyển bảo thuế
pub fn delivery_code(carrier: Carrier) -> Option<&'static str> {
    carrier.delivery_code()
}

/// Template "Ký hiệu và số hiệu" trên ECUS — giữ số gốc từ PDF (2 decimals).
/// Currency lấy từ ma_dong_tien_hd của AI data (USD / EUR / ...).
pub fn ky_hieu_so_hieu(ship_to_company: &str, gw_kg: f64, freight: f64, currency: &str) -> String {
    format!(
        "SHIP TO: {}. GW: {} KG. FREIGHT: {} {}",
        ship_to_company,
        format_number_clean(gw_kg),
        format_number_clean(freight),
        currency,
    )
}

/// In số giữ đúng 2 decimals nhưng không có zero dư (0.70 → 0.7, 16.99 → 16.99)
fn format_number_clean(v: f64) -> String {
    let s = format!("{:.2}", v);
    // Bỏ trailing zero sau dấu chấm nhưng giữ ít nhất 1 chữ số
    if s.contains('.') {
        let t = s.trim_end_matches('0');
        let t = t.trim_end_matches('.');
        if t.is_empty() { "0".into() } else { t.to_string() }
    } else { s }
}

/// Truncate 1 chữ số sau dấu phẩy (KHÔNG làm tròn) cho FIELD Tổng trọng lượng ECUS
/// VD: 0.749 → 0.7, 16.998 → 16.9
pub fn format_truncate_1(v: f64) -> String {
    let t = (v * 10.0).trunc() / 10.0;
    if t == t.trunc() {
        format!("{}.0", t as i64)
    } else {
        format!("{:.1}", t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    #[test]
    fn test_flight_code() {
        // Thu 17/12/2026
        let d = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
        assert_eq!(flight_code(Carrier::Ups, d), Some("OZ0736/17DEC".into()));
        assert_eq!(flight_code(Carrier::Dhl, d), Some("LD0562/17DEC".into()));
        assert_eq!(flight_code(Carrier::Fedex, d), Some("FX6091/17DEC".into()));

        // Fri 18/12/2026
        let fri = NaiveDate::from_ymd_opt(2026, 12, 18).unwrap();
        assert_eq!(flight_code(Carrier::Fedex, fri), Some("FX6067/18DEC".into()));

        // Sat 19/12/2026
        let sat = NaiveDate::from_ymd_opt(2026, 12, 19).unwrap();
        assert_eq!(flight_code(Carrier::Fedex, sat), Some("FX6065/19DEC".into()));
    }

    #[test]
    fn test_truncate() {
        assert_eq!(format_truncate_1(0.749), "0.7");
        assert_eq!(format_truncate_1(16.998), "16.9");
        assert_eq!(format_truncate_1(1.0), "1.0");
        assert_eq!(format_truncate_1(5.0), "5.0");
    }

    #[test]
    fn test_ky_hieu() {
        let s = ky_hieu_so_hieu("SIMCONA ELECTRONICS OF CANADA INC", 0.74, 16.99, "USD");
        assert_eq!(s, "SHIP TO: SIMCONA ELECTRONICS OF CANADA INC. GW: 0.74 KG. FREIGHT: 16.99 USD");
        let s2 = ky_hieu_so_hieu("HAPRO ELECTRONICS AS", 0.69, 15.79, "EUR");
        assert_eq!(s2, "SHIP TO: HAPRO ELECTRONICS AS. GW: 0.69 KG. FREIGHT: 15.79 EUR");
    }
}
