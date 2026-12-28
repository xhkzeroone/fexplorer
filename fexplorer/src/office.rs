//! Trình đọc tài liệu tự viết (không cần LibreOffice):
//!
//! - Bảng tính: sheet đầu của `.xlsx/.xlsm/.xlsb/.xls/.ods` (calamine) và `.csv/.tsv`.
//! - Văn bản: trang đầu của `.docx` và `.odt` (đọc XML trong file zip).
//! - Trình chiếu: slide đầu của `.pptx` và `.odp`.
//! - Markdown: hiện dạng đã định dạng (pulldown-cmark).
//! - File nén: danh sách bên trong `.zip` (và `.jar/.apk/.cbz/.whl`…), `.tar`, `.tar.gz/.tgz`;
//!   `.7z`, `.rar`, `.tar.xz/.zst/.bz2`, `.deb`, `.rpm`, `.cab` qua `bsdtar` (libarchive,
//!   có sẵn trên Arch vì pacman cần nó) — chỉ đọc mục lục, không giải nén.
//!   File quá nặng (xem [`too_heavy`]) và `.iso` thì không đọc, chỉ hiện icon.
//!
//! Tất cả quy về vài mô hình đơn giản ([`Page`], [`Sheet`], [`Slide`]) rồi vẽ bằng egui.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};

use egui::text::LayoutJob;
use egui::{Align, Color32, FontFamily, FontId, Galley, Rect, Stroke, TextFormat, Ui, pos2, vec2};
use quick_xml::events::{BytesStart, Event};

// ---------------------------------------------------------------------------------------------
// Mô hình

