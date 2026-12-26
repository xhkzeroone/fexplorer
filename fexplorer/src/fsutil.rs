//! Đọc thư mục, sao chép/di chuyển, ổ đĩa, định dạng kích thước & loại file.

use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::actions::SortKey;

pub use w11ui::icons::FileKind as Kind;

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub hidden: bool,
    pub kind: Kind,
    pub ext: String,
    /// Độ sâu trong chế độ xem dạng cây (0 = mục của thư mục đang mở)
    pub depth: u16,
}

pub fn ext_of(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

pub fn kind_of(ext: &str, is_dir: bool, mode: u32) -> Kind {
    if is_dir {
        return Kind::Folder;
    }
    match ext {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg" | "tif" | "tiff" | "avif"
        | "heic" => Kind::Image,
        "mp4" | "mkv" | "webm" | "avi" | "mov" | "wmv" | "flv" | "m4v" => Kind::Video,
        "mp3" | "flac" | "ogg" | "opus" | "wav" | "m4a" | "aac" | "wma" => Kind::Audio,
        "txt" | "md" | "log" | "ini" | "cfg" | "conf" | "csv" | "nfo" | "rst" => Kind::Text,
        "rs" | "c" | "h" | "cpp" | "hpp" | "cc" | "py" | "js" | "ts" | "tsx" | "jsx" | "json"
        | "toml" | "yaml" | "yml" | "sh" | "bash" | "zsh" | "fish" | "html" | "css" | "scss"
        | "xml" | "java" | "kt" | "go" | "rb" | "php" | "lua" | "sql" | "cs" | "swift"
        | "zig" | "nix" | "vue" | "svelte" => Kind::Code,
        "zip" | "tar" | "gz" | "xz" | "zst" | "bz2" | "7z" | "rar" | "tgz" | "deb" | "rpm"
        | "pkg" | "iso" => Kind::Archive,
        "pdf" => Kind::Pdf,
        "doc" | "docx" | "odt" | "xls" | "xlsx" | "ods" | "ppt" | "pptx" | "odp" | "rtf"
        | "epub" => Kind::Document,
        "exe" | "appimage" | "bin" | "run" => Kind::Executable,
        _ if mode & 0o111 != 0 && ext.is_empty() => Kind::Executable,
        _ => Kind::Other,
    }
}

pub fn type_label(e: &Entry) -> String {
    if e.is_dir {
        return tr!("type.folder");
    }
    let key = match e.ext.as_str() {
        "txt" | "md" | "pdf" | "png" | "gif" | "svg" | "webp" | "zip" | "mp3" | "mp4" | "mkv" | "rs" | "py"
        | "js" | "json" | "toml" | "sh" | "html" | "desktop" => format!("type.{}", e.ext),
        "jpg" | "jpeg" => "type.jpg".into(),
        "" if e.kind == Kind::Executable => "type.app".into(),
        "" => "type.file".into(),
        _ => return tr!("type.ext", ext = e.ext.to_uppercase()),
    };
    tr!(&key)
}

pub fn list_dir(dir: &Path, show_hidden: bool) -> io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for item in fs::read_dir(dir)? {
        let Ok(item) = item else { continue };
        let name = item.file_name().to_string_lossy().to_string();
        let hidden = name.starts_with('.');
        if hidden && !show_hidden {
            continue;
        }
        let path = item.path();
        let lmeta = item.metadata().ok();
        let is_symlink = lmeta.as_ref().is_some_and(|m| m.file_type().is_symlink());
        // Theo symlink để biết đích là thư mục hay file
        let meta = if is_symlink { fs::metadata(&path).ok() } else { lmeta };
        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
        let mode = meta.as_ref().map(|m| m.permissions().mode()).unwrap_or(0);
        let ext = if is_dir { String::new() } else { ext_of(&path) };
        out.push(Entry {
            kind: kind_of(&ext, is_dir, mode),
            ext,
            size: if is_dir { 0 } else { meta.as_ref().map(|m| m.len()).unwrap_or(0) },
            modified: meta.as_ref().and_then(|m| m.modified().ok()),
            name,
            path,
            is_dir,
            is_symlink,
            hidden,
            depth: 0,
        });
    }
    Ok(out)
}

