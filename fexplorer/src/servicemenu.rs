//! Mục menu chuột phải do ứng dụng khác thêm vào: service menu của KDE (Dolphin cũng đọc).
//!
//! Ứng dụng đặt file `.desktop` (`Type=Service`) vào `$XDG_DATA_DIRS/kio/servicemenus/` (KF6) hoặc
//! `kservices5/ServiceMenus/` (KF5, cũ). Mỗi file khai báo loại tệp áp dụng (`MimeType`), số tệp
//! được chọn (`X-KDE-MinNumberOfUrls`…) và các `[Desktop Action …]` có `Name`, `Icon`, `Exec`.
//! Ví dụ `~/.local/share/kio/servicemenus/hello.desktop`:
//! ```ini
//! [Desktop Entry]
//! Type=Service
//! MimeType=image/*;
//! Actions=hello
//!
//! [Desktop Action hello]
//! Name=Say hello
//! Icon=dialog-information
//! Exec=notify-send Hello %f
//! ```

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use w11ui::xdg;

#[derive(Clone, Debug)]
pub struct ServiceAction {
    pub name: String,
    pub icon: Option<String>,
    exec: String,
    /// Thư mục làm việc (`Path=`), không có thì là thư mục chứa tệp đầu tiên
    workdir: Option<PathBuf>,
}

struct ServiceFile {
    mimes: Vec<String>,
    min: usize,
    max: Option<usize>,
    /// `X-KDE-RequiredNumberOfUrls`: chỉ hiện khi số tệp chọn nằm trong danh sách
    required: Vec<usize>,
    submenu: Option<String>,
    actions: Vec<ServiceAction>,
}

/// Một nhóm mục để vẽ: `submenu` = `None` thì các mục nằm thẳng trong menu chuột phải.
pub struct Group<'a> {
    pub submenu: Option<&'a str>,
    pub actions: Vec<&'a ServiceAction>,
}

#[derive(Default)]
pub struct ServiceMenus {
    files: Vec<ServiceFile>,
}

type Section = HashMap<String, String>;

fn parse_ini(text: &str) -> Vec<(String, Section)> {
    let mut out: Vec<(String, Section)> = vec![];
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            out.push((name.to_string(), Section::new()));
        } else if let (Some((k, v)), Some((_, sec))) = (line.split_once('='), out.last_mut()) {
            sec.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    out
}

fn localized(sec: &Section, key: &str, lang: &str) -> Option<String> {
    let base = lang.split(['_', '-']).next().unwrap_or(lang);
    sec.get(&format!("{key}[{lang}]"))
        .or_else(|| sec.get(&format!("{key}[{base}]")))
        .or_else(|| sec.get(key))
        .cloned()
}

fn list(v: Option<&String>, sep: &[char]) -> Vec<String> {
    v.map(|s| {
        s.split(sep)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect()
    })
    .unwrap_or_default()
}

/// `TryExec`: tên lệnh trong PATH hoặc đường dẫn tuyệt đối phải tồn tại.
fn can_exec(prog: &str) -> bool {
    let p = Path::new(prog);
    if p.is_absolute() {
        return p.exists();
    }
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|d| d.join(prog).is_file()))
}

fn parse_file(path: &Path, lang: &str) -> Option<ServiceFile> {
    let secs = parse_ini(&fs::read_to_string(path).ok()?);
    let main = &secs.iter().find(|(n, _)| n == "Desktop Entry")?.1;
    if main.get("Type").is_some_and(|t| t != "Service")
        || main.get("Hidden").is_some_and(|v| v == "true")
        || main.get("TryExec").is_some_and(|t| !can_exec(t))
    {
        return None;
    }
    let protocols = list(main.get("X-KDE-Protocols"), &[',', ';']);
    if !protocols.is_empty() && !protocols.iter().any(|p| p == "file") {
        return None;
    }
    // KF5 ghi loại tệp vào X-KDE-ServiceTypes cùng "KonqPopupMenu/Plugin"
    let mut mimes = list(main.get("MimeType"), &[';']);
    mimes.extend(
        list(main.get("X-KDE-ServiceTypes"), &[',', ';'])
            .into_iter()
            .chain(list(main.get("ServiceTypes"), &[',', ';']))
            .filter(|t| t.contains('/') && !t.starts_with("KonqPopupMenu")),
    );
    if mimes.is_empty() {
        return None;
    }
    let num = |k: &str| main.get(k).and_then(|v| v.parse::<usize>().ok());
    let workdir = main
        .get("Path")
        .filter(|p| !p.is_empty() && p.as_str() != "/")
        .map(PathBuf::from);
    let actions = list(main.get("Actions"), &[';'])
        .into_iter()
        .filter_map(|id| {
            let sec = &secs
                .iter()
                .find(|(n, _)| *n == format!("Desktop Action {id}"))?
                .1;
            if sec.get("NoDisplay").is_some_and(|v| v == "true")
                || sec.get("TryExec").is_some_and(|t| !can_exec(t))
            {
                return None;
            }
            Some(ServiceAction {
                name: localized(sec, "Name", lang)?,
                icon: sec.get("Icon").filter(|i| !i.is_empty()).cloned(),
                exec: sec.get("Exec")?.clone(),
                workdir: workdir.clone(),
            })
        })
        .collect::<Vec<_>>();
    if actions.is_empty() {
        return None;
    }
    Some(ServiceFile {
        mimes,
        min: num("X-KDE-MinNumberOfUrls").unwrap_or(1),
        max: num("X-KDE-MaxNumberOfUrls"),
        required: list(main.get("X-KDE-RequiredNumberOfUrls"), &[',', ';'])
            .iter()
            .filter_map(|n| n.parse().ok())
            .collect(),
        submenu: localized(main, "X-KDE-Submenu", lang).filter(|s| !s.is_empty()),
        actions,
    })
}

