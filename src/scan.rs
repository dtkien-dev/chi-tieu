//! Đọc ảnh giao dịch hoặc hóa đơn thành số tiền, ngày, ghi chú và loại.
//! Ghi sai tiền tệ hơn không điền, nên có gì mâu thuẫn thì để trống.

use serde::Serialize;

use crate::app::{MAX_AMOUNT, MAX_NOTE_LENGTH, plain};

/// Một hàng chữ trong ảnh, chia thành các ô từ trái sang phải.
pub type Row = Vec<String>;

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Scan {
    amount: Option<i64>,
    date: Option<String>,
    category: Option<&'static str>,
    note: String,
    /// Mọi số tiền thấy trong ảnh, để chọn lại khi đoán sai.
    amounts: Vec<Found>,
    /// Lý do ảnh này không phải khoản chi. Khi có thì các mục khác để trống.
    refused: Option<&'static str>,
}

#[derive(Debug, PartialEq, Serialize)]
struct Found {
    amount: i64,
    /// Chữ đứng cạnh số tiền trong ảnh.
    label: String,
}

/// Một mẩu chữ và vị trí trong ảnh. Tọa độ từ 0 đến 1, gốc ở góc dưới bên trái.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
struct Piece {
    text: String,
    left: f64,
    middle: f64,
    width: f64,
    height: f64,
    /// Độ nghiêng của dòng chữ.
    slope: f64,
}

#[cfg(not(target_os = "macos"))]
pub fn read_image(_: &[u8]) -> Result<Vec<Row>, &'static str> {
    Err("Đọc ảnh chỉ dùng được trên macOS")
}

#[cfg(target_os = "macos")]
pub fn read_image(image: &[u8]) -> Result<Vec<Row>, &'static str> {
    use objc2::AnyThread;
    use objc2::rc::autoreleasepool;
    use objc2_foundation::{NSArray, NSData, NSDictionary, ns_string};
    use objc2_vision::{VNImageRequestHandler, VNRecognizeTextRequest, VNRequest};

    autoreleasepool(|_| {
        let request = VNRecognizeTextRequest::new();
        request.setRecognitionLanguages(&NSArray::from_slice(&[
            ns_string!("vi-VT"),
            ns_string!("en-US"),
        ]));
        let handler = VNImageRequestHandler::initWithData_options(
            VNImageRequestHandler::alloc(),
            &NSData::with_bytes(image),
            &NSDictionary::new(),
        );
        let requests: &[&VNRequest] = &[&request];
        handler
            .performRequests_error(&NSArray::from_slice(requests))
            .map_err(|_| "Không đọc được ảnh này. Hãy dùng ảnh JPG, PNG hoặc HEIC.")?;
        let pieces = request
            .results()
            .map(|lines| lines.to_vec())
            .unwrap_or_default()
            .iter()
            .filter_map(|line| {
                let readings: Vec<String> = line
                    .topCandidates(10)
                    .to_vec()
                    .iter()
                    .map(|reading| reading.string().to_string())
                    .collect();
                let text = mark_doubts(&readings)?;
                // SAFETY: chỉ đọc thuộc tính của kết quả đã có.
                let (left, right, bottom) =
                    unsafe { (line.topLeft(), line.topRight(), line.bottomLeft()) };
                let width = (right.x - left.x).max(f64::EPSILON);
                Some(Piece {
                    text,
                    left: left.x,
                    middle: (left.y + bottom.y) / 2.0,
                    width,
                    height: left.y - bottom.y,
                    slope: (right.y - left.y) / width,
                })
            })
            .collect();
        Ok(rows(pieces))
    })
}

/// Chữ số đọc không chắc.
const DOUBT: char = '\u{fffd}';

/// Lấy cách đọc đầu tiên, chữ số nào có cách đọc khác thì thành `DOUBT`. Ảnh mờ làm 350.000 và 380.000
/// giống nhau mà Vision vẫn báo chắc chắn cả hai.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn mark_doubts(readings: &[String]) -> Option<String> {
    let mut text: Vec<char> = readings.first()?.chars().collect();
    for other in &readings[1..] {
        if other.chars().count() == text.len() {
            for (letter, other) in text.iter_mut().zip(other.chars()) {
                if letter.is_ascii_digit() && other.is_ascii_digit() && *letter != other {
                    *letter = DOUBT;
                }
            }
        }
    }
    Some(text.into_iter().collect())
}

