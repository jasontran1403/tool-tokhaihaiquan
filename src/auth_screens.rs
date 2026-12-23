//! UI màn hình đăng nhập / đăng ký / quên mật khẩu.
//! Hiển thị trước khi vào main app khi chưa có JWT hoặc JWT hết hạn.

use crate::auth::{AuthClient, AuthData, clean_full_name, validate_password};
use eframe::egui::{self, Color32, RichText};
use std::sync::{Arc, Mutex};
use std::thread;

#[derive(Default, Clone, Copy, PartialEq)]
pub enum AuthScreen {
    #[default]
    Login,
    Register,
    ForgotEmail,       // Bước 1: nhập username → gửi OTP
    ForgotOtp,         // Bước 2: nhập OTP → nhận reset_token
    ForgotNewPassword, // Bước 3: nhập password mới
}

pub struct AuthState {
    pub screen: AuthScreen,

    // Login form
    pub login_username: String,
    pub login_password: String,
    pub remember: bool,
    pub show_login_password: bool,

    // Register form
    pub reg_username: String,
    pub reg_password: String,
    pub reg_confirm_pw: String,
    pub reg_full_name: String,
    pub reg_email: String,
    pub show_reg_password: bool,

    // Forgot
    pub forgot_username: String,
    pub forgot_otp: String,
    pub forgot_new_password: String,
    pub forgot_confirm_password: String,
    pub show_forgot_password: bool,
    pub show_forgot_confirm: bool,

    // Async state
    pub loading: Arc<Mutex<bool>>,
    pub error: Arc<Mutex<Option<String>>>,
    pub success: Arc<Mutex<Option<String>>>,
    pub auth_result: Arc<Mutex<Option<AuthData>>>,
    pub move_next: Arc<Mutex<Option<AuthScreen>>>,
    /// Reset token nhận từ verify_otp — KHÔNG clear khi reset_messages
    pub reset_token: Arc<Mutex<Option<String>>>,
}

impl Default for AuthState {
    fn default() -> Self {
        Self {
            screen: AuthScreen::Login,
            login_username: String::new(),
            login_password: String::new(),
            remember: true, // default ON
            show_login_password: false,
            reg_username: String::new(),
            reg_password: String::new(),
            reg_confirm_pw: String::new(),
            reg_full_name: String::new(),
            reg_email: String::new(),
            show_reg_password: false,
            forgot_username: String::new(),
            forgot_otp: String::new(),
            forgot_new_password: String::new(),
            forgot_confirm_password: String::new(),
            show_forgot_password: false,
            show_forgot_confirm: false,
            reset_token: Arc::new(Mutex::new(None)),
            loading: Arc::new(Mutex::new(false)),
            error: Arc::new(Mutex::new(None)),
            success: Arc::new(Mutex::new(None)),
            auth_result: Arc::new(Mutex::new(None)),
            move_next: Arc::new(Mutex::new(None)),
        }
    }
}

impl AuthState {
    pub fn reset_messages(&mut self) {
        *self.error.lock().unwrap() = None;
        *self.success.lock().unwrap() = None;
    }
}

