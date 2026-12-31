//! Tự chạy khi đăng nhập macOS, bằng LaunchAgent của riêng người dùng này.

use std::fs;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};
use std::thread::sleep;
use std::time::Duration;

use crate::{ADDRESS, NAME, Result, is_our_page};

const LOG_LIMIT: u64 = 1_000_000;

fn launchctl(arguments: &[&str]) -> Result<Output> {
    Ok(Command::new("/bin/launchctl").args(arguments).output()?)
}

/// Phiên đăng nhập của người dùng này, dạng `gui/501`.
fn session() -> Result<String> {
    if !cfg!(target_os = "macos") {
        return Err("Tự chạy khi mở máy chỉ dùng được trên macOS.".into());
    }
    let id = Command::new("/usr/bin/id").arg("-u").output()?.stdout;
    Ok(format!("gui/{}", String::from_utf8(id)?.trim()))
}

/// Dừng bản tự chạy nếu có, và chờ nó dừng hẳn.
fn stop(session: &str) -> Result<()> {
    let service = format!("{session}/{NAME}");
    let stopped = launchctl(&["bootout", &service])?;
    for _ in 0..40 {
        if !launchctl(&["print", &service])?.status.success() {
            return Ok(());
        }
        sleep(Duration::from_millis(250));
    }
    Err(format!(
        "Không dừng được bản tự chạy: {}",
        String::from_utf8_lossy(&stopped.stderr)
    )
    .into())
}

/// Chép chương trình đang chạy ra folder riêng rồi cho macOS tự chạy bản đó. Chạy lại là cập nhật.
pub fn turn_on(home: &Path, folder: &Path) -> Result<()> {
    let session = session()?;
    fs::create_dir_all(folder)?;
    let program = folder.join(NAME);
    let new = folder.join("ban-moi.tmp");
    fs::copy(std::env::current_exe()?, &new)?;
    let agents = home.join("Library/LaunchAgents");
    fs::create_dir_all(&agents)?;
    let agent = agents.join(format!("{NAME}.plist"));

    stop(&session)?;
    // Đổi tên chứ không ghi đè: macOS giết chương trình nào có file bị ghi đè.
    fs::rename(new, &program)?;
    fs::write(&agent, plist(&program, &folder.join("log.txt")))?;
    let busy = TcpListener::bind(ADDRESS).is_err();
    let started = launchctl(&["bootstrap", &session, &agent.to_string_lossy()])?;
    if !started.status.success() {
        return Err(format!(
            "Không bật được tự chạy: {}",
            String::from_utf8_lossy(&started.stderr)
        )
        .into());
    }
    if busy {
        println!("Đã bật tự chạy, nhưng {ADDRESS} đang có chương trình khác dùng.");
        println!("Nếu đó là trang này chạy trong Terminal thì qua đó nhấn Ctrl+C.");
        println!("Trong vòng một phút sau, bản tự chạy sẽ thay thế.");
        return Ok(());
    }
    for _ in 0..40 {
        if is_our_page() {
            println!("Đã bật. Trang tự chạy mỗi khi bạn đăng nhập vào máy: http://{ADDRESS}");
            return Ok(());
        }
        sleep(Duration::from_millis(250));
    }
    Err(format!(
        "Đã bật nhưng trang chưa chạy được. Xem lý do trong {}",
        folder.join("log.txt").display()
    )
    .into())
}

pub fn turn_off(home: &Path, folder: &Path) -> Result<()> {
    stop(&session()?)?;
    for file in [
        home.join(format!("Library/LaunchAgents/{NAME}.plist")),
        folder.join(NAME),
        folder.join("log.txt"),
    ] {
        if file.exists() {
            fs::remove_file(file)?;
        }
    }
    println!("Đã tắt tự chạy. Dữ liệu và các bản sao lưu vẫn còn nguyên.");
    Ok(())
}

fn plist(program: &Path, log: &Path) -> String {
    let text = |path: &Path| {
        let path = path.to_string_lossy();
        path.replace('&', "&amp;").replace('<', "&lt;")
    };
    let (program, log) = (text(program), text(log));
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{NAME}</string>
  <key>ProgramArguments</key><array><string>{program}</string><string>tu-chay</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>StandardOutPath</key><string>{log}</string>
  <key>StandardErrorPath</key><string>{log}</string>
</dict>
</plist>
"#
    )
}

/// Xóa log khi quá lớn, để không phình mãi.
pub async fn keep_log_small(folder: &Path) {
    let log = folder.join("log.txt");
    loop {
        if fs::metadata(&log).is_ok_and(|log| log.len() > LOG_LIMIT) {
            let _ = fs::File::create(&log);
        }
        tokio::time::sleep(Duration::from_secs(3600)).await;
    }
}