/// Ghép các mẩu chữ cùng dòng, kể cả khi ảnh chụp nghiêng.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn rows(mut pieces: Vec<Piece>) -> Vec<Row> {
    // Mẩu chữ dài cho độ nghiêng đúng hơn mẩu ngắn.
    pieces.sort_by(|a, b| b.width.total_cmp(&a.width));
    let mut slopes: Vec<f64> = pieces[..pieces.len().div_ceil(2)]
        .iter()
        .map(|piece| piece.slope)
        .collect();
    slopes.sort_by(f64::total_cmp);
    let slope = slopes.get(slopes.len() / 2).copied().unwrap_or(0.0);
    for piece in &mut pieces {
        piece.middle -= slope * piece.left;
    }
    pieces.sort_by(|a, b| b.middle.total_cmp(&a.middle));
    let mut rows: Vec<Vec<Piece>> = Vec::new();
    for piece in pieces {
        match rows.last_mut() {
            Some(row) if row[0].middle - piece.middle < row[0].height.min(piece.height) / 2.0 => {
                row.push(piece);
            }
            _ => rows.push(vec![piece]),
        }
    }
    rows.into_iter()
        .map(|mut row| {
            row.sort_by(|a, b| a.left.total_cmp(&b.left));
            let mut cells: Row = Vec::new();
            for piece in row {
                // Đơn vị tiền đứng riêng thì thuộc về số bên trái.
                match cells.last_mut() {
                    Some(cell)
                        if ["d", "₫", "vnd"].contains(&plain(piece.text.trim()).as_str()) =>
                    {
                        cell.push(' ');
                        cell.push_str(&piece.text);
                    }
                    _ => cells.push(piece.text),
                }
            }
            cells
        })
        .collect()
}

/// `today` dạng 2026-12-31: ngày sau hôm nay không phải ngày giao dịch.
pub fn understand(rows: &[Row], today: &str) -> Scan {
    let moneys = moneys(rows);
    // Có chữ số không chắc nghĩa là ảnh mờ: Vision có thể bỏ sót cả dòng, như "không thành công".
    let blurry = rows.iter().flatten().any(|cell| cell.contains(DOUBT));
    let amount = choose(&moneys).filter(|_| !blurry);
    if let Some(refused) = refusal(rows, &moneys, amount) {
        return Scan {
            refused: Some(refused),
            ..Scan::default()
        };
    }
    let note = note(rows);
    let mut amounts: Vec<Found> = Vec::new();
    for money in &moneys {
        if let Some(amount) = money.amount
            && amounts.iter().all(|found| found.amount != amount)
        {
            amounts.push(Found {
                amount,
                label: money.label.chars().take(60).collect(),
            });
        }
    }
    Scan {
        amount,
        date: date(rows, today),
        category: category(rows, &note),
        note: note.replace(DOUBT, "?"),
        amounts,
        refused: None,
    }
}

// ---- Số tiền ----

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Rank {
    /// Số tài khoản, mã giao dịch: không phải tiền.
    Code,
    /// Số dư, phí, giảm giá, tiền khách đưa: là tiền nhưng không phải số đã chi.
    Other,
    /// Có số tiền nhưng không rõ là gì.
    Unknown,
    /// Không có nhãn, đứng riêng một hàng hoặc có dấu cộng trừ.
    Alone,
    Weak,
    Total,
    Final,
}

struct Money {
    /// `None`: có số tiền ở đây nhưng đọc không rõ.
    amount: Option<i64>,
    sign: Option<char>,
    rank: Rank,
    label: String,
    /// Khoản giảm giá, nằm sau tổng thì tổng đó chưa phải số phải trả.
    discount: bool,
}

/// Số tiền ở vị trí `start..end` của một ô.
struct Token {
    amount: Option<i64>,
    sign: Option<char>,
    currency: bool,
    /// Có dấu chấm hoặc phẩy ngăn hàng nghìn.
    grouped: bool,
    start: usize,
    end: usize,
}

const FINAL: &[&str] = &[
    "tong thanh toan",
    "tong so tien thanh toan",
    "tong tien thanh toan",
    "so tien thanh toan",
    "can thanh toan",
    "phai thanh toan",
    "can tra",
    "phai tra",
    "thuc tra",
    "phai thu",
    "sau giam",
    "sau khi giam",
    "sau khuyen mai",
    "grand total",
];
const TOTAL: &[&str] = &[
    "so tien",
    "tong cong",
    "tong tien",
    "tong hoa don",
    "gia tri giao dich",
    "thanh toan",
    "chuyen tien",
    "total",
    "amount",
];
const WEAK: &[&str] = &["tong", "thanh tien", "cong"];
const DISCOUNT: &[&str] = &[
    "giam",
    "khuyen mai",
    "chiet khau",
    "uu dai",
    "voucher",
    "discount",
];
const OTHER: &[&str] = &[
    "so du",
    "sd",
    "sdc",
    "balance",
    "phi",
    "fee",
    "han muc",
    "hoan tien",
    "cashback",
    "tiet kiem",
    "tien mat",
    "cash",
    "khach dua",
    "khach tra",
    "tien nhan",
    "tien thua",
    "tien thoi",
    "tra lai",
    "thoi lai",
    "change",
    "con lai",
    "tam tinh",
    "subtotal",
    "tien hang",
    "truoc giam",
    "don gia",
    "vat",
    "tien thue",
    "thue gtgt",
    "diem",
    "usd",
    "ty gia",
];
const CODE: &[&str] = &[
    "ma",
    "so tai khoan",
    "tai khoan",
    "stk",
    "tk",
    "so the",
    "tham chieu",
    "dien thoai",
    "sdt",
    "dt",
    "tel",
    "hotline",
    "mst",
    "so hoa don",
    "so hd",
    "so gd",
    "cccd",
    "cmnd",
    "ref",
];
const NOTE: &[&str] = &[
    "noi dung chuyen khoan",
    "noi dung giao dich",
    "noi dung chuyen tien",
    "noi dung thanh toan",
    "noi dung ck",
    "noi dung",
    "loi nhan",
    "tin nhan",
    "dien giai",
    "ghi chu",
    "mo ta",
    "nd",
];