/// Render auth UI. Trả về Some(AuthData) khi user login thành công.
pub fn show(ctx: &egui::Context, state: &mut AuthState, base_url: &str) -> Option<AuthData> {
    // Force dark theme cho auth screens
    ctx.set_visuals(egui::Visuals::dark());

    if let Some(data) = state.auth_result.lock().unwrap().take() {
        return Some(data);
    }
    let next = state.move_next.lock().unwrap().take();
    if let Some(next) = next {
        state.screen = next;
        state.reset_messages();
    }

    // Background gradient-ish: solid dark blue
    let bg_color = Color32::from_rgb(18, 24, 36);
    egui::CentralPanel::default()
        .frame(egui::Frame::default().fill(bg_color))
        .show(ctx, |ui| {
            let screen_rect = ctx.screen_rect();
            ui.allocate_ui_at_rect(screen_rect, |ui| {
                ui.vertical_centered(|ui| {
                    let top_space = (screen_rect.height() - 560.0).max(60.0) / 2.0;
                    ui.add_space(top_space);

                    // Logo + title
                    ui.label(RichText::new("🛃").size(48.0));
                    ui.add_space(4.0);
                    ui.label(RichText::new("Tool nhập Tờ khai Hải quan")
                        .size(22.0).color(Color32::from_rgb(220, 230, 245)).strong());
                    ui.add_space(4.0);
                    ui.label(RichText::new(match state.screen {
                        AuthScreen::Login => "Đăng nhập để tiếp tục",
                        AuthScreen::Register => "Tạo tài khoản mới",
                        AuthScreen::ForgotEmail => "Khôi phục mật khẩu",
                        AuthScreen::ForgotOtp => "Xác nhận OTP",
                        AuthScreen::ForgotNewPassword => "Đặt mật khẩu mới",
                    }).color(Color32::from_rgb(140, 155, 180)));
                    ui.add_space(24.0);

                    // Card frame
                    let card_frame = egui::Frame::default()
                        .fill(Color32::from_rgb(28, 34, 48))
                        .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(45, 55, 75)))
                        .rounding(10.0)
                        .inner_margin(egui::Margin::symmetric(28.0, 22.0))
                        .shadow(egui::epaint::Shadow {
                            offset: egui::vec2(0.0, 4.0),
                            blur: 12.0,
                            spread: 0.0,
                            color: Color32::from_black_alpha(80),
                        });

                    ui.allocate_ui_with_layout(
                        egui::vec2(420.0, 480.0),
                        egui::Layout::top_down(egui::Align::Center),
                        |ui| {
                            card_frame.show(ui, |ui| {
                                ui.set_min_width(360.0);
                                ui.set_max_width(360.0);
                                match state.screen {
                                    AuthScreen::Login => show_login(ui, state, base_url),
                                    AuthScreen::Register => show_register(ui, state, base_url),
                                    AuthScreen::ForgotEmail => show_forgot_email(ui, state, base_url),
                                    AuthScreen::ForgotOtp => show_forgot_otp(ui, state, base_url),
                                    AuthScreen::ForgotNewPassword => show_forgot_newpw(ui, state, base_url),
                                }
                            });
                        },
                    );
                });
            });
        });

    if *state.loading.lock().unwrap() {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    None
}

/// Password input — eye icon overlay BÊN TRONG input, canh phải 10px, giữa dọc, KHÔNG bg
fn password_field(ui: &mut egui::Ui, value: &mut String, show: &mut bool) -> egui::Response {
    let total_w = ui.available_width();
    let h = 28.0;

    // Input full width (text không đụng icon vì text sẽ wrap/cut)
    let resp = ui.add_sized([total_w, h],
        egui::TextEdit::singleline(value).password(!*show));

    // Overlay icon: canh phải 10px từ mép phải input, centered dọc
    let icon_size = 18.0;
    let icon_rect = egui::Rect::from_min_size(
        egui::pos2(
            resp.rect.max.x - icon_size - 10.0,
            resp.rect.center().y - icon_size / 2.0,
        ),
        egui::vec2(icon_size, icon_size),
    );

    let icon = if *show { "🙈" } else { "👁" };
    let btn_resp = ui.allocate_rect(icon_rect, egui::Sense::click());
    if ui.is_rect_visible(icon_rect) {
        let color = if btn_resp.hovered() {
            Color32::from_rgb(220, 230, 245)
        } else {
            Color32::from_rgb(150, 165, 190)
        };
        ui.painter().text(
            icon_rect.center(),
            egui::Align2::CENTER_CENTER,
            icon,
            egui::FontId::proportional(14.0),
            color,
        );
    }
    if btn_resp.clicked() {
        *show = !*show;
    }
    if btn_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    resp
}

fn show_error(ui: &mut egui::Ui, state: &AuthState) {
    if let Some(err) = state.error.lock().unwrap().as_ref() {
        ui.add_space(4.0);
        ui.colored_label(Color32::from_rgb(220, 80, 80), format!("⚠ {}", err));
    }
    if let Some(msg) = state.success.lock().unwrap().as_ref() {
        ui.add_space(4.0);
        ui.colored_label(Color32::from_rgb(70, 170, 100), format!("✓ {}", msg));
    }
}

