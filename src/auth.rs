//! Auth client — gọi /api/auth/* trên backend.
//! Lưu JWT + user info trong %APPDATA%\tokhai_tool\auth.json để auto-login lần sau.

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;

const AUTH_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub email: Option<String>,
    #[serde(rename = "fullName")]
    pub full_name: Option<String>,
    pub role: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthData {
    pub token: String,
    pub user: User,
    /// Unix timestamp khi login — để biết đã bao lâu
    pub login_at: i64,
}

#[derive(Debug, Deserialize)]
struct ApiResponse<T> {
    pub success: bool,
    pub message: Option<String>,
    pub data: Option<T>,
}

#[derive(Debug, Deserialize)]
struct LoginResponseData {
    pub token: String,
    pub user: User,
}

pub struct AuthClient {
    base_url: String,
    http: reqwest::blocking::Client,
}

impl AuthClient {
    pub fn new(base_url: &str) -> Result<Self> {
        let http = reqwest::blocking::Client::builder().timeout(AUTH_TIMEOUT).build()?;
        Ok(Self { base_url: base_url.trim_end_matches('/').to_string(), http })
    }

    pub fn login(&self, username: &str, password: &str) -> Result<AuthData> {
        let url = format!("{}/api/auth/login", self.base_url);
        let body = serde_json::json!({ "username": username, "password": password });
        let resp = self.http.post(&url).json(&body).send()
            .map_err(|e| map_network_err(e))?;
        let api: ApiResponse<LoginResponseData> = parse_response(resp)?;
        let data = api.data.ok_or_else(|| anyhow!("Backend không trả data"))?;
        Ok(AuthData {
            token: data.token,
            user: data.user,
            login_at: chrono::Utc::now().timestamp(),
        })
    }

    pub fn register(&self, username: &str, password: &str, full_name: &str, email: &str) -> Result<AuthData> {
        let url = format!("{}/api/auth/register", self.base_url);
        let body = serde_json::json!({
            "username": username,
            "password": password,
            "fullName": full_name,
            "email": email,
        });
        let resp = self.http.post(&url).json(&body).send()
            .map_err(|e| map_network_err(e))?;
        let api: ApiResponse<LoginResponseData> = parse_response(resp)?;
        let data = api.data.ok_or_else(|| anyhow!("Backend không trả data"))?;
        Ok(AuthData {
            token: data.token,
            user: data.user,
            login_at: chrono::Utc::now().timestamp(),
        })
    }

    pub fn forgot_password(&self, username: &str) -> Result<String> {
        let url = format!("{}/api/auth/forgot-password", self.base_url);
        let body = serde_json::json!({ "username": username });
        let resp = self.http.post(&url).json(&body).send().map_err(map_network_err)?;
        let api: ApiResponse<serde_json::Value> = parse_response(resp)?;
        Ok(api.message.unwrap_or_else(|| "OTP đã gửi".into()))
    }

    /// Trả về reset_token nếu OTP đúng.
    pub fn verify_otp(&self, username: &str, otp: &str) -> Result<String> {
        let url = format!("{}/api/auth/verify-otp", self.base_url);
        let body = serde_json::json!({ "username": username, "otp": otp });
        let resp = self.http.post(&url).json(&body).send().map_err(map_network_err)?;
        let api: ApiResponse<String> = parse_response(resp)?;
        api.data.ok_or_else(|| anyhow!("Backend không trả reset_token"))
    }

    pub fn reset_password(&self, reset_token: &str, new_password: &str) -> Result<()> {
        let url = format!("{}/api/auth/reset-password", self.base_url);
        let body = serde_json::json!({ "resetToken": reset_token, "newPassword": new_password });
        let resp = self.http.post(&url).json(&body).send().map_err(map_network_err)?;
        let _: ApiResponse<serde_json::Value> = parse_response(resp)?;
        Ok(())
    }

    /// Kiểm tra JWT còn valid (gọi /api/auth/me)
    pub fn check_token(&self, token: &str) -> Result<User> {
        let url = format!("{}/api/auth/me", self.base_url);
        let resp = self.http.get(&url)
            .header("Authorization", format!("Bearer {}", token))
            .send().map_err(map_network_err)?;
        if resp.status().as_u16() == 401 {
            return Err(anyhow!("Phiên đăng nhập đã hết hạn"));
        }
        let api: ApiResponse<User> = parse_response(resp)?;
        api.data.ok_or_else(|| anyhow!("Backend không trả user info"))
    }
}

