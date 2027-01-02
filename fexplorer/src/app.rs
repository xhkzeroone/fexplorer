use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::SystemTime;

use egui::{
    Align, Align2, Color32, Event, FontId, Id, Key, KeyboardShortcut, Layout, Modifiers, Rect,
    RichText, Sense, Stroke, TextEdit, Ui, pos2, vec2,
};
use egui_extras::{Column, TableBuilder};

use crate::actions::{Action, MenuState, SortKey, ViewMode};
use crate::fsutil::Progress;
use std::sync::atomic::Ordering::Relaxed;
use crate::fsutil::{self, Drive, Entry, Kind};
use crate::preview;
use crate::servicemenu::{ServiceAction, ServiceMenus};
use w11ui::ctxmenu;
use w11ui::dnd::{Dnd, DndEvent, DropAction};
use w11ui::icons::{self, Icon};
use w11ui::tabdrag::{Outcome, TabDrag};
use w11ui::tabs::{TabEvent, TabIcon};
use w11ui::textinput::{self, TextInput};

/// Kiểu MIME khi kéo tab giữa các cửa sổ fexplorer.
const TAB_MIME: &str = "application/x-fexplorer-tab";

/// Ảnh chụp cửa sổ (để làm ảnh đi theo con trỏ khi tách tab).
use w11ui::xdg::{self, AppDb};
use w11ui::{GlobalMenu, MenuStatus};

// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum Loc {
    Dir(PathBuf),
    ThisPc,
    /// Mạng: các chỗ mạng đã kết nối / đã lưu
    Network,
}

impl Loc {
    fn dir(&self) -> Option<&Path> {
        match self {
            Loc::Dir(p) => Some(p),
            Loc::ThisPc | Loc::Network => None,
        }
    }
    fn title(&self) -> String {
        match self {
            Loc::ThisPc => tr!("place.this_pc"),
            Loc::Network => tr!("place.network"),
            Loc::Dir(p) => {
                if Some(p.as_path()) == dirs::home_dir().as_deref() {
                    tr!("place.home")
                } else if *p == fsutil::trash_dir() {
                    tr!("place.trash")
                } else {
                    p.file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "/".into())
                }
            }
        }
    }
}

static NEXT_TAB_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Mô tả tab để chuyển giữa các cửa sổ / tiến trình.
fn loc_to_payload(l: &Loc) -> String {
    match l {
        Loc::ThisPc => THIS_PC_ARG.into(),
        Loc::Network => NETWORK_ARG.into(),
        Loc::Dir(p) => p.display().to_string(),
    }
}

pub const THIS_PC_ARG: &str = "::this-pc";
pub const NETWORK_ARG: &str = "::network";
/// Mở cửa sổ mới với hộp Giới thiệu (mục About của menu Desktop).
pub const ABOUT_ARG: &str = "--about";

/// Nơi mở của một tham số dòng lệnh: This PC, thư mục, thư mục chứa file;
/// không có (hoặc không tồn tại) thì nơi bắt đầu mặc định (This PC hoặc Home).
fn start_loc(arg: Option<&str>) -> Loc {
    let p = arg.map(PathBuf::from);
    match p {
        Some(p) if p.as_os_str() == THIS_PC_ARG => Loc::ThisPc,
        Some(p) if p.as_os_str() == NETWORK_ARG => Loc::Network,
        Some(p) if p.is_dir() => Loc::Dir(p),
        Some(p) if p.parent().is_some_and(|d| p.exists() && d.is_dir()) => {
            Loc::Dir(p.parent().unwrap().to_path_buf())
        }
        _ if start_this_pc() => Loc::ThisPc,
        _ => Loc::Dir(dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))),
    }
}

/// Tab cho các tham số `fexplorer …`: thư mục, hoặc thư mục chứa file với file được chọn sẵn
/// (như `explorer /select`, cũng là `ShowItems` của FileManager1); các file cùng thư mục vào
/// chung một tab. Không có tham số thì một tab ở nơi bắt đầu mặc định.
fn start_tabs(args: &[String]) -> Vec<(Loc, Vec<PathBuf>)> {
    let mut out: Vec<(Loc, Vec<PathBuf>)> = vec![];
    for a in args {
        let loc = start_loc(Some(a));
        let p = PathBuf::from(a);
        let pick = (a != THIS_PC_ARG && a != NETWORK_ARG && !p.is_dir() && p.exists()).then_some(p);
        match out
            .iter_mut()
            .find(|(l, sel)| *l == loc && pick.is_some() && !sel.is_empty())
        {
            Some((_, sel)) => sel.extend(pick),
            None => out.push((loc, pick.into_iter().collect())),
        }
    }
    if out.is_empty() {
        out.push((start_loc(None), vec![]));
    }
    out
}

fn loc_from_payload(s: &str) -> Loc {
    if s == THIS_PC_ARG {
        Loc::ThisPc
    } else if s == NETWORK_ARG {
        Loc::Network
    } else {
        Loc::Dir(PathBuf::from(s))
    }
}

/// Marks the rest of a tab payload (after the location, on its own line): the tab's history,
/// selection and view, so a tab moved to another window keeps them. A payload without it (from
/// an older fexplorer) is only the location.
const TAB_STATE: &str = "\n#tab\n";

/// What a moved tab takes along besides its location.
#[derive(Debug, Default, PartialEq)]
struct TabState {
    back: Vec<Loc>,
    fwd: Vec<Loc>,
    selected: Vec<PathBuf>,
    expanded: Vec<PathBuf>,
    view: Option<ViewMode>,
    sort: Option<SortKey>,
    desc: bool,
    hidden: bool,
    preview: bool,
    search: String,
}

fn esc(s: &str) -> String {
    s.replace('%', "%25").replace('\n', "%0A")
}

fn unesc(s: &str) -> String {
    String::from_utf8_lossy(&fsutil::percent_decode(s)).into_owned()
}

fn view_name(v: ViewMode) -> &'static str {
    match v {
        ViewMode::Details => "details",
        ViewMode::Icons => "icons",
        ViewMode::Tree => "tree",
    }
}

fn sort_name(k: SortKey) -> &'static str {
    match k {
        SortKey::Name => "name",
        SortKey::Modified => "modified",
        SortKey::Type => "type",
        SortKey::Size => "size",
    }
}

/// The drag payload of a tab: its location, then its state.
fn tab_payload(t: &Tab) -> String {
    let mut out = loc_to_payload(&t.loc);
    out.push_str(TAB_STATE);
    let mut line = |k: &str, v: &str| {
        out.push_str(k);
        out.push('=');
        out.push_str(&esc(v));
        out.push('\n');
    };
    for l in &t.back {
        line("b", &loc_to_payload(l));
    }
    for l in &t.fwd {
        line("f", &loc_to_payload(l));
    }
    let mut sel: Vec<&PathBuf> = t.selected.iter().collect();
    sel.sort();
    for p in sel {
        line("sel", &p.to_string_lossy());
    }
    for p in &t.expanded {
        line("x", &p.to_string_lossy());
    }
    line("view", view_name(t.view));
    line("sort", sort_name(t.sort));
    line("desc", if t.desc { "1" } else { "0" });
    line("hidden", if t.hidden { "1" } else { "0" });
    line("preview", if t.show_preview { "1" } else { "0" });
    if !t.search.is_empty() {
        line("q", &t.search);
    }
    out
}

/// Location and state of a tab payload (`None`: only a location, from an older fexplorer).
fn split_tab_payload(s: &str) -> (&str, Option<TabState>) {
    let Some((loc, rest)) = s.split_once(TAB_STATE) else {
        return (s, None);
    };
    let mut st = TabState::default();
    for l in rest.lines() {
        let Some((k, v)) = l.split_once('=') else { continue };
        let v = unesc(v);
        match k {
            "b" => st.back.push(loc_from_payload(&v)),
            "f" => st.fwd.push(loc_from_payload(&v)),
            "sel" => st.selected.push(PathBuf::from(v)),
            "x" => st.expanded.push(PathBuf::from(v)),
            "view" => {
                st.view = [ViewMode::Details, ViewMode::Icons, ViewMode::Tree]
                    .into_iter()
                    .find(|m| view_name(*m) == v)
            }
            "sort" => st.sort = SortKey::ALL.into_iter().find(|k| sort_name(*k) == v),
            "desc" => st.desc = v == "1",
            "hidden" => st.hidden = v == "1",
            "preview" => st.preview = v == "1",
            "q" => st.search = v,
            _ => {}
        }
    }
    (loc, Some(st))
}

struct Tab {
    id: u64,
    loc: Loc,
    back: Vec<Loc>,
    fwd: Vec<Loc>,
    entries: Vec<Entry>,
    error: Option<String>,
    selected: HashSet<PathBuf>,
    anchor: Option<usize>,
    cursor: Option<usize>,
    search: String,
    address: Option<String>,
    address_focus: bool,
    dir_mtime: Option<SystemTime>,
    /// Thư mục đang mở rộng (chế độ cây)
    expanded: HashSet<PathBuf>,
    scroll_to: Option<usize>,
    /// Pane Preview của riêng tab này (tab mới theo lựa chọn bật/tắt gần nhất)
    show_preview: bool,
    /// Kiểu xem của riêng tab này (tab mới theo kiểu chọn gần nhất)
    view: ViewMode,
    /// Hiện file ẩn và cách sắp xếp của riêng tab này (tab mới theo lựa chọn gần nhất)
    hidden: bool,
    sort: SortKey,
    desc: bool,
}

/// Lựa chọn file ẩn / sắp xếp gần nhất (hidden, sort, desc): tab mới mở theo nó.
static LAST_LIST: std::sync::Mutex<(bool, SortKey, bool)> =
    std::sync::Mutex::new((false, SortKey::Name, false));

fn last_list() -> (bool, SortKey, bool) {
    *LAST_LIST.lock().unwrap_or_else(|e| e.into_inner())
}

fn set_last_list(t: &Tab) {
    *LAST_LIST.lock().unwrap_or_else(|e| e.into_inner()) = (t.hidden, t.sort, t.desc);
}

impl Tab {
    fn new(loc: Loc) -> Self {
        let (hidden, sort, desc) = last_list();
        Tab {
            id: NEXT_TAB_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            loc,
            back: vec![],
            fwd: vec![],
            entries: vec![],
            error: None,
            selected: HashSet::new(),
            anchor: None,
            cursor: None,
            search: String::new(),
            address: None,
            address_focus: false,
            dir_mtime: None,
            expanded: HashSet::new(),
            scroll_to: None,
            show_preview: preview_saved(),
            view: view_saved(),
            hidden,
            sort,
            desc,
        }
    }

    fn load(&mut self) {
        let (hidden, sort, desc) = (self.hidden, self.sort, self.desc);
        self.error = None;
        match &self.loc {
            Loc::Dir(p) => match fsutil::list_dir(p, hidden) {
                Ok(mut v) => {
                    fsutil::sort_entries(&mut v, sort, desc);
                    if !self.expanded.is_empty() {
                        v = expand_tree(v, &self.expanded, hidden, sort, desc);
                        let shown: HashSet<&PathBuf> =
                            v.iter().filter(|e| e.is_dir).map(|e| &e.path).collect();
                        let keep: HashSet<PathBuf> = self
                            .expanded
                            .iter()
                            .filter(|p| shown.contains(p))
                            .cloned()
                            .collect();
                        self.expanded = keep;
                    }
                    self.entries = v;
                    self.dir_mtime = fs::metadata(p).and_then(|m| m.modified()).ok();
                }
                Err(e) => {
                    self.entries.clear();
                    self.error = Some(e.to_string());
                }
            },
            Loc::ThisPc | Loc::Network => self.entries.clear(),
        }
        let existing: HashSet<&PathBuf> = self.entries.iter().map(|e| &e.path).collect();
        self.selected.retain(|p| existing.contains(p));
    }

    /// Chỉ số (trong entries) của các mục khớp ô tìm kiếm.
    fn visible(&self) -> Vec<usize> {
        let q = self.search.trim().to_lowercase();
        (0..self.entries.len())
            .filter(|&i| q.is_empty() || self.entries[i].name.to_lowercase().contains(&q))
            .collect()
    }

    fn selected_paths(&self) -> Vec<PathBuf> {
        self.entries
            .iter()
            .filter(|e| self.selected.contains(&e.path))
            .map(|e| e.path.clone())
            .collect()
    }

    fn select_only(&mut self, p: PathBuf) {
        self.selected.clear();
        self.selected.insert(p);
    }

    /// Chọn các mục này (sau khi nạp) và cuộn tới mục đầu.
    /// The state it had in the window it came from (before `load`; select after it).
    fn restore(&mut self, st: &TabState) {
        self.back = st.back.clone();
        self.fwd = st.fwd.clone();
        self.expanded = st.expanded.iter().cloned().collect();
        if let Some(v) = st.view {
            self.view = v;
        }
        if let Some(k) = st.sort {
            self.sort = k;
        }
        self.desc = st.desc;
        self.hidden = st.hidden;
        self.show_preview = st.preview;
        self.search = st.search.clone();
    }

    fn select_paths(&mut self, ps: &[PathBuf]) {
        if ps.is_empty() {
            return;
        }
        self.selected = ps.iter().cloned().collect();
        let vis = self.visible();
        if let Some(pos) = vis.iter().position(|&i| ps.contains(&self.entries[i].path)) {
            self.anchor = Some(pos);
            self.cursor = Some(pos);
            self.scroll_to = Some(pos);
        }
    }
}

enum JobMsg {
    Done {
        msg: String,
        errors: Vec<String>,
        select: Vec<PathBuf>,
        /// The folder the result is in: the notification offers to open it.
        open: Option<PathBuf>,
    },
    /// Mount xong (udisks): mở điểm mount
    Mounted {
        result: Result<PathBuf, String>,
        new_tab: bool,
    },
    /// Tháo / đẩy ra xong
    Unmounted {
        mount: PathBuf,
        label: String,
        /// ổ mạng: "đã ngắt kết nối" thay cho "rút ra an toàn"
        net: bool,
        err: Option<String>,
    },
    Stats {
        path: PathBuf,
        stats: (u64, u64, u64),
    },
}

/// A job that changes files, as its progress window shows it.
struct JobView {
    id: u64,
    title: String,
    /// From where to where (names of the folders), if it goes somewhere.
    from_to: Option<(String, String)>,
    p: std::sync::Arc<Progress>,
    started: std::time::Instant,
    /// Its window was closed: the status bar still shows it (a click opens it again).
    hidden: bool,
    /// Bytes per second, smoothed, and when it was last measured (with the bytes then).
    rate: Option<(f64, std::time::Instant, u64)>,
}

impl JobView {
    /// 0‥1, by bytes when there are any, else by items; `None` while counting.
    fn fraction(&self) -> Option<f32> {
        if self.p.counting.load(Relaxed) {
            return None;
        }
        let (tb, db) = (self.p.total_bytes.load(Relaxed), self.p.done_bytes.load(Relaxed));
        let (ti, di) = (self.p.total_items.load(Relaxed), self.p.done_items.load(Relaxed));
        if tb > 0 {
            Some((db as f64 / tb as f64).min(1.0) as f32)
        } else if ti > 0 {
            Some((di as f64 / ti as f64).min(1.0) as f32)
        } else {
            None
        }
    }

    /// Measure the speed again (at most every half second).
    fn measure(&mut self) {
        let now = std::time::Instant::now();
        let done = self.p.done_bytes.load(Relaxed);
        match self.rate {
            None => self.rate = Some((0.0, now, done)),
            Some((r, at, was)) => {
                let dt = now.duration_since(at).as_secs_f64();
                if dt >= 0.5 {
                    let cur = done.saturating_sub(was) as f64 / dt;
                    let r = if r == 0.0 { cur } else { r * 0.7 + cur * 0.3 };
                    self.rate = Some((r, now, done));
                }
            }
        }
    }
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.display().to_string())
}

/// The name of a folder as a progress window says it (its last part, or / for the root).
fn place_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.display().to_string())
}

/// "about 10 seconds", "about 3 minutes"…
fn time_left(secs: f64) -> String {
    let s = secs.max(1.0).round() as u64;
    if s < 60 {
        tr!("job.secs", n = s)
    } else if s < 3600 {
        tr!("job.mins", n = s.div_ceil(60))
    } else {
        tr!("job.hours", n = s / 3600, m = (s % 3600) / 60)
    }
}

struct Rename {
    path: PathBuf,
    text: String,
    focused: bool,
    result: Option<bool>,
}

#[derive(Clone, Copy)]
enum RowEv {
    DragStart(usize),
    Click(usize, Modifiers),
    Double(usize),
    Secondary(usize),
}

pub struct App {
    /// Ô đang chọn ở trang This PC ("dir:…" hoặc "dev:…"): bấm một lần chọn, bấm đúp mở
    pc_sel: Option<String>,
    /// Hộp thoại Thuộc tính của This PC (thông tin máy, đọc khi mở)
    pc_props: Option<Vec<(String, String)>>,
    /// Hộp thoại Kết nối ổ mạng
    net: Option<NetDlg>,
    /// nhận thư mục từ lần chạy `fexplorer …` sau
    instance: Option<w11ui::instance::Instance>,
    tabs: Vec<Tab>,
    active: usize,
    quicklook: bool,
    clipboard: Option<(Vec<PathBuf>, bool)>,
    rename: Option<Rename>,
    confirm_delete: Option<Vec<PathBuf>>,
    properties: Option<PathBuf>,
    stats: HashMap<PathBuf, (u64, u64, u64)>,
    about: bool,
    shortcuts_win: bool,
    errors: Vec<String>,
    status: Option<(String, f64)>,
    pending: Vec<Action>,
    nav_to: Option<Loc>,
    focus_search: bool,
    icon_cols: usize,
    busy: usize,
    /// Copies, moves, extractions, deletes running: their progress windows.
    jobs: Vec<JobView>,
    next_job: u64,
    /// Of `busy`, the jobs that only read (folder sizes): closing need not wait for them.
    sizing: usize,
    /// Closed while files were being copied, moved, deleted or a drive (un)mounted: the window
    /// is hidden and closes once they are done (ending the process would cut them off).
    close_after_jobs: bool,
    /// The dialog "files are being copied" (a close while they were).
    close_blocked: bool,
    errors_before_close: usize,
    job_tx: Sender<JobMsg>,
    job_rx: Receiver<JobMsg>,
    drives: Vec<Drive>,
    drives_at: f64,
    drives_sig: String,
    /// Yêu cầu từ menu trái / This PC: mount rồi mở, tháo, đẩy ra
    drive_req: Option<DriveReq>,
    /// Nhánh This PC ở menu trái đang bung
    side_pc_open: bool,
    /// Nhánh Mạng ở menu trái đang bung
    side_net_open: bool,
    last_check: f64,
    previewer: preview::Previewer,
    menu: Option<GlobalMenu<Action>>,
    last_title: String,
    apps: AppDb,
    /// Mục menu chuột phải do ứng dụng khác thêm (service menu KDE); F5 đọc lại
    services: ServiceMenus,
    dnd: Option<Dnd>,
    /// Kéo tab ra / gộp tab vào giữa các cửa sổ.
    tabdrag: TabDrag,
    dnd_tried: bool,
    /// Bộ gõ có surrounding text (Wayland text-input-v3); None = dùng IME của winit
    ti: Option<TextInput>,
    /// Vị trí con trỏ khi có thứ đang được kéo vào cửa sổ (điểm egui).
    dnd_hover: Option<egui::Pos2>,
    /// Thư mục có thể thả vào, thu thập từ khung hình trước: (vùng, đường dẫn).
    drop_targets: Vec<(Rect, PathBuf)>,
    /// Ô các mục đang hiện (khung hình này), để kéo khung chọn: (vùng, vị trí trong danh sách).
    item_rects: Vec<(Rect, usize)>,
    /// Thư mục cần mở/đóng trong chế độ cây (bấm mũi tên, phím ←/→)
    toggle_expand: Option<PathBuf>,
    /// Đang kéo khung chọn: (điểm bắt đầu, các mục đã chọn sẵn khi giữ Ctrl/Shift).
    marquee: Option<(egui::Pos2, HashSet<PathBuf>)>,
    open_with: Option<OwReq>,
    chooser: Option<Chooser>,
}

/// Request coming from the "Open with" menu.
enum OwReq {
    Launch(String, Vec<PathBuf>),
    Choose(Vec<PathBuf>),
    /// Mục service menu của ứng dụng khác
    Service(ServiceAction, Vec<PathBuf>),
}

/// "Choose another app" dialog state.
struct Chooser {
    paths: Vec<PathBuf>,
    mime: String,
    filter: String,
    selected: Option<String>,
    always: bool,
}

// ---------------------------------------------------------------------------------------------
// Khởi tạo: font, style kiểu Windows 11

const CONFIG_LANG: &str = "fexplorer/language";

/// Chọn ngôn ngữ: đã lưu > biến môi trường > English.
pub fn init_language() {
    let codes: Vec<&str> = w11ui::i18n::LANGUAGES.iter().map(|(c, _)| *c).collect();
    let saved = dirs::config_dir()
        .and_then(|d| fs::read_to_string(d.join(CONFIG_LANG)).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| codes.contains(&s.as_str()));
    let lang = saved.unwrap_or_else(|| w11ui::i18n::detect(&codes));
    w11ui::i18n::set(&lang);
}

const CONFIG_START: &str = "fexplorer/start";

/// Mở app thì hiện This PC (mặc định) hay thư mục Home. Lưu ở `~/.config/fexplorer/start`.
pub fn start_this_pc() -> bool {
    dirs::config_dir()
        .and_then(|d| fs::read_to_string(d.join(CONFIG_START)).ok())
        .is_none_or(|s| s.trim() != "home")
}

pub fn save_start_this_pc(v: bool) {
    if let Some(d) = dirs::config_dir() {
        let p = d.join(CONFIG_START);
        let _ = fs::create_dir_all(p.parent().unwrap());
        let _ = fs::write(p, if v { "thispc" } else { "home" });
    }
}

const CONFIG_SIDE_PC: &str = "fexplorer/sidebar_pc";
const CONFIG_SIDE_NET: &str = "fexplorer/sidebar_net";

/// Nhánh ở menu trái (This PC, Mạng) đang bung hay thu gọn (mặc định).
fn side_open(key: &str) -> bool {
    dirs::config_dir()
        .and_then(|d| fs::read_to_string(d.join(key)).ok())
        .is_some_and(|s| s.trim() == "open")
}

fn save_side_open(key: &str, v: bool) {
    if let Some(d) = dirs::config_dir() {
        let p = d.join(key);
        let _ = fs::create_dir_all(p.parent().unwrap());
        let _ = fs::write(p, if v { "open" } else { "closed" });
    }
}

/// Cột mũi tên của cây ở menu trái: mọi hàng cấp 1 chừa chỗ này cho icon thẳng hàng, như Windows 11
const SIDE_TREE: f32 = 16.0;

const CONFIG_PREVIEW: &str = "fexplorer/preview";
const CONFIG_VIEW: &str = "fexplorer/view";

fn view_saved() -> ViewMode {
    match dirs::config_dir()
        .and_then(|d| fs::read_to_string(d.join(CONFIG_VIEW)).ok())
        .as_deref()
        .map(str::trim)
    {
        Some("icons") => ViewMode::Icons,
        Some("tree") => ViewMode::Tree,
        _ => ViewMode::Details,
    }
}

fn save_view(v: ViewMode) {
    if let Some(d) = dirs::config_dir() {
        let p = d.join(CONFIG_VIEW);
        let _ = fs::create_dir_all(p.parent().unwrap());
        let _ = fs::write(
            p,
            match v {
                ViewMode::Details => "details",
                ViewMode::Icons => "icons",
                ViewMode::Tree => "tree",
            },
        );
    }
}

/// Chèn con của các thư mục đang mở rộng ngay sau thư mục đó (đệ quy).
fn expand_tree(
    top: Vec<Entry>,
    expanded: &HashSet<PathBuf>,
    hidden: bool,
    sort: SortKey,
    desc: bool,
) -> Vec<Entry> {
    fn walk(
        v: Vec<Entry>,
        depth: u16,
        out: &mut Vec<Entry>,
        expanded: &HashSet<PathBuf>,
        hidden: bool,
        sort: SortKey,
        desc: bool,
    ) {
        for mut e in v {
            e.depth = depth;
            let open = e.is_dir && depth < 32 && expanded.contains(&e.path);
            let path = e.path.clone();
            out.push(e);
            if open {
                if let Ok(mut kids) = fsutil::list_dir(&path, hidden) {
                    fsutil::sort_entries(&mut kids, sort, desc);
                    walk(kids, depth + 1, out, expanded, hidden, sort, desc);
                }
            }
        }
    }
    let mut out = Vec::with_capacity(top.len());
    walk(top, 0, &mut out, expanded, hidden, sort, desc);
    out
}

