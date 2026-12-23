# NEXT STEPS — Automation phần mềm ECUS (giai đoạn 2)

File này ghi lại **mọi thông tin cần thu thập và quyết định** trước khi bắt đầu
code phần thao tác thực tế trên phần mềm khách hàng (thay thế block MOCK
trong `src/worker.rs`).

---

## 1. Xác định phần mềm đích (QUAN TRỌNG NHẤT)

Cần biết chính xác để chọn đúng automation library và backend:

- [ ] **Tên app** (chính xác): ECUS5VNACCS? FPT.VNACCS? Khác?
- [ ] **Phiên bản** của app
- [ ] **Hãng phát hành**: Thái Sơn / FPT / VNACCS gov / khác?
- [ ] **Tải/cài ở đâu** — link cài để mình có thể research
- [ ] **Chạy trên user bình thường hay cần admin**?
- [ ] **Có cần đăng nhập không**? (nếu có → thêm xử lý login hoặc skip nếu đã nhớ)
- [ ] **Có token / chữ ký số** cần cắm USB không?

### Chụp ảnh gửi mình
- [ ] Giao diện chính khi mở app
- [ ] Menu bar / toolbar / sidebar
- [ ] Màn hình list tờ khai
- [ ] Form tạo mới tờ khai (các tab nếu có nhiều tab)

---

## 2. Inspect UI của app

### Tool cần cài
- **Accessibility Insights for Windows**: https://accessibilityinsights.io/downloads/

### Các control cần gửi properties (Name / AutomationId / ControlType / ClassName)

#### Cửa sổ chính
- [ ] Main window
- [ ] Menu items để mở "Tạo tờ khai nhập khẩu" (có bao nhiêu cấp menu?)
- [ ] Toolbar button "Tạo mới" (nếu có)

#### Form tổng quát (phần đầu tờ khai)
- [ ] Textbox: **Số tờ khai** (nếu có — thường auto-generate)
- [ ] Combobox / Textbox: **Mã loại hình** (E11, A11, B11...)
- [ ] Combobox: **Mã phân loại kiểm tra** (1, 2, 3...)
- [ ] Textbox / Combobox: **Cơ quan Hải quan** (HQCKCDNA...)
- [ ] Textbox: **Mã bộ phận xử lý**
- [ ] DateTime: **Ngày đăng ký** (nếu không auto)

#### Phần Người xuất/nhập khẩu
- [ ] Textbox: **Mã người NK**
- [ ] Textbox: **Tên người NK**
- [ ] Textbox: **Địa chỉ người NK**
- [ ] Textbox: **Mã người XK** (nếu có)
- [ ] Textbox: **Tên người XK**
- [ ] Textbox: **Địa chỉ người XK**
- [ ] Combobox: **Mã nước XK**

#### Phần Vận chuyển / Chứng từ
- [ ] Textbox: **Số vận đơn**
- [ ] Textbox: **Địa điểm lưu kho**
- [ ] Textbox: **Địa điểm dỡ hàng** / **Địa điểm xếp hàng**
- [ ] Textbox: **Phương tiện vận chuyển**
- [ ] DateTime: **Ngày hàng đến**
- [ ] Textbox: **Số hóa đơn**
- [ ] DateTime: **Ngày phát hành hóa đơn**
- [ ] Combobox: **Phương thức thanh toán**
- [ ] Number: **Tổng trị giá hóa đơn**
- [ ] Combobox: **Loại tiền**
- [ ] Number: **Tỷ giá**

#### Phần Hàng hóa
**QUAN TRỌNG**: hỏi rõ app xử lý hàng hóa thế nào:
- [ ] Nhập inline trong 1 grid/table (click vào row, điền)?
- [ ] Mở dialog "Thêm hàng" cho mỗi mặt hàng?
- [ ] Có nút "+ Thêm hàng" không? AutomationId?
- [ ] Trường cho mỗi hàng:
  - Textbox: **Mã HS**
  - Textarea: **Mô tả hàng hóa**
  - Number: **Số lượng (1)** + Combobox đơn vị (1)
  - Number: **Số lượng (2)** + Combobox đơn vị (2)
  - Number: **Trị giá hóa đơn**
  - Number: **Đơn giá hóa đơn**
  - Combobox: **Nước xuất xứ**
  - Number: **Thuế suất NK**
  - ... (các thuế/thu khác)