fn is_loading(state: &AuthState) -> bool {
    *state.loading.lock().unwrap()
}

// ───────────────── LOGIN ─────────────────

fn show_login(ui: &mut egui::Ui, state: &mut AuthState, base_url: &str) {
    // Enter trên TOÀN BỘ form (không cần focus input)
    let enter_pressed = ui.ctx().input(|i| i.key_pressed(egui::Key::Enter));
    let mut submit = false;

    ui.vertical(|ui| {
        ui.label(RichText::new("Tên đăng nhập").size(12.0).color(Color32::from_rgb(170, 185, 210)));
        ui.add_sized([ui.available_width(), 28.0],
            egui::TextEdit::singleline(&mut state.login_username));
        ui.add_space(10.0);

        ui.label(RichText::new("Mật khẩu").size(12.0).color(Color32::from_rgb(170, 185, 210)));
        password_field(ui, &mut state.login_password, &mut state.show_login_password);
        ui.add_space(14.0);

        let loading = is_loading(state);
        ui.add_enabled_ui(!loading, |ui| {
            if ui.add_sized([ui.available_width(), 36.0], egui::Button::new(
                RichText::new(if loading { "⏳ Đang đăng nhập..." } else { "ĐĂNG NHẬP" })
                    .size(13.0).color(Color32::WHITE).strong()
            ).fill(Color32::from_rgb(65, 130, 220)).rounding(6.0)).clicked() {
                submit = true;
            }
        });

        // Enter global: chỉ fire khi không có input nào đang xử lý Enter (tránh double)
        if enter_pressed && !loading && !state.login_username.trim().is_empty() {
            submit = true;
        }

        if submit && !loading { do_login(state, base_url); }

        ui.add_space(14.0);
        ui.horizontal(|ui| {
            if ui.link(RichText::new("Đăng ký tài khoản").size(12.0)
                .color(Color32::from_rgb(130, 170, 230))).clicked() {
                state.screen = AuthScreen::Register; state.reset_messages();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.link(RichText::new("Quên mật khẩu?").size(12.0)
                    .color(Color32::from_rgb(130, 170, 230))).clicked() {
                    state.screen = AuthScreen::ForgotEmail; state.reset_messages();
                }
            });
        });

        show_error(ui, state);
    });
}

fn do_login(state: &AuthState, base_url: &str) {
    if state.login_username.trim().is_empty() || state.login_password.is_empty() {
        *state.error.lock().unwrap() = Some("Vui lòng nhập đầy đủ".into());
        return;
    }
    *state.loading.lock().unwrap() = true;
    *state.error.lock().unwrap() = None;

    let username = state.login_username.trim().to_string();
    let password = state.login_password.clone();
    let base_url = base_url.to_string();
    let loading = state.loading.clone();
    let error = state.error.clone();
    let result = state.auth_result.clone();

    thread::spawn(move || {
        let client = match AuthClient::new(&base_url) {
            Ok(c) => c,
            Err(e) => { *error.lock().unwrap() = Some(format!("Init client lỗi: {}", e)); *loading.lock().unwrap() = false; return; }
        };
        match client.login(&username, &password) {
            Ok(data) => {
                let _ = crate::auth::save_auth(&data);
                *result.lock().unwrap() = Some(data);
            }
            Err(e) => {
                let msg = e.to_string();
                // Normalize common auth errors
                let friendly = if msg.contains("Sai tên đăng nhập") || msg.contains("Tài khoản")
                    || msg.contains("401") || msg.contains("Unauthorized")
                { "Tài khoản không hợp lệ".to_string() } else { msg };
                *error.lock().unwrap() = Some(friendly);
            }
        }
        *loading.lock().unwrap() = false;
    });
}

// ───────────────── REGISTER ─────────────────

