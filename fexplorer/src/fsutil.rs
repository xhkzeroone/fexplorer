//! Đọc thư mục, sao chép/di chuyển, ổ đĩa, định dạng kích thước & loại file.

use std::collections::HashMap;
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
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg" | "tif" | "tiff"
        | "avif" | "heic" => Kind::Image,
        "mp4" | "mkv" | "webm" | "avi" | "mov" | "wmv" | "flv" | "m4v" => Kind::Video,
        "mp3" | "flac" | "ogg" | "opus" | "wav" | "m4a" | "aac" | "wma" => Kind::Audio,
        "txt" | "md" | "log" | "ini" | "cfg" | "conf" | "csv" | "nfo" | "rst" => Kind::Text,
        "rs" | "c" | "h" | "cpp" | "hpp" | "cc" | "py" | "js" | "ts" | "tsx" | "jsx" | "json"
        | "toml" | "yaml" | "yml" | "sh" | "bash" | "zsh" | "fish" | "html" | "css" | "scss"
        | "xml" | "java" | "kt" | "go" | "rb" | "php" | "lua" | "sql" | "cs" | "swift" | "zig"
        | "nix" | "vue" | "svelte" => Kind::Code,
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
        "txt" | "md" | "pdf" | "png" | "gif" | "svg" | "webp" | "zip" | "mp3" | "mp4" | "mkv"
        | "rs" | "py" | "js" | "json" | "toml" | "sh" | "html" | "desktop" => {
            format!("type.{}", e.ext)
        }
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
        let meta = if is_symlink {
            fs::metadata(&path).ok()
        } else {
            lmeta
        };
        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
        let mode = meta.as_ref().map(|m| m.permissions().mode()).unwrap_or(0);
        let ext = if is_dir { String::new() } else { ext_of(&path) };
        out.push(Entry {
            kind: kind_of(&ext, is_dir, mode),
            ext,
            size: if is_dir {
                0
            } else {
                meta.as_ref().map(|m| m.len()).unwrap_or(0)
            },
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
    if v >= 100.0 {
        format!("{v:.0} {}", U[i])
    } else {
        format!("{v:.1} {}", U[i])
    }
}

pub fn fmt_time(t: Option<SystemTime>) -> String {
    t.map(|t| {
        chrono::DateTime::<chrono::Local>::from(t)
            .format("%d/%m/%Y %H:%M")
            .to_string()
    })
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
        std::ffi::CStr::from_ptr((*pw).pw_name)
            .to_string_lossy()
            .into_owned()
    }
}

pub fn group_name(gid: u32) -> String {
    // SAFETY: như user_name.
    unsafe {
        let gr = libc::getgrgid(gid);
        if gr.is_null() {
            return gid.to_string();
        }
        std::ffi::CStr::from_ptr((*gr).gr_name)
            .to_string_lossy()
            .into_owned()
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
        (Some(s), Some(e)) if !name.starts_with('.') || name.matches('.').count() > 1 => (
            s.to_string_lossy().to_string(),
            format!(".{}", e.to_string_lossy()),
        ),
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
        let n = if i == 1 {
            format!("{base}{ext}")
        } else {
            format!("{base} ({i}){ext}")
        };
        let c = dir.join(n);
        if c.symlink_metadata().is_err() {
            return c;
        }
    }
    unreachable!()
}

/// Stop asked for the copies, moves and deletes running (the Stop button, or Stop and close).
/// They stop at a safe point: a file half copied is removed from the destination (it is ours,
/// made by this copy), the sources are never touched.
static STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn request_stop(on: bool) {
    STOP.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Stop asked for all of them (not only for one job).
pub fn stop_requested_all() -> bool {
    STOP.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn stop_requested() -> bool {
    STOP.load(std::sync::atomic::Ordering::Relaxed)
        || PROGRESS.with(|p| p.borrow().as_ref().is_some_and(|p| p.stop.load(Relaxed)))
}

use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;

/// How far a copy, move, extraction or delete is (shown in its progress window and the status
/// bar). Made by the window, filled in by the job's thread.
#[derive(Default)]
pub struct Progress {
    /// Bytes and items in all (0 while still counting).
    pub total_bytes: AtomicU64,
    pub total_items: AtomicU64,
    pub done_bytes: AtomicU64,
    pub done_items: AtomicU64,
    /// Still counting what there is to do.
    pub counting: std::sync::atomic::AtomicBool,
    /// The file being worked on.
    pub current: std::sync::Mutex<String>,
    /// Stop this job (its Stop button).
    pub stop: std::sync::atomic::AtomicBool,
    /// The job is over (done, stopped or failed).
    pub finished: std::sync::atomic::AtomicBool,
}

impl Progress {
    fn file(&self, p: &Path) {
        *self.current.lock().unwrap_or_else(|e| e.into_inner()) = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
    }

    /// Count what `paths` hold (bytes of files, and files) before the work starts.
    pub fn count(&self, paths: &[PathBuf]) {
        self.counting.store(true, Relaxed);
        let (mut bytes, mut items) = (0, 0);
        for p in paths {
            match fs::symlink_metadata(p) {
                Ok(m) if m.is_dir() => {
                    let (b, f, d) = dir_stats(p);
                    bytes += b;
                    items += f + d + 1;
                }
                Ok(m) => {
                    bytes += m.len();
                    items += 1;
                }
                Err(_) => {}
            }
        }
        self.total_bytes.store(bytes, Relaxed);
        self.total_items.store(items, Relaxed);
        self.counting.store(false, Relaxed);
    }
}

thread_local! {
    /// The progress of the job running on this thread, if any.
    static PROGRESS: std::cell::RefCell<Option<std::sync::Arc<Progress>>> = const { std::cell::RefCell::new(None) };
}

/// The job on this thread reports to `p` from now on.
pub fn report_to(p: Option<std::sync::Arc<Progress>>) {
    PROGRESS.with(|c| *c.borrow_mut() = p);
}

fn progress(f: impl FnOnce(&Progress)) {
    PROGRESS.with(|c| {
        if let Some(p) = c.borrow().as_ref() {
            f(p)
        }
    });
}

/// One item (file, folder, link) done.
pub fn item_done() {
    progress(|p| {
        p.done_items.fetch_add(1, Relaxed);
    });
}

fn bytes_done(n: u64) {
    progress(|p| {
        p.done_bytes.fetch_add(n, Relaxed);
    });
}

/// The error of a copy or move that was stopped (not shown as a failure).
pub fn is_stopped(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::Interrupted
}

fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "stopped")
}