/// Panel xem trước: tắt cho tới khi người dùng bật (Alt+P); nhớ lựa chọn.
fn preview_saved() -> bool {
    dirs::config_dir()
        .and_then(|d| fs::read_to_string(d.join(CONFIG_PREVIEW)).ok())
        .is_some_and(|s| s.trim() == "on")
}

fn save_preview(on: bool) {
    if let Some(d) = dirs::config_dir() {
        let p = d.join(CONFIG_PREVIEW);
        let _ = fs::create_dir_all(p.parent().unwrap());
        let _ = fs::write(p, if on { "on" } else { "off" });
    }
}

pub fn save_language(code: &str) {
    if let Some(d) = dirs::config_dir() {
        let p = d.join(CONFIG_LANG);
        let _ = fs::create_dir_all(p.parent().unwrap());
        let _ = fs::write(p, code);
    }
}

impl App {
    /// Mở sẵn hộp Giới thiệu ([`ABOUT_ARG`]).
    pub fn set_about(&mut self, on: bool) {
        self.about |= on;
    }

    pub fn new(cc: &eframe::CreationContext<'_>, starts: Vec<String>) -> Self {
        let ctx = &cc.egui_ctx;
        // cũng cài bộ nạp ảnh (icon theme, ảnh lớn được thu nhỏ trước khi lên GPU)
        w11ui::style::install(ctx, &w11ui::style::Options::default());
        // live tile của Start screen (wdock): chỗ trống, file gần đây, thư mục ghim
        crate::tile::publish_soon();

        // a tab torn off another window: its location and state
        let (starts, moved) = match starts.as_slice() {
            [one] if one.contains(TAB_STATE) => {
                let (loc, st) = split_tab_payload(one);
                (vec![loc.to_owned()], st)
            }
            _ => (starts, None),
        };
        let starts = start_tabs(&starts);
        let instance = match w11ui::instance::Instance::listen(crate::APP_ID, ctx) {
            Ok(i) => Some(i),
            Err(e) => {
                eprintln!("instance: {e}");
                None
            }
        };
        let (job_tx, job_rx) = channel();
        let menu = match GlobalMenu::start(ctx) {
            Ok(m) => Some(m),
            Err(e) => {
                eprintln!("DBusMenu: {e}");
                None
            }
        };
        let mut app = App {
            pc_sel: None,
            pc_props: None,
            net: None,
            instance,
            tabs: starts.iter().map(|(l, _)| Tab::new(l.clone())).collect(),
            active: 0,
            quicklook: false,
            clipboard: None,
            rename: None,
            confirm_delete: None,
            properties: None,
            stats: HashMap::new(),
            about: false,
            shortcuts_win: false,
            errors: vec![],
            status: None,
            pending: vec![],
            nav_to: None,
            focus_search: false,
            icon_cols: 1,
            busy: 0,
            jobs: vec![],
            next_job: 0,
            sizing: 0,
            close_after_jobs: false,
            close_blocked: false,
            errors_before_close: 0,
            job_tx,
            job_rx,
            drives: fsutil::drives(),
            drives_at: 0.0,
            drives_sig: fsutil::drives_signature(),
            drive_req: None,
            side_pc_open: side_open(CONFIG_SIDE_PC),
            side_net_open: side_open(CONFIG_SIDE_NET),
            last_check: 0.0,
            previewer: Default::default(),
            menu,
            last_title: String::new(),
            apps: AppDb::load(),
            services: ServiceMenus::load(),
            dnd: None,
            tabdrag: TabDrag::new(TAB_MIME),
            dnd_tried: false,
            ti: None,
            dnd_hover: None,
            drop_targets: vec![],
            item_rects: vec![],
            toggle_expand: None,
            marquee: None,
            open_with: None,
            chooser: None,
        };
        if let Some(st) = &moved {
            app.tabs[0].restore(st);
        }
        for (i, (_, pick)) in starts.iter().enumerate() {
            app.reload_tab(i);
            app.tabs[i].select_paths(pick);
        }
        if let Some(st) = &moved {
            app.tabs[0].select_paths(&st.selected);
        }
        app
    }

    fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }
    fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    fn reload_tab(&mut self, i: usize) {
        self.tabs[i].load();
    }

    fn reload_all(&mut self) {
        for i in 0..self.tabs.len() {
            self.reload_tab(i);
        }
        self.previewer.reload();
    }

    /// Sắp xếp lại tab đang mở (mỗi tab có cách sắp xếp riêng)
    fn resort(&mut self) {
        let t = &mut self.tabs[self.active];
        fsutil::sort_entries(&mut t.entries, t.sort, t.desc);
        set_last_list(t);
    }

    fn navigate(&mut self, loc: Loc) {
        let t = self.tab_mut();
        if t.loc == loc {
            return;
        }
        let old = std::mem::replace(&mut t.loc, loc);
        t.back.push(old);
        t.fwd.clear();
        self.after_nav();
    }

    fn after_nav(&mut self) {
        let t = self.tab_mut();
        t.selected.clear();
        t.search.clear();
        t.anchor = None;
        t.cursor = None;
        t.address = None;
        t.expanded.clear();
        self.rename = None;
        self.reload_tab(self.active);
        if self.tab().loc.dir().is_none() {
            self.drives = fsutil::drives();
        }
    }

    fn set_status(&mut self, ctx: &egui::Context, s: impl Into<String>) {
        self.status = Some((s.into(), ctx.input(|i| i.time)));
    }

    /// Files still being copied, moved or deleted (or a drive mounted or ejected).
    fn changing(&self) -> bool {
        self.busy > self.sizing
    }

    /// Closing (the window's ×, Quit, or its last tab dropped on another window) while files
    /// are being changed is not allowed: ending the process would leave a file half copied or a
    /// move half done. A dialog says so; the window closes only once the jobs have ended (done,
    /// or stopped with Stop and close).
    fn close_when_jobs_done(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && self.changing() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if !self.close_blocked {
                self.close_blocked = true;
                self.close_after_jobs = false;
            }
        }
        if !self.changing() {
            fsutil::request_stop(false);
            if self.close_blocked {
                self.close_blocked = false;
                // stopped to close: close now, unless something failed (it is shown first)
                if self.close_after_jobs && self.errors.len() == self.errors_before_close {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                self.close_after_jobs = false;
            }
        }
    }

    /// A progress window for each copy, move, extraction or delete that runs longer than half
    /// a second (as Windows does): how far, what file, how fast, how long still, and Stop.
    fn job_windows(&mut self, ctx: &egui::Context) {
        self.jobs.retain(|j| !j.p.finished.load(Relaxed));
        if self.jobs.is_empty() {
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(200));
        for j in &mut self.jobs {
            j.measure();
            if j.hidden || j.started.elapsed() < std::time::Duration::from_millis(500) {
                continue;
            }
            let frac = j.fraction();
            let p = &j.p;
            let (tb, db) = (p.total_bytes.load(Relaxed), p.done_bytes.load(Relaxed));
            let (ti, di) = (p.total_items.load(Relaxed), p.done_items.load(Relaxed));
            let stopping = p.stop.load(Relaxed) || fsutil::stop_requested_all();
            let current = p.current.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let rate = j.rate.map_or(0.0, |r| r.0);
            let mut stop = false;
            let open = w11ui::chrome::dialog_window(
                ctx,
                &format!("job{}", j.id),
                &j.title,
                [440.0, 270.0],
                |ui| {
                    w11ui::chrome::dialog_body(
                        ui,
                        |ui| {
                            ui.label(RichText::new(&j.title).strong());
                            if let Some((from, to)) = &j.from_to {
                                ui.label(tr!("job.from_to", from = from, to = to));
                            }
                            ui.add_space(6.0);
                            let text = match frac {
                                None => tr!("job.counting"),
                                Some(f) => tr!("job.percent", n = (f * 100.0).floor() as u32),
                            };
                            ui.label(RichText::new(text).size(w11ui::tokens::TEXT_SUBTITLE));
                            let bar = egui::ProgressBar::new(frac.unwrap_or(0.0))
                                .desired_height(6.0)
                                .corner_radius(3.0);
                            ui.add(if frac.is_none() { bar.animate(true) } else { bar });
                            ui.add_space(6.0);
                            let muted = w11ui::tokens::colors(ui.visuals()).text_secondary;
                            let row = |ui: &mut Ui, k: String, v: String| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(k).color(muted));
                                    ui.add(egui::Label::new(v).truncate());
                                });
                            };
                            if stopping {
                                row(ui, String::new(), tr!("dialog.busy_stopping"));
                                return;
                            }
                            if !current.is_empty() {
                                row(ui, tr!("job.name"), current.clone());
                            }
                            if tb > 0 && rate > 1.0 {
                                row(ui, tr!("job.left"), time_left(tb.saturating_sub(db) as f64 / rate));
                            }
                            if ti > 0 {
                                let mut v = tr!("job.items_n", n = ti.saturating_sub(di));
                                if tb > 0 {
                                    v += &format!(" ({})", fsutil::human_size(tb.saturating_sub(db)));
                                }
                                row(ui, tr!("job.items_left"), v);
                            }
                            if rate > 1.0 {
                                row(ui, tr!("job.speed"), format!("{}/s", fsutil::human_size(rate as u64)));
                            }
                        },
                        |ui| {
                            if !stopping
                                && ui
                                    .add(w11ui::button::standard(tr!("status.stop")).dialog())
                                    .clicked()
                            {
                                stop = true;
                            }
                        },
                    );
                },
            );
            if stop {
                j.p.stop.store(true, Relaxed);
            }
            // closing the window only hides it: the work goes on (the status bar shows it)
            if !open {
                j.hidden = true;
            }
        }
    }

    /// The dialog of a close while files are being changed.
    fn close_blocked_dialog(&mut self, ctx: &egui::Context) {
        if !self.close_blocked {
            return;
        }
        let (mut keep, mut stop) = (false, false);
        let stopping = self.close_after_jobs;
        // what runs, one line each: "Copying 3 items (photos → backup) 41%"
        let lines: Vec<String> = self
            .jobs
            .iter()
            .filter(|j| !j.p.finished.load(Relaxed))
            .map(|j| {
                let pct = j.fraction().map(|f| format!(" {}%", (f * 100.0).floor() as u32)).unwrap_or_default();
                match &j.from_to {
                    Some((a, b)) => format!("{} ({a} → {b}){pct}", j.title),
                    None => format!("{}{pct}", j.title),
                }
            })
            .collect();
        let h = 150.0 + 24.0 * lines.len().min(6) as f32;
        let open = w11ui::chrome::dialog_window(
            ctx,
            "close_blocked",
            &tr!("dialog.busy_title"),
            [w11ui::tokens::DIALOG_W + 40.0, h],
            |ui| {
                w11ui::chrome::dialog_body(
                    ui,
                    |ui| {
                        if stopping {
                            ui.horizontal(|ui| {
                                ui.add(egui::Spinner::new().size(w11ui::tokens::ICON_SM));
                                ui.label(tr!("dialog.busy_stopping"));
                            });
                        } else {
                            ui.add(egui::Label::new(tr!("dialog.busy_text")).wrap());
                        }
                        ui.add_space(4.0);
                        for l in lines.iter().take(6) {
                            ui.horizontal(|ui| {
                                ui.add(egui::Spinner::new().size(w11ui::tokens::ICON_SM));
                                ui.add(egui::Label::new(l).truncate());
                            });
                        }
                    },
                    |ui| {
                        if stopping {
                            return;
                        }
                        if ui
                            .add(w11ui::button::standard(tr!("dialog.busy_keep")).dialog())
                            .clicked()
                        {
                            keep = true;
                        }
                        if ui
                            .add(w11ui::button::danger(tr!("dialog.busy_stop")).dialog())
                            .clicked()
                        {
                            stop = true;
                        }
                    },
                );
            },
        );
        if stop {
            fsutil::request_stop(true);
            self.close_after_jobs = true;
            self.errors_before_close = self.errors.len();
        } else if (keep || !open) && !stopping {
            self.close_blocked = false;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }

    /// A job that changes files, with a progress window (after half a second) and a part in
    /// the status bar. `f` counts what there is to do into the progress, then does it.
    fn spawn_tracked(
        &mut self,
        ctx: &egui::Context,
        title: String,
        from_to: Option<(String, String)>,
        f: impl FnOnce(&Progress) -> JobMsg + Send + 'static,
    ) {
        let p = std::sync::Arc::new(Progress::default());
        self.next_job += 1;
        self.jobs.push(JobView {
            id: self.next_job,
            title,
            from_to,
            p: p.clone(),
            started: std::time::Instant::now(),
            hidden: false,
            rate: None,
        });
        self.spawn_job(ctx, move || {
            fsutil::report_to(Some(p.clone()));
            let m = f(&p);
            fsutil::report_to(None);
            p.finished.store(true, Relaxed);
            m
        });
    }

    fn spawn_job(&mut self, ctx: &egui::Context, f: impl FnOnce() -> JobMsg + Send + 'static) {
        self.busy += 1;
        let tx = self.job_tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(f());
            ctx.request_repaint();
        });
    }

    fn paste_into(&mut self, ctx: &egui::Context, srcs: Vec<PathBuf>, cut: bool, dest: PathBuf) {
        let title = if cut {
            crate::tr_n("job.moving", srcs.len() as u64)
        } else {
            crate::tr_n("job.copying", srcs.len() as u64)
        };
        let from = srcs
            .first()
            .and_then(|s| s.parent())
            .map(place_name)
            .unwrap_or_default();
        let from_to = Some((from, place_name(&dest)));
        self.spawn_tracked(ctx, title, from_to, move |prog| {
            prog.count(&srcs);
            let (mut errors, mut created) = (vec![], vec![]);
            let mut stopped = false;
            for s in srcs {
                let name = s
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                if cut && s.parent() == Some(dest.as_path()) {
                    continue;
                }
                if dest.starts_with(&s) {
                    errors.push(tr!("err.self_copy", name = name));
                    continue;
                }
                let target = fsutil::unique_dest(&dest, &name);
                let r = if cut {
                    fsutil::move_path(&s, &target)
                } else {
                    fsutil::copy_recursive(&s, &target)
                };
                match r {
                    Ok(()) => created.push(target),
                    Err(e) if fsutil::is_stopped(&e) => {
                        // the file half copied is gone again; what was done stays, the rest
                        // (and every source) is left as it was
                        stopped = true;
                        break;
                    }
                    Err(e) => errors.push(format!("{name}: {e}")),
                }
            }
            let msg = if stopped {
                crate::tr_n("status.stopped", created.len() as u64)
            } else if cut {
                crate::tr_n("status.moved", created.len() as u64)
            } else {
                crate::tr_n("status.copied", created.len() as u64)
            };
            JobMsg::Done {
                msg,
                errors,
                select: created,
                open: Some(dest),
            }
        });
    }

    /// Giải nén các tệp zip ở luồng nền: `here` = vào thư mục chứa tệp, không thì vào thư mục
    /// mới cùng tên tệp (như "Giải nén tất cả" của Windows 11).
    fn extract(&mut self, ctx: &egui::Context, zips: Vec<PathBuf>, here: bool) {
        let from_to = zips.first().map(|z| {
            let name = z.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            (name, z.parent().map(place_name).unwrap_or_default())
        });
        self.spawn_tracked(ctx, crate::tr_n("job.extracting", zips.len() as u64), from_to, move |_| {
            let (mut errors, mut select) = (vec![], vec![]);
            let (mut done, mut stopped) = (0, false);
            let mut open = None;
            for z in &zips {
                let name = z
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                let Some(parent) = z.parent() else { continue };
                let dest = if here {
                    parent.to_path_buf()
                } else {
                    let stem = z
                        .file_stem()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| name.clone());
                    let d = fsutil::unique_dest(parent, &stem);
                    if let Err(e) = fs::create_dir(&d) {
                        errors.push(format!("{name}: {e}"));
                        continue;
                    }
                    d
                };
                open.get_or_insert_with(|| parent.to_path_buf());
                match fsutil::extract_zip(z, &dest) {
                    Err(e) if fsutil::is_stopped(&e) => {
                        // what was taken out stays (whole files only); an empty folder goes
                        if !here {
                            let _ = fs::remove_dir(&dest);
                        }
                        stopped = true;
                        break;
                    }
                    Ok((created, errs)) => {
                        done += 1;
                        errors.extend(errs.into_iter().map(|e| format!("{name}: {e}")));
                        if here {
                            select.extend(created);
                        } else {
                            select.push(dest);
                        }
                    }
                    Err(e) => {
                        errors.push(format!("{name}: {e}"));
                        if !here {
                            let _ = fs::remove_dir(&dest);
                        }
                    }
                }
            }
            JobMsg::Done {
                msg: if stopped {
                    crate::tr_n("status.stopped", done as u64)
                } else {
                    crate::tr_n("status.extracted", done as u64)
                },
                errors,
                select,
                open,
            }
        });
    }

    // -----------------------------------------------------------------------------------------
    // Thực thi hành động

    fn run(&mut self, ctx: &egui::Context, a: Action) {
        use Action::*;
        let cur_dir = self.tab().loc.dir().map(Path::to_path_buf);
        let sel = self.tab().selected_paths();
        match a {
            NewTab => {
                let loc = self.tab().loc.clone();
                self.tabs.push(Tab::new(loc));
                self.active = self.tabs.len() - 1;
                self.reload_tab(self.active);
            }
            CloseTab => {
                if self.tabs.len() > 1 {
                    self.tabs.remove(self.active);
                    self.active = self.active.min(self.tabs.len() - 1);
                }
            }
            NewWindow => spawn_window(&loc_to_payload(&self.tab().loc.clone())),
            NewFolder | NewFile => {
                let Some(dir) = cur_dir else { return };
                let p = if a == NewFolder {
                    fsutil::unique_new(&dir, &tr!("name.new_folder"), "")
                } else {
                    fsutil::unique_new(&dir, &tr!("name.new_file"), ".txt")
                };
                let r = if a == NewFolder {
                    fs::create_dir(&p)
                } else {
                    fs::File::create(&p).map(|_| ())
                };
                match r {
                    Ok(()) => {
                        self.reload_tab(self.active);
                        self.select_and_reveal(&p);
                        self.start_rename(p);
                    }
                    Err(e) => self.errors.push(tr!("err.create", e = e)),
                }
            }
            Open => {
                let dirs: Vec<&PathBuf> = sel.iter().filter(|p| p.is_dir()).collect();
                if sel.len() == 1 && dirs.len() == 1 {
                    self.nav_to = Some(Loc::Dir(dirs[0].clone()));
                } else {
                    for p in sel.iter().filter(|p| !p.is_dir()) {
                        if let Err(e) = w11ui::xdg::open_detached(p) {
                            self.errors.push(tr!("err.open", path = p.display(), e = e));
                        }
                    }
                    for d in dirs {
                        self.tabs.push(Tab::new(Loc::Dir(d.clone())));
                        let i = self.tabs.len() - 1;
                        self.reload_tab(i);
                    }
                }
            }
            OpenTerminal => {
                let d = if sel.len() == 1 && sel[0].is_dir() {
                    Some(sel[0].clone())
                } else {
                    cur_dir
                };
                if let Some(d) = d {
                    fsutil::open_terminal(&d);
                }
            }
            Properties => {
                let p = if sel.len() == 1 {
                    Some(sel[0].clone())
                } else {
                    cur_dir
                };
                if let Some(p) = p {
                    if p.is_dir() && !self.stats.contains_key(&p) {
                        let q = p.clone();
                        self.sizing += 1;
                        self.spawn_job(ctx, move || JobMsg::Stats {
                            stats: fsutil::dir_stats(&q),
                            path: q,
                        });
                    }
                    self.properties = Some(p);
                }
            }
            Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Cut | Copy => {
                if !sel.is_empty() {
                    let n = sel.len();
                    self.clipboard = Some((sel, a == Cut));
                    self.set_status(
                        ctx,
                        if a == Cut {
                            tr!("status.cut_clip", n = n)
                        } else {
                            tr!("status.copied_clip", n = n)
                        },
                    );
                }
            }
            Paste => {
                let Some(dir) = cur_dir else { return };
                if let Some((srcs, cut)) = self.clipboard.clone() {
                    if cut {
                        self.clipboard = None;
                    }
                    self.paste_into(ctx, srcs, cut, dir);
                }
            }
            Rename => {
                if sel.len() == 1 {
                    self.start_rename(sel[0].clone());
                }
            }
            // Trong thùng rác, Delete = xoá vĩnh viễn (có hỏi lại)
            Delete if cur_dir.as_deref().is_some_and(fsutil::in_trash) => {
                if !sel.is_empty() {
                    self.confirm_delete = Some(sel);
                }
            }
            Restore => {
                let items: Vec<PathBuf> = sel
                    .into_iter()
                    .filter(|p| fsutil::is_trash_item(p))
                    .collect();
                if items.is_empty() {
                    return;
                }
                let title = crate::tr_n("job.restoring", items.len() as u64);
                self.spawn_tracked(ctx, title, None, move |prog| {
                    prog.total_items.store(items.len() as u64, Relaxed);
                    let mut errors = vec![];
                    let mut n = 0;
                    for p in &items {
                        if fsutil::stop_requested() {
                            break;
                        }
                        *prog.current.lock().unwrap_or_else(|e| e.into_inner()) = file_name(p);
                        match fsutil::restore_from_trash(p) {
                            Ok(_) => n += 1,
                            Err(e) => errors.push(format!("{}: {e}", p.display())),
                        }
                        fsutil::item_done();
                    }
                    JobMsg::Done {
                        msg: crate::tr_n("status.restored", n as u64),
                        errors,
                        select: vec![],
                        open: None,
                    }
                });
            }
            EmptyTrash => {
                let all = fsutil::trash_items();
                if !all.is_empty() {
                    self.confirm_delete = Some(all);
                }
            }
            Delete => {
                if sel.is_empty() {
                    return;
                }
                let title = crate::tr_n("job.trashing", sel.len() as u64);
                self.spawn_tracked(ctx, title, None, move |prog| {
                    let n = sel.len();
                    prog.total_items.store(n as u64, Relaxed);
                    match trash::delete_all(&sel) {
                        Ok(()) => JobMsg::Done {
                            msg: crate::tr_n("status.trashed", n as u64),
                            errors: vec![],
                            select: vec![],
                            open: None,
                        },
                        Err(e) => JobMsg::Done {
                            msg: String::new(),
                            errors: vec![tr!("err.trash", e = e)],
                            select: vec![],
                            open: None,
                        },
                    }
                });
            }
            DeletePermanent => {
                if !sel.is_empty() {
                    self.confirm_delete = Some(sel);
                }
            }
            SelectAll => {
                let t = self.tab_mut();
                let vis = t.visible();
                t.selected = vis.iter().map(|&i| t.entries[i].path.clone()).collect();
            }
            SelectNone => self.tab_mut().selected.clear(),
            InvertSelection => {
                let t = self.tab_mut();
                let vis = t.visible();
                let new: HashSet<PathBuf> = vis
                    .iter()
                    .map(|&i| t.entries[i].path.clone())
                    .filter(|p| !t.selected.contains(p))
                    .collect();
                t.selected = new;
            }
            Pin | Unpin => {
                let mut targets: Vec<PathBuf> =
                    sel.iter().filter(|p| p.is_dir()).cloned().collect();
                if sel.is_empty() {
                    targets.extend(cur_dir.clone());
                }
                if a == Pin {
                    // Thư mục mặc định (Home, Desktop…) đã có sẵn ở menu trái
                    targets.retain(|p| special_dir(p).is_none());
                    crate::pins::pin(&targets);
                } else {
                    crate::pins::unpin(&targets);
                }
            }
            ExtractAll | ExtractHere => {
                let zips: Vec<PathBuf> = sel.into_iter().filter(|p| fsutil::is_zip(p)).collect();
                if !zips.is_empty() {
                    self.extract(ctx, zips, a == ExtractHere);
                }
            }
            CopyPath => {
                let text = if sel.is_empty() {
                    cur_dir.map(|d| d.display().to_string()).unwrap_or_default()
                } else {
                    sel.iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                ctx.copy_text(text);
                self.set_status(ctx, tr!("status.path_copied"));
            }
            ViewDetails | ViewIcons | ViewTree => {
                let v = match a {
                    ViewIcons => ViewMode::Icons,
                    ViewTree => ViewMode::Tree,
                    _ => ViewMode::Details,
                };
                // Chỉ tab này đổi kiểu xem; nhớ lựa chọn cho các tab mở sau.
                // Rời chế độ cây: thu gọn hết
                let i = self.active;
                if v != ViewMode::Tree
                    && self.tabs[i].view == ViewMode::Tree
                    && !self.tabs[i].expanded.is_empty()
                {
                    self.tabs[i].expanded.clear();
                    self.reload_tab(i);
                }
                self.tabs[i].view = v;
                save_view(v);
            }

            TogglePreview => {
                // chỉ tab này; nhớ lựa chọn cho các tab mở sau
                let t = self.tab_mut();
                t.show_preview = !t.show_preview;
                save_preview(t.show_preview);
            }
            // chỉ tab này; nhớ lựa chọn cho các tab mở sau
            ToggleHidden => {
                let i = self.active;
                self.tabs[i].hidden = !self.tabs[i].hidden;
                set_last_list(&self.tabs[i]);
                self.reload_tab(i);
            }
            QuickLook => {
                if self.quicklook {
                    self.quicklook = false;
                } else if !sel.is_empty() {
                    self.quicklook = true;
                }
            }
            Refresh => {
                self.reload_all();
                self.drives = fsutil::drives();
                self.services = ServiceMenus::load();
            }
            SortBy(k) => {
                let t = self.tab_mut();
                if t.sort == k {
                    t.desc = !t.desc;
                } else {
                    t.sort = k;
                    t.desc = false;
                }
                self.resort();
            }
            SortAscending | SortDescending => {
                self.tab_mut().desc = a == SortDescending;
                self.resort();
            }
            Back => {
                let t = self.tab_mut();
                if let Some(l) = t.back.pop() {
                    let old = std::mem::replace(&mut t.loc, l);
                    t.fwd.push(old);
                    self.after_nav();
                }
            }
            Forward => {
                let t = self.tab_mut();
                if let Some(l) = t.fwd.pop() {
                    let old = std::mem::replace(&mut t.loc, l);
                    t.back.push(old);
                    self.after_nav();
                }
            }
            Up => {
                let prev = self.tab().loc.clone();
                let up = match &prev {
                    Loc::Dir(p) => Some(
                        p.parent()
                            .map(|q| Loc::Dir(q.to_path_buf()))
                            .unwrap_or(Loc::ThisPc),
                    ),
                    Loc::ThisPc | Loc::Network => None,
                };
                if let Some(u) = up {
                    self.navigate(u);
                    if let Loc::Dir(p) = prev {
                        self.select_and_reveal(&p);
                    }
                }
            }
            GoHome => self.nav_to = dirs::home_dir().map(Loc::Dir),
            GoDesktop => self.nav_to = dirs::desktop_dir().map(Loc::Dir),
            GoDocuments => self.nav_to = dirs::document_dir().map(Loc::Dir),
            GoDownloads => self.nav_to = dirs::download_dir().map(Loc::Dir),
            GoPictures => self.nav_to = dirs::picture_dir().map(Loc::Dir),
            GoThisPc => self.nav_to = Some(Loc::ThisPc),
            GoNetwork => self.nav_to = Some(Loc::Network),
            GoTrash => {
                let t = fsutil::trash_dir();
                let _ = fs::create_dir_all(&t);
                self.nav_to = Some(Loc::Dir(t));
            }
            FocusAddress => {
                let t = self.tab_mut();
                t.address = Some(match &t.loc {
                    Loc::Dir(p) => p.display().to_string(),
                    Loc::ThisPc | Loc::Network => String::new(),
                });
                t.address_focus = true;
            }
            FocusSearch => self.focus_search = true,
            Shortcuts => self.shortcuts_win = true,
            SetLanguage(i) => {
                if let Some((code, _)) = w11ui::i18n::LANGUAGES.get(i) {
                    w11ui::i18n::set(code);
                    save_language(code);
                }
            }
            SetStartThisPc(v) => save_start_this_pc(v),
            About => self.about = true,
        }
    }

    fn start_rename(&mut self, p: PathBuf) {
        let text = p
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        self.rename = Some(Rename {
            path: p,
            text,
            focused: false,
            result: None,
        });
    }

    fn select_and_reveal(&mut self, p: &Path) {
        let t = self.tab_mut();
        let vis = t.visible();
        if let Some(pos) = vis.iter().position(|&i| t.entries[i].path == p) {
            t.select_only(p.to_path_buf());
            t.anchor = Some(pos);
            t.cursor = Some(pos);
            t.scroll_to = Some(pos);
        }
    }

    fn finish_rename(&mut self, ctx: &egui::Context) {
        let Some(r) = &self.rename else { return };
        let Some(ok) = r.result else { return };
        let r = self.rename.take().unwrap();
        if !ok {
            return;
        }
        let new = r.text.trim();
        let old_name = r
            .path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if new.is_empty() || new == old_name {
            return;
        }
        if new.contains('/') {
            self.errors.push(tr!("err.slash"));
            return;
        }
        let target = r.path.with_file_name(new);
        if target.symlink_metadata().is_ok() {
            self.errors.push(tr!("err.exists", name = new));
            return;
        }
        match fs::rename(&r.path, &target) {
            Ok(()) => {
                self.reload_tab(self.active);
                self.select_and_reveal(&target);
                self.set_status(ctx, tr!("status.renamed", name = new));
            }
            Err(e) => self.errors.push(tr!("err.rename", e = e)),
        }
    }

    fn menu_state(&self) -> MenuState {
        let t = self.tab();
        MenuState {
            has_selection: !t.selected.is_empty(),
            single_selection: t.selected.len() == 1,
            can_paste: self.clipboard.is_some(),
            can_back: !t.back.is_empty(),
            can_forward: !t.fwd.is_empty(),
            can_up: t.loc.dir().is_some(),
            in_dir: t.loc.dir().is_some(),
            pinned: t.loc.dir().is_some_and(crate::pins::is_pinned),
            is_default: t.loc.dir().is_some_and(|d| special_dir(d).is_some()),
            tabs: self.tabs.len(),
            view: self.tab().view,
            preview: self.tab().show_preview,
            hidden: self.tab().hidden,
            sort: self.tab().sort,
            desc: self.tab().desc,
            lang: w11ui::i18n::current(),
            start_this_pc: start_this_pc(),
            in_trash: t.loc.dir().is_some_and(fsutil::in_trash),
            can_restore: !t.selected.is_empty()
                && t.selected.iter().all(|p| fsutil::is_trash_item(p)),
            trash_empty: t.loc.dir().is_some_and(fsutil::in_trash) && t.entries.is_empty(),
        }
    }

    // -----------------------------------------------------------------------------------------
    // Phím tắt

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let typing = ctx.text_edit_focused();
        let modal_open = self.confirm_delete.is_some();
        let mut out: Vec<Action> = vec![];
        let cmd = Modifiers::COMMAND;
        let cs = Modifiers::COMMAND | Modifiers::SHIFT;
        let alt = Modifiers::ALT;
        let shift = Modifiers::SHIFT;
        let none = Modifiers::NONE;
        use Action::*;
        // Thứ tự quan trọng: tổ hợp nhiều phím trước (egui bỏ qua Shift/Alt khi so khớp lỏng).
        let global: &[(Modifiers, Key, Action)] = &[
            (cs, Key::N, NewFolder),
            (cs, Key::C, CopyPath),
            (cmd, Key::T, NewTab),
            (cmd, Key::W, CloseTab),
            (cmd, Key::N, NewWindow),
            (cmd, Key::Q, Quit),
            (cmd, Key::L, FocusAddress),
            (cmd, Key::F, FocusSearch),
            (cmd, Key::H, ToggleHidden),
            (cmd, Key::Num1, ViewDetails),
            (cmd, Key::Num2, ViewIcons),
            (cmd, Key::Num3, ViewTree),
            (alt, Key::ArrowLeft, Back),
            (alt, Key::ArrowRight, Forward),
            (alt, Key::ArrowUp, Up),
            (alt, Key::Home, GoHome),
            (alt, Key::P, TogglePreview),
            (alt, Key::Enter, Properties),
            (none, Key::F5, Refresh),
        ];
        let local: &[(Modifiers, Key, Action)] = &[
            (shift, Key::Delete, DeletePermanent),
            (shift, Key::F4, OpenTerminal),
            (cmd, Key::A, SelectAll),
            (cmd, Key::I, InvertSelection),
            (none, Key::Delete, Delete),
            (none, Key::F2, Rename),
            (none, Key::Enter, Open),
            (none, Key::Backspace, Back),
            (none, Key::Space, QuickLook),
        ];
        let mut moves: Vec<(isize, bool)> = vec![];
        let mut home_end: Option<bool> = None;
        let mut esc = false;
        let mut tree_jump: Option<usize> = None;
        let mut toggle: Option<PathBuf> = None;
        ctx.input_mut(|i| {
            if modal_open {
                return;
            }
            for (m, k, a) in global {
                if i.consume_shortcut(&KeyboardShortcut::new(*m, *k)) {
                    out.push(*a);
                }
            }
            if typing {
                return;
            }
            for (m, k, a) in local {
                if i.consume_shortcut(&KeyboardShortcut::new(*m, *k)) {
                    out.push(*a);
                }
            }
            // Ctrl+C/X/V được egui-winit chuyển thành sự kiện Copy/Cut/Paste
            for ev in &i.events {
                match ev {
                    Event::Copy => out.push(Copy),
                    Event::Cut => out.push(Cut),
                    Event::Paste(_) => out.push(Paste),
                    _ => {}
                }
            }
            for (m, k, a) in [
                (cmd, Key::C, Copy),
                (cmd, Key::X, Cut),
                (cmd, Key::V, Paste),
            ] {
                if i.consume_shortcut(&KeyboardShortcut::new(m, k)) {
                    out.push(a);
                }
            }
            let sh = i.modifiers.shift;
            let step = if self.tabs[self.active].view == ViewMode::Icons {
                self.icon_cols.max(1) as isize
            } else {
                1
            };
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                moves.push((step, sh));
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                moves.push((-step, sh));
            }
            if self.tabs[self.active].view == ViewMode::Tree && !self.quicklook {
                let t = &self.tabs[self.active];
                let vis = t.visible();
                if let Some(e) = t.cursor.and_then(|c| vis.get(c)).map(|&k| &t.entries[k]) {
                    let open = t.expanded.contains(&e.path);
                    if e.is_dir && !open && i.consume_key(Modifiers::NONE, Key::ArrowRight) {
                        toggle = Some(e.path.clone());
                    }
                    if i.consume_key(Modifiers::NONE, Key::ArrowLeft) {
                        if e.is_dir && open {
                            toggle = Some(e.path.clone());
                        } else if e.depth > 0 {
                            // về thư mục cha trong cây
                            if let Some(pi) = e
                                .path
                                .parent()
                                .and_then(|par| vis.iter().position(|&j| t.entries[j].path == par))
                            {
                                tree_jump = Some(pi);
                            }
                        }
                    }
                }
            }
            if self.tabs[self.active].view == ViewMode::Icons || self.quicklook {
                if i.consume_key(Modifiers::NONE, Key::ArrowRight) {
                    moves.push((1, sh));
                }
                if i.consume_key(Modifiers::NONE, Key::ArrowLeft) {
                    moves.push((-1, sh));
                }
            }
            if i.consume_key(Modifiers::NONE, Key::Home) {
                home_end = Some(false);
            }
            if i.consume_key(Modifiers::NONE, Key::End) {
                home_end = Some(true);
            }
            if i.consume_key(Modifiers::NONE, Key::Escape) {
                esc = true;
            }
        });
        // Bỏ trùng (vừa có Event::Copy vừa có phím)
        let mut seen = HashSet::new();
        out.retain(|a| seen.insert(format!("{a:?}")));
        self.pending.extend(out);

        if esc {
            if self.quicklook {
                self.quicklook = false;
            } else {
                self.tab_mut().selected.clear();
            }
        }
        let n = self.tab().visible().len();
        if n == 0 {
            return;
        }
        for (d, sh) in moves {
            let cur = self.tab().cursor.map(|c| c as isize).unwrap_or(-1);
            let pos = (cur + d).clamp(0, n as isize - 1) as usize;
            self.move_cursor(pos, sh);
        }
        if let Some(end) = home_end {
            self.move_cursor(if end { n - 1 } else { 0 }, false);
        }
        if let Some(p) = tree_jump {
            self.move_cursor(p, false);
        }
        if toggle.is_some() {
            self.toggle_expand = toggle;
        }
    }

    fn move_cursor(&mut self, pos: usize, extend: bool) {
        let t = self.tab_mut();
        let vis = t.visible();
        if extend {
            let a = t.anchor.unwrap_or(pos);
            let (lo, hi) = (a.min(pos), a.max(pos));
            t.selected = (lo..=hi).map(|k| t.entries[vis[k]].path.clone()).collect();
        } else {
            t.select_only(t.entries[vis[pos]].path.clone());
            t.anchor = Some(pos);
        }
        t.cursor = Some(pos);
        t.scroll_to = Some(pos);
    }

    fn apply_row_events(&mut self, evs: Vec<RowEv>) {
        let t = self.tab_mut();
        let vis = t.visible();
        let mut drag: Option<Vec<PathBuf>> = None;
        for ev in evs {
            match ev {
                RowEv::DragStart(pos) => {
                    let p = t.entries[vis[pos]].path.clone();
                    if !t.selected.contains(&p) {
                        t.select_only(p);
                        t.anchor = Some(pos);
                    }
                    t.cursor = Some(pos);
                    drag = Some(t.selected_paths());
                }
                RowEv::Click(pos, m) => {
                    let p = t.entries[vis[pos]].path.clone();
                    if m.shift {
                        let a = t.anchor.unwrap_or(pos);
                        let (lo, hi) = (a.min(pos), a.max(pos));
                        if !m.command {
                            t.selected.clear();
                        }
                        for k in lo..=hi {
                            t.selected.insert(t.entries[vis[k]].path.clone());
                        }
                    } else if m.command {
                        if !t.selected.remove(&p) {
                            t.selected.insert(p);
                        }
                        t.anchor = Some(pos);
                    } else {
                        t.select_only(p);
                        t.anchor = Some(pos);
                    }
                    t.cursor = Some(pos);
                }
                RowEv::Double(pos) => {
                    t.select_only(t.entries[vis[pos]].path.clone());
                    t.cursor = Some(pos);
                    self.pending.push(Action::Open);
                    return;
                }
                RowEv::Secondary(pos) => {
                    let p = t.entries[vis[pos]].path.clone();
                    if !t.selected.contains(&p) {
                        t.select_only(p);
                        t.anchor = Some(pos);
                    }
                    t.cursor = Some(pos);
                }
            }
        }
        // Kéo file ra ngoài (sang app khác, hoặc vào thư mục trong chính cửa sổ này)
        if let (Some(paths), Some(d)) = (drag, &mut self.dnd) {
            d.start_drag(&paths);
        }
    }

    /// Làm theo kết quả của việc kéo tab (xem `w11ui::tabdrag`).
    fn tab_outcome(&mut self, ctx: &egui::Context, o: Outcome) {
        let find = |tabs: &[Tab], id: &str| tabs.iter().position(|t| t.id.to_string() == id);
        match o {
            Outcome::Received { at, payload } => {
                let at = at.min(self.tabs.len());
                let (loc, st) = split_tab_payload(&payload);
                let mut t = Tab::new(loc_from_payload(loc));
                if let Some(st) = &st {
                    t.restore(st);
                }
                t.load();
                if let Some(st) = &st {
                    t.select_paths(&st.selected);
                }
                self.tabs.insert(at, t);
                self.active = at;
                self.rename = None;
            }
            Outcome::Reorder { id, to } => {
                if let Some(from) = find(&self.tabs, &id) {
                    let to = w11ui::tabdrag::reorder_target(from, to, self.tabs.len());
                    let t = self.tabs.remove(from);
                    self.tabs.insert(to, t);
                    self.active = to;
                }
            }
            Outcome::Gone { id } => {
                if self.tabs.len() <= 1 {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                } else if let Some(i) = find(&self.tabs, &id) {
                    self.remove_tab_by_id(self.tabs[i].id);
                }
            }
            Outcome::Detach { id, .. } => {
                if self.tabs.len() > 1 {
                    if let Some(i) = find(&self.tabs, &id) {
                        spawn_window(&tab_payload(&self.tabs[i]));
                        self.remove_tab_by_id(self.tabs[i].id);
                    }
                }
            }
        }
    }

    fn remove_tab_by_id(&mut self, id: u64) {
        if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
            self.tabs.remove(i);
            if self.active >= self.tabs.len() || (self.active > i) {
                self.active = self.active.saturating_sub(1);
            }
        }
    }

    /// Xử lý sự kiện kéo-thả từ Wayland.
    fn handle_dnd(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.dnd else { return };
        let zoom = ctx.zoom_factor();
        self.tabdrag.accept(ctx, d);
        let events = d.poll();
        for ev in events {
            let ev = match self.tabdrag.event(ctx, ev) {
                Ok(o) => {
                    if let Some(o) = o {
                        self.tab_outcome(ctx, o);
                    }
                    continue;
                }
                Err(ev) => ev,
            };
            match ev {
                DndEvent::Hover { pos, files, .. } => {
                    self.dnd_hover = files.then_some(pos / zoom);
                }
                DndEvent::Leave => {
                    self.dnd_hover = None;
                }
                DndEvent::DropData { .. } => {}
                DndEvent::Drop {
                    paths,
                    pos,
                    action,
                    from_self,
                } => {
                    self.dnd_hover = None;
                    let pos = pos / zoom;
                    // Thả lên một thư mục -> vào thư mục đó; còn lại -> thư mục hiện tại
                    let target = self
                        .drop_targets
                        .iter()
                        .find(|(r, p)| r.contains(pos) && !paths.contains(p))
                        .map(|(_, p)| p.clone())
                        .or_else(|| self.tab().loc.dir().map(Path::to_path_buf));
                    let Some(dest) = target else { continue };
                    let srcs: Vec<PathBuf> = paths
                        .into_iter()
                        .filter(|p| p.parent() != Some(dest.as_path()) || !from_self)
                        .collect();
                    if srcs.is_empty() {
                        continue;
                    }
                    // Như Windows: cùng ổ thì di chuyển, khác ổ thì sao chép (kéo từ app khác: theo app đó)
                    let same_dev = |a: &Path, b: &Path| {
                        use std::os::unix::fs::MetadataExt;
                        matches!((fs::metadata(a), fs::metadata(b)), (Ok(x), Ok(y)) if x.dev() == y.dev())
                    };
                    let mv = if from_self {
                        same_dev(&srcs[0], &dest)
                    } else {
                        action == DropAction::Move
                    };
                    self.paste_into(ctx, srcs, mv, dest);
                }
                DndEvent::DragFinished(_) => self.reload_all(),
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Menu chuột phải

/// Mục menu kiểu Windows 11 có icon nét bên trái.
fn mii(
    ui: &mut Ui,
    out: &mut Vec<Action>,
    icon: Option<Icon>,
    text: &str,
    sc: &str,
    a: Action,
    enabled: bool,
) {
    if ctxmenu::item(ui, icon, text, sc, enabled).clicked() {
        out.push(a);
        ui.close();
    }
}

/// Menu button with the application's icon (from the icon theme) when available.
/// ListRow of the Open with list: 28 high, 8 in, icon 16, text 8 after it; selected = accent_tint.
fn app_row(ui: &mut Ui, icon: Option<&str>, label: &str, selected: bool) -> egui::Response {
    use w11ui::tokens as tk;
    let (rect, resp) =
        ui.allocate_exact_size(vec2(ui.available_width(), tk::ROW_H), Sense::click());
    if ui.is_rect_visible(rect) {
        let c = tk::colors(ui.visuals());
        let fill = if selected {
            Some(c.accent_tint)
        } else {
            icons::subtle_fill(ui, &resp, false)
        };
        if let Some(f) = fill {
            ui.painter().rect_filled(rect, tk::RADIUS_MD, f);
        }
        let ir = Rect::from_min_size(
            pos2(
                rect.min.x + tk::SPACE_8,
                rect.center().y - tk::ICON_MD / 2.0,
            ),
            vec2(tk::ICON_MD, tk::ICON_MD),
        );
        app_icon(ui, ir, icon);
        let font = FontId::proportional(tk::TEXT_BODY);
        let x = ir.max.x + tk::SPACE_8;
        let g = ui.painter().layout(
            label.to_string(),
            font,
            if selected {
                c.text_strong
            } else {
                c.text_primary
            },
            (rect.max.x - tk::SPACE_8 - x).max(0.0),
        );
        ui.painter().with_clip_rect(rect).galley(
            pos2(x, rect.center().y - g.size().y / 2.0),
            g,
            c.text_primary,
        );
        if resp.has_focus() {
            tk::paint_focus(ui, rect, tk::RADIUS_MD);
        }
    }
    resp
}

fn open_with_menu(ui: &mut Ui, db: &AppDb, paths: &[PathBuf], req: &mut Option<OwReq>) {
    let Some(first) = paths.first() else { return };
    ctxmenu::submenu(ui, Some(Icon::Apps), &tr!("act.open_with"), |ui| {
        let mime = xdg::mime_of(first);
        let apps = db.apps_for(&mime);
        for (i, app) in apps.iter().take(14).enumerate() {
            let label = if i == 0 {
                format!("{}  ({})", app.name, tr!("act.default"))
            } else {
                app.name.clone()
            };
            let icon = app.icon.clone();
            let paint = move |ui: &Ui, r: Rect, _c: Color32| app_icon(ui, r, icon.as_deref());
            if ctxmenu::row(ui, Some(&paint), &label, "", true, false, false).clicked() {
                *req = Some(OwReq::Launch(app.id.clone(), paths.to_vec()));
                ui.close();
            }
        }
        if !apps.is_empty() {
            ctxmenu::separator(ui);
        }
        if ctxmenu::item(ui, Some(Icon::Search), &tr!("act.choose_app"), "", true).clicked() {
            *req = Some(OwReq::Choose(paths.to_vec()));
            ui.close();
        }
    });
}

/// Icon ứng dụng (tên icon theme hoặc đường dẫn) hiện dần như mọi ảnh (`icons::paint_uri`);
/// không có thì icon ứng dụng chung.
fn app_icon(ui: &Ui, r: Rect, icon: Option<&str>) {
    if !icon.and_then(xdg::icon_uri_ready).is_some_and(|uri| icons::paint_uri(ui, r, uri)) {
        egui::Image::new(egui::include_image!("../assets/app.svg")).paint_at(ui, r);
    }
}

/// Mục do ứng dụng khác thêm vào menu chuột phải (service menu KDE), sau vạch ngăn.
fn service_items(ui: &mut Ui, sm: &ServiceMenus, paths: &[PathBuf], req: &mut Option<OwReq>) {
    let groups = sm.for_paths(paths);
    if groups.is_empty() {
        return;
    }
    ctxmenu::separator(ui);
    let row = |ui: &mut Ui, a: &ServiceAction, req: &mut Option<OwReq>| {
        let icon = a.icon.clone();
        let paint =
            move |ui: &Ui, r: Rect, c: Color32| match icon.as_deref().and_then(xdg::icon_uri_ready)
            {
                Some(uri) if icons::paint_uri(ui, r, uri.as_str()) => {}
                _ => icons::paint_color(ui.painter(), r, Icon::Apps, c, ui.visuals().dark_mode),
            };
        if ctxmenu::row(ui, Some(&paint), &a.name, "", true, false, false).clicked() {
            *req = Some(OwReq::Service(a.clone(), paths.to_vec()));
            ui.close();
        }
    };
    for g in groups {
        match g.submenu {
            None => {
                for a in g.actions {
                    row(ui, a, req);
                }
            }
            Some(name) => {
                ctxmenu::submenu(ui, Some(Icon::Apps), name, |ui| {
                    ctxmenu::begin(ui);
                    for a in g.actions {
                        row(ui, a, req);
                    }
                });
            }
        }
    }
}

/// Menu chuột phải cho mục trong thùng rác (như Recycle Bin của Windows 11)
fn trash_item_menu(ui: &mut Ui, out: &mut Vec<Action>, paths: &[PathBuf]) {
    use Action::*;
    ctxmenu::begin(ui);
    let restorable = paths.iter().all(|p| fsutil::is_trash_item(p));
    mii(
        ui,
        out,
        Some(Icon::Back),
        &tr!("act.restore"),
        "",
        Restore,
        restorable,
    );
    ctxmenu::separator(ui);
    mii(
        ui,
        out,
        Some(Icon::Cut),
        &tr!("act.cut"),
        "Ctrl+X",
        Cut,
        true,
    );
    mii(
        ui,
        out,
        Some(Icon::Delete),
        &tr!("act.delete_permanent"),
        "Delete",
        DeletePermanent,
        true,
    );
    ctxmenu::separator(ui);
    mii(
        ui,
        out,
        Some(Icon::Info),
        &tr!("act.properties"),
        "Alt+Enter",
        Properties,
        paths.len() <= 1,
    );
}

#[allow(clippy::too_many_arguments)]
fn item_menu(
    ui: &mut Ui,
    out: &mut Vec<Action>,
    single: bool,
    is_dir: bool,
    db: &AppDb,
    sm: &ServiceMenus,
    paths: &[PathBuf],
    req: &mut Option<OwReq>,
) {
    use Action::*;
    if paths.first().is_some_and(|p| fsutil::in_trash(p)) {
        return trash_item_menu(ui, out, paths);
    }
    ctxmenu::begin(ui);
    // Hàng nút trên cùng như Windows 11: Cắt, Sao chép, Đổi tên, Xoá
    let bar = [
        (Icon::Cut, tr!("act.cut"), true),
        (Icon::Copy, tr!("act.copy"), true),
        (Icon::Rename, tr!("act.rename"), single),
        (Icon::Delete, tr!("act.delete"), true),
    ];
    let items: Vec<(Icon, &str, bool)> = bar.iter().map(|(i, t, e)| (*i, &**t, *e)).collect();
    if let Some(i) = ctxmenu::icon_bar(ui, &items) {
        out.push([Cut, Copy, Rename, Delete][i]);
        ui.close();
    }
    mii(
        ui,
        out,
        Some(Icon::Open),
        &tr!("act.open"),
        "Enter",
        Open,
        true,
    );
    open_with_menu(ui, db, paths, req);
    if is_dir {
        mii(
            ui,
            out,
            Some(Icon::NewTab),
            &tr!("act.open_new_tab"),
            "",
            NewTab,
            single,
        );
        let dirs: Vec<&PathBuf> = paths.iter().filter(|p| p.is_dir()).collect();
        if dirs.iter().all(|p| special_dir(p).is_some()) {
            // Thư mục mặc định: luôn có ở menu trái, không cần ghim
        } else if !dirs.is_empty() && dirs.iter().all(|p| crate::pins::is_pinned(p)) {
            mii(ui, out, Some(Icon::Pin), &tr!("act.unpin"), "", Unpin, true);
        } else {
            mii(ui, out, Some(Icon::Pin), &tr!("act.pin"), "", Pin, true);
        }
    }
    mii(
        ui,
        out,
        Some(Icon::Eye),
        &tr!("act.quick_look"),
        "Space",
        QuickLook,
        true,
    );
    if paths.iter().all(|p| fsutil::is_zip(p)) {
        ctxmenu::separator(ui);
        mii(
            ui,
            out,
            Some(Icon::Extract),
            &tr!("act.extract_all"),
            "",
            ExtractAll,
            true,
        );
        mii(
            ui,
            out,
            Some(Icon::Extract),
            &tr!("act.extract_here"),
            "",
            ExtractHere,
            true,
        );
    }
    service_items(ui, sm, paths, req);
    ctxmenu::separator(ui);
    mii(
        ui,
        out,
        Some(Icon::Link),
        &tr!("act.copy_path"),
        "Ctrl+Shift+C",
        CopyPath,
        true,
    );
    mii(
        ui,
        out,
        Some(Icon::Terminal),
        &tr!("act.open_terminal"),
        "Shift+F4",
        OpenTerminal,
        single && is_dir,
    );
    ctxmenu::separator(ui);
    mii(
        ui,
        out,
        Some(Icon::Info),
        &tr!("act.properties"),
        "Alt+Enter",
        Properties,
        single,
    );
}

fn view_sort_items(ui: &mut Ui, out: &mut Vec<Action>, st: &MenuState) {
    ctxmenu::submenu(ui, Some(Icon::ViewIcons), &tr!("act.view"), |ui| {
        for (mode, icon, label, sc, a) in view_modes() {
            if ctxmenu::check_icon(ui, st.view == mode, icon, &label, sc).clicked() {
                out.push(a);
                ui.close();
            }
        }
    });
    ctxmenu::submenu(ui, Some(Icon::Sort), &tr!("act.sort_by"), |ui| {
        sort_menu(ui, out, st)
    });
}

/// Các kiểu xem của menu Xem: (kiểu, icon, nhãn, phím tắt, hành động).
fn view_modes() -> [(ViewMode, Icon, String, &'static str, Action); 3] {
    [
        (
            ViewMode::Icons,
            Icon::ViewIcons,
            tr!("act.large_icons"),
            "Ctrl+2",
            Action::ViewIcons,
        ),
        (
            ViewMode::Details,
            Icon::ViewDetails,
            tr!("act.details"),
            "Ctrl+1",
            Action::ViewDetails,
        ),
        (
            ViewMode::Tree,
            Icon::ViewTree,
            tr!("act.tree"),
            "Ctrl+3",
            Action::ViewTree,
        ),
    ]
}

fn sort_menu(ui: &mut Ui, out: &mut Vec<Action>, st: &MenuState) {
    use Action::*;
    ctxmenu::begin(ui);
    for k in SortKey::ALL {
        let icon = match k {
            SortKey::Name => Icon::Rename,
            SortKey::Modified => Icon::Clock,
            SortKey::Type => Icon::Tag,
            SortKey::Size => Icon::Size,
        };
        if ctxmenu::check_icon(ui, st.sort == k, icon, &k.label(), "").clicked() {
            out.push(if st.sort == k {
                if st.desc {
                    SortAscending
                } else {
                    SortDescending
                }
            } else {
                SortBy(k)
            });
            ui.close();
        }
    }
    ctxmenu::separator(ui);
    if ctxmenu::check_icon(ui, !st.desc, Icon::Up, &tr!("act.ascending"), "").clicked() {
        out.push(SortAscending);
        ui.close();
    }
    if ctxmenu::check_icon(ui, st.desc, Icon::Down, &tr!("act.descending"), "").clicked() {
        out.push(SortDescending);
        ui.close();
    }
}

fn bg_menu(
    ui: &mut Ui,
    out: &mut Vec<Action>,
    st: &MenuState,
    sm: &ServiceMenus,
    dir: Option<&Path>,
    req: &mut Option<OwReq>,
) {
    use Action::*;
    ctxmenu::begin(ui);
    view_sort_items(ui, out, st);
    mii(
        ui,
        out,
        Some(Icon::Refresh),
        &tr!("act.refresh"),
        "F5",
        Refresh,
        true,
    );
    if st.in_trash {
        // Thùng rác: không có Dán/Tạo mới/Ghim
        ctxmenu::separator(ui);
        mii(
            ui,
            out,
            Some(Icon::Trash),
            &tr!("act.empty_trash"),
            "",
            EmptyTrash,
            !st.trash_empty,
        );
        if st.has_selection {
            mii(
                ui,
                out,
                Some(Icon::Back),
                &tr!("act.restore"),
                "",
                Restore,
                st.can_restore,
            );
        }
        return;
    }
    ctxmenu::separator(ui);
    mii(
        ui,
        out,
        Some(Icon::Paste),
        &tr!("act.paste"),
        "Ctrl+V",
        Paste,
        st.can_paste,
    );
    ctxmenu::separator(ui);
    ctxmenu::submenu(ui, Some(Icon::Plus), &tr!("act.new"), |ui| {
        mii(
            ui,
            out,
            Some(Icon::NewFolder),
            &tr!("act.folder"),
            "Ctrl+Shift+N",
            NewFolder,
            true,
        );
        mii(
            ui,
            out,
            Some(Icon::Rename),
            &tr!("act.text_document"),
            "",
            NewFile,
            true,
        );
    });
    ctxmenu::separator(ui);
    if st.in_dir && !st.is_default {
        if st.pinned {
            mii(ui, out, Some(Icon::Pin), &tr!("act.unpin"), "", Unpin, true);
        } else {
            mii(ui, out, Some(Icon::Pin), &tr!("act.pin"), "", Pin, true);
        }
    }
    mii(
        ui,
        out,
        Some(Icon::Terminal),
        &tr!("act.open_terminal"),
        "Shift+F4",
        OpenTerminal,
        true,
    );
    if ctxmenu::check_icon(ui, st.hidden, Icon::Eye, &tr!("act.hidden_items"), "Ctrl+H").clicked() {
        out.push(ToggleHidden);
        ui.close();
    }
    // Mục của ứng dụng khác cho thư mục đang xem (vd. "Mở Ghostty ở đây")
    if let Some(d) = dir {
        service_items(ui, sm, &[d.to_path_buf()], req);
    }
    ctxmenu::separator(ui);
    mii(
        ui,
        out,
        Some(Icon::Info),
        &tr!("act.properties"),
        "Alt+Enter",
        Properties,
        true,
    );
}

// ---------------------------------------------------------------------------------------------
// Giao diện

impl eframe::App for App {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        // Sau khi kéo-thả xong, chèn sự kiện nhả chuột mà compositor đã "nuốt"
        if let Some(d) = &mut self.dnd {
            d.fix_input(raw);
        }
        if let Some(t) = &mut self.ti {
            t.inject(raw);
        }
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.close_when_jobs_done(&ctx);

        // Global menu: gắn vào cửa sổ (lần đầu) và nhận hành động
        if let Some(m) = &mut self.menu {
            m.attach(frame);
            self.pending.extend(m.poll());
        }
        // Kéo-thả với app khác (Wayland)
        if !self.dnd_tried {
            self.dnd_tried = true;
            match Dnd::new(frame, &ctx) {
                Ok(d) => self.dnd = Some(d),
                Err(e) => eprintln!("{e}"),
            }
            match TextInput::new(frame, &ctx) {
                Ok(t) => self.ti = Some(t),
                Err(e) => eprintln!("{e} (using winit's input method support)"),
            }
        }
        // System Settings đổi (decoration, màu nhấn, sáng/tối, icon theme) -> đổi theo ngay
        w11ui::sysconf::poll(&ctx);
        // thư mục từ lần chạy `fexplorer …` sau: thành tab ở đây, đưa cửa sổ lên
        let mut asked = vec![];
        if let Some(inst) = &mut self.instance {
            inst.set_focused(ctx.input(|i| i.focused));
            // open one of these again: it comes to this window
            inst.set_open(self.tabs.iter().filter_map(|t| t.loc.dir()));
            asked = inst.poll_raise(&ctx, frame);
        }
        if !asked.is_empty() {
            for args in asked {
                for (l, pick) in start_tabs(&args) {
                    self.tabs.push(Tab::new(l));
                    let i = self.tabs.len() - 1;
                    self.reload_tab(i);
                    self.tabs[i].select_paths(&pick);
                    self.active = i;
                }
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                egui::UserAttentionType::Informational,
            ));
        }
        self.handle_dnd(&ctx);
        let tabs = &self.tabs;
        if let Some(o) = self.tabdrag.tick(&ctx, self.dnd.as_mut(), |id| {
            tabs.iter()
                .find(|t| t.id.to_string() == id)
                .map(tab_payload)
        }) {
            self.tab_outcome(&ctx, o);
        }
        // Kết quả việc chạy nền
        while let Ok(msg) = self.job_rx.try_recv() {
            match msg {
                JobMsg::Done {
                    msg,
                    errors,
                    select,
                    open,
                } => {
                    self.busy = self.busy.saturating_sub(1);
                    // the system's notification too (seen when the window is not in front)
                    if !msg.is_empty() || !errors.is_empty() {
                        let summary = if msg.is_empty() { tr!("note.failed") } else { msg.clone() };
                        let mut body = open
                            .as_ref()
                            .map(|d| tr!("note.in", dir = d.display()))
                            .unwrap_or_default();
                        if !errors.is_empty() {
                            if !body.is_empty() {
                                body.push('\n');
                            }
                            body += &crate::tr_n("note.errors", errors.len() as u64);
                        }
                        crate::notify::send(summary, body, open);
                    }
                    self.reload_all();
                    if !select.is_empty() {
                        let t = self.tab_mut();
                        t.selected = select.into_iter().collect();
                    }
                    if !msg.is_empty() {
                        self.set_status(&ctx, msg);
                    }
                    self.errors.extend(errors);
                }
                JobMsg::Stats { path, stats } => {
                    self.busy = self.busy.saturating_sub(1);
                    self.sizing = self.sizing.saturating_sub(1);
                    self.stats.insert(path, stats);
                }
                JobMsg::Mounted { result, new_tab } => {
                    self.busy = self.busy.saturating_sub(1);
                    self.drives = fsutil::drives();
                    self.drives_sig = fsutil::drives_signature();
                    match result {
                        Ok(m) if new_tab => {
                            let mut t = Tab::new(Loc::Dir(m));
                            t.load();
                            self.tabs.push(t);
                            self.active = self.tabs.len() - 1;
                        }
                        Ok(m) => self.nav_to = Some(Loc::Dir(m)),
                        Err(e) => self.errors.push(tr!("err.mount", e = e)),
                    }
                }
                JobMsg::Unmounted {
                    mount,
                    label,
                    net,
                    err,
                } => {
                    self.busy = self.busy.saturating_sub(1);
                    self.drives = fsutil::drives();
                    self.drives_sig = fsutil::drives_signature();
                    match err {
                        Some(e) => self.errors.push(tr!("err.unmount", e = e)),
                        None => {
                            // Tab đang mở trong ổ vừa tháo: về This PC (ổ mạng: về Mạng)
                            for t in &mut self.tabs {
                                if t.loc.dir().is_some_and(|d| d.starts_with(&mount)) {
                                    t.loc = if net { Loc::Network } else { Loc::ThisPc };
                                    t.entries.clear();
                                    t.selected.clear();
                                }
                            }
                            let msg = if net {
                                tr!("status.disconnected", name = label)
                            } else {
                                tr!("status.unmounted", name = label)
                            };
                            self.set_status(&ctx, msg);
                        }
                    }
                }
            }
        }

        // Kéo-thả file từ ứng dụng khác vào cửa sổ -> sao chép vào thư mục hiện tại
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        if !dropped.is_empty() {
            if let Some(d) = self.tab().loc.dir().map(Path::to_path_buf) {
                self.paste_into(&ctx, dropped, false, d);
            }
        }

        self.shortcuts(&ctx);

        // Tự làm mới khi thư mục thay đổi
        let now = ctx.input(|i| i.time);
        if now - self.last_check > 1.0 {
            self.last_check = now;
            for i in 0..self.tabs.len() {
                if let Loc::Dir(p) = &self.tabs[i].loc {
                    let m = fs::metadata(p).and_then(|m| m.modified()).ok();
                    if m != self.tabs[i].dir_mtime && self.rename.is_none() {
                        self.reload_tab(i);
                    }
                }
            }
            // Cắm/rút USB, mount/tháo: quét lại ngay; ở This PC thì cập nhật dung lượng trống mỗi 5 giây
            let sig = fsutil::drives_signature();
            if sig != self.drives_sig
                || (self.tab().loc.dir().is_none() && now - self.drives_at > 5.0)
            {
                self.drives_sig = sig;
                self.drives_at = now;
                self.drives = fsutil::drives();
            }
        }

        let st = self.menu_state();
        let mut out: Vec<Action> = vec![];

        self.tabs_bar(ui, &mut out);
        self.nav_bar(ui, &mut out);
        self.command_bar(ui, &mut out, &st);
        self.status_bar(ui, &mut out);
        self.sidebar(ui);

        // Xem trước
        let single = {
            let t = self.tab();
            if t.selected.len() == 1 {
                t.selected.iter().next().cloned()
            } else {
                None
            }
        };
        if self.tab().show_preview || self.quicklook {
            self.previewer.set(single.as_deref());
        }
        // Cửa sổ hẹp: tạm ẩn pane Preview (vẫn nhớ trạng thái bật/tắt, nới rộng lại thì hiện)
        let preview_fits = ctx.content_rect().width() >= 860.0;
        if self.tab().show_preview && preview_fits {
            let multi = self.tab().selected.len();
            // right pane: inset 12 (INSET_PANE)
            egui::Panel::right("preview")
                .resizable(true)
                .default_size(300.0)
                .size_range(220.0..=600.0)
                .frame(
                    egui::Frame::new()
                        .fill(ui.visuals().panel_fill)
                        .inner_margin(w11ui::tokens::margin_pane()),
                )
                // chỉ người dùng đổi độ rộng: nội dung không đẩy pane rộng ra
                .show(ui, |ui| w11ui::chrome::contain(ui, |ui| self.previewer.pane_ui(ui, multi)));
        }

        // content pane: inset 12
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(ui.visuals().panel_fill)
                    .inner_margin(w11ui::tokens::margin_pane()),
            )
            .show(ui, |ui| self.content(ui, &mut out, &st));

        self.dialogs(&ctx);

        self.finish_rename(&ctx);
        self.pending.extend(out);
        for a in std::mem::take(&mut self.pending) {
            self.run(&ctx, a);
        }
        // ổ đĩa bấm ở menu trái hay ở This PC: chạy ngay, ở trang nào cũng vậy
        self.run_drive_req(&ctx);
        if let Some(loc) = self.nav_to.take() {
            self.navigate(loc);
            // vẽ ngay nơi mới: không thì phải đợi sự kiện chuột kế tiếp (trông như phải bấm hai lần)
            ctx.request_repaint();
        }

        let st = self.menu_state();
        if let Some(m) = &mut self.menu {
            m.set(crate::menu::build(&st));
        }
        w11ui::chrome::window_frame(ui);
        let title = tr!("app.title", loc = self.tab().loc.title());
        if title != self.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
        // Bộ gõ: báo chữ quanh con trỏ của ô đang focus (sau khi mọi TextEdit đã vẽ)
        if let Some(t) = &mut self.ti {
            t.update(&ctx, textinput::take_field(&ctx), false);
        }
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
    }
}

impl App {
    fn tabs_bar(&mut self, ui: &mut Ui, out: &mut Vec<Action>) {
        let ctx = ui.ctx().clone();
        // icon của tab = icon của nơi đó ở menu trái (This PC, Home, Music…, ổ đĩa, Thùng rác)
        let titles: Vec<(String, Option<String>, TabIcon)> = self
            .tabs
            .iter()
            .map(|t| {
                (
                    t.loc.title(),
                    t.loc.dir().map(|d| d.display().to_string()),
                    place_tab_icon(&t.loc, &self.drives),
                )
            })
            .collect();
        let events = w11ui::chrome::title_bar(ui, "titlebar", |ui| {
            let tabs: Vec<w11ui::tabs::Tab<'_>> = titles
                .iter()
                .map(|(title, tip, icon)| w11ui::tabs::Tab {
                    title,
                    tooltip: tip.as_deref(),
                    icon: icon.clone(),
                    modified: false,
                })
                .collect();
            w11ui::tabs::tab_strip_ex(ui, &tabs, self.active, 80.0, self.tabdrag.drop_x())
        });
        self.tabdrag.after_strip(&ctx, &events, self.dnd.is_some());
        let events = events.events;
        for ev in events {
            match ev {
                TabEvent::Select(i) => {
                    if i != self.active {
                        self.active = i;
                        self.rename = None;
                    }
                }
                TabEvent::Close(i) => {
                    if self.tabs.len() > 1 {
                        self.tabs.remove(i);
                        if self.active >= i && self.active > 0 {
                            self.active -= 1;
                        }
                    }
                }
                TabEvent::New => out.push(Action::NewTab),
                TabEvent::Move(from, to) => {
                    if from < self.tabs.len() && to < self.tabs.len() {
                        let active_id = self.tab().id;
                        let t = self.tabs.remove(from);
                        self.tabs.insert(to, t);
                        self.active = self
                            .tabs
                            .iter()
                            .position(|t| t.id == active_id)
                            .unwrap_or(0);
                    }
                }
                TabEvent::DragOut(i) => {
                    if let Some(id) = self.tabs.get(i).map(|t| t.id.to_string()) {
                        if let Some(o) = self.tabdrag.begin(&ctx, self.dnd.as_ref(), id) {
                            self.tab_outcome(&ctx, o);
                        }
                    }
                }
            }
        }
    }

    fn nav_bar(&mut self, ui: &mut Ui, out: &mut Vec<Action>) {
        let focus_search = std::mem::take(&mut self.focus_search);
        let mut nav: Option<Loc> = None;
        // Toolbar: 36 high, 8 left (the sidebar's inset) / 12 right; icon buttons 2 apart
        egui::Panel::top("nav")
            .exact_size(w11ui::tokens::TOOLBAR_H)
            .frame(
                egui::Frame::new()
                    .fill(ui.visuals().panel_fill)
                    .inner_margin(w11ui::tokens::margin_bar()),
            )
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = w11ui::tokens::SPACE_2;
                    let t = &self.tabs[self.active];
                    ui.add_enabled_ui(!t.back.is_empty(), |ui| {
                        if icons::button(
                            ui,
                            Icon::Back,
                            &format!("{} (Alt+←)", tr!("act.back")),
                            false,
                        )
                        .clicked()
                        {
                            out.push(Action::Back);
                        }
                    });
                    ui.add_enabled_ui(!t.fwd.is_empty(), |ui| {
                        if icons::button(
                            ui,
                            Icon::Forward,
                            &format!("{} (Alt+→)", tr!("act.forward")),
                            false,
                        )
                        .clicked()
                        {
                            out.push(Action::Forward);
                        }
                    });
                    ui.add_enabled_ui(t.loc.dir().is_some(), |ui| {
                        if icons::button(ui, Icon::Up, &format!("{} (Alt+↑)", tr!("act.up")), false)
                            .clicked()
                        {
                            out.push(Action::Up);
                        }
                    });
                    if icons::button(
                        ui,
                        Icon::Refresh,
                        &format!("{} (F5)", tr!("act.refresh")),
                        false,
                    )
                    .clicked()
                    {
                        out.push(Action::Refresh);
                    }

                    // 8 to the address, 8 between it and the search box (SearchBox 240)
                    ui.add_space(w11ui::tokens::SPACE_6);
                    ui.spacing_mut().item_spacing.x = w11ui::tokens::SPACE_8;
                    let search_w = 240.0;
                    let addr_w =
                        (ui.available_width() - search_w - w11ui::tokens::SPACE_8).max(160.0);
                    let t = &mut self.tabs[self.active];
                    let h = w11ui::tokens::CONTROL_H;
                    if let Some(text) = &mut t.address {
                        let resp = ui.add_sized([addr_w, h], |ui: &mut Ui| {
                            let o = TextEdit::singleline(text)
                                .id(Id::unique("address"))
                                .align(Align2::LEFT_CENTER)
                                .show(ui);
                            textinput::field(ui, &o, text);
                            o.response.response
                        });
                        if t.address_focus {
                            resp.request_focus();
                            t.address_focus = false;
                        }
                        if resp.lost_focus() {
                            if ui.input(|i| i.key_pressed(Key::Enter)) {
                                let p = fsutil::expand_tilde(text.trim());
                                if text.trim().is_empty() {
                                    nav = Some(Loc::ThisPc);
                                } else if p.is_dir() {
                                    nav = Some(Loc::Dir(p));
                                } else if p.exists() {
                                    let _ = w11ui::xdg::open_detached(&p);
                                } else {
                                    self.errors.push(tr!("err.not_found", path = p.display()));
                                }
                            }
                            t.address = None;
                        }
                    } else {
                        let frame = egui::Frame::new()
                            .fill(ui.visuals().extreme_bg_color)
                            .stroke(ui.visuals().widgets.inactive.bg_stroke)
                            .corner_radius(w11ui::tokens::radius_md())
                            .inner_margin(egui::Margin::symmetric(6, 0));
                        frame.show(ui, |ui| {
                            ui.set_width(addr_w - 14.0);
                            ui.set_height(h - 2.0);
                            ui.horizontal_centered(|ui| {
                                ui.spacing_mut().item_spacing.x = 0.0;
                                let crumbs = breadcrumbs(&t.loc);
                                let muted = ui.visuals().weak_text_color();
                                for (i, (label, loc)) in crumbs.iter().enumerate() {
                                    if i > 0 {
                                        // chevron 10 between the crumbs
                                        let (r, _) = ui
                                            .allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                                        icons::paint(
                                            ui.painter(),
                                            Rect::from_center_size(
                                                r.center(),
                                                vec2(
                                                    w11ui::tokens::ICON_XS,
                                                    w11ui::tokens::ICON_XS,
                                                ),
                                            ),
                                            Icon::ChevronRight,
                                            muted,
                                        );
                                    } else {
                                        let (r, _) = ui
                                            .allocate_exact_size(vec2(22.0, 16.0), Sense::hover());
                                        let ir =
                                            Rect::from_center_size(r.center(), vec2(16.0, 16.0));
                                        match loc {
                                            Loc::ThisPc => icons::place(ui, ir, Icon::Pc),
                                            Loc::Network => icons::place(ui, ir, Icon::Network),
                                            Loc::Dir(d) => match special_dir(d) {
                                                Some(i) => icons::place(ui, ir, i),
                                                None => icons::folder(ui, ir),
                                            },
                                        }
                                    }
                                    if ui
                                        .add(w11ui::button::subtle(label.as_str()).compact())
                                        .clicked()
                                    {
                                        nav = Some(loc.clone());
                                    }
                                }
                                let rest = ui.allocate_response(
                                    vec2(ui.available_width(), h - 4.0),
                                    Sense::click(),
                                );
                                if rest.clicked() {
                                    out.push(Action::FocusAddress);
                                }
                            });
                        });
                    }

                    let hint = tr!("place.search_in", name = t.loc.title());
                    let search = &mut t.search;
                    let resp = ui.add_sized([search_w, h], |ui: &mut Ui| {
                        // SearchBox: the search icon 14 at 8 from the left, the text from 28
                        let o = TextEdit::singleline(search)
                            .id(Id::unique("search"))
                            .hint_text(hint)
                            .margin(egui::Margin {
                                left: 28,
                                right: 8,
                                top: 0,
                                bottom: 0,
                            })
                            .align(Align2::LEFT_CENTER)
                            .show(ui);
                        textinput::field(ui, &o, search);
                        o.response.response
                    });
                    {
                        let r = Rect::from_min_size(
                            pos2(resp.rect.min.x + 8.0, resp.rect.center().y - 7.0),
                            vec2(w11ui::tokens::ICON_SM, w11ui::tokens::ICON_SM),
                        );
                        icons::paint(
                            ui.painter(),
                            r,
                            Icon::Search,
                            w11ui::tokens::colors(ui.visuals()).text_secondary,
                        );
                    }
                    if focus_search {
                        resp.request_focus();
                    }
                    if resp.changed() {
                        t.selected.clear();
                        t.cursor = None;
                    }
                });
            });
        if let Some(l) = nav {
            self.nav_to = Some(l);
        }
    }

    fn command_bar(&mut self, ui: &mut Ui, out: &mut Vec<Action>, st: &MenuState) {
        use Action::*;
        // Command bar: 36 high, the toolbar's insets; buttons 2 apart, groups split by 1 × 16
        egui::Panel::top("cmd")
            .exact_size(w11ui::tokens::TOOLBAR_H)
            .frame(
                egui::Frame::new()
                    .fill(ui.visuals().panel_fill)
                    .inner_margin(w11ui::tokens::margin_bar()),
            )
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = w11ui::tokens::SPACE_2;
                    let group_sep = |ui: &mut Ui| {
                        ui.add_space(w11ui::tokens::SPACE_4);
                        w11ui::tokens::vsep(ui);
                        ui.add_space(w11ui::tokens::SPACE_4);
                    };
                    ui.add_enabled_ui(st.in_dir, |ui| {
                        let r = icons::text_button(ui, Icon::Plus, &*tr!("act.new"), true);
                        egui::Popup::menu(&r).show(|ui| {
                            ctxmenu::begin(ui);
                            ui.set_min_width(200.0);
                            mii(
                                ui,
                                out,
                                Some(Icon::NewFolder),
                                &tr!("act.folder"),
                                "Ctrl+Shift+N",
                                NewFolder,
                                true,
                            );
                            mii(
                                ui,
                                out,
                                Some(Icon::Rename),
                                &tr!("act.text_document"),
                                "",
                                NewFile,
                                true,
                            );
                        });
                    });
                    group_sep(ui);
                    let sel = st.has_selection;
                    ui.add_enabled_ui(sel, |ui| {
                        if icons::button(
                            ui,
                            Icon::Cut,
                            &format!("{} (Ctrl+X)", tr!("act.cut")),
                            false,
                        )
                        .clicked()
                        {
                            out.push(Cut);
                        }
                        if icons::button(
                            ui,
                            Icon::Copy,
                            &format!("{} (Ctrl+C)", tr!("act.copy")),
                            false,
                        )
                        .clicked()
                        {
                            out.push(Copy);
                        }
                    });
                    ui.add_enabled_ui(st.can_paste && st.in_dir, |ui| {
                        if icons::button(
                            ui,
                            Icon::Paste,
                            &format!("{} (Ctrl+V)", tr!("act.paste")),
                            false,
                        )
                        .clicked()
                        {
                            out.push(Paste);
                        }
                    });
                    ui.add_enabled_ui(st.single_selection, |ui| {
                        if icons::button(
                            ui,
                            Icon::Rename,
                            &format!("{} (F2)", tr!("act.rename")),
                            false,
                        )
                        .clicked()
                        {
                            out.push(Rename);
                        }
                    });
                    ui.add_enabled_ui(sel, |ui| {
                        if icons::button(
                            ui,
                            Icon::Delete,
                            &format!("{} (Delete)", tr!("act.delete_short")),
                            false,
                        )
                        .clicked()
                        {
                            out.push(Delete);
                        }
                    });
                    group_sep(ui);
                    if st.in_trash {
                        if ui
                            .add_enabled_ui(!st.trash_empty, |ui| {
                                icons::text_button(ui, Icon::Trash, &tr!("act.empty_trash"), false)
                            })
                            .inner
                            .clicked()
                        {
                            out.push(EmptyTrash);
                        }
                        if ui
                            .add_enabled_ui(st.can_restore, |ui| {
                                icons::text_button(ui, Icon::Back, &tr!("act.restore"), false)
                            })
                            .inner
                            .clicked()
                        {
                            out.push(Restore);
                        }
                        group_sep(ui);
                    }
                    let r = icons::text_button(ui, Icon::Sort, &*tr!("act.sort"), true);
                    egui::Popup::menu(&r).show(|ui| {
                        ui.set_min_width(180.0);
                        sort_menu(ui, out, st);
                    });
                    let vi = match st.view {
                        ViewMode::Icons => Icon::ViewIcons,
                        ViewMode::Tree => Icon::ViewTree,
                        ViewMode::Details => Icon::ViewDetails,
                    };
                    let r = icons::text_button(ui, vi, &*tr!("act.view"), true);
                    egui::Popup::menu(&r).show(|ui| {
                        ctxmenu::begin(ui);
                        ui.set_min_width(200.0);
                        for (mode, icon, label, sc, a) in view_modes() {
                            if ctxmenu::check_icon(ui, st.view == mode, icon, &label, sc).clicked()
                            {
                                out.push(a);
                                ui.close();
                            }
                        }
                        ctxmenu::separator(ui);
                        if ctxmenu::check_icon(
                            ui,
                            st.preview,
                            Icon::PreviewPane,
                            &tr!("act.preview_pane"),
                            "Alt+P",
                        )
                        .clicked()
                        {
                            out.push(TogglePreview);
                            ui.close();
                        }
                        if ctxmenu::check_icon(
                            ui,
                            st.hidden,
                            Icon::Eye,
                            &tr!("act.hidden_items"),
                            "Ctrl+H",
                        )
                        .clicked()
                        {
                            out.push(ToggleHidden);
                            ui.close();
                        }
                    });
                    let r = icons::button(ui, Icon::More, &*tr!("act.more"), false);
                    egui::Popup::menu(&r).show(|ui| {
                        ctxmenu::begin(ui);
                        ui.set_min_width(230.0);
                        mii(
                            ui,
                            out,
                            Some(Icon::SelectAll),
                            &tr!("act.select_all"),
                            "Ctrl+A",
                            SelectAll,
                            true,
                        );
                        mii(
                            ui,
                            out,
                            Some(Icon::SelectNone),
                            &tr!("act.select_none"),
                            "Esc",
                            SelectNone,
                            sel,
                        );
                        mii(
                            ui,
                            out,
                            Some(Icon::InvertSelection),
                            &tr!("act.invert_selection"),
                            "Ctrl+I",
                            InvertSelection,
                            true,
                        );
                        ctxmenu::separator(ui);
                        mii(
                            ui,
                            out,
                            Some(Icon::Link),
                            &tr!("act.copy_path"),
                            "Ctrl+Shift+C",
                            CopyPath,
                            true,
                        );
                        mii(
                            ui,
                            out,
                            Some(Icon::Terminal),
                            &tr!("act.open_terminal"),
                            "Shift+F4",
                            OpenTerminal,
                            st.in_dir,
                        );
                        mii(
                            ui,
                            out,
                            Some(Icon::Info),
                            &tr!("act.properties"),
                            "Alt+Enter",
                            Properties,
                            true,
                        );
                        ctxmenu::separator(ui);
                        ctxmenu::submenu(ui, Some(Icon::Home), &tr!("act.open_to"), |ui| {
                            ctxmenu::begin(ui);
                            if ctxmenu::check_icon(
                                ui,
                                st.start_this_pc,
                                Icon::Pc,
                                &tr!("place.this_pc"),
                                "",
                            )
                            .clicked()
                            {
                                out.push(SetStartThisPc(true));
                                ui.close();
                            }
                            if ctxmenu::check_icon(
                                ui,
                                !st.start_this_pc,
                                Icon::Home,
                                &tr!("place.home"),
                                "",
                            )
                            .clicked()
                            {
                                out.push(SetStartThisPc(false));
                                ui.close();
                            }
                        });
                        ctxmenu::separator(ui);
                        mii(
                            ui,
                            out,
                            Some(Icon::Keyboard),
                            &tr!("act.shortcuts"),
                            "",
                            Shortcuts,
                            true,
                        );
                        mii(
                            ui,
                            out,
                            Some(Icon::Help),
                            &tr!("act.about"),
                            "",
                            About,
                            true,
                        );
                    });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icons::button(
                            ui,
                            Icon::PreviewPane,
                            &format!("{} (Alt+P)", tr!("act.preview_pane")),
                            st.preview,
                        )
                        .clicked()
                        {
                            out.push(TogglePreview);
                        }
                        ui.add_enabled_ui(sel, |ui| {
                            if icons::button(
                                ui,
                                Icon::Eye,
                                &format!("{} (Space)", tr!("act.quick_look")),
                                self.quicklook,
                            )
                            .clicked()
                            {
                                out.push(QuickLook);
                            }
                        });
                    });
                });
            });
    }

    fn status_bar(&mut self, ui: &mut Ui, out: &mut Vec<Action>) {
        let now = ui.input(|i| i.time);
        // StatusBar (shared): 32 high, 12 in, small text, groups 12 apart with a 1 × 16 line
        w11ui::chrome::status_bar(ui, "status", |ui| {
            let t = &self.tabs[self.active];
            if t.loc.dir().is_some() {
                let n = t.visible().len();
                ui.label(tr!("status.items", n = n));
                if !t.selected.is_empty() {
                    w11ui::tokens::vsep(ui);
                    let sz: u64 = t
                        .entries
                        .iter()
                        .filter(|e| t.selected.contains(&e.path) && !e.is_dir)
                        .map(|e| e.size)
                        .sum();
                    let mut s = tr!("status.selected", n = t.selected.len());
                    if sz > 0 {
                        s += &format!("  {}", fsutil::human_size(sz));
                    }
                    ui.label(s);
                }
            }
            if self.busy > 0 {
                w11ui::tokens::vsep(ui);
                ui.add(egui::Spinner::new().size(w11ui::tokens::ICON_SM));
                // the jobs that change files: title and how far (a click shows its window)
                let mut show = None;
                for j in &self.jobs {
                    let pct = j
                        .fraction()
                        .map(|f| format!(" {}%", (f * 100.0).floor() as u32))
                        .unwrap_or_default();
                    let r = ui.add(
                        egui::Label::new(format!("{}{pct}", j.title)).sense(egui::Sense::click()),
                    );
                    if let Some(f) = j.fraction() {
                        ui.add(egui::ProgressBar::new(f).desired_width(90.0).desired_height(4.0));
                    }
                    if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        show = Some(j.id);
                    }
                }
                if let Some(id) = show
                    && let Some(j) = self.jobs.iter_mut().find(|j| j.id == id)
                {
                    j.hidden = false;
                }
                if fsutil::stop_requested_all() {
                    ui.label(tr!("dialog.busy_stopping"));
                } else {
                    if self.jobs.is_empty() {
                        ui.label(tr!("status.working"));
                    }
                    if self.changing()
                        && ui
                            .add(w11ui::button::standard(tr!("status.stop")).compact())
                            .clicked()
                    {
                        fsutil::request_stop(true);
                    }
                }
            }
            if let Some((msg, at)) = &self.status {
                if now - at < 5.0 {
                    w11ui::tokens::vsep(ui);
                    ui.label(
                        RichText::new(msg)
                            .color(w11ui::tokens::colors(ui.visuals()).text_secondary),
                    );
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = w11ui::tokens::SPACE_2;
                if icons::status_button(
                    ui,
                    Icon::ViewIcons,
                    &format!("{} (Ctrl+2)", tr!("act.large_icons")),
                    self.tab().view == ViewMode::Icons,
                )
                .clicked()
                {
                    out.push(Action::ViewIcons);
                }
                if icons::status_button(
                    ui,
                    Icon::ViewTree,
                    &format!("{} (Ctrl+3)", tr!("act.tree")),
                    self.tab().view == ViewMode::Tree,
                )
                .clicked()
                {
                    out.push(Action::ViewTree);
                }
                if icons::status_button(
                    ui,
                    Icon::ViewDetails,
                    &format!("{} (Ctrl+1)", tr!("act.details")),
                    self.tab().view == ViewMode::Details,
                )
                .clicked()
                {
                    out.push(Action::ViewDetails);
                }
            });
        });
    }

    fn sidebar(&mut self, ui: &mut Ui) {
        let cur = self.tab().loc.clone();
        let go: std::cell::Cell<Option<Loc>> = std::cell::Cell::new(None);
        let drive_req_cell: std::cell::Cell<Option<DriveReq>> = std::cell::Cell::new(None);
        let place_req: std::cell::Cell<Option<PlaceReq>> = std::cell::Cell::new(None);
        let mut new_tab: Option<Loc> = None;
        let mut unpin: Option<PathBuf> = None;
        let mut side_open = self.side_pc_open;
        let mut net_open = self.side_net_open;
        egui::Panel::left("side")
            .resizable(true)
            .default_size(210.0)
            .size_range(150.0..=360.0)
            .frame(
                egui::Frame::new()
                    .fill(ui.visuals().panel_fill)
                    .inner_margin(egui::Margin::symmetric(w11ui::tokens::INSET_SIDEBAR, 0)),
            )
            .show(ui, |ui| {
                // chỉ người dùng đổi độ rộng: nội dung không đẩy menu trái rộng ra
                let ui = &mut w11ui::chrome::contained(ui);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add_space(6.0);
                        let drive_req = &drive_req_cell;
                        let row = |ui: &mut Ui,
                                   icon: Icon,
                                   label: &str,
                                   loc: Option<Loc>,
                                   indent: f32| {
                            let Some(loc) = loc else { return };
                            let resp =
                                icons::side_row(ui, icon, label, cur == loc, SIDE_TREE + indent);
                            resp.context_menu(|ui| place_menu(ui, &loc, &place_req));
                            if resp.clicked() {
                                go.set(Some(loc));
                            }
                        };
                        row(
                            ui,
                            Icon::Home,
                            &*tr!("place.home"),
                            dirs::home_dir().map(Loc::Dir),
                            0.0,
                        );
                        ui.separator();
                        row(
                            ui,
                            Icon::Desktop,
                            &*tr!("place.desktop"),
                            dirs::desktop_dir().map(Loc::Dir),
                            0.0,
                        );
                        row(
                            ui,
                            Icon::Downloads,
                            &*tr!("place.downloads"),
                            dirs::download_dir().map(Loc::Dir),
                            0.0,
                        );
                        row(
                            ui,
                            Icon::Documents,
                            &*tr!("place.documents"),
                            dirs::document_dir().map(Loc::Dir),
                            0.0,
                        );
                        row(
                            ui,
                            Icon::Pictures,
                            &*tr!("place.pictures"),
                            dirs::picture_dir().map(Loc::Dir),
                            0.0,
                        );
                        row(
                            ui,
                            Icon::Music,
                            &*tr!("place.music"),
                            dirs::audio_dir().map(Loc::Dir),
                            0.0,
                        );
                        row(
                            ui,
                            Icon::Videos,
                            &*tr!("place.videos"),
                            dirs::video_dir().map(Loc::Dir),
                            0.0,
                        );
                        // Thư mục đã ghim: kéo lên/xuống để đổi thứ tự, chuột phải để bỏ ghim
                        let pins: Vec<PathBuf> = crate::pins::list()
                            .into_iter()
                            .filter(|p| special_dir(p).is_none())
                            .collect();
                        let mut drag_to = None;
                        for (i, p) in pins.iter().enumerate() {
                            let name = p
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| p.display().to_string());
                            let loc = Loc::Dir(p.clone());
                            let exists = p.is_dir();
                            let resp = icons::side_row_custom(
                                ui,
                                &name,
                                cur == loc,
                                SIDE_TREE,
                                true,
                                |ui, r| match special_dir(p) {
                                    Some(ic) => icons::place(ui, r, ic),
                                    None => icons::folder(ui, r),
                                },
                            );
                            let resp = resp.on_hover_text(p.display().to_string());
                            if resp.clicked() && exists {
                                go.set(Some(loc.clone()));
                            }
                            if resp.dragged() {
                                if let Some(y) = ui.ctx().pointer_interact_pos().map(|p| p.y) {
                                    let row_h = resp.rect.height();
                                    let first_top = resp.rect.top() - i as f32 * row_h;
                                    let to = (((y - first_top) / row_h).floor().max(0.0) as usize)
                                        .min(pins.len() - 1);
                                    if to != i {
                                        drag_to = Some((i, to));
                                    }
                                }
                            }
                            resp.context_menu(|ui| {
                                ctxmenu::begin(ui);
                                if ctxmenu::item(
                                    ui,
                                    Some(Icon::NewTab),
                                    &tr!("act.open_new_tab"),
                                    "",
                                    true,
                                )
                                .clicked()
                                {
                                    new_tab = Some(loc.clone());
                                    ui.close();
                                }
                                if ctxmenu::item(ui, Some(Icon::Pin), &tr!("act.unpin"), "", true)
                                    .clicked()
                                {
                                    unpin = Some(p.clone());
                                    ui.close();
                                }
                            });
                        }
                        if let Some((a, b)) = drag_to {
                            crate::pins::move_to(&pins[a], &pins[b]);
                        }
                        ui.separator();
                        // This PC và Mạng là nhánh cây: bấm mũi tên (hoặc nhấp đúp) để bung ra
                        // các ổ đĩa / các chỗ mạng
                        let tree = |ui: &mut Ui,
                                    icon: Icon,
                                    label: &str,
                                    loc: Loc,
                                    open_flag: &mut bool,
                                    net: bool| {
                            let head = icons::side_row(ui, icon, label, cur == loc, SIDE_TREE);
                            head.context_menu(|ui| place_menu(ui, &loc, &place_req));
                            let cr = Rect::from_center_size(
                                pos2(head.rect.min.x + 15.0, head.rect.center().y),
                                vec2(16.0, head.rect.height()),
                            );
                            let chev = ui.interact(cr, head.id.with("chev"), Sense::click());
                            let open = ui.ctx().animate_bool(chev.id, *open_flag);
                            if ui.is_rect_visible(cr) {
                                let col = if chev.hovered() {
                                    ui.visuals().strong_text_color()
                                } else {
                                    ui.visuals().weak_text_color()
                                };
                                let ar = Rect::from_center_size(cr.center(), vec2(10.0, 10.0));
                                let icon = if open > 0.5 {
                                    Icon::ChevronDown
                                } else {
                                    Icon::ChevronRight
                                };
                                icons::paint(ui.painter(), ar, icon, col);
                            }
                            if chev.clicked() || head.double_clicked() {
                                *open_flag = !*open_flag;
                            } else if head.clicked() {
                                go.set(Some(loc.clone()));
                            }
                            if !*open_flag {
                                return;
                            }
                            for d in self.drives.iter().filter(|d| d.net.is_some() == net) {
                                let sel = d.mounted && cur == Loc::Dir(d.mount.clone());
                                let resp = icons::side_row_custom(
                                    ui,
                                    &d.label,
                                    sel,
                                    SIDE_TREE + 16.0,
                                    false,
                                    |ui, r| drive_icon(ui, r, d),
                                );
                                let resp = resp.on_hover_text(drive_tip(d));
                                if resp.clicked() {
                                    drive_req.set(Some(DriveReq::Open {
                                        dev: d.device.clone(),
                                        new_tab: false,
                                    }));
                                }
                                resp.context_menu(|ui| drive_menu(ui, d, drive_req));
                            }
                        };
                        let pc = tr!("place.this_pc");
                        tree(ui, Icon::Pc, &pc, Loc::ThisPc, &mut side_open, false);
                        let net = tr!("place.network");
                        tree(ui, Icon::Network, &net, Loc::Network, &mut net_open, true);
                        ui.separator();
                        row(
                            ui,
                            Icon::Trash,
                            &*tr!("place.trash"),
                            Some(Loc::Dir(fsutil::trash_dir())),
                            0.0,
                        );
                    });
            });
        if side_open != self.side_pc_open {
            self.side_pc_open = side_open;
            save_side_open(CONFIG_SIDE_PC, side_open);
        }
        if net_open != self.side_net_open {
            self.side_net_open = net_open;
            save_side_open(CONFIG_SIDE_NET, net_open);
        }
        if let Some(l) = go.into_inner() {
            self.nav_to = Some(l);
        }
        if let Some(r) = drive_req_cell.into_inner() {
            self.drive_req = Some(r);
        }
        if let Some(r) = place_req.into_inner() {
            self.run_place_req(ui.ctx(), r);
        }
        if let Some(p) = unpin {
            crate::pins::unpin(&[p]);
        }
        if let Some(l) = new_tab {
            let mut t = Tab::new(l);
            t.load();
            self.tabs.insert(self.active + 1, t);
            self.active += 1;
        }
    }

    fn content(&mut self, ui: &mut Ui, out: &mut Vec<Action>, st: &MenuState) {
        self.drop_targets.clear();
        self.item_rects.clear();
        let loc = self.tab().loc.clone();
        if loc == Loc::ThisPc {
            self.this_pc(ui);
            return;
        }
        if loc == Loc::Network {
            self.network(ui);
            return;
        }
        // EmptyState (error): icon 32 danger, 40 from the top, title 15 bold, line text_secondary
        if let Some(e) = &self.tab().error {
            empty_state(
                ui,
                Icon::Info,
                true,
                &tr!("status.open_failed_dir"),
                Some(e),
            );
            return;
        }
        // Vùng nền: bấm để bỏ chọn, chuột phải để mở menu nền. Tạo trước để các dòng nằm trên.
        // Kéo trên vùng trống: khung chọn (bôi đen) nhiều mục, như Windows.
        let area = ui.max_rect();
        let bg = ui.interact(area, Id::unique("content_bg"), Sense::click_and_drag());
        let vis = self.tab().visible();
        let mut evs = vec![];
        if vis.is_empty() {
            if self.tab().search.is_empty() {
                empty_state(
                    ui,
                    Icon::NewFolder,
                    false,
                    &tr!("status.empty_folder"),
                    None,
                );
            } else {
                empty_state(ui, Icon::Search, false, &tr!("status.no_match"), None);
            }
        } else {
            let view = self.tab().view;
            match view {
                ViewMode::Details | ViewMode::Tree => self.details(ui, &vis, &mut evs, out),
                ViewMode::Icons => self.icon_grid(ui, &vis, &mut evs, out),
            }
        }
        if bg.clicked() && evs.is_empty() {
            self.tab_mut().selected.clear();
        }
        self.marquee_select(ui, &bg, area);
        if let Some(p) = self.toggle_expand.take() {
            let t = self.tab_mut();
            if !t.expanded.remove(&p) {
                // thu gọn cha thì thu gọn luôn các con bên trong
                t.expanded.insert(p);
            } else {
                t.expanded.retain(|q| !q.starts_with(&p));
            }
            self.reload_tab(self.active);
        }
        let dir = self.tabs[self.active].loc.dir().map(Path::to_path_buf);
        let (sm, ow) = (&self.services, &mut self.open_with);
        bg.context_menu(|ui| bg_menu(ui, out, st, sm, dir.as_deref(), ow));
        self.apply_row_events(evs);
    }

    /// Khung chọn khi kéo chuột trên vùng trống: chọn mọi mục chạm vào khung (giữ Ctrl/Shift
    /// để thêm vào những mục đã chọn).
    fn marquee_select(&mut self, ui: &Ui, bg: &egui::Response, area: Rect) {
        if bg.drag_started_by(egui::PointerButton::Primary) {
            let start = ui.input(|i| i.pointer.press_origin()).unwrap_or_default();
            let m = ui.input(|i| i.modifiers);
            let base = if m.command || m.shift {
                self.tab().selected.clone()
            } else {
                HashSet::new()
            };
            self.marquee = Some((start, base));
            self.rename = None;
        }
        let Some((start, base)) = &self.marquee else {
            return;
        };
        if !bg.dragged() {
            self.marquee = None;
            return;
        }
        let Some(now) = ui.input(|i| i.pointer.interact_pos()) else {
            return;
        };
        let r = Rect::from_two_pos(*start, now).intersect(area);
        let hit: Vec<usize> = self
            .item_rects
            .iter()
            .filter(|(ir, _)| ir.intersects(r))
            .map(|(_, p)| *p)
            .collect();
        let mut sel = base.clone();
        let t = self.tab_mut();
        let vis = t.visible();
        for &p in &hit {
            if let Some(&i) = vis.get(p) {
                sel.insert(t.entries[i].path.clone());
            }
        }
        if let Some(&last) = hit.last() {
            t.cursor = Some(last);
            t.anchor = hit.first().copied();
        }
        t.selected = sel;
        let accent = ui.visuals().selection.stroke.color;
        let p = ui.painter().with_clip_rect(area);
        p.rect_filled(r, 2.0, accent.gamma_multiply(0.18));
        p.rect_stroke(r, 2.0, Stroke::new(1.0, accent), egui::StrokeKind::Inside);
    }

    fn details(&mut self, ui: &mut Ui, vis: &[usize], evs: &mut Vec<RowEv>, out: &mut Vec<Action>) {
        let t = &self.tabs[self.active];
        let rename = &mut self.rename;
        let (db, sm, ow) = (&self.apps, &self.services, &mut self.open_with);
        let (targets, hover) = (&mut self.drop_targets, self.dnd_hover);
        let rects = &mut self.item_rects;
        let (sort, desc) = (t.sort, t.desc);
        let tree = t.view == ViewMode::Tree;
        let toggle = &mut self.toggle_expand;
        let scroll_to = t.scroll_to;
        // Cửa sổ hẹp: ẩn bớt cột (Kiểu trước, rồi Ngày sửa) để Tên và Kích thước luôn đọc được
        let avail = ui.available_width();
        let show_type = avail >= 600.0;
        let show_date = avail >= 430.0;
        let keys: Vec<SortKey> = [
            SortKey::Name,
            SortKey::Modified,
            SortKey::Type,
            SortKey::Size,
        ]
        .into_iter()
        .filter(|k| match k {
            SortKey::Modified => show_date,
            SortKey::Type => show_type,
            _ => true,
        })
        .collect();
        // Nền hover / chọn: một khối bo góc cho cả hàng (lùi INSET_ROW, như Windows 11), không
        // phải ô vuông theo từng cột của TableBuilder. Giữ chỗ trước bảng để vẽ dưới chữ.
        let bg_idx = ui.painter().add(egui::Shape::Noop);
        let bg_painter = ui.painter().clone();
        let mut row_bgs: Vec<(Rect, bool)> = vec![];
        let mut body_clip = Rect::NOTHING;
        let mut table = TableBuilder::new(ui)
            .id_salt(("details", show_date, show_type))
            .striped(false)
            .resizable(true)
            .sense(Sense::click_and_drag())
            .cell_layout(Layout::left_to_right(Align::Center))
            .auto_shrink([false, false])
            // Cột Tên luôn lấp phần còn lại (co giãn theo cửa sổ); các cột kia giữ độ rộng người dùng kéo
            .column(
                Column::remainder()
                    .at_least(160.0)
                    .clip(true)
                    .resizable(false),
            );
        if show_date {
            table = table.column(
                Column::initial(150.0)
                    .at_least(80.0)
                    .clip(true)
                    .resizable(true),
            );
        }
        if show_type {
            table = table.column(
                Column::initial(150.0)
                    .at_least(80.0)
                    .clip(true)
                    .resizable(true),
            );
        }
        table = table.column(
            Column::initial(90.0)
                .at_least(60.0)
                .clip(true)
                .resizable(true),
        );
        if let Some(r) = scroll_to {
            table = table.scroll_to_row(r, None);
        }
        table
            // Table: header 28 (as high as a row), small 12 text_secondary; the whole cell sorts
            // (only the text was too small to hit); the sorted column has a chevron 10
            .header(28.0, |mut h| {
                for &k in &keys {
                    h.col(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        // chữ "Tên" thẳng hàng với icon của các hàng
                        let pad = if k == SortKey::Name {
                            w11ui::tokens::SPACE_8 + 4.0
                        } else {
                            4.0
                        };
                        let c = w11ui::tokens::colors(ui.visuals());
                        let font = FontId::proportional(w11ui::tokens::TEXT_SMALL);
                        let g = ui
                            .painter()
                            .layout_no_wrap(k.label(), font, c.text_secondary);
                        let (r, resp) = ui.allocate_exact_size(
                            vec2(ui.available_width(), 28.0),
                            Sense::click(),
                        );
                        if let Some(f) = icons::subtle_fill(ui, &resp, false) {
                            ui.painter().rect_filled(
                                r.shrink2(vec2(1.0, 2.0)),
                                w11ui::tokens::RADIUS_SM,
                                f,
                            );
                        }
                        let ty = r.center().y - g.size().y / 2.0;
                        let gw = g.size().x;
                        ui.painter()
                            .galley(pos2(r.min.x + pad, ty), g, c.text_secondary);
                        if sort == k {
                            let cr = Rect::from_center_size(
                                pos2(r.min.x + pad + gw + 6.0 + 5.0, r.center().y),
                                vec2(w11ui::tokens::ICON_XS, w11ui::tokens::ICON_XS),
                            );
                            let icon = if desc {
                                Icon::ChevronDown
                            } else {
                                Icon::ChevronRight
                            };
                            if desc {
                                icons::paint(ui.painter(), cr, icon, c.text_secondary);
                            } else {
                                // up: the down chevron turned over
                                let m = |x: f32, y: f32| {
                                    pos2(cr.min.x + x * cr.width(), cr.min.y + y * cr.height())
                                };
                                ui.painter().line(
                                    vec![m(0.2, 0.64), m(0.5, 0.34), m(0.8, 0.64)],
                                    Stroke::new(
                                        w11ui::tokens::icon_stroke(cr.width()),
                                        c.text_secondary,
                                    ),
                                );
                            }
                        }
                        if resp.clicked() {
                            out.push(Action::SortBy(k));
                        }
                    });
                }
            })
            .body(|body| {
                body.rows(28.0, vis.len(), |mut row| {
                    let pos = row.index();
                    let e = &t.entries[vis[pos]];
                    let selected = t.selected.contains(&e.path);
                    // TableBuilder không tô nền: nền bo góc vẽ riêng ở dưới (row_bgs)
                    row.set_hovered(false);
                    row.col(|ui| {
                        body_clip = body_clip.union(ui.clip_rect());
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.add_space(w11ui::tokens::INSET_ROW + w11ui::tokens::SPACE_8);
                        if tree {
                            ui.add_space(e.depth as f32 * w11ui::tokens::INDENT_TREE);
                            let (r, resp) = ui.allocate_exact_size(
                                vec2(w11ui::tokens::ICON_XS, 20.0),
                                if e.is_dir {
                                    Sense::click()
                                } else {
                                    Sense::hover()
                                },
                            );
                            if e.is_dir {
                                let open = t.expanded.contains(&e.path);
                                let col = if resp.hovered() {
                                    ui.visuals().strong_text_color()
                                } else {
                                    ui.visuals().weak_text_color()
                                };
                                let cr = Rect::from_center_size(
                                    r.center(),
                                    vec2(w11ui::tokens::ICON_XS, w11ui::tokens::ICON_XS),
                                );
                                let chev = if open {
                                    Icon::ChevronDown
                                } else {
                                    Icon::ChevronRight
                                };
                                icons::paint(ui.painter(), cr, chev, col);
                                if resp.clicked() {
                                    *toggle = Some(e.path.clone());
                                }
                            }
                            ui.add_space(w11ui::tokens::SPACE_6 - ui.spacing().item_spacing.x);
                        }
                        let (r, _) = ui.allocate_exact_size(
                            vec2(w11ui::tokens::ICON_MD, w11ui::tokens::ICON_MD),
                            Sense::hover(),
                        );
                        entry_icon(ui, r, e);
                        if e.is_symlink {
                            ui.painter().text(
                                r.left_bottom(),
                                Align2::LEFT_BOTTOM,
                                "↗",
                                FontId::proportional(w11ui::tokens::ICON_XS),
                                ui.visuals().text_color(),
                            );
                        }
                        ui.add_space(w11ui::tokens::SPACE_8 - ui.spacing().item_spacing.x);
                        if let Some(rn) = rename.as_mut().filter(|rn| rn.path == e.path) {
                            rename_field(ui, rn, f32::INFINITY);
                        } else {
                            // content selection: accent_tint behind, the text stays text_strong / text_primary
                            let c = w11ui::tokens::colors(ui.visuals());
                            let txt = RichText::new(&e.name).color(if e.hidden {
                                c.text_secondary
                            } else if selected {
                                c.text_strong
                            } else {
                                c.text_primary
                            });
                            ui.add(egui::Label::new(txt).selectable(false).truncate());
                        }
                    });
                    if show_date {
                        row.col(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.add_space(w11ui::tokens::SPACE_4);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(fsutil::fmt_time(e.modified))
                                        .color(w11ui::tokens::colors(ui.visuals()).text_secondary),
                                )
                                .selectable(false)
                                .truncate(),
                            );
                        });
                    }
                    if show_type {
                        row.col(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.add_space(w11ui::tokens::SPACE_4);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(fsutil::type_label(e))
                                        .color(w11ui::tokens::colors(ui.visuals()).text_secondary),
                                )
                                .selectable(false)
                                .truncate(),
                            );
                        });
                    }
                    row.col(|ui| {
                        if !e.is_dir {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 0.0;
                                ui.add_space(w11ui::tokens::INSET_ROW + w11ui::tokens::SPACE_8);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(fsutil::human_size(e.size)).color(
                                            w11ui::tokens::colors(ui.visuals()).text_secondary,
                                        ),
                                    )
                                    .selectable(false),
                                );
                            });
                        }
                    });
                    let resp = row.response();
                    rects.push((resp.rect, pos));
                    if selected || resp.hovered() {
                        row_bgs.push((resp.rect, selected));
                    }
                    if e.is_dir {
                        targets.push((resp.rect, e.path.clone()));
                        if hover.is_some_and(|h| resp.rect.contains(h)) {
                            resp.ctx.debug_painter().rect_stroke(
                                w11ui::tokens::row_fill_rect(resp.rect),
                                w11ui::tokens::RADIUS_MD,
                                Stroke::new(
                                    2.0,
                                    resp.ctx.global_style().visuals.selection.stroke.color,
                                ),
                                egui::StrokeKind::Inside,
                            );
                        }
                    }
                    handle_item_response(&resp, pos, evs);
                    resp.context_menu(|ui| {
                        let paths = if t.selected.contains(&e.path) {
                            t.selected_paths()
                        } else {
                            vec![e.path.clone()]
                        };
                        item_menu(ui, out, paths.len() <= 1, e.is_dir, db, sm, &paths, ow)
                    });
                });
            });
        // content selection: accent_tint; hover: subtle_hover; radius 6, inset 4 × 1
        let c = w11ui::tokens::colors(ui.visuals());
        let shapes = row_bgs
            .into_iter()
            .map(|(r, sel)| {
                let fill = if sel { c.accent_tint } else { c.subtle_hover };
                egui::Shape::rect_filled(
                    w11ui::tokens::row_fill_rect(r),
                    w11ui::tokens::RADIUS_MD,
                    fill,
                )
            })
            .collect();
        // chỉ trong vùng thân bảng (cuộn xuống dưới tiêu đề cột thì không đè lên tiêu đề)
        let clip = Rect::from_x_y_ranges(bg_painter.clip_rect().x_range(), body_clip.y_range());
        bg_painter
            .with_clip_rect(clip)
            .set(bg_idx, egui::Shape::Vec(shapes));
        self.tabs[self.active].scroll_to = None;
    }

    fn icon_grid(
        &mut self,
        ui: &mut Ui,
        vis: &[usize],
        evs: &mut Vec<RowEv>,
        out: &mut Vec<Action>,
    ) {
        let t = &self.tabs[self.active];
        let rename = &mut self.rename;
        let (db, sm, ow) = (&self.apps, &self.services, &mut self.open_with);
        let (targets, hover) = (&mut self.drop_targets, self.dnd_hover);
        let rects = &mut self.item_rects;
        let tile = vec2(108.0, 118.0);
        let gap = 6.0;
        let cols = (((ui.available_width() + gap) / (tile.x + gap)).floor() as usize).max(1);
        self.icon_cols = cols;
        let scroll_to = t.scroll_to;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(gap, gap);
                for (r, chunk) in vis.chunks(cols).enumerate() {
                    ui.horizontal(|ui| {
                        for (c, &idx) in chunk.iter().enumerate() {
                            let pos = r * cols + c;
                            let e = &t.entries[idx];
                            let (rect, resp) =
                                ui.allocate_exact_size(tile, Sense::click_and_drag());
                            if scroll_to == Some(pos) {
                                ui.scroll_to_rect(rect, None);
                            }
                            rects.push((rect, pos));
                            if ui.is_rect_visible(rect) {
                                let selected = t.selected.contains(&e.path);
                                let p = ui.painter();
                                // content selection: accent_tint; hover: subtle_hover (radius 6)
                                let c = w11ui::tokens::colors(ui.visuals());
                                if selected {
                                    p.rect_filled(rect, w11ui::tokens::RADIUS_MD, c.accent_tint);
                                } else if resp.hovered() {
                                    p.rect_filled(rect, w11ui::tokens::RADIUS_MD, c.subtle_hover);
                                }
                                let icon_rect = Rect::from_center_size(
                                    pos2(rect.center().x, rect.min.y + 42.0),
                                    vec2(64.0, 64.0),
                                );
                                let thumb = (e.kind == Kind::Image && e.size < 40 * 1024 * 1024)
                                    || e.kind == Kind::Video;
                                // thumbnail đúng tỉ lệ ảnh (w11ui); chưa có thì hiện icon loại file
                                // (như Dolphin) chứ không hiện vòng xoay
                                if thumb {
                                    icons::thumbnail(
                                        ui,
                                        icon_rect,
                                        &format!("file://{}", e.path.display()),
                                        e.kind == Kind::Video,
                                        3,
                                        |ui| entry_icon(ui, icon_rect, e),
                                    );
                                } else {
                                    entry_icon(ui, icon_rect, e);
                                }
                                let name_rect = Rect::from_min_max(
                                    pos2(rect.min.x + 4.0, rect.min.y + 78.0),
                                    pos2(rect.max.x - 4.0, rect.max.y - 2.0),
                                );
                                if let Some(rn) = rename.as_mut().filter(|rn| rn.path == e.path) {
                                    let mut child =
                                        ui.new_child(egui::UiBuilder::new().max_rect(name_rect));
                                    rename_field(&mut child, rn, name_rect.width());
                                } else {
                                    let mut job = egui::text::LayoutJob::simple(
                                        e.name.clone(),
                                        FontId::proportional(w11ui::tokens::TEXT_SMALL),
                                        if e.hidden {
                                            ui.visuals().weak_text_color()
                                        } else {
                                            ui.visuals().text_color()
                                        },
                                        name_rect.width(),
                                    );
                                    job.wrap.max_rows = 2;
                                    job.wrap.break_anywhere = true;
                                    job.halign = Align::Center;
                                    let galley = ui.painter().layout_job(job);
                                    ui.painter().galley(
                                        pos2(name_rect.center().x, name_rect.min.y),
                                        galley,
                                        ui.visuals().text_color(),
                                    );
                                }
                            }
                            if e.is_dir {
                                targets.push((rect, e.path.clone()));
                                if hover.is_some_and(|h| rect.contains(h)) {
                                    ui.painter().rect_stroke(
                                        rect,
                                        w11ui::tokens::RADIUS_MD,
                                        Stroke::new(2.0, ui.visuals().selection.stroke.color),
                                        egui::StrokeKind::Inside,
                                    );
                                }
                            }
                            let resp = resp.on_hover_text_at_pointer(&e.name);
                            handle_item_response(&resp, pos, evs);
                            resp.context_menu(|ui| {
                                let paths = if t.selected.contains(&e.path) {
                                    t.selected_paths()
                                } else {
                                    vec![e.path.clone()]
                                };
                                item_menu(ui, out, paths.len() <= 1, e.is_dir, db, sm, &paths, ow)
                            });
                        }
                    });
                }
            });
        self.tabs[self.active].scroll_to = None;
    }

    fn this_pc(&mut self, ui: &mut Ui) {
        let mut go = None;
        let preq: std::cell::Cell<Option<PlaceReq>> = std::cell::Cell::new(None);
        // nền: chuột phải mở menu của This PC (tạo trước để các ô nằm trên)
        let bg = ui.interact(ui.max_rect(), Id::unique("this_pc_bg"), Sense::click());
        bg.context_menu(|ui| place_menu(ui, &Loc::ThisPc, &preq));
        let mut sel = self.pc_sel.clone();
        if bg.clicked() || bg.secondary_clicked() {
            sel = None;
        }
        // content selection: accent_tint; hover: subtle_hover (radius 6)
        let tile_bg = |ui: &Ui, rect: Rect, selected: bool, hovered: bool| {
            let c = w11ui::tokens::colors(ui.visuals());
            if selected {
                ui.painter()
                    .rect_filled(rect, w11ui::tokens::RADIUS_MD, c.accent_tint);
            } else if hovered {
                ui.painter()
                    .rect_filled(rect, w11ui::tokens::RADIUS_MD, c.subtle_hover);
            }
        };
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // section titles: body bold, at the pane inset (12), 8 below
                ui.label(
                    RichText::new(tr!("place.folders"))
                        .strong()
                        .size(w11ui::tokens::TEXT_BODY),
                );
                ui.add_space(w11ui::tokens::SPACE_8 - ui.spacing().item_spacing.y);
                let folders = [
                    (Icon::Desktop, &*tr!("place.desktop"), dirs::desktop_dir()),
                    (
                        Icon::Downloads,
                        &*tr!("place.downloads"),
                        dirs::download_dir(),
                    ),
                    (
                        Icon::Documents,
                        &*tr!("place.documents"),
                        dirs::document_dir(),
                    ),
                    (Icon::Pictures, &*tr!("place.pictures"), dirs::picture_dir()),
                    (Icon::Music, &*tr!("place.music"), dirs::audio_dir()),
                    (Icon::Videos, &*tr!("place.videos"), dirs::video_dir()),
                ];
                ui.horizontal_wrapped(|ui| {
                    for (icon, name, p) in folders {
                        let Some(p) = p else { continue };
                        let (rect, resp) =
                            ui.allocate_exact_size(vec2(240.0, 84.0), Sense::click());
                        let key = format!("dir:{}", p.display());
                        tile_bg(ui, rect, sel.as_ref() == Some(&key), resp.hovered());
                        // Windows 11 place icon, as in the sidebar and the file dialog's This PC
                        let fr = Rect::from_center_size(
                            pos2(rect.min.x + 42.0, rect.center().y),
                            vec2(48.0, 48.0),
                        );
                        icons::place(ui, fr, icon);
                        // chỉ tên; đường dẫn để ở tooltip cho đỡ rối
                        ui.painter().text(
                            pos2(rect.min.x + 84.0, rect.center().y),
                            Align2::LEFT_CENTER,
                            name,
                            egui::TextStyle::Body.resolve(ui.style()),
                            ui.visuals().text_color(),
                        );
                        let resp = resp.on_hover_text(p.display().to_string());
                        let loc = Loc::Dir(p);
                        resp.context_menu(|ui| place_menu(ui, &loc, &preq));
                        // như trong thư mục: bấm một lần chọn, bấm đúp mới mở
                        if resp.clicked() || resp.secondary_clicked() {
                            sel = Some(key);
                        }
                        if resp.double_clicked() {
                            go = Some(loc);
                        }
                    }
                });
                ui.add_space(w11ui::tokens::SPACE_24);
                ui.label(
                    RichText::new(tr!("place.devices"))
                        .strong()
                        .size(w11ui::tokens::TEXT_BODY),
                );
                ui.add_space(w11ui::tokens::SPACE_8 - ui.spacing().item_spacing.y);
                let req = std::cell::Cell::new(None);
                ui.horizontal_wrapped(|ui| {
                    for d in self.drives.iter().filter(|d| d.net.is_none()) {
                        let (rect, resp) =
                            ui.allocate_exact_size(vec2(320.0, 84.0), Sense::click());
                        let key = format!("dev:{}", d.device);
                        tile_bg(ui, rect, sel.as_ref() == Some(&key), resp.hovered());
                        if resp.clicked() || resp.secondary_clicked() {
                            sel = Some(key);
                        }
                        let ir = Rect::from_center_size(
                            pos2(rect.min.x + 40.0, rect.center().y),
                            vec2(60.0, 60.0),
                        );
                        drive_icon(ui, ir, d);
                        let x = rect.min.x + 80.0;
                        // Chi tiết kỹ thuật (thiết bị, định dạng, điểm mount) chỉ ở tooltip
                        let tip = if d.phone.is_some() {
                            format!("{} · USB", d.fstype)
                        } else if d.mounted {
                            format!("{}\n{} · {}", d.mount.display(), d.fstype, d.device)
                        } else {
                            format!("{} · {}", d.fstype, d.device)
                        };
                        let resp = resp.on_hover_text(tip);
                        // ổ chưa mount, tên đã có dung lượng ("203 GB Volume"): chỉ một dòng tên
                        let show_size = !d.mounted
                            && d.total > 0
                            && !d.label.contains(&fsutil::human_size(d.total));
                        let ty = if d.mounted {
                            rect.min.y + 20.0
                        } else if show_size {
                            rect.center().y - 9.0
                        } else {
                            rect.center().y
                        };
                        ui.painter().text(
                            pos2(x, ty),
                            Align2::LEFT_CENTER,
                            &d.label,
                            egui::TextStyle::Body.resolve(ui.style()),
                            ui.visuals().text_color(),
                        );
                        resp.context_menu(|ui| drive_menu(ui, d, &req));
                        if !d.mounted {
                            // Chưa mount: không có dung lượng trống, bấm để mount
                            if show_size {
                                ui.painter().text(
                                    pos2(x, rect.center().y + 10.0),
                                    Align2::LEFT_CENTER,
                                    fsutil::human_size(d.total),
                                    egui::TextStyle::Small.resolve(ui.style()),
                                    ui.visuals().weak_text_color(),
                                );
                            }
                            if resp.double_clicked() {
                                req.set(Some(DriveReq::Open {
                                    dev: d.device.clone(),
                                    new_tab: false,
                                }));
                            }
                            continue;
                        }
                        let used = if d.total > 0 {
                            1.0 - d.free as f32 / d.total as f32
                        } else {
                            0.0
                        };
                        let bar = Rect::from_min_size(
                            pos2(x, rect.min.y + 36.0),
                            vec2(rect.max.x - x - 12.0, 8.0),
                        );
                        let c = w11ui::tokens::colors(ui.visuals());
                        ui.painter().rect_filled(bar, 3.0, c.fill_control_pressed);
                        let fill = if used > 0.9 { c.danger } else { c.accent };
                        ui.painter().rect_filled(
                            Rect::from_min_size(bar.min, vec2(bar.width() * used, bar.height())),
                            3.0,
                            fill,
                        );
                        ui.painter().text(
                            pos2(x, rect.min.y + 60.0),
                            Align2::LEFT_CENTER,
                            tr!(
                                "place.drive_info",
                                free = fsutil::human_size(d.free),
                                total = fsutil::human_size(d.total)
                            ),
                            egui::TextStyle::Small.resolve(ui.style()),
                            ui.visuals().weak_text_color(),
                        );
                        if resp.double_clicked() {
                            go = Some(Loc::Dir(d.mount.clone()));
                        }
                    }
                });
                if let Some(r) = req.into_inner() {
                    self.drive_req = Some(r);
                }
            });
        if go.is_some() {
            sel = None;
        }
        self.pc_sel = sel;
        if let Some(l) = go {
            self.nav_to = Some(l);
        }
        if let Some(r) = preq.into_inner() {
            self.run_place_req(ui.ctx(), r);
        }
    }

    /// Trang Mạng: các chỗ mạng đang kết nối và đã lưu (mờ, bấm đúp để kết nối lại)
    fn network(&mut self, ui: &mut Ui) {
        let preq: std::cell::Cell<Option<PlaceReq>> = std::cell::Cell::new(None);
        let bg = ui.interact(ui.max_rect(), Id::unique("network_bg"), Sense::click());
        bg.context_menu(|ui| place_menu(ui, &Loc::Network, &preq));
        let mut sel = self.pc_sel.clone();
        if bg.clicked() || bg.secondary_clicked() {
            sel = None;
        }
        let tile_bg = |ui: &Ui, rect: Rect, selected: bool, hovered: bool| {
            let c = w11ui::tokens::colors(ui.visuals());
            if selected {
                ui.painter()
                    .rect_filled(rect, w11ui::tokens::RADIUS_MD, c.accent_tint);
            } else if hovered {
                ui.painter()
                    .rect_filled(rect, w11ui::tokens::RADIUS_MD, c.subtle_hover);
            }
        };
        if !self.drives.iter().any(|d| d.net.is_some()) {
            empty_state(
                ui,
                Icon::Network,
                false,
                &tr!("net.empty"),
                Some(&tr!("net.empty_line")),
            );
            ui.vertical_centered(|ui| {
                ui.add_space(w11ui::tokens::SPACE_16);
                let ok = fsutil::net_backend().is_some();
                if ui
                    .add_enabled(ok, w11ui::button::accent(tr!("act.connect_network")))
                    .clicked()
                {
                    preq.set(Some(PlaceReq::Network));
                }
            });
        } else {
            let req = std::cell::Cell::new(None);
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for d in &self.drives {
                            let Some(n) = &d.net else { continue };
                            let (rect, resp) =
                                ui.allocate_exact_size(vec2(320.0, 84.0), Sense::click());
                            let key = format!("dev:{}", d.device);
                            tile_bg(ui, rect, sel.as_ref() == Some(&key), resp.hovered());
                            if resp.clicked() || resp.secondary_clicked() {
                                sel = Some(key);
                            }
                            let ir = Rect::from_center_size(
                                pos2(rect.min.x + 40.0, rect.center().y),
                                vec2(60.0, 60.0),
                            );
                            drive_icon(ui, ir, d);
                            let x = rect.min.x + 80.0;
                            ui.painter().text(
                                pos2(x, rect.center().y - 9.0),
                                Align2::LEFT_CENTER,
                                &d.label,
                                egui::TextStyle::Body.resolve(ui.style()),
                                ui.visuals().text_color(),
                            );
                            let line = if d.mounted {
                                n.url.clone()
                            } else {
                                tr!("net.not_connected").to_string()
                            };
                            ui.painter().text(
                                pos2(x, rect.center().y + 10.0),
                                Align2::LEFT_CENTER,
                                line,
                                egui::TextStyle::Small.resolve(ui.style()),
                                ui.visuals().weak_text_color(),
                            );
                            let resp = resp.on_hover_text(drive_tip(d));
                            resp.context_menu(|ui| drive_menu(ui, d, &req));
                            if resp.double_clicked() {
                                req.set(Some(DriveReq::Open {
                                    dev: d.device.clone(),
                                    new_tab: false,
                                }));
                            }
                        }
                    });
                });
            if let Some(r) = req.into_inner() {
                self.drive_req = Some(r);
            }
        }
        self.pc_sel = sel;
        if let Some(r) = preq.into_inner() {
            self.run_place_req(ui.ctx(), r);
        }
    }

    /// Hộp thoại của This PC: Thuộc tính (thông tin máy), Kết nối ổ mạng
    fn pc_dialogs(&mut self, ctx: &egui::Context) {
        if let Some(rows) = &self.pc_props {
            let title = format!("{} — {}", tr!("place.this_pc"), tr!("act.properties"));
            let open =
                w11ui::chrome::dialog_window(ctx, "pc_props", &title, [460.0, 380.0], |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = w11ui::tokens::SPACE_12;
                        let (r, _) = ui.allocate_exact_size(
                            vec2(w11ui::tokens::ICON_XL, w11ui::tokens::ICON_XL),
                            Sense::hover(),
                        );
                        icons::place(ui, r, Icon::Pc);
                        let host = rows.first().map(|r| r.1.as_str()).unwrap_or_default();
                        ui.label(
                            RichText::new(host)
                                .strong()
                                .size(w11ui::tokens::TEXT_SUBTITLE),
                        );
                    });
                    ui.add_space(w11ui::tokens::SPACE_12 - ui.spacing().item_spacing.y);
                    egui::Grid::new("pc_props_grid")
                        .num_columns(2)
                        .spacing([w11ui::tokens::SPACE_16, 0.0])
                        .show(ui, |ui| {
                            for (k, v) in rows {
                                ui.label(
                                    RichText::new(k)
                                        .color(w11ui::tokens::colors(ui.visuals()).text_secondary),
                                );
                                ui.add(egui::Label::new(v).wrap());
                                ui.end_row();
                            }
                        });
                    if let Some(app) = fsutil::info_center() {
                        ui.add_space(w11ui::tokens::SPACE_16 - ui.spacing().item_spacing.y);
                        if ui.add(w11ui::button::standard(tr!("sys.more"))).clicked() {
                            use std::os::unix::process::CommandExt;
                            let _ = std::process::Command::new(app).process_group(0).spawn();
                        }
                    }
                });
            if !open {
                self.pc_props = None;
            }
        }
        let mut submit = None;
        if let Some(n) = &mut self.net {
            let mut cancel = false;
            let open = w11ui::chrome::dialog_window(
                ctx,
                "connect_network",
                &tr!("net.title"),
                [480.0, 250.0],
                |ui| {
                    // buttons first (bottom-up): they see last frame's Enter via `connect`
                    let ok = !n.addr.trim().is_empty();
                    let mut enter = false;
                    let mut connect = false;
                    w11ui::chrome::dialog_body(
                        ui,
                        |ui| {
                            ui.label(tr!("net.hint"));
                            ui.add_space(w11ui::tokens::SPACE_12 - ui.spacing().item_spacing.y);
                            egui::Grid::new("net_grid")
                                .num_columns(2)
                                .spacing([w11ui::tokens::SPACE_12, w11ui::tokens::SPACE_8])
                                .show(ui, |ui| {
                                    // kio-fuse: KDE tự hỏi mật khẩu bằng hộp thoại của nó
                                    let kio =
                                        fsutil::net_backend() == Some(fsutil::NetBackend::KioFuse);
                                    let mut fields = vec![
                                        (tr!("net.address"), &mut n.addr, false),
                                        (tr!("net.user"), &mut n.user, false),
                                    ];
                                    if !kio {
                                        fields.push((tr!("net.password"), &mut n.pass, true));
                                    }
                                    for (k, v, pw) in fields {
                                        ui.label(k);
                                        let r = ui.add(
                                            egui::TextEdit::singleline(v)
                                                .password(pw)
                                                .desired_width(300.0),
                                        );
                                        enter |= r.lost_focus()
                                            && ui.input(|i| i.key_pressed(Key::Enter));
                                        ui.end_row();
                                    }
                                });
                            if fsutil::net_backend() == Some(fsutil::NetBackend::KioFuse) {
                                ui.add_space(w11ui::tokens::SPACE_8 - ui.spacing().item_spacing.y);
                                ui.label(
                                    RichText::new(tr!("net.kde_login"))
                                        .color(w11ui::tokens::colors(ui.visuals()).text_secondary),
                                );
                            }
                        },
                        |ui| {
                            if ui
                                .add(w11ui::button::standard(tr!("dialog.cancel")).dialog())
                                .clicked()
                            {
                                cancel = true;
                            }
                            connect = ui
                                .add_enabled(ok, w11ui::button::accent(tr!("net.connect")).dialog())
                                .clicked();
                        },
                    );
                    if ok && (connect || enter) {
                        submit = Some((n.addr.trim().to_string(), n.user.clone(), n.pass.clone()));
                    }
                },
            );
            if !open || cancel {
                self.net = None;
            }
        }
        if let Some((addr, user, pass)) = submit {
            self.net = None;
            self.set_status(ctx, tr!("net.connecting", addr = addr));
            self.spawn_job(ctx, move || JobMsg::Mounted {
                result: net_connect(&addr, &user, &pass),
                new_tab: false,
            });
        }
    }

    fn run_place_req(&mut self, ctx: &egui::Context, r: PlaceReq) {
        match r {
            PlaceReq::Open(l) => self.nav_to = Some(l),
            PlaceReq::NewTab(l) => {
                let mut t = Tab::new(l);
                self.reload_tab_of(&mut t);
                self.tabs.insert(self.active + 1, t);
                self.active += 1;
                if self.tab().loc == Loc::ThisPc {
                    self.drives = fsutil::drives();
                }
            }
            PlaceReq::Terminal(p) => fsutil::open_terminal(&p),
            PlaceReq::CopyPath(p) => {
                ctx.copy_text(p.display().to_string());
                self.set_status(ctx, tr!("status.path_copied"));
            }
            PlaceReq::Properties(p) => {
                if !self.stats.contains_key(&p) {
                    let q = p.clone();
                    self.sizing += 1;
                    self.spawn_job(ctx, move || JobMsg::Stats {
                        stats: fsutil::dir_stats(&q),
                        path: q,
                    });
                }
                self.properties = Some(p);
            }
            PlaceReq::Refresh => self.drives = fsutil::drives(),
            PlaceReq::NewWindow(l) => spawn_window(&loc_to_payload(&l)),
            PlaceReq::ManageDisks => {
                if let Some(app) = fsutil::disk_manager() {
                    use std::os::unix::process::CommandExt;
                    let _ = std::process::Command::new(app).process_group(0).spawn();
                }
            }
            PlaceReq::Network => self.net = Some(NetDlg::default()),
            PlaceReq::PcProps => {
                self.drives = fsutil::drives();
                self.pc_props = Some(pc_info(&self.drives));
            }
        }
        ctx.request_repaint();
    }

    fn run_drive_req(&mut self, ctx: &egui::Context) {
        let Some(req) = self.drive_req.take() else {
            return;
        };
        match req {
            DriveReq::Open { dev, new_tab } => {
                let Some(d) = self.drives.iter().find(|d| d.device == dev).cloned() else {
                    return;
                };
                if let Some(n) = &d.net {
                    use crate::net::NetKind;
                    match n.kind {
                        NetKind::Kernel | NetKind::Gvfs if d.mounted => {}
                        // kio-fuse: hỏi lại (nhanh nếu còn gắn), chỗ đã gắn có thể đã hết hạn
                        NetKind::Kio => {
                            self.set_status(ctx, tr!("net.connecting", addr = n.url));
                            let (url, user) = (n.url.clone(), n.user.clone());
                            self.spawn_job(ctx, move || JobMsg::Mounted {
                                result: net_connect(&url, &user, ""),
                                new_tab,
                            });
                            return;
                        }
                        // gvfs cần mật khẩu: mở hộp thoại kết nối, điền sẵn địa chỉ
                        _ => {
                            self.net = Some(NetDlg {
                                addr: n.url.clone(),
                                user: n.user.clone(),
                                pass: String::new(),
                            });
                            return;
                        }
                    }
                }
                if d.mounted {
                    if new_tab {
                        let mut t = Tab::new(Loc::Dir(d.mount.clone()));
                        self.reload_tab_of(&mut t);
                        self.tabs.push(t);
                        self.active = self.tabs.len() - 1;
                    } else {
                        self.nav_to = Some(Loc::Dir(d.mount));
                    }
                    return;
                }
                if let Some(kind) = d.phone {
                    // điện thoại: gắn bằng FUSE (Android) hay kio-fuse (iPhone), có thể chậm vài giây
                    self.set_status(ctx, tr!("status.mounting", name = d.label));
                    let (label, mount) = (d.label.clone(), d.mount.clone());
                    self.spawn_job(ctx, move || JobMsg::Mounted {
                        result: fsutil::mount_phone(kind, &label, &mount),
                        new_tab,
                    });
                    return;
                }
                self.set_status(ctx, tr!("status.mounting", name = d.label));
                // udisks hỏi mật khẩu qua polkit (hộp thoại của KDE) nếu ổ cần quyền
                self.spawn_job(ctx, move || {
                    let result = udisks(&["mount", "-b", &dev]).and_then(|out| {
                        // "Mounted /dev/sdb1 at /run/media/user/USB"
                        out.trim()
                            .rsplit_once(" at ")
                            .map(|(_, m)| PathBuf::from(m.trim_end_matches('.')))
                            .ok_or(out)
                    });
                    JobMsg::Mounted { result, new_tab }
                });
            }
            DriveReq::Unmount { dev, eject } => {
                let Some(d) = self.drives.iter().find(|d| d.device == dev).cloned() else {
                    return;
                };
                // tab đang mở trong ổ: rời ra trước để ổ không bị bận
                for t in &mut self.tabs {
                    if d.mounted && t.loc.dir().is_some_and(|x| x.starts_with(&d.mount)) {
                        t.loc = if d.net.is_some() {
                            Loc::Network
                        } else {
                            Loc::ThisPc
                        };
                        t.entries.clear();
                        t.selected.clear();
                    }
                }
                self.spawn_job(ctx, move || {
                    let mut err = None;
                    if d.net.is_some() {
                        err = crate::net::disconnect(&d).err();
                    } else if d.phone.is_some() {
                        err = fsutil::unmount_phone(&d.mount).err();
                    } else if d.mounted {
                        err = udisks(&["unmount", "-b", &d.device]).err();
                    }
                    if err.is_none() && eject {
                        err = udisks(&["power-off", "-b", &d.disk]).err();
                    }
                    JobMsg::Unmounted {
                        mount: d.mount,
                        label: d.label,
                        net: d.net.is_some(),
                        err,
                    }
                });
            }
            DriveReq::Forget { url } => {
                crate::net::forget(&url);
                self.drives = fsutil::drives();
                self.drives_sig = fsutil::drives_signature();
            }
        }
    }

    fn reload_tab_of(&self, t: &mut Tab) {
        t.load();
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        self.job_windows(ctx);
        self.close_blocked_dialog(ctx);
        // Xác nhận xoá vĩnh viễn
        if let Some(paths) = self.confirm_delete.clone() {
            let mut close = false;
            let mut confirm = false;
            // Dialog: real window, inset 16, buttons bottom-right (Danger first, Cancel last)
            let open = w11ui::chrome::dialog_window(
                ctx,
                "confirm_delete",
                &tr!("dialog.delete_title"),
                [w11ui::tokens::DIALOG_W, 150.0],
                |ui| {
                    let msg = if paths.len() == 1 {
                        let name = paths[0]
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default();
                        tr!("dialog.delete_one", name = name)
                    } else {
                        tr!("dialog.delete_many", n = paths.len())
                    };
                    w11ui::chrome::dialog_body(
                        ui,
                        |ui| {
                            ui.add(egui::Label::new(msg).wrap());
                        },
                        |ui| {
                            if ui
                                .add(w11ui::button::standard(tr!("dialog.cancel")).dialog())
                                .clicked()
                            {
                                close = true;
                            }
                            if ui
                                .add(w11ui::button::danger(tr!("dialog.delete")).dialog())
                                .clicked()
                            {
                                confirm = true;
                            }
                        },
                    );
                },
            );
            if !open {
                close = true;
            }
            if confirm {
                self.confirm_delete = None;
                let title = crate::tr_n("job.deleting", paths.len() as u64);
                self.spawn_tracked(ctx, title, None, move |prog| {
                    prog.total_items.store(paths.len() as u64, Relaxed);
                    let mut errors = vec![];
                    let mut n = 0;
                    for p in &paths {
                        if fsutil::stop_requested() {
                            break;
                        }
                        *prog.current.lock().unwrap_or_else(|e| e.into_inner()) = file_name(p);
                        match fsutil::remove_permanently(p) {
                            Ok(()) => n += 1,
                            Err(e) => errors.push(format!("{}: {e}", p.display())),
                        }
                        fsutil::item_done();
                    }
                    JobMsg::Done {
                        msg: crate::tr_n("status.deleted", n as u64),
                        errors,
                        select: vec![],
                        open: None,
                    }
                });
            } else if close {
                self.confirm_delete = None;
            }
        }

        // Quick Look
        if self.quicklook {
            if self.previewer.current().is_none() {
                self.quicklook = false;
            } else {
                let screen = ctx.content_rect();
                let size = vec2(
                    (screen.width() * 0.75).max(400.0),
                    (screen.height() * 0.8).max(300.0),
                );
                let mut open_it = None;
                let mut close_ql = false;
                let title = self
                    .previewer
                    .current()
                    .map(|c| c.name.clone())
                    .unwrap_or_default();
                let previewer = &mut self.previewer;
                // a real window (system frame), titled with the file; Space or Esc closes it
                let open = w11ui::chrome::dialog_window(
                    ctx,
                    "quicklook",
                    &title,
                    [size.x, size.y],
                    |ui| {
                        let Some(cur) = previewer.current() else {
                            return;
                        };
                        ui.horizontal(|ui| {
                            ui.set_height(w11ui::tokens::CONTROL_H);
                            let (r, _) = ui.allocate_exact_size(
                                vec2(w11ui::tokens::ICON_LG, w11ui::tokens::ICON_LG),
                                Sense::hover(),
                            );
                            let ext = fsutil::ext_of(&cur.path);
                            icons::file(ui, r, cur.kind, &ext);
                            ui.label(
                                RichText::new(&cur.name)
                                    .strong()
                                    .size(w11ui::tokens::TEXT_SUBTITLE),
                            );
                            ui.label(
                                RichText::new(crate::preview::summary(cur))
                                    .color(w11ui::tokens::colors(ui.visuals()).text_secondary),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add(w11ui::button::standard(tr!("act.open_default")))
                                    .clicked()
                                {
                                    open_it = Some(cur.path.clone());
                                }
                            });
                        });
                        ui.add_space(w11ui::tokens::SPACE_12 - ui.spacing().item_spacing.y);
                        let avail = ui.available_size();
                        ui.vertical_centered(|ui| {
                            ui.set_min_height(avail.y);
                            previewer.quicklook_ui(ui, avail);
                        });
                        if ui.input(|i| i.key_pressed(Key::Space)) {
                            close_ql = true;
                        }
                    },
                );
                if !open || close_ql {
                    self.quicklook = false;
                }
                if let Some(p) = open_it {
                    if p.is_dir() {
                        self.nav_to = Some(Loc::Dir(p));
                        self.quicklook = false;
                    } else {
                        let _ = w11ui::xdg::open_detached(&p);
                    }
                }
            }
        }

        // Thuộc tính
        if let Some(p) = self.properties.clone() {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| p.display().to_string());
            let title = format!("{name} — {}", tr!("act.properties"));
            let open_w =
                w11ui::chrome::dialog_window(ctx, "properties", &title, [420.0, 400.0], |ui| {
                    let meta = fs::symlink_metadata(&p).ok();
                    let name = p
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| p.display().to_string());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = w11ui::tokens::SPACE_12;
                        let (r, _) = ui.allocate_exact_size(
                            vec2(w11ui::tokens::ICON_XL, w11ui::tokens::ICON_XL),
                            Sense::hover(),
                        );
                        let is_dir = p.is_dir();
                        let ext = fsutil::ext_of(&p);
                        let mode = meta
                            .as_ref()
                            .map(|m| std::os::unix::fs::PermissionsExt::mode(&m.permissions()))
                            .unwrap_or(0);
                        icons::file(ui, r, fsutil::kind_of(&ext, is_dir, mode), &ext);
                        ui.label(
                            RichText::new(&name)
                                .strong()
                                .size(w11ui::tokens::TEXT_SUBTITLE),
                        );
                    });
                    ui.add_space(w11ui::tokens::SPACE_12 - ui.spacing().item_spacing.y);
                    egui::Grid::new("props")
                        .num_columns(2)
                        .spacing([w11ui::tokens::SPACE_16, 0.0])
                        .show(ui, |ui| {
                            let mut row = |k: &str, v: String| {
                                ui.label(
                                    RichText::new(k)
                                        .color(w11ui::tokens::colors(ui.visuals()).text_secondary),
                                );
                                ui.add(egui::Label::new(v).wrap());
                                ui.end_row();
                            };
                            row(
                                &tr!("prop.location"),
                                p.parent()
                                    .map(|x| x.display().to_string())
                                    .unwrap_or_default(),
                            );
                            if let Some(m) = &meta {
                                use std::os::unix::fs::MetadataExt;
                                if m.file_type().is_symlink() {
                                    row(
                                        &tr!("prop.link_target"),
                                        fs::read_link(&p)
                                            .map(|t| t.display().to_string())
                                            .unwrap_or_default(),
                                    );
                                }
                                if p.is_dir() {
                                    match self.stats.get(&p) {
                                        Some((s, f, d)) => {
                                            row(
                                                &tr!("prop.size"),
                                                tr!(
                                                    "prop.size_bytes",
                                                    h = fsutil::human_size(*s),
                                                    b = s
                                                ),
                                            );
                                            row(
                                                &tr!("prop.contains"),
                                                tr!("prop.contains_val", f = f, d = d),
                                            );
                                        }
                                        None => row(&tr!("prop.size"), tr!("prop.calculating")),
                                    }
                                } else {
                                    row(
                                        &tr!("prop.size"),
                                        tr!(
                                            "prop.size_bytes",
                                            h = fsutil::human_size(m.len()),
                                            b = m.len()
                                        ),
                                    );
                                }
                                row(&tr!("prop.created"), fsutil::fmt_time(m.created().ok()));
                                row(&tr!("prop.modified"), fsutil::fmt_time(m.modified().ok()));
                                row(&tr!("prop.accessed"), fsutil::fmt_time(m.accessed().ok()));
                                row(
                                    &tr!("prop.permissions"),
                                    format!(
                                        "{} ({:o})",
                                        fsutil::mode_string(m.mode(), m.is_dir()),
                                        m.mode() & 0o7777
                                    ),
                                );
                                row(&tr!("prop.owner"), fsutil::owner_of(m));
                                row(&tr!("prop.inode"), m.ino().to_string());
                            }
                        });
                });
            if !open_w {
                self.properties = None;
            }
        }

        self.pc_dialogs(ctx);
        self.open_with_ui(ctx);

        // Lỗi
        if !self.errors.is_empty() {
            let mut ok = false;
            let errors = &self.errors;
            let open = w11ui::chrome::dialog_window(
                ctx,
                "errors",
                &tr!("err.title"),
                [w11ui::tokens::DIALOG_W, 240.0],
                |ui| {
                    w11ui::chrome::dialog_body(
                        ui,
                        |ui| {
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = w11ui::tokens::SPACE_12;
                                let (r, _) = ui.allocate_exact_size(
                                    vec2(w11ui::tokens::ICON_XL, w11ui::tokens::ICON_XL),
                                    Sense::hover(),
                                );
                                icons::paint(
                                    ui.painter(),
                                    r,
                                    Icon::Info,
                                    w11ui::tokens::colors(ui.visuals()).danger,
                                );
                                egui::ScrollArea::vertical()
                                    .max_height(ui.available_height().max(40.0))
                                    .show(ui, |ui| {
                                        for e in errors {
                                            ui.add(egui::Label::new(e).wrap());
                                        }
                                    });
                            });
                        },
                        |ui| {
                            if ui
                                .add(w11ui::button::accent(tr!("dialog.ok")).dialog())
                                .clicked()
                            {
                                ok = true;
                            }
                        },
                    );
                    if ui.input(|i| i.key_pressed(Key::Enter)) {
                        ok = true;
                    }
                },
            );
            if ok || !open {
                self.errors.clear();
            }
        }

        if self.about {
            let menu = self.menu.as_ref().map(|m| m.status());
            self.about = w11ui::chrome::dialog_window(
                ctx,
                "about",
                &tr!("act.about"),
                [420.0, 200.0],
                |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = w11ui::tokens::SPACE_12;
                        let (r, _) = ui.allocate_exact_size(
                            vec2(w11ui::tokens::ICON_XL, w11ui::tokens::ICON_XL),
                            Sense::hover(),
                        );
                        egui::Image::new(egui::include_image!("../assets/fexplorer.svg"))
                            .paint_at(ui, r);
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(tr!("app.name"))
                                    .strong()
                                    .size(w11ui::tokens::TEXT_TITLE),
                            );
                            ui.label(tr!("app.version", v = env!("CARGO_PKG_VERSION")));
                        });
                    });
                    ui.label(tr!("app.about_text"));
                    // Chỉ nói khi Global Menu đang chạy; không có thì im lặng
                    match &menu {
                        Some(MenuStatus::Wayland) => {
                            ui.label(tr!("status.menu_wayland"));
                        }
                        Some(MenuStatus::X11) => {
                            ui.label(tr!("status.menu_x11"));
                        }
                        _ => {}
                    }
                },
            );
        }

        if self.shortcuts_win {
            self.shortcuts_win = w11ui::chrome::dialog_window(
                ctx,
                "shortcuts",
                &tr!("act.shortcuts"),
                [480.0, 640.0],
                |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        egui::Grid::new("sc")
                            .num_columns(2)
                            .spacing([w11ui::tokens::SPACE_16, w11ui::tokens::SPACE_8])
                            .show(ui, |ui| {
                                for (k, v) in [
                                    ("Ctrl+T / Ctrl+W", "sc.tabs"),
                                    ("Ctrl+N", "sc.window"),
                                    ("Ctrl+Shift+N", "sc.new_folder"),
                                    ("Enter", "sc.open"),
                                    ("Space", "sc.quick_look"),
                                    ("Alt+P", "sc.preview"),
                                    ("F2", "sc.rename"),
                                    ("Delete / Shift+Delete", "sc.delete"),
                                    ("Ctrl+C / X / V", "sc.clipboard"),
                                    ("Ctrl+A / Ctrl+I", "sc.select"),
                                    ("Ctrl+Shift+C", "sc.copy_path"),
                                    ("Alt+← / → / ↑", "sc.nav"),
                                    ("Backspace", "sc.back"),
                                    ("Ctrl+L / Ctrl+F", "sc.focus"),
                                    ("Ctrl+H", "sc.hidden"),
                                    ("Ctrl+1 / Ctrl+2", "sc.views"),
                                    ("F5", "sc.refresh"),
                                    ("Shift+F4", "sc.terminal"),
                                    ("Alt+Enter", "sc.properties"),
                                ] {
                                    ui.label(RichText::new(k).monospace());
                                    ui.label(tr!(v));
                                    ui.end_row();
                                }
                            })
                    });
                },
            );
        }
    }
}

