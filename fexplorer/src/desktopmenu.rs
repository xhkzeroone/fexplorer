//! Menu của fexplorer trên thanh Global Menu khi không có cửa sổ nào active, như Finder.
//!
//! `fexplorer --desktop-menu` là tiến trình nền không có cửa sổ (xem
//! `assets/fexplorer-desktop-menu.service`). Nó xuất menu ở tên D-Bus cố định [`NAME`];
//! widget [wappmenu](https://github.com/xhkzeroone/wappmenu) đọc menu đó khi không có cửa sổ active. Lệnh nào cần
//! thư mục thì làm việc với thư mục Desktop, lệnh nào mở nơi khác thì mở cửa sổ mới.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use w11ui::GlobalMenu;

use crate::actions::{Action, MenuState};
use crate::{app, fsutil, menu};

pub const DAEMON_ARG: &str = "--desktop-menu";
/// Tên mà widget tìm; đổi thì đổi cả trong `appmenumodel.cpp` của wappmenu.
const NAME: &str = "io.github.xhkzeroone.fexplorer.DesktopMenu";
/// Chu kỳ xem lại cài đặt (ngôn ngữ, trang mở đầu) mà các cửa sổ có thể đã đổi.
const TICK: Duration = Duration::from_secs(5);

/// Các lệnh chạy được khi không có cửa sổ.
fn supported(a: Action) -> bool {
    use Action::*;
    matches!(
        a,
        NewWindow
            | NewFolder
            | NewFile
            | OpenTerminal
            | GoHome
            | GoDesktop
            | GoDocuments
            | GoDownloads
            | GoPictures
            | GoThisPc
            | GoNetwork
            | GoTrash
            | SetLanguage(_)
            | SetStartThisPc(_)
            | About
    )
}

fn desktop() -> Option<PathBuf> {
    dirs::desktop_dir().or_else(|| dirs::home_dir().map(|h| h.join("Desktop")))
}

fn items() -> Vec<w11ui::MenuItem<Action>> {
    let st = MenuState {
        in_dir: desktop().is_some_and(|d| d.is_dir()),
        lang: w11ui::i18n::current(),
        start_this_pc: app::start_this_pc(),
        ..Default::default()
    };
    menu::build_windowless(&st, supported)
}

fn run_action(a: Action) {
    use Action::*;
    match a {
        NewWindow => open_window(None),
        NewFolder | NewFile => {
            let Some(dir) = desktop() else { return };
            let r = if a == NewFolder {
                std::fs::create_dir(fsutil::unique_new(&dir, &tr!("name.new_folder"), ""))
            } else {
                let p = fsutil::unique_new(&dir, &tr!("name.new_file"), ".txt");
                std::fs::File::create_new(p).map(|_| ())
            };
            if let Err(e) = r {
                eprintln!("fexplorer: {}: {e}", dir.display());
            }
        }
        OpenTerminal => {
            if let Some(d) = desktop() {
                fsutil::open_terminal(&d);
            }
        }
        GoHome => open_dir(dirs::home_dir()),
        GoDesktop => open_dir(desktop()),
        GoDocuments => open_dir(dirs::document_dir()),
        GoDownloads => open_dir(dirs::download_dir()),
        GoPictures => open_dir(dirs::picture_dir()),
        GoThisPc => open_window(Some(app::THIS_PC_ARG.into())),
        GoNetwork => open_window(Some(app::NETWORK_ARG.into())),
        About => open_window(Some(app::ABOUT_ARG.into())),
        GoTrash => {
            let t = fsutil::trash_dir();
            let _ = std::fs::create_dir_all(&t);
            open_dir(Some(t));
        }
        SetLanguage(i) => {
            if let Some((code, _)) = w11ui::i18n::LANGUAGES.get(i) {
                app::save_language(code);
            }
        }
        SetStartThisPc(v) => app::save_start_this_pc(v),
        _ => {}
    }
}

fn open_dir(p: Option<PathBuf>) {
    if let Some(p) = p {
        open_window(Some(p.into_os_string()));
    }
}

fn open_window(arg: Option<std::ffi::OsString>) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let r = Command::new(exe)
        .arg(crate::NEW_WINDOW_ARG)
        .args(arg)
        .stdin(Stdio::null())
        .spawn();
    if let Err(e) = r {
        eprintln!("fexplorer: {e}");
    }
}

/// Dọn các tiến trình con đã thoát (cửa sổ, terminal), không thì chúng thành zombie.
fn reap() {
    // SAFETY: con trỏ status được phép là null; WNOHANG nên không chờ.
    while unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) } > 0 {}
}

/// Chạy tới khi mất session bus (đăng xuất).
pub fn run() -> Result<(), String> {
    app::init_language();
    let (tx, rx) = channel();
    let mut gm = GlobalMenu::start_with(move || {
        let _ = tx.send(());
    })?;
    gm.set(items());
    if !gm.own_name(NAME)? {
        eprintln!("fexplorer: {DAEMON_ARG} is already running");
        return Ok(());
    }
    let conn = zbus::blocking::Connection::session().map_err(|e| e.to_string())?;
    let bus = zbus::blocking::fdo::DBusProxy::new(&conn).map_err(|e| e.to_string())?;
    loop {
        match rx.recv_timeout(TICK) {
            Ok(()) => gm.poll().into_iter().for_each(run_action),
            Err(RecvTimeoutError::Timeout) if bus.get_id().is_ok() => {}
            Err(_) => return Ok(()),
        }
        reap();
        app::init_language();
        gm.set(items());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use w11ui::MenuItem;

    fn check(items: &[MenuItem<Action>]) {
        assert!(!items.first().unwrap().separator);
        assert!(!items.last().unwrap().separator);
        assert!(
            items
                .windows(2)
                .all(|w| !(w[0].separator && w[1].separator))
        );
        for m in items.iter().filter(|m| !m.separator) {
            assert!(m.shortcut.is_none());
            match m.action {
                Some(a) => assert!(supported(a)),
                None => check(&m.children),
            }
        }
    }

    #[test]
    fn windowless_menu() {
        let st = MenuState {
            in_dir: true,
            ..Default::default()
        };
        let m = menu::build_windowless(&st, supported);
        // Tệp, Xem, Đi tới, Trợ giúp (Giới thiệu, widget mở nó từ menu tên app); Chỉnh sửa không
        // còn mục nào
        assert_eq!(m.len(), 4);
        check(&m);
    }
}