#[derive(Clone, Default, Debug)]
pub struct Run {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub code: bool,
    pub link: bool,
    /// Cỡ chữ theo point (từ file Word), nếu có.
    pub size: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ParaKind {
    Normal,
    Title,
    Heading(u8),
    /// Mục danh sách (cấp lồng, số thứ tự nếu là danh sách số).
    Item(u8, Option<u64>),
    Quote,
}

#[derive(Clone, Debug)]
pub enum Block {
    Para {
        runs: Vec<Run>,
        kind: ParaKind,
        align: Align,
    },
    Table {
        rows: Vec<Vec<Vec<Run>>>,
        header: bool,
    },
    Code(String),
    Rule,
}

#[derive(Clone, Debug, Default)]
pub struct Page {
    pub blocks: Vec<Block>,
    /// Còn nội dung phía sau (chỉ hiện trang đầu).
    pub truncated: bool,
    /// Vẽ như tờ giấy trắng (Word/ODT) hay theo màu giao diện (Markdown).
    pub paper: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Sheet {
    pub names: Vec<String>,
    /// (chữ, là số -> căn phải)
    pub rows: Vec<Vec<(String, bool)>>,
    /// Hàng/cột bắt đầu (để đánh số giống Excel).
    pub origin: (u32, u32),
    pub total_rows: usize,
    pub total_cols: usize,
    /// Độ rộng mỗi cột (pixel ở cỡ chữ chuẩn).
    pub widths: Vec<f32>,
}

#[derive(Clone, Debug, Default)]
pub struct Slide {
    pub count: usize,
    pub title: Option<String>,
    pub body: Vec<(String, u8, bool)>, // (chữ, cấp, đậm)
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: String,
    pub size: u64,
    pub dir: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Archive {
    /// Sắp theo đường dẫn (thư mục cha đứng trước con).
    pub entries: Vec<Entry>,
    pub files: usize,
    pub dirs: usize,
    /// Tổng kích thước sau khi giải nén.
    pub unpacked: u64,
    pub truncated: bool,
}

#[derive(Debug)]
pub enum Doc {
    Page(Page),
    Sheet(Sheet),
    Slide(Slide),
    Archive(Archive),
}

#[derive(Clone)]
pub enum State {
    Loading,
    Ready(Arc<Doc>),
    Failed(String),
}

pub type Shared = Arc<Mutex<State>>;

const SHEET_ROWS: usize = 300;
const SHEET_COLS: usize = 40;
/// Khoảng chữ ứng với "một trang" khi file không ghi ngắt trang.
const PAGE_CHARS: usize = 3200;
const MD_CHARS: usize = 200_000;

const ZIPS: &[&str] = &[
    "zip", "jar", "war", "apk", "aar", "xpi", "cbz", "whl", "nupkg", "vsix", "ipa", "epub",
];

/// Đọc qua bsdtar.
const LIBARCHIVE: &[&str] = &[
    "7z", "rar", "txz", "tzst", "tbz", "tbz2", "cab", "deb", "rpm", "lzh", "cpio", "xar", "xz",
    "zst", "bz2",
];

/// Kích thước tối đa để đọc: file nén có mục lục (zip, 7z, rar…) 2 GB; còn tar nén
/// (`.tar.gz/.xz/.zst/.bz2`) phải giải nén cả dòng mới liệt kê được nên chỉ 200 MB;
/// tài liệu (Word/Excel/…, Markdown, CSV) 100 MB.
fn too_heavy(path: &Path, ext: &str) -> bool {
    const MB: u64 = 1 << 20;
    let limit = if matches!(
        ext,
        "gz" | "tgz" | "xz" | "txz" | "zst" | "tzst" | "bz2" | "tbz" | "tbz2"
    ) {
        200 * MB
    } else if ZIPS.contains(&ext) || LIBARCHIVE.contains(&ext) || ext == "tar" {
        2048 * MB
    } else {
        100 * MB
    };
    std::fs::metadata(path).is_ok_and(|m| m.len() > limit)
}

/// Như [`supported`], nhưng `.gz/.xz/.zst/.bz2` chỉ tính khi là `.tar.*`, và bỏ qua file quá nặng.
pub fn supported_path(path: &Path, ext: &str) -> bool {
    if too_heavy(path, ext) {
        return false;
    }
    if matches!(ext, "gz" | "xz" | "zst" | "bz2") {
        let n = path
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        return n.ends_with(&format!(".tar.{ext}"));
    }
    supported(ext)
}

pub fn supported(ext: &str) -> bool {
    ZIPS.contains(&ext)
        || LIBARCHIVE.contains(&ext)
        || matches!(ext, "tar" | "tgz" | "gz")
        || matches!(
            ext,
            "xlsx"
                | "xlsm"
                | "xlsb"
                | "xls"
                | "ods"
                | "csv"
                | "tsv"
                | "docx"
                | "docm"
                | "odt"
                | "pptx"
                | "pptm"
                | "odp"
                | "md"
                | "markdown"
        )
}

/// Đọc ở thread nền.
pub fn start(path: &Path, ext: &str) -> Shared {
    let st: Shared = Arc::new(Mutex::new(State::Loading));
    let (p, e, s) = (path.to_path_buf(), ext.to_string(), st.clone());
    std::thread::spawn(move || {
        let r = load(&p, &e);
        *s.lock().unwrap() = match r {
            Ok(d) => State::Ready(Arc::new(d)),
            Err(e) => State::Failed(e),
        };
    });
    st
}

pub fn load(path: &Path, ext: &str) -> Result<Doc, String> {
    match ext {
        "xlsx" | "xlsm" | "xlsb" | "xls" | "ods" => read_workbook(path).map(Doc::Sheet),
        "csv" | "tsv" => read_csv(path, if ext == "tsv" { b'\t' } else { b',' }).map(Doc::Sheet),
        "docx" | "docm" => read_docx(path).map(Doc::Page),
        "odt" => read_odt(path).map(Doc::Page),
        "pptx" | "pptm" => read_pptx(path).map(Doc::Slide),
        "odp" => read_odp(path).map(Doc::Slide),
        "md" | "markdown" => read_markdown(path).map(Doc::Page),
        e if ZIPS.contains(&e) => read_zip(path).map(Doc::Archive),
        e if LIBARCHIVE.contains(&e) => read_bsdtar(path).map(Doc::Archive),
        "tar" => read_tar(std::fs::File::open(path).map_err(|e| e.to_string())?).map(Doc::Archive),
        "tgz" | "gz" => {
            let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
            read_tar(flate2::read::GzDecoder::new(f)).map(Doc::Archive)
        }
        _ => Err("unsupported".into()),
    }
}

// ---------------------------------------------------------------------------------------------
// Bảng tính

fn col_name(mut c: u32) -> String {
    let mut s = Vec::new();
    loop {
        s.push(b'A' + (c % 26) as u8);
        if c < 26 {
            break;
        }
        c = c / 26 - 1;
    }
    s.reverse();
    String::from_utf8(s).unwrap_or_default()
}

fn fmt_num(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < 1e15 {
        format!("{}", f as i64)
    } else {
        let s = format!("{:.10}", f);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Số sê-ri ngày của Excel -> chữ.
fn fmt_excel_date(serial: f64) -> String {
    let base = chrono::NaiveDate::from_ymd_opt(1899, 12, 30)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap();
    let dt = base + chrono::Duration::milliseconds((serial * 86_400_000.0).round() as i64);
    if serial < 1.0 {
        dt.format("%H:%M:%S").to_string()
    } else if serial.fract() == 0.0 {
        dt.format("%d/%m/%Y").to_string()
    } else {
        dt.format("%d/%m/%Y %H:%M").to_string()
    }
}

fn finish_sheet(mut s: Sheet) -> Sheet {
    let ncols = s.rows.iter().map(|r| r.len()).max().unwrap_or(0);
    for r in &mut s.rows {
        r.resize(ncols, (String::new(), false));
    }
    s.widths = (0..ncols)
        .map(|c| {
            let chars = s
                .rows
                .iter()
                .take(100)
                .map(|r| r[c].0.chars().count())
                .max()
                .unwrap_or(0);
            (chars as f32 * 7.2 + 14.0).clamp(48.0, 260.0)
        })
        .collect();
    s
}

fn read_workbook(path: &Path) -> Result<Sheet, String> {
    use calamine::{Data, Reader, open_workbook_auto};
    let mut wb = open_workbook_auto(path).map_err(|e| e.to_string())?;
    let names = wb.sheet_names();
    let range = wb
        .worksheet_range_at(0)
        .ok_or_else(|| tr!("preview.empty_sheet"))?
        .map_err(|e| e.to_string())?;
    let (h, w) = range.get_size();
    let origin = range.start().unwrap_or((0, 0));
    let rows = range
        .rows()
        .take(SHEET_ROWS)
        .map(|r| {
            r.iter()
                .take(SHEET_COLS)
                .map(|c| match c {
                    Data::Empty => (String::new(), false),
                    Data::Int(i) => (i.to_string(), true),
                    Data::Float(f) => (fmt_num(*f), true),
                    Data::Bool(b) => ((if *b { "TRUE" } else { "FALSE" }).into(), false),
                    Data::DateTime(d) => (fmt_excel_date(d.as_f64()), true),
                    other => (other.to_string(), false),
                })
                .collect()
        })
        .collect();
    Ok(finish_sheet(Sheet {
        names,
        rows,
        origin,
        total_rows: h,
        total_cols: w,
        widths: vec![],
    }))
}

fn read_csv(path: &Path, sep: u8) -> Result<Sheet, String> {
    let mut buf = Vec::new();
    std::fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(4 << 20)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&buf);
    let mut rows: Vec<Vec<(String, bool)>> = vec![];
    let (mut row, mut cell, mut quoted, mut total) = (vec![], String::new(), false, 0usize);
    let mut chars = text.chars().peekable();
    let push_cell = |row: &mut Vec<(String, bool)>, cell: &mut String| {
        let v = std::mem::take(cell);
        let num = !v.is_empty() && v.trim().parse::<f64>().is_ok();
        if row.len() < SHEET_COLS {
            row.push((v, num));
        }
    };
    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' => quoted = !quoted,
            c if c as u32 == sep as u32 && !quoted => push_cell(&mut row, &mut cell),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                push_cell(&mut row, &mut cell);
                total += 1;
                if rows.len() < SHEET_ROWS {
                    rows.push(std::mem::take(&mut row));
                } else {
                    row.clear();
                }
            }
            c => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        push_cell(&mut row, &mut cell);
        rows.push(row);
        total += 1;
    }
    let name = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    Ok(finish_sheet(Sheet {
        names: vec![name],
        rows,
        origin: (0, 0),
        total_rows: total,
        total_cols: cols,
        widths: vec![],
    }))
}

// ---------------------------------------------------------------------------------------------
// File nén

const ARCHIVE_ENTRIES: usize = 3000;

fn finish_archive(raw: Vec<Entry>, truncated: bool) -> Archive {
    // Thêm các thư mục chỉ được ngầm định qua đường dẫn (zip hay bỏ qua)
    let mut map: std::collections::BTreeMap<String, Entry> = std::collections::BTreeMap::new();
    for e in raw {
        let p = e
            .path
            .trim_start_matches("./")
            .trim_end_matches('/')
            .to_string();
        if p.is_empty() {
            continue;
        }
        let parts: Vec<&str> = p.split('/').collect();
        for i in 1..parts.len() {
            let d = parts[..i].join("/");
            map.entry(d.clone()).or_insert(Entry {
                path: d,
                size: 0,
                dir: true,
            });
        }
        map.insert(p.clone(), Entry { path: p, ..e });
    }
    let entries: Vec<Entry> = map.into_values().collect();
    let files = entries.iter().filter(|e| !e.dir).count();
    let unpacked = entries.iter().map(|e| e.size).sum();
    Archive {
        dirs: entries.len() - files,
        files,
        unpacked,
        truncated,
        entries,
    }
}

fn read_zip(path: &Path) -> Result<Archive, String> {
    let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut z = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
    let n = z.len();
    let mut raw = vec![];
    for i in 0..n.min(ARCHIVE_ENTRIES) {
        if let Ok(e) = z.by_index_raw(i) {
            raw.push(Entry {
                path: e.name().map(|n| n.into_owned()).unwrap_or_default(),
                size: e.size(),
                dir: e.is_dir(),
            });
        }
    }
    Ok(finish_archive(raw, n > ARCHIVE_ENTRIES))
}

fn read_tar(r: impl Read) -> Result<Archive, String> {
    let mut a = tar::Archive::new(r);
    let mut raw = vec![];
    let mut truncated = false;
    for e in a.entries().map_err(|e| e.to_string())? {
        let e = e.map_err(|e| e.to_string())?;
        if raw.len() >= ARCHIVE_ENTRIES {
            truncated = true;
            break;
        }
        let path = e
            .path()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dir = e.header().entry_type().is_dir();
        raw.push(Entry {
            path,
            size: e.header().size().unwrap_or(0),
            dir,
        });
    }
    Ok(finish_archive(raw, truncated))
}

/// Liệt kê bằng `bsdtar -tv`. Mỗi dòng dạng `ls -l`:
/// `-rw-r--r--  0 user group  1234 Dec 26 11:19 đường/dẫn`
fn read_bsdtar(path: &Path) -> Result<Archive, String> {
    use std::io::BufRead;
    use std::process::{Command, Stdio};
    let mut child = Command::new("bsdtar")
        .args(["-tvf"])
        .arg(path)
        .env("LC_ALL", "C.UTF-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| tr!("preview.need_bsdtar"))?;
    let out = child.stdout.take().ok_or("bsdtar")?;
    let mut raw = vec![];
    let mut truncated = false;
    for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
        if raw.len() >= ARCHIVE_ENTRIES {
            truncated = true;
            break;
        }
        let mut it = line.split_whitespace();
        let mode = it.next().unwrap_or("");
        let fields: Vec<&str> = it.by_ref().take(7).collect();
        if fields.len() < 7 {
            continue;
        }
        // Phần tên = phần còn lại của dòng sau 8 cột đầu (giữ nguyên dấu cách trong tên)
        let mut rest = line.as_str();
        for _ in 0..8 {
            rest = rest.trim_start();
            rest = rest
                .find(char::is_whitespace)
                .map(|i| &rest[i..])
                .unwrap_or("");
        }
        let mut name = rest.trim_start().to_string();
        if let Some(i) = name.find(" -> ") {
            name.truncate(i);
        }
        if let Some(i) = name.find(" link to ") {
            name.truncate(i);
        }
        let size = fields[3].parse().unwrap_or(0);
        raw.push(Entry {
            path: name,
            size,
            dir: mode.starts_with('d'),
        });
    }
    if truncated {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    if raw.is_empty() && !status.success() {
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_string(&mut err);
        }
        let msg = err
            .lines()
            .last()
            .unwrap_or("")
            .trim()
            .trim_start_matches("bsdtar: ")
            .to_string();
        return Err(if msg.is_empty() {
            tr!("preview.render_failed")
        } else {
            msg
        });
    }
    Ok(finish_archive(raw, truncated))
}

// ---------------------------------------------------------------------------------------------
// XML trong file zip

fn zip_text(path: &Path, name: &str) -> Result<String, String> {
    let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut z = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
    let mut e = z.by_name(name).map_err(|e| format!("{name}: {e}"))?;
    let mut s = String::new();
    e.read_to_string(&mut s).map_err(|e| e.to_string())?;
    Ok(s)
}

fn zip_names(path: &Path) -> Vec<String> {
    std::fs::File::open(path)
        .ok()
        .and_then(|f| zip::ZipArchive::new(f).ok())
        .map(|z| {
            z.file_names()
                .filter_map(|n| n.ok().map(|n| n.into_owned()))
                .collect()
        })
        .unwrap_or_default()
}

/// Sự kiện XML đã rút gọn: tên thẻ không kèm tiền tố namespace.
enum X {
    Open(String, HashMap<String, String>),
    Close(String),
    Text(String),
}

fn attrs(e: &BytesStart) -> HashMap<String, String> {
    e.attributes()
        .flatten()
        .map(|a| {
            let k = a.key.local_name().as_ref().to_string();
            #[allow(deprecated)]
            let v = a
                .unescape_value()
                .map(|v| v.into_owned())
                .unwrap_or_default();
            (k, v)
        })
        .collect()
}

/// Duyệt XML, gọi `f` cho từng sự kiện; `f` trả `false` để dừng sớm.
fn walk(xml: &str, mut f: impl FnMut(X) -> bool) {
    let mut r = quick_xml::Reader::from_str(xml);
    loop {
        let ev = match r.read_event() {
            Ok(Event::Eof) | Err(_) => break,
            Ok(e) => e,
        };
        let go = match ev {
            Event::Start(e) => f(X::Open(e.local_name().as_ref().to_string(), attrs(&e))),
            Event::Empty(e) => {
                let n = e.local_name().as_ref().to_string();
                f(X::Open(n.clone(), attrs(&e))) && f(X::Close(n))
            }
            Event::End(e) => f(X::Close(e.local_name().as_ref().to_string())),
            Event::Text(t) => f(X::Text(t.xml10_content().into_owned())),
            Event::CData(t) => f(X::Text(t.xml10_content().into_owned())),
            Event::GeneralRef(r) => {
                let s = match r.resolve_char_ref() {
                    Ok(Some(c)) => c.to_string(),
                    _ => match &*r {
                        "amp" => "&".into(),
                        "lt" => "<".into(),
                        "gt" => ">".into(),
                        "quot" => "\"".into(),
                        "apos" => "'".into(),
                        _ => String::new(),
                    },
                };
                f(X::Text(s))
            }
            _ => true,
        };
        if !go {
            break;
        }
    }
}

fn on(v: Option<&String>) -> bool {
    !matches!(v.map(String::as_str), Some("0" | "false" | "none" | "off"))
}

fn heading_of(style_name: &str) -> Option<ParaKind> {
    // ODF mã hoá dấu cách trong tên kiểu thành "_20_"
    let n = style_name
        .to_ascii_lowercase()
        .replace("_20_", "")
        .replace([' ', '_'], "");
    if n == "title" {
        return Some(ParaKind::Title);
    }
    if n == "subtitle" {
        return Some(ParaKind::Heading(3));
    }
    if n.contains("quote") {
        return Some(ParaKind::Quote);
    }
    if n.contains("listparagraph") || n.contains("listbullet") || n.contains("listnumber") {
        return Some(ParaKind::Item(0, None));
    }
    n.strip_prefix("heading")
        .and_then(|d| d.parse::<u8>().ok())
        .map(|l| ParaKind::Heading(l.clamp(1, 6)))
}

/// Gom đoạn văn & bảng khi đọc Word/ODT.
#[derive(Default)]
struct Builder {
    blocks: Vec<Block>,
    runs: Vec<Run>,
    kind: Option<ParaKind>,
    align: Option<Align>,
    /// Bảng đang dựng (lồng nhau): hàng -> ô -> runs
    tables: Vec<Vec<Vec<Vec<Run>>>>,
    chars: usize,
}

impl Builder {
    fn text(&mut self, t: &str, fmt: &Run) {
        if t.is_empty() {
            return;
        }
        self.chars += t.chars().count();
        if let Some(last) = self.runs.last_mut() {
            let same = last.bold == fmt.bold
                && last.italic == fmt.italic
                && last.underline == fmt.underline
                && last.strike == fmt.strike
                && last.size == fmt.size;
            if same {
                last.text.push_str(t);
                return;
            }
        }
        self.runs.push(Run {
            text: t.to_string(),
            ..fmt.clone()
        });
    }

