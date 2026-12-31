//! Tự sao lưu database ra ngoài folder dự án và khôi phục từ bản sao.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::get;
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{ConnectOptions, Connection, SqliteConnection, SqlitePool};
use tokio::time::sleep;

use crate::Result;

/// Số ngày có thay đổi gần nhất được giữ bản sao.
const DAYS: usize = 30;

/// Số mục trong database: khoản chi, khoản lặp lại và mức chi.
const COUNT: &str = "SELECT (SELECT COUNT(*) FROM expenses) + (SELECT COUNT(*) FROM recurring)
                     + (SELECT COUNT(*) FROM spending_limit)";

/// Một bản sao, mọi thông tin nằm trong tên file: `chi-tieu_2026-12-31_14-05-09_120.db`.
#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    path: PathBuf,
    day: String,
    time: String,
    count: u64,
    /// Dữ liệu ngay trước một lần khôi phục, để quay lại nếu chọn nhầm.
    before_restore: bool,
}

impl Saved {
    /// `None` nếu file không phải do chức năng này tạo.
    fn parse(path: PathBuf) -> Option<Self> {
        let name = path.file_name()?.to_str()?;
        let name = name.strip_prefix("chi-tieu_")?.strip_suffix(".db")?;
        let normal = name.strip_suffix("_truoc-khoi-phuc");
        let [day, time, count] = normal.unwrap_or(name).split('_').collect::<Vec<_>>()[..] else {
            return None;
        };
        let shape = |text: &str| text.replace(|letter: char| letter.is_ascii_digit(), "0");
        if shape(day) != "0000-00-00" || shape(time) != "00-00-00" {
            return None;
        }
        Some(Self {
            day: day.to_string(),
            time: time.to_string(),
            count: count.parse().ok()?,
            before_restore: normal.is_some(),
            path,
        })
    }

    pub fn describe(&self) -> String {
        let note = if self.before_restore {
            " (dữ liệu ngay trước lần khôi phục)"
        } else {
            ""
        };
        format!("{}, {} mục{note}", when(&self.day, &self.time), self.count)
    }
}

fn when(day: &str, time: &str) -> String {
    let day: Vec<&str> = day.split('-').rev().collect();
    format!("{} ngày {}", time[..5].replace('-', ":"), day.join("/"))
}

/// Các bản sao, mới nhất trước.
pub fn list(folder: &Path) -> std::io::Result<Vec<Saved>> {
    let mut copies = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            copies.extend(Saved::parse(entry.path()));
        }
    }
    copies.sort_by(|a, b| b.path.cmp(&a.path));
    Ok(copies)
}

/// Các bản không cần giữ nữa. Bản nhiều mục nhất luôn được giữ, để database bị mất rồi ghi lại từ đầu
/// không đẩy hết bản tốt ra.
fn surplus(copies: &[Saved]) -> Vec<&Saved> {
    let mut days: Vec<&str> = copies.iter().map(|copy| copy.day.as_str()).collect();
    days.dedup();
    days.truncate(DAYS);
    let most = copies.iter().map(|copy| copy.count).max();
    let richest = copies.iter().find(|copy| Some(copy.count) == most);
    copies
        .iter()
        .enumerate()
        .filter(|(index, copy)| {
            // Trong một ngày, bản mới hơn mà không ít mục hơn thì thay bản cũ.
            let replaced = !copy.before_restore
                && copies[..*index]
                    .iter()
                    .any(|newer| newer.day == copy.day && newer.count >= copy.count);
            Some(*copy) != richest && (replaced || !days.contains(&copy.day.as_str()))
        })
        .map(|(_, copy)| copy)
        .collect()
}

#[derive(Debug, PartialEq)]
enum Outcome {
    /// Dữ liệu trong database lúc này đã có bản sao.
    Done,
    /// Database trống nên không sao lưu.
    Empty,
}

async fn back_up(db: &SqlitePool, folder: &Path, before_restore: bool) -> Result<Outcome> {
    fs::create_dir_all(folder)?;
    only_me(folder, 0o700)?;
    // Trang và lệnh khôi phục có thể sao lưu cùng lúc nên không dùng chung file tạm.
    let unfinished = folder.join(if before_restore {
        "khoi-phuc.tmp"
    } else {
        "sao-luu.tmp"
    });
    let outcome = write(db, folder, &unfinished, before_restore).await;
    if !matches!(outcome, Ok(Outcome::Done)) {
        let _ = fs::remove_file(&unfinished);
    }
    outcome
}