/// Copy one file in pieces, so it can stop in the middle. The destination must not exist (it
/// is never overwritten); if the copy stops or fails, the part written is removed again.
/// Read to the end in pieces of 1 MB, stopping when asked to ([`request_stop`]).
fn copy_stoppable(from: &mut impl io::Read, to: &mut impl io::Write) -> io::Result<()> {
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if stop_requested() {
            return Err(stopped());
        }
        let n = match from.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted && !stop_requested() => continue,
            Err(e) => return Err(e),
        };
        to.write_all(&buf[..n])?;
        bytes_done(n as u64);
    }
}

fn copy_file(src: &Path, dst: &Path) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let mut from = fs::File::open(src)?;
    let perm = from.metadata()?.permissions();
    let mut to = fs::OpenOptions::new().write(true).create_new(true).open(dst)?;
    let r = (|| -> io::Result<()> {
        // copy_file_range first (in the kernel; shares blocks on btrfs/XFS), read/write if the
        // file systems cannot
        let mut fast = true;
        loop {
            if stop_requested() {
                return Err(stopped());
            }
            if fast {
                // SAFETY: two open files, offsets taken from (and moved in) the files
                let n = unsafe {
                    libc::copy_file_range(
                        from.as_raw_fd(),
                        std::ptr::null_mut(),
                        to.as_raw_fd(),
                        std::ptr::null_mut(),
                        16 << 20,
                        0,
                    )
                };
                if n == 0 {
                    return Ok(());
                }
                if n > 0 {
                    bytes_done(n as u64);
                    continue;
                }
                let e = io::Error::last_os_error();
                match e.raw_os_error() {
                    Some(libc::EINTR) => continue,
                    Some(libc::EXDEV | libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP | libc::EPERM) => {
                        fast = false;
                    }
                    _ => return Err(e),
                }
            } else {
                return copy_stoppable(&mut from, &mut to);
            }
        }
    })();
    match r {
        Ok(()) => {
            drop(to);
            let _ = fs::set_permissions(dst, perm);
            Ok(())
        }
        Err(e) => {
            drop(to);
            let _ = fs::remove_file(dst);
            Err(e)
        }
    }
}

pub fn copy_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    if stop_requested() {
        return Err(stopped());
    }
    let meta = fs::symlink_metadata(src)?;
    progress(|p| p.file(src));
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
        copy_file(src, dst)?;
    }
    item_done();
    Ok(())
}

pub fn move_path(src: &Path, dst: &Path) -> io::Result<()> {
    progress(|p| p.file(src));
    match fs::rename(src, dst) {
        // the same drive: moved at once (the job counts it done when it ends)
        Ok(()) => Ok(()),
        // Khác phân vùng (EXDEV) -> sao chép rồi xoá; nguồn chỉ bị xoá khi đã chép xong hết
        // (dừng hay lỗi giữa chừng: nguồn còn nguyên)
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
    if fs::symlink_metadata(p)?.is_dir() {
        fs::remove_dir_all(p)
    } else {
        fs::remove_file(p)
    }?;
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

pub fn percent_decode(s: &str) -> Vec<u8> {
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
            path = Some(PathBuf::from(std::ffi::OsString::from_vec(percent_decode(
                v.trim(),
            ))));
        } else if let Some(v) = line.strip_prefix("DeletionDate=") {
            date = v.trim().replace('T', " ");
        }
    }
    let path = path?;
    // Path tương đối: tính từ thư mục gốc chứa thùng rác (với thùng rác trong HOME là "/")
    let path = if path.is_absolute() {
        path
    } else {
        PathBuf::from("/").join(path)
    };
    Some((path, date))
}

