//! Chỗ mạng ở This PC: ổ mạng đang gắn (cifs/nfs/sshfs của hệ thống, gvfs, kio-fuse) và các
//! địa chỉ đã kết nối bằng "Kết nối ổ mạng", nhớ ở `~/.config/fexplorer/network` (một dòng mỗi
//! chỗ: địa chỉ, tên đăng nhập, đường dẫn cục bộ lần cuối; cách nhau bằng tab). Mật khẩu không
//! lưu: KDE / gvfs tự giữ hoặc hỏi lại.

use crate::fsutil::{self, Drive};
use std::fs;
use std::path::{Path, PathBuf};

/// Ổ mạng được gắn bằng gì (quyết định cách ngắt kết nối).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetKind {
    /// Mount của hệ thống (cifs, nfs, sshfs…): `umount` / `fusermount -u`
    Kernel,
    /// gvfs: `gio mount -u`
    Gvfs,
    /// kio-fuse: không gỡ riêng từng chỗ được, chỉ quên khỏi danh sách
    Kio,
}

#[derive(Clone, Debug)]
pub struct Net {
    /// Địa chỉ, vd. smb://nas/media
    pub url: String,
    pub user: String,
    pub kind: NetKind,
    /// Có trong danh sách đã lưu (quên được)
    pub saved: bool,
}

const CONFIG: &str = "fexplorer/network";

struct Saved {
    url: String,
    user: String,
    path: PathBuf,
}

fn config_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join(CONFIG))
}

fn load() -> Vec<Saved> {
    let Some(txt) = config_path().and_then(|p| fs::read_to_string(p).ok()) else {
        return vec![];
    };
    txt.lines()
        .filter_map(|l| {
            let mut f = l.split('\t');
            let url = f.next()?.trim().to_string();
            (!url.is_empty()).then(|| Saved {
                url,
                user: f.next().unwrap_or("").to_string(),
                path: PathBuf::from(f.next().unwrap_or("")),
            })
        })
        .collect()
}

fn store(v: &[Saved]) {
    let Some(p) = config_path() else { return };
    let _ = fs::create_dir_all(p.parent().unwrap());
    let txt: String = v
        .iter()
        .map(|s| format!("{}\t{}\t{}\n", s.url, s.user, s.path.display()))
        .collect();
    let _ = fs::write(p, txt);
}

/// Nội dung tệp danh sách (để biết khi nào cần quét lại).
pub fn signature() -> String {
    let mut s = config_path()
        .and_then(|p| fs::read_to_string(p).ok())
        .unwrap_or_default();
    for n in gvfs_names() {
        s.push_str(&n);
    }
    s
}

/// Nhớ một chỗ vừa kết nối được (thay chỗ cũ cùng địa chỉ, đưa lên cuối danh sách).
pub fn remember(url: &str, user: &str, path: &Path) {
    let key = norm(url);
    let mut v = load();
    v.retain(|s| norm(&s.url) != key);
    v.push(Saved {
        url: url.trim().to_string(),
        user: user.trim().to_string(),
        path: path.to_path_buf(),
    });
    store(&v);
}

/// Bỏ một chỗ khỏi danh sách đã lưu.
pub fn forget(url: &str) {
    let key = norm(url);
    let mut v = load();
    v.retain(|s| norm(&s.url) != key);
    store(&v);
}