/// Có một trong các cụm từ, tính theo từ trọn vẹn.
fn has(text: &str, phrases: &[&str]) -> bool {
    let words = words(text);
    phrases
        .iter()
        .any(|phrase| words.contains(&format!(" {phrase} ")))
}

/// Chữ thường không dấu, mỗi từ cách nhau một khoảng trắng, có khoảng trắng ở hai đầu.
fn words(text: &str) -> String {
    let text = plain(text);
    let words: Vec<&str> = text
        .split(|letter: char| !letter.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    format!(" {} ", words.join(" "))
}

fn rank(label: &str) -> Rank {
    // "Tổng tiền (đã gồm VAT)": phần giải thích không đổi nghĩa của nhãn.
    let label = words(label.split('(').next().unwrap_or_default());
    let label = [" da bao gom ", " bao gom ", " da gom "]
        .iter()
        .fold(label.as_str(), |label, cut| {
            label.split(cut).next().unwrap_or_default()
        });
    if has(label, &["sau giam", "sau khi giam", "sau khuyen mai"]) {
        Rank::Final
    } else if has(label, OTHER) || has(label, DISCOUNT) {
        Rank::Other
    } else if has(label, FINAL) {
        Rank::Final
    } else if has(label, TOTAL) {
        Rank::Total
    } else if has(label, WEAK) {
        Rank::Weak
    } else if has(label, CODE) {
        Rank::Code
    } else {
        Rank::Unknown
    }
}

fn moneys(rows: &[Row]) -> Vec<Money> {
    let parsed: Vec<Vec<Vec<Token>>> = rows
        .iter()
        .map(|row| row.iter().map(|cell| tokens(cell)).collect())
        .collect();
    let has_money = |row: usize| parsed[row].iter().any(|cell| !cell.is_empty());
    // Hàng chỉ có tiền, không có chữ nào khác.
    let bare = |row: usize| {
        has_money(row)
            && rows[row].iter().zip(&parsed[row]).all(|(cell, tokens)| {
                cell.chars().enumerate().all(|(index, letter)| {
                    !letter.is_alphanumeric()
                        || tokens
                            .iter()
                            .any(|token| (token.start..token.end).contains(&index))
                })
            })
    };
    let label_only = |row: usize| row < rows.len() && !has_money(row);

    let mut moneys = Vec::new();
    for (r, row) in rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            let mut previous_end = 0;
            for token in &parsed[r][c] {
                let before: String = slice(cell, previous_end, token.start);
                previous_end = token.end;
                let left = [slice(cell, 0, token.start)];
                if left
                    .iter()
                    .chain(&row[..c])
                    .any(|text| note_at(text).is_some())
                {
                    continue;
                }
                let lettered = |text: &&String| text.chars().any(char::is_alphabetic);
                let label = Some(&before)
                    .filter(lettered)
                    .or_else(|| row[..c].iter().rev().find(lettered))
                    .cloned()
                    .or_else(|| {
                        // Nhãn ở hàng trên: cùng cột nếu hai hàng có số ô bằng nhau.
                        (r > 0 && bare(r) && label_only(r - 1)).then(|| {
                            let above = &rows[r - 1];
                            if above.len() == row.len() {
                                above[c].clone()
                            } else {
                                above.join(" ")
                            }
                        })
                    })
                    .unwrap_or_default();
                if note_at(&label).is_some() {
                    continue;
                }
                let mut rank = rank(&label);
                // Tin nhắn ngân hàng: "TK 0123 GD: -500,000VND".
                if rank == Rank::Code && token.currency {
                    rank = Rank::Unknown;
                }
                if rank == Rank::Code
                    || !token.grouped
                        && !token.currency
                        && (rank < Rank::Weak || token.amount.is_none_or(|amount| amount < 10_000))
                {
                    continue;
                }
                if rank == Rank::Unknown && (token.currency || token.sign.is_some()) {
                    // Nhãn nằm dưới số tiền, như thẻ hiện số dư.
                    let label_below = bare(r)
                        && label_only(r + 1)
                        && !(r + 2 < rows.len() && bare(r + 2))
                        && self::rank(&rows[r + 1].join(" ")) == Rank::Other;
                    if label_below {
                        rank = Rank::Other;
                    } else if bare(r) || token.sign.is_some() && token.currency {
                        rank = Rank::Alone;
                    }
                }
                moneys.push(Money {
                    amount: token.amount,
                    sign: token.sign,
                    rank,
                    discount: has(&label, DISCOUNT) && rank == Rank::Other,
                    label: label
                        .trim_matches(|letter: char| {
                            letter.is_whitespace() || ":-–|.,+".contains(letter)
                        })
                        .to_string(),
                });
            }
        }
    }
    moneys
}

fn slice(text: &str, start: usize, end: usize) -> String {
    text.chars().skip(start).take(end - start).collect()
}