pub fn sort_entries(v: &mut [Entry], key: SortKey, desc: bool) {
    v.sort_by(|a, b| {
        // Thư mục luôn đứng trước, như Explorer
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            let o = match key {
                SortKey::Name => natord(&a.name, &b.name),
                SortKey::Modified => a.modified.cmp(&b.modified),
                SortKey::Type => a.ext.cmp(&b.ext).then_with(|| natord(&a.name, &b.name)),
                SortKey::Size => a.size.cmp(&b.size),
            };
            if desc { o.reverse() } else { o }
        })
    });
}

/// So sánh "tự nhiên": file2 < file10, không phân biệt hoa thường.
pub fn natord(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut ai, mut bi) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = ai.peek().copied().filter(|c| c.is_ascii_digit()) {
                    na.push(c);
                    ai.next();
                }
                let mut nb = String::new();
                while let Some(c) = bi.peek().copied().filter(|c| c.is_ascii_digit()) {
                    nb.push(c);
                    bi.next();
                }
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let o = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(x), Some(y)) => {
                let o = x.to_lowercase().cmp(y.to_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                ai.next();
                bi.next();
            }
        }
    }
}

pub fn human_size(bytes: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if v >= 100.0 { format!("{v:.0} {}", U[i]) } else { format!("{v:.1} {}", U[i]) }
}

pub fn fmt_time(t: Option<SystemTime>) -> String {
    t.map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%d/%m/%Y %H:%M").to_string())
        .unwrap_or_default()
}

pub fn mode_string(mode: u32, is_dir: bool) -> String {
    let mut s = String::with_capacity(10);
    s.push(if is_dir { 'd' } else { '-' });
    for shift in [6, 3, 0] {
        let b = (mode >> shift) & 7;
        s.push(if b & 4 != 0 { 'r' } else { '-' });
        s.push(if b & 2 != 0 { 'w' } else { '-' });
        s.push(if b & 1 != 0 { 'x' } else { '-' });
    }
    s
}

pub fn user_name(uid: u32) -> String {
    // SAFETY: getpwuid trả về con trỏ tới vùng tĩnh hoặc null; ta copy chuỗi ngay.
    unsafe {
        let pw = libc::getpwuid(uid);
        if pw.is_null() {
            return uid.to_string();
        }
        std::ffi::CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned()
    }
}

pub fn group_name(gid: u32) -> String {
    // SAFETY: như user_name.
    unsafe {
        let gr = libc::getgrgid(gid);
        if gr.is_null() {
            return gid.to_string();
        }
        std::ffi::CStr::from_ptr((*gr).gr_name).to_string_lossy().into_owned()
    }
}

pub fn owner_of(meta: &fs::Metadata) -> String {
    format!("{} : {}", user_name(meta.uid()), group_name(meta.gid()))
}

/// Non-clashing target name: "a.txt" -> "a - Copy.txt" -> "a - Copy (2).txt"
pub fn unique_dest(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() && first.symlink_metadata().is_err() {
        return first;
    }
    let p = Path::new(name);
    let (stem, ext) = match (p.file_stem(), p.extension()) {
        (Some(s), Some(e)) if !name.starts_with('.') || name.matches('.').count() > 1 => {
            (s.to_string_lossy().to_string(), format!(".{}", e.to_string_lossy()))
        }
        _ => (name.to_string(), String::new()),
    };
    for i in 1.. {
        let cand = if i == 1 {
            format!("{stem}{}{ext}", tr!("name.copy_suffix"))
        } else {
            format!("{stem}{}{ext}", tr!("name.copy_suffix_n", n = i))
        };
        let c = dir.join(cand);
        if !c.exists() && c.symlink_metadata().is_err() {
            return c;
        }
    }
    unreachable!()
}