fn show_register(ui: &mut egui::Ui, state: &mut AuthState, base_url: &str) {
    let enter_pressed = ui.ctx().input(|i| i.key_pressed(egui::Key::Enter));
    let mut submit = false;
    ui.vertical(|ui| {
        let lbl = |ui: &mut egui::Ui, t: &str| {
            ui.label(RichText::new(t).size(12.0).color(Color32::from_rgb(170, 185, 210)));
        };

        lbl(ui, "Tên đăng nhập");
        ui.add_sized([ui.available_width(), 28.0], egui::TextEdit::singleline(&mut state.reg_username));
        ui.add_space(8.0);

        lbl(ui, "Họ tên");
        ui.add_sized([ui.available_width(), 28.0], egui::TextEdit::singleline(&mut state.reg_full_name));
        ui.add_space(8.0);

        lbl(ui, "Email");
        ui.add_sized([ui.available_width(), 28.0], egui::TextEdit::singleline(&mut state.reg_email));
        ui.add_space(8.0);

        lbl(ui, "Mật khẩu");
        password_field(ui, &mut state.reg_password, &mut state.show_reg_password);
        ui.label(RichText::new("≥ 6 ký tự • hoa + thường + số + ký tự đặc biệt")
            .size(10.5).color(Color32::from_rgb(130, 140, 160)));
        ui.add_space(8.0);

        lbl(ui, "Xác nhận mật khẩu");
        password_field(ui, &mut state.reg_confirm_pw, &mut state.show_reg_password);
        ui.add_space(14.0);

        let loading = is_loading(state);
        ui.add_enabled_ui(!loading, |ui| {
            if ui.add_sized([ui.available_width(), 36.0], egui::Button::new(
                RichText::new(if loading { "⏳ Đang đăng ký..." } else { "ĐĂNG KÝ" })
                    .size(13.0).color(Color32::WHITE).strong()
            ).fill(Color32::from_rgb(70, 170, 100)).rounding(6.0)).clicked() {
                submit = true;
            }
        });

        if enter_pressed && !loading && !state.reg_username.trim().is_empty() {
            submit = true;
        }
        if submit && !loading { do_register(state, base_url); }

        ui.add_space(12.0);
        if ui.link(RichText::new("← Quay về đăng nhập").size(12.0)
            .color(Color32::from_rgb(130, 170, 230))).clicked() {
            state.screen = AuthScreen::Login; state.reset_messages();
        }

        show_error(ui, state);
    });
}

fn do_register(state: &AuthState, base_url: &str) {
    let username = state.reg_username.trim().to_string();
    let full_name = clean_full_name(&state.reg_full_name);
    let email = state.reg_email.trim().to_string();
    let password = state.reg_password.clone();
    let confirm = state.reg_confirm_pw.clone();

    if username.is_empty() { *state.error.lock().unwrap() = Some("Thiếu tên đăng nhập".into()); return; }
    if full_name.is_empty() { *state.error.lock().unwrap() = Some("Thiếu họ tên".into()); return; }
    if email.is_empty() || !email.contains('@') { *state.error.lock().unwrap() = Some("Email không hợp lệ".into()); return; }
    if password != confirm { *state.error.lock().unwrap() = Some("Mật khẩu xác nhận không khớp".into()); return; }
    if let Some(err) = validate_password(&password) { *state.error.lock().unwrap() = Some(err); return; }

    *state.loading.lock().unwrap() = true;
    *state.error.lock().unwrap() = None;

    let base_url = base_url.to_string();
    let loading = state.loading.clone();
    let error = state.error.clone();
    let result = state.auth_result.clone();

    thread::spawn(move || {
        let client = match AuthClient::new(&base_url) {
            Ok(c) => c,
            Err(e) => { *error.lock().unwrap() = Some(format!("Init client lỗi: {}", e)); *loading.lock().unwrap() = false; return; }
        };
        match client.register(&username, &password, &full_name, &email) {
            Ok(data) => {
                let _ = crate::auth::save_auth(&data);
                *result.lock().unwrap() = Some(data);
            }
            Err(e) => {
                *error.lock().unwrap() = Some(e.to_string());
            }
        }
        *loading.lock().unwrap() = false;
    });
}