/// Chỉ chọn khi mọi số tiền có nhãn mạnh nhất đều đọc rõ và bằng nhau.
fn choose(moneys: &[Money]) -> Option<i64> {
    let best = moneys
        .iter()
        .map(|money| money.rank)
        .filter(|rank| *rank >= Rank::Alone)
        .max()?;
    let first = moneys.iter().position(|money| money.rank == best)?;
    let amount = moneys[first].amount;
    let agreed = moneys.iter().all(|money| match money.rank {
        rank if rank == best => money.amount == amount,
        // Số lớn ở đầu ảnh, như -511.000đ, phải khớp với số có nhãn.
        Rank::Alone => money.amount == amount,
        // Không có nhãn để dựa vào mà còn số đọc không rõ.
        Rank::Unknown => best != Rank::Alone || money.amount.is_some(),
        _ => true,
    });
    let discounted_later = best < Rank::Final && moneys[first..].iter().any(|money| money.discount);
    amount.filter(|_| agreed && !discounted_later)
}

/// Các số tiền trong một ô.
fn tokens(cell: &str) -> Vec<Token> {
    // Đổi từng chữ một để vị trí khớp với chữ gốc.
    let text: Vec<char> = cell.chars().map(plain_letter).collect();
    let at = |index: usize| text.get(index).copied().unwrap_or(' ');
    let digit = |index: usize| at(index).is_ascii_digit() || at(index) == DOUBT;
    let point = |index: usize| matches!(at(index), '.' | ',');
    let three = |index: usize| (0..3).all(|next| digit(index + next)) && !digit(index + 3);
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < text.len() {
        if !digit(index) {
            index += 1;
            continue;
        }
        let start = index;
        let mut end = start;
        while digit(end) {
            end += 1;
        }
        let long = end - start > 3;
        // Các nhóm ba số: 1.250.000, 1,250,000 hoặc 1 250 000. Vision hay lẫn dấu chấm với phẩy.
        let spaced = at(end) == ' ';
        while !long && (if spaced { at(end) == ' ' } else { point(end) }) && three(end + 1) {
            end += 4;
        }
        let number: String = text[start..end]
            .iter()
            .filter(|letter| **letter != ' ' && !matches!(letter, '.' | ','))
            .collect();
        // Phần lẻ bằng 0: 1,250,000.00. Cùng một dấu, như 1.250.00, thì là đọc thiếu số.
        let decimals = end - start > 3
            && !long
            && point(end)
            && at(end) != at(end - 4)
            && [1, 2].iter().all(|next| at(end + next) == '0')
            && !digit(end + 3);
        if decimals {
            end += 3;
        }
        // Đi hết cụm số để lần sau không bắt đầu từ giữa cụm.
        index = end;
        while digit(index) || point(index) && digit(index + 1) {
            index += 1;
        }
        let grouped = (start..index).any(|index| point(index) && three(index + 1));

        let mut before: String = text[..start].iter().collect();
        let prefixed = before.trim_end().ends_with("vnd");
        if prefixed {
            before.truncate(before.trim_end().len() - 3);
        }
        // Dấu đứng rời chỉ tính khi ở đầu ô, để "Topping + 5.000" không thành tiền vào.
        if before.trim().chars().count() == 1 {
            before = before.trim().to_string();
        }
        let sign = match before.chars().last() {
            Some('+') => Some('+'),
            Some('-' | '–' | '−' | '—') => Some('-'),
            _ => None,
        };
        if sign.is_some() {
            before.pop();
        }
        // Dính vào chữ hoặc số khác thì là mã, không phải tiền.
        let code = before.ends_with(|letter: char| {
            letter.is_alphanumeric() || matches!(letter, '.' | ',' | '/' | '*' | '-' | '#' | '$')
        }) || number.starts_with('0')
            || long && grouped;

        let next = end + usize::from(at(end) == ' ');
        let unit = ["vnd", "dong", "d", "₫"].iter().find_map(|unit| {
            let after = next + unit.chars().count();
            let matches = unit.chars().eq((next..after).map(at));
            (matches && !at(after).is_alphanumeric()).then_some(after)
        });
        // "1 250.000" hay "1.250 .000" có thể là 1.250.000 bị đọc rời.
        let split = sign.is_none()
            && before.split_whitespace().last().is_some_and(|word| {
                word.len() <= 3 && word.chars().all(|letter| letter.is_ascii_digit())
            })
            || unit.is_none()
                && (at(end) == ' '
                    && (point(end + 1) || grouped && three(end + 1) && !point(end + 4))
                    || point(end) && at(end + 1) == ' ' && digit(end + 2));
        let glued = unit.is_none()
            && (at(end).is_alphanumeric() || matches!(at(end), '%' | '$' | '/' | ':' | '*' | '-'));
        let clear = index == end && !split && !glued;
        end = unit.unwrap_or(end);
        index = index.max(end);

        let currency = prefixed || unit.is_some();
        if !code && (currency || grouped || clear) {
            tokens.push(Token {
                amount: number
                    .parse()
                    .ok()
                    .filter(|amount| clear && (1..=MAX_AMOUNT).contains(amount)),
                sign,
                currency,
                grouped,
                start: before.chars().count(),
                end,
            });
        }
    }
    tokens
}

fn plain_letter(letter: char) -> char {
    plain(letter.encode_utf8(&mut [0; 4]))
        .chars()
        .next()
        .unwrap_or(' ')
}