async fn write(
    db: &SqlitePool,
    folder: &Path,
    unfinished: &Path,
    before_restore: bool,
) -> Result<Outcome> {
    // VACUUM INTO nhận file có sẵn nếu file trống, nhờ vậy đặt được quyền trước khi có dữ liệu.
    let file = fs::File::create(unfinished)?;
    only_me(unfinished, 0o600)?;
    let path = unfinished.to_str().ok_or("đường dẫn không phải UTF-8")?;
    sqlx::query("VACUUM INTO ?").bind(path).execute(db).await?;
    file.sync_all()?;

    let count = check(unfinished).await?;
    if count == 0 {
        return Ok(Outcome::Empty);
    }
    let copies = list(folder)?;
    if !before_restore
        && let Some(newest) = copies.first()
        && !newest.before_restore
        && fs::read(&newest.path)? == fs::read(unfinished)?
    {
        fs::remove_file(unfinished)?;
        return Ok(Outcome::Done);
    }
    let kind = if before_restore {
        "_truoc-khoi-phuc"
    } else {
        ""
    };
    let path = loop {
        let now = now(db, "%Y-%m-%d_%H-%M-%S").await?;
        let path = folder.join(format!("chi-tieu_{now}_{count}{kind}.db"));
        if !path.exists() {
            break path;
        }
        // Không đè lên bản tạo trong cùng một giây.
        sleep(Duration::from_millis(200)).await;
    };
    fs::rename(unfinished, path)?;
    // Đang khôi phục thì chưa dọn, vì bản cần dọn có thể chính là bản được chọn.
    if !before_restore {
        for copy in surplus(&list(folder)?) {
            // Chưa xóa được thì lần sao lưu sau xóa tiếp.
            let _ = fs::remove_file(&copy.path);
        }
    }
    Ok(Outcome::Done)
}

/// Kiểm tra bản sao còn nguyên vẹn và trả về số mục.
async fn check(copy: &Path) -> Result<i64> {
    let mut copy = SqliteConnectOptions::new()
        .filename(copy)
        .read_only(true)
        .connect()
        .await?;
    let health: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(&mut copy)
        .await?;
    if health != "ok" {
        return Err(format!("bản sao bị hỏng: {health}").into());
    }
    let count = sqlx::query_scalar(COUNT).fetch_one(&mut copy).await?;
    copy.close().await?;
    Ok(count)
}

async fn now(db: &SqlitePool, format: &str) -> Result<String> {
    Ok(sqlx::query_scalar("SELECT strftime(?, 'now', 'localtime')")
        .bind(format)
        .fetch_one(db)
        .await?)
}

/// Chỉ người dùng này đọc được.
fn only_me(path: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode))?;
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

/// Sao lưu lúc khởi động và trong vòng một phút sau mỗi thay đổi. `GET /backup` cho biết tình trạng.
pub fn start(db: SqlitePool, folder: PathBuf) -> Router {
    let status = Arc::new(Mutex::new("Đang sao lưu…".to_string()));
    let shown = status.clone();
    tokio::spawn(async move {
        // `data_version` chỉ thấy thay đổi từ kết nối khác, nên giữ riêng một kết nối để theo dõi.
        let mut watcher = db.acquire().await.ok();
        let mut saved = None;
        loop {
            let version = match &mut watcher {
                Some(watcher) => data_version(watcher).await,
                None => None,
            };
            if version.is_none() || version != saved {
                let outcome = back_up(&db, &folder, false).await;
                if outcome.is_ok() {
                    saved = version;
                }
                let text = report(&db, &folder, outcome).await;
                let mut status = status.lock().unwrap();
                // Lỗi lặp lại mỗi phút chỉ ghi log một lần.
                if text.starts_with('⚠') && *status != text {
                    eprintln!("{text}");
                }
                *status = text;
            }
            sleep(Duration::from_secs(60)).await;
        }
    });
    Router::new().route(
        "/backup",
        get(move || async move { shown.lock().unwrap().clone() }),
    )
}

async fn data_version(watcher: &mut SqliteConnection) -> Option<i64> {
    sqlx::query_scalar("PRAGMA data_version")
        .fetch_one(watcher)
        .await
        .ok()
}

