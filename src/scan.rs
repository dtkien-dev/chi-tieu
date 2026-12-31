//! Đọc ảnh giao dịch hoặc hóa đơn thành số tiền, ngày, ghi chú và loại.
//! Ghi sai tiền tệ hơn không điền, nên có gì mâu thuẫn thì để trống.

use serde::Serialize;

use crate::app::{MAX_AMOUNT, MAX_NOTE_LENGTH, plain};

/// Một hàng chữ trong ảnh, chia thành các ô từ trái sang phải.
pub type Row = Vec<String>;

/// Chữ trong một ảnh.
pub struct Page {
    rows: Vec<Row>,
    /// `false`: ảnh nghiêng hoặc méo nên không chắc số tiền nào thuộc nhãn nào.
    aligned: bool,
}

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

/// Một mẩu chữ và vị trí trong ảnh, tính theo điểm ảnh từ góc trên bên trái.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone)]
struct Piece {
    text: String,
    left: f64,
    right: f64,
    /// Tâm theo chiều dọc.
    middle: f64,
    height: f64,
    /// Độ nghiêng đo trên điểm ảnh, dương là dốc xuống về bên phải.
    slope: f64,
}

/// Ảnh xám, mỗi điểm một byte.
struct Gray {
    width: usize,
    pixels: Vec<u8>,
}

#[cfg(not(target_os = "macos"))]
pub fn read_image(_: &[u8]) -> Result<Page, &'static str> {
    Err("Đọc ảnh chỉ dùng được trên macOS")
}

#[cfg(target_os = "macos")]
const UNREADABLE: &str = "Không đọc được ảnh này. Hãy dùng ảnh JPG, PNG hoặc HEIC.";

/// Thu nhỏ ảnh thành ảnh xám, đã xoay theo cờ của máy ảnh như Vision.
#[cfg(target_os = "macos")]
fn gray(image: &[u8]) -> Option<Gray> {
    use objc2_core_foundation::{
        CFBoolean, CFData, CFDictionary, CFNumber, CFString, CFType, CGPoint, CGRect, CGSize,
    };
    use objc2_core_graphics::{CGBitmapContextCreate, CGColorSpace, CGContext, CGImage};
    use objc2_image_io::{
        CGImageSource, kCGImageSourceCreateThumbnailFromImageAlways,
        kCGImageSourceCreateThumbnailWithTransform, kCGImageSourceThumbnailMaxPixelSize,
    };

    // SAFETY: các tùy chọn đúng kiểu ImageIO cần, và `pixels` sống lâu hơn `context`.
    unsafe {
        let source = CGImageSource::with_data(&CFData::from_bytes(image), None)?;
        let yes: &CFType = CFBoolean::new(true).as_ref();
        let size = CFNumber::new_i32(1200);
        let options = CFDictionary::<CFString, CFType>::from_slices(
            &[
                kCGImageSourceCreateThumbnailFromImageAlways,
                kCGImageSourceCreateThumbnailWithTransform,
                kCGImageSourceThumbnailMaxPixelSize,
            ],
            &[yes, yes, size.as_ref()],
        );
        let image = source.thumbnail_at_index(0, Some(options.as_opaque()))?;
        let (width, height) = (CGImage::width(Some(&image)), CGImage::height(Some(&image)));
        let mut pixels = vec![0; width * height];
        let context = CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            width,
            height,
            8,
            width,
            CGColorSpace::new_device_gray().as_deref(),
            0,
        )?;
        let area = CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(width as f64, height as f64),
        );
        CGContext::draw_image(Some(&context), area, Some(&image));
        drop(context);
        Some(Gray { width, pixels })
    }
}

#[cfg(target_os = "macos")]
pub fn read_image(image: &[u8]) -> Result<Page, &'static str> {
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
            .map_err(|_| UNREADABLE)?;
        let gray = gray(image).ok_or(UNREADABLE)?;
        let (width, height) = (gray.width as f64, (gray.pixels.len() / gray.width) as f64);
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
                // SAFETY: chỉ đọc thuộc tính của kết quả đã có.
                let (top_left, top_right, bottom_left, bottom_right) = unsafe {
                    (
                        line.topLeft(),
                        line.topRight(),
                        line.bottomLeft(),
                        line.bottomRight(),
                    )
                };
                let mut piece = Piece {
                    text: mark_doubts(&readings)?,
                    left: (top_left.x + bottom_left.x) / 2.0 * width,
                    right: (top_right.x + bottom_right.x) / 2.0 * width,
                    middle: (1.0
                        - (top_left.y + bottom_left.y + top_right.y + bottom_right.y) / 4.0)
                        * height,
                    height: (top_left.y - bottom_left.y) * height,
                    slope: (top_left.y - top_right.y) * height
                        / ((top_right.x - top_left.x) * width).max(1.0),
                };
                piece.slope = slope(&gray, &piece);
                Some(piece)
            })
            .collect::<Vec<_>>();
        Ok(page(&pieces))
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