    fn end_para(&mut self) {
        let runs = std::mem::take(&mut self.runs);
        let kind = self.kind.take().unwrap_or(ParaKind::Normal);
        let align = self.align.take().unwrap_or(Align::Min);
        if let Some(t) = self.tables.last_mut() {
            // Trong ô bảng: nối các đoạn bằng xuống dòng
            if let Some(cell) = t.last_mut().and_then(|r| r.last_mut()) {
                if !cell.is_empty() {
                    cell.push(Run {
                        text: "\n".into(),
                        ..Default::default()
                    });
                }
                cell.extend(runs);
            }
        } else {
            self.blocks.push(Block::Para { runs, kind, align });
        }
    }

    fn open_table(&mut self) {
        self.tables.push(vec![]);
    }
    fn open_row(&mut self) {
        if let Some(t) = self.tables.last_mut() {
            t.push(vec![]);
        }
    }
    fn open_cell(&mut self) {
        if let Some(r) = self.tables.last_mut().and_then(|t| t.last_mut()) {
            r.push(vec![]);
        }
    }
    fn close_table(&mut self) {
        if let Some(rows) = self.tables.pop() {
            if let Some(outer) = self
                .tables
                .last_mut()
                .and_then(|t| t.last_mut())
                .and_then(|r| r.last_mut())
            {
                // Bảng lồng: dồn chữ vào ô ngoài
                for row in rows {
                    let line: String = row
                        .iter()
                        .map(|c| c.iter().map(|r| r.text.as_str()).collect::<String>())
                        .collect::<Vec<_>>()
                        .join(" | ");
                    outer.push(Run {
                        text: line + "\n",
                        ..Default::default()
                    });
                }
            } else if !rows.is_empty() {
                self.blocks.push(Block::Table {
                    rows,
                    header: false,
                });
            }
        }
    }