/// So sánh địa chỉ: bỏ tên đăng nhập, chữ thường ở scheme và máy, bỏ `/` cuối.
fn norm(url: &str) -> String {
    let url = url.trim().trim_end_matches('/');
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_lowercase();
    };
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let host = host.rsplit('@').next().unwrap_or(host);
    format!(
        "{}://{}{}",
        scheme.to_lowercase(),
        host.to_lowercase(),
        path
    )
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%')
            .then(|| b.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        if let Some(x) = hex {
            out.push(x);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Tên hiện ra: "thư-mục (máy)" như Windows, hay chỉ tên máy.
pub fn label(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let host = host.rsplit('@').next().unwrap_or(host);
    match path.trim_end_matches('/').rsplit('/').next() {
        Some(last) if !last.is_empty() => format!("{} ({host})", percent_decode(last)),
        _ => host.to_string(),
    }
}

/// Mount của hệ thống trong /proc/mounts -> địa chỉ, nếu là ổ mạng.
fn kernel_url(fstype: &str, src: &str) -> Option<String> {
    match fstype {
        // //nas/share
        "cifs" | "smb3" => Some(format!("smb:{}", src.replace('\\', "/"))),
        // nas:/export
        "nfs" | "nfs4" => {
            let (h, p) = src.split_once(':')?;
            Some(format!("nfs://{h}{p}"))
        }
        // user@host:/path
        "fuse.sshfs" => {
            let (h, p) = src.split_once(':')?;
            let p = if p.starts_with('/') {
                p.to_string()
            } else {
                format!("/{p}")
            };
            Some(format!("sftp://{h}{p}"))
        }
        // https://host/path
        "davfs" | "fuse.davfs2" => Some(src.replacen("http", "dav", 1)),
        _ => None,
    }
}

fn gvfs_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").map(|d| PathBuf::from(d).join("gvfs"))
}

fn gvfs_names() -> Vec<String> {
    let Some(d) = gvfs_dir() else { return vec![] };
    // chỉ đọc danh sách khi gvfsd-fuse đang gắn (không thì thư mục trống, không chạm mạng)
    if !is_mount_point(&d) {
        return vec![];
    }
    let mut v: Vec<String> = fs::read_dir(d)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

/// Tên thư mục của gvfs ("smb-share:server=nas,share=media") -> địa chỉ.
fn gvfs_url(name: &str) -> Option<String> {
    let (typ, args) = name.split_once(':')?;
    let get = |k: &str| {
        args.split(',')
            .find_map(|kv| kv.strip_prefix(k)?.strip_prefix('='))
            .map(percent_decode)
    };
    let host = get("host").or_else(|| get("server"))?;
    let user = get("user").map(|u| format!("{u}@")).unwrap_or_default();
    let port = get("port").map(|p| format!(":{p}")).unwrap_or_default();
    let prefix = get("prefix").unwrap_or_default();
    Some(match typ {
        "smb-share" => format!("smb://{user}{host}/{}", get("share")?),
        "sftp" | "ftp" | "ftps" | "nfs" => format!("{typ}://{user}{host}{port}{prefix}"),
        "dav" => {
            let s = if get("ssl").as_deref() == Some("true") {
                "davs"
            } else {
                "dav"
            };
            format!("{s}://{user}{host}{port}{prefix}")
        }
        _ => return None,
    })
}

fn is_mount_point(p: &Path) -> bool {
    let want = p.display().to_string().replace(' ', "\\040");
    fs::read_to_string("/proc/mounts")
        .unwrap_or_default()
        .lines()
        .any(|l| l.split_whitespace().nth(1) == Some(want.as_str()))
}

/// Thư mục gốc kio-fuse (`…/kio-fuse-XXXX`) chứa `p`, nếu có.
fn kio_base(p: &Path) -> Option<PathBuf> {
    p.ancestors()
        .find(|a| {
            a.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("kio-fuse-"))
        })
        .map(Path::to_path_buf)
}

fn drive(url: String, user: String, kind: NetKind, mount: Option<PathBuf>, fstype: &str) -> Drive {
    Drive {
        device: format!("net:{}", norm(&url)),
        label: label(&url),
        mounted: mount.is_some(),
        mount: mount.unwrap_or_default(),
        fstype: fstype.to_string(),
        // không hỏi dung lượng: statvfs trên ổ mạng có thể treo khi máy chủ mất
        total: 0,
        free: 0,
        removable: false,
        disk: String::new(),
        phone: None,
        net: Some(Net {
            url,
            user,
            kind,
            saved: false,
        }),
    }
}

/// Ổ mạng: đang gắn trước (hệ thống, gvfs), rồi các chỗ đã lưu (kio-fuse còn gắn thì là đã
/// kết nối, không thì hiện mờ, bấm để kết nối lại).
pub fn drives() -> Vec<Drive> {
    let mut out: Vec<Drive> = vec![];
    let mounts = fs::read_to_string("/proc/mounts").unwrap_or_default();
    for line in mounts.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 3 {
            continue;
        }
        let src = f[0].replace("\\040", " ");
        if let Some(url) = kernel_url(f[2], &src) {
            let m = PathBuf::from(f[1].replace("\\040", " "));
            out.push(drive(url, String::new(), NetKind::Kernel, Some(m), f[2]));
        }
    }
    if let Some(gd) = gvfs_dir() {
        for n in gvfs_names() {
            if let Some(url) = gvfs_url(&n) {
                let typ = url.split("://").next().unwrap_or("").to_string();
                out.push(drive(
                    url,
                    String::new(),
                    NetKind::Gvfs,
                    Some(gd.join(&n)),
                    &typ,
                ));
            }
        }
    }
    let kio = fsutil::net_backend() == Some(fsutil::NetBackend::KioFuse);
    for s in load() {
        let key = norm(&s.url);
        if let Some(d) = out.iter_mut().find(|d| d.device == format!("net:{key}")) {
            if let Some(n) = &mut d.net {
                n.saved = true;
                n.user = s.user.clone();
            }
            continue;
        }
        let typ = s.url.split("://").next().unwrap_or("").to_string();
        let (kind, mount) = if kio {
            // kio-fuse còn chạy (cùng thư mục gốc) thì chỗ đã gắn vẫn còn
            let alive = kio_base(&s.path).is_some_and(|b| is_mount_point(&b));
            (NetKind::Kio, alive.then(|| s.path.clone()))
        } else {
            (NetKind::Gvfs, None)
        };
        let mut d = drive(s.url, s.user, kind, mount, &typ);
        if let Some(n) = &mut d.net {
            n.saved = true;
        }
        out.push(d);
    }
    out.sort_by_key(|d| d.label.to_lowercase());
    out
}