/// Dòng tình trạng hiện trên trang.
async fn report(db: &SqlitePool, folder: &Path, outcome: Result<Outcome>) -> String {
    let newest = list(folder)
        .ok()
        .and_then(|copies| copies.into_iter().next());
    match (outcome, newest) {
        (Ok(Outcome::Done), _) => {
            let now = now(db, "%H:%M ngày %d/%m/%Y").await.unwrap_or_default();
            format!("Tự sao lưu sau mỗi thay đổi. Lần gần nhất: {now}.")
        }
        (Ok(Outcome::Empty), None) => "Chưa có dữ liệu để sao lưu.".to_string(),
        (Ok(Outcome::Empty), Some(newest)) => format!(
            "⚠️ Dữ liệu đang trống nhưng còn bản sao lưu lúc {}. Muốn lấy lại thì mở Terminal ở folder dự án và chạy: cargo run -- khoi-phuc",
            when(&newest.day, &newest.time)
        ),
        (Err(error), newest) => {
            let last = newest.map_or("Chưa có bản sao nào.".to_string(), |newest| {
                format!("Bản gần nhất: {}.", when(&newest.day, &newest.time))
            });
            format!(
                "⚠️ Không sao lưu được, có thể do ổ đĩa đầy hoặc không có quyền ghi. Trang vẫn dùng bình thường. {last} Chi tiết: {error}"
            )
        }
    }
}

