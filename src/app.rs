use std::collections::HashMap;
use std::fmt::Display;
use std::path::Path as FilePath;

use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse};
use axum::routing::{get, put};
use axum::{Json, Router};
use rust_xlsxwriter::{ExcelDateTime, Format, Workbook, XlsxError};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;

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
const MAX_AMOUNT: i64 = 100_000_000_000;
const MAX_NOTE_LENGTH: usize = 200;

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
        .with_state(db)
}

/// Kiểm tra khoản chi và bỏ khoảng trắng thừa ở ghi chú.
async fn check(db: &SqlitePool, mut expense: NewExpense) -> Result<NewExpense, Failure> {
    let bad = |message| Err((StatusCode::BAD_REQUEST, message));
    check_amount(expense.amount)?;
    if !CATEGORIES.contains(&expense.category.as_str()) {
        return bad("Không có loại chi này");
    }
    expense.note = expense.note.trim().to_string();
    if expense.note.chars().count() > MAX_NOTE_LENGTH {
        return bad("Ghi chú dài tối đa 200 ký tự");
    }
    // SQLite đổi ngày không có thật thành ngày khác (30/2 thành 2/3), nên ngày đúng là ngày giữ nguyên.
    let real_date: bool = sqlx::query_scalar("SELECT date(?1) IS ?1")
        .bind(&expense.date)
        .fetch_one(db)
        .await
        .map_err(server_error)?;
    if !real_date {
        return bad("Ngày không hợp lệ");
    }
    Ok(expense)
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
fn plain(text: &str) -> String {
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
            'đ' => 'd',
            _ => letter,
        })
        .collect()
}

async fn export(
    State(db): State<SqlitePool>,
    Query(MonthQuery { month }): Query<MonthQuery>,
) -> Result<impl IntoResponse, Failure> {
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
