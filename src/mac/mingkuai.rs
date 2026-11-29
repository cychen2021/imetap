//! Socket I/O to the Mingkuai server (`mingkuaid`). The message format is in `crate::protocol::mingkuai`.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::protocol::mingkuai::{
    Caret, LENGTH_LEN, get_caret_request, get_mode_request, parse_caret_reply, parse_length,
    parse_mode_reply, set_mode_request, socket_path, watch_mode_request,
};

/// How long a call waits for the server. The server answers at once, so this only bounds a hung one.
const CALL_TIMEOUT: Duration = Duration::from_millis(500);
/// How long calls fail at once after one timed out. A reading or a restore makes several calls on
/// the main thread, which also runs the event tap, so waiting for a hung server on each of them
/// would stall the keys long enough for the system to switch the tap off.
const SILENT_PAUSE: Duration = Duration::from_secs(2);

/// Until when calls fail at once, after a call timed out.
static SILENT_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

fn open() -> Result<UnixStream> {
    let path = socket_path()?;
    UnixStream::connect(&path).with_context(|| format!("cannot connect to {}", path.display()))
}

fn read_reply(stream: &mut UnixStream) -> Result<Vec<u8>> {
    let mut prefix = [0u8; LENGTH_LEN];
    stream.read_exact(&mut prefix)?;
    let mut body = vec![0u8; parse_length(prefix)?];
    stream.read_exact(&mut body)?;
    Ok(body)
}

fn call(request: &[u8]) -> Result<Vec<u8>> {
    let silent = SILENT_UNTIL.lock().map(|until| *until).unwrap_or(None);
    if silent.is_some_and(|until| Instant::now() < until) {
        bail!("the Mingkuai server did not answer a moment ago");
    }
    let mut stream = open()?;
    stream.set_read_timeout(Some(CALL_TIMEOUT))?;
    stream.set_write_timeout(Some(CALL_TIMEOUT))?;
    let result = stream
        .write_all(request)
        .map_err(anyhow::Error::from)
        .and_then(|()| read_reply(&mut stream));
    if result.as_ref().is_err_and(timed_out)
        && let Ok(mut until) = SILENT_UNTIL.lock()
    {
        *until = Some(Instant::now() + SILENT_PAUSE);
    }
    result
}

/// Whether an error is a socket timeout, which the system reports as `WouldBlock` or `TimedOut`.
fn timed_out(e: &anyhow::Error) -> bool {
    e.downcast_ref::<io::Error>().is_some_and(|e| {
        matches!(
            e.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        )
    })
}

/// Calls `on_mode` with the mode now and after each change, until the connection fails. It blocks,
/// so run it on its own thread.
pub fn watch(mut on_mode: impl FnMut(bool)) -> Result<()> {
    let mut stream = open()?;
    stream.write_all(&watch_mode_request())?;
    loop {
        on_mode(parse_mode_reply(&read_reply(&mut stream)?)?);
    }
}

/// Whether Mingkuai is in Chinese mode. The mode is the same in all applications.
pub fn is_chinese() -> Result<bool> {
    parse_mode_reply(&call(&get_mode_request())?)
}

/// Puts Mingkuai into Chinese or English mode, in all applications.
pub fn set_chinese(chinese: bool) -> Result<()> {
    parse_mode_reply(&call(&set_mode_request(chinese))?).map(|_| ())
}

/// The caret that Mingkuai's text service last reported, `None` before its first report.
pub fn caret() -> Result<Option<Caret>> {
    parse_caret_reply(&call(&get_caret_request())?)
}
