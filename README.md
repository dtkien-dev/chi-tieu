# Chi tiêu

Trang web nhỏ chạy trên máy của bạn: ghi khoản chi hằng ngày, điền sẵn từ ảnh giao dịch hoặc hóa đơn, xem tổng theo tháng và theo loại, so với tháng trước, xem biểu đồ chi theo ngày, đặt mức chi tối đa, tự ghi khoản lặp lại hằng tháng và tải file Excel.

Đây là dự án học Rust: web với `axum`, database SQLite, kiểm tra dữ liệu nhập và test HTTP.

## Dùng thử

Đã thử với Rust 1.101 trên macOS.

```sh
cargo run
```

Mở http://127.0.0.1:3001 trên trình duyệt. Nhấn Ctrl+C trong Terminal để dừng.

Dữ liệu nằm trong file `chi-tieu.db` ở folder dự án, dù chạy lệnh từ đâu.

## Tự chạy khi mở máy

Chỉ dùng được trên macOS, không cần mật khẩu quản trị. Mở Terminal ở folder dự án rồi chạy:

| Muốn | Lệnh |
|---|---|
| Bật | `cargo run -- bat` |
| Tắt | `cargo run -- tat` |
| Cập nhật sau khi code đổi | `git pull` rồi `cargo run -- bat` |

- Bật xong thì trang tự chạy mỗi khi bạn đăng nhập vào máy, không cần mở Terminal. Trang bị dừng do lỗi thì tự chạy lại.
- Chạy lại lệnh bật hay tắt nhiều lần cũng không sao. Tắt không đụng tới dữ liệu và bản sao lưu.
- Trang đang chạy trong Terminal thì nhấn Ctrl+C ở đó, trong vòng một phút bản tự chạy sẽ thay thế.
- Bản tự chạy là một bản chép riêng, nên sửa code chưa ảnh hưởng tới nó cho tới khi cập nhật.
- Chuyển folder dự án sang chỗ khác thì chạy lại lệnh bật. Đừng đặt dự án trong Desktop, Documents hay Downloads, vì macOS có thể chặn chương trình tự chạy đọc các folder này.
- Khi có trục trặc, xem `~/Library/Application Support/chi-tieu/log.txt`.

## Sao lưu và khôi phục

Trang tự sao lưu khi khởi động và trong vòng một phút sau mỗi thay đổi. Dòng nhỏ dưới tiêu đề trang cho biết lần gần nhất, và báo ⚠️ nếu không sao lưu được.

Muốn lấy lại dữ liệu cũ, mở Terminal ở folder dự án, chạy lệnh sau rồi nhập số của bản muốn lấy:

```sh
cargo run -- khoi-phuc
```

- Không cần tắt trang, chỉ cần tải lại trang sau khi xong.
- Khôi phục thay toàn bộ dữ liệu, nhưng dữ liệu đang có được sao lưu trước. Chọn nhầm thì chạy lại lệnh và chọn bản ghi "dữ liệu ngay trước lần khôi phục".
- Bản sao nằm trong `~/Library/Application Support/chi-tieu/sao-luu`, ngoài folder dự án, chỉ tài khoản của bạn đọc được và không được gửi đi đâu.
- Giữ bản sao của 30 ngày có thay đổi gần nhất. Bản có nhiều mục nhất luôn được giữ. Dữ liệu trống thì không sao lưu, để không đẩy mất bản tốt.
- Bản sao nằm cùng ổ đĩa với dữ liệu, nên hỏng ổ hoặc mất máy thì mất cả hai. Muốn chắc hơn, thỉnh thoảng chép folder này ra USB.

## Quy tắc

- Tiền là số nguyên, đơn vị đồng, từ 1 đồng đến 100 tỷ đồng mỗi khoản.
- Ô số tiền nhận `45000`, `45.000` hoặc `45,000`. Không nhận `45k` hay `45.5`, để không ghi nhầm số tiền.
- Ngày không có thật như 30/2 bị từ chối.
- Nhập nhầm thì bấm Sửa. Xóa nhầm thì bấm Hoàn tác ngay, nút mất khi có thông báo khác hoặc tải lại trang.
- Chọn, kéo thả hoặc dán ảnh JPG, PNG, HEIC (tối đa 20 MB) thì trang điền sẵn số tiền, ngày, loại và ghi chú, không tự ghi. Đọc không chắc thì để trống và cho chọn trong các số tiền thấy được. Tiền nhận vào và giao dịch không thành công thì không điền.
- Ảnh được đọc bằng Vision có sẵn trong macOS, ngay trong bộ nhớ: không gửi đi đâu, không lưu ảnh hay chữ đọc được. Trên hệ điều hành khác, trang vẫn chạy nhưng không đọc được ảnh.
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
| `POST /scan`, nội dung là file ảnh | `200` và `{"amount", "date", "category", "note", "amounts", "refused"}`, mục không chắc là `null`. `400` nếu không đọc được, `413` nếu quá 20 MB |
| `PUT /limit` với `{"amount"}` | `204`. `null` để bỏ mức |
| `GET /export?month=2026-12` | File `.xlsx` của tháng đó |
| `GET /backup` | `200` và một dòng chữ về lần sao lưu gần nhất |
| `GET /recurring` | `200` và danh sách `{"id", "day", "category", "amount", "note", "next"}`, `next` là ngày ghi tiếp theo |
| `POST /recurring` với `{"day", "category", "amount", "note"}` | `201`, hoặc `400` nếu dữ liệu sai |
| `PUT /recurring/{id}`, nội dung như `POST` | `204`, `400` nếu dữ liệu sai, `404` nếu không có |
| `DELETE /recurring/{id}` | `204`, hoặc `404` nếu không có |

## Giới hạn

Server chỉ nhận kết nối từ chính máy này và chưa có đăng nhập. File dữ liệu không được mã hóa. Chưa đồng bộ điện thoại.

## Test

`cargo test`
