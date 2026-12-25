//! The text cursor of WezTerm, for the tag of `hud.position = "caret"` (`hud.wezterm_caret`).
//!
//! WezTerm exposes its cursor to no caret source of the system, so imetap asks WezTerm itself:
//! `wezterm cli list` gives each pane's size and cursor cell, and `wezterm cli list-clients` the
//! pane that each GUI process focuses. The cell becomes a rectangle in the window from the
//! window's width and bottom edge, assuming WezTerm's default padding: one cell at the left and
//! right and half a cell at the bottom. Whatever is left at the top (the tab bar, the title bar on
//! macOS, the top padding) does not matter, since the panes are measured from the bottom.
//!
//! The CLI talks to the GUI process over `~/.local/share/wezterm/gui-sock-<pid>`, and runs with
//! `--no-auto-start`, since without a GUI it would start a mux server of its own.

use std::env;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

use crate::hud::ScreenRect;

/// How long a `wezterm cli` call may take before it is killed.
const TIMEOUT: Duration = Duration::from_secs(1);

/// One pane of `wezterm cli list --format json`.
#[derive(Debug, Deserialize)]
struct Pane {
    window_id: u64,
    tab_id: u64,
    pane_id: u64,
    size: Size,
    /// The cursor cell, from the top left of the pane's visible area.
    cursor_x: usize,
    cursor_y: usize,
    /// Where the pane starts in its tab, in cells.
    left_col: usize,
    top_row: usize,
}

#[derive(Debug, Deserialize)]
struct Size {
    rows: usize,
    cols: usize,
    pixel_width: usize,
    pixel_height: usize,
}

/// One client of `wezterm cli list-clients --format json`. The GUI process is one.
#[derive(Debug, Deserialize)]
struct Client {
    pid: u32,
    focused_pane_id: Option<u64>,
}

/// The cursor of the focused pane, in WezTerm's pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cursor {
    /// From the left edge of the window.
    left: f64,
    /// From the bottom edge of the window to the top of the cursor cell.
    above_bottom: f64,
    width: f64,
    height: f64,
    /// The width of the window: the panes and the padding.
    window_width: f64,
}

impl Cursor {
    /// The scale from WezTerm's pixels to the units of a window `width` wide, such as points on
    /// macOS. It is off by less than a cell over the whole width, since WezTerm leaves what is
    /// less than a cell at the right.
    pub fn scale_to(&self, width: f64) -> f64 {
        width / self.window_width
    }

    /// The cursor on the screen, for a window whose left edge is at `left` and bottom edge at
    /// `bottom`, with `scale` units of the screen to one pixel of WezTerm.
    pub fn on_screen(&self, left: i32, bottom: i32, scale: f64) -> ScreenRect {
        let x = f64::from(left) + self.left * scale;
        let y = f64::from(bottom) - self.above_bottom * scale;
        ScreenRect {
            left: x.round() as i32,
            top: y.round() as i32,
            right: (x + self.width * scale).round() as i32,
            bottom: (y + self.height * scale).round() as i32,
        }
    }
}

/// The cursor of the pane that the GUI process `pid` focuses, from the output of `list` and
/// `list-clients`.
pub fn cursor(list: &str, clients: &str, pid: u32) -> Result<Cursor> {
    let panes: Vec<Pane> = serde_json::from_str(list).context("bad `wezterm cli list` output")?;
    let clients: Vec<Client> =
        serde_json::from_str(clients).context("bad `wezterm cli list-clients` output")?;
    let focused = clients
        .iter()
        .find(|c| c.pid == pid)
        .and_then(|c| c.focused_pane_id)
        .with_context(|| format!("no WezTerm client with pid {pid}"))?;
    let pane = panes
        .iter()
        .find(|p| p.pane_id == focused)
        .with_context(|| format!("no WezTerm pane {focused}"))?;
    let size = &pane.size;
    if size.rows == 0 || size.cols == 0 {
        bail!("WezTerm pane {focused} has no cells");
    }
    let cell_width = size.pixel_width as f64 / size.cols as f64;
    let cell_height = size.pixel_height as f64 / size.rows as f64;
    // The panes of the tab, split or not, fill the window between the padding.
    let tab = panes
        .iter()
        .filter(|p| p.window_id == pane.window_id && p.tab_id == pane.tab_id);
    let cols = tab.clone().map(|p| p.left_col + p.size.cols).max();
    let rows = tab.map(|p| p.top_row + p.size.rows).max();
    let (cols, rows) = (cols.unwrap_or(size.cols), rows.unwrap_or(size.rows));
    let padding_x = cell_width;
    let padding_bottom = cell_height / 2.0;
    let row = (pane.top_row + pane.cursor_y) as f64;
    Ok(Cursor {
        left: padding_x + (pane.left_col + pane.cursor_x) as f64 * cell_width,
        above_bottom: padding_bottom + (rows as f64 - row) * cell_height,
        width: cell_width,
        height: cell_height,
        window_width: cols as f64 * cell_width + 2.0 * padding_x,
    })
}