/// Khôi phục về vị trí gốc; trả về đường dẫn đã khôi phục.
/// Chỗ cũ đã có file cùng tên thì thêm hậu tố " (2)", " (3)"…
pub fn restore_from_trash(p: &Path) -> io::Result<PathBuf> {
    let (orig, _) = trash_origin(p)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "missing .trashinfo"))?;
    if let Some(parent) = orig.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut dest = orig.clone();
    let mut k = 2;
    while fs::symlink_metadata(&dest).is_ok() {
        let stem = orig
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let ext = orig
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        dest = orig.with_file_name(format!("{stem} ({k}){ext}"));
        k += 1;
    }
    if fs::rename(p, &dest).is_err() {
        // khác ổ đĩa: chép rồi xoá
        copy_recursive(p, &dest)?;
        if fs::symlink_metadata(p)?.is_dir() {
            fs::remove_dir_all(p)
        } else {
            fs::remove_file(p)
        }?;
    }
    if let Some(info) = trash_info_path(p) {
        let _ = fs::remove_file(info);
    }
    Ok(dest)
}

/// Tất cả mục cấp đầu của thùng rác (kể cả ẩn).
pub fn trash_items() -> Vec<PathBuf> {
    fs::read_dir(trash_dir())
        .map(|rd| rd.flatten().map(|e| e.path()).collect())
        .unwrap_or_default()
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
    /// Thiết bị, vd. /dev/sdb1
    pub device: String,
    /// Điểm mount; rỗng khi chưa mount
    pub mount: PathBuf,
    pub fstype: String,
    pub total: u64,
    pub free: u64,
    pub label: String,
    pub mounted: bool,
    /// USB, thẻ nhớ… (đẩy ra được)
    pub removable: bool,
    /// Ổ đĩa chứa phân vùng (để tắt nguồn khi đẩy ra), vd. /dev/sdb
    pub disk: String,
    /// Điện thoại cắm cáp: không phải thiết bị khối; `device` là `usb:<cổng>`. Android gắn bằng
    /// FUSE MTP vào `mount` (gỡ được), iPhone mở qua kio-fuse (không bao giờ "mounted").
    pub phone: Option<Phone>,
    /// Ổ mạng (smb, sftp, nfs…): `device` là `net:<địa chỉ>`
    pub net: Option<crate::net::Net>,
}

/// Điện thoại cắm cáp USB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phone {
    /// iPhone, iPad (AFC, cần usbmuxd và bấm "Tin cậy" trên máy)
    Apple,
    /// Android ở chế độ truyền tệp (MTP)
    Android,
}

/// Thư mục chứa các điểm gắn điện thoại Android (một thư mục mỗi máy, theo tên máy).
fn phones_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("fexplorer-phones")
}

fn is_mount_point(p: &Path) -> bool {
    let want = p.display().to_string().replace(' ', "\\040");
    fs::read_to_string("/proc/mounts")
        .unwrap_or_default()
        .lines()
        .any(|l| l.split_whitespace().nth(1) == Some(want.as_str()))
}

/// Điện thoại đang cắm cáp, theo /sys/bus/usb: Apple theo mã hãng 05ac (iPhone, iPad, iPod),
/// Android theo giao diện USB tên "MTP" (chỉ có khi máy đặt chế độ truyền tệp).
fn phones() -> Vec<Drive> {
    phones_in(Path::new("/sys/bus/usb/devices"))
}

fn phones_in(sys: &Path) -> Vec<Drive> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(sys) else {
        return out;
    };
    let mut devs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    devs.sort();
    let read = |p: &Path, f: &str| {
        fs::read_to_string(p.join(f))
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };
    for d in &devs {
        let name = d
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        // thiết bị (1-2), không phải giao diện (1-2:1.0) hay hub gốc (usb1)
        if name.contains(':') || name.starts_with("usb") {
            continue;
        }
        let product = read(d, "product");
        let kind = if read(d, "idVendor") == "05ac"
            && ["iPhone", "iPad", "iPod"]
                .iter()
                .any(|k| product.contains(k))
        {
            Phone::Apple
        } else if devs.iter().any(|i| {
            i.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with(&format!("{name}:")))
                && read(i, "interface") == "MTP"
        }) {
            Phone::Android
        } else {
            continue;
        };
        let label = if product.is_empty() {
            match kind {
                Phone::Apple => "iPhone".into(),
                Phone::Android => "Android".into(),
            }
        } else {
            product.replace('_', " ")
        };
        let mount = match kind {
            Phone::Android => phones_dir().join(label.replace('/', "-")),
            Phone::Apple => PathBuf::new(),
        };
        let mounted = kind == Phone::Android && is_mount_point(&mount);
        out.push(Drive {
            device: format!("usb:{name}"),
            mount,
            fstype: match kind {
                Phone::Apple => "AFC".into(),
                Phone::Android => "MTP".into(),
            },
            total: 0,
            free: 0,
            label,
            mounted,
            removable: false,
            disk: String::new(),
            phone: Some(kind),
            net: None,
        });
    }
    out
}

