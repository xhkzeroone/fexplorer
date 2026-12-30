//! Xem trước kiểu Finder: ảnh, văn bản/mã nguồn có tô màu, PDF/Word/Excel/PowerPoint
//! (render thành ảnh trang, xem [`crate::docrender`]), thư mục, và thông tin chi tiết.

use std::fs;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use egui::{Align, Layout, RichText, Ui};

use crate::docrender::{self, DocState};
use crate::fsutil::{self, Kind};
use crate::office;

const TEXT_LIMIT: usize = 256 * 1024;

pub enum Content {
    Image {
        dims: Option<(u32, u32)>,
    },
    Text {
        text: String,
        lang: String,
        truncated: bool,
    },
    Folder {
        items: Vec<(String, bool)>,
        total: usize,
    },
    /// PDF: render thành ảnh trang (poppler).
    Doc(docrender::Shared),
    /// Excel/Word/PowerPoint/ODF/CSV/Markdown: trình đọc tự viết.
    Office(office::Shared),
    Binary,
    Error(String),
}

pub struct Loaded {
    pub path: PathBuf,
    pub name: String,
    pub kind: Kind,
    pub meta: Option<fs::Metadata>,
    pub content: Content,
}

#[derive(Default)]
pub struct Previewer {
    cur: Option<Loaded>,
}

fn lang_for(ext: &str, name: &str) -> String {
    let l = match ext {
        "rs" => "rs",
        "c" | "h" => "c",
        "cpp" | "hpp" | "cc" | "cxx" => "cpp",
        "py" => "py",
        "js" | "jsx" | "mjs" => "js",
        "ts" | "tsx" => "ts",
        "json" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "sh" | "bash" | "zsh" => "sh",
        "html" | "htm" => "html",
        "css" | "scss" => "css",
        "xml" => "xml",
        "java" => "java",
        "go" => "go",
        "rb" => "rb",
        "php" => "php",
        "lua" => "lua",
        "sql" => "sql",
        "md" => "md",
        "cs" => "cs",
        "ini" | "conf" | "cfg" => "ini",
        _ => match name {
            "Makefile" | "makefile" => "makefile",
            "Dockerfile" => "dockerfile",
            "PKGBUILD" => "sh",
            _ => "txt",
        },
    };
    l.into()
}

fn load(path: &Path) -> Loaded {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string());
    let meta = fs::metadata(path).ok();
    let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
    let ext = fsutil::ext_of(path);
    let mode = meta.as_ref().map(|m| m.permissions().mode()).unwrap_or(0);
    let mut kind = fsutil::kind_of(&ext, is_dir, mode);

    let content = if is_dir {
        match fsutil::list_dir(path, false) {
            Ok(mut v) => {
                fsutil::sort_entries(&mut v, crate::actions::SortKey::Name, false);
                let total = v.len();
                Content::Folder {
                    items: v
                        .into_iter()
                        .take(200)
                        .map(|e| (e.name, e.is_dir))
                        .collect(),
                    total,
                }
            }
            Err(e) => Content::Error(e.to_string()),
        }
    } else if office::supported_path(path, &ext) {
        Content::Office(office::start(path, &ext))
    } else if docrender::supported(&ext) {
        Content::Doc(docrender::start(path))
    } else if kind == Kind::Video {
        // một khung hình của video (w11ui::imgload, ffmpegthumbnailer)
        Content::Image { dims: None }
    } else if kind == Kind::Image {
        let dims = if ext == "svg" {
            None
        } else {
            image::image_dimensions(path).ok()
        };
        Content::Image { dims }
    } else {
        // Đọc phần đầu file để đoán là văn bản hay nhị phân
        match fs::File::open(path) {
            Ok(f) => {
                let mut buf = Vec::with_capacity(
                    TEXT_LIMIT.min(meta.as_ref().map(|m| m.len() as usize).unwrap_or(0) + 1),
                );
                let _ = f.take(TEXT_LIMIT as u64).read_to_end(&mut buf);
                let truncated = meta.as_ref().is_some_and(|m| m.len() as usize > buf.len());
                let looks_text = !buf.iter().take(8192).any(|&b| b == 0);
                if looks_text
                    && matches!(
                        kind,
                        Kind::Text | Kind::Code | Kind::Other | Kind::Executable
                    )
                {
                    let text = String::from_utf8_lossy(&buf).into_owned();
                    if kind == Kind::Other || kind == Kind::Executable {
                        kind = Kind::Text;
                    }
                    Content::Text {
                        lang: lang_for(&ext, &name),
                        text,
                        truncated,
                    }
                } else {
                    Content::Binary
                }
            }
            Err(e) => Content::Error(e.to_string()),
        }
    };
    Loaded {
        path: path.to_path_buf(),
        name,
        kind,
        meta,
        content,
    }
}