impl App {
    fn launch(&mut self, app_id: &str, paths: &[PathBuf]) {
        if let Some(app) = self.apps.get(app_id) {
            if let Err(e) = xdg::launch(app, paths) {
                self.errors.push(tr!("err.launch", app = app.name, e = e));
            }
        }
    }

    fn open_with_ui(&mut self, ctx: &egui::Context) {
        match self.open_with.take() {
            Some(OwReq::Launch(id, paths)) => self.launch(&id, &paths),
            Some(OwReq::Service(a, paths)) => {
                if let Err(e) = crate::servicemenu::run(&a, &paths) {
                    self.errors.push(tr!("err.launch", app = a.name, e = e));
                }
            }
            Some(OwReq::Choose(paths)) => {
                let mime = paths.first().map(|p| xdg::mime_of(p)).unwrap_or_default();
                let selected = self.apps.default_for(&mime).map(|a| a.id.clone());
                self.chooser = Some(Chooser {
                    paths,
                    mime,
                    filter: String::new(),
                    selected,
                    always: false,
                });
            }
            None => {}
        }
        let Some(ch) = &mut self.chooser else { return };
        let apps = &self.apps;
        let mut close = false;
        let mut go = false;
        let open = w11ui::chrome::dialog_window(
            ctx,
            "open_with",
            &tr!("dialog.open_with_title"),
            [w11ui::tokens::DIALOG_W, 520.0],
            |ui| {
                let can_open = ch.selected.is_some();
                let mut open_clicked = false;
                w11ui::chrome::dialog_body(
                    ui,
                    |ui| {
                        let name = ch
                            .paths
                            .first()
                            .and_then(|p| p.file_name())
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default();
                        let kind = xdg::mime_comment(&ch.mime).unwrap_or_else(|| ch.mime.clone());
                        ui.label(
                            RichText::new(format!("{name}  ·  {kind}"))
                                .color(w11ui::tokens::colors(ui.visuals()).text_secondary),
                        );
                        ui.add_space(w11ui::tokens::SPACE_8 - ui.spacing().item_spacing.y);
                        let o = TextEdit::singleline(&mut ch.filter)
                            .hint_text(tr!("dialog.search_apps"))
                            .desired_width(f32::INFINITY)
                            .show(ui);
                        textinput::field(ui, &o, &ch.filter);
                        let recommended: Vec<String> = apps
                            .apps_for(&ch.mime)
                            .iter()
                            .map(|a| a.id.clone())
                            .collect();
                        let q = ch.filter.to_lowercase();
                        let mut list = apps.all();
                        list.sort_by_key(|a| {
                            recommended
                                .iter()
                                .position(|r| *r == a.id)
                                .unwrap_or(usize::MAX)
                        });
                        // list, then 8 and the checkbox (22); the buttons sit below the content area
                        let below = w11ui::tokens::SPACE_8 + 22.0 + ui.spacing().item_spacing.y;
                        egui::ScrollArea::vertical()
                            .max_height((ui.available_height() - below).max(120.0))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = w11ui::tokens::SPACE_2;
                                ui.with_layout(Layout::top_down_justified(Align::Min), |ui| {
                                    let mut sep_done = recommended.is_empty() || !q.is_empty();
                                    for a in list.iter().filter(|a| {
                                        q.is_empty()
                                            || a.name.to_lowercase().contains(&q)
                                            || a.generic_name
                                                .as_deref()
                                                .is_some_and(|g| g.to_lowercase().contains(&q))
                                    }) {
                                        if !sep_done && !recommended.contains(&a.id) {
                                            ui.add_space(w11ui::tokens::SPACE_8);
                                            ui.label(
                                                RichText::new(tr!("dialog.other_apps"))
                                                    .size(w11ui::tokens::TEXT_SMALL)
                                                    .color(
                                                        w11ui::tokens::colors(ui.visuals())
                                                            .text_secondary,
                                                    ),
                                            );
                                            sep_done = true;
                                        }
                                        let label = match &a.generic_name {
                                            Some(g) if *g != a.name => {
                                                format!("{}  ·  {g}", a.name)
                                            }
                                            _ => a.name.clone(),
                                        };
                                        let sel = ch.selected.as_deref() == Some(a.id.as_str());
                                        let resp = app_row(ui, a.icon.as_deref(), &label, sel);
                                        if resp.clicked() {
                                            ch.selected = Some(a.id.clone());
                                        }
                                        if resp.double_clicked() {
                                            go = true;
                                        }
                                    }
                                });
                            });
                        ui.add_space(w11ui::tokens::SPACE_8 - ui.spacing().item_spacing.y);
                        let kind = ch
                            .paths
                            .first()
                            .map(|p| fsutil::ext_of(p))
                            .filter(|e| !e.is_empty())
                            .map(|e| format!(".{e}"))
                            .unwrap_or(ch.mime.clone());
                        w11ui::check::checkbox(
                            ui,
                            &mut ch.always,
                            tr!("dialog.always_use", kind = kind),
                        );
                    },
                    |ui| {
                        if ui
                            .add(w11ui::button::standard(tr!("dialog.cancel")).dialog())
                            .clicked()
                        {
                            close = true;
                        }
                        open_clicked = ui
                            .add_enabled(
                                can_open,
                                w11ui::button::accent(tr!("dialog.open")).dialog(),
                            )
                            .clicked();
                    },
                );
                if open_clicked {
                    go = true;
                }
            },
        );
        if !open {
            close = true;
        }
        if go {
            let ch = self.chooser.take().unwrap();
            if let Some(id) = ch.selected {
                if ch.always {
                    if let Err(e) = self.apps.set_default(&ch.mime, &id) {
                        self.errors.push(e.to_string());
                    }
                }
                self.launch(&id, &ch.paths);
            }
        } else if close {
            self.chooser = None;
        }
    }
}