/// Gắn điện thoại để duyệt như thư mục và trả về thư mục của nó.
/// - Android: công cụ FUSE MTP (aft-mtp-mount của android-file-transfer, simple-mtpfs, jmtpfs
///   hay mtpfs, cái nào có) vào `mount`.
/// - iPhone: kio-fuse gắn `afc:/` (KIO afc của kio-extras, cần usbmuxd), rồi vào thư mục của
///   máy (máy duy nhất, hoặc trùng tên); nhiều máy thì trả về gốc.
pub fn mount_phone(kind: Phone, label: &str, mount: &Path) -> Result<PathBuf, String> {
    match kind {
        Phone::Android => mount_mtp(mount),
        Phone::Apple => mount_afc(label),
    }
}

fn mount_mtp(mount: &Path) -> Result<PathBuf, String> {
    if is_mount_point(mount) {
        return Ok(mount.to_path_buf());
    }
    fs::create_dir_all(mount).map_err(|e| e.to_string())?;
    let tools = ["aft-mtp-mount", "simple-mtpfs", "jmtpfs", "mtpfs"];
    let Some(tool) = tools.iter().find(|t| which(t)) else {
        let _ = fs::remove_dir(mount);
        return Err(tr!("err.no_mtp_tool"));
    };
    let o = std::process::Command::new(tool)
        .arg(mount)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("{tool}: {e}"))?;
    // công cụ FUSE tự chạy nền khi đã gắn xong; chờ thêm một chút cho chắc
    for _ in 0..20 {
        if is_mount_point(mount) {
            return Ok(mount.to_path_buf());
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    let _ = fs::remove_dir(mount);
    let e = String::from_utf8_lossy(&o.stderr).trim().to_string();
    Err(if e.is_empty() {
        tr!("err.phone_locked")
    } else {
        e
    })
}

/// Gỡ điện thoại Android đã gắn bằng FUSE.
pub fn unmount_phone(mount: &Path) -> Result<(), String> {
    let tool = if which("fusermount3") {
        "fusermount3"
    } else {
        "fusermount"
    };
    let o = std::process::Command::new(tool)
        .arg("-u")
        .arg(mount)
        .output()
        .map_err(|e| format!("{tool}: {e}"))?;
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).trim().to_string());
    }
    let _ = fs::remove_dir(mount);
    Ok(())
}

fn which(cmd: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
}