/// A name that does not exist yet: "New folder", "New folder (2)"...
pub fn unique_new(dir: &Path, base: &str, ext: &str) -> PathBuf {
    for i in 1.. {
        let n = if i == 1 { format!("{base}{ext}") } else { format!("{base} ({i}){ext}") };
        let c = dir.join(n);
        if c.symlink_metadata().is_err() {
            return c;
        }
    }
    unreachable!()
}

pub fn copy_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(src)?;
    if meta.file_type().is_symlink() {
        let target = fs::read_link(src)?;
        std::os::unix::fs::symlink(target, dst)?;
    } else if meta.is_dir() {
        fs::create_dir(dst)?;
        for item in fs::read_dir(src)? {
            let item = item?;
            copy_recursive(&item.path(), &dst.join(item.file_name()))?;
        }
        let _ = fs::set_permissions(dst, meta.permissions());
    } else {
        fs::copy(src, dst)?;
    }
    Ok(())
}

pub fn move_path(src: &Path, dst: &Path) -> io::Result<()> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        // Khác phân vùng (EXDEV) -> sao chép rồi xoá
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
            copy_recursive(src, dst)?;
            if fs::symlink_metadata(src)?.is_dir() {
                fs::remove_dir_all(src)
            } else {
                fs::remove_file(src)
            }
        }
        Err(e) => Err(e),
    }
}

pub fn remove_permanently(p: &Path) -> io::Result<()> {
    if fs::symlink_metadata(p)?.is_dir() { fs::remove_dir_all(p) } else { fs::remove_file(p) }?;
    // Mục trong thùng rác: xoá luôn file .trashinfo đi kèm
    if let Some(info) = trash_info_path(p) {
        let _ = fs::remove_file(info);
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Thùng rác freedesktop: ~/.local/share/Trash/{files,info}

/// Đường dẫn nằm trong thùng rác (kể cả chính thư mục thùng rác)
pub fn in_trash(p: &Path) -> bool {
    p.starts_with(trash_dir())
}

/// Mục ở cấp đầu của thùng rác (khôi phục được)
pub fn is_trash_item(p: &Path) -> bool {
    p.parent() == Some(trash_dir().as_path())
}

fn trash_info_path(p: &Path) -> Option<PathBuf> {
    if !is_trash_item(p) {
        return None;
    }
    let mut name = p.file_name()?.to_os_string();
    name.push(".trashinfo");
    Some(trash_dir().parent()?.join("info").join(name))
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// Vị trí gốc và thời điểm xoá của một mục trong thùng rác.
pub fn trash_origin(p: &Path) -> Option<(PathBuf, String)> {
    use std::os::unix::ffi::OsStringExt;
    let text = fs::read_to_string(trash_info_path(p)?).ok()?;
    let mut path = None;
    let mut date = String::new();
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("Path=") {
            path = Some(PathBuf::from(std::ffi::OsString::from_vec(percent_decode(v.trim()))));
        } else if let Some(v) = line.strip_prefix("DeletionDate=") {
            date = v.trim().replace('T', " ");
        }
    }
    let path = path?;
    // Path tương đối: tính từ thư mục gốc chứa thùng rác (với thùng rác trong HOME là "/")
    let path = if path.is_absolute() { path } else { PathBuf::from("/").join(path) };
    Some((path, date))
}

/// Khôi phục về vị trí gốc; trả về đường dẫn đã khôi phục.
/// Chỗ cũ đã có file cùng tên thì thêm hậu tố " (2)", " (3)"…
pub fn restore_from_trash(p: &Path) -> io::Result<PathBuf> {
    let (orig, _) = trash_origin(p).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "missing .trashinfo"))?;
    if let Some(parent) = orig.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut dest = orig.clone();
    let mut k = 2;
    while fs::symlink_metadata(&dest).is_ok() {
        let stem = orig.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let ext = orig.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        dest = orig.with_file_name(format!("{stem} ({k}){ext}"));
        k += 1;
    }
    if fs::rename(p, &dest).is_err() {
        // khác ổ đĩa: chép rồi xoá
        copy_recursive(p, &dest)?;
        if fs::symlink_metadata(p)?.is_dir() { fs::remove_dir_all(p) } else { fs::remove_file(p) }?;
    }
    if let Some(info) = trash_info_path(p) {
        let _ = fs::remove_file(info);
    }
    Ok(dest)
}