/// Ngắt kết nối một ổ mạng đang gắn.
pub fn disconnect(d: &Drive) -> Result<(), String> {
    let Some(n) = &d.net else { return Ok(()) };
    let run = |cmd: &str, args: &[&std::ffi::OsStr]| -> Result<(), String> {
        let o = std::process::Command::new(cmd)
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("{cmd}: {e}"))?;
        if o.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&o.stderr).trim().to_string())
        }
    };
    let m = d.mount.as_os_str();
    match n.kind {
        NetKind::Kernel if d.fstype.starts_with("fuse.") => run("fusermount3", &["-u".as_ref(), m])
            .or_else(|_| run("fusermount", &["-u".as_ref(), m])),
        NetKind::Kernel => run("umount", &[m]),
        NetKind::Gvfs => run("gio", &["mount".as_ref(), "-u".as_ref(), m]),
        NetKind::Kio => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(label("smb://nas/media"), "media (nas)");
        assert_eq!(label("sftp://alex@box/home/alex/"), "alex (box)");
        assert_eq!(label("ftp://host"), "host");
        assert_eq!(norm("SMB://Alex@NAS/Media/"), "smb://nas/Media");
        assert_eq!(
            gvfs_url("smb-share:server=nas,share=media").as_deref(),
            Some("smb://nas/media")
        );
        assert_eq!(
            gvfs_url("sftp:host=box,user=alex").as_deref(),
            Some("sftp://alex@box")
        );
        assert_eq!(
            gvfs_url("dav:host=h,ssl=true,prefix=%2Fdav").as_deref(),
            Some("davs://h/dav")
        );
        assert_eq!(gvfs_url("mtp:host=phone"), None);
        assert_eq!(percent_decode("a%2Fb%é%"), "a/b%é%");
        assert_eq!(
            kernel_url("cifs", "//nas/share").as_deref(),
            Some("smb://nas/share")
        );
        assert_eq!(
            kernel_url("nfs4", "nas:/export").as_deref(),
            Some("nfs://nas/export")
        );
        assert_eq!(
            kernel_url("fuse.sshfs", "a@b:/x").as_deref(),
            Some("sftp://a@b/x")
        );
        assert_eq!(kernel_url("ext4", "/dev/sda1"), None);
    }
}