/// `pat` (từ file service menu) khớp với một trong các kiểu MIME của tệp không.
fn mime_matches(pat: &str, cands: &[String], is_dir: bool) -> bool {
    match pat {
        "all/all" | "*" | "*/*" => true,
        "all/allfiles" => !is_dir,
        _ => match pat.strip_suffix("/*") {
            Some(top) => cands.iter().any(|c| c.split('/').next() == Some(top)),
            None => cands.iter().any(|c| c == pat),
        },
    }
}

impl ServiceMenus {
    /// Quét các thư mục service menu; file ở thư mục ưu tiên cao (của người dùng) che file cùng tên.
    pub fn load() -> Self {
        let lang = rust_i18n::locale().to_string();
        let mut seen = HashSet::new();
        let mut files = vec![];
        let roots = std::iter::once(xdg::data_home()).chain(xdg::data_dirs());
        let dirs: Vec<PathBuf> = roots
            .flat_map(|d| {
                [
                    d.join("kio/servicemenus"),
                    d.join("kservices5/ServiceMenus"),
                ]
            })
            .collect();
        for dir in dirs {
            let Ok(rd) = fs::read_dir(&dir) else { continue };
            let mut paths: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "desktop"))
                .collect();
            paths.sort();
            for p in paths {
                let Some(name) = p.file_name().map(|n| n.to_os_string()) else {
                    continue;
                };
                if !seen.insert(name) {
                    continue;
                }
                if let Some(f) = parse_file(&p, &lang) {
                    files.push(f);
                }
            }
        }
        Self { files }
    }

    /// Các mục áp dụng cho các tệp đang chọn (tất cả tệp phải hợp), theo nhóm submenu.
    pub fn for_paths(&self, paths: &[PathBuf]) -> Vec<Group<'_>> {
        if paths.is_empty() || self.files.is_empty() {
            return vec![];
        }
        let n = paths.len();
        let info: Vec<(Vec<String>, bool)> = paths
            .iter()
            .map(|p| {
                let mime = xdg::mime_of(p);
                (xdg::mime_with_parents(&mime), mime == "inode/directory")
            })
            .collect();
        let mut groups: Vec<Group> = vec![];
        for f in &self.files {
            if n < f.min
                || f.max.is_some_and(|m| n > m)
                || (!f.required.is_empty() && !f.required.contains(&n))
            {
                continue;
            }
            let ok = info
                .iter()
                .all(|(cands, is_dir)| f.mimes.iter().any(|m| mime_matches(m, cands, *is_dir)));
            if !ok {
                continue;
            }
            let sub = f.submenu.as_deref();
            match groups.iter_mut().find(|g| g.submenu == sub) {
                Some(g) => g.actions.extend(&f.actions),
                None => groups.push(Group {
                    submenu: sub,
                    actions: f.actions.iter().collect(),
                }),
            }
        }
        // các mục thẳng trong menu đứng trước các submenu
        groups.sort_by_key(|g| g.submenu.is_some());
        groups
    }
}

