//! Global menu (Plasma) of File Explorer, built from the current state.

use w11ui::MenuItem as M;

use crate::actions::{Action, MenuState, SortKey, ViewMode};

pub fn build(st: &MenuState) -> Vec<M<Action>> {
    use Action::*;
    let sel = st.has_selection;
    let file = M::submenu(
        tr!("menu.file"),
        vec![
            M::action(tr!("act.new_tab"), NewTab)
                .shortcut(&["Control", "t"])
                .icon("tab-new"),
            M::action(tr!("act.new_window"), NewWindow)
                .shortcut(&["Control", "n"])
                .icon("window-new"),
            M::separator(),
            M::action(tr!("act.new_folder"), NewFolder)
                .shortcut(&["Control", "Shift", "n"])
                .icon("folder-new")
                .enabled(st.in_dir),
            M::action(tr!("act.new_file"), NewFile)
                .icon("document-new")
                .enabled(st.in_dir),
            M::separator(),
            M::action(tr!("act.open"), Open)
                .shortcut(&["Return"])
                .icon("document-open")
                .enabled(sel),
            M::action(tr!("act.open_terminal"), OpenTerminal)
                .shortcut(&["Shift", "F4"])
                .icon("utilities-terminal")
                .enabled(st.in_dir),
            M::action(tr!("act.properties"), Properties)
                .shortcut(&["Alt", "Return"])
                .icon("document-properties"),
            M::separator(),
            M::action(tr!("act.close_tab"), CloseTab)
                .shortcut(&["Control", "w"])
                .icon("tab-close")
                .enabled(st.tabs > 1),
            M::action(tr!("act.quit"), Quit)
                .shortcut(&["Control", "q"])
                .icon("application-exit"),
        ],
    );
    let mut edit_items = vec![
        M::action(tr!("act.cut"), Cut)
            .shortcut(&["Control", "x"])
            .icon("edit-cut")
            .enabled(sel),
        M::action(tr!("act.copy"), Copy)
            .shortcut(&["Control", "c"])
            .icon("edit-copy")
            .enabled(sel),
        M::action(tr!("act.paste"), Paste)
            .shortcut(&["Control", "v"])
            .icon("edit-paste")
            .enabled(st.can_paste && st.in_dir),
        M::separator(),
        M::action(tr!("act.rename"), Rename)
            .shortcut(&["F2"])
            .icon("edit-rename")
            .enabled(st.single_selection),
        M::action(
            tr!(if st.in_trash {
                "act.delete_permanent"
            } else {
                "act.delete"
            }),
            Delete,
        )
        .shortcut(&["Delete"])
        .icon(if st.in_trash {
            "edit-delete"
        } else {
            "user-trash"
        })
        .enabled(sel),
        M::separator(),
        M::action(tr!("act.select_all"), SelectAll)
            .shortcut(&["Control", "a"])
            .icon("edit-select-all"),
        M::action(tr!("act.select_none"), SelectNone)
            .icon("edit-select-none")
            .enabled(sel),
        M::action(tr!("act.invert_selection"), InvertSelection)
            .shortcut(&["Control", "i"])
            .icon("edit-select-invert"),
        M::separator(),
        M::action(tr!("act.copy_path"), CopyPath)
            .shortcut(&["Control", "Shift", "c"])
            .icon("edit-copy-path"),
    ];
    if st.in_trash {
        edit_items.insert(
            6,
            M::action(tr!("act.restore"), Restore)
                .icon("edit-undo")
                .enabled(st.can_restore),
        );
        edit_items.insert(
            7,
            M::action(tr!("act.empty_trash"), EmptyTrash)
                .icon("trash-empty")
                .enabled(!st.trash_empty),
        );
    }
    let edit = M::submenu(tr!("menu.edit"), edit_items);
    let mut sort: Vec<M<Action>> = SortKey::ALL
        .iter()
        .map(|k| M::action(k.label(), SortBy(*k)).radio(st.sort == *k))
        .collect();
    sort.push(M::separator());
    sort.push(M::action(tr!("act.ascending"), SortAscending).radio(!st.desc));
    sort.push(M::action(tr!("act.descending"), SortDescending).radio(st.desc));
    let langs: Vec<M<Action>> = w11ui::i18n::LANGUAGES
        .iter()
        .enumerate()
        .map(|(i, (code, name))| M::action(*name, SetLanguage(i)).radio(st.lang == *code))
        .collect();
    let view = M::submenu(
        tr!("menu.view"),
        vec![
            M::action(tr!("act.details"), ViewDetails)
                .radio(st.view == ViewMode::Details)
                .shortcut(&["Control", "1"]),
            M::action(tr!("act.large_icons"), ViewIcons)
                .radio(st.view == ViewMode::Icons)
                .shortcut(&["Control", "2"]),
            M::action(tr!("act.tree"), ViewTree)
                .radio(st.view == ViewMode::Tree)
                .shortcut(&["Control", "3"]),
            M::separator(),
            M::submenu(tr!("act.sort_by"), sort).icon("view-sort"),
            M::separator(),
            M::action(tr!("act.preview_pane"), TogglePreview)
                .checked(st.preview)
                .shortcut(&["Alt", "p"]),
            M::action(tr!("act.quick_look"), QuickLook)
                .shortcut(&["space"])
                .icon("quickview")
                .enabled(sel),
            M::action(tr!("act.hidden_items"), ToggleHidden)
                .checked(st.hidden)
                .shortcut(&["Control", "h"]),
            M::separator(),
            M::submenu(tr!("menu.language"), langs).icon("languages"),
            M::submenu(
                tr!("act.open_to"),
                vec![
                    M::action(tr!("place.this_pc"), SetStartThisPc(true)).radio(st.start_this_pc),
                    M::action(tr!("place.home"), SetStartThisPc(false)).radio(!st.start_this_pc),
                ],
            ),
            M::separator(),
            M::action(tr!("act.refresh"), Refresh)
                .shortcut(&["F5"])
                .icon("view-refresh"),
        ],
    );
    let go = M::submenu(
        tr!("menu.go"),
        vec![
            M::action(tr!("act.back"), Back)
                .shortcut(&["Alt", "Left"])
                .icon("go-previous")
                .enabled(st.can_back),
            M::action(tr!("act.forward"), Forward)
                .shortcut(&["Alt", "Right"])
                .icon("go-next")
                .enabled(st.can_forward),
            M::action(tr!("act.up"), Up)
                .shortcut(&["Alt", "Up"])
                .icon("go-up")
                .enabled(st.can_up),
            M::separator(),
            M::action(tr!("place.home"), GoHome)
                .shortcut(&["Alt", "Home"])
                .icon("user-home"),
            M::action(tr!("place.desktop"), GoDesktop).icon("user-desktop"),
            M::action(tr!("place.documents"), GoDocuments).icon("folder-documents"),
            M::action(tr!("place.downloads"), GoDownloads).icon("folder-download"),
            M::action(tr!("place.pictures"), GoPictures).icon("folder-pictures"),
            M::action(tr!("place.this_pc"), GoThisPc).icon("computer"),
            M::action(tr!("place.network"), GoNetwork).icon("network-workgroup"),
            M::action(tr!("place.trash"), GoTrash).icon("user-trash"),
            M::separator(),
            M::action(tr!("act.enter_path"), FocusAddress).shortcut(&["Control", "l"]),
            M::action(tr!("act.search"), FocusSearch)
                .shortcut(&["Control", "f"])
                .icon("edit-find"),
        ],
    );
    let help = M::submenu(
        tr!("menu.help"),
        vec![
            M::action(tr!("act.shortcuts"), Shortcuts).icon("configure-shortcuts"),
            M::action(tr!("act.about"), About).icon("help-about"),
        ],
    );
    vec![file, edit, view, go, help]
}

/// Menu khi không có cửa sổ nào (`desktopmenu`): lấy từ `build`, chỉ giữ các mục mà `keep`
/// nhận, nên sửa `build` thì menu này đổi theo. Bỏ phím tắt: không có cửa sổ để nhận phím.
pub fn build_windowless(st: &MenuState, keep: fn(Action) -> bool) -> Vec<M<Action>> {
    prune(build(st), keep)
}

fn prune(items: Vec<M<Action>>, keep: fn(Action) -> bool) -> Vec<M<Action>> {
    let mut out: Vec<M<Action>> = vec![];
    for mut m in items {
        if m.separator {
            // không để vạch ngăn ở đầu hay hai vạch liền nhau
            if out.last().is_some_and(|l| !l.separator) {
                out.push(m);
            }
            continue;
        }
        m.shortcut = None;
        match m.action {
            Some(a) if keep(a) => out.push(m),
            Some(_) => {}
            None => {
                m.children = prune(m.children, keep);
                if !m.children.is_empty() {
                    out.push(m);
                }
            }
        }
    }
    if out.last().is_some_and(|l| l.separator) {
        out.pop();
    }
    out
}
