//! The wire format of the Mingkuai server (`mingkuaid`), for reading and setting its
//! Chinese/English mode, and for reading the caret that its text service last saw.
//!
//! The support is on only when `mingkuai_integrate.enabled` is true in `config.toml`. When it is
//! off, Mingkuai counts as an unknown input method.
//!
//! ```text
//! message : length u32 little-endian | that many bytes of JSON
//! request : "get_mode"                       -> {"mode":{"chinese":true}}
//! request : {"set_mode":{"chinese":false}}   -> {"mode":{"chinese":false}}
//! request : "watch_mode"                     -> {"mode":{...}} now and after each change
//! request : "get_caret"                      -> {"caret":{"caret":{"left":10,"top":20,"right":11,
//!                                               "bottom":40,"pid":123,"window":456}}}
//!                                               or {"caret":{"caret":null}}
//! error   : {"error":{"message":"..."}}
//! ```
//!
//! The caret is the insertion point in the application that Mingkuai last typed into, as its text
//! service reports it: screen coordinates with y down from the top of the primary screen, physical
//! pixels on Windows and points on macOS. `pid` is the application's process, and `window` its
//! top-level window on Windows (0 on macOS). The text service reports it on its own as the caret
//! moves, so it is only as fresh as the application's last report.
//!
//! The mode is one mode for all applications. This module builds and parses messages, and runs
//! the watch loop over a platform's connection. The pipe I/O lives in `win::mingkuai`, and the
//! socket I/O of macOS in `mac::mingkuai`.

use std::env;
use std::mem;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::debug;
use crate::hud::ScreenRect;

/// Size of the length before each message, in bytes.
pub const LENGTH_BYTES: usize = 4;
/// Replies longer than this are an error. The server limit is 1 MiB.
pub const MAX_REPLY_LEN: usize = 1 << 20;

/// How long the watch loop waits before it connects again.
const WATCH_RETRY: Duration = Duration::from_secs(5);

static ENABLED: AtomicBool = AtomicBool::new(false);

/// Turns the Mingkuai support on or off, from `mingkuai_integrate.enabled`.
pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

/// Whether the Mingkuai support is on.
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// The pipe name of the server of the current user, without the platform prefix.
pub fn pipe_name() -> String {
    let user = env::var("USERNAME")
        .or_else(|_| env::var("USER"))
        .unwrap_or_default();
    format!("mingkuai-{user}")
}

/// The socket file of the server of the current user on macOS. The server lives in the Application
/// Support folder of the user, with the permissions of the user only.
pub fn socket_path() -> Result<PathBuf> {
    let home = env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home).join("Library/Application Support/Mingkuai/mingkuaid.sock"))
}

/// Reads one reply body: the length prefix, then that many bytes. `read_exact` fills the buffer
/// from the platform's connection.
pub fn read_reply(mut read_exact: impl FnMut(&mut [u8]) -> Result<()>) -> Result<Vec<u8>> {
    let mut prefix = [0u8; LENGTH_BYTES];
    read_exact(&mut prefix)?;
    let mut body = vec![0u8; parse_length(prefix)?];
    read_exact(&mut body)?;
    Ok(body)
}

/// The requests to the server, over a platform's call.
pub struct Server {
    /// Sends one request on a connection of its own and returns the reply body.
    pub call: fn(&[u8]) -> Result<Vec<u8>>,
}

impl Server {
    /// Whether Mingkuai is in Chinese mode. The mode is the same in all applications.
    pub fn is_chinese(&self) -> Result<bool> {
        parse_mode_reply(&(self.call)(&get_mode_request())?)
    }

    /// Puts Mingkuai into Chinese or English mode, in all applications.
    pub fn set_chinese(&self, chinese: bool) -> Result<()> {
        parse_mode_reply(&(self.call)(&set_mode_request(chinese))?).map(|_| ())
    }

    /// The caret that Mingkuai's text service last reported, `None` before its first report.
    pub fn caret(&self) -> Result<Option<Caret>> {
        parse_caret_reply(&(self.call)(&get_caret_request())?)
    }
}

/// Watches the mode over one connection. `watch` is the platform's call that connects, sends
/// `"watch_mode"` and hands each mode to its callback until the connection ends. `last` is the last
/// mode seen, on this connection or one before. The first mode of a connection is the mode at that
/// time, so `on_change` runs for it only when it differs from `last` (the server restarted in
/// another mode). It runs for every later one. Returns when the connection fails or ends.
pub fn watch_changes(
    watch: impl Fn(&mut dyn FnMut(bool)) -> Result<()>,
    on_change: impl Fn(),
    last: &mut Option<bool>,
) -> Result<()> {
    let mut first = true;
    watch(&mut |chinese| {
        debug::log(|| format!("mingkuai mode chinese={chinese} first={first}"));
        let before = last.replace(chinese);
        if !mem::replace(&mut first, false) || before.is_some_and(|before| before != chinese) {
            on_change();
        }
    })
}

/// Runs [`watch_changes`] for good, connecting again 5 seconds after each failure or end, for
/// example while the server is not running. Run it on a thread of its own.
pub fn keep_watching(
    watch: impl Fn(&mut dyn FnMut(bool)) -> Result<()>,
    on_change: impl Fn(),
) -> ! {
    let mut last = None;
    loop {
        if let Err(e) = watch_changes(&watch, &on_change, &mut last) {
            debug::log(|| format!("mingkuai watch: {e:#}"));
        }
        thread::sleep(WATCH_RETRY);
    }
}

