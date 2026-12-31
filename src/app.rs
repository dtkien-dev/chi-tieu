use std::collections::HashMap;
use std::fmt::Display;
use std::path::Path as FilePath;

use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use rust_xlsxwriter::{ExcelDateTime, Format, Workbook, XlsxError};
use serde::{Deserialize, Serialize};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{SqliteExecutor, SqlitePool};
use tokio::task::spawn_blocking;

use crate::scan::{self, Scan};

const PAGE: &str = include_str!("index.html");

/// Phải khớp với các `<option>` trong `index.html`.
const CATEGORIES: [&str; 7] = [
    "Ăn uống",
    "Đi lại",
    "Nhà cửa",
    "Mua sắm",
    "Sức khỏe",
    "Giải trí",
    "Khác",
];

/// 100 tỷ đồng: chặn gõ thừa số 0, và để tổng không vượt quá số nguyên trình duyệt đọc đúng.
pub const MAX_AMOUNT: i64 = 100_000_000_000;
pub const MAX_NOTE_LENGTH: usize = 200;

/// Phải khớp với `maxImageSize` trong `index.html`.
const MAX_IMAGE_SIZE: usize = 20 * 1024 * 1024;

type ExpenseRow = (i64, String, String, i64, String);
type Failure = (StatusCode, &'static str);

#[derive(Deserialize)]
struct NewExpense {
    date: String,
    category: String,
    /// Đơn vị đồng.
    amount: i64,
    note: String,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Expense {
    id: i64,
    date: String,
    category: String,
    amount: i64,
    note: String,
}

#[derive(Deserialize)]
struct SearchQuery {
    text: String,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Found {
    total: i64,
    /// Ngày gần nhất trước.
    expenses: Vec<Expense>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct CategoryTotal {
    category: String,
    total: i64,
    /// Tổng của loại này trong tháng trước.
    previous: i64,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Month {
    total: i64,
    /// Tổng của tháng trước.
    previous: i64,
    /// Mức chi tối đa, dùng chung cho mọi tháng.
    limit: Option<i64>,
    /// Loại chi nhiều nhất trước.
    categories: Vec<CategoryTotal>,
    /// Ngày gần nhất trước.
    expenses: Vec<Expense>,
}

#[derive(Deserialize)]
struct NewLimit {
    /// `null` để bỏ mức.
    amount: Option<i64>,
}

#[derive(Deserialize)]
struct NewRecurring {
    /// Từ 1 đến 31. Tháng ngắn hơn thì lấy ngày cuối tháng.
    day: i64,
    category: String,
    amount: i64,
    note: String,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Recurring {
    id: i64,
    day: i64,
    category: String,
    amount: i64,
    note: String,
    /// Ngày sẽ ghi khoản chi tiếp theo.
    next: String,
}

#[derive(Deserialize)]
struct MonthQuery {
    /// Dạng `2026-12`.
    month: String,
}

pub async fn open(path: impl AsRef<FilePath>) -> Result<SqlitePool, sqlx::Error> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true);
    let db = SqlitePool::connect_with(options).await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS expenses (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            date TEXT NOT NULL,
            category TEXT NOT NULL,
            amount INTEGER NOT NULL,
            note TEXT NOT NULL
        )",
    )
    .execute(&db)
    .await?;
    // Chỉ có tối đa một dòng.
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS spending_limit (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            amount INTEGER NOT NULL
        )",
    )
    .execute(&db)
    .await?;
    // recorded: tháng gần nhất đã ghi, dạng 2026-12. Nhờ nó mà xóa khoản đã ghi thì khoản đó không hiện lại.
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS recurring (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            day INTEGER NOT NULL,
            category TEXT NOT NULL,
            amount INTEGER NOT NULL,
            note TEXT NOT NULL,
            next TEXT NOT NULL,
            recorded TEXT NOT NULL DEFAULT ''
        )",
    )
    .execute(&db)
    .await?;
    Ok(db)
}

pub fn router(db: SqlitePool) -> Router {
    Router::new()
        .route("/", get(Html(PAGE)))
        .route("/search", get(search))
        .route("/expenses", get(month).post(create))
        .route("/expenses/{id}", put(update).delete(remove))
        .route("/limit", put(set_limit))
        .route("/export", get(export))
        .route(
            "/scan",
            post(scan_image).layer(DefaultBodyLimit::max(MAX_IMAGE_SIZE)),
        )
        .route("/recurring", get(list_recurring).post(create_recurring))
        .route(
            "/recurring/{id}",
            put(update_recurring).delete(remove_recurring),
        )
        .with_state(db)
}

/// Kiểm tra khoản chi và bỏ khoảng trắng thừa ở ghi chú.
async fn check(db: &SqlitePool, mut expense: NewExpense) -> Result<NewExpense, Failure> {
    expense.note = check_details(expense.amount, &expense.category, &expense.note)?;
    // SQLite đổi ngày không có thật thành ngày khác (30/2 thành 2/3), nên ngày đúng là ngày giữ nguyên.
    let real_date: bool = sqlx::query_scalar("SELECT date(?1) IS ?1")
        .bind(&expense.date)
        .fetch_one(db)
        .await
        .map_err(server_error)?;
    if !real_date {
        return Err((StatusCode::BAD_REQUEST, "Ngày không hợp lệ"));
    }
    Ok(expense)
}

/// Trả về ghi chú đã bỏ khoảng trắng thừa.
fn check_details(amount: i64, category: &str, note: &str) -> Result<String, Failure> {
    let bad = |message| Err((StatusCode::BAD_REQUEST, message));
    check_amount(amount)?;
    if !CATEGORIES.contains(&category) {
        return bad("Không có loại chi này");
    }
    let note = note.trim();
    if note.chars().count() > MAX_NOTE_LENGTH {
        return bad("Ghi chú dài tối đa 200 ký tự");
    }
    Ok(note.to_string())
}

fn check_amount(amount: i64) -> Result<(), Failure> {
    if (1..=MAX_AMOUNT).contains(&amount) {
        return Ok(());
    }
    Err((
        StatusCode::BAD_REQUEST,
        "Số tiền phải từ 1 đồng đến 100 tỷ đồng",
    ))
}

async fn create(
    State(db): State<SqlitePool>,
    Json(new): Json<NewExpense>,
) -> Result<StatusCode, Failure> {
    let new = check(&db, new).await?;
    sqlx::query("INSERT INTO expenses (date, category, amount, note) VALUES (?, ?, ?, ?)")
        .bind(new.date)
        .bind(new.category)
        .bind(new.amount)
        .bind(new.note)
        .execute(&db)
        .await
        .map_err(server_error)?;
    Ok(StatusCode::CREATED)
}

async fn update(
    State(db): State<SqlitePool>,
    Path(id): Path<i64>,
    Json(new): Json<NewExpense>,
) -> Result<StatusCode, Failure> {
    let new = check(&db, new).await?;
    let updated = sqlx::query(
        "UPDATE expenses SET date = ?, category = ?, amount = ?, note = ? WHERE id = ?",
    )
    .bind(new.date)
    .bind(new.category)
    .bind(new.amount)
    .bind(new.note)
    .bind(id)
    .execute(&db)
    .await
    .map_err(server_error)?;
    changed_one(updated.rows_affected())
}

async fn set_limit(
    State(db): State<SqlitePool>,
    Json(NewLimit { amount }): Json<NewLimit>,
) -> Result<StatusCode, Failure> {
    let query = if let Some(amount) = amount {
        check_amount(amount)?;
        sqlx::query("INSERT OR REPLACE INTO spending_limit (id, amount) VALUES (1, ?)").bind(amount)
    } else {
        sqlx::query("DELETE FROM spending_limit")
    };
    query.execute(&db).await.map_err(server_error)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn month(
    State(db): State<SqlitePool>,
    Query(MonthQuery { month }): Query<MonthQuery>,
) -> Result<Json<Month>, Failure> {
    catch_up(&db).await.map_err(server_error)?;
    let expenses = load(&db, &month).await.map_err(server_error)?;
    let limit = sqlx::query_scalar("SELECT amount FROM spending_limit")
        .fetch_optional(&db)
        .await
        .map_err(server_error)?;
    let previous: HashMap<String, i64> = sqlx::query_as(
        "SELECT category, SUM(amount) FROM expenses
         WHERE substr(date, 1, 7) = strftime('%Y-%m', ? || '-01', '-1 month')
         GROUP BY category",
    )
    .bind(&month)
    .fetch_all(&db)
    .await
    .map_err(server_error)?
    .into_iter()
    .collect();
    let mut categories: Vec<CategoryTotal> = CATEGORIES
        .iter()
        .map(|&category| CategoryTotal {
            category: category.to_string(),
            total: expenses
                .iter()
                .filter(|expense| expense.category == category)
                .map(|expense| expense.amount)
                .sum(),
            previous: previous.get(category).copied().unwrap_or(0),
        })
        .filter(|category| category.total > 0 || category.previous > 0)
        .collect();
    categories.sort_by_key(|category| -category.total);
    Ok(Json(Month {
        total: expenses.iter().map(|expense| expense.amount).sum(),
        previous: previous.values().sum(),
        limit,
        categories,
        expenses,
    }))
}

/// Ngày gần nhất trước.
async fn load(db: &SqlitePool, month: &str) -> Result<Vec<Expense>, sqlx::Error> {
    let rows: Vec<ExpenseRow> = sqlx::query_as(
        "SELECT id, date, category, amount, note FROM expenses
         WHERE substr(date, 1, 7) = ? ORDER BY date DESC, id DESC",
    )
    .bind(month)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(expense).collect())
}

fn expense((id, date, category, amount, note): ExpenseRow) -> Expense {
    Expense {
        id,
        date,
        category,
        amount,
        note,
    }
}

/// Tìm trong ghi chú của mọi tháng.
async fn search(
    State(db): State<SqlitePool>,
    Query(SearchQuery { text }): Query<SearchQuery>,
) -> Result<Json<Found>, Failure> {
    let text = plain(text.trim());
    // shortcut: đọc hết các khoản vì SQLite không biết chữ Việt, đổi khi có hàng trăm nghìn khoản.
    let rows: Vec<ExpenseRow> = sqlx::query_as(
        "SELECT id, date, category, amount, note FROM expenses ORDER BY date DESC, id DESC",
    )
    .fetch_all(&db)
    .await
    .map_err(server_error)?;
    let expenses: Vec<Expense> = rows
        .into_iter()
        .map(expense)
        .filter(|expense| plain(&expense.note).contains(&text))
        .collect();
    Ok(Json(Found {
        total: expenses.iter().map(|expense| expense.amount).sum(),
        expenses,
    }))
}

/// Chữ thường, không dấu: "Tiền nhà" thành "tien nha".
pub fn plain(text: &str) -> String {
    text.to_lowercase()
        .chars()
        // Dấu gõ rời, đứng sau chữ cái.
        .filter(|letter| !('\u{300}'..='\u{36f}').contains(letter))
        .map(|letter| match letter {
            'à'..='ã' | 'ă' | 'ạ'..='ặ' => 'a',
            'è'..='ê' | 'ẹ'..='ệ' => 'e',
            'ì' | 'í' | 'ĩ' | 'ỉ' | 'ị' => 'i',
            'ò'..='õ' | 'ơ' | 'ọ'..='ợ' => 'o',
            'ù' | 'ú' | 'ũ' | 'ư' | 'ụ'..='ự' => 'u',
            'ý' | 'ỳ'..='ỹ' => 'y',
            'đ' | 'ð' => 'd',
            _ => letter,
        })
        .collect()
}

async fn export(
    State(db): State<SqlitePool>,
    Query(MonthQuery { month }): Query<MonthQuery>,
) -> Result<impl IntoResponse, Failure> {
    catch_up(&db).await.map_err(server_error)?;
    let expenses = load(&db, &month).await.map_err(server_error)?;
    let file = workbook(&expenses).map_err(server_error)?;
    let kind = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
    Ok(([(header::CONTENT_TYPE, kind)], file))
}

fn workbook(expenses: &[Expense]) -> Result<Vec<u8>, XlsxError> {
    let bold = Format::new().set_bold();
    let day = Format::new().set_num_format("dd/mm/yyyy");
    let money = Format::new().set_num_format("#,##0");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet();
    for (column, (title, width)) in [
        ("Ngày", 12),
        ("Loại", 14),
        ("Số tiền (đồng)", 16),
        ("Ghi chú", 40),
    ]
    .into_iter()
    .enumerate()
    {
        sheet.write_with_format(0, column as u16, title, &bold)?;
        sheet.set_column_width(column as u16, width)?;
    }
    for (row, expense) in (1..).zip(expenses) {
        // Excel không có ngày trước năm 1900: ghi dạng chữ thay vì làm hỏng cả file.
        match ExcelDateTime::parse_from_str(&expense.date) {
            Ok(date) => sheet.write_with_format(row, 0, &date, &day)?,
            Err(_) => sheet.write_string(row, 0, &expense.date)?,
        };
        sheet.write_string(row, 1, &expense.category)?;
        sheet.write_with_format(row, 2, expense.amount as f64, &money)?;
        // write_string: ghi chú bắt đầu bằng "=" vẫn là chữ, không thành công thức.
        sheet.write_string(row, 3, &expense.note)?;
    }
    workbook.save_to_buffer()
}

async fn remove(State(db): State<SqlitePool>, Path(id): Path<i64>) -> Result<StatusCode, Failure> {
    let removed = sqlx::query("DELETE FROM expenses WHERE id = ?")
        .bind(id)
        .execute(&db)
        .await
        .map_err(server_error)?;
    changed_one(removed.rows_affected())
}

async fn list_recurring(State(db): State<SqlitePool>) -> Result<Json<Vec<Recurring>>, Failure> {
    catch_up(&db).await.map_err(server_error)?;
    let rows: Vec<(i64, i64, String, i64, String, String)> = sqlx::query_as(
        "SELECT id, day, category, amount, note, next FROM recurring ORDER BY day, id",
    )
    .fetch_all(&db)
    .await
    .map_err(server_error)?;
    Ok(Json(
        rows.into_iter()
            .map(|(id, day, category, amount, note, next)| Recurring {
                id,
                day,
                category,
                amount,
                note,
                next,
            })
            .collect(),
    ))
}

async fn create_recurring(
    State(db): State<SqlitePool>,
    Json(new): Json<NewRecurring>,
) -> Result<StatusCode, Failure> {
    let new = check_recurring(new)?;
    let today = catch_up(&db).await.map_err(server_error)?;
    add_recurring(&db, &today, new)
        .await
        .map_err(server_error)?;
    Ok(StatusCode::CREATED)
}

async fn update_recurring(
    State(db): State<SqlitePool>,
    Path(id): Path<i64>,
    Json(new): Json<NewRecurring>,
) -> Result<StatusCode, Failure> {
    let new = check_recurring(new)?;
    // Ghi các khoản đã tới hạn theo khai báo cũ trước khi đổi.
    let today = catch_up(&db).await.map_err(server_error)?;
    let updated = change_recurring(&db, &today, id, new)
        .await
        .map_err(server_error)?;
    changed_one(updated)
}

async fn remove_recurring(
    State(db): State<SqlitePool>,
    Path(id): Path<i64>,
) -> Result<StatusCode, Failure> {
    catch_up(&db).await.map_err(server_error)?;
    let removed = sqlx::query("DELETE FROM recurring WHERE id = ?")
        .bind(id)
        .execute(&db)
        .await
        .map_err(server_error)?;
    changed_one(removed.rows_affected())
}

fn check_recurring(mut new: NewRecurring) -> Result<NewRecurring, Failure> {
    if !(1..=31).contains(&new.day) {
        return Err((StatusCode::BAD_REQUEST, "Ngày trong tháng phải từ 1 đến 31"));
    }
    new.note = check_details(new.amount, &new.category, &new.note)?;
    Ok(new)
}

async fn add_recurring(db: &SqlitePool, today: &str, new: NewRecurring) -> Result<(), sqlx::Error> {
    let next = first_due(db, today, new.day, "").await?;
    sqlx::query("INSERT INTO recurring (day, category, amount, note, next) VALUES (?, ?, ?, ?, ?)")
        .bind(new.day)
        .bind(new.category)
        .bind(new.amount)
        .bind(new.note)
        .bind(next)
        .execute(db)
        .await?;
    Ok(())
}

/// Trả về số khai báo đã đổi.
async fn change_recurring(
    db: &SqlitePool,
    today: &str,
    id: i64,
    new: NewRecurring,
) -> Result<u64, sqlx::Error> {
    let recorded: Option<String> =
        sqlx::query_scalar("SELECT recorded FROM recurring WHERE id = ?")
            .bind(id)
            .fetch_optional(db)
            .await?;
    let Some(recorded) = recorded else {
        return Ok(0);
    };
    let next = first_due(db, today, new.day, &recorded).await?;
    let updated = sqlx::query(
        "UPDATE recurring SET day = ?, category = ?, amount = ?, note = ?, next = ? WHERE id = ?",
    )
    .bind(new.day)
    .bind(new.category)
    .bind(new.amount)
    .bind(new.note)
    .bind(next)
    .bind(id)
    .execute(db)
    .await?;
    Ok(updated.rows_affected())
}

/// Ngày ghi đầu tiên từ hôm nay trở đi, bỏ qua tháng này nếu đã ghi.
async fn first_due(
    db: &SqlitePool,
    today: &str,
    day: i64,
    recorded: &str,
) -> Result<String, sqlx::Error> {
    let this_month = due_date(db, today, 0, day).await?;
    if this_month.as_str() < today || this_month[..7] <= *recorded {
        return due_date(db, today, 1, day).await;
    }
    Ok(this_month)
}

/// Ngày `day` của tháng cách tháng của `from` `months` tháng, hoặc ngày cuối nếu tháng đó ngắn hơn.
async fn due_date(
    db: impl SqliteExecutor<'_>,
    from: &str,
    months: i64,
    day: i64,
) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT min(date(first, (?3 - 1) || ' days'), date(first, '+1 month', '-1 day'))
         FROM (SELECT date(?1, 'start of month', ?2 || ' months') AS first)",
    )
    .bind(from)
    .bind(months)
    .bind(day)
    .fetch_one(db)
    .await
}

