# Chi tiêu

Trang web nhỏ chạy trên máy của bạn: ghi khoản chi hằng ngày, xem tổng theo tháng và theo loại, so với tháng trước, xem biểu đồ chi theo ngày, đặt mức chi tối đa, tự ghi khoản lặp lại hằng tháng và tải file Excel.

Đây là dự án học Rust: web với `axum`, database SQLite, kiểm tra dữ liệu nhập và test HTTP.

## Dùng thử

Đã thử với Rust 1.101 trên macOS.

```sh
cargo run
```

Mở http://127.0.0.1:3001 trên trình duyệt. Nhấn Ctrl+C trong Terminal để dừng.

Dữ liệu nằm trong file `chi-tieu.db` ở folder dự án, dù chạy lệnh từ đâu. Muốn sao lưu thì dừng server rồi chép file này.

## Quy tắc

- Tiền là số nguyên, đơn vị đồng, từ 1 đồng đến 100 tỷ đồng mỗi khoản.
- Ô số tiền nhận `45000`, `45.000` hoặc `45,000`. Không nhận `45k` hay `45.5`, để không ghi nhầm số tiền.
- Ngày không có thật như 30/2 bị từ chối.
- Nhập nhầm thì bấm Sửa. Xóa nhầm thì bấm Hoàn tác ngay, nút mất khi có thông báo khác hoặc tải lại trang.
- Tìm theo ghi chú không phân biệt hoa thường và dấu, nên "tien nha" ra "Tiền nhà", nhưng "chợ" cũng ra "cho".
- Mức chi tối đa dùng chung cho mọi tháng. Vượt mức thì trang báo, nhưng vẫn cho ghi tiếp.
- Khoản lặp lại được ghi khi mở trang, từ ngày đã khai trở đi. Server nghỉ thì lần mở sau ghi bù đủ, mỗi khoản mỗi tháng một lần. Tháng ngắn thì ghi vào ngày cuối tháng.
- Khai báo có ngày đã qua trong tháng này thì bắt đầu từ tháng sau, kể cả khi sửa. Sửa hay xóa khai báo không đổi các khoản đã ghi.

## API

| Yêu cầu | Kết quả |
|---|---|
| `GET /expenses?month=2026-12` | `200` và `{"total", "previous", "limit", "categories", "expenses"}`, `previous` là tổng tháng trước |
| `GET /search?text=tien%20nha` | `200` và `{"total", "expenses"}` của mọi tháng |
| `POST /expenses` với `{"date", "category", "amount", "note"}` | `201`, hoặc `400` nếu dữ liệu sai |
| `PUT /expenses/{id}`, nội dung như `POST` | `204`, `400` nếu dữ liệu sai, `404` nếu không có |
| `DELETE /expenses/{id}` | `204`, hoặc `404` nếu không có |
| `PUT /limit` với `{"amount"}` | `204`. `null` để bỏ mức |
| `GET /export?month=2026-12` | File `.xlsx` của tháng đó |
| `GET /recurring` | `200` và danh sách `{"id", "day", "category", "amount", "note", "next"}`, `next` là ngày ghi tiếp theo |
| `POST /recurring` với `{"day", "category", "amount", "note"}` | `201`, hoặc `400` nếu dữ liệu sai |
| `PUT /recurring/{id}`, nội dung như `POST` | `204`, `400` nếu dữ liệu sai, `404` nếu không có |
| `DELETE /recurring/{id}` | `204`, hoặc `404` nếu không có |

## Giới hạn

Server chỉ nhận kết nối từ chính máy này và chưa có đăng nhập. File dữ liệu không được mã hóa. Chưa đồng bộ điện thoại.

## Test

`cargo test`