    fn full(&self) -> bool {
        self.chars > PAGE_CHARS && self.tables.is_empty()
    }
}

// --- DOCX

fn docx_styles(path: &Path) -> HashMap<String, ParaKind> {
    let mut map = HashMap::new();
    let Ok(xml) = zip_text(path, "word/styles.xml") else {
        return map;
    };
    let mut id = None;
    walk(&xml, |x| {
        match x {
            X::Open(n, a) if n == "style" => id = a.get("styleId").cloned(),
            X::Open(n, a) if n == "name" => {
                if let (Some(i), Some(name)) = (&id, a.get("val")) {
                    if let Some(k) = heading_of(name).or_else(|| heading_of(i)) {
                        map.insert(i.clone(), k);
                    }
                }
            }
            _ => {}
        }
        true
    });
    map
}

fn read_docx(path: &Path) -> Result<Page, String> {
    let xml = zip_text(path, "word/document.xml")?;
    let styles = docx_styles(path);
    let mut b = Builder::default();
    let (mut fmt, mut in_rpr, mut in_t, mut in_body) = (Run::default(), false, false, false);
    let mut truncated = false;
    walk(&xml, |x| {
        match x {
            X::Open(n, a) => match n.as_str() {
                "body" => in_body = true,
                "p" => {
                    b.kind = None;
                    b.align = None;
                }
                "pStyle" => {
                    if let Some(v) = a.get("val") {
                        b.kind = styles.get(v).copied().or_else(|| heading_of(v));
                    }
                }
                "ilvl" => {
                    let lvl = a.get("val").and_then(|v| v.parse().ok()).unwrap_or(0);
                    b.kind = Some(ParaKind::Item(lvl, None));
                }
                "numPr" if b.kind.is_none() || b.kind == Some(ParaKind::Normal) => {
                    b.kind = Some(ParaKind::Item(0, None))
                }
                "jc" => {
                    b.align = match a.get("val").map(String::as_str) {
                        Some("center") => Some(Align::Center),
                        Some("right" | "end") => Some(Align::Max),
                        _ => None,
                    }
                }
                "r" => fmt = Run::default(),
                "rPr" => in_rpr = true,
                "b" if in_rpr => fmt.bold = on(a.get("val")),
                "i" if in_rpr => fmt.italic = on(a.get("val")),
                "u" if in_rpr => fmt.underline = on(a.get("val")),
                "strike" | "dstrike" if in_rpr => fmt.strike = on(a.get("val")),
                "sz" if in_rpr => {
                    fmt.size = a
                        .get("val")
                        .and_then(|v| v.parse::<f32>().ok())
                        .map(|h| h / 2.0)
                }
                "t" => in_t = true,
                "tab" if !in_rpr => b.text("\t", &fmt),
                "br" => {
                    if a.get("type").map(String::as_str) == Some("page") && b.chars > 0 {
                        truncated = true;
                        b.end_para();
                        return false;
                    }
                    b.text("\n", &fmt)
                }
                // Word ghi chỗ ngắt trang lúc hiển thị lần cuối -> đúng "trang đầu"
                "lastRenderedPageBreak" if b.chars > 40 && b.tables.is_empty() => {
                    truncated = true;
                    b.end_para();
                    return false;
                }
                "tbl" => b.open_table(),
                "tr" => b.open_row(),
                "tc" => b.open_cell(),
                _ => {}
            },
            X::Close(n) => match n.as_str() {
                "rPr" => in_rpr = false,
                "t" => in_t = false,
                "p" if in_body => {
                    b.end_para();
                    if b.full() {
                        truncated = true;
                        return false;
                    }
                }
                "tbl" => b.close_table(),
                _ => {}
            },
            X::Text(t) if in_t => b.text(&t, &fmt),
            X::Text(_) => {}
        }
        true
    });
    Ok(Page {
        blocks: b.blocks,
        truncated,
        paper: true,
    })
}

// --- ODT

/// Kiểu tự động trong content.xml: định dạng chữ, và kiểu cha (để nhận ra tiêu đề).
fn odt_auto_styles(xml: &str) -> (HashMap<String, Run>, HashMap<String, String>) {
    let mut map = HashMap::new();
    let mut parents = HashMap::new();
    let mut cur: Option<String> = None;
    walk(xml, |x| {
        match x {
            X::Open(n, a) if n == "style" => {
                cur = a.get("name").cloned();
                if let (Some(c), Some(p)) = (&cur, a.get("parent-style-name")) {
                    parents.insert(c.clone(), p.clone());
                }
            }
            X::Open(n, a) if n == "text-properties" => {
                if let Some(c) = &cur {
                    let r = Run {
                        bold: a.get("font-weight").is_some_and(|v| {
                            v == "bold" || v.parse::<u32>().is_ok_and(|w| w >= 600)
                        }),
                        italic: a
                            .get("font-style")
                            .is_some_and(|v| v == "italic" || v == "oblique"),
                        underline: a.get("text-underline-style").is_some_and(|v| v != "none"),
                        strike: a
                            .get("text-line-through-style")
                            .is_some_and(|v| v != "none"),
                        size: a
                            .get("font-size")
                            .and_then(|v| v.strip_suffix("pt"))
                            .and_then(|v| v.parse().ok()),
                        ..Default::default()
                    };
                    map.insert(c.clone(), r);
                }
            }
            X::Open(n, _) if n == "body" => return false,
            _ => {}
        }
        true
    });
    (map, parents)
}

fn read_odt(path: &Path) -> Result<Page, String> {
    let xml = zip_text(path, "content.xml")?;
    let (styles, parents) = odt_auto_styles(&xml);
    let mut b = Builder::default();
    let (mut in_body, mut list_depth, mut in_item) = (false, 0u8, false);
    let mut fmt_stack: Vec<Run> = vec![Run::default()];
    let mut truncated = false;
    walk(&xml, |x| {
        match x {
            X::Open(n, a) => match n.as_str() {
                "text" if !in_body => in_body = true,
                "h" if in_body => {
                    let l = a
                        .get("outline-level")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(1u8);
                    b.kind = Some(ParaKind::Heading(l.clamp(1, 6)));
                    fmt_stack.push(
                        a.get("style-name")
                            .and_then(|s| styles.get(s))
                            .cloned()
                            .unwrap_or_default(),
                    );
                }
                "p" if in_body => {
                    let name = a.get("style-name").cloned().unwrap_or_default();
                    b.kind = if in_item {
                        Some(ParaKind::Item(list_depth.saturating_sub(1), None))
                    } else {
                        heading_of(&name).or_else(|| parents.get(&name).and_then(|p| heading_of(p)))
                    };
                    fmt_stack.push(styles.get(&name).cloned().unwrap_or_default());
                }
                "span" | "a" => {
                    let base = fmt_stack.last().cloned().unwrap_or_default();
                    let s = a.get("style-name").and_then(|s| styles.get(s)).cloned();
                    fmt_stack.push(match s {
                        Some(s) => Run {
                            bold: base.bold || s.bold,
                            italic: base.italic || s.italic,
                            underline: base.underline || s.underline || n == "a",
                            strike: base.strike || s.strike,
                            size: s.size.or(base.size),
                            ..Default::default()
                        },
                        None => Run {
                            underline: base.underline || n == "a",
                            ..base
                        },
                    });
                }
                "list" => list_depth += 1,
                "list-item" => in_item = true,
                "tab" => b.text("\t", &fmt_stack.last().cloned().unwrap_or_default()),
                "line-break" => b.text("\n", &Run::default()),
                "s" => {
                    let c = a.get("c").and_then(|v| v.parse().ok()).unwrap_or(1usize);
                    b.text(
                        &" ".repeat(c),
                        &fmt_stack.last().cloned().unwrap_or_default(),
                    );
                }
                "soft-page-break" if b.chars > 40 && b.tables.is_empty() => {
                    truncated = true;
                    return false;
                }
                "table" => b.open_table(),
                "table-row" => b.open_row(),
                "table-cell" => b.open_cell(),
                _ => {}
            },
            X::Close(n) => match n.as_str() {
                "h" | "p" if in_body => {
                    fmt_stack.pop();
                    b.end_para();
                    if b.full() {
                        truncated = true;
                        return false;
                    }
                }
                "span" | "a" => {
                    fmt_stack.pop();
                }
                "list" => list_depth = list_depth.saturating_sub(1),
                "list-item" => in_item = false,
                "table" => b.close_table(),
                _ => {}
            },
            X::Text(t) if in_body => {
                let f = fmt_stack.last().cloned().unwrap_or_default();
                b.text(&t, &f)
            }
            X::Text(_) => {}
        }
        true
    });
    Ok(Page {
        blocks: b.blocks,
        truncated,
        paper: true,
    })
}

// --- PPTX / ODP

fn read_pptx(path: &Path) -> Result<Slide, String> {
    let names = zip_names(path);
    let slide_no = |n: &str| {
        n.strip_prefix("ppt/slides/slide")
            .and_then(|r| r.strip_suffix(".xml"))
            .and_then(|d| d.parse::<u32>().ok())
    };
    let mut slides: Vec<(u32, &String)> = names
        .iter()
        .filter_map(|n| slide_no(n).map(|i| (i, n)))
        .collect();
    slides.sort();
    let first = slides
        .first()
        .ok_or_else(|| tr!("preview.render_failed"))?
        .1
        .clone();
    let xml = zip_text(path, &first)?;
    let mut s = Slide {
        count: slides.len(),
        ..Default::default()
    };
    // Mỗi shape: (là tiêu đề, các đoạn)
    let (mut is_title, mut para, mut lvl, mut bold, mut in_t, mut in_rpr) =
        (false, String::new(), 0u8, false, false, false);
    walk(&xml, |x| {
        match x {
            X::Open(n, a) => match n.as_str() {
                "sp" | "graphicFrame" => is_title = false,
                "ph" => {
                    is_title = matches!(
                        a.get("type").map(String::as_str),
                        Some("title" | "ctrTitle")
                    )
                }
                "p" => {
                    para.clear();
                    lvl = 0;
                    bold = false;
                }
                "pPr" => lvl = a.get("lvl").and_then(|v| v.parse().ok()).unwrap_or(0),
                "rPr" | "defRPr" => {
                    in_rpr = true;
                    if a.get("b").is_some_and(|v| v == "1") {
                        bold = true;
                    }
                }
                "t" => in_t = true,
                "br" => para.push('\n'),
                _ => {}
            },
            X::Close(n) => match n.as_str() {
                "t" => in_t = false,
                "rPr" | "defRPr" => in_rpr = false,
                "p" => {
                    let t = para.trim().to_string();
                    if !t.is_empty() {
                        if is_title && s.title.is_none() {
                            s.title = Some(t);
                        } else if is_title {
                            s.title.as_mut().unwrap().push_str(&format!(" {t}"));
                        } else {
                            s.body.push((t, lvl, bold));
                        }
                    }
                }
                _ => {}
            },
            X::Text(t) if in_t && !in_rpr => para.push_str(&t),
            X::Text(_) => {}
        }
        true
    });
    if s.title.is_none() && !s.body.is_empty() {
        s.title = Some(s.body.remove(0).0);
    }
    Ok(s)
}

fn read_odp(path: &Path) -> Result<Slide, String> {
    let xml = zip_text(path, "content.xml")?;
    let mut s = Slide::default();
    let (mut page, mut is_title, mut para, mut depth) = (0usize, false, String::new(), 0u8);
    walk(&xml, |x| {
        match x {
            X::Open(n, a) => match n.as_str() {
                "page" => page += 1,
                "frame" => is_title = matches!(a.get("class").map(String::as_str), Some("title")),
                "list" => depth += 1,
                "p" | "h" => para.clear(),
                "line-break" => para.push('\n'),
                _ => {}
            },
            X::Close(n) => match n.as_str() {
                "list" => depth = depth.saturating_sub(1),
                "p" | "h" if page == 1 => {
                    let t = para.trim().to_string();
                    if !t.is_empty() {
                        if is_title && s.title.is_none() {
                            s.title = Some(t);
                        } else {
                            s.body.push((t, depth.saturating_sub(1), false));
                        }
                    }
                }
                _ => {}
            },
            X::Text(t) if page == 1 => para.push_str(&t),
            X::Text(_) => {}
        }
        true
    });
    s.count = page;
    if s.title.is_none() && !s.body.is_empty() {
        s.title = Some(s.body.remove(0).0);
    }
    Ok(s)
}

// --- Markdown

fn read_markdown(path: &Path) -> Result<Page, String> {
    use pulldown_cmark::{CodeBlockKind, Event as E, HeadingLevel, Options, Parser, Tag, TagEnd};
    let mut buf = Vec::new();
    std::fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(MD_CHARS as u64)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    let src = String::from_utf8_lossy(&buf).into_owned();
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;

    let mut blocks = vec![];
    let mut runs: Vec<Run> = vec![];
    let mut kind = ParaKind::Normal;
    let (mut bold, mut italic, mut strike, mut link) = (0, 0, 0, 0);
    let mut lists: Vec<Option<u64>> = vec![];
    let mut quote = 0;
    let mut code: Option<String> = None;
    let mut table: Option<(Vec<Vec<Vec<Run>>>, bool)> = None;
    let mut in_head = false;

    let flush = |runs: &mut Vec<Run>,
                 kind: &mut ParaKind,
                 blocks: &mut Vec<Block>,
                 table: &mut Option<(Vec<Vec<Vec<Run>>>, bool)>| {
        if runs.is_empty() {
            return;
        }
        let r = std::mem::take(runs);
        if let Some((rows, _)) = table {
            if let Some(cell) = rows.last_mut().and_then(|r| r.last_mut()) {
                cell.extend(r);
            }
            return;
        }
        blocks.push(Block::Para {
            runs: r,
            kind: *kind,
            align: Align::Min,
        });
    };

    for ev in Parser::new_ext(&src, opts) {
        match ev {
            E::Start(t) => match t {
                Tag::Heading { level, .. } => {
                    flush(&mut runs, &mut kind, &mut blocks, &mut table);
                    kind = ParaKind::Heading(match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        HeadingLevel::H4 => 4,
                        HeadingLevel::H5 => 5,
                        HeadingLevel::H6 => 6,
                    });
                }
                Tag::Paragraph => {
                    // Đoạn trong mục danh sách giữ kiểu mục
                    if !matches!(kind, ParaKind::Item(..)) || !runs.is_empty() {
                        flush(&mut runs, &mut kind, &mut blocks, &mut table);
                        kind = if quote > 0 {
                            ParaKind::Quote
                        } else if !lists.is_empty() {
                            ParaKind::Item(lists.len() as u8 - 1, None)
                        } else {
                            ParaKind::Normal
                        };
                    }
                }
                Tag::List(start) => {
                    flush(&mut runs, &mut kind, &mut blocks, &mut table);
                    lists.push(start);
                }
                Tag::Item => {
                    flush(&mut runs, &mut kind, &mut blocks, &mut table);
                    let lvl = lists.len().saturating_sub(1) as u8;
                    let num = lists.last_mut().and_then(|n| {
                        let v = *n;
                        if let Some(x) = n {
                            *x += 1;
                        }
                        v
                    });
                    kind = ParaKind::Item(lvl, num);
                }
                Tag::BlockQuote(_) => {
                    flush(&mut runs, &mut kind, &mut blocks, &mut table);
                    quote += 1;
                }
                Tag::CodeBlock(k) => {
                    flush(&mut runs, &mut kind, &mut blocks, &mut table);
                    let _ = matches!(k, CodeBlockKind::Fenced(_));
                    code = Some(String::new());
                }
                Tag::Emphasis => italic += 1,
                Tag::Strong => bold += 1,
                Tag::Strikethrough => strike += 1,
                Tag::Link { .. } => link += 1,
                Tag::Image { .. } => runs.push(Run {
                    text: "[".into(),
                    italic: true,
                    ..Default::default()
                }),
                Tag::Table(_) => {
                    flush(&mut runs, &mut kind, &mut blocks, &mut table);
                    table = Some((vec![], true));
                }
                Tag::TableHead => {
                    in_head = true;
                    if let Some((rows, _)) = &mut table {
                        rows.push(vec![]);
                    }
                }
                Tag::TableRow => {
                    if let Some((rows, _)) = &mut table {
                        rows.push(vec![]);
                    }
                }
                Tag::TableCell => {
                    if let Some(row) = table.as_mut().and_then(|(rows, _)| rows.last_mut()) {
                        row.push(vec![]);
                    }
                }
                _ => {}
            },
            E::End(t) => match t {
                TagEnd::Heading(_) | TagEnd::Paragraph => {
                    flush(&mut runs, &mut kind, &mut blocks, &mut table);
                    kind = if !lists.is_empty() {
                        ParaKind::Item(lists.len() as u8 - 1, None)
                    } else {
                        ParaKind::Normal
                    };
                    if matches!(t, TagEnd::Paragraph) && lists.is_empty() {
                        kind = ParaKind::Normal;
                    }
                }
                TagEnd::Item => {
                    flush(&mut runs, &mut kind, &mut blocks, &mut table);
                    kind = ParaKind::Normal;
                }
                TagEnd::List(_) => {
                    flush(&mut runs, &mut kind, &mut blocks, &mut table);
                    lists.pop();
                }
                TagEnd::BlockQuote(_) => {
                    flush(&mut runs, &mut kind, &mut blocks, &mut table);
                    quote -= 1;
                    kind = ParaKind::Normal;
                }
                TagEnd::CodeBlock => {
                    if let Some(c) = code.take() {
                        blocks.push(Block::Code(c.trim_end().to_string()));
                    }
                }
                TagEnd::Emphasis => italic -= 1,
                TagEnd::Strong => bold -= 1,
                TagEnd::Strikethrough => strike -= 1,
                TagEnd::Link => link -= 1,
                TagEnd::Image => runs.push(Run {
                    text: "]".into(),
                    italic: true,
                    ..Default::default()
                }),
                TagEnd::TableCell => flush(&mut runs, &mut kind, &mut blocks, &mut table),
                TagEnd::TableHead => in_head = false,
                TagEnd::Table => {
                    flush(&mut runs, &mut kind, &mut blocks, &mut table);
                    if let Some((rows, header)) = table.take() {
                        blocks.push(Block::Table { rows, header });
                    }
                }
                _ => {}
            },
            E::Text(s) => {
                if let Some(c) = &mut code {
                    c.push_str(&s);
                } else {
                    runs.push(Run {
                        text: s.into_string(),
                        bold: bold > 0 || in_head,
                        italic: italic > 0,
                        strike: strike > 0,
                        link: link > 0,
                        underline: link > 0,
                        ..Default::default()
                    });
                }
            }
            E::Code(s) => runs.push(Run {
                text: s.into_string(),
                code: true,
                bold: bold > 0,
                ..Default::default()
            }),
            E::SoftBreak => runs.push(Run {
                text: " ".into(),
                ..Default::default()
            }),
            E::HardBreak => runs.push(Run {
                text: "\n".into(),
                ..Default::default()
            }),
            E::Rule => {
                flush(&mut runs, &mut kind, &mut blocks, &mut table);
                blocks.push(Block::Rule);
            }
            E::TaskListMarker(done) => runs.push(Run {
                text: if done { "☑ " } else { "☐ " }.into(),
                ..Default::default()
            }),
            E::Html(s) | E::InlineHtml(s) => {
                let t = s.trim();
                if !t.is_empty() && !t.starts_with("<!--") {
                    runs.push(Run {
                        text: t.to_string(),
                        code: true,
                        ..Default::default()
                    });
                }
            }
            _ => {}
        }
    }
    flush(&mut runs, &mut kind, &mut blocks, &mut table);
    Ok(Page {
        blocks,
        truncated: buf.len() >= MD_CHARS,
        paper: false,
    })
}

// ---------------------------------------------------------------------------------------------
// Vẽ

struct Palette {
    bg: Color32,
    text: Color32,
    weak: Color32,
    heading: Color32,
    link: Color32,
    code_bg: Color32,
    line: Color32,
}

fn palette(ui: &Ui, paper: bool) -> Palette {
    if paper {
        Palette {
            bg: Color32::WHITE,
            text: Color32::from_gray(30),
            weak: Color32::from_gray(110),
            heading: Color32::from_rgb(0x2F, 0x54, 0x96),
            link: Color32::from_rgb(0x05, 0x63, 0xC1),
            code_bg: Color32::from_gray(242),
            line: Color32::from_gray(200),
        }
    } else {
        let v = ui.visuals();
        Palette {
            bg: v.extreme_bg_color,
            text: v.text_color(),
            weak: v.weak_text_color(),
            heading: v.strong_text_color(),
            link: v.hyperlink_color,
            code_bg: v.faint_bg_color,
            line: v.widgets.noninteractive.bg_stroke.color,
        }
    }
}

fn job_of(
    runs: &[Run],
    base: f32,
    scale: f32,
    color: Color32,
    force_bold: bool,
    pal: &Palette,
    wrap: f32,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap;
    for r in runs {
        let size = r.size.map(|pt| pt * 1.333 * scale).unwrap_or(base).max(6.0);
        let family = if r.code {
            FontFamily::Monospace
        } else if r.bold || force_bold {
            w11ui::style::bold()
        } else {
            FontFamily::Proportional
        };
        let c = if r.link { pal.link } else { color };
        let mut f = TextFormat {
            font_id: FontId::new(if r.code { size * 0.92 } else { size }, family),
            color: c,
            italics: r.italic,
            ..Default::default()
        };
        if r.underline {
            f.underline = Stroke::new(1.0, c);
        }
        if r.strike {
            f.strikethrough = Stroke::new(1.0, c);
        }
        if r.code {
            f.background = pal.code_bg;
        }
        job.append(&r.text, 0.0, f);
    }
    if job.text.is_empty() {
        // Đoạn trống vẫn chiếm một dòng
        job.append(
            " ",
            0.0,
            TextFormat {
                font_id: FontId::proportional(base),
                color,
                ..Default::default()
            },
        );
    }
    job
}

enum Shape2 {
    Text(egui::Vec2, Arc<Galley>),
    Fill(Rect, Color32),
    Line([egui::Pos2; 2], Stroke),
}

/// Dàn trang `page` với độ rộng `width`; trả về các hình cần vẽ (toạ độ tương đối) và chiều cao.
fn layout_page(ui: &Ui, page: &Page, width: f32, scale: f32) -> (Vec<Shape2>, f32) {
    let pal = palette(ui, page.paper);
    let painter = ui.painter();
    let pad = if page.paper {
        56.0 * scale
    } else {
        18.0 * scale
    };
    let inner = (width - pad * 2.0).max(40.0);
    let base = 14.0 * scale;
    let mut out = vec![];
    let mut y = pad * if page.paper { 1.0 } else { 0.6 };

    for b in &page.blocks {
        match b {
            Block::Para { runs, kind, align } => {
                let (size, bold, color, before, after, indent) = match kind {
                    ParaKind::Title => (base * 2.0, false, pal.text, 0.0, base * 0.6, 0.0),
                    ParaKind::Heading(1) => {
                        (base * 1.65, true, pal.heading, base * 0.9, base * 0.35, 0.0)
                    }
                    ParaKind::Heading(2) => {
                        (base * 1.35, true, pal.heading, base * 0.8, base * 0.3, 0.0)
                    }
                    ParaKind::Heading(3) => {
                        (base * 1.18, true, pal.heading, base * 0.6, base * 0.25, 0.0)
                    }
                    ParaKind::Heading(_) => {
                        (base * 1.05, true, pal.heading, base * 0.5, base * 0.2, 0.0)
                    }
                    ParaKind::Item(l, _) => (
                        base,
                        false,
                        pal.text,
                        0.0,
                        base * 0.2,
                        (*l as f32 + 1.0) * 20.0 * scale,
                    ),
                    ParaKind::Quote => {
                        (base, false, pal.weak, base * 0.2, base * 0.45, 16.0 * scale)
                    }
                    ParaKind::Normal => (base, false, pal.text, 0.0, base * 0.45, 0.0),
                };
                if y > pad {
                    y += before;
                }
                let w = inner - indent;
                let mut job = job_of(runs, size, scale, color, bold, &pal, w);
                job.halign = *align;
                let g = painter.layout_job(job);
                let x = pad
                    + indent
                    + match align {
                        Align::Center => w / 2.0,
                        Align::Max => w,
                        Align::Min => 0.0,
                    };
                if let ParaKind::Item(l, num) = kind {
                    let marker = match num {
                        Some(n) => format!("{n}."),
                        None => ["•", "◦", "▪"][(*l as usize) % 3].to_string(),
                    };
                    let mg = painter.layout_no_wrap(marker, FontId::proportional(size), color);
                    out.push(Shape2::Text(
                        vec2(pad + indent - mg.size().x - 6.0 * scale, y),
                        mg,
                    ));
                }
                if *kind == ParaKind::Quote {
                    out.push(Shape2::Fill(
                        Rect::from_min_size(pos2(pad, y), vec2(3.0 * scale.max(0.6), g.size().y)),
                        pal.line,
                    ));
                }
                let h = g.size().y;
                out.push(Shape2::Text(vec2(x, y), g));
                y += h + after;
                if matches!(kind, ParaKind::Heading(1)) && !page.paper {
                    out.push(Shape2::Line(
                        [
                            pos2(pad, y - after * 0.5),
                            pos2(pad + inner, y - after * 0.5),
                        ],
                        Stroke::new(1.0, pal.line),
                    ));
                    y += base * 0.2;
                }
            }
            Block::Code(c) => {
                y += base * 0.2;
                let mut job = LayoutJob::default();
                job.wrap.max_width = inner - 20.0 * scale;
                job.append(
                    c,
                    0.0,
                    TextFormat {
                        font_id: FontId::monospace(base * 0.88),
                        color: pal.text,
                        ..Default::default()
                    },
                );
                let g = painter.layout_job(job);
                let r = Rect::from_min_size(pos2(pad, y), vec2(inner, g.size().y + 20.0 * scale));
                out.push(Shape2::Fill(r, pal.code_bg));
                out.push(Shape2::Text(vec2(pad + 10.0 * scale, y + 10.0 * scale), g));
                y += r.height() + base * 0.6;
            }
            Block::Rule => {
                y += base * 0.5;
                out.push(Shape2::Line(
                    [pos2(pad, y), pos2(pad + inner, y)],
                    Stroke::new(1.0, pal.line),
                ));
                y += base * 0.8;
            }
            Block::Table { rows, header } => {
                let ncols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
                if ncols == 0 {
                    continue;
                }
                y += base * 0.2;
                let cw = inner / ncols as f32;
                let cp = 5.0 * scale;
                let stroke = Stroke::new(1.0, pal.line);
                let top = y;
                for (ri, row) in rows.iter().enumerate() {
                    let head = *header && ri == 0;
                    let gs: Vec<Arc<Galley>> = (0..ncols)
                        .map(|c| {
                            let runs = row.get(c).map(Vec::as_slice).unwrap_or(&[]);
                            painter.layout_job(job_of(
                                runs,
                                base * 0.92,
                                scale,
                                pal.text,
                                head,
                                &pal,
                                cw - cp * 2.0,
                            ))
                        })
                        .collect();
                    let h = gs.iter().map(|g| g.size().y).fold(0.0, f32::max) + cp * 2.0;
                    if head {
                        out.push(Shape2::Fill(
                            Rect::from_min_size(pos2(pad, y), vec2(inner, h)),
                            pal.code_bg,
                        ));
                    }
                    for (c, g) in gs.into_iter().enumerate() {
                        out.push(Shape2::Text(vec2(pad + c as f32 * cw + cp, y + cp), g));
                    }
                    y += h;
                    out.push(Shape2::Line([pos2(pad, y), pos2(pad + inner, y)], stroke));
                }
                out.push(Shape2::Line(
                    [pos2(pad, top), pos2(pad + inner, top)],
                    stroke,
                ));
                for c in 0..=ncols {
                    let x = pad + c as f32 * cw;
                    out.push(Shape2::Line([pos2(x, top), pos2(x, y)], stroke));
                }
                y += base * 0.7;
            }
        }
    }
    (out, y + pad * 0.6)
}

fn paint(ui: &Ui, rect: Rect, shapes: Vec<Shape2>, fallback: Color32) {
    let p = ui.painter_at(rect);
    let o = rect.min.to_vec2();
    for s in shapes {
        match s {
            Shape2::Text(pos, g) => p.galley(pos2(pos.x, pos.y) + o, g, fallback),
            Shape2::Fill(r, c) => {
                p.rect_filled(r.translate(o), 2.0, c);
            }
            Shape2::Line([a, b], st) => {
                p.line_segment([a + o, b + o], st);
            }
        }
    }
}

/// Vẽ trang tài liệu. `compact`: thu nhỏ để vừa khung `max` (Preview pane), cắt phần thừa.
pub fn page_ui(ui: &mut Ui, page: &Page, max: egui::Vec2, compact: bool) {
    let pal = palette(ui, page.paper);
    let width = if page.paper { max.x.min(816.0) } else { max.x };
    let scale = if compact {
        (width / 816.0).clamp(0.3, 1.0)
    } else {
        (width / 816.0).clamp(0.75, 1.0)
    };
    let (shapes, h) = layout_page(ui, page, width, scale);
    let height = if page.paper {
        // Giấy A4: ít nhất bằng tỉ lệ trang
        h.max(width * 1.414)
    } else {
        h
    };
    let height = if compact { height.min(max.y) } else { height };
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), egui::Sense::hover());
    if page.paper {
        ui.painter().rect_filled(
            rect.translate(vec2(0.0, 2.0)),
            3.0,
            Color32::from_black_alpha(40),
        );
    }
    ui.painter().rect_filled(rect, 3.0, pal.bg);
    paint(ui, rect, shapes, pal.text);
    if !compact && page.truncated {
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new(tr!("preview.first_page"))
                .weak()
                .italics(),
        );
    }
}

