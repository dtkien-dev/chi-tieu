mod app;

use std::error::Error;

use tokio::net::TcpListener;

// Chỉ máy này truy cập được. Chưa có đăng nhập nên đừng đổi thành 0.0.0.0.
const ADDRESS: &str = "127.0.0.1:3001";

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let app = app::router(app::open("chi-tieu.db").await?);
    let listener = TcpListener::bind(ADDRESS)
        .await
        .map_err(|error| format!("Không mở được {ADDRESS}, có thể đang chạy sẵn: {error}"))?;
    println!("Mở http://{ADDRESS} trên trình duyệt. Nhấn Ctrl+C để dừng.");
    axum::serve(listener, app).await?;
    Ok(())
}