/// Thư mục đặc biệt (Desktop, Downloads…) -> icon riêng, như Windows.
fn special_dir(p: &Path) -> Option<Icon> {
    static MAP: std::sync::OnceLock<Vec<(PathBuf, Icon)>> = std::sync::OnceLock::new();
    let map = MAP.get_or_init(|| {
        [
            (dirs::home_dir(), Icon::Home),
            (dirs::desktop_dir(), Icon::Desktop),
            (dirs::document_dir(), Icon::Documents),
            (dirs::download_dir(), Icon::Downloads),
            (dirs::picture_dir(), Icon::Pictures),
            (dirs::audio_dir(), Icon::Music),
            (dirs::video_dir(), Icon::Videos),
        ]
        .into_iter()
        .filter_map(|(d, i)| d.map(|d| (d, i)))
        .collect()
    });
    map.iter().find(|(d, _)| d == p).map(|(_, i)| *i)
}

/// Icon trên tab, giống icon của nơi đó ở menu trái: This PC, thư mục đặc biệt, Thùng rác,
/// gốc của một ổ đĩa; thư mục khác là icon thư mục.
fn place_tab_icon(loc: &Loc, drives: &[Drive]) -> TabIcon {
    let Some(p) = loc.dir() else {
        return TabIcon::Place(if *loc == Loc::Network {
            Icon::Network
        } else {
            Icon::Pc
        });
    };
    if p == fsutil::trash_dir().as_path() {
        return TabIcon::Place(Icon::Trash);
    }
    if let Some(i) = special_dir(p) {
        return TabIcon::Place(i);
    }
    if let Some(d) = drives.iter().find(|d| d.mounted && d.mount == p) {
        return TabIcon::Drive(drive_kind(d));
    }
    if let Some(ph) = fsutil::phone_dir_kind(p) {
        return TabIcon::Drive(phone_icon(ph));
    }
    TabIcon::Folder
}