/// Map lỗi network thành message tiếng Việt thân thiện (không raw)
fn map_network_err(e: reqwest::Error) -> anyhow::Error {
    if e.is_timeout() {
        anyhow!("Hệ thống hiện tại không hoạt động, xin vui lòng thử lại sau")
    } else if e.is_connect() {
        anyhow!("Hệ thống hiện tại không hoạt động, xin vui lòng thử lại sau")
    } else {
        anyhow!("Lỗi kết nối: {}", e)
    }
}

/// Parse response, extract message lỗi backend khi success=false
fn parse_response<T: for<'de> Deserialize<'de>>(resp: reqwest::blocking::Response) -> Result<ApiResponse<T>> {
    let status = resp.status();
    let text = resp.text().unwrap_or_default();

    // Thử parse ApiResponse<T>
    if let Ok(api) = serde_json::from_str::<ApiResponse<T>>(&text) {
        if !api.success {
            let msg = api.message.unwrap_or_else(|| "Yêu cầu không hợp lệ".into());
            return Err(anyhow!("{}", msg));
        }
        return Ok(api);
    }

    // Response không đúng format ApiResponse — thử lấy field message
    if let Ok(generic) = serde_json::from_str::<serde_json::Value>(&text) {
        if let Some(msg) = generic.get("message").and_then(|v| v.as_str()) {
            return Err(anyhow!("{}", msg));
        }
    }

    // Fallback: HTTP status
    if status.is_success() {
        Err(anyhow!("Response không đọc được"))
    } else if status.as_u16() == 401 {
        Err(anyhow!("Tài khoản không hợp lệ"))
    } else if status.is_server_error() {
        Err(anyhow!("Hệ thống hiện tại không hoạt động, xin vui lòng thử lại sau"))
    } else {
        Err(anyhow!("HTTP {}", status))
    }
}

/// Validate password theo rule (match với backend):
///  - ≥ 6 ký tự
///  - ≥ 1 viết hoa, 1 viết thường, 1 số, 1 ký tự đặc biệt
pub fn validate_password(pw: &str) -> Option<String> {
    if pw.len() < 6 { return Some("Mật khẩu phải có ít nhất 6 ký tự".into()); }
    let mut upper = false; let mut lower = false; let mut digit = false; let mut special = false;
    for c in pw.chars() {
        if c.is_uppercase() { upper = true; }
        else if c.is_lowercase() { lower = true; }
        else if c.is_ascii_digit() { digit = true; }
        else { special = true; }
    }
    if !upper { return Some("Mật khẩu phải có ít nhất 1 ký tự viết hoa".into()); }
    if !lower { return Some("Mật khẩu phải có ít nhất 1 ký tự viết thường".into()); }
    if !digit { return Some("Mật khẩu phải có ít nhất 1 chữ số".into()); }
    if !special { return Some("Mật khẩu phải có ít nhất 1 ký tự đặc biệt".into()); }
    None
}

/// Trim + sạch ký tự đặc biệt + giữ khoảng trắng giữa (cho họ tên)
pub fn clean_full_name(input: &str) -> String {
    // Giữ: chữ cái (Unicode), chữ số, khoảng trắng
    let cleaned: String = input.chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect();
    // Normalize: trim + collapse multi-space thành 1
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ───── Auth file storage ─────

pub fn auth_file_path() -> Option<PathBuf> {
    dirs::data_local_dir().map(|p| p.join("tokhai_tool").join("auth.json"))
}

pub fn save_auth(data: &AuthData) -> Result<()> {
    let path = auth_file_path().ok_or_else(|| anyhow!("Không xác định được AppData"))?;
    if let Some(parent) = path.parent() { std::fs::create_dir_all(parent)?; }
    std::fs::write(&path, serde_json::to_string_pretty(data)?)?;
    Ok(())
}

pub fn load_auth() -> Option<AuthData> {
    let path = auth_file_path()?;
    let text = std::fs::read_to_string(&path).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn clear_auth() -> Result<()> {
    if let Some(path) = auth_file_path() {
        if path.exists() { std::fs::remove_file(path)?; }
    }
    Ok(())
}