/// Ghi các khoản lặp lại đã tới hạn. Trả về ngày hôm nay.
async fn catch_up(db: &SqlitePool) -> Result<String, sqlx::Error> {
    let today: String = sqlx::query_scalar("SELECT date('now', 'localtime')")
        .fetch_one(db)
        .await?;
    record_due(db, &today).await?;
    Ok(today)
}

async fn record_due(db: &SqlitePool, today: &str) -> Result<(), sqlx::Error> {
    // IMMEDIATE: hai tab mở cùng lúc phải chờ nhau, nên không ghi trùng.
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    let due: Vec<(i64, i64, String)> =
        sqlx::query_as("SELECT id, day, next FROM recurring WHERE next <= ?")
            .bind(today)
            .fetch_all(&mut *tx)
            .await?;
    for (id, day, mut next) in due {
        while next.as_str() <= today {
            sqlx::query(
                "INSERT INTO expenses (date, category, amount, note)
                 SELECT ?, category, amount, note FROM recurring WHERE id = ?",
            )
            .bind(&next)
            .bind(id)
            .execute(&mut *tx)
            .await?;
            let following = due_date(&mut *tx, &next, 1, day).await?;
            sqlx::query("UPDATE recurring SET recorded = substr(?, 1, 7), next = ? WHERE id = ?")
                .bind(&next)
                .bind(&following)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            next = following;
        }
    }
    tx.commit().await
}