/// Icon của một mục trong danh sách: thư mục đặc biệt, thư mục, hay file (theo icon theme).
fn entry_icon(ui: &Ui, r: Rect, e: &fsutil::Entry) {
    if e.is_dir {
        match special_dir(&e.path) {
            Some(i) => icons::place(ui, r, i),
            None => icons::folder(ui, r),
        }
    } else {
        icons::file(ui, r, e.kind, &e.ext);
    }
}

/// Việc chọn trong menu chuột phải của một địa điểm (This PC, thư mục ở trang This PC,
/// mục cố định ở menu trái)
enum PlaceReq {
    Open(Loc),
    NewTab(Loc),
    Terminal(PathBuf),
    CopyPath(PathBuf),
    Properties(PathBuf),
    /// Đọc lại danh sách ổ đĩa
    Refresh,
    NewWindow(Loc),
    /// Mở trình quản lý ổ đĩa (KDE Partition Manager, GNOME Disks)
    ManageDisks,
    /// Hộp thoại Kết nối ổ mạng
    Network,
    /// Thuộc tính của This PC (thông tin máy)
    PcProps,
}

#[derive(Default)]
struct NetDlg {
    addr: String,
    user: String,
    pass: String,
}

/// Kết nối ổ mạng (ở luồng nền) và nhớ nó vào danh sách chỗ mạng nếu được.
fn net_connect(addr: &str, user: &str, pass: &str) -> Result<PathBuf, String> {
    let r = fsutil::net_mount(addr, user, pass);
    if let Ok(p) = &r {
        crate::net::remember(addr, user, p);
    }
    r
}