fn mount_afc(label: &str) -> Result<PathBuf, String> {
    let o = std::process::Command::new("busctl")
        .args([
            "--user",
            "--timeout=60",
            "call",
            "org.kde.KIOFuse",
            "/org/kde/KIOFuse",
            "org.kde.KIOFuse.VFS",
            "mountUrl",
            "s",
            "afc:/",
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("busctl: {e}"))?;
    if !o.status.success() {
        let e = String::from_utf8_lossy(&o.stderr).trim().to_string();
        return Err(if e.is_empty() { "kio-fuse".into() } else { e });
    }
    // `s "/run/user/1000/kio-fuse-AbCd/afc"`
    let out = String::from_utf8_lossy(&o.stdout);
    let root = out
        .trim()
        .strip_prefix("s ")
        .map(|v| v.trim_matches('"').replace("\\\"", "\""))
        .ok_or_else(|| out.trim().to_string())?;
    let root = PathBuf::from(root);
    let subs: Vec<PathBuf> = fs::read_dir(&root)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    if subs.is_empty() {
        // usbmuxd chưa chạy, hay chưa bấm "Tin cậy" trên iPhone
        return Err(tr!("err.iphone_trust"));
    }
    let low = label.to_lowercase();
    let by_name = subs.iter().find(|p| {
        p.file_name()
            .is_some_and(|n| n.to_string_lossy().to_lowercase() == low)
    });
    Ok(match (by_name, subs.len()) {
        (Some(p), _) => p.clone(),
        (None, 1) => subs[0].clone(),
        _ => root,
    })
}

/// `p` là thư mục gốc của một điện thoại đã gắn (…/fexplorer-phones/<máy>, hay
/// …/kio-fuse-XXXX/afc/<máy>)?
pub fn phone_dir_kind(p: &Path) -> Option<Phone> {
    let parent = p.parent()?;
    if parent == phones_dir() {
        return Some(Phone::Android);
    }
    let base = parent.parent()?;
    if !base.file_name()?.to_string_lossy().starts_with("kio-fuse-") {
        return None;
    }
    match parent.file_name()?.to_str()? {
        "mtp" => Some(Phone::Android),
        "afc" => Some(Phone::Apple),
        _ => None,
    }
}

impl Drive {
    /// Ổ của hệ thống (/, /home…): không cho tháo
    pub fn is_system(&self) -> bool {
        self.phone.is_none()
            && self.net.is_none()
            && self.mounted
            && !(self.mount.starts_with("/run/media")
                || self.mount.starts_with("/media")
                || self.mount.starts_with("/mnt"))
    }
}

/// Dữ liệu đổi khi cắm/rút ổ hoặc mount/tháo: dùng để biết lúc nào cần quét lại (rẻ).
pub fn drives_signature() -> String {
    let mut s = fs::read_to_string("/proc/mounts").unwrap_or_default();
    if let Ok(rd) = fs::read_dir("/sys/class/block") {
        let mut v: Vec<String> = rd
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        s.push_str(&v.join(","));
    }
    // điện thoại cắm / rút, hay đổi sang chế độ truyền tệp
    for d in phones() {
        s.push_str(&d.device);
    }
    // ổ mạng gắn qua gvfs, danh sách chỗ đã lưu
    s.push_str(&crate::net::signature());
    s
}

/// Giải mã `\x20`… trong giá trị của `lsblk -P`.
fn unescape_hex(v: &str) -> String {
    let mut out = Vec::new();
    let b = v.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1] == b'x' {
            if let Ok(x) = u8::from_str_radix(&v[i + 2..i + 4], 16) {
                out.push(x);
                i += 4;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn lsblk_rows() -> Option<Vec<HashMap<String, String>>> {
    let o = std::process::Command::new("lsblk")
        .args([
            "-P",
            "-b",
            "-o",
            "NAME,PATH,FSTYPE,SIZE,LABEL,HOTPLUG,RM,TYPE,PARTTYPENAME,PKNAME",
        ])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !o.status.success() {
        return None;
    }
    let txt = String::from_utf8_lossy(&o.stdout);
    let mut rows = vec![];
    for line in txt.lines() {
        let mut m = HashMap::new();
        let mut rest = line;
        while let Some(eq) = rest.find("=\"") {
            let key = rest[..eq].trim().to_string();
            let after = &rest[eq + 2..];
            let Some(end) = after.find('"') else { break };
            m.insert(key, unescape_hex(&after[..end]));
            rest = &after[end + 1..];
        }
        rows.push(m);
    }
    Some(rows)
}

/// Ổ đĩa và phân vùng: đã mount (/, /home, /run/media…) và chưa mount (phân vùng khác, USB).
pub fn drives() -> Vec<Drive> {
    let txt = fs::read_to_string("/proc/mounts").unwrap_or_default();
    // thiết bị -> các điểm mount
    let mut mounts: HashMap<String, Vec<String>> = HashMap::new();
    for line in txt.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 3 || !f[0].starts_with("/dev/") {
            continue;
        }
        let dev = fs::canonicalize(f[0])
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| f[0].to_string());
        mounts
            .entry(dev)
            .or_default()
            .push(f[1].replace("\\040", " "));
    }
    let rank = |m: &str| -> Option<u8> {
        if m == "/" {
            Some(0)
        } else if m == "/home" {
            Some(1)
        } else if m.starts_with("/run/media/") || m.starts_with("/media/") {
            Some(2)
        } else if m.starts_with("/mnt/") || m == "/mnt" {
            Some(3)
        } else {
            None
        }
    };
    let Some(rows) = lsblk_rows() else {
        return vec![];
    };
    let mut out = Vec::new();
    for r in rows {
        let g = |k: &str| r.get(k).cloned().unwrap_or_default();
        let (dev, fstype, typ, ptype) = (g("PATH"), g("FSTYPE"), g("TYPE"), g("PARTTYPENAME"));
        if fstype.is_empty()
            || matches!(
                fstype.as_str(),
                "swap" | "crypto_LUKS" | "LVM2_member" | "linux_raid_member" | "squashfs"
            )
        {
            continue;
        }
        if typ == "loop" || typ == "rom" && fstype.is_empty() || dev.contains("zram") {
            continue;
        }
        let pl = ptype.to_lowercase();
        if pl.contains("efi")
            || pl.contains("reserved")
            || pl.contains("recovery")
            || pl.contains("bios boot")
        {
            continue;
        }
        let ms = mounts.get(&dev).cloned().unwrap_or_default();
        let best = ms
            .iter()
            .filter_map(|m| rank(m).map(|k| (k, m)))
            .min_by_key(|(k, _)| *k)
            .map(|(_, m)| m.clone());
        if !ms.is_empty() && best.is_none() {
            // chỉ mount ở chỗ của hệ thống (/boot, /var…): không hiện
            continue;
        }
        let removable = g("HOTPLUG") == "1" || g("RM") == "1";
        let size: u64 = g("SIZE").parse().unwrap_or(0);
        let (mount, mounted) = match &best {
            Some(m) => (PathBuf::from(m), true),
            None => (PathBuf::new(), false),
        };
        let (total, free) = if mounted {
            statvfs(&mount.display().to_string()).unwrap_or((size, 0))
        } else {
            (size, 0)
        };
        let label = if mount == Path::new("/") {
            tr!("place.system_drive")
        } else if !g("LABEL").is_empty() {
            g("LABEL")
        } else if mounted && rank(&mount.display().to_string()) == Some(1) {
            "home".into()
        } else {
            tr!("place.volume", size = human_size(size))
        };
        let pk = g("PKNAME");
        out.push(Drive {
            disk: if pk.is_empty() {
                dev.clone()
            } else {
                format!("/dev/{pk}")
            },
            device: dev,
            mount,
            fstype,
            total,
            free,
            label,
            mounted,
            removable,
            phone: None,
            net: None,
        });
    }
    // Ổ hệ thống trước, rồi ổ trong máy, rồi USB, rồi điện thoại
    out.sort_by_key(|d| (!d.is_system(), d.removable, d.label.to_lowercase()));
    out.extend(phones());
    out.extend(crate::net::drives());
    out
}

pub fn statvfs(p: &str) -> Option<(u64, u64)> {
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
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("~/.local/share"))
        .join("Trash/files")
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
        .chain(
            [
                "konsole",
                "kitty",
                "alacritty",
                "foot",
                "wezterm",
                "gnome-terminal",
                "xterm",
            ]
            .map(String::from),
        )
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

/// Ứng dụng đầu tiên có trong PATH.
fn first_in_path(names: &[&'static str]) -> Option<&'static str> {
    let path = std::env::var_os("PATH")?;
    names
        .iter()
        .copied()
        .find(|n| std::env::split_paths(&path).any(|d| d.join(n).is_file()))
}

/// Trình quản lý ổ đĩa có trên máy (cho mục "Quản lý ổ đĩa" của This PC).
pub fn disk_manager() -> Option<&'static str> {
    static APP: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *APP.get_or_init(|| first_in_path(&["partitionmanager", "gnome-disks"]))
}

/// Trình xem thông tin máy (KDE Info Center), cho nút "Xem chi tiết" ở Thuộc tính của This PC.
pub fn info_center() -> Option<&'static str> {
    static APP: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *APP.get_or_init(|| first_in_path(&["kinfocenter"]))
}

/// Cách gắn ổ mạng có trên máy.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NetBackend {
    /// kio-fuse của KDE: KDE tự hỏi mật khẩu bằng hộp thoại của nó
    KioFuse,
    /// gvfs (`gio mount`): mật khẩu nhập ở hộp thoại của app
    Gio,
}