/// Tách dòng `Exec` thành các đối số (ngoặc kép, `\` trong ngoặc kép).
fn split_exec(exec: &str) -> Vec<String> {
    let (mut args, mut cur, mut in_q, mut has) = (vec![], String::new(), false, false);
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                in_q = !in_q;
                has = true;
            }
            '\\' if in_q => cur.extend(chars.next()),
            ' ' | '\t' if !in_q => {
                if has || !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            _ => cur.push(c),
        }
    }
    if has || !cur.is_empty() {
        args.push(cur);
    }
    args
}

/// Dòng lệnh cho một nhóm tệp. `%F %U %N %D` đứng riêng thì thành nhiều đối số; nằm trong một
/// đối số (vd. `--dir=%F`) thì lấy tệp đầu.
fn expand(a: &ServiceAction, files: &[PathBuf]) -> Vec<String> {
    let s = |p: &Path| p.display().to_string();
    let name = |p: &Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default()
    };
    let dir = |p: &Path| p.parent().map(s).unwrap_or_default();
    let one = |c: char, p: &Path| -> String {
        match c {
            'f' | 'F' => s(p),
            'u' | 'U' => xdg::file_uri(p),
            'n' | 'N' => name(p),
            'd' | 'D' => dir(p),
            _ => String::new(),
        }
    };
    let mut out = vec![];
    for arg in split_exec(&a.exec) {
        if let [b'%', c @ (b'F' | b'U' | b'N' | b'D')] = arg.as_bytes() {
            out.extend(files.iter().map(|p| one(*c as char, p)));
            continue;
        }
        if arg == "%i" {
            if let Some(i) = &a.icon {
                out.extend(["--icon".to_string(), i.clone()]);
            }
            continue;
        }
        let mut r = String::new();
        let mut it = arg.chars();
        while let Some(c) = it.next() {
            if c != '%' {
                r.push(c);
                continue;
            }
            match it.next() {
                Some('%') => r.push('%'),
                Some('c') => r.push_str(&a.name),
                Some(c @ ('f' | 'F' | 'u' | 'U' | 'n' | 'N' | 'd' | 'D')) => {
                    if let Some(p) = files.first() {
                        r.push_str(&one(c, p));
                    }
                }
                _ => {}
            }
        }
        if !r.is_empty() {
            out.push(r);
        }
    }
    out
}

/// Chạy mục service menu cho các tệp (tách khỏi tiến trình hiện tại).
pub fn run(a: &ServiceAction, files: &[PathBuf]) -> io::Result<()> {
    // Chỉ có mã một-tệp (%f %u %n %d): chạy một lần cho mỗi tệp
    let plural = ["%F", "%U", "%N", "%D"].iter().any(|c| a.exec.contains(c));
    let groups: Vec<Vec<PathBuf>> = if plural || files.len() <= 1 {
        vec![files.to_vec()]
    } else {
        files.iter().map(|f| vec![f.clone()]).collect()
    };
    for g in groups {
        let argv = expand(a, &g);
        let Some((prog, rest)) = argv.split_first() else {
            continue;
        };
        let mut cmd = Command::new(prog);
        cmd.args(rest);
        let wd = a
            .workdir
            .clone()
            .or_else(|| g.first().and_then(|f| f.parent()).map(Path::to_path_buf));
        if let Some(d) = wd.filter(|d| d.is_dir()) {
            cmd.current_dir(d);
        }
        cmd.process_group(0).spawn()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn act(exec: &str) -> ServiceAction {
        ServiceAction {
            name: "X".into(),
            icon: None,
            exec: exec.into(),
            workdir: None,
        }
    }

    #[test]
    fn expands_codes() {
        let f = [PathBuf::from("/a/b c.txt"), PathBuf::from("/a/d.txt")];
        assert_eq!(
            expand(&act("ghostty --working-directory=%F"), &f[..1]),
            ["ghostty", "--working-directory=/a/b c.txt"]
        );
        assert_eq!(
            expand(&act("\"/opt/x y\" %F"), &f),
            ["/opt/x y", "/a/b c.txt", "/a/d.txt"]
        );
        assert_eq!(
            expand(&act("tool %u"), &f[..1]),
            ["tool", "file:///a/b%20c.txt"]
        );
        assert_eq!(
            expand(&act("tool 100%% %n"), &f[..1]),
            ["tool", "100%", "b c.txt"]
        );
    }

    #[test]
    fn mime_patterns() {
        let png = vec![
            "image/png".to_string(),
            "application/octet-stream".to_string(),
        ];
        assert!(mime_matches("image/*", &png, false));
        assert!(mime_matches("all/allfiles", &png, false));
        assert!(!mime_matches(
            "all/allfiles",
            &["inode/directory".into()],
            true
        ));
        assert!(!mime_matches("text/plain", &png, false));
    }
}