/// Thông báo sai tên đăng nhập / mật khẩu khi kết nối ổ mạng.
pub fn wrong_login() -> String {
    tr!("net.wrong_login").to_string()
}

pub fn no_net_backend() -> String {
    tr!("net.no_backend").to_string()
}

/// Thông tin máy cho hộp thoại Thuộc tính của This PC: (nhãn, giá trị).
fn pc_info(drives: &[Drive]) -> Vec<(String, String)> {
    let read = |p: &str| fs::read_to_string(p).unwrap_or_default();
    let mut rows = vec![];
    rows.push((
        tr!("sys.device").to_string(),
        read("/proc/sys/kernel/hostname").trim().to_string(),
    ));
    let os = read("/etc/os-release")
        .lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME="))
        .map(|v| v.trim_matches('"').to_string())
        .unwrap_or_else(|| "Linux".into());
    rows.push((tr!("sys.os").to_string(), os));
    rows.push((
        tr!("sys.kernel").to_string(),
        read("/proc/sys/kernel/osrelease").trim().to_string(),
    ));
    let desk = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let sess = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
    if !desk.is_empty() {
        let d = if sess.is_empty() {
            desk
        } else {
            format!("{desk} ({sess})")
        };
        rows.push((tr!("sys.desktop").to_string(), d));
    }
    let cpu = read("/proc/cpuinfo");
    let model = cpu
        .lines()
        .find_map(|l| l.strip_prefix("model name").and_then(|r| r.split_once(':')))
        .map(|(_, v)| v.trim().to_string());
    let threads = cpu.lines().filter(|l| l.starts_with("processor")).count();
    if let Some(m) = model {
        rows.push((
            tr!("sys.cpu").to_string(),
            format!("{m}\n{}", tr!("sys.threads", n = threads)),
        ));
    }
    let kb = read("/proc/meminfo")
        .lines()
        .find_map(|l| l.strip_prefix("MemTotal:"))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok());
    if let Some(kb) = kb {
        rows.push((tr!("sys.ram").to_string(), fsutil::human_size(kb * 1024)));
    }
    let (total, free) = drives
        .iter()
        .filter(|d| d.mounted)
        .fold((0, 0), |(t, f), d| (t + d.total, f + d.free));
    if total > 0 {
        rows.push((
            tr!("sys.storage").to_string(),
            tr!(
                "place.drive_info",
                free = fsutil::human_size(free),
                total = fsutil::human_size(total)
            )
            .to_string(),
        ));
    }
    rows
}