/// A complete request asking for the Chinese/English mode.
pub fn get_mode_request() -> Vec<u8> {
    frame(br#""get_mode""#)
}

/// A complete request to get the mode now and after each change. The connection then takes no
/// more requests.
pub fn watch_mode_request() -> Vec<u8> {
    frame(br#""watch_mode""#)
}

/// A complete request asking for the caret that the text service last reported.
pub fn get_caret_request() -> Vec<u8> {
    frame(br#""get_caret""#)
}

/// A complete request setting the Chinese/English mode.
pub fn set_mode_request(chinese: bool) -> Vec<u8> {
    frame(format!(r#"{{"set_mode":{{"chinese":{chinese}}}}}"#).as_bytes())
}

fn frame(json: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(LENGTH_BYTES + json.len());
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(json);
    out
}

/// The size of the reply body that follows a length prefix.
pub fn parse_length(prefix: [u8; LENGTH_BYTES]) -> Result<usize> {
    let len = u32::from_le_bytes(prefix) as usize;
    if len > MAX_REPLY_LEN {
        bail!("Mingkuai reply is too large ({len} bytes)");
    }
    Ok(len)
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Reply {
    Mode { chinese: bool },
    Caret { caret: Option<WireCaret> },
    Error { message: String },
}

#[derive(Deserialize)]
struct WireCaret {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    pid: u32,
    window: u64,
}

/// The caret that Mingkuai's text service last reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caret {
    /// In screen coordinates: physical pixels on Windows, points on macOS.
    pub rect: ScreenRect,
    /// The process of the application.
    pub pid: u32,
    /// The top-level window of the application on Windows, 0 on macOS.
    pub window: u64,
}

fn parse_reply(body: &[u8]) -> Result<Reply> {
    match serde_json::from_slice(body) {
        Ok(Reply::Error { message }) => bail!("Mingkuai server failed: {message}"),
        Ok(reply) => Ok(reply),
        Err(_) => bail!(
            "unexpected Mingkuai reply {}",
            String::from_utf8_lossy(body)
        ),
    }
}

/// Decodes a reply to `get_mode` or `set_mode`: true for Chinese mode.
pub fn parse_mode_reply(body: &[u8]) -> Result<bool> {
    match parse_reply(body)? {
        Reply::Mode { chinese } => Ok(chinese),
        _ => bail!("Mingkuai sent no mode: {}", String::from_utf8_lossy(body)),
    }
}

/// Decodes a reply to `get_caret`. `None` when the text service has reported no caret yet.
pub fn parse_caret_reply(body: &[u8]) -> Result<Option<Caret>> {
    match parse_reply(body)? {
        Reply::Caret { caret } => Ok(caret.map(|c| Caret {
            rect: ScreenRect {
                left: c.left,
                top: c.top,
                right: c.right,
                bottom: c.bottom,
            },
            pid: c.pid,
            window: c.window,
        })),
        _ => bail!("Mingkuai sent no caret: {}", String::from_utf8_lossy(body)),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn requests_are_framed_json() {
        assert_eq!(get_mode_request(), b"\x0a\0\0\0\"get_mode\"");
        assert_eq!(&watch_mode_request()[4..], br#""watch_mode""#);
        let set = set_mode_request(false);
        assert_eq!(&set[4..], br#"{"set_mode":{"chinese":false}}"#);
        assert_eq!(
            parse_length(set[..4].try_into().unwrap()).unwrap(),
            set.len() - 4
        );
        assert!(parse_length((MAX_REPLY_LEN as u32 + 1).to_le_bytes()).is_err());
    }

    #[test]
    fn mode_replies_parse() {
        assert!(parse_mode_reply(br#"{"mode":{"chinese":true}}"#).unwrap());
        assert!(!parse_mode_reply(br#"{"mode":{"chinese":false}}"#).unwrap());
        assert!(parse_mode_reply(br#"{"error":{"message":"no"}}"#).is_err());
        assert!(parse_mode_reply(br#""done""#).is_err());
    }

    #[test]
    fn caret_replies_parse() {
        assert_eq!(&get_caret_request()[4..], br#""get_caret""#);
        let body = br#"{"caret":{"caret":{"left":10,"top":20,"right":11,"bottom":40,"pid":7,"window":9}}}"#;
        let caret = parse_caret_reply(body).unwrap().unwrap();
        assert_eq!(
            (caret.rect.left, caret.rect.bottom, caret.pid, caret.window),
            (10, 40, 7, 9)
        );
        assert_eq!(
            parse_caret_reply(br#"{"caret":{"caret":null}}"#).unwrap(),
            None
        );
        assert!(parse_caret_reply(br#"{"mode":{"chinese":true}}"#).is_err());
        // An older server does not know the request.
        assert!(parse_caret_reply(br#"{"error":{"message":"unknown request"}}"#).is_err());
    }

    #[test]
    fn only_changes_after_the_first_mode_are_reported() {
        let changes = Cell::new(0);
        let watch = |on_mode: &mut dyn FnMut(bool)| {
            for chinese in [true, false, true] {
                on_mode(chinese);
            }
            bail!("connection closed")
        };
        let mut last = None;
        let on_change = || changes.set(changes.get() + 1);
        assert!(watch_changes(watch, on_change, &mut last).is_err());
        assert_eq!(changes.get(), 2);

        // A new connection whose first mode differs from the last one seen reports it as well.
        last = Some(false);
        assert!(watch_changes(watch, on_change, &mut last).is_err());
        assert_eq!(changes.get(), 5);
    }
}