pub fn net_backend() -> Option<NetBackend> {
    static B: std::sync::OnceLock<Option<NetBackend>> = std::sync::OnceLock::new();
    *B.get_or_init(|| {
        let service = |n: &str| {
            [
                "/usr/share/dbus-1/services",
                "/usr/local/share/dbus-1/services",
            ]
            .iter()
            .any(|d| Path::new(d).join(n).is_file())
        };
        if service("org.kde.KIOFuse.service") && first_in_path(&["busctl"]).is_some() {
            Some(NetBackend::KioFuse)
        } else if first_in_path(&["gio"]).is_some() && service("org.gtk.vfs.Daemon.service") {
            Some(NetBackend::Gio)
        } else {
            None
        }
    })
}

/// Kết nối ổ mạng (smb://, sftp://, ftp://, webdav://…) và trả về đường dẫn cục bộ của nó.
pub fn net_mount(addr: &str, user: &str, pass: &str) -> Result<PathBuf, String> {
    match net_backend() {
        Some(NetBackend::KioFuse) => kio_mount(&with_user(addr, user)),
        Some(NetBackend::Gio) => gio_mount(addr, user, pass),
        None => Err(crate::app::no_net_backend()),
    }
}

/// Thêm tên đăng nhập vào địa chỉ ("smb://nas/x" → "smb://alex@nas/x") nếu chưa có.
fn with_user(addr: &str, user: &str) -> String {
    let user = user.trim();
    match addr.split_once("://") {
        Some((scheme, rest)) if !user.is_empty() => {
            let host_end = rest.find('/').unwrap_or(rest.len());
            if rest[..host_end].contains('@') {
                addr.to_string()
            } else {
                format!("{scheme}://{}@{rest}", percent_encode_user(user))
            }
        }
        _ => addr.to_string(),
    }
}

