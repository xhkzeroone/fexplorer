//! Desktop notifications (org.freedesktop.Notifications, Plasma's): a copy, move, delete…
//! that finished in the background says so, also when the window is not in front.

use std::collections::HashMap;
use std::path::PathBuf;

use zbus::zvariant::Value;

const DEST: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

/// Show a notification (on its own thread: the D-Bus calls never hold up the window). With
/// `open`, it has an *Open folder* action (also a click on it) that shows that folder in
/// File Explorer.
pub fn send(summary: String, body: String, open: Option<PathBuf>) {
    let _ = std::thread::Builder::new()
        .name("fexplorer-notify".into())
        .spawn(move || {
            if let Err(e) = run(&summary, &body, open) {
                eprintln!("notification: {e}");
            }
        });
}

fn run(summary: &str, body: &str, open: Option<PathBuf>) -> zbus::Result<()> {
    let conn = zbus::blocking::Connection::session()?;
    let proxy = zbus::blocking::Proxy::new(&conn, DEST, PATH, DEST)?;
    // listen before showing it, so a quick click is not missed
    let signals = open.as_ref().map(|_| proxy.receive_all_signals()).transpose()?;
    let label = tr!("note.open_folder");
    let actions: Vec<&str> = match open {
        Some(_) => vec!["default", &label, "open", &label],
        None => vec![],
    };
    let mut hints: HashMap<&str, Value> = HashMap::new();
    hints.insert("desktop-entry", Value::from(crate::APP_ID));
    let id: u32 = proxy.call(
        "Notify",
        &(
            tr!("app.name"),
            0u32,
            crate::APP_ID,
            summary,
            body,
            actions,
            hints,
            -1i32,
        ),
    )?;
    let (Some(dir), Some(signals)) = (open, signals) else {
        return Ok(());
    };
    // until it is clicked or goes away (Plasma closes it after a while and says so)
    for m in signals {
        let h = m.header();
        match h.member().map(|m| m.as_str()) {
            Some("ActionInvoked") => {
                if let Ok((n, _key)) = m.body().deserialize::<(u32, String)>()
                    && n == id
                {
                    open_dir(dir);
                    break;
                }
            }
            Some("NotificationClosed") => {
                if let Ok((n, _why)) = m.body().deserialize::<(u32, u32)>()
                    && n == id
                {
                    break;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// The folder as a tab in the File Explorer window used last (as `fexplorer DIR` does).
fn open_dir(dir: PathBuf) {
    if let Ok(exe) = std::env::current_exe() {
        use std::os::unix::process::CommandExt;
        let _ = std::process::Command::new(exe)
            .arg(dir)
            .process_group(0)
            .spawn();
    }
}