/// Asks the WezTerm GUI process `pid`, whose program is `gui`, for the cursor of its focused pane.
/// The `wezterm` program next to `gui` runs `list` and `list-clients` at the same time.
pub fn query(gui: &Path, pid: u32) -> Result<Cursor> {
    let cli = gui.with_file_name(if cfg!(windows) {
        "wezterm.exe"
    } else {
        "wezterm"
    });
    let socket = socket(pid)?;
    let list = spawn(&cli, &socket, "list")?;
    let clients = spawn(&cli, &socket, "list-clients");
    // Both are waited for before a failure returns, so that no child stays a zombie, and they
    // share one deadline.
    let deadline = Instant::now() + TIMEOUT;
    let list = finish(list, deadline);
    let clients = clients.and_then(|child| finish(child, deadline));
    cursor(&list?, &clients?, pid)
}

/// The socket of the GUI process `pid`.
fn socket(pid: u32) -> Result<PathBuf> {
    let home = env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .context("no home directory")?;
    Ok(PathBuf::from(home)
        .join(".local/share/wezterm")
        .join(format!("gui-sock-{pid}")))
}

/// Starts `wezterm cli <command> --format json`, with no console window on Windows.
fn spawn(cli: &Path, socket: &Path, command: &str) -> Result<Child> {
    let mut cmd = Command::new(cli);
    cmd.args(["cli", "--no-auto-start", command, "--format", "json"])
        .env("WEZTERM_UNIX_SOCKET", socket)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use crate::daemon_path::CREATE_NO_WINDOW;
        use std::os::windows::process::CommandExt;
        // imetapd has no console, so a console program would open one.
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.spawn()
        .with_context(|| format!("cannot run {}", cli.display()))
}

/// The output of `child`, which is killed when it still runs at `deadline`.
fn finish(mut child: Child, deadline: Instant) -> Result<String> {
    let mut stdout = child.stdout.take().context("no stdout")?;
    // A thread reads, so that a long output cannot fill the pipe and stall the child.
    let reader = thread::spawn(move || {
        let mut out = String::new();
        stdout.read_to_string(&mut out).map(|_| out)
    });
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("`wezterm cli` took longer than {TIMEOUT:?}");
        }
        thread::sleep(Duration::from_millis(5));
    };
    let out = reader
        .join()
        .map_err(|_| anyhow!("the reader of `wezterm cli` panicked"))??;
    if !status.success() {
        bail!("`wezterm cli` failed with {status}");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window of 3840 by 2088 px with 14 by 31 px cells and a tab bar, as WezTerm printed it.
    const LIST: &str = r#"[
        {"window_id":0,"tab_id":0,"pane_id":0,"workspace":"default",
         "size":{"rows":65,"cols":272,"pixel_width":3808,"pixel_height":2015,"dpi":144},
         "title":"a","cursor_x":3,"cursor_y":60,"cursor_shape":"Default","cursor_visibility":"Visible",
         "left_col":0,"top_row":0,"is_active":true,"is_zoomed":false,"tty_name":null},
        {"window_id":0,"tab_id":1,"pane_id":1,"workspace":"default",
         "size":{"rows":32,"cols":135,"pixel_width":1890,"pixel_height":992,"dpi":144},
         "title":"b","cursor_x":5,"cursor_y":2,"left_col":137,"top_row":33,"is_active":true},
        {"window_id":0,"tab_id":1,"pane_id":2,
         "size":{"rows":65,"cols":136,"pixel_width":1904,"pixel_height":2015,"dpi":144},
         "title":"c","cursor_x":0,"cursor_y":0,"left_col":0,"top_row":0,"is_active":false}
    ]"#;

    fn clients(focused: u64) -> String {
        format!(r#"[{{"username":"u","hostname":"h","pid":57764,"focused_pane_id":{focused}}}]"#)
    }

    #[test]
    fn the_cursor_cell_lands_where_wezterm_draws_it() {
        // The whole window: the padding is 14 px at the left, and 15.5 px at the bottom under 65
        // rows of 31 px, so row 60 starts at 2088 - 15.5 - 5 * 31 = 1917.5.
        let found = cursor(LIST, &clients(0), 57764).unwrap();
        let rect = found.on_screen(0, 2088, 1.0);
        assert_eq!((rect.left, rect.right), (56, 70));
        assert!((rect.top - 1918).abs() <= 1, "{rect:?}");
        assert_eq!(rect.bottom - rect.top, 31);
        // A split: the pane at the bottom right is measured within the tab's 65 rows.
        let rect = cursor(LIST, &clients(1), 57764)
            .unwrap()
            .on_screen(0, 2088, 1.0);
        assert_eq!(rect.left, 14 + (137 + 5) * 14);
        assert!(
            (rect.top - (2088 - 16 - (65 - 35) * 31)).abs() <= 1,
            "{rect:?}"
        );
    }

    #[test]
    fn only_the_client_of_the_window_counts() {
        assert!(cursor(LIST, &clients(0), 1).is_err());
        assert!(cursor(LIST, &clients(9), 57764).is_err());
    }
}