fn percent_encode_user(u: &str) -> String {
    u.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Gắn qua kio-fuse (D-Bus org.kde.KIOFuse): KIO hỏi mật khẩu bằng hộp thoại của KDE.
fn kio_mount(url: &str) -> Result<PathBuf, String> {
    let out = std::process::Command::new("busctl")
        .args([
            "--user",
            "--timeout=600",
            "call",
            "org.kde.KIOFuse",
            "/org/kde/KIOFuse",
            "org.kde.KIOFuse.VFS",
            "mountUrl",
            "s",
            url,
        ])
        .output()
        .map_err(|e| format!("busctl: {e}"))?;
    if !out.status.success() {
        let e = String::from_utf8_lossy(&out.stderr);
        return Err(e.trim().trim_start_matches("Call failed: ").to_string());
    }
    // s "/run/user/1000/kio-fuse-xxxx/smb/nas/share"
    let o = String::from_utf8_lossy(&out.stdout);
    o.trim()
        .strip_prefix("s ")
        .map(|p| PathBuf::from(p.trim().trim_matches('"')))
        .ok_or_else(|| o.trim().to_string())
}

/// Kết nối ổ mạng bằng `gio mount` (gvfs) và trả về đường dẫn cục bộ của nó (FUSE của gvfs).
/// Trả lời các câu hỏi của gio: tên đăng nhập, miền (để mặc định), mật khẩu.
fn gio_mount(addr: &str, user: &str, pass: &str) -> Result<PathBuf, String> {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    let mut child = Command::new("gio")
        .args(["mount", addr])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("gio: {e}"))?;
    let mut stdin = child.stdin.take();
    let mut out = child.stdout.take().ok_or("gio")?;
    let mut err_pipe = child.stderr.take().ok_or("gio")?;
    let err_thread = std::thread::spawn(move || {
        let mut e = String::new();
        let _ = err_pipe.read_to_string(&mut e);
        e
    });
    let (mut buf, mut passwords, mut wrong) = (String::new(), 0, false);
    let mut b = [0u8; 512];
    while let Ok(n) = out.read(&mut b) {
        if n == 0 {
            break;
        }
        buf.push_str(&String::from_utf8_lossy(&b[..n]));
        let prompt = buf.rsplit('\n').next().unwrap_or("").trim_end().to_string();
        if !(prompt.ends_with(':') || prompt.ends_with('?')) {
            continue;
        }
        buf.clear();
        let low = prompt.to_lowercase();
        let answer = if low.starts_with("password") {
            passwords += 1;
            if passwords > 1 {
                wrong = true;
                let _ = child.kill();
                break;
            }
            pass.to_string()
        } else if low.starts_with("user") {
            user.to_string()
        } else if low.contains("anonymous") {
            (if user.is_empty() && pass.is_empty() {
                "y"
            } else {
                "n"
            })
            .to_string()
        } else {
            String::new()
        };
        if let Some(i) = stdin.as_mut() {
            let _ = writeln!(i, "{answer}");
            let _ = i.flush();
        }
    }
    drop(stdin);
    let status = child.wait().map_err(|e| e.to_string())?;
    let err = err_thread.join().unwrap_or_default();
    if wrong {
        return Err(crate::app::wrong_login());
    }
    if !status.success() && !err.to_lowercase().contains("already mounted") {
        let e = err.trim();
        return Err(if e.is_empty() {
            format!("gio mount {addr}")
        } else {
            e.to_string()
        });
    }
    let info = Command::new("gio")
        .args(["info", addr])
        .output()
        .map_err(|e| e.to_string())?;
    String::from_utf8_lossy(&info.stdout)
        .lines()
        .find_map(|l| l.trim().strip_prefix("local path:"))
        .map(|p| PathBuf::from(p.trim()))
        .ok_or_else(|| format!("gio info {addr}"))
}

// ---------------------------------------------------------------------------------------------
// Giải nén zip

/// Tệp zip (theo đuôi; đọc nội dung mới biết chắc).
pub fn is_zip(p: &Path) -> bool {
    p.is_file() && ext_of(p) == "zip"
}

/// Giải nén `zip` vào thư mục `dest` (đã có). Mục cấp đầu trùng tên với thứ đã có trong `dest`
/// được đổi tên như khi dán ("a - Copy"), không ghi đè. Đường dẫn thoát ra ngoài `dest`
/// (`../`, đường dẫn tuyệt đối) bị bỏ qua. Trả về các mục cấp đầu đã tạo và lỗi từng mục.
pub fn extract_zip(zip: &Path, dest: &Path) -> io::Result<(Vec<PathBuf>, Vec<String>)> {
    use std::os::unix::fs::symlink;
    let to_io = |e: zip::result::ZipError| io::Error::other(e.to_string());
    let mut ar = zip::ZipArchive::new(fs::File::open(zip)?).map_err(to_io)?;
    progress(|p| {
        let bytes: u64 = (0..ar.len())
            .filter_map(|i| ar.by_index_raw(i).ok().map(|f| f.size()))
            .sum();
        p.total_bytes.fetch_add(bytes, Relaxed);
        p.total_items.fetch_add(ar.len() as u64, Relaxed);
    });
    let mut top: HashMap<std::ffi::OsString, PathBuf> = HashMap::new();
    let (mut created, mut errors) = (vec![], vec![]);
    for i in 0..ar.len() {
        if stop_requested() {
            return Err(stopped());
        }
        let mut f = match ar.by_index(i) {
            Ok(f) => f,
            Err(e) => {
                errors.push(e.to_string());
                continue;
            }
        };
        let Some(rel) = f.enclosed_name() else {
            errors.push(tr!("err.unsafe_path", name = f.name().unwrap_or_default()));
            continue;
        };
        let mut comps = rel.components();
        let Some(first) = comps.next().map(|c| c.as_os_str().to_os_string()) else {
            continue;
        };
        let base = top
            .entry(first.clone())
            .or_insert_with(|| {
                let t = unique_dest(dest, &first.to_string_lossy());
                created.push(t.clone());
                t
            })
            .clone();
        let rest = comps.as_path();
        progress(|p| p.file(&rel));
        let out = if rest.as_os_str().is_empty() {
            base
        } else {
            base.join(rest)
        };
        let r: io::Result<()> = (|| {
            if f.is_dir() {
                return fs::create_dir_all(&out);
            }
            if let Some(p) = out.parent() {
                fs::create_dir_all(p)?;
            }
            if f.is_symlink() {
                let mut target = String::new();
                io::Read::read_to_string(&mut f, &mut target)?;
                return symlink(target, &out);
            }
            let mut w = fs::File::create(&out)?;
            if let Err(e) = copy_stoppable(&mut f, &mut w) {
                // stopped or broken: no half file left behind
                drop(w);
                let _ = fs::remove_file(&out);
                return Err(e);
            }
            if let Some(m) = f.unix_mode() {
                // chỉ giữ quyền rwx (không setuid/setgid)
                fs::set_permissions(&out, fs::Permissions::from_mode(m & 0o777))?;
            }
            Ok(())
        })();
        item_done();
        match r {
            Err(e) if is_stopped(&e) => return Err(e),
            Err(e) => errors.push(format!("{}: {e}", rel.display())),
            Ok(()) => {}
        }
    }
    Ok((created, errors))
}