/// Đo độ nghiêng của một dòng chữ. Vision hay báo là nằm ngang dù ảnh nghiêng vài độ, nên phải đo
/// trên điểm ảnh: cộng độ sáng dọc theo dòng chữ, đúng góc thì mép trên và mép dưới của chữ rõ nhất.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn slope(gray: &Gray, piece: &Piece) -> f64 {
    let rows = gray.pixels.len() / gray.width;
    let center = (piece.left + piece.right) / 2.0;
    let columns = piece.left.max(0.0) as usize..(piece.right as usize).min(gray.width);
    let reach = (piece.height * 0.7).ceil();
    let pixel = |x: usize, y: usize| f64::from(gray.pixels[y.min(rows - 1) * gray.width + x]);
    let sharpness = |slope: f64| {
        let mut sums = vec![0.0; 2 * reach as usize + 1];
        for x in columns.clone() {
            let top = (piece.middle + slope * (x as f64 - center) - reach).clamp(0.0, rows as f64);
            let part = top.fract();
            for (offset, sum) in sums.iter_mut().enumerate() {
                let y = top as usize + offset;
                *sum += pixel(x, y) * (1.0 - part) + pixel(x, y + 1) * part;
            }
        }
        sums.windows(2)
            .map(|pair: &[f64]| (pair[1] - pair[0]).powi(2))
            .sum::<f64>()
    };
    let best = |middle: f64, step: f64, count: i32| {
        (-count..=count)
            .map(|index| middle + step * f64::from(index))
            .map(|slope| (sharpness(slope), slope))
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map_or(middle, |(_, slope)| slope)
    };
    // Nghiêng nhiều thì Vision báo gần đúng, nghiêng ít thì báo 0: dò quanh số đó.
    best(best(piece.slope, 0.0125, 16), 0.0025, 5)
}

/// Ghép các mẩu chữ thành hàng. Các mẩu nghiêng khác nhau, như ảnh chụp xéo, vẫn phải cho cùng một
/// cách ghép thì mới tin.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn page(pieces: &[Piece]) -> Page {
    // Mẩu ngắn đo không chính xác nên chỉ dùng nửa dài hơn.
    let mut longest: Vec<&Piece> = pieces.iter().collect();
    longest.sort_by(|a, b| (b.right - b.left).total_cmp(&(a.right - a.left)));
    let mut slopes: Vec<f64> = longest[..longest.len().div_ceil(2)]
        .iter()
        .map(|piece| piece.slope)
        .collect();
    slopes.sort_by(f64::total_cmp);
    let at = |part: usize| slopes.get(slopes.len() * part / 8).copied().unwrap_or(0.0);
    let (rows, sure) = rows_at(pieces, at(4));
    let aligned = sure
        && [at(1), at(7)]
            .iter()
            .all(|slope| rows_at(pieces, *slope) == (rows.clone(), true));
    Page { rows, aligned }
}

/// Ghép hàng theo một độ nghiêng. `false` khi có số tiền nằm lưng chừng giữa hai hàng.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn rows_at(pieces: &[Piece], slope: f64) -> (Vec<Row>, bool) {
    let level = |piece: &Piece| piece.middle - slope * (piece.left + piece.right) / 2.0;
    let mut pieces: Vec<(f64, &Piece)> = pieces.iter().map(|piece| (level(piece), piece)).collect();
    pieces.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Mẩu cùng hàng với số tiền phải gần hơn hẳn so với mẩu ở hàng khác.
    let sure = pieces.iter().all(|(y, money)| {
        let mut same_row: f64 = 0.0;
        let mut other_row = f64::INFINITY;
        for (other_y, other) in &pieces {
            let height = money.height.min(other.height);
            let gap = (y - other_y).abs();
            if other.right > money.left && money.right > other.left {
                continue;
            }
            if gap < height / 2.0 {
                same_row = same_row.max(gap);
            } else if gap < height * 0.85 {
                other_row = 0.0;
            } else {
                other_row = other_row.min(gap);
            }
        }
        tokens(&money.text).is_empty() || other_row > 0.0 && same_row * 2.0 <= other_row
    });
    let mut rows: Vec<Vec<(f64, &Piece)>> = Vec::new();
    for (y, piece) in pieces {
        match rows.last_mut() {
            Some(row) if y - row[0].0 < row[0].1.height.min(piece.height) / 2.0 => {
                row.push((y, piece));
            }
            _ => rows.push(vec![(y, piece)]),
        }
    }
    let rows = rows
        .into_iter()
        .map(|mut row| {
            row.sort_by(|a, b| a.1.left.total_cmp(&b.1.left));
            let mut cells: Row = Vec::new();
            for (_, piece) in row {
                // Đơn vị tiền đứng riêng thì thuộc về số bên trái.
                match cells.last_mut() {
                    Some(cell)
                        if ["d", "₫", "vnd"].contains(&plain(piece.text.trim()).as_str()) =>
                    {
                        cell.push(' ');
                        cell.push_str(&piece.text);
                    }
                    _ => cells.push(piece.text.clone()),
                }
            }
            cells
        })
        .collect();
    (rows, sure)
}