// ---- Ảnh không phải khoản chi ----

const RECEIVED: &[&str] = &[
    "nhan tien",
    "da nhan",
    "vua nhan",
    "nhan duoc",
    "nhan chuyen khoan",
    "tien vao",
    "tien den",
    "chuyen khoan den",
    "ghi co",
    "bao co",
    "received",
];
/// "Người nhận tiền", "Tài khoản nhận tiền" là bên kia nhận.
const RECEIVER: &[&str] = &[
    "nguoi",
    "nguoi nhan",
    "nguoi nhan da",
    "tai khoan",
    "ngan hang",
    "ten",
    "ben",
    "don vi",
    "noi",
];

fn refusal(rows: &[Row], moneys: &[Money], amount: Option<i64>) -> Option<&'static str> {
    // Bỏ nội dung chuyển khoản: "hoàn tiền ăn trưa" là chữ người dùng tự gõ.
    let texts: Vec<String> = rows
        .iter()
        .map(|row| {
            let row = row.join(" | ");
            let end = note_at(&row).map_or(usize::MAX, |(start, _)| start);
            words(&row.chars().take(end).collect::<String>())
        })
        .collect();
    if texts.iter().any(|text| {
        has(
            text,
            &["that bai", "khong thanh cong", "da huy", "bi tu choi"],
        )
    }) {
        return Some("Giao dịch trong ảnh không thành công nên không điền.");
    }
    let received = texts.iter().any(|text| {
        RECEIVED.iter().any(|phrase| {
            text.split_once(&format!(" {phrase} "))
                .is_some_and(|(before, _)| !RECEIVER.iter().any(|end| before.ends_with(end)))
        })
    });
    let signed = |sign| {
        moneys.iter().any(move |money| {
            money.sign == Some(sign)
                && money.rank >= Rank::Alone
                && (amount.is_none() || amount == money.amount)
        })
    };
    let added = signed('+') && !signed('-');
    (received || added)
        .then_some("Ảnh này có vẻ là tiền nhận vào, không phải khoản chi, nên không điền.")
}

// ---- Ghi chú ----

/// Vị trí bắt đầu nhãn nội dung và vị trí sau nhãn, tính theo chữ.
fn note_at(cell: &str) -> Option<(usize, usize)> {
    let text = plain(cell);
    NOTE.iter().find_map(|label| {
        text.match_indices(label).find_map(|(at, _)| {
            let start = text[..at].chars().count();
            let end = start + label.len();
            let before = text[..at].trim_end();
            let after = &text[at + label.len()..];
            let starts = at == 0 || text[..at].ends_with([' ', '.', ';', '|', ',']);
            // Nhãn ở giữa câu phải có dấu hai chấm, như "ND: tien nha" trong tin nhắn.
            let marked = after.trim_start().starts_with(':');
            let whole = !after.starts_with(char::is_alphanumeric);
            (whole && starts && (marked || before.is_empty() && *label != "nd"))
                .then_some((start, end))
        })
    })
}

fn note(rows: &[Row]) -> String {
    for (r, row) in rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            let Some((_, end)) = note_at(cell) else {
                continue;
            };
            let mut value: String = cell.chars().skip(end).collect();
            for next in &row[c + 1..] {
                value.push(' ');
                value.push_str(next);
            }
            let clean = |value: &str| {
                value
                    .trim_matches(|letter: char| letter.is_whitespace() || ":-–|".contains(letter))
                    .chars()
                    .take(MAX_NOTE_LENGTH)
                    .collect::<String>()
            };
            value = clean(&value);
            // Nhãn một hàng, nội dung ở hàng dưới.
            if value.is_empty()
                && let Some(below) = rows.get(r + 1)
                && !is_label(&below[0])
            {
                value = clean(&below.join(" "));
            }
            return value;
        }
    }
    String::new()
}

/// Bắt đầu bằng một nhãn khác. Không tính "chuyen tien", "thanh toan" vì nội dung hay mở đầu như vậy.
fn is_label(cell: &str) -> bool {
    let cell = words(cell);
    [
        OTHER,
        CODE,
        NOTE,
        &[
            "so tien",
            "tong",
            "ngay",
            "thoi gian",
            "trang thai",
            "nguoi nhan",
            "ngan hang",
            "hinh thuc",
        ],
    ]
    .concat()
    .iter()
    .any(|label| cell.starts_with(&format!(" {label} ")))
}

// ---- Ngày ----

fn date(rows: &[Row], today: &str) -> Option<String> {
    let mut labelled = Vec::new();
    let mut others = Vec::new();
    for (r, row) in rows.iter().enumerate() {
        let row = row.join(" | ");
        let text: Vec<char> = plain(&row).chars().collect();
        for (at, date) in dates(&text) {
            let mut before: String = text[..at].iter().collect();
            if note_at(&before).is_some() || date.as_str() > today {
                continue;
            }
            if !before.chars().any(char::is_alphabetic) && r > 0 {
                before = rows[r - 1].join(" ");
            }
            if has(&before, &["han", "sinh", "hieu luc", "hsd", "ky"]) || note_at(&before).is_some()
            {
                continue;
            }
            if has(
                &before,
                &["ngay", "thoi gian", "luc", "gio", "date", "time"],
            ) {
                labelled.push(date);
            } else {
                others.push(date);
            }
        }
    }
    let found = if labelled.is_empty() {
        others
    } else {
        labelled
    };
    let first = found.first()?;
    found
        .iter()
        .all(|date| date == first)
        .then(|| first.clone())
}