#[cfg(test)]
mod zip_tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn extracts_and_renames_clashes() {
        let dir = std::env::temp_dir().join(format!("fexplorer-zip-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let zp = dir.join("a.zip");
        let mut w = zip::ZipWriter::new(fs::File::create(&zp).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        w.add_directory("docs/", o).unwrap();
        w.start_file("docs/x.txt", o).unwrap();
        w.write_all(b"hi").unwrap();
        w.start_file("top.txt", o).unwrap();
        w.write_all(b"t").unwrap();
        w.start_file("../evil.txt", o).unwrap();
        w.write_all(b"e").unwrap();
        w.finish().unwrap();
        let (c, e) = extract_zip(&zp, &dir).unwrap();
        assert_eq!(c, [dir.join("docs"), dir.join("top.txt")]);
        assert_eq!(fs::read(dir.join("docs/x.txt")).unwrap(), b"hi");
        assert_eq!(e.len(), 1, "{e:?}");
        assert!(!dir.parent().unwrap().join("evil.txt").exists());
        // lần hai: không ghi đè, đổi tên mục cấp đầu
        let (c2, _) = extract_zip(&zp, &dir).unwrap();
        assert!(c2.iter().all(|p| !c.contains(p)));
        fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod phone_tests {
    /// Copying, stopping a copy: files are never overwritten, a stopped copy leaves no half file
    /// and the source as it was. (One test: the stop flag is shared by the process.)
    #[test]
    fn copy_stops_safely() {
        let dir = std::env::temp_dir().join(format!("fx-copy-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src/sub")).unwrap();
        let big: Vec<u8> = (0..(64u32 << 20)).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        fs::write(dir.join("src/big.bin"), &big).unwrap();
        fs::write(dir.join("src/sub/a.txt"), b"hello").unwrap();

        // a whole copy is exact
        request_stop(false);
        copy_recursive(&dir.join("src"), &dir.join("copy")).unwrap();
        assert_eq!(fs::read(dir.join("copy/big.bin")).unwrap(), big);
        assert_eq!(fs::read(dir.join("copy/sub/a.txt")).unwrap(), b"hello");

        // an existing file is never overwritten
        fs::write(dir.join("keep.txt"), b"mine").unwrap();
        assert!(copy_file(&dir.join("src/sub/a.txt"), &dir.join("keep.txt")).is_err());
        assert_eq!(fs::read(dir.join("keep.txt")).unwrap(), b"mine");

        // stopped in the middle of a file: no half file at the destination
        let (s, d) = (dir.join("src/big.bin"), dir.join("half.bin"));
        let t = std::thread::spawn(move || copy_file(&s, &d));
        request_stop(true);
        let r = t.join().unwrap();
        request_stop(false);
        assert!(r.as_ref().is_err_and(is_stopped), "{r:?}");
        assert!(fs::symlink_metadata(dir.join("half.bin")).is_err());

        // a move between file systems that is stopped leaves the source whole
        request_stop(true);
        let r = copy_recursive(&dir.join("src"), &dir.join("moved"));
        request_stop(false);
        assert!(r.is_err_and(|e| is_stopped(&e)));
        assert_eq!(fs::read(dir.join("src/big.bin")).unwrap(), big);
        assert_eq!(fs::read(dir.join("src/sub/a.txt")).unwrap(), b"hello");
        let _ = fs::remove_dir_all(&dir);
    }

    use super::*;

    #[test]
    fn finds_iphone_and_android_by_sysfs() {
        let root = std::env::temp_dir().join(format!("fx-usb-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let put = |dir: &str, f: &str, v: &str| {
            fs::create_dir_all(root.join(dir)).unwrap();
            fs::write(root.join(dir).join(f), format!("{v}\n")).unwrap();
        };
        put("usb3", "product", "xHCI Host Controller");
        put("3-1", "idVendor", "05ac");
        put("3-1", "product", "iPhone");
        put("3-2", "idVendor", "18d1");
        put("3-2", "product", "Pixel_7");
        put("3-2:1.0", "interface", "MTP");
        put("3-3", "idVendor", "046d");
        put("3-3", "product", "USB Mouse");
        put("3-3:1.0", "interface", "HID");
        let v = phones_in(&root);
        let _ = fs::remove_dir_all(&root);
        let got: Vec<(&str, &str, Option<Phone>)> = v
            .iter()
            .map(|d| (d.device.as_str(), d.label.as_str(), d.phone))
            .collect();
        assert_eq!(
            got,
            vec![
                ("usb:3-1", "iPhone", Some(Phone::Apple)),
                ("usb:3-2", "Pixel 7", Some(Phone::Android))
            ]
        );
        assert_eq!(phone_dir_kind(&v[1].mount), Some(Phone::Android));
        assert!(!v[1].mounted && !v[1].is_system());
    }
}