/// Thay toàn bộ dữ liệu bằng dữ liệu trong bản sao. Làm qua SQLite trong một transaction nên trang đang
/// chạy cũng không sao, và lỗi giữa chừng thì dữ liệu giữ nguyên.
pub async fn restore(db: &SqlitePool, folder: &Path, copy: &Saved) -> Result<()> {
    check(&copy.path).await?;
    back_up(db, folder, true).await?;
    let path = copy.path.to_str().ok_or("đường dẫn không phải UTF-8")?;
    let mut db = db.acquire().await?.detach();
    sqlx::query("ATTACH ? AS saved")
        .bind(path)
        .execute(&mut db)
        .await?;
    let mut change = db.begin().await?;
    for query in [
        "DELETE FROM main.expenses",
        "DELETE FROM main.recurring",
        "DELETE FROM main.spending_limit",
        "INSERT INTO main.expenses SELECT * FROM saved.expenses",
        "INSERT INTO main.recurring SELECT * FROM saved.recurring",
        "INSERT INTO main.spending_limit SELECT * FROM saved.spending_limit",
    ] {
        sqlx::query(query).execute(&mut *change).await?;
    }
    change.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use tower::ServiceExt;

    /// Folder riêng cho mỗi test, tự xóa khi test kết thúc.
    struct TempFolder(PathBuf);

    impl TempFolder {
        fn new(test: &str) -> Self {
            let name = format!("chi-tieu-{test}-{}", std::process::id());
            let folder = std::env::temp_dir().join(name);
            fs::create_dir_all(&folder).unwrap();
            Self(folder)
        }

        async fn open(&self) -> SqlitePool {
            app::open(self.0.join("that.db")).await.unwrap()
        }

        fn copies(&self) -> PathBuf {
            self.0.join("sao-luu")
        }

        fn list(&self) -> Vec<Saved> {
            list(&self.copies()).unwrap()
        }
    }

    impl Drop for TempFolder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    async fn add(db: &SqlitePool, note: &str) {
        sqlx::query(
            "INSERT INTO expenses (date, category, amount, note) VALUES ('2026-12-31', 'Khác', 1000, ?)",
        )
        .bind(note)
        .execute(db)
        .await
        .unwrap();
    }

    async fn notes(db: &SqlitePool) -> Vec<String> {
        sqlx::query_scalar("SELECT note FROM expenses ORDER BY id")
            .fetch_all(db)
            .await
            .unwrap()
    }

    fn saved(names: &[&str]) -> Vec<Saved> {
        names
            .iter()
            .map(|name| Saved::parse(name.into()).unwrap())
            .collect()
    }

    fn removed(names: &[&str]) -> Vec<String> {
        surplus(&saved(names))
            .into_iter()
            .map(|copy| copy.path.display().to_string())
            .collect()
    }

    #[tokio::test]
    async fn copy_made_while_writing_opens_and_is_complete() {
        let folder = TempFolder::new("writing");
        let db = folder.open().await;
        for index in 0..50 {
            add(&db, &index.to_string()).await;
        }
        let writer = tokio::spawn({
            let db = db.clone();
            async move {
                for index in 50..300 {
                    add(&db, &index.to_string()).await;
                }
            }
        });
        let mut copied = 0;
        while !writer.is_finished() {
            back_up(&db, &folder.copies(), false).await.unwrap();
            let newest = folder.list().remove(0);
            let notes = notes(&app::open(&newest.path).await.unwrap()).await;
            // Các khoản được ghi lần lượt, nên bản đủ dữ liệu là 0, 1, 2... không đứt đoạn.
            let expected: Vec<String> = (0..newest.count).map(|index| index.to_string()).collect();
            assert_eq!(notes, expected);
            assert!(newest.count >= 50);
            copied += 1;
        }
        writer.await.unwrap();
        assert!(copied > 0);
        assert_eq!(notes(&db).await.len(), 300);
        assert!(!folder.copies().join("sao-luu.tmp").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_the_owner_can_read_copies() {
        use std::os::unix::fs::PermissionsExt;
        let folder = TempFolder::new("private");
        let db = folder.open().await;
        add(&db, "a").await;
        back_up(&db, &folder.copies(), false).await.unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&folder.copies()), 0o700);
        assert_eq!(mode(&folder.list()[0].path), 0o600);
    }

    #[tokio::test]
    async fn unchanged_data_makes_no_new_copy() {
        let folder = TempFolder::new("unchanged");
        let db = folder.open().await;
        add(&db, "a").await;
        back_up(&db, &folder.copies(), false).await.unwrap();
        let before = folder.list();
        sleep(Duration::from_millis(1100)).await;
        back_up(&db, &folder.copies(), false).await.unwrap();
        assert_eq!(folder.list(), before);
    }

    #[tokio::test]
    async fn empty_database_never_replaces_a_good_copy() {
        let folder = TempFolder::new("empty");
        let db = folder.open().await;
        add(&db, "a").await;
        back_up(&db, &folder.copies(), false).await.unwrap();
        let before = folder.list();
        sqlx::query("DELETE FROM expenses")
            .execute(&db)
            .await
            .unwrap();
        let outcome = back_up(&db, &folder.copies(), false).await;
        assert!(matches!(outcome, Ok(Outcome::Empty)));
        assert_eq!(folder.list(), before);
        let text = report(&db, &folder.copies(), outcome).await;
        assert!(text.contains("khoi-phuc"), "{text}");
    }

    #[test]
    fn keeps_thirty_days_and_the_richest_copy() {
        let mut names: Vec<String> = (1..=31)
            .rev()
            .map(|day| format!("chi-tieu_2026-12-{day:02}_08-00-00_5.db"))
            .collect();
        names.push("chi-tieu_2026-11-02_08-00-00_900.db".into());
        names.push("chi-tieu_2026-11-01_08-00-00_800.db".into());
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        assert_eq!(
            removed(&names),
            [
                "chi-tieu_2026-12-01_08-00-00_5.db",
                "chi-tieu_2026-11-01_08-00-00_800.db"
            ]
        );
    }

    #[test]
    fn same_day_copy_is_replaced_unless_it_has_more() {
        assert_eq!(
            removed(&[
                "chi-tieu_2026-12-31_12-00-00_7.db",
                "chi-tieu_2026-12-31_11-00-00_6_truoc-khoi-phuc.db",
                "chi-tieu_2026-12-31_10-00-00_9.db",
                "chi-tieu_2026-12-31_09-00-00_7.db",
                "chi-tieu_2026-12-30_09-00-00_7.db",
            ]),
            ["chi-tieu_2026-12-31_09-00-00_7.db"]
        );
    }

    #[tokio::test]
    async fn cleaning_leaves_other_files_alone() {
        let folder = TempFolder::new("others");
        let db = folder.open().await;
        fs::create_dir_all(folder.copies()).unwrap();
        let ours = "chi-tieu_2020-01-01_08-00-00_1.db";
        let others = [
            "chi-tieu.db",
            "ghi-chu.txt",
            "chi-tieu_2020-01-01_08-00-00_1 copy.db",
            "chi-tieu_2020-01-01_08-00-00_1.db.bak",
            "chi-tieu_2020-01-01_1.db",
            "anh_2020-01-01_08-00-00_1.db",
        ];
        for name in others.iter().chain([&ours]) {
            fs::write(folder.copies().join(name), "x").unwrap();
        }
        // Đủ 30 ngày mới hơn để bản năm 2020 thành bản thừa.
        for day in 1..=30 {
            let name = format!("chi-tieu_2020-02-{day:02}_08-00-00_1.db");
            fs::write(folder.copies().join(name), "x").unwrap();
        }
        add(&db, "a").await;
        add(&db, "b").await;
        back_up(&db, &folder.copies(), false).await.unwrap();
        assert!(!folder.copies().join(ours).exists());
        for name in others {
            assert!(folder.copies().join(name).exists(), "{name}");
        }
    }

    #[tokio::test]
    async fn page_still_works_when_backup_fails() {
        let folder = TempFolder::new("blocked");
        let db = folder.open().await;
        add(&db, "a").await;
        // Có file trùng tên nên không tạo được folder sao lưu.
        fs::write(folder.copies(), "x").unwrap();
        let page = app::router(db.clone()).merge(start(db, folder.copies()));
        let get = async |path: &str| {
            let request = Request::get(path).body(Body::empty()).unwrap();
            let response = page.clone().oneshot(request).await.unwrap();
            assert!(response.status().is_success());
            let body = to_bytes(response.into_body(), 100_000).await.unwrap();
            String::from_utf8(body.to_vec()).unwrap()
        };
        let mut text = get("/backup").await;
        for _ in 0..100 {
            if text.starts_with('⚠') {
                break;
            }
            sleep(Duration::from_millis(50)).await;
            text = get("/backup").await;
        }
        assert!(text.contains("Không sao lưu được"), "{text}");
        assert!(
            get("/expenses?month=2026-12")
                .await
                .contains(r#""total":1000"#)
        );
    }

    #[tokio::test]
    async fn restore_brings_back_everything_and_can_be_undone() {
        let folder = TempFolder::new("restore");
        let db = folder.open().await;
        add(&db, "cũ").await;
        for query in [
            "INSERT INTO spending_limit VALUES (1, 5000)",
            "INSERT INTO recurring (day, category, amount, note, next) VALUES (5, 'Khác', 9, 'n', '2027-01-05')",
        ] {
            sqlx::query(query).execute(&db).await.unwrap();
        }
        back_up(&db, &folder.copies(), false).await.unwrap();
        let good = folder.list().remove(0);
        for query in [
            "DELETE FROM expenses",
            "DELETE FROM spending_limit",
            "DELETE FROM recurring",
        ] {
            sqlx::query(query).execute(&db).await.unwrap();
        }
        for note in ["mới 1", "mới 2", "mới 3", "mới 4"] {
            add(&db, note).await;
        }
        let new = notes(&db).await;

        // Trong ngày, bản lưu trước khi khôi phục có nhiều mục hơn nhưng không được xóa mất bản đang chọn.
        restore(&db, &folder.copies(), &good).await.unwrap();
        assert_eq!(notes(&db).await, ["cũ"]);
        let count: i64 = sqlx::query_scalar(COUNT).fetch_one(&db).await.unwrap();
        assert_eq!(count, 3);

        back_up(&db, &folder.copies(), false).await.unwrap();
        let undo = folder
            .list()
            .into_iter()
            .find(|copy| copy.before_restore)
            .unwrap();
        restore(&db, &folder.copies(), &undo).await.unwrap();
        assert_eq!(notes(&db).await, new);

        // Khôi phục liên tiếp trong một giây vẫn giữ đủ mọi bản.
        let before = folder.list().len();
        for _ in 0..2 {
            restore(&db, &folder.copies(), &undo).await.unwrap();
        }
        assert_eq!(folder.list().len(), before + 2);
    }

    #[tokio::test]
    async fn broken_copy_is_not_restored() {
        let folder = TempFolder::new("broken");
        let db = folder.open().await;
        add(&db, "a").await;
        fs::create_dir_all(folder.copies()).unwrap();
        let path = folder.copies().join("chi-tieu_2026-12-30_08-00-00_9.db");
        fs::write(&path, "không phải database").unwrap();
        let broken = Saved::parse(path).unwrap();
        assert!(restore(&db, &folder.copies(), &broken).await.is_err());
        assert_eq!(notes(&db).await, ["a"]);
    }
}