/// Vẽ bảng tính giống Excel: tiêu đề cột A, B, C…, số hàng, và thanh tên sheet.
pub fn sheet_ui(ui: &mut Ui, s: &Sheet, max: egui::Vec2, compact: bool) {
    let v = ui.visuals().clone();
    let scale = if compact { 0.82 } else { 1.0 };
    let font = FontId::proportional(12.5 * scale);
    let head_font = FontId::proportional(11.5 * scale);
    let row_h = 22.0 * scale;
    let num_w = 44.0 * scale;
    let widths: Vec<f32> = s.widths.iter().map(|w| w * scale).collect();
    let grid_w = num_w + widths.iter().sum::<f32>();
    let grid_h = row_h * (s.rows.len() as f32 + 1.0);
    let grid = v.widgets.noninteractive.bg_stroke.color.gamma_multiply(0.8);
    let head_bg = v.faint_bg_color;
    let cells_bg = v.extreme_bg_color;

    let draw = |ui: &mut Ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(grid_w, grid_h), egui::Sense::hover());
        let p = ui.painter_at(rect.intersect(ui.clip_rect()));
        let clip = ui.clip_rect();
        p.rect_filled(rect, 0.0, cells_bg);
        // Tiêu đề cột
        p.rect_filled(
            Rect::from_min_size(rect.min, vec2(grid_w, row_h)),
            0.0,
            head_bg,
        );
        p.rect_filled(
            Rect::from_min_size(rect.min, vec2(num_w, grid_h)),
            0.0,
            head_bg,
        );
        let mut x = rect.min.x + num_w;
        for (c, w) in widths.iter().enumerate() {
            let r = Rect::from_min_size(pos2(x, rect.min.y), vec2(*w, row_h));
            p.text(
                r.center(),
                egui::Align2::CENTER_CENTER,
                col_name(s.origin.1 + c as u32),
                head_font.clone(),
                v.weak_text_color(),
            );
            p.line_segment(
                [pos2(x, rect.min.y), pos2(x, rect.max.y)],
                Stroke::new(1.0, grid),
            );
            x += w;
        }
        p.line_segment(
            [pos2(x, rect.min.y), pos2(x, rect.max.y)],
            Stroke::new(1.0, grid),
        );
        for (ri, row) in s.rows.iter().enumerate() {
            let y = rect.min.y + row_h * (ri as f32 + 1.0);
            if y > clip.max.y {
                break;
            }
            if y + row_h < clip.min.y {
                continue;
            }
            let nr = Rect::from_min_size(pos2(rect.min.x, y), vec2(num_w, row_h));
            p.text(
                nr.center(),
                egui::Align2::CENTER_CENTER,
                (s.origin.0 as usize + ri + 1).to_string(),
                head_font.clone(),
                v.weak_text_color(),
            );
            p.line_segment(
                [pos2(rect.min.x, y), pos2(rect.max.x, y)],
                Stroke::new(1.0, grid),
            );
            let mut x = rect.min.x + num_w;
            for (c, (text, num)) in row.iter().enumerate() {
                let w = widths[c];
                if !text.is_empty() && x < clip.max.x && x + w > clip.min.x {
                    let cell =
                        Rect::from_min_size(pos2(x, y), vec2(w, row_h)).shrink2(vec2(4.0, 0.0));
                    let cp = p.with_clip_rect(cell.intersect(clip));
                    let one_line = text.replace('\n', " ");
                    if *num {
                        cp.text(
                            cell.right_center(),
                            egui::Align2::RIGHT_CENTER,
                            one_line,
                            font.clone(),
                            v.text_color(),
                        );
                    } else {
                        cp.text(
                            cell.left_center(),
                            egui::Align2::LEFT_CENTER,
                            one_line,
                            font.clone(),
                            v.text_color(),
                        );
                    }
                }
                x += w;
            }
        }
        p.line_segment(
            [
                pos2(rect.min.x, rect.min.y + row_h),
                pos2(rect.max.x, rect.min.y + row_h),
            ],
            Stroke::new(1.0, grid),
        );
        p.line_segment(
            [
                pos2(rect.min.x + num_w, rect.min.y),
                pos2(rect.min.x + num_w, rect.max.y),
            ],
            Stroke::new(1.0, grid),
        );
    };

    let tabs_h = 26.0;
    egui::Frame::new()
        .stroke(Stroke::new(1.0, grid))
        .corner_radius(4)
        .show(ui, |ui| {
            ui.set_width(max.x - 2.0);
            let left = |ui: &mut Ui| {
                ui.with_layout(egui::Layout::top_down(Align::Min), draw);
            };
            if compact {
                // Khung nhỏ: cắt theo khung, không cuộn
                egui::ScrollArea::both()
                    .id_salt("sheet_s")
                    .max_height(max.y - tabs_h)
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .scroll_source(egui::scroll_area::ScrollSource::NONE)
                    .auto_shrink([false, true])
                    .show(ui, left);
            } else {
                egui::ScrollArea::both()
                    .id_salt("sheet_l")
                    .max_height(max.y - tabs_h - 22.0)
                    .auto_shrink([false, true])
                    .show(ui, left);
            }
            // Thanh sheet ở dưới, như Excel
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (i, n) in s
                    .names
                    .iter()
                    .enumerate()
                    .take(if compact { 3 } else { 12 })
                {
                    let t = egui::RichText::new(n).size(12.0 * scale);
                    let t = if i == 0 {
                        t.strong().color(v.selection.stroke.color)
                    } else {
                        t.weak()
                    };
                    egui::Frame::new()
                        .fill(if i == 0 {
                            cells_bg
                        } else {
                            Color32::TRANSPARENT
                        })
                        .inner_margin(egui::Margin::symmetric(8, 3))
                        .show(ui, |ui| ui.label(t));
                }
                if s.names.len() > if compact { 3 } else { 12 } {
                    ui.label(egui::RichText::new("…").weak());
                }
            });
        });
    if !compact && (s.total_rows > s.rows.len() || s.total_cols > widths.len()) {
        ui.label(
            egui::RichText::new(tr!(
                "preview.sheet_limit",
                rows = s.rows.len(),
                cols = widths.len(),
                total_rows = s.total_rows,
                total_cols = s.total_cols
            ))
            .weak()
            .italics(),
        );
    }
}

