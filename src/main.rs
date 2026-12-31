mod app;
mod autostart;
mod backup;
mod scan;

use std::error::Error;
use std::io::{ErrorKind, Read, Write, stdin, stdout};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::time::sleep;

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

// Chỉ máy này truy cập được. Chưa có đăng nhập nên đừng đổi thành 0.0.0.0.
const ADDRESS: &str = "127.0.0.1:3001";

// Luôn nằm trong folder dự án, dù chạy lệnh từ đâu.
const DATABASE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/chi-tieu.db");

/// Tên LaunchAgent, và tên folder trong `~/Library/Application Support` chứa bản sao lưu.
const NAME: &str = "chi-tieu";

#[tokio::main]
async fn main() -> ExitCode {
    let command = std::env::args().nth(1);
    match run(command.as_deref()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(command: Option<&str>) -> Result<()> {
    let home = std::env::home_dir().ok_or("Không tìm thấy folder của người dùng.")?;
    let folder = home.join("Library/Application Support").join(NAME);
    let copies = folder.join("sao-luu");
    match command {
        None => serve(false, copies).await,
        Some("tu-chay") => {
            tokio::spawn(async move { autostart::keep_log_small(&folder).await });
            serve(true, copies).await
        }
        Some("bat") => autostart::turn_on(&home, &folder),
        Some("tat") => autostart::turn_off(&home, &folder),
        Some("khoi-phuc") => restore(&copies).await,
        Some(_) => Err("Các lệnh dùng được:
  cargo run                 chạy trang
  cargo run -- bat          bật tự chạy khi mở máy, hoặc cập nhật bản tự chạy
  cargo run -- tat          tắt tự chạy
  cargo run -- khoi-phuc    lấy lại dữ liệu từ bản sao lưu"
            .into()),
    }
}

/// `wait`: cổng bận thì chờ tới lượt thay vì thoát, để macOS không phải chạy lại liên tục.
async fn serve(wait: bool, copies: PathBuf) -> Result<()> {
    let mut waiting = false;
    let listener = loop {
        match TcpListener::bind(ADDRESS).await {
            Ok(listener) => break listener,
            Err(error) if error.kind() != ErrorKind::AddrInUse => {
                return Err(format!("Không mở được {ADDRESS}: {error}").into());
            }
            Err(_) if wait => {
                if !waiting {
                    println!("{ADDRESS} đang có chương trình khác dùng, chờ tới khi trống.");
                }
                waiting = true;
                sleep(Duration::from_secs(30)).await;
            }
            Err(_) if is_our_page() => {
                println!("Trang đang chạy sẵn rồi. Mở http://{ADDRESS} trên trình duyệt.");
                return Ok(());
            }
            Err(_) => {
                return Err(format!(
                    "{ADDRESS} đang có chương trình khác dùng. Hãy tắt chương trình đó rồi chạy lại."
                )
                .into());
            }
        }
    };
    let db = app::open(DATABASE)
        .await
        .map_err(|error| format!("Không mở được {DATABASE}: {error}"))?;
    println!("Mở http://{ADDRESS} trên trình duyệt. Nhấn Ctrl+C để dừng.");
    println!("Dữ liệu: {DATABASE}");
    println!("Bản sao lưu: {}", copies.display());
    let app = app::router(db.clone()).merge(backup::start(db, copies));
    axum::serve(listener, app).await?;
    Ok(())
}

/// Chương trình đang dùng cổng có phải là trang này không.
fn is_our_page() -> bool {
    let read = || -> std::io::Result<Vec<u8>> {
        let mut page = TcpStream::connect(ADDRESS)?;
        page.set_read_timeout(Some(Duration::from_secs(2)))?;
        page.write_all(b"GET / HTTP/1.0\r\n\r\n")?;
        let mut start = Vec::new();
        page.take(1000).read_to_end(&mut start)?;
        Ok(start)
    };
    read().is_ok_and(|start| String::from_utf8_lossy(&start).contains("<title>Chi tiêu</title>"))
}

async fn restore(folder: &Path) -> Result<()> {
    let copies = backup::list(folder).unwrap_or_default();
    if copies.is_empty() {
        return Err(format!("Chưa có bản sao lưu nào trong {}", folder.display()).into());
    }
    println!("Các bản sao lưu, mới nhất trước:");
    for (index, copy) in copies.iter().enumerate() {
        println!("{:>4}. {}", index + 1, copy.describe());
    }
    print!("Nhập số của bản muốn lấy lại, hoặc chỉ nhấn Enter để thôi: ");
    stdout().flush()?;
    let mut answer = String::new();
    stdin().read_line(&mut answer)?;
    if answer.trim().is_empty() {
        println!("Không thay đổi gì.");
        return Ok(());
    }
    let copy = answer
        .trim()
        .parse::<usize>()
        .ok()
        .and_then(|number| copies.get(number.checked_sub(1)?))
        .ok_or("Không có bản mang số này. Dữ liệu chưa thay đổi.")?;
    let restored = async {
        let db = app::open(DATABASE).await?;
        backup::restore(&db, folder, copy).await
    };
    restored.await.map_err(|error| {
        format!(
            "Không khôi phục được, dữ liệu chưa thay đổi: {error}
Nếu file dữ liệu bị hỏng: tắt trang, đổi tên file {DATABASE} thành chi-tieu-hong.db rồi chạy lại lệnh này."
        )
    })?;
    println!("Đã lấy lại bản {}.", copy.describe());
    println!(
        "Tải lại trang để xem. Chọn nhầm thì chạy lại lệnh này: dữ liệu vừa bị thay cũng nằm trong danh sách."
    );
    Ok(())
}
