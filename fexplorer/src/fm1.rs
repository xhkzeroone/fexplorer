//! `org.freedesktop.FileManager1`: "Hiện trong thư mục" của các ứng dụng khác (Firefox,
//! Chromium, ứng dụng KDE qua KIO, …) mở fexplorer thay cho Dolphin.
//!
//! `fexplorer --file-manager1` là tiến trình nền không có cửa sổ, do D-Bus khởi động khi có
//! người gọi (tệp `org.freedesktop.FileManager1.service` của người dùng). Mỗi yêu cầu thành
//! tab trong cửa sổ dùng gần nhất (`w11ui::instance`), chưa có cửa sổ thì mở cửa sổ mới.
//! Rảnh một lúc thì thoát; lần gọi sau D-Bus lại khởi động nó.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const DAEMON_ARG: &str = "--file-manager1";
const NAME: &str = "org.freedesktop.FileManager1";
const PATH: &str = "/org/freedesktop/FileManager1";
const IDLE: Duration = Duration::from_secs(120);

struct Fm1 {
    last: Arc<Mutex<Instant>>,
}

#[zbus::interface(name = "org.freedesktop.FileManager1")]
impl Fm1 {
    /// Mở các thư mục.
    fn show_folders(&self, uris: Vec<String>, startup_id: String) {
        self.open(&uris, &startup_id);
    }
    /// Mở thư mục chứa các mục, chọn sẵn chúng.
    fn show_items(&self, uris: Vec<String>, startup_id: String) {
        self.open(&uris, &startup_id);
    }
    /// Như `ShowItems` (mục được chọn, Alt+Enter mở Properties).
    fn show_item_properties(&self, uris: Vec<String>, startup_id: String) {
        self.open(&uris, &startup_id);
    }
}

impl Fm1 {
    fn open(&self, uris: &[String], startup_id: &str) {
        *self.last.lock().unwrap() = Instant::now();
        let args: Vec<String> = uris
            .iter()
            .filter_map(|u| to_path(u))
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        if args.is_empty() || w11ui::instance::forward_with_token(crate::APP_ID, &args, Some(startup_id)) {
            return;
        }
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let mut cmd = std::process::Command::new(exe);
        cmd.args(&args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if !startup_id.is_empty() {
            // để KWin đưa cửa sổ mới lên trước (xdg-activation)
            cmd.env("XDG_ACTIVATION_TOKEN", startup_id)
                .env("DESKTOP_STARTUP_ID", startup_id);
        } else {
            // token của chính dịch vụ (lúc nó được mở) đã cũ
            cmd.env_remove("XDG_ACTIVATION_TOKEN").env_remove("DESKTOP_STARTUP_ID");
        }
        match cmd.spawn() {
            // chờ nó thoát, không thì thành tiến trình zombie tới khi dịch vụ thoát
            Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
            Err(e) => eprintln!("fexplorer: {e}"),
        }
    }
}

/// `file:///a/b%20c` hoặc đường dẫn thường -> đường dẫn; URI khác (smb://, sftp://…) bỏ qua.
fn to_path(u: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let rest = match u.strip_prefix("file://") {
        Some(r) => r.strip_prefix("localhost").unwrap_or(r),
        None if u.starts_with('/') => return Some(PathBuf::from(u)),
        None => return None,
    };
    rest.starts_with('/').then(|| {
        PathBuf::from(std::ffi::OsString::from_vec(crate::fsutil::percent_decode(
            rest,
        )))
    })
}

/// Chạy dịch vụ tới khi rảnh `IDLE`.
pub fn run() -> Result<(), String> {
    let last = Arc::new(Mutex::new(Instant::now()));
    let conn = zbus::blocking::connection::Builder::session()
        .and_then(|b| b.serve_at(PATH, Fm1 { last: last.clone() }))
        .and_then(|b| b.build())
        .map_err(|e| e.to_string())?;
    use zbus::fdo::RequestNameFlags as F;
    // Dolphin đang giữ tên thì xếp hàng: được tên khi Dolphin thoát
    let reply = conn
        .request_name_with_flags(NAME, F::AllowReplacement | F::ReplaceExisting)
        .map_err(|e| e.to_string())?;
    if matches!(reply, zbus::fdo::RequestNameReply::InQueue) {
        eprintln!("fexplorer: {NAME} is owned by another file manager; waiting for it");
    }
    let bus = zbus::blocking::fdo::DBusProxy::new(&conn).map_err(|e| e.to_string())?;
    loop {
        std::thread::sleep(Duration::from_secs(5));
        // rảnh lâu, hoặc mất bus (phiên đăng xuất): thoát
        if last.lock().unwrap().elapsed() > IDLE || bus.get_id().is_err() {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::to_path;
    use std::path::PathBuf;

    #[test]
    fn uris() {
        assert_eq!(
            to_path("file:///home/a/b%20c.txt"),
            Some(PathBuf::from("/home/a/b c.txt"))
        );
        assert_eq!(
            to_path("file://localhost/tmp/x"),
            Some(PathBuf::from("/tmp/x"))
        );
        assert_eq!(to_path("file:///t%E1%BA%A1m"), Some(PathBuf::from("/tạm")));
        assert_eq!(to_path("/tmp/y"), Some(PathBuf::from("/tmp/y")));
        assert_eq!(to_path("smb://host/share"), None);
        assert_eq!(to_path("file://host/x"), None);
    }
}