#### Nút hành động
- [ ] Button: **Lưu nháp** (quan trọng nhất — là đích cuối cùng mỗi TK)
- [ ] Button: **Khai báo** (nếu có, nhưng KHÔNG NHẤN vì chỉ lưu nháp thôi)
- [ ] Button: **Huỷ** / **Đóng** (để handle khi fail)

#### Dialog có thể xuất hiện
- [ ] Dialog xác nhận "Lưu thành công" — có OK button không?
- [ ] Dialog cảnh báo / lỗi validation của app
- [ ] Dialog hỏi "Bạn có muốn khai báo luôn không?"

---

## 3. Flow thao tác chi tiết

Vẽ thành sequence rõ ràng, VD:

```
1. Mở menu Tờ khai → Nhập khẩu → Tạo mới
2. Chờ form load (timeout: 3s)
3. Điền: Mã loại hình → Mã phân loại → Cơ quan HQ
4. Điền: Người NK (mã → enter để auto-fill tên?)
5. Điền: Người XK
6. Chuyển tab "Vận chuyển"
7. Điền: Số vận đơn → ...
8. Chuyển tab "Chứng từ"
9. Điền: Số hóa đơn → ...
10. Chuyển tab "Hàng hóa"
11. Với mỗi item 1..N:
     a. Click "Thêm hàng"
     b. Chờ dialog mở
     c. Điền các field
     d. Click "Lưu hàng"
     e. Chờ dialog đóng
12. Click "Lưu nháp"
13. Chờ dialog "Thành công" → Click OK
14. Form tự đóng? Hay phải đóng thủ công?
```

### Cần note:
- [ ] Giữa các bước có cần **delay** cố định không? (VD: sau click combobox cần chờ dropdown render)
- [ ] Có field nào **auto-fill** khi nhập field khác? (VD: nhập mã NK → tên tự điền)
- [ ] Có field nào phải **chọn từ dropdown** chứ không gõ tự do?
- [ ] Có field nào **validation realtime** (báo lỗi ngay khi rời focus)?
- [ ] Phím **Tab** có di chuyển đúng thứ tự giữa field không? (nếu có → có thể dùng Tab+Type thay vì click từng field)

---

## 4. Quyết định về strategy automation

### Option A: UI Automation API (pywinauto / uiautomation-rs)
- **Ưu**: ổn định, click theo AutomationId (không đụng tọa độ)
- **Yêu cầu**: Inspect phải thấy control tree đầy đủ, mỗi control có Name hoặc AutomationId
- **Nếu Inspect thấy toàn `Pane / Custom / rỗng`** → fallback Option B

### Option B: Image + Keyboard (OpenCV + SendInput)
- **Ưu**: chạy được với mọi app
- **Nhược**: dễ fail khi app đổi theme, scale, resolution
- **Cần**: chụp sẵn ảnh các button / field label làm template

### Option C: Keyboard-only (SendKeys)
- **Ưu**: cực đơn giản
- **Nhược**: chỉ dùng được nếu app có thứ tự Tab chuẩn

### Option D: Hybrid (phổ biến nhất)
- UI Automation cho đa số field
- Image matching cho những chỗ UIA không thấy
- Keyboard cho navigation nhanh

→ **Quyết định stack sau khi có kết quả Inspect**.

---

## 5. Data mapping (từ JSON tờ khai → Field trên app)

Cần tạo bảng mapping chính xác, VD:

| JSON field | UI field (AutomationId) | Loại input | Transform |
|---|---|---|---|
| `so_to_khai` | `txtSoToKhai` | textbox | plain string |
| `ma_loai_hinh` | `cboLoaiHinh` | combobox | select by value |
| `ma_phan_loai` | `cboPhanLoai` | combobox | select by value |
| `ten_cqhq` | `cboCoQuanHQ` | combobox | select by value |
| `ngay_dang_ky` | `dtpNgayDK` | date picker | parse "dd/MM/yyyy HH:mm:ss" → DateTime |
| `nguoi_nk_ma` | `txtMaNguoiNK` | textbox | plain, press Tab sau để auto-fill tên |
| `tong_tri_gia_hd` | `numTongTriGia` | number | format: no thousand sep |
| `ty_gia` | `numTyGia` | number | format: "25630" or "25.630"? |
| `items[].ma_hs` | row `i`, col `MaHS` | grid cell | ... |
| ... | | | |

