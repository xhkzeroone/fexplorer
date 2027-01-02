rust_i18n::i18n!("locales", fallback = "en");

/// Dịch theo key, trả về `String` (`rust_i18n::t!` trả về `Cow`).
macro_rules! tr {
    ($($t:tt)*) => { rust_i18n::t!($($t)*).into_owned() };
}

/// `key` with `n`: its singular `key_one` when `n` is 1 and the language has one.
pub fn tr_n(key: &str, n: u64) -> String {
    if n == 1 {
        let one = format!("{key}_one");
        let s = rust_i18n::t!(&one, n = n).into_owned();
        if s != one && !s.ends_with(&one) {
            return s;
        }
    }
    rust_i18n::t!(key, n = n).into_owned()
}

mod actions;
mod app;
mod desktopmenu;
mod docrender;
mod fm1;
mod fsutil;
mod menu;
mod net;
mod notify;
mod office;
mod pins;
mod preview;
mod servicemenu;
mod tile;

/// App id: Wayland app id, và thư mục chứa socket "một cửa sổ nhận".
pub const APP_ID: &str = "fexplorer";
/// Luôn mở cửa sổ mới (không thì thư mục mở thành tab trong cửa sổ dùng gần nhất).
pub const NEW_WINDOW_ARG: &str = "--new-window";

fn main() -> eframe::Result {
    let mut new_window = false;
    let mut about = false;
    let mut starts: Vec<String> = vec![];
    if std::env::args().nth(1).as_deref() == Some(fm1::DAEMON_ARG) {
        if let Err(e) = fm1::run() {
            eprintln!("fexplorer: {e}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("--tile") {
        // live tile của Start screen wdock (X-W11-Tile): ghi rồi thoát
        std::process::exit(tile::run());
    }
    if std::env::args().nth(1).as_deref() == Some(desktopmenu::DAEMON_ARG) {
        if let Err(e) = desktopmenu::run() {
            eprintln!("fexplorer: {e}");
            std::process::exit(1);
        }
        return Ok(());
    }
    for a in std::env::args().skip(1) {
        if a == NEW_WINDOW_ARG {
            new_window = true;
        } else if a == app::ABOUT_ARG {
            about = true;
        } else if a == app::THIS_PC_ARG || a == app::NETWORK_ARG || a.contains('\n') {
            // (with a new line: a tab torn off another window, its location and state)
            starts.push(a);
        } else {
            let p = match a.strip_prefix("file://") {
                Some(u) => {
                    use std::os::unix::ffi::OsStringExt;
                    std::path::PathBuf::from(std::ffi::OsString::from_vec(fsutil::percent_decode(
                        u,
                    )))
                }
                None => fsutil::expand_tilde(&a),
            };
            starts.push(
                std::path::absolute(&p)
                    .unwrap_or(p)
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    // mở thư mục khi đã có cửa sổ: thành tab ở cửa sổ dùng gần nhất;
    // không tham số (Meta+E, launcher) thì luôn mở cửa sổ mới, như Windows
    if !new_window && !starts.is_empty() && w11ui::instance::forward(APP_ID, &starts) {
        return Ok(());
    }
    app::init_language();
    // wide enough for three drive tiles (320) in one row on This PC, next to the sidebar
    let opts = w11ui::chrome::native_options("File Explorer", APP_ID, [1240.0, 760.0]);
    eframe::run_native(
        APP_ID,
        opts,
        Box::new(move |cc| {
            let mut app = app::App::new(cc, starts);
            app.set_about(about);
            Ok(Box::new(app))
        }),
    )
}
