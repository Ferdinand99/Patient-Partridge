//! Process entry of the PDF engine. Standard output carries the protocol and nothing else, so
//! this program must never print to it. Everything it has to say goes into a response.

// On Windows the engine has no console: it is started by the app with pipes, and a console
// program that starts without a console (or with a restricted token) fails in its start-up code.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::fs::File;
use std::io::{self, BufWriter, Read};
use std::mem::ManuallyDrop;
use std::process::ExitCode;

use partridge_engine::{parse_args, startup};
use partridge_protocol::{read_frame, wipe_bytes, write_response, Request, Response, ResponseBody};

/// The standard input, read without the buffer of the standard library: a request may hold a
/// password or the needles of a redaction, and a buffer that keeps the last bytes read would keep
/// them. Frames are read straight into the buffers of `read_frame`, which overwrites them.
struct RawInput(ManuallyDrop<File>);

impl RawInput {
    fn new() -> RawInput {
        // SAFETY: the handle of the standard input stays open for the life of the process; the
        // file is never dropped (`ManuallyDrop`), so it is never closed here.
        #[cfg(unix)]
        let file = {
            use std::os::fd::{AsRawFd, FromRawFd};
            unsafe { File::from_raw_fd(io::stdin().as_raw_fd()) }
        };
        #[cfg(windows)]
        let file = {
            use std::os::windows::io::{AsRawHandle, FromRawHandle};
            unsafe { File::from_raw_handle(io::stdin().as_raw_handle()) }
        };
        RawInput(ManuallyDrop::new(file))
    }
}

impl Read for RawInput {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match (&*self.0).read(buf) {
            // A pipe whose other end closed is the end of the input (Windows reports it so).
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(0),
            other => other,
        }
    }
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args_os().skip(1)) {
        Ok(a) => a,
        Err(_) => return ExitCode::from(2),
    };
    let startup::Prepared {
        mut engine,
        protocol,
        ..
    } = startup::prepare(args);
    let mut input = RawInput::new();
    let mut output = BufWriter::new(protocol);

    loop {
        let frame = match read_frame(&mut input) {
            Ok(Some(frame)) => frame,
            // The app closed our input: it is gone or does not need us any more.
            Ok(None) => return ExitCode::SUCCESS,
            Err(_) => return ExitCode::from(3),
        };
        // A request we cannot decode has no id to answer, so the only safe move is to stop.
        let mut frame = frame;
        let decoded = Request::decode(&frame);
        // A frame may hold a password or the needles of a redaction: it is overwritten as soon as
        // the request is read from it.
        wipe_bytes(&mut frame);
        let Ok(request) = decoded else {
            return ExitCode::from(3);
        };
        let id = request.id;
        // A request that takes long says now and then that it is working, so that the app does
        // not take the engine for hung.
        let response = engine.handle_with_progress(request, &mut |done| {
            let _ = write_response(
                &mut output,
                &Response {
                    id,
                    body: ResponseBody::Progress { done },
                },
            );
        });
        if write_response(&mut output, &response).is_err() {
            return ExitCode::from(4);
        }
        // An engine that could not lock itself in has said so; it serves nothing.
        if engine.is_refusing() {
            return ExitCode::from(5);
        }
    }
}
