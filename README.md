# Quản lý chi tiêu (CLI)

**Mục tiêu:** ghi lại khoản chi và xem tổng theo tháng từ dòng lệnh.

**Học được:** struct, enum, `Result`, đọc ghi file, dùng thư viện ngoài.

**Folder code:** `~/source-code/chi-tieu`

**Thư viện:** `csv`, để ghi chú có dấu phẩy hay xuống dòng vẫn đọc đúng.

## Cách dùng

```text
chi-tieu them 2026-12-25 an-uong 45000 "bún bò"
chi-tieu thang 2026-12
```

## Các bước

1. Tạo kiểu `KhoanChi`: ngày, nhóm, số tiền (`u64`, đơn vị đồng), ghi chú.
2. Lệnh `them`: kiểm tra ngày và số tiền, rồi ghi thêm một dòng vào file CSV.
3. Lệnh `thang`: đọc file, lọc theo tháng, cộng theo nhóm và in tổng.
4. Dòng CSV hỏng thì báo số dòng và dừng, không âm thầm bỏ qua.

## Kiểm tra

- Ngày sai (`2026-02-30`) và số tiền 0 bị từ chối, file không đổi.
- Ghi chú có dấu phẩy đọc lại vẫn đúng.
- Tổng theo nhóm cộng lại bằng tổng tháng.

**Chưa làm:** biểu đồ, ngân sách, đồng bộ điện thoại.
