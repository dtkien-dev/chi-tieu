mod app;
mod scan;

use std::error::Error;

use tokio::net::TcpListener;

// Chỉ máy này truy cập được. Chưa có đăng nhập nên đừng đổi thành 0.0.0.0.
const ADDRESS: &str = "127.0.0.1:3001";

// Luôn nằm trong folder dự án, dù chạy lệnh từ đâu.
const DATABASE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/chi-tieu.db");

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let app = app::router(app::open(DATABASE).await?);
    let listener = TcpListener::bind(ADDRESS)
        .await
        .map_err(|error| format!("Không mở được {ADDRESS}, có thể đang chạy sẵn: {error}"))?;
    println!("Mở http://{ADDRESS} trên trình duyệt. Nhấn Ctrl+C để dừng.");
    println!("Dữ liệu: {DATABASE}");
    axum::serve(listener, app).await?;
    Ok(())
}