/// Các ngày có thật trong chữ, dạng 2026-12-31, và vị trí của chúng.
fn dates(text: &[char]) -> Vec<(usize, String)> {
    // Tách thành số và phần chữ ở giữa: "25/12/2026" là 25, "/", 12, "/", 2026.
    let mut numbers: Vec<(usize, usize)> = Vec::new();
    let mut index = 0;
    while index < text.len() {
        let length = text[index..]
            .iter()
            .take_while(|l| l.is_ascii_digit())
            .count();
        if length > 0 {
            numbers.push((index, index + length));
        }
        index += length.max(1);
    }
    let value = |(start, end): (usize, usize)| {
        text[start..end]
            .iter()
            .collect::<String>()
            .parse::<u32>()
            .unwrap_or(0)
    };
    let mut dates = Vec::new();
    for window in numbers.windows(3) {
        let [a, b, c] = [window[0], window[1], window[2]];
        let between = |from: usize, to: usize| {
            let gap: String = text[from..to].iter().collect();
            gap.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let gaps = (between(a.1, b.0), between(b.1, c.0));
        let length = |(start, end): (usize, usize)| end - start;
        // Số đứng sát trước hoặc sau thì đây là mã, không phải ngày.
        let joined = |index: Option<usize>| {
            index
                .and_then(|index| text.get(index))
                .is_some_and(|l| l.is_alphanumeric() || matches!(*l, '/' | '.' | DOUBT))
        };
        if joined(a.0.checked_sub(1))
            || text
                .get(c.1)
                .is_some_and(|l| l.is_alphanumeric() || matches!(*l, '/' | DOUBT))
        {
            continue;
        }
        let (day, month, year) = match (gaps.0.as_str(), gaps.1.as_str()) {
            ("/", "/") | ("-", "-") | (".", ".") if length(a) == 4 => (c, b, a),
            ("/", "/") | ("-", "-") if length(c) == 2 || length(c) == 4 => (a, b, c),
            (".", ".") if length(c) == 4 => (a, b, c),
            ("thang" | "thg", "nam" | "," | "" | ", nam" | "/") if length(c) == 4 => (a, b, c),
            _ => continue,
        };
        let year = if length(year) == 2 {
            2000 + value(year)
        } else {
            value(year)
        };
        let (day, month) = (value(day), value(month));
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let last = match month {
            2 => 28 + u32::from(leap),
            4 | 6 | 9 | 11 => 30,
            1..=12 => 31,
            _ => 0,
        };
        if year >= 2000 && (1..=last).contains(&day) {
            dates.push((a.0, format!("{year}-{month:02}-{day:02}")));
        }
    }
    dates
}

// ---- Loại ----

const CATEGORY_WORDS: &[(&str, &[&str])] = &[
    (
        "Ăn uống",
        &[
            "an sang",
            "an trua",
            "an toi",
            "an uong",
            "tien an",
            "tien com",
            "com tam",
            "com trua",
            "pho bo",
            "bun bo",
            "bun cha",
            "banh mi",
            "tra sua",
            "ca phe",
            "cafe",
            "coffee",
            "nha hang",
            "quan an",
            "grabfood",
            "shopeefood",
            "highlands",
        ],
    ),
    (
        "Đi lại",
        &[
            "taxi",
            "grabbike",
            "grabcar",
            "xang",
            "petrolimex",
            "gui xe",
            "ve xe",
            "ve tau",
            "ve may bay",
            "tien xe",
        ],
    ),
    (
        "Nhà cửa",
        &[
            "tien nha",
            "tien phong",
            "thue nha",
            "tien dien",
            "tien nuoc",
            "tien mang",
            "dien luc",
            "cap nuoc",
            "internet",
        ],
    ),
    (
        "Mua sắm",
        &[
            "sieu thi",
            "winmart",
            "coopmart",
            "bach hoa xanh",
            "shopee",
            "lazada",
            "tiki",
            "quan ao",
        ],
    ),
    (
        "Sức khỏe",
        &[
            "nha thuoc",
            "pharmacity",
            "benh vien",
            "phong kham",
            "tien thuoc",
            "kham benh",
        ],
    ),
    (
        "Giải trí",
        &[
            "cgv", "xem phim", "rap phim", "netflix", "spotify", "karaoke",
        ],
    ),
];

/// Chỉ điền khi mọi từ khóa tìm thấy đều thuộc một loại.
fn category(rows: &[Row], note: &str) -> Option<&'static str> {
    let text = if note.is_empty() {
        rows.iter()
            .map(|row| row.join(" | "))
            .collect::<Vec<_>>()
            .join(" | ")
    } else {
        note.to_string()
    };
    // "Tiền điện thoại" không phải tiền điện.
    let text = words(&text).replace(" dien thoai ", " ");
    let mut matched = CATEGORY_WORDS
        .iter()
        .filter(|(_, phrases)| has(&text, phrases))
        .map(|(category, _)| *category);
    let first = matched.next();
    first.filter(|_| matched.next().is_none())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TODAY: &str = "2026-12-31";

    /// Mỗi dòng một hàng, các ô cách nhau bằng "|".
    fn scan(text: &str) -> Scan {
        let rows: Vec<Row> = text
            .trim()
            .lines()
            .map(|line| {
                line.split('|')
                    .map(|cell| cell.trim().to_string())
                    .collect()
            })
            .collect();
        understand(&rows, TODAY)
    }

    fn amount(text: &str) -> Option<i64> {
        scan(text).amount
    }

    #[test]
    fn a_bank_transfer_fills_every_field() {
        let found = scan(
            "Giao dịch thành công
             1.250.000 VND
             14:05 25/12/2026
             Tài khoản nhận | 0123 456 789
             Nội dung | tien nha thang 12
             Phí giao dịch | 1.100 VND
             Số dư | 9.000.000 VND
             Mã giao dịch | 260.311.445",
        );
        assert_eq!(found.amount, Some(1_250_000));
        assert_eq!(found.date.as_deref(), Some("2026-12-25"));
        assert_eq!(found.note, "tien nha thang 12");
        assert_eq!(found.category, Some("Nhà cửa"));
        let amounts: Vec<_> = found
            .amounts
            .iter()
            .map(|f| (f.label.as_str(), f.amount))
            .collect();
        let expected = [
            ("Giao dịch thành công", 1_250_000),
            ("Phí giao dịch", 1_100),
            ("Số dư", 9_000_000),
        ];
        assert_eq!(amounts, expected);
    }

    #[test]
    fn wallets_and_messages_are_understood() {
        let wallet = scan(
            "Thanh toán thành công
             Số tiền | 50.000đ
             Khuyến mãi | -10.000đ
             Tổng thanh toán | 40.000đ
             Dịch vụ | GrabBike",
        );
        assert_eq!(
            (wallet.amount, wallet.category),
            (Some(40_000), Some("Đi lại"))
        );

        let message = scan(
            "TK 0123xxx789 GD: -500,000VND 24/12/26 14:05
             SD: 3,210,000VND. ND: tra no 200.000 ngay 01/12/2026",
        );
        assert_eq!(message.amount, Some(500_000));
        assert_eq!(message.date.as_deref(), Some("2026-12-24"));
        assert_eq!(message.note, "tra no 200.000 ngay 01/12/2026");
    }

    #[test]
    fn receipts_use_the_final_total_not_cash_or_change() {
        assert_eq!(
            amount(
                "Phở bò | 2 x 55.000 | 110.000
                 Tổng cộng | 110.000
                 Tiền khách đưa | 200.000
                 Tiền thối lại | 90.000"
            ),
            Some(110_000)
        );
        assert_eq!(
            amount(
                "Tổng tiền hàng | 230,000
                 Tổng cộng | 230,000
                 Giảm giá | -30,000
                 Khách cần trả | 200,000
                 Tiền mặt | 500,000"
            ),
            Some(200_000)
        );
    }

    #[test]
    fn unclear_amounts_are_left_blank_but_can_be_picked() {
        for text in [
            // Hai tổng khác nhau.
            "Số tiền | 500.000 VND
             Tổng tiền | 511.000 VND",
            // Giảm giá sau tổng mà không có số cuối cùng rõ ràng.
            "Tổng cộng | 549.000
             Giảm giá | 49.000
             Còn lại | 500.000",
            // Lịch sử có nhiều giao dịch.
            "Cà phê | -39.000đ
             Taxi | -120.000đ",
            // Không có nhãn và không có đơn vị tiền.
            "Bàn 5
             120.000
             35.000",
        ] {
            let found = scan(text);
            assert_eq!(found.amount, None, "{text}");
            assert_eq!(found.amounts.len(), text.matches("000").count(), "{text}");
        }
        // Chữ số đọc không chắc, kể cả ở chỗ khác trong ảnh.
        assert_eq!(amount("Số tiền | 3\u{fffd}0.000 VND"), None);
        assert_eq!(amount("Số tiền | 350.000 VND\nMã | 12\u{fffd}4"), None);
        assert_eq!(amount("Số tiền | 50.000đ\nTổng tiền | 40.000л"), None);
    }

    #[test]
    fn numbers_that_are_not_spending_are_ignored() {
        for text in [
            "Số dư khả dụng | 5.000.000 VND",
            "Số dư khả dụng\n5.000.000 VND",
            "5.000.000 VND\nSố dư khả dụng",
            "Phí chuyển tiền | 11.000 VND",
            "Số tài khoản | 190.312.345.678",
            "Mã giao dịch | FT26.123.456",
            "Điện thoại | 0912.345.678",
            "Hotline: 1900.123.456",
            "Nội dung | tra 500.000 VND",
        ] {
            assert_eq!(amount(text), None, "{text}");
        }
    }

    #[test]
    fn amounts_are_read_in_every_common_style() {
        for (text, expected) in [
            ("1.250.000", Some(1_250_000)),
            ("1,250,000", Some(1_250_000)),
            ("1,250,000.00 VND", Some(1_250_000)),
            ("-1.250.000đ", Some(1_250_000)),
            ("- 1.250.000 ₫", Some(1_250_000)),
            ("VND 1,250,000", Some(1_250_000)),
            ("₫1.250.000", Some(1_250_000)),
            ("1.250.000VNĐ", Some(1_250_000)),
            ("1 250 000 đồng", Some(1_250_000)),
            ("1250000", Some(1_250_000)),
            ("45.50", None),
            ("1.250.00", None),
            ("1.250.0001", None),
            ("1 250.000", None),
            ("1.250 .000", None),
            ("$45,000", None),
            ("250.000.000.000", None),
            ("0đ", None),
        ] {
            assert_eq!(amount(&format!("Số tiền | {text}")), expected, "{text}");
        }
    }

    #[test]
    fn money_received_and_failed_payments_are_refused() {
        for text in [
            "Nhận tiền thành công\n+1.000.000 VND",
            "TK 0123 GD: +2,500,000VND 24/12/26 09:00\nSD: 5,710,000VND",
            "Bạn đã nhận được 700.000đ từ LE GIA",
            "Tiền vào tài khoản\n8.000.000 VND",
            "Giao dịch không thành công\n400.000đ",
        ] {
            let found = scan(text);
            assert!(found.refused.is_some(), "{text}");
            assert_eq!((found.amount, found.amounts.len()), (None, 0), "{text}");
        }
        // Các chữ này cũng có trong ảnh chuyển tiền đi.
        for text in [
            "Tên người nhận tiền | LE GIA\nSố tiền | 90.000đ",
            "Số tiền | 90.000đ\nNội dung | hoan tien an, da nhan du",
            "- 90.000đ\nHoàn tiền | +2.000đ",
            "Số tiền | 90.000đ\nNgười nhận đã nhận được tiền",
        ] {
            assert_eq!(amount(text), Some(90_000), "{text}");
        }
    }

    #[test]
    fn dates_must_be_real_past_and_unambiguous() {
        for (text, expected) in [
            ("25/12/2026 14:05", Some("2026-12-25")),
            ("14:05 25-12-26", Some("2026-12-25")),
            ("25.12.2026", Some("2026-12-25")),
            ("2026-12-25", Some("2026-12-25")),
            ("Ngày 5 tháng 12 năm 2026", Some("2026-12-05")),
            ("05 thg 12, 2026", Some("2026-12-05")),
            ("29/02/2024", Some("2024-02-29")),
            ("29/02/2026", None),
            ("12/25/2026", None),
            ("01/01/2027", None),
            ("25/12", None),
            ("2\u{fffd}/12/2026", None),
            ("01/12/2026 | 02/12/2026", None),
            ("Hạn sử dụng: 01/12/2026", None),
            (
                "Ngày giao dịch: 01/12/2026 | Ngày hết hạn: 05/12/2026",
                Some("2026-12-01"),
            ),
        ] {
            assert_eq!(scan(text).date.as_deref(), expected, "{text}");
        }
    }

    #[test]
    fn a_note_can_be_beside_or_below_its_label() {
        for (text, expected) in [
            ("Nội dung: DO GIA chuyen tien", "DO GIA chuyen tien"),
            ("Nội dung chuyển khoản | an trua", "an trua"),
            ("Nội dung\nDO GIA chuyen tien", "DO GIA chuyen tien"),
            ("Nội dung\nMã giao dịch | 123", ""),
        ] {
            assert_eq!(scan(text).note, expected, "{text}");
        }
        assert_eq!(scan("Nạp tiền điện thoại").category, None);
        assert_eq!(scan("Siêu thị, vé xem phim").category, None);
    }

    #[test]
    fn tilted_text_is_joined_into_rows() {
        // Ảnh nghiêng: ô bên phải thấp hơn ô bên trái cùng hàng cả một dòng.
        let piece = |text: &str, left: f64, middle: f64| Piece {
            text: text.to_string(),
            left,
            middle: middle - 0.1 * left,
            width: 0.2,
            height: 0.03,
            slope: -0.1,
        };
        let found = rows(vec![
            piece("0", 0.7, 0.45),
            piece("Phí", 0.1, 0.45),
            piece("đ", 0.9, 0.5),
            piece("50.000", 0.7, 0.5),
            piece("Số tiền", 0.1, 0.5),
        ]);
        assert_eq!(found, [["Số tiền", "50.000 đ"], ["Phí", "0"]]);
        assert!(rows(Vec::new()).is_empty());
    }

    #[test]
    fn digits_with_other_readings_are_marked() {
        let read = |readings: &[&str]| {
            let readings: Vec<String> = readings.iter().map(|r| r.to_string()).collect();
            mark_doubts(&readings).unwrap()
        };
        assert_eq!(read(&["380,000", "360,000", "38,000"]), "3\u{fffd}0,000");
        assert_eq!(read(&["350,000", "35O,000", "50,000"]), "350,000");
    }

    #[test]
    fn a_broken_image_is_an_error() {
        for image in [&b""[..], b"not an image", b"\x89PNG\r\n\x1a\n\0\0"] {
            assert!(read_image(image).is_err());
        }
    }
}
