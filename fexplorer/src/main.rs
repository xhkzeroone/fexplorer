rust_i18n::i18n!("locales", fallback = "en");

/// Dịch theo key, trả về `String` (`rust_i18n::t!` trả về `Cow`).
macro_rules! tr {
    ($($t:tt)*) => { rust_i18n::t!($($t)*).into_owned() };
}

mod actions;
mod app;
mod docrender;
mod fsutil;
mod menu;
mod office;
mod pins;
mod preview;

fn main() -> eframe::Result {
    app::init_language();
    let start = std::env::args().nth(1).map(|a| fsutil::expand_tilde(&a));
    let opts = w11ui::chrome::native_options("File Explorer", "fexplorer", [1200.0, 760.0]);
    eframe::run_native(
        "fexplorer",
        opts,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, start)))),
    )
}