impl Previewer {
    pub fn set(&mut self, path: Option<&Path>) {
        match path {
            None => self.cur = None,
            Some(p) if self.cur.as_ref().is_some_and(|c| c.path == p) => {}
            Some(p) => self.cur = Some(load(p)),
        }
    }

    pub fn reload(&mut self) {
        if let Some(p) = self.cur.as_ref().map(|c| c.path.clone()) {
            self.cur = Some(load(&p));
        }
    }

    pub fn current(&self) -> Option<&Loaded> {
        self.cur.as_ref()
    }

    /// Khung xem trước bên phải.
    pub fn pane_ui(&self, ui: &mut Ui, multi: usize) {
        // EmptyState: icon 32 text_secondary, 40 from the top, then the line in text_secondary
        let Some(cur) = &self.cur else {
            use w11ui::tokens as tk;
            ui.add_space(tk::SPACE_32 + tk::SPACE_8 - tk::INSET_PANE as f32);
            ui.vertical_centered(|ui| {
                let c = tk::colors(ui.visuals());
                let (r, _) = ui.allocate_exact_size(
                    egui::vec2(tk::ICON_XL, tk::ICON_XL),
                    egui::Sense::hover(),
                );
                w11ui::icons::paint(
                    ui.painter(),
                    r,
                    w11ui::icons::Icon::PreviewPane,
                    c.text_secondary,
                );
                ui.add_space(tk::SPACE_12 - ui.spacing().item_spacing.y);
                if multi > 1 {
                    ui.label(
                        RichText::new(tr!("preview.selected", n = multi))
                            .strong()
                            .size(tk::TEXT_SUBTITLE),
                    );
                } else {
                    ui.label(RichText::new(tr!("preview.pick")).color(c.text_secondary));
                }
            });
            return;
        };
        egui::ScrollArea::vertical()
            .id_salt("preview_pane")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                use w11ui::tokens as tk;
                ui.vertical_centered(|ui| {
                    let h = (ui.available_width() * 0.9).min(320.0);
                    self.big_view(ui, cur, egui::vec2(ui.available_width(), h), true);
                    ui.add_space(tk::SPACE_12 - ui.spacing().item_spacing.y);
                    ui.label(RichText::new(&cur.name).strong().size(tk::TEXT_SUBTITLE));
                    ui.label(
                        RichText::new(kind_label(cur))
                            .color(tk::colors(ui.visuals()).text_secondary),
                    );
                });
                ui.add_space(tk::SPACE_16 - ui.spacing().item_spacing.y);
                info_grid(ui, cur);
            });
    }

    /// Nội dung chính của Quick Look (cửa sổ lớn).
    pub fn quicklook_ui(&self, ui: &mut Ui, size: egui::Vec2) {
        let Some(cur) = &self.cur else { return };
        self.big_view(ui, cur, size, false);
    }

    fn big_view(&self, ui: &mut Ui, cur: &Loaded, size: egui::Vec2, compact: bool) {
        match &cur.content {
            Content::Image { .. } => {
                let uri = format!("file://{}", cur.path.display());
                let img = egui::Image::new(uri)
                    .max_size(size)
                    .maintain_aspect_ratio(true)
                    .corner_radius(6)
                    .show_loading_spinner(false);
                if let w11ui::icons::Fade::Ready { alpha, .. } =
                    w11ui::icons::fade_in(ui, &img, size)
                {
                    ui.add(img.tint(w11ui::icons::fade_tint(alpha)));
                } else {
                    // chưa nạp xong: icon loại file thay cho vòng xoay
                    let sz = if compact { 112.0 } else { 180.0 };
                    let (r, _) = ui.allocate_exact_size(egui::vec2(sz, sz), egui::Sense::hover());
                    w11ui::icons::file(ui, r, cur.kind, &fsutil::ext_of(&cur.path));
                }
            }
            Content::Text {
                text,
                lang,
                truncated,
            } => {
                let frame = egui::Frame::group(ui.style()).fill(ui.visuals().extreme_bg_color);
                frame.show(ui, |ui| {
                    // lề trong của Frame::group + viền: không trừ đúng thì khung rộng hơn chỗ trống
                    // (Frame::group: lề 6 mỗi bên)
                    let m = 12.0 + 2.0 * ui.visuals().widgets.noninteractive.bg_stroke.width;
                    ui.set_width((size.x - m).max(0.0));
                    egui::ScrollArea::both()
                        .id_salt(if compact { "pv_text_s" } else { "pv_text_l" })
                        .max_height(size.y)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let shown = if compact {
                                first_lines(text, 60)
                            } else {
                                text.as_str()
                            };
                            let theme =
                                egui_extras::syntax_highlighting::CodeTheme::from_style(ui.style());
                            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                egui_extras::syntax_highlighting::code_view_ui(
                                    ui, &theme, shown, lang,
                                );
                            });
                            if *truncated && !compact {
                                ui.label(RichText::new(tr!("preview.truncated")).weak().italics());
                            }
                        });
                });
            }
            Content::Folder { items, total } => {
                if compact {
                    let (r, _) =
                        ui.allocate_exact_size(egui::vec2(112.0, 112.0), egui::Sense::hover());
                    w11ui::icons::folder(ui, r);
                } else {
                    egui::ScrollArea::vertical()
                        .max_height(size.y)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.set_width(size.x);
                            for (n, d) in items {
                                ui.horizontal(|ui| {
                                    let (r, _) = ui.allocate_exact_size(
                                        egui::vec2(16.0, 16.0),
                                        egui::Sense::hover(),
                                    );
                                    let ext = crate::fsutil::ext_of(std::path::Path::new(n));
                                    let k = crate::fsutil::kind_of(&ext, *d, 0);
                                    w11ui::icons::file(ui, r, k, &ext);
                                    ui.label(n);
                                });
                            }
                            if *total > items.len() {
                                ui.label(
                                    RichText::new(tr!(
                                        "preview.more_items",
                                        n = total - items.len()
                                    ))
                                    .weak(),
                                );
                            }
                        });
                }
            }
            Content::Office(state) => {
                let st = state.lock().unwrap().clone();
                match st {
                    office::State::Loading => {
                        ui.add_space(if compact { 30.0 } else { size.y * 0.35 });
                        ui.add(egui::Spinner::new().size(w11ui::tokens::ICON_LG));
                        ui.ctx()
                            .request_repaint_after(std::time::Duration::from_millis(60));
                    }
                    office::State::Failed(e) => {
                        let sz = if compact { 112.0 } else { 180.0 };
                        let (r, _) =
                            ui.allocate_exact_size(egui::vec2(sz, sz), egui::Sense::hover());
                        w11ui::icons::file(ui, r, cur.kind, &fsutil::ext_of(&cur.path));
                        ui.label(RichText::new(e).weak().small());
                    }
                    office::State::Ready(doc) => office::doc_ui(ui, &doc, size, compact),
                }
            }
            Content::Doc(state) => {
                let st = state.lock().unwrap().clone();
                match st {
                    DocState::Loading => {
                        ui.add_space(if compact { 30.0 } else { size.y * 0.35 });
                        ui.add(egui::Spinner::new().size(w11ui::tokens::ICON_LG));
                        ui.label(RichText::new(tr!("preview.rendering")).weak());
                        ui.ctx()
                            .request_repaint_after(std::time::Duration::from_millis(150));
                    }
                    DocState::Failed(e) => {
                        let sz = if compact { 112.0 } else { 180.0 };
                        let (r, _) =
                            ui.allocate_exact_size(egui::vec2(sz, sz), egui::Sense::hover());
                        w11ui::icons::file(ui, r, cur.kind, &fsutil::ext_of(&cur.path));
                        ui.label(RichText::new(e).weak().small());
                    }
                    DocState::Ready { pages, total, done } => {
                        if !done {
                            ui.ctx()
                                .request_repaint_after(std::time::Duration::from_millis(200));
                        }
                        // trang chưa nạp xong: chừa chỗ trống (không vòng xoay), rồi hiện dần
                        let page_img = |ui: &mut Ui, p: &Path, max: egui::Vec2| {
                            let img = egui::Image::new(format!("file://{}", p.display()))
                                .max_size(max)
                                .maintain_aspect_ratio(true)
                                .corner_radius(2)
                                .show_loading_spinner(false);
                            let alpha = match w11ui::icons::fade_in(ui, &img, max) {
                                w11ui::icons::Fade::Ready { alpha, .. } => alpha,
                                _ => 0.0,
                            };
                            ui.add(img.tint(w11ui::icons::fade_tint(alpha)));
                        };
                        let n_total = total.unwrap_or(pages.len() as u32);
                        if compact {
                            if let Some(p) = pages.first() {
                                page_img(ui, p, size);
                            }
                            ui.label(
                                RichText::new(tr!("preview.pages", n = n_total))
                                    .weak()
                                    .small(),
                            );
                        } else {
                            let w = (size.x - 24.0).min(960.0);
                            egui::ScrollArea::vertical()
                                .id_salt(("pv_doc", &cur.path))
                                .max_height(size.y)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.vertical_centered(|ui| {
                                        for (i, p) in pages.iter().enumerate() {
                                            page_img(ui, p, egui::vec2(w, f32::INFINITY));
                                            ui.label(
                                                RichText::new(tr!(
                                                    "preview.page",
                                                    n = i + 1,
                                                    total = n_total
                                                ))
                                                .weak()
                                                .small(),
                                            );
                                            ui.add_space(10.0);
                                        }
                                        if !done {
                                            ui.add(
                                                egui::Spinner::new().size(w11ui::tokens::ICON_LG),
                                            );
                                        } else if n_total as usize > pages.len() {
                                            ui.label(
                                                RichText::new(tr!(
                                                    "preview.pages_limit",
                                                    n = pages.len(),
                                                    total = n_total
                                                ))
                                                .weak()
                                                .italics(),
                                            );
                                        }
                                    });
                                });
                        }
                    }
                }
            }
            Content::Binary => {
                let sz = if compact { 112.0 } else { 180.0 };
                let (r, _) = ui.allocate_exact_size(egui::vec2(sz, sz), egui::Sense::hover());
                w11ui::icons::file(ui, r, cur.kind, &fsutil::ext_of(&cur.path));
                if !compact {
                    ui.label(
                        RichText::new(&cur.name)
                            .size(w11ui::tokens::TEXT_TITLE)
                            .strong(),
                    );
                    ui.label(RichText::new(kind_label(cur)).weak());
                    if let Some(m) = &cur.meta {
                        ui.label(fsutil::human_size(m.len()));
                    }
                }
            }
            Content::Error(e) => {
                let c = w11ui::tokens::colors(ui.visuals());
                let (r, _) = ui.allocate_exact_size(
                    egui::vec2(w11ui::tokens::ICON_XL, w11ui::tokens::ICON_XL),
                    egui::Sense::hover(),
                );
                w11ui::icons::paint(ui.painter(), r, w11ui::icons::Icon::Info, c.danger);
                ui.label(RichText::new(e).color(c.danger));
            }
        }
    }
}