/// Menu chuột phải của một địa điểm: This PC (menu trái, nền trang This PC) hoặc thư mục
/// (ô ở trang This PC, mục cố định ở menu trái).
fn place_menu(ui: &mut Ui, loc: &Loc, req: &std::cell::Cell<Option<PlaceReq>>) {
    ctxmenu::begin(ui);
    let pick = |ui: &mut Ui, r: PlaceReq| {
        req.set(Some(r));
        ui.close();
    };
    if ctxmenu::item(ui, Some(Icon::Open), &tr!("act.open"), "", true).clicked() {
        pick(ui, PlaceReq::Open(loc.clone()));
    }
    if ctxmenu::item(ui, Some(Icon::NewTab), &tr!("act.open_new_tab"), "", true).clicked() {
        pick(ui, PlaceReq::NewTab(loc.clone()));
    }
    if ctxmenu::item(ui, Some(Icon::Plus), &tr!("act.open_new_window"), "", true).clicked() {
        pick(ui, PlaceReq::NewWindow(loc.clone()));
    }
    match loc.dir() {
        Some(d) => {
            let d = d.to_path_buf();
            if ctxmenu::item(
                ui,
                Some(Icon::Terminal),
                &tr!("act.open_terminal"),
                "",
                true,
            )
            .clicked()
            {
                pick(ui, PlaceReq::Terminal(d.clone()));
            }
            if ctxmenu::item(ui, Some(Icon::Link), &tr!("act.copy_path"), "", true).clicked() {
                pick(ui, PlaceReq::CopyPath(d.clone()));
            }
            ctxmenu::separator(ui);
            if ctxmenu::item(ui, Some(Icon::Info), &tr!("act.properties"), "", true).clicked() {
                pick(ui, PlaceReq::Properties(d));
            }
        }
        None => {
            ctxmenu::separator(ui);
            if ctxmenu::item(ui, Some(Icon::Refresh), &tr!("act.refresh"), "F5", true).clicked() {
                pick(ui, PlaceReq::Refresh);
            }
            let net = fsutil::net_backend().is_some();
            if *loc == Loc::Network {
                if ctxmenu::item(ui, Some(Icon::Link), &tr!("act.connect_network"), "", net)
                    .clicked()
                {
                    pick(ui, PlaceReq::Network);
                }
                return;
            }
            let dm = fsutil::disk_manager().is_some();
            if ctxmenu::item(ui, Some(Icon::Drive), &tr!("act.manage_disks"), "", dm).clicked() {
                pick(ui, PlaceReq::ManageDisks);
            }
            ctxmenu::separator(ui);
            if ctxmenu::item(ui, Some(Icon::Info), &tr!("act.properties"), "", true).clicked() {
                pick(ui, PlaceReq::PcProps);
            }
        }
    }
}

enum DriveReq {
    /// Mở ổ (chưa mount thì mount trước)
    Open { dev: String, new_tab: bool },
    /// Tháo; `eject` = tháo rồi tắt nguồn ổ (USB). Ổ mạng: ngắt kết nối
    Unmount { dev: String, eject: bool },
    /// Bỏ một chỗ mạng khỏi danh sách đã lưu
    Forget { url: String },
}

fn drive_kind(d: &Drive) -> icons::DriveKind {
    if let Some(p) = d.phone {
        phone_icon(p)
    } else if d.net.is_some() {
        icons::DriveKind::Network
    } else if d.removable {
        icons::DriveKind::Usb
    } else if d.mounted && d.mount == Path::new("/") {
        icons::DriveKind::System
    } else {
        icons::DriveKind::Disk
    }
}

fn phone_icon(p: fsutil::Phone) -> icons::DriveKind {
    match p {
        fsutil::Phone::Apple => icons::DriveKind::Iphone,
        fsutil::Phone::Android => icons::DriveKind::Android,
    }
}

fn drive_icon(ui: &Ui, r: Rect, d: &Drive) {
    let mut p = ui.painter().clone();
    if d.net.is_some() && !d.mounted {
        // chỗ mạng chưa kết nối: mờ, như Windows
        p.multiply_opacity(0.5);
    }
    icons::paint_drive(&p, r, drive_kind(d));
}

/// Dòng tooltip của ổ ở menu trái
fn drive_tip(d: &Drive) -> String {
    if let Some(n) = &d.net {
        if d.mounted {
            n.url.clone()
        } else {
            format!("{} · {}", n.url, tr!("net.not_connected"))
        }
    } else if d.phone.is_some() {
        format!("{} · USB", d.fstype)
    } else if d.mounted {
        d.mount.display().to_string()
    } else {
        format!("{} · {}", d.device, tr!("place.not_mounted"))
    }
}

/// Menu chuột phải của ổ đĩa (menu trái và This PC)
fn drive_menu(ui: &mut Ui, d: &Drive, req: &std::cell::Cell<Option<DriveReq>>) {
    ctxmenu::begin(ui);
    if ctxmenu::item(ui, Some(Icon::Open), &tr!("act.open"), "", true).clicked() {
        req.set(Some(DriveReq::Open {
            dev: d.device.clone(),
            new_tab: false,
        }));
        ui.close();
    }
    if ctxmenu::item(ui, Some(Icon::NewTab), &tr!("act.open_new_tab"), "", true).clicked() {
        req.set(Some(DriveReq::Open {
            dev: d.device.clone(),
            new_tab: true,
        }));
        ui.close();
    }
    if let Some(n) = &d.net {
        let disconnect = d.mounted && n.kind != crate::net::NetKind::Kio;
        if disconnect || n.saved {
            ctxmenu::separator(ui);
        }
        if disconnect
            && ctxmenu::item(ui, Some(Icon::Up), &tr!("act.disconnect"), "", true).clicked()
        {
            req.set(Some(DriveReq::Unmount {
                dev: d.device.clone(),
                eject: false,
            }));
            ui.close();
        }
        if n.saved && ctxmenu::item(ui, None, &tr!("act.forget"), "", true).clicked() {
            req.set(Some(DriveReq::Forget { url: n.url.clone() }));
            ui.close();
        }
        return;
    }
    if d.mounted && !d.is_system() {
        ctxmenu::separator(ui);
        if ctxmenu::item(ui, Some(Icon::Up), &tr!("act.unmount"), "", true).clicked() {
            req.set(Some(DriveReq::Unmount {
                dev: d.device.clone(),
                eject: false,
            }));
            ui.close();
        }
    }
    if d.removable {
        if !(d.mounted && !d.is_system()) {
            ctxmenu::separator(ui);
        }
        if ctxmenu::item(ui, Some(Icon::Up), &tr!("act.eject"), "", !d.is_system()).clicked() {
            req.set(Some(DriveReq::Unmount {
                dev: d.device.clone(),
                eject: true,
            }));
            ui.close();
        }
    }
}

/// Chạy udisksctl; lỗi trả về dòng thông báo của nó.
fn udisks(args: &[&str]) -> Result<String, String> {
    match std::process::Command::new("udisksctl")
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
    {
        Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
        Ok(o) => {
            let e = String::from_utf8_lossy(&o.stderr).trim().to_string();
            // "Error mounting /dev/x: GDBus.Error:…: lý do" -> lấy lý do
            Err(e.rsplit(": ").next().unwrap_or(&e).to_string())
        }
        Err(e) => Err(format!("udisksctl: {e}")),
    }
}

/// EmptyState: icon 32 (`text_secondary`, or `danger` for an error) 40 from the top, 12 to the
/// title (15 bold), then the line in `text_secondary`.
fn empty_state(ui: &mut Ui, icon: Icon, error: bool, title: &str, line: Option<&str>) {
    use w11ui::tokens as tk;
    // 40 from the pane's top edge; the pane already gives 12
    ui.add_space(tk::SPACE_32 + tk::SPACE_8 - tk::INSET_PANE as f32);
    ui.vertical_centered(|ui| {
        let c = tk::colors(ui.visuals());
        let (r, _) = ui.allocate_exact_size(vec2(tk::ICON_XL, tk::ICON_XL), Sense::hover());
        icons::paint(
            ui.painter(),
            r,
            icon,
            if error { c.danger } else { c.text_secondary },
        );
        ui.add_space(tk::SPACE_12 - ui.spacing().item_spacing.y);
        ui.label(RichText::new(title).strong().size(tk::TEXT_SUBTITLE));
        if let Some(l) = line {
            ui.label(RichText::new(l).color(c.text_secondary));
        }
    });
}

/// Mở cửa sổ mới (tiến trình mới) tại vị trí cho trước.
fn spawn_window(payload: &str) {
    if let Ok(exe) = std::env::current_exe() {
        use std::os::unix::process::CommandExt;
        let _ = std::process::Command::new(exe)
            .arg(crate::NEW_WINDOW_ARG)
            .arg(payload)
            .process_group(0)
            .spawn();
    }
}

fn handle_item_response(resp: &egui::Response, pos: usize, evs: &mut Vec<RowEv>) {
    if resp.drag_started_by(egui::PointerButton::Primary) {
        evs.push(RowEv::DragStart(pos));
    } else if resp.double_clicked() {
        evs.push(RowEv::Double(pos));
    } else if resp.clicked() {
        evs.push(RowEv::Click(pos, resp.ctx.input(|i| i.modifiers)));
    } else if resp.secondary_clicked() {
        evs.push(RowEv::Secondary(pos));
    }
}

fn rename_field(ui: &mut Ui, rn: &mut Rename, width: f32) {
    let id = Id::unique(("rename", &rn.path));
    let o = TextEdit::singleline(&mut rn.text)
        .id(id)
        .desired_width(width)
        .show(ui);
    textinput::field(ui, &o, &rn.text);
    let resp = o.response.response;
    if !rn.focused {
        rn.focused = true;
        resp.request_focus();
        // Chọn sẵn phần tên, bỏ đuôi file (như Windows)
        let stem_len = match rn.text.rfind('.') {
            Some(i) if i > 0 && !rn.path.is_dir() => rn.text[..i].chars().count(),
            _ => rn.text.chars().count(),
        };
        if let Some(mut state) = TextEdit::load_state(ui.ctx(), id) {
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(stem_len),
                )));
            state.store(ui.ctx(), id);
        }
    } else if resp.lost_focus() {
        rn.result = Some(!ui.input(|i| i.key_pressed(Key::Escape)));
    }
}

fn breadcrumbs(loc: &Loc) -> Vec<(String, Loc)> {
    match loc {
        Loc::ThisPc => vec![(tr!("place.this_pc"), Loc::ThisPc)],
        Loc::Network => vec![(tr!("place.network"), Loc::Network)],
        Loc::Dir(p) if fsutil::in_trash(p) => {
            // Thùng rác: "Thùng rác › thư mục con…" thay cho ~/.local/share/Trash/files
            let root = fsutil::trash_dir();
            let mut out = vec![(tr!("place.trash"), Loc::Dir(root.clone()))];
            let mut acc = root.clone();
            for c in p.strip_prefix(&root).unwrap_or(Path::new("")).components() {
                acc.push(c);
                out.push((
                    c.as_os_str().to_string_lossy().to_string(),
                    Loc::Dir(acc.clone()),
                ));
            }
            out
        }
        Loc::Dir(p) => {
            let home = dirs::home_dir();
            let (mut acc, mut out, rest): (PathBuf, Vec<(String, Loc)>, PathBuf) = match &home {
                Some(h) if p.starts_with(h) => {
                    let user = h
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default();
                    (
                        h.clone(),
                        vec![(user, Loc::Dir(h.clone()))],
                        p.strip_prefix(h).unwrap().to_path_buf(),
                    )
                }
                _ => (
                    PathBuf::from("/"),
                    vec![("/".into(), Loc::Dir("/".into()))],
                    p.strip_prefix("/").unwrap_or(p).to_path_buf(),
                ),
            };
            for c in rest.components() {
                acc.push(c);
                out.push((
                    c.as_os_str().to_string_lossy().to_string(),
                    Loc::Dir(acc.clone()),
                ));
            }
            out
        }
    }
}

#[cfg(test)]
mod tab_payload_tests {
    use super::*;

    #[test]
    fn a_moved_tab_keeps_its_history_selection_and_view() {
        let mut t = Tab::new(Loc::Dir(PathBuf::from("/tmp/a b")));
        t.back = vec![Loc::ThisPc, Loc::Dir(PathBuf::from("/x/100%\nodd"))];
        t.fwd = vec![Loc::Network];
        t.selected = [PathBuf::from("/tmp/a b/one"), PathBuf::from("/tmp/a b/t%wo")].into();
        t.expanded = [PathBuf::from("/tmp/a b/dir")].into();
        t.view = ViewMode::Icons;
        t.sort = SortKey::Size;
        t.desc = true;
        t.hidden = true;
        t.show_preview = true;
        t.search = "50%".into();
        let p = tab_payload(&t);
        let (loc, st) = split_tab_payload(&p);
        assert_eq!(loc, "/tmp/a b");
        let st = st.unwrap();
        let mut u = Tab::new(loc_from_payload(loc));
        u.restore(&st);
        assert_eq!(u.loc, t.loc);
        assert_eq!(u.back, t.back);
        assert_eq!(u.fwd, t.fwd);
        assert_eq!(st.selected.iter().cloned().collect::<HashSet<_>>(), t.selected);
        assert_eq!(u.expanded, t.expanded);
        assert_eq!((u.view, u.sort, u.desc, u.hidden, u.show_preview), (t.view, t.sort, true, true, true));
        assert_eq!(u.search, "50%");
        // an older fexplorer's payload: only the location
        assert_eq!(split_tab_payload("/tmp/a b"), ("/tmp/a b", None));
    }
}