/// Đọc ảnh giao dịch hoặc hóa đơn. Ảnh chỉ nằm trong bộ nhớ, không lưu và không ghi log.
async fn scan_image(
    State(db): State<SqlitePool>,
    image: Result<Bytes, BytesRejection>,
) -> Result<Json<Scan>, Failure> {
    let image = image.map_err(|_| (StatusCode::PAYLOAD_TOO_LARGE, "Ảnh lớn hơn 20 MB"))?;
    let today: String = sqlx::query_scalar("SELECT date('now', 'localtime')")
        .fetch_one(&db)
        .await
        .map_err(server_error)?;
    let rows = spawn_blocking(move || scan::read_image(&image))
        .await
        .map_err(server_error)?
        .map_err(|message| (StatusCode::BAD_REQUEST, message))?;
    Ok(Json(scan::understand(&rows, &today)))
}

fn changed_one(rows: u64) -> Result<StatusCode, Failure> {
    if rows == 0 {
        return Err((StatusCode::NOT_FOUND, "Không có khoản chi này"));
    }
    Ok(StatusCode::NO_CONTENT)
}

fn server_error(error: impl Display) -> Failure {
    eprintln!("lỗi: {error}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "Máy chủ gặp lỗi, hãy thử lại",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::{Request, Response, header};
    use std::path::PathBuf;
    use tower::ServiceExt;

    /// File database riêng cho mỗi test, tự xóa khi test kết thúc.
    struct TempDb(PathBuf);

    impl TempDb {
        fn new(test: &str) -> Self {
            let name = format!("chi-tieu-{test}-{}.db", std::process::id());
            Self(std::env::temp_dir().join(name))
        }

        async fn open(&self) -> SqlitePool {
            open(&self.0).await.unwrap()
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    async fn send(db: &SqlitePool, request: Request<Body>) -> Response<Body> {
        router(db.clone()).oneshot(request).await.unwrap()
    }

    async fn send_json(db: &SqlitePool, method: &str, path: &str, body: String) -> StatusCode {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body))
            .unwrap();
        send(db, request).await.status()
    }

    fn json(date: &str, category: &str, amount: i64, note: &str) -> String {
        format!(
            r#"{{"date": {date:?}, "category": {category:?}, "amount": {amount}, "note": {note:?}}}"#
        )
    }

    async fn add(
        db: &SqlitePool,
        date: &str,
        category: &str,
        amount: i64,
        note: &str,
    ) -> StatusCode {
        send_json(db, "POST", "/expenses", json(date, category, amount, note)).await
    }

    async fn read(db: &SqlitePool, month: &str) -> Month {
        let request = Request::get(format!("/expenses?month={month}"))
            .body(Body::empty())
            .unwrap();
        let response = send(db, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 100_000).await.unwrap();
        Json::from_bytes(&body).unwrap().0
    }

    async fn delete(db: &SqlitePool, id: i64) -> StatusCode {
        let request = Request::delete(format!("/expenses/{id}"))
            .body(Body::empty())
            .unwrap();
        send(db, request).await.status()
    }

    #[tokio::test]
    async fn a_month_adds_up_and_survives_a_restart() {
        let file = TempDb::new("month");
        let db = file.open().await;
        for (date, category, amount, note) in [
            ("2026-12-01", "Đi lại", 30_000, "xe ôm"),
            ("2026-12-31", "Ăn uống", 45_000, " bún bò, \"đặc biệt\" "),
            ("2026-12-01", "Ăn uống", 20_000, ""),
            ("2026-11-30", "Khác", 1, "tháng trước"),
            ("2026-11-01", "Ăn uống", 50_000, "tháng trước"),
            ("2026-11-02", "Ăn uống", 20_000, "tháng trước"),
            ("2026-10-31", "Khác", 1, "hai tháng trước"),
            ("2027-12-01", "Khác", 1, "năm sau"),
        ] {
            let status = add(&db, date, category, amount, note).await;
            assert_eq!(status, StatusCode::CREATED);
        }
        db.close().await;

        let month = read(&file.open().await, "2026-12").await;
        assert_eq!((month.total, month.previous), (95_000, 70_001));
        let categories: Vec<_> = month
            .categories
            .iter()
            .map(|c| (c.category.as_str(), c.total, c.previous))
            .collect();
        // "Khác" chỉ có ở tháng trước vẫn hiện, để thấy khoản đã giảm về 0.
        assert_eq!(
            categories,
            [
                ("Ăn uống", 65_000, 70_000),
                ("Đi lại", 30_000, 0),
                ("Khác", 0, 1)
            ]
        );
        let notes: Vec<_> = month.expenses.iter().map(|e| e.note.as_str()).collect();
        assert_eq!(notes, ["bún bò, \"đặc biệt\"", "", "xe ôm"]);
        // Tháng trước của tháng 1 là tháng 12 năm trước.
        assert_eq!(read(&file.open().await, "2027-01").await.previous, 95_000);
    }

    #[tokio::test]
    async fn invalid_expenses_are_not_saved() {
        let file = TempDb::new("invalid");
        let db = file.open().await;
        let long_note = "ă".repeat(MAX_NOTE_LENGTH + 1);
        for (date, category, amount, note) in [
            ("2026-02-30", "Khác", 1, ""),
            ("2026-13-01", "Khác", 1, ""),
            ("2026-2-3", "Khác", 1, ""),
            ("now", "Khác", 1, ""),
            ("", "Khác", 1, ""),
            ("2026-12-25", "Khác", 0, ""),
            ("2026-12-25", "Khác", -5, ""),
            ("2026-12-25", "Khác", MAX_AMOUNT + 1, ""),
            ("2026-12-25", "Linh tinh", 1, ""),
            ("2026-12-25", "Khác", 1, &long_note),
        ] {
            let status = add(&db, date, category, amount, note).await;
            assert_eq!(
                status,
                StatusCode::BAD_REQUEST,
                "{date} {category} {amount}"
            );
        }
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM expenses")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(count, 0);
    }

    #[tokio::test]
    async fn searching_notes_covers_every_month_and_ignores_case_and_accents() {
        let file = TempDb::new("search");
        let db = file.open().await;
        for (date, amount, note) in [
            ("2026-11-05", 1, "Tiền nhà"),
            ("2026-12-05", 2, "TIỀN NHÀ tháng 12"),
            ("2026-12-06", 4, "Đi chợ"),
            ("2026-12-07", 8, "giảm 50% đồ_ăn"),
            ("2026-12-08", 16, ""),
        ] {
            add(&db, date, "Nhà cửa", amount, note).await;
        }
        // Chữ ngoài ASCII và ký tự đặc biệt viết theo dạng mã hóa trong địa chỉ.
        for (text, total) in [
            ("tien%20nha", 3),
            ("ti%E1%BB%81n", 3),             // tiền
            ("tie%CC%82%CC%80n", 3),         // tiền, dấu gõ rời
            ("%20%C4%90I%20CH%E1%BB%A2", 4), // " ĐI CHỢ"
            ("%C4%91i", 4),                  // đi
            ("%25", 8),
            ("_", 8),
            ("5%25", 0),
            ("nh_", 0),
        ] {
            let request = Request::get(format!("/search?text={text}"))
                .body(Body::empty())
                .unwrap();
            let response = send(&db, request).await;
            assert_eq!(response.status(), StatusCode::OK);
            let body = to_bytes(response.into_body(), 100_000).await.unwrap();
            let found: Found = Json::from_bytes(&body).unwrap().0;
            assert_eq!(found.total, total, "{text}");
        }
    }

    #[test]
    fn every_vietnamese_letter_loses_its_accents() {
        for (letters, base) in [
            ("àáảãạăằắẳẵặâầấẩẫậ", "a"),
            ("èéẻẽẹêềếểễệ", "e"),
            ("ìíỉĩị", "i"),
            ("òóỏõọôồốổỗộơờớởỡợ", "o"),
            ("ùúủũụưừứửữự", "u"),
            ("ỳýỷỹỵ", "y"),
            ("đ", "d"),
        ] {
            let expected = base.repeat(letters.chars().count());
            assert_eq!(plain(letters), expected);
            assert_eq!(plain(&letters.to_uppercase()), expected);
        }
    }

    #[tokio::test]
    async fn bad_images_are_rejected_and_nothing_is_saved() {
        let file = TempDb::new("scan");
        let db = file.open().await;
        for (size, status) in [
            (10, StatusCode::BAD_REQUEST),
            (MAX_IMAGE_SIZE + 1, StatusCode::PAYLOAD_TOO_LARGE),
        ] {
            let request = Request::post("/scan")
                .body(Body::from(vec![0; size]))
                .unwrap();
            assert_eq!(send(&db, request).await.status(), status);
        }
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM expenses")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(count, 0);
    }

    #[tokio::test]
    async fn deleting_removes_only_that_expense() {
        let file = TempDb::new("delete");
        let db = file.open().await;
        add(&db, "2028-02-29", "Khác", 1, "giữ").await;
        add(&db, "2028-02-29", "Khác", 2, "xóa").await;
        let id = read(&db, "2028-02").await.expenses[0].id;

        assert_eq!(delete(&db, id).await, StatusCode::NO_CONTENT);
        assert_eq!(delete(&db, id).await, StatusCode::NOT_FOUND);
        let month = read(&db, "2028-02").await;
        assert_eq!((month.total, month.expenses.len()), (1, 1));
    }

    #[tokio::test]
    async fn editing_changes_one_expense_and_rejects_bad_values() {
        let file = TempDb::new("edit");
        let db = file.open().await;
        add(&db, "2026-12-01", "Khác", 1, "giữ").await;
        add(&db, "2026-12-02", "Khác", 45, "sai").await;
        let path = format!("/expenses/{}", read(&db, "2026-12").await.expenses[0].id);

        for bad in [
            json("2026-02-30", "Khác", 1, ""),
            json("2026-12-02", "Linh tinh", 1, ""),
            json("2026-12-02", "Khác", 0, ""),
        ] {
            let status = send_json(&db, "PUT", &path, bad).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
        assert_eq!(read(&db, "2026-12").await.total, 46);

        let good = json("2026-11-30", "Ăn uống", 45_000, "đúng");
        let status = send_json(&db, "PUT", &path, good.clone()).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(read(&db, "2026-12").await.total, 1);
        let moved = &read(&db, "2026-11").await.expenses[0];
        assert_eq!((moved.amount, moved.note.as_str()), (45_000, "đúng"));

        let status = send_json(&db, "PUT", "/expenses/999", good).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_limit_can_be_set_replaced_and_removed() {
        let file = TempDb::new("limit");
        let db = file.open().await;
        assert_eq!(read(&db, "2026-12").await.limit, None);
        for (body, status, limit) in [
            ("5000000", StatusCode::NO_CONTENT, Some(5_000_000)),
            ("3000000", StatusCode::NO_CONTENT, Some(3_000_000)),
            ("0", StatusCode::BAD_REQUEST, Some(3_000_000)),
            ("null", StatusCode::NO_CONTENT, None),
        ] {
            let body = format!(r#"{{"amount": {body}}}"#);
            assert_eq!(send_json(&db, "PUT", "/limit", body).await, status);
            assert_eq!(read(&db, "2026-12").await.limit, limit);
        }
    }

    #[tokio::test]
    async fn any_saved_expense_can_be_exported() {
        let file = TempDb::new("export");
        let db = file.open().await;
        // Ngày trước 1900 và ghi chú giống công thức là hai trường hợp Excel xử lý khác.
        for (date, note) in [("1899-12-31", "cũ"), ("1899-12-30", "=1+1")] {
            add(&db, date, "Khác", MAX_AMOUNT, note).await;
        }
        let request = Request::get("/export?month=1899-12")
            .body(Body::empty())
            .unwrap();
        let response = send(&db, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1_000_000).await.unwrap();
        assert!(body.starts_with(b"PK"));
    }

    // Các test dưới dùng năm 2096 để ngày thật của máy không làm khoản nào tới hạn.

    fn rent(day: i64, amount: i64) -> NewRecurring {
        NewRecurring {
            day,
            category: "Nhà cửa".to_string(),
            amount,
            note: "tiền nhà".to_string(),
        }
    }

    async fn saved(db: &SqlitePool) -> Vec<(String, i64)> {
        sqlx::query_as("SELECT date, amount FROM expenses ORDER BY date, id")
            .fetch_all(db)
            .await
            .unwrap()
    }

    fn row(date: &str, amount: i64) -> (String, i64) {
        (date.to_string(), amount)
    }

    #[tokio::test]
    async fn missed_months_are_recorded_once_on_the_last_day_of_short_months() {
        let file = TempDb::new("catch-up");
        let db = file.open().await;
        add_recurring(&db, "2096-01-10", rent(31, 5)).await.unwrap();
        record_due(&db, "2096-01-30").await.unwrap();
        assert_eq!(saved(&db).await, []);

        // Nhiều tab mở cùng lúc sau ba tháng server nghỉ.
        let tabs: Vec<_> = (0..8)
            .map(|_| {
                let db = db.clone();
                tokio::spawn(async move { record_due(&db, "2096-04-30").await })
            })
            .collect();
        for tab in tabs {
            tab.await.unwrap().unwrap();
        }
        db.close().await;
        let db = file.open().await;
        record_due(&db, "2096-04-30").await.unwrap();
        let expected = ["2096-01-31", "2096-02-29", "2096-03-31", "2096-04-30"];
        assert_eq!(saved(&db).await, expected.map(|date| row(date, 5)));
    }

    #[tokio::test]
    async fn a_deleted_recurring_expense_stays_deleted_and_can_be_restored() {
        let file = TempDb::new("restore");
        let db = file.open().await;
        add_recurring(&db, "2096-03-05", rent(5, 7)).await.unwrap();
        record_due(&db, "2096-03-05").await.unwrap();
        let id = read(&db, "2096-03").await.expenses[0].id;

        assert_eq!(delete(&db, id).await, StatusCode::NO_CONTENT);
        record_due(&db, "2096-03-31").await.unwrap();
        assert_eq!(saved(&db).await, []);

        // Nút Hoàn tác gửi lại khoản vừa xóa.
        add(&db, "2096-03-05", "Nhà cửa", 7, "tiền nhà").await;
        record_due(&db, "2096-03-31").await.unwrap();
        assert_eq!(saved(&db).await, [row("2096-03-05", 7)]);
    }

    #[tokio::test]
    async fn changing_a_recurring_expense_only_affects_later_ones() {
        let file = TempDb::new("change");
        let db = file.open().await;
        // Ngày 5 đã qua nên bắt đầu từ tháng sau. Sửa thành ngày 20 thì kịp tháng này.
        add_recurring(&db, "2096-03-10", rent(5, 1)).await.unwrap();
        record_due(&db, "2096-03-10").await.unwrap();
        assert_eq!(saved(&db).await, []);
        let changed = change_recurring(&db, "2096-03-10", 1, rent(20, 2)).await;
        assert_eq!(changed.unwrap(), 1);
        record_due(&db, "2096-03-20").await.unwrap();

        // Tháng 3 đã ghi, nên dời sang ngày 25 không ghi thêm lần nữa.
        change_recurring(&db, "2096-03-21", 1, rent(25, 3))
            .await
            .unwrap();
        record_due(&db, "2096-04-25").await.unwrap();
        let expected = [row("2096-03-20", 2), row("2096-04-25", 3)];
        assert_eq!(saved(&db).await, expected);

        let request = || Request::delete("/recurring/1").body(Body::empty()).unwrap();
        assert_eq!(send(&db, request()).await.status(), StatusCode::NO_CONTENT);
        assert_eq!(send(&db, request()).await.status(), StatusCode::NOT_FOUND);
        record_due(&db, "2096-12-31").await.unwrap();
        assert_eq!(saved(&db).await, expected);
    }

    #[tokio::test]
    async fn recurring_expenses_are_checked_and_listed() {
        let file = TempDb::new("recurring");
        let db = file.open().await;
        let body = |day: i64, category: &str, amount: i64| {
            format!(
                r#"{{"day": {day}, "category": {category:?}, "amount": {amount}, "note": " mạng "}}"#
            )
        };
        for bad in [
            body(0, "Khác", 1),
            body(32, "Khác", 1),
            body(1, "Linh tinh", 1),
            body(1, "Khác", 0),
        ] {
            let status = send_json(&db, "POST", "/recurring", bad).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
        let good = body(15, "Khác", 9);
        let status = send_json(&db, "PUT", "/recurring/1", good.clone()).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let status = send_json(&db, "POST", "/recurring", good).await;
        assert_eq!(status, StatusCode::CREATED);

        let request = Request::get("/recurring").body(Body::empty()).unwrap();
        let body = to_bytes(send(&db, request).await.into_body(), 100_000)
            .await
            .unwrap();
        let list: Vec<Recurring> = Json::from_bytes(&body).unwrap().0;
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].day, list[0].note.as_str()), (15, "mạng"));
    }

    #[tokio::test]
    async fn an_older_database_keeps_its_data() {
        let file = TempDb::new("older");
        let options = SqliteConnectOptions::new()
            .filename(&file.0)
            .create_if_missing(true);
        let old = SqlitePool::connect_with(options).await.unwrap();
        for statement in [
            "CREATE TABLE expenses (id INTEGER PRIMARY KEY AUTOINCREMENT, date TEXT NOT NULL,
             category TEXT NOT NULL, amount INTEGER NOT NULL, note TEXT NOT NULL)",
            "CREATE TABLE spending_limit (id INTEGER PRIMARY KEY CHECK (id = 1), amount INTEGER NOT NULL)",
            "INSERT INTO expenses VALUES (4, '2096-01-02', 'Khác', 45, 'cũ')",
            "INSERT INTO spending_limit VALUES (1, 100)",
        ] {
            sqlx::query(statement).execute(&old).await.unwrap();
        }
        old.close().await;

        let db = file.open().await;
        add_recurring(&db, "2096-01-03", rent(3, 5)).await.unwrap();
        record_due(&db, "2096-01-03").await.unwrap();
        let month = read(&db, "2096-01").await;
        assert_eq!((month.total, month.limit), (50, Some(100)));
        assert_eq!((month.expenses[1].id, month.expenses[1].amount), (4, 45));
    }

    #[test]
    fn the_page_offers_exactly_the_known_categories() {
        for category in CATEGORIES {
            assert!(
                PAGE.contains(&format!("<option>{category}</option>")),
                "{category}"
            );
        }
        assert_eq!(PAGE.matches("<option").count(), CATEGORIES.len());
    }
}