/// Vẽ slide đầu (16:9) với tiêu đề và các dòng nội dung.
pub fn slide_ui(ui: &mut Ui, s: &Slide, max: egui::Vec2, compact: bool) {
    let width = max.x.min((max.y - 24.0).max(60.0) * 16.0 / 9.0).min(1100.0);
    let h = width * 9.0 / 16.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, h), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(
        rect.translate(vec2(0.0, 2.0)),
        4.0,
        Color32::from_black_alpha(40),
    );
    p.rect_filled(rect, 4.0, Color32::WHITE);
    let k = width / 1000.0;
    let ink = Color32::from_gray(35);
    let pad = 60.0 * k;
    let inner = width - pad * 2.0;
    let mut y = rect.min.y + pad * 0.9;
    let only_title = s.body.is_empty();
    if let Some(t) = &s.title {
        let mut job = LayoutJob::default();
        job.wrap.max_width = inner;
        job.halign = if only_title {
            Align::Center
        } else {
            Align::Min
        };
        job.append(
            t,
            0.0,
            TextFormat {
                font_id: FontId::new(46.0 * k, w11ui::style::bold()),
                color: ink,
                ..Default::default()
            },
        );
        let g = p.layout_job(job);
        let gh = g.size().y;
        if only_title {
            let yy = rect.center().y - gh / 2.0;
            p.galley(pos2(rect.center().x, yy), g, ink);
        } else {
            p.galley(pos2(rect.min.x + pad, y), g, ink);
            y += gh + 26.0 * k;
        }
    }
    for (t, lvl, bold) in &s.body {
        if y > rect.max.y - pad * 0.5 {
            break;
        }
        let indent = 30.0 * k * (*lvl as f32 + 1.0);
        let size = (28.0 - *lvl as f32 * 3.0).max(16.0) * k;
        let mut job = LayoutJob::default();
        job.wrap.max_width = inner - indent;
        let fam = if *bold {
            w11ui::style::bold()
        } else {
            FontFamily::Proportional
        };
        job.append(
            t,
            0.0,
            TextFormat {
                font_id: FontId::new(size, fam),
                color: ink,
                ..Default::default()
            },
        );
        let g = p.layout_job(job);
        p.text(
            pos2(rect.min.x + pad + indent - 22.0 * k, y),
            egui::Align2::LEFT_TOP,
            "•",
            FontId::proportional(size),
            ink,
        );
        let gh = g.size().y;
        p.galley(pos2(rect.min.x + pad + indent, y), g, ink);
        y += gh + 12.0 * k;
    }
    let _ = compact;
    ui.label(
        egui::RichText::new(tr!("preview.slide", n = s.count.max(1)))
            .weak()
            .small(),
    );
}

