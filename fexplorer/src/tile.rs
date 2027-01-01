//! Live tile trên Start screen của wdock (`w11ui::tile`, luật: `w11ui/docs/design/6-tiles.md`):
//! chỗ trống của ổ chứa thư mục nhà (số to; màu cảnh báo khi còn dưới 10%), file mở gần đây
//! (từ `recently-used.xbel`, mọi app cùng ghi), các thư mục ghim (tile rộng / lớn). Cửa sổ ghi khi
//! mở và khi ghim / bỏ ghim; đóng cửa sổ thì dock chạy `fexplorer --tile` 30 phút một lần
//! (`X-W11-Tile`).

use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use w11ui::tile::{Frame, Size, Template, Tile};

use crate::fsutil::human_size;

pub const DESKTOP_ID: &str = "fexplorer";
/// Còn ít hơn chừng này phần chỗ trống thì tile đổi màu cảnh báo.
const LOW: f64 = 0.10;
/// Màu cảnh báo (Fluent "critical").
const LOW_ACCENT: &str = "#c42b1c";

fn name_of(p: &Path) -> String {
    p.file_name().map_or_else(
        || p.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// File mở gần đây còn trên máy, mới nhất trước (đọc thẳng `recently-used.xbel`: chỉ cần href
/// và modified của từng bookmark).
pub fn recent_files(n: usize) -> Vec<PathBuf> {
    let Some(f) = dirs::data_dir().map(|d| d.join("recently-used.xbel")) else {
        return vec![];
    };
    let Ok(text) = std::fs::read_to_string(f) else {
        return vec![];
    };
    let attr = |tag: &str, name: &str| -> Option<String> {
        let k = format!("{name}=\"");
        let i = tag.find(&k)? + k.len();
        Some(tag[i..].split('"').next()?.to_string())
    };
    let mut v: Vec<(String, PathBuf)> = text
        .split("<bookmark ")
        .skip(1)
        .filter_map(|b| {
            let tag = &b[..b.find('>')?];
            let href = attr(tag, "href")?;
            let path = href.strip_prefix("file://")?;
            let path = PathBuf::from(std::ffi::OsString::from_vec(crate::fsutil::percent_decode(
                path,
            )));
            // thời điểm dạng ISO 8601: so chữ là so thời gian
            let when = attr(tag, "modified")
                .or_else(|| attr(tag, "visited"))
                .unwrap_or_default();
            Some((when, path))
        })
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    let mut out: Vec<PathBuf> = vec![];
    for (_, p) in v {
        if out.len() == n {
            break;
        }
        if p.is_file() && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

pub fn build() -> Tile {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    let mut frames = vec![];
    let mut accent = None;
    if let Some((total, free)) =
        crate::fsutil::statvfs(&home.display().to_string()).filter(|(t, _)| *t > 0)
    {
        // nhà nằm trên ổ hệ thống (một phân vùng) hay phân vùng riêng
        let same = std::fs::metadata(&home).ok().map(|m| m.dev())
            == std::fs::metadata("/").ok().map(|m| m.dev());
        let title = if same {
            tr!("place.system_drive")
        } else {
            tr!("place.home")
        };
        let used = 1.0 - free as f64 / total as f64;
        if (free as f64) < total as f64 * LOW {
            accent = Some(LOW_ACCENT.to_string());
        }
        // số to ngắn ("91%"): chữ bên cạnh nó trên tile rộng chỉ còn ~110 px
        frames.push(Frame {
            template: Template::BigText,
            title,
            big: format!("{:.0}%", used * 100.0),
            lines: vec![
                tr!("tile.used"),
                tr!("tile.free", free = human_size(free)),
                tr!("tile.of", total = human_size(total)),
            ],
            ..Default::default()
        });
    }
    let recent = recent_files(6);
    if !recent.is_empty() {
        frames.push(Frame {
            template: Template::List,
            title: tr!("tile.recent"),
            lines: recent.iter().map(|p| name_of(p)).collect(),
            ..Default::default()
        });
    }
    let pins: Vec<String> = crate::pins::list()
        .iter()
        .filter(|p| p.is_dir())
        .map(|p| name_of(p))
        .take(6)
        .collect();
    if !pins.is_empty() {
        frames.push(Frame {
            template: Template::List,
            sizes: vec![Size::Wide, Size::Large],
            title: tr!("tile.pinned"),
            lines: pins,
            ..Default::default()
        });
    }
    // chỗ trống đổi theo giờ: quá 2 giờ không ai ghi lại thì về icon
    Tile {
        frames,
        accent,
        expires: Some(w11ui::tile::now() + 2 * 3600),
        ..Default::default()
    }
}

pub fn publish() {
    let t = build();
    let r = if t.frames.is_empty() {
        w11ui::tile::clear(DESKTOP_ID)
    } else {
        w11ui::tile::publish(DESKTOP_ID, &t)
    };
    if let Err(e) = r {
        eprintln!("fexplorer: tile: {e}");
    }
}

static BUSY: AtomicBool = AtomicBool::new(false);

/// [`publish`] ở luồng phụ (cửa sổ vừa mở, vừa ghim / bỏ ghim); mỗi lúc một lần.
pub fn publish_soon() {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(|| {
        publish();
        BUSY.store(false, Ordering::Release);
    });
}

/// `fexplorer --tile`: ghi tile rồi thoát.
pub fn run() -> i32 {
    crate::app::init_language();
    publish();
    0
}