/// Tất cả mục cấp đầu của thùng rác (kể cả ẩn).
pub fn trash_items() -> Vec<PathBuf> {
    fs::read_dir(trash_dir()).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default()
}

/// Tổng dung lượng + số file + số thư mục (đệ quy, không theo symlink).
pub fn dir_stats(p: &Path) -> (u64, u64, u64) {
    let (mut size, mut files, mut dirs) = (0, 0, 0);
    let mut stack = vec![p.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for item in rd.flatten() {
            let Ok(m) = item.metadata() else { continue };
            if m.is_dir() {
                dirs += 1;
                stack.push(item.path());
            } else {
                files += 1;
                size += m.len();
            }
        }
    }
    (size, files, dirs)
}

#[derive(Clone, Debug)]
pub struct Drive {
    pub device: String,
    pub mount: PathBuf,
    pub fstype: String,
    pub total: u64,
    pub free: u64,
    pub label: String,
}

pub fn drives() -> Vec<Drive> {
    let Ok(txt) = fs::read_to_string("/proc/mounts") else { return vec![] };
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for line in txt.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 3 || !f[0].starts_with("/dev/") {
            continue;
        }
        let mount = f[1].replace("\\040", " ");
        let ok_mount = mount == "/"
            || mount.starts_with("/run/media/")
            || mount.starts_with("/media/")
            || mount.starts_with("/mnt/")
            || mount == "/home";
        if !ok_mount || !seen.insert(f[0].to_string()) {
            continue;
        }
        let (total, free) = statvfs(&mount).unwrap_or((0, 0));
        let label = if mount == "/" {
            tr!("place.system_drive")
        } else {
            Path::new(&mount).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or(mount.clone())
        };
        out.push(Drive {
            device: f[0].into(),
            mount: mount.into(),
            fstype: f[2].into(),
            total,
            free,
            label,
        });
    }
    out
}

fn statvfs(p: &str) -> Option<(u64, u64)> {
    let c = CString::new(p).ok()?;
    // SAFETY: struct statvfs được khởi tạo zero và chỉ đọc sau khi gọi thành công.
    unsafe {
        let mut s: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c.as_ptr(), &mut s) != 0 {
            return None;
        }
        let bs = s.f_frsize as u64;
        Some((s.f_blocks as u64 * bs, s.f_bavail as u64 * bs))
    }
}

pub fn trash_dir() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from("~/.local/share")).join("Trash/files")
}

pub fn expand_tilde(s: &str) -> PathBuf {
    if let Some(rest) = s.strip_prefix('~') {
        if let Some(h) = dirs::home_dir() {
            return h.join(rest.trim_start_matches('/'));
        }
    }
    PathBuf::from(s)
}

pub fn open_terminal(dir: &Path) {
    let candidates: Vec<String> = std::env::var("TERMINAL")
        .into_iter()
        .chain(["konsole", "kitty", "alacritty", "foot", "wezterm", "gnome-terminal", "xterm"].map(String::from))
        .collect();
    for t in candidates {
        let mut cmd = std::process::Command::new(&t);
        if t == "konsole" {
            cmd.arg("--workdir").arg(dir);
        }
        if cmd.current_dir(dir).spawn().is_ok() {
            return;
        }
    }
}