// ───────────────── FORGOT: Step 1 (send OTP) ─────────────────

fn show_forgot_email(ui: &mut egui::Ui, state: &mut AuthState, base_url: &str) {
    ui.group(|ui| {
        ui.set_min_width(400.0);
        ui.vertical(|ui| {
            ui.heading("Quên mật khẩu");
            ui.add_space(6.0);
            ui.label("Nhập tên đăng nhập, hệ thống sẽ gửi OTP về email đã đăng ký");
            ui.add_space(12.0);

            ui.label("Tên đăng nhập");
            ui.text_edit_singleline(&mut state.forgot_username);
            ui.add_space(10.0);

            let loading = is_loading(state);
            ui.horizontal(|ui| {
                ui.add_enabled_ui(!loading, |ui| {
                    if ui.add_sized([180.0, 32.0], egui::Button::new(
                        RichText::new(if loading { "⏳ Đang gửi..." } else { "Gửi OTP" }).size(14.0)
                            .color(Color32::WHITE)
                    ).fill(Color32::from_rgb(230, 150, 70))).clicked() {
                        do_send_otp(state, base_url);
                    }
                });
                if ui.link("← Về đăng nhập").clicked() {
                    state.screen = AuthScreen::Login; state.reset_messages();
                }
            });

            show_error(ui, state);
        });
    });
}

fn do_send_otp(state: &AuthState, base_url: &str) {
    let username = state.forgot_username.trim().to_string();
    if username.is_empty() { *state.error.lock().unwrap() = Some("Thiếu tên đăng nhập".into()); return; }
    *state.loading.lock().unwrap() = true;
    *state.error.lock().unwrap() = None;

    let base_url = base_url.to_string();
    let loading = state.loading.clone();
    let error = state.error.clone();
    let success = state.success.clone();
    let move_next = state.move_next.clone();

    thread::spawn(move || {
        let client = AuthClient::new(&base_url).ok();
        if let Some(c) = client {
            match c.forgot_password(&username) {
                Ok(msg) => {
                    *success.lock().unwrap() = Some(msg);
                    *move_next.lock().unwrap() = Some(AuthScreen::ForgotOtp);
                }
                Err(e) => { *error.lock().unwrap() = Some(e.to_string()); }
            }
        }
        *loading.lock().unwrap() = false;
    });
}

// ───────────────── FORGOT: Step 2 (verify OTP) ─────────────────

fn show_forgot_otp(ui: &mut egui::Ui, state: &mut AuthState, base_url: &str) {
    ui.group(|ui| {
        ui.set_min_width(400.0);
        ui.vertical(|ui| {
            ui.heading("Xác nhận OTP");
            ui.add_space(6.0);
            ui.label(format!("Nhập OTP đã gửi cho tài khoản {}", state.forgot_username));
            ui.add_space(12.0);

            ui.label("Mã OTP (6 số)");
            ui.text_edit_singleline(&mut state.forgot_otp);
            ui.add_space(10.0);

            let loading = is_loading(state);
            ui.horizontal(|ui| {
                ui.add_enabled_ui(!loading, |ui| {
                    if ui.add_sized([180.0, 32.0], egui::Button::new(
                        RichText::new(if loading { "⏳ Đang xác nhận..." } else { "Xác nhận" }).size(14.0)
                            .color(Color32::WHITE)
                    ).fill(Color32::from_rgb(70, 130, 180))).clicked() {
                        do_verify_otp(state, base_url);
                    }
                });
                if ui.link("Gửi lại OTP").clicked() {
                    state.screen = AuthScreen::ForgotEmail; state.reset_messages();
                }
            });

            show_error(ui, state);
        });
    });
}

