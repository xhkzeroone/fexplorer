//! Actions shared by the UI, keyboard shortcuts and the global menu.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum SortKey {
    #[default]
    Name,
    Modified,
    Type,
    Size,
}

impl SortKey {
    pub const ALL: [SortKey; 4] = [
        SortKey::Name,
        SortKey::Modified,
        SortKey::Type,
        SortKey::Size,
    ];
    pub fn label(self) -> String {
        match self {
            SortKey::Name => tr!("sort.name"),
            SortKey::Modified => tr!("sort.modified"),
            SortKey::Type => tr!("sort.type"),
            SortKey::Size => tr!("sort.size"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ViewMode {
    #[default]
    Details,
    Icons,
    /// Như Chi tiết, thư mục mở rộng tại chỗ (như Dolphin)
    Tree,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    // Tệp
    NewTab,
    CloseTab,
    NewWindow,
    NewFolder,
    NewFile,
    Open,
    OpenTerminal,
    Properties,
    Quit,
    // Chỉnh sửa
    Cut,
    Copy,
    Paste,
    Rename,
    Delete,
    DeletePermanent,
    /// Thùng rác: đưa mục đã chọn về chỗ cũ
    Restore,
    EmptyTrash,
    SelectAll,
    SelectNone,
    InvertSelection,
    CopyPath,
    /// Giải nén từng tệp zip đã chọn vào thư mục mới cùng tên
    ExtractAll,
    /// Giải nén tệp zip đã chọn ngay vào thư mục đang xem
    ExtractHere,
    /// Ghim thư mục đang chọn (không chọn gì: thư mục hiện tại) vào menu trái
    Pin,
    Unpin,
    // Xem
    ViewDetails,
    ViewIcons,
    ViewTree,
    TogglePreview,
    ToggleHidden,
    QuickLook,
    Refresh,
    SortBy(SortKey),
    SortAscending,
    SortDescending,
    // Đi tới
    Back,
    Forward,
    Up,
    GoHome,
    GoDesktop,
    GoDocuments,
    GoDownloads,
    GoPictures,
    GoThisPc,
    GoNetwork,
    GoTrash,
    FocusAddress,
    FocusSearch,
    // Trợ giúp
    Shortcuts,
    About,
    /// Chỉ số trong `w11ui::i18n::LANGUAGES`
    SetLanguage(usize),
    /// Trang mở khi bật app: `true` = This PC, `false` = Home.
    SetStartThisPc(bool),
}

/// Trạng thái để global menu hiển thị đúng (bật/tắt, dấu tích...).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct MenuState {
    pub has_selection: bool,
    pub single_selection: bool,
    pub can_paste: bool,
    pub can_back: bool,
    pub can_forward: bool,
    pub can_up: bool,
    pub in_dir: bool,
    /// Thư mục hiện tại đang được ghim ở menu trái
    pub pinned: bool,
    /// Thư mục hiện tại là mục mặc định của menu trái (Home, Desktop…)
    pub is_default: bool,
    pub tabs: usize,
    pub view: ViewMode,
    pub preview: bool,
    pub hidden: bool,
    pub sort: SortKey,
    pub desc: bool,
    pub lang: String,
    pub start_this_pc: bool,
    /// Đang xem thùng rác
    pub in_trash: bool,
    /// Mục đã chọn đều khôi phục được (ở cấp đầu thùng rác)
    pub can_restore: bool,
    pub trash_empty: bool,
}