/// Vẽ danh sách trong file nén dạng cây.
pub fn archive_ui(ui: &mut Ui, a: &Archive, max: egui::Vec2, compact: bool) {
    // Luôn xếp dọc, sát trái, đủ chiều rộng — bất kể bố cục bên ngoài
    ui.allocate_ui_with_layout(
        vec2(max.x, max.y),
        egui::Layout::top_down(Align::Min),
        |ui| {
            ui.set_width(max.x);
            archive_inner(ui, a, max, compact)
        },
    );
}

fn archive_inner(ui: &mut Ui, a: &Archive, max: egui::Vec2, compact: bool) {
    let weak = ui.visuals().weak_text_color();
    ui.label(
        egui::RichText::new(tr!(
            "preview.archive_sum",
            files = a.files,
            dirs = a.dirs,
            size = crate::fsutil::human_size(a.unpacked)
        ))
        .weak(),
    );
    ui.add_space(4.0);
    let row_h = 22.0;
    let show = |ui: &mut Ui, rows: &[Entry]| {
        ui.with_layout(egui::Layout::top_down(Align::Min), |ui| {
            for e in rows {
                let depth = e.path.matches('/').count();
                let name = e.path.rsplit('/').next().unwrap_or(&e.path);
                let (rect, resp) =
                    ui.allocate_exact_size(vec2(ui.available_width(), row_h), egui::Sense::hover());
                if resp.hovered() {
                    ui.painter().rect_filled(
                        rect,
                        4.0,
                        w11ui::tokens::colors(ui.visuals()).subtle_hover,
                    );
                }
                let x = rect.min.x + 6.0 + depth as f32 * 18.0;
                let ir = Rect::from_center_size(pos2(x + 8.0, rect.center().y), vec2(16.0, 16.0));
                if e.dir {
                    w11ui::icons::folder(ui, ir);
                } else {
                    let ext = crate::fsutil::ext_of(Path::new(name));
                    let k = crate::fsutil::kind_of(&ext, false, 0);
                    w11ui::icons::file(ui, ir, k, &ext);
                }
                let size_txt = if e.dir {
                    String::new()
                } else {
                    crate::fsutil::human_size(e.size)
                };
                let size_w = if size_txt.is_empty() { 0.0 } else { 80.0 };
                let tr = Rect::from_min_max(
                    pos2(x + 22.0, rect.min.y),
                    pos2(rect.max.x - size_w - 6.0, rect.max.y),
                );
                ui.painter().with_clip_rect(tr).text(
                    tr.left_center(),
                    egui::Align2::LEFT_CENTER,
                    name,
                    FontId::proportional(13.0),
                    ui.visuals().text_color(),
                );
                if !size_txt.is_empty() {
                    ui.painter().text(
                        rect.right_center() - vec2(8.0, 0.0),
                        egui::Align2::RIGHT_CENTER,
                        size_txt,
                        FontId::proportional(12.0),
                        weak,
                    );
                }
            }
        });
    };
    if compact {
        let n = ((max.y - 30.0) / row_h).max(3.0) as usize;
        show(ui, &a.entries[..a.entries.len().min(n)]);
        if a.entries.len() > n {
            ui.label(
                egui::RichText::new(tr!("preview.more_items", n = a.entries.len() - n))
                    .weak()
                    .small(),
            );
        }
    } else {
        let total = a.entries.len();
        egui::ScrollArea::vertical()
            .id_salt("archive")
            .max_height(max.y - 30.0)
            .auto_shrink([false, false])
            .show_rows(ui, row_h, total, |ui, range| show(ui, &a.entries[range]));
        if a.truncated {
            ui.label(
                egui::RichText::new(tr!("preview.archive_limit", n = ARCHIVE_ENTRIES))
                    .weak()
                    .italics(),
            );
        }
    }
}

/// Vẽ một tài liệu đã đọc.
pub fn doc_ui(ui: &mut Ui, d: &Doc, max: egui::Vec2, compact: bool) {
    match d {
        Doc::Page(p) => {
            if compact {
                page_ui(ui, p, max, true);
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("office_page")
                    .max_height(max.y)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.vertical_centered(|ui| page_ui(ui, p, vec2(max.x - 24.0, max.y), false));
                    });
            }
        }
        Doc::Sheet(s) => sheet_ui(ui, s, max, compact),
        Doc::Slide(s) => slide_ui(ui, s, max, compact),
        Doc::Archive(a) => archive_ui(ui, a, max, compact),
    }
}
