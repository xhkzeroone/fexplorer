//! Render PDF thành ảnh từng trang bằng `pdftoppm` (poppler), để xem trong Quick Look /
//! Preview pane. DOCX/XLSX/PPTX/ODF/CSV/Markdown có trình đọc riêng trong [`crate::office`];
//! các định dạng Office cũ (`.doc`, `.ppt`…) chỉ hiện icon.
//!
//! Chạy ở thread nền; kết quả lưu ở `~/.cache/fexplorer/preview/<khoá>/`, khoá tính từ
//! đường dẫn + thời điểm sửa + kích thước, nên mở lại file cũ là có ngay.

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

/// Số trang tối đa được render.
pub const MAX_PAGES: u32 = 30;
const DPI: &str = "110";

pub fn supported(ext: &str) -> bool {
    ext == "pdf"
}

#[derive(Clone, Debug)]
pub enum DocState {
    /// Đang chuyển sang PDF (Office) hoặc đang render.
    Loading,
    /// `pages` có thể đang tăng dần (trang 1 có trước, các trang sau tới sau).
    Ready {
        pages: Vec<PathBuf>,
        total: Option<u32>,
        done: bool,
    },
    Failed(String),
}

pub type Shared = Arc<Mutex<DocState>>;

fn cache_dir(path: &Path) -> Option<PathBuf> {
    let m = fs::metadata(path).ok()?;
    let mut h = DefaultHasher::new();
    path.hash(&mut h);
    m.mtime().hash(&mut h);
    m.mtime_nsec().hash(&mut h);
    m.size().hash(&mut h);
    Some(
        dirs::cache_dir()?
            .join("fexplorer/preview")
            .join(format!("{:016x}", h.finish())),
    )
}

fn list_pages(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let n = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            n.starts_with("p-") && n.ends_with(".png")
        })
        .collect();
    // pdftoppm đánh số có đệm 0 theo tổng số trang, nhưng sắp theo số cho chắc
    v.sort_by_key(|p| {
        p.file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix("p-"))
            .and_then(|n| n.parse::<u32>().ok())
    });
    v
}

fn page_count(pdf: &Path) -> Option<u32> {
    let out = Command::new("pdfinfo")
        .arg(pdf)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("Pages:"))
        .and_then(|n| n.trim().parse().ok())
}

fn run(cmd: &mut Command) -> Result<(), String> {
    let out = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() {
            format!("exit {}", out.status)
        } else {
            err
        })
    }
}

fn render_pages(pdf: &Path, dir: &Path, first: u32, last: u32) -> Result<(), String> {
    run(Command::new("pdftoppm")
        .args([
            "-png",
            "-r",
            DPI,
            "-f",
            &first.to_string(),
            "-l",
            &last.to_string(),
        ])
        .arg(pdf)
        .arg(dir.join("p")))
}

/// Bắt đầu render ở nền. Trả về trạng thái dùng chung để UI đọc mỗi khung hình.
pub fn start(path: &Path) -> Shared {
    let state: Shared = Arc::new(Mutex::new(DocState::Loading));
    let Some(dir) = cache_dir(path) else {
        *state.lock().unwrap() = DocState::Failed(tr!("preview.render_failed"));
        return state;
    };
    // Đã có trong cache?
    let done_mark = dir.join("done");
    if done_mark.exists() {
        let pages = list_pages(&dir);
        if !pages.is_empty() {
            let total = fs::read_to_string(&done_mark)
                .ok()
                .and_then(|s| s.trim().parse().ok());
            *state.lock().unwrap() = DocState::Ready {
                pages,
                total,
                done: true,
            };
            return state;
        }
    }
    let (pdf, st) = (path.to_path_buf(), state.clone());
    std::thread::spawn(move || {
        let set = |s: DocState| *st.lock().unwrap() = s;
        let result = (|| -> Result<(), String> {
            fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let total = page_count(&pdf);
            let last = total.unwrap_or(MAX_PAGES).clamp(1, MAX_PAGES);
            // Trang đầu trước để hiện ngay, phần còn lại sau
            render_pages(&pdf, &dir, 1, 1)?;
            set(DocState::Ready {
                pages: list_pages(&dir),
                total,
                done: last == 1,
            });
            if last > 1 {
                render_pages(&pdf, &dir, 2, last)?;
            }
            let pages = list_pages(&dir);
            if pages.is_empty() {
                return Err(tr!("preview.render_failed"));
            }
            let _ = fs::write(&done_mark, total.map(|t| t.to_string()).unwrap_or_default());
            set(DocState::Ready {
                pages,
                total,
                done: true,
            });
            Ok(())
        })();
        if let Err(e) = result {
            // Giữ các trang đã có nếu lỗi xảy ra giữa chừng
            let mut g = st.lock().unwrap();
            if !matches!(&*g, DocState::Ready { pages, .. } if !pages.is_empty()) {
                *g = DocState::Failed(e);
            } else if let DocState::Ready { done, .. } = &mut *g {
                *done = true;
            }
        }
    });
    state
}