fn do_verify_otp(state: &AuthState, base_url: &str) {
    let username = state.forgot_username.trim().to_string();
    let otp = state.forgot_otp.trim().to_string();
    if otp.len() != 6 || !otp.chars().all(|c| c.is_ascii_digit()) {
        *state.error.lock().unwrap() = Some("OTP phải là 6 chữ số".into()); return;
    }
    *state.loading.lock().unwrap() = true;
    *state.error.lock().unwrap() = None;

    let base_url = base_url.to_string();
    let loading = state.loading.clone();
    let error = state.error.clone();
    let move_next = state.move_next.clone();
    let reset_token_arc = state.reset_token.clone();

    thread::spawn(move || {
        let client = AuthClient::new(&base_url).ok();
        if let Some(c) = client {
            match c.verify_otp(&username, &otp) {
                Ok(token) => {
                    *reset_token_arc.lock().unwrap() = Some(token);
                    *move_next.lock().unwrap() = Some(AuthScreen::ForgotNewPassword);
                }
                Err(e) => { *error.lock().unwrap() = Some(e.to_string()); }
            }
        }
        *loading.lock().unwrap() = false;
    });
}

// ───────────────── FORGOT: Step 3 (new password) ─────────────────

fn show_forgot_newpw(ui: &mut egui::Ui, state: &mut AuthState, base_url: &str) {
    let enter_pressed = ui.ctx().input(|i| i.key_pressed(egui::Key::Enter));
    let mut submit = false;
    ui.vertical(|ui| {
        let lbl = |ui: &mut egui::Ui, t: &str| {
            ui.label(RichText::new(t).size(12.0).color(Color32::from_rgb(170, 185, 210)));
        };

        lbl(ui, "Mật khẩu mới");
        password_field(ui, &mut state.forgot_new_password, &mut state.show_forgot_password);
        ui.label(RichText::new("≥ 6 ký tự • hoa + thường + số + ký tự đặc biệt")
            .size(10.5).color(Color32::from_rgb(130, 140, 160)));
        ui.add_space(8.0);

        lbl(ui, "Xác nhận mật khẩu");
        password_field(ui, &mut state.forgot_confirm_password, &mut state.show_forgot_confirm);
        ui.add_space(14.0);

        let loading = is_loading(state);
        ui.add_enabled_ui(!loading, |ui| {
            if ui.add_sized([ui.available_width(), 36.0], egui::Button::new(
                RichText::new(if loading { "⏳ Đang lưu..." } else { "LƯU MẬT KHẨU MỚI" })
                    .size(13.0).color(Color32::WHITE).strong()
            ).fill(Color32::from_rgb(70, 170, 100)).rounding(6.0)).clicked() {
                submit = true;
            }
        });

        if enter_pressed && !loading && !state.forgot_new_password.is_empty() {
            submit = true;
        }
        if submit && !loading { do_reset_password(state, base_url); }

        show_error(ui, state);
    });
}

fn do_reset_password(state: &AuthState, base_url: &str) {
    let new_pw = state.forgot_new_password.clone();
    let confirm = state.forgot_confirm_password.clone();
    let token = match state.reset_token.lock().unwrap().clone() {
        Some(t) => t,
        None => { *state.error.lock().unwrap() = Some("Thiếu reset_token, làm lại từ đầu".into()); return; }
    };
    if new_pw != confirm { *state.error.lock().unwrap() = Some("Mật khẩu xác nhận không khớp".into()); return; }
    if let Some(err) = validate_password(&new_pw) { *state.error.lock().unwrap() = Some(err); return; }

    *state.loading.lock().unwrap() = true;
    *state.error.lock().unwrap() = None;

    let base_url = base_url.to_string();
    let loading = state.loading.clone();
    let error = state.error.clone();
    let success = state.success.clone();
    let move_next = state.move_next.clone();
    let reset_token_arc = state.reset_token.clone();

    thread::spawn(move || {
        let client = AuthClient::new(&base_url).ok();
        if let Some(c) = client {
            match c.reset_password(&token, &new_pw) {
                Ok(_) => {
                    *success.lock().unwrap() = Some("Đổi mật khẩu thành công. Vui lòng đăng nhập.".into());
                    *reset_token_arc.lock().unwrap() = None;
                    *move_next.lock().unwrap() = Some(AuthScreen::Login);
                }
                Err(e) => { *error.lock().unwrap() = Some(e.to_string()); }
            }
        }
        *loading.lock().unwrap() = false;
    });
}
