//! Thư mục ghim ở menu trái (như "Quick access" của Windows 11).
//!
//! Lưu ở `~/.config/fexplorer/pinned`, mỗi dòng một đường dẫn. Mọi cửa sổ dùng chung file này:
//! cửa sổ nào ghim/bỏ ghim thì các cửa sổ khác thấy ngay ở khung hình sau (theo thời điểm sửa file).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

struct Pins {
    list: Vec<PathBuf>,
    mtime: Option<SystemTime>,
    loaded: bool,
}

static PINS: Mutex<Pins> = Mutex::new(Pins {
    list: Vec::new(),
    mtime: None,
    loaded: false,
});

fn file() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("fexplorer/pinned"))
}

fn mtime() -> Option<SystemTime> {
    file()
        .and_then(|f| fs::metadata(f).ok())
        .and_then(|m| m.modified().ok())
}

/// Đọc lại file nếu cửa sổ khác vừa sửa.
fn sync(p: &mut Pins) {
    let m = mtime();
    if p.loaded && m == p.mtime {
        return;
    }
    p.loaded = true;
    p.mtime = m;
    p.list = file()
        .and_then(|f| fs::read_to_string(f).ok())
        .map(|t| {
            t.lines()
                .filter(|l| !l.trim().is_empty())
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default();
}

fn save(p: &mut Pins) {
    let Some(f) = file() else { return };
    let _ = fs::create_dir_all(f.parent().unwrap());
    let text: String = p
        .list
        .iter()
        .map(|x| format!("{}\n", x.display()))
        .collect();
    // ghi file tạm rồi đổi tên: cửa sổ khác không bao giờ đọc phải file dở
    let tmp = f.with_extension("tmp");
    if fs::write(&tmp, text).is_ok() {
        let _ = fs::rename(&tmp, &f);
    }
    p.mtime = mtime();
    // tile rộng / lớn liệt kê các thư mục ghim
    crate::tile::publish_soon();
}

/// Danh sách thư mục đang ghim, theo thứ tự.
pub fn list() -> Vec<PathBuf> {
    let mut p = PINS.lock().unwrap();
    sync(&mut p);
    p.list.clone()
}

pub fn is_pinned(path: &Path) -> bool {
    let mut p = PINS.lock().unwrap();
    sync(&mut p);
    p.list.iter().any(|x| x == path)
}

pub fn pin(paths: &[PathBuf]) {
    let mut p = PINS.lock().unwrap();
    sync(&mut p);
    for x in paths {
        if x.is_dir() && !p.list.contains(x) {
            p.list.push(x.clone());
        }
    }
    save(&mut p);
}

pub fn unpin(paths: &[PathBuf]) {
    let mut p = PINS.lock().unwrap();
    sync(&mut p);
    p.list.retain(|x| !paths.contains(x));
    save(&mut p);
}

/// Đổi chỗ: đưa thư mục `from` tới chỗ của thư mục `to`.
pub fn move_to(from: &Path, to: &Path) {
    let mut p = PINS.lock().unwrap();
    sync(&mut p);
    let (Some(i), Some(j)) = (
        p.list.iter().position(|x| x == from),
        p.list.iter().position(|x| x == to),
    ) else {
        return;
    };
    if i != j {
        let x = p.list.remove(i);
        p.list.insert(j, x);
        save(&mut p);
    }
}
