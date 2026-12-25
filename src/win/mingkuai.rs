//! Pipe I/O to the Mingkuai server (`mingkuaid`). The message format is in `crate::protocol::mingkuai`.

use anyhow::Result;

use super::pipe::Pipe;
use crate::protocol::mingkuai::{self, Server, parse_mode_reply, pipe_name, watch_mode_request};

fn open() -> Result<Pipe> {
    Pipe::open(&format!(r"\\.\pipe\{}", pipe_name()), "Mingkuai")
}

fn read_reply(pipe: &Pipe) -> Result<Vec<u8>> {
    mingkuai::read_reply(|buffer| pipe.read_exact(buffer))
}

fn call(request: &[u8]) -> Result<Vec<u8>> {
    let pipe = open()?;
    pipe.write(request)?;
    read_reply(&pipe)
}

/// Calls `on_mode` with the mode now and after each change, until the connection fails. It blocks,
/// so run it on its own thread.
pub fn watch(mut on_mode: impl FnMut(bool)) -> Result<()> {
    let pipe = open()?.wait_forever();
    pipe.write(&watch_mode_request())?;
    loop {
        on_mode(parse_mode_reply(&read_reply(&pipe)?)?);
    }
}

/// The requests to the server.
pub const SERVER: Server = Server { call };