/// `today` dạng 2026-12-31: ngày sau hôm nay không phải ngày giao dịch.
pub fn understand(Page { rows, aligned }: &Page, today: &str) -> Scan {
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
    let mut amounts: Vec<Found> = Vec::new();
    for money in &moneys {
        if let Some(amount) = money.amount
            && amounts.iter().all(|found| found.amount != amount)
        {
            amounts.push(Found {
                amount,
                label: if *aligned {
                    money.label.chars().take(60).collect()
                } else {
                    String::new()
                },
            });
        }
    }
    if !aligned {
        return Scan {
            amounts,
            ..Scan::default()
        };
    }
    let note = note(rows);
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
    // "Biến động số dư" là tiêu đề thông báo, không phải nhãn của số dư.
    let label = label.replace(" bien dong so du ", " ");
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
        let page = Page {
            rows,
            aligned: true,
        };
        understand(&page, TODAY)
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
            "Biến động số dư\n+5.000.000 VND\nSố dư cuối | 12.340.000 VND\nNội dung | LUONG",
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

    /// Hóa đơn hai cột xoay một góc, chữ cao 30, hai cột cách xa nhau.
    fn receipt(degrees: f64, spacing: f64) -> Vec<Piece> {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let labels = ["Sữa", "Tổng cộng", "Tiền khách đưa", "Tiền thối lại"];
        let moneys = ["237.000", "237.000", "500.000", "263.000"];
        let mut pieces = Vec::new();
        for (index, (label, money)) in labels.iter().zip(moneys).enumerate() {
            for (text, x, half) in [(*label, 150.0, 100.0), (money, 840.0, 60.0)] {
                let y = 100.0 + spacing * index as f64;
                let (x, y) = (x * cos - y * sin, x * sin + y * cos);
                pieces.push(Piece {
                    text: text.to_string(),
                    left: x - half,
                    right: x + half,
                    middle: y,
                    height: 30.0,
                    // Đo trên điểm ảnh luôn lệch một chút.
                    slope: sin / cos + 0.003 * (index as f64 - 1.5),
                });
            }
        }
        pieces
    }

    #[test]
    fn tilted_receipts_never_take_money_from_another_row() {
        for degrees in -12..=12_i32 {
            for spacing in [36.0, 48.0, 70.0, 100.0] {
                let page = page(&receipt(f64::from(degrees), spacing));
                let amount = understand(&page, TODAY).amount;
                let context = format!("{degrees} độ, cách {spacing}: {:?}", page.rows);
                if page.aligned {
                    assert_eq!(amount, Some(237_000), "{context}");
                } else {
                    assert_eq!(amount, None, "{context}");
                }
                // Góc thường gặp khi chụp tay thì phải đọc được, không chỉ để trống.
                assert!(page.aligned || degrees.abs() > 6, "{context}");
            }
        }
    }

    #[test]
    fn slope_is_measured_from_the_pixels() {
        for expected in [-0.1, -0.05, 0.0, 0.03, 0.1] {
            // Một dòng "chữ": các nét đứng cao 20, cách đều, nằm trên đường nghiêng.
            let mut gray = Gray {
                width: 300,
                pixels: vec![255; 300 * 100],
            };
            for x in (50..250).filter(|x| x % 8 < 4) {
                let middle = 50.0 + expected * (x as f64 - 150.0);
                for y in (middle - 10.0) as usize..(middle + 10.0) as usize {
                    gray.pixels[y * 300 + x] = 0;
                }
            }
            let piece = Piece {
                text: String::new(),
                left: 50.0,
                right: 250.0,
                middle: 50.0,
                height: 28.0,
                slope: 0.0,
            };
            let measured = slope(&gray, &piece);
            assert!((measured - expected).abs() < 0.01, "{expected}: {measured}");
        }
    }

    #[test]
    fn money_halfway_between_two_labels_is_left_blank() {
        let mut pieces = receipt(0.0, 50.0);
        for piece in &mut pieces {
            if piece.left > 500.0 {
                piece.middle += 20.0;
            }
        }
        let found = understand(&page(&pieces), TODAY);
        assert_eq!((found.amount, found.note.as_str()), (None, ""));
        // Vẫn chọn được, nhưng không kèm nhãn vì nhãn có thể sai.
        assert_eq!(found.amounts.len(), 3);
        assert!(found.amounts.iter().all(|found| found.label.is_empty()));
        assert!(page(&[]).rows.is_empty());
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