→ Bảng này mình sẽ viết sau khi có kết quả Inspect.

---

## 6. Error handling & Edge cases

### Cần hỏi / test
- [ ] Nếu **điền sai format số** → app báo lỗi thế nào? Có popup? Có đổi màu border?
- [ ] Nếu **mã HS không tồn tại** → app xử lý thế nào?
- [ ] Nếu **đóng app giữa chừng** → form bị mất hay app giữ draft?
- [ ] Nếu đã có TK trùng số → app báo gì?
- [ ] Nếu mất mạng giữa chừng → app có treo không?

### Strategy xử lý fail
- [ ] Sau N giây không thấy response → timeout → đóng form → log error → sang TK tiếp
- [ ] Phím tắt để đóng dialog / huỷ form (Esc? Alt+F4?)
- [ ] Nếu app treo → kill process + restart app?

---

## 7. Checkpoint & Resume logic (đã có khung sẵn)

Hiện tại `src/worker.rs` đã có:
- `db.set_status(so_tk, Processing, current_step)` mỗi bước
- Pause/Stop → reset về Pending
- Crash recovery khi mở lại app

Cần quyết định thêm:
- [ ] Nếu fail giữa chừng khi điền hàng số 5 → có nên "resume từ hàng 5" không, hay bỏ hẳn TK, xóa form trên app, chạy lại từ đầu?
  - **Khuyên**: bỏ hẳn + chạy lại từ đầu. App ECUS thường không cho edit form sau khi save dở.
- [ ] Nếu dialog "lỗi" của app xuất hiện giữa chừng → tool có đóng dialog + retry không, hay báo lỗi cho user?

---

## 8. Chuẩn bị môi trường test

- [ ] **Account test** trên ECUS (nếu cần login) — không dùng account production
- [ ] **Danh sách HS Code** hợp lệ để test
- [ ] **Mã nước** hợp lệ
- [ ] **Backup DB của ECUS** trước khi chạy tool lần đầu
- [ ] **Chạy trên máy test** trước, KHÔNG phải máy production

---

## 9. Checklist trước khi gửi mình thông tin

Khi bạn thu thập xong mấy phần trên, gửi mình:

1. **Ảnh chụp giao diện app** (3-5 ảnh các màn hình quan trọng)
2. **Screenshot Accessibility Insights** cho 5-10 control đại diện (textbox, combobox, grid, button)
3. **Flow thao tác bằng chữ** (như section 3 ở trên)
4. **Danh sách edge case** bạn đã quan sát
5. **1 file JSON tờ khai mẫu** (có thể dùng data mock của tool hiện tại)

Có đủ 5 thứ đó → mình viết được code automation trong 1-2 session.

---

## 10. Phase roadmap

```
✅ Phase 1: UI framework (ĐÃ XONG)
   - Form, table, toolbar, hotkey
   - Pause/stop, crash recovery, filter, sort
   - Resource monitor, theme, overlay
   - Mock API + mock worker

⬜ Phase 2: Automation core (ĐANG CHUẨN BỊ)
   - Inspect UI của ECUS
   - Define data mapping
   - Viết wrapper uiautomation-rs cho ECUS
   - Unit test từng step riêng

⬜ Phase 3: Integration
   - Thay block MOCK trong src/worker.rs
   - Error handling thực tế
   - Retry logic

⬜ Phase 4: Real API
   - Thay mock_api.rs bằng HTTP client
   - Xử lý auth / rate limit

⬜ Phase 5: Production
   - Deploy lên máy nhân viên
   - Training & feedback
   - Tuning
```

---

**Note**: khi bạn sẵn sàng cho Phase 2, gửi mình checklist đã điền vào các `[ ]`
+ screenshots. Mình sẽ guide tiếp từng bước.