fn first_lines(s: &str, n: usize) -> &str {
    match s.match_indices('\n').nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// Một dòng tóm tắt: loại · kích thước · ngày sửa (cho thanh trên của Quick Look).
pub fn summary(cur: &Loaded) -> String {
    let mut parts = vec![kind_label(cur)];
    if let Some(m) = &cur.meta {
        if !m.is_dir() {
            parts.push(fsutil::human_size(m.len()));
        }
        parts.push(fsutil::fmt_time(m.modified().ok()));
    }
    parts.join("  ·  ")
}

fn kind_label(cur: &Loaded) -> String {
    let e = fsutil::Entry {
        name: cur.name.clone(),
        path: cur.path.clone(),
        is_dir: cur.kind == Kind::Folder,
        is_symlink: false,
        size: 0,
        modified: None,
        hidden: false,
        kind: cur.kind,
        ext: fsutil::ext_of(&cur.path),
        depth: 0,
    };
    fsutil::type_label(&e)
}

fn info_grid(ui: &mut Ui, cur: &Loaded) {
    use w11ui::tokens as tk;
    ui.label(RichText::new(tr!("prop.info")).strong());
    ui.add_space(tk::SPACE_8 - ui.spacing().item_spacing.y);
    egui::Grid::new("pv_info")
        .num_columns(2)
        .spacing([tk::SPACE_12, 0.0])
        .striped(false)
        .show(ui, |ui| {
            let row = |ui: &mut Ui, k: &str, v: String| {
                ui.label(RichText::new(k).color(tk::colors(ui.visuals()).text_secondary));
                ui.add(egui::Label::new(v).wrap());
                ui.end_row();
            };
            if let Some(m) = &cur.meta {
                if m.is_dir() {
                    if let Content::Folder { total, .. } = &cur.content {
                        row(ui, &tr!("prop.items"), total.to_string());
                    }
                } else {
                    row(
                        ui,
                        &tr!("prop.size"),
                        tr!(
                            "prop.size_bytes",
                            h = fsutil::human_size(m.len()),
                            b = m.len()
                        ),
                    );
                }
                if let Content::Image { dims: Some((w, h)) } = &cur.content {
                    row(ui, &tr!("prop.resolution"), format!("{w} × {h}"));
                }
                if let Content::Text { text, .. } = &cur.content {
                    row(ui, &tr!("prop.lines"), text.lines().count().to_string());
                }
                row(ui, &tr!("prop.created"), fsutil::fmt_time(m.created().ok()));
                row(
                    ui,
                    &tr!("prop.modified"),
                    fsutil::fmt_time(m.modified().ok()),
                );
                row(
                    ui,
                    &tr!("prop.accessed"),
                    fsutil::fmt_time(m.accessed().ok()),
                );
                row(
                    ui,
                    &tr!("prop.permissions"),
                    format!(
                        "{} ({:o})",
                        fsutil::mode_string(m.mode(), m.is_dir()),
                        m.mode() & 0o7777
                    ),
                );
                row(ui, &tr!("prop.owner"), fsutil::owner_of(m));
            }
            row(
                ui,
                &tr!("prop.location"),
                cur.path
                    .parent()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
            );
        });
}
