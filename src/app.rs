use std::path::Path as FilePath;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Html;
use axum::routing::{delete, get};
use axum::{Json, Router};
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

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct CategoryTotal {
    category: String,
    total: i64,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Month {
    total: i64,
    /// Loại chi nhiều nhất trước.
    categories: Vec<CategoryTotal>,
    /// Ngày gần nhất trước.
    expenses: Vec<Expense>,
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
    Ok(db)
}

pub fn router(db: SqlitePool) -> Router {
    Router::new()
        .route("/", get(Html(PAGE)))
        .route("/expenses", get(month).post(create))
        .route("/expenses/{id}", delete(remove))
        .with_state(db)
}

async fn create(
    State(db): State<SqlitePool>,
    Json(new): Json<NewExpense>,
) -> Result<StatusCode, Failure> {
    let bad = |message| Err((StatusCode::BAD_REQUEST, message));
    if !(1..=MAX_AMOUNT).contains(&new.amount) {
        return bad("Số tiền phải từ 1 đồng đến 100 tỷ đồng");
    }
    if !CATEGORIES.contains(&new.category.as_str()) {
        return bad("Không có loại chi này");
    }
    let note = new.note.trim();
    if note.chars().count() > MAX_NOTE_LENGTH {
        return bad("Ghi chú dài tối đa 200 ký tự");
    }
    // SQLite đổi ngày không có thật thành ngày khác (30/2 thành 2/3), nên chỉ lưu khi ngày giữ nguyên.
    let saved = sqlx::query(
        "INSERT INTO expenses (date, category, amount, note)
         SELECT ?1, ?2, ?3, ?4 WHERE date(?1) = ?1",
    )
    .bind(&new.date)
    .bind(&new.category)
    .bind(new.amount)
    .bind(note)
    .execute(&db)
    .await
    .map_err(database_error)?;
    if saved.rows_affected() == 0 {
        return bad("Ngày không hợp lệ");
    }
    Ok(StatusCode::CREATED)
}

async fn month(
    State(db): State<SqlitePool>,
    Query(MonthQuery { month }): Query<MonthQuery>,
) -> Result<Json<Month>, Failure> {
    let rows: Vec<(i64, String, String, i64, String)> = sqlx::query_as(
        "SELECT id, date, category, amount, note FROM expenses
         WHERE substr(date, 1, 7) = ? ORDER BY date DESC, id DESC",
    )
    .bind(month)
    .fetch_all(&db)
    .await
    .map_err(database_error)?;

    let expenses: Vec<Expense> = rows
        .into_iter()
        .map(|(id, date, category, amount, note)| Expense {
            id,
            date,
            category,
            amount,
            note,
        })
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
        })
        .filter(|category| category.total > 0)
        .collect();
    categories.sort_by_key(|category| -category.total);
    Ok(Json(Month {
        total: expenses.iter().map(|expense| expense.amount).sum(),
        categories,
        expenses,
    }))
}

async fn remove(State(db): State<SqlitePool>, Path(id): Path<i64>) -> Result<StatusCode, Failure> {
    let removed = sqlx::query("DELETE FROM expenses WHERE id = ?")
        .bind(id)
        .execute(&db)
        .await
        .map_err(database_error)?;
    if removed.rows_affected() == 0 {
        return Err((StatusCode::NOT_FOUND, "Không có khoản chi này"));
    }
    Ok(StatusCode::NO_CONTENT)
}

fn database_error(error: sqlx::Error) -> Failure {
    eprintln!("lỗi database: {error}");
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

    async fn add(
        db: &SqlitePool,
        date: &str,
        category: &str,
        amount: i64,
        note: &str,
    ) -> StatusCode {
        let body = format!(
            r#"{{"date": {date:?}, "category": {category:?}, "amount": {amount}, "note": {note:?}}}"#
        );
        let request = Request::post("/expenses")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body))
            .unwrap();
        send(db, request).await.status()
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
            ("2027-12-01", "Khác", 1, "năm sau"),
        ] {
            let status = add(&db, date, category, amount, note).await;
            assert_eq!(status, StatusCode::CREATED);
        }
        db.close().await;

        let month = read(&file.open().await, "2026-12").await;
        assert_eq!(month.total, 95_000);
        let categories: Vec<_> = month
            .categories
            .iter()
            .map(|c| (c.category.as_str(), c.total))
            .collect();
        assert_eq!(categories, [("Ăn uống", 65_000), ("Đi lại", 30_000)]);
        let notes: Vec<_> = month.expenses.iter().map(|e| e.note.as_str()).collect();
        assert_eq!(notes, ["bún bò, \"đặc biệt\"", "", "xe ôm"]);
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
