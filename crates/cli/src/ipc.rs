//! One newline-delimited JSON-RPC request per local connection. Only the OS
//! supplies the peer PID. Never replay an operation after writing any bytes.

use std::{
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

#[cfg(unix)]
#[path = "ipc/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "ipc/windows.rs"]
mod platform;
#[cfg(windows)]
pub use platform::windows_daemon_task_name;

const MAX_FRAME: usize = 32 * 1024 * 1024;
const CHUNK_BYTES: usize = 1024 * 1024;
const MAX_CHUNKS: usize = 256;
const MAX_REPLY: usize = CHUNK_BYTES * MAX_CHUNKS;
const MAX_WORKERS: usize = 64;
type Handler = dyn Fn(u32, &str, Value, &StatusTrace) -> Result<Value> + Send + Sync;

// Only fixed stages and locally generated numbers can reach the log worker.
#[derive(Debug, PartialEq)]
pub(crate) enum StatusStage {
    Received,
    CheckingCaller,
    CallerChecked,
    WaitingForState,
    StateLocked,
    ResolvingSession,
    SessionResolved,
    ObservingRun,
    RunObserved,
    ReadingPeers,
    WaitingForSnapshot,
    SnapshotLocked,
    WritingReply,
    ReplyWritten,
    WriteFailed,
}

type StatusLog = SyncSender<(u64, u128, StatusStage)>;

fn status_log(setting: Option<&str>) -> Option<StatusLog> {
    if setting != Some("1") {
        return None;
    }
    let (tx, rx) = mpsc::sync_channel(1024);
    thread::Builder::new()
        .name("peglane-status-log".into())
        .spawn(move || {
            for (seq, elapsed, stage) in rx {
                let _ = writeln!(
                    std::io::stderr(),
                    "status seq={seq} elapsed_us={elapsed} stage={stage:?}"
                );
            }
        })
        .ok()?;
    Some(tx)
}

#[derive(Default)]
pub(crate) struct StatusTrace<'a>(Option<(&'a StatusLog, u64, Instant)>);

impl<'a> StatusTrace<'a> {
    pub(crate) fn start(method: &Value, log: Option<&'a StatusLog>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let Some(log) = log.filter(|_| method == "whoami") else {
            return Self::default();
        };
        let trace = Self(Some((
            log,
            NEXT.fetch_add(1, Ordering::Relaxed),
            Instant::now(),
        )));
        trace.mark(StatusStage::Received);
        trace
    }

    pub(crate) fn mark(&self, stage: StatusStage) {
        if let Some((log, seq, start)) = self.0 {
            // Never wait on stderr while holding daemon state.
            let _ = log.try_send((seq, start.elapsed().as_micros(), stage));
        }
    }
}

fn read_frame(stream: &mut impl Read) -> Result<Value> {
    read_json_line(&mut BufReader::new(stream))
}

fn read_json_line(stream: &mut impl BufRead) -> Result<Value> {
    let mut data = Vec::new();
    stream
        .take(MAX_FRAME as u64 + 1)
        .read_until(b'\n', &mut data)?;
    ensure!(data.len() <= MAX_FRAME, "IPC message too large");
    ensure!(data.last() == Some(&b'\n'), "incomplete IPC message");
    Ok(serde_json::from_slice(&data)?)
}

fn write_frame(stream: &mut impl Write, message: &Value) -> Result<()> {
    let mut data = serde_json::to_vec(message)?;
    ensure!(data.len() < MAX_FRAME, "IPC message too large");
    data.push(b'\n');
    stream.write_all(&data)?;
    Ok(())
}

// Keep the single-frame fast path. Once it overflows, count the rest without
// retaining a second copy of the snapshot or sending a partial response.
#[derive(Default)]
struct ReplyBuffer {
    data: Vec<u8>,
    size: usize,
}

impl Write for ReplyBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.size = self.size.saturating_add(bytes.len());
        if self.size < MAX_FRAME {
            self.data.extend_from_slice(bytes);
        } else if !self.data.is_empty() {
            self.data = Vec::new();
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn write_reply(stream: &mut impl Write, reply: &Value, accept_chunks: bool) -> Result<()> {
    let mut frame = ReplyBuffer::default();
    serde_json::to_writer(&mut frame, reply)?;
    if frame.size < MAX_FRAME {
        frame.data.push(b'\n');
        stream.write_all(&frame.data)?;
        return Ok(());
    }
    write_large_reply(stream, reply, accept_chunks, frame.size)
}

fn write_large_reply(
    stream: &mut impl Write,
    reply: &Value,
    accept_chunks: bool,
    size: usize,
) -> Result<()> {
    let id = &reply["id"];
    if !accept_chunks || size > MAX_REPLY {
        let message = if size > MAX_REPLY {
            "IPC response exceeds 256 MiB"
        } else {
            "IPC response exceeds 32 MiB. Update the client to receive larger responses."
        };
        return write_frame(stream, &error(id.clone(), -32000, message));
    }
    write_frame(stream, &json!({"jsonrpc":"2.0","id":id,"chunks_v1":size}))?;
    write_chunks(stream, reply, size)
}

// After a negotiated JSON header, carry the original JSON-RPC bytes verbatim.
// Each chunk begins with two big-endian u32s: offset and payload length.
// All but the last are full, so the declared total also bounds the chunk count.
// A final (total, 0) record commits the reply without waiting for socket EOF.
struct Chunks<S> {
    stream: S,
    total: usize,
    offset: usize,
}

impl<S> Chunks<S> {
    fn header(&self) -> [u8; 8] {
        let mut bytes = [0; 8];
        let length = (self.total - self.offset).min(CHUNK_BYTES);
        bytes[..4].copy_from_slice(&(self.offset as u32).to_be_bytes());
        bytes[4..].copy_from_slice(&(length as u32).to_be_bytes());
        bytes
    }

    fn span(&self, requested: usize) -> usize {
        requested
            .min(CHUNK_BYTES - self.offset % CHUNK_BYTES)
            .min(self.total - self.offset)
    }
}

impl<S: Write> Write for Chunks<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.span(buf.len());
        if n != 0 && self.offset.is_multiple_of(CHUNK_BYTES) {
            let header = self.header();
            self.stream.write_all(&header)?;
        }
        self.stream.write_all(&buf[..n])?;
        self.offset += n;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

fn write_chunks(stream: &mut impl Write, reply: &Value, total: usize) -> Result<()> {
    let mut chunks = Chunks {
        stream: BufWriter::new(stream),
        total,
        offset: 0,
    };
    // Serialize the very same response again, never redispatch the request.
    serde_json::to_writer(&mut chunks, reply)?;
    ensure!(chunks.offset == total, "IPC response size changed");
    let terminal = chunks.header();
    chunks.stream.write_all(&terminal)?;
    chunks.flush()?;
    Ok(())
}

impl<S: Read> Chunks<S> {
    fn check_header(&mut self) -> io::Result<()> {
        let mut received = [0; 8];
        self.stream.read_exact(&mut received)?;
        if received != self.header() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid IPC chunk",
            ));
        }
        Ok(())
    }
}

impl<S: Read> Read for Chunks<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.span(buf.len());
        if n != 0 && self.offset.is_multiple_of(CHUNK_BYTES) {
            self.check_header()?;
        }
        self.stream.read_exact(&mut buf[..n])?;
        self.offset += n;
        Ok(n)
    }
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn dispatch(pid: u32, mut request: Value, handler: &Handler, trace: &StatusTrace) -> Value {
    let id = request["id"].clone();
    if request["jsonrpc"] != "2.0"
        || request.get("id").is_none()
        || !(id.is_string() || id.is_number() || id.is_null())
        || !request["method"].is_string()
    {
        return error(Value::Null, -32600, "Invalid Request");
    }
    let params = match request.get_mut("params") {
        Some(p) if p.is_object() => p.take(),
        None => json!({}),
        _ => return error(id, -32602, "Invalid params"),
    };
    match handler(pid, request["method"].as_str().unwrap(), params, trace) {
        Ok(result) => {
            let mut response = json!({"jsonrpc":"2.0","id":id});
            response["result"] = result;
            response
        }
        Err(e) => error(id, -32000, &format!("{e:#}")),
    }
}

fn respond(
    stream: &mut (impl Read + Write),
    pid: u32,
    handler: &Handler,
    log: Option<&StatusLog>,
) -> Result<()> {
    let mut trace = StatusTrace::default();
    let mut accept_chunks = false;
    let response = match read_frame(stream) {
        Ok(request) => {
            accept_chunks = request["accept_chunks"] == true;
            trace = StatusTrace::start(&request["method"], log);
            dispatch(pid, request, handler, &trace)
        }
        Err(_) => error(Value::Null, -32700, "Parse error"),
    };
    trace.mark(StatusStage::WritingReply);
    let result = write_reply(stream, &response, accept_chunks);
    trace.mark(if result.is_ok() {
        StatusStage::ReplyWritten
    } else {
        StatusStage::WriteFailed
    });
    result
}

pub(crate) fn serve(
    home: &Path,
    handler: impl Fn(u32, &str, Value, &StatusTrace) -> Result<Value> + Send + Sync + 'static,
) -> Result<()> {
    let mut listener = platform::Listener::bind(home)?;
    let handler = Arc::new(handler);
    let log = status_log(std::env::var("PEGLANE_TRACE_STATUS").ok().as_deref());
    loop {
        let (mut stream, pid) = listener.accept()?;
        // One Arc per worker plus this listener. Bound both concurrent threads
        // and the number of outstanding Windows pipe instances.
        if Arc::strong_count(&handler) > MAX_WORKERS {
            continue;
        }
        let handler = Arc::clone(&handler);
        let log = log.clone();
        thread::Builder::new()
            .name("peglane-ipc".into())
            .spawn(move || {
                // A client that exits during the operation must not stop the daemon.
                let _ = respond(&mut stream, pid, &*handler, log.as_ref());
            })?;
    }
}

#[derive(Clone, Copy)]
enum ConnectWait {
    Restart,
    #[cfg(windows)]
    Startup,
    #[cfg(windows)]
    Once,
}

// Retry opening the endpoint only. Never repeat a request after writing it.
fn wait_for_connection<T>(wait: ConnectWait, mut open: impl FnMut() -> Result<T>) -> Result<T> {
    let timeout = match wait {
        ConnectWait::Restart => Duration::from_secs(4),
        #[cfg(windows)]
        ConnectWait::Startup => Duration::from_secs(180),
        #[cfg(windows)]
        ConnectWait::Once => return open(),
    };
    let deadline = Instant::now() + timeout;
    loop {
        match open() {
            Ok(connection) => return Ok(connection),
            #[cfg(windows)]
            Err(e) if matches!(wait, ConnectWait::Startup) && !platform::startup_pending(&e) => {
                return Err(e);
            }
            Err(e) if Instant::now() >= deadline => return Err(e),
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    }
}

#[cfg(windows)]
pub(crate) fn check_installed_daemon(wait: bool) -> Result<()> {
    // Setup has already started the task. An ordinary call would try to start
    // it again and could hide a failed launch.
    let wait = if wait {
        ConnectWait::Startup
    } else {
        ConnectWait::Once
    };
    platform::wait_for_installed_daemon(&crate::home()?, wait)
}

fn connect(home: &Path, wait: ConnectWait) -> Result<platform::Stream> {
    let first = match platform::connect(home) {
        Ok(stream) => return Ok(stream),
        Err(e) => e,
    };
    let hint = "Cannot reach the Peglane daemon. Run 'peglane daemon' or reinstall the login task, then retry.";
    if std::env::var_os("PEGLANE_HOME").is_some() || cfg!(any(test, target_os = "linux")) {
        return Err(first.context(hint));
    }
    platform::start_service().with_context(|| format!("{hint} Initial connection: {first:#}"))?;
    wait_for_connection(wait, || platform::connect(home)).context(hint)
}

pub(crate) fn call(home: &Path, method: &str, params: Value) -> Result<Value> {
    request(connect(home, ConnectWait::Restart)?, method, params)
}

/// Only the first desktop snapshot can be waiting for Windows Setup or logon.
/// Keep the normal deadline for later refreshes, actions, CLI and MCP calls.
pub fn initial_snapshot(params: Value) -> Result<Value> {
    #[cfg(windows)]
    let wait = ConnectWait::Startup;
    #[cfg(not(windows))]
    let wait = ConnectWait::Restart;
    request(connect(&crate::home()?, wait)?, "snapshot", params)
}

fn request(mut stream: platform::Stream, method: &str, params: Value) -> Result<Value> {
    let mut request = json!({"jsonrpc":"2.0","id":1,"method":method,"accept_chunks":true});
    request["params"] = params;
    write_frame(&mut stream, &request)?;
    drop(request);
    read_reply(&mut stream)
}

fn read_reply(stream: &mut impl Read) -> Result<Value> {
    // Keep any chunk bytes that arrived in the same read as the header.
    let mut reader = BufReader::new(stream);
    let mut reply = read_json_line(&mut reader).context("Reading daemon response")?;
    if let Some(total) = reply.get("chunks_v1") {
        ensure!(
            reply["jsonrpc"] == "2.0"
                && reply["id"] == 1
                && reply.get("result").is_none()
                && reply.get("error").is_none(),
            "Invalid IPC chunk header"
        );
        let total = total
            .as_u64()
            .filter(|size| (1..=MAX_REPLY as u64).contains(size))
            .context("Invalid IPC response length")? as usize;
        let mut chunks = Chunks {
            stream: reader,
            total,
            offset: 0,
        };
        reply = serde_json::from_reader(BufReader::new(&mut chunks))?;
        ensure!(chunks.offset == total, "Incomplete IPC response");
        chunks.check_header()?;
    }
    ensure!(
        reply["jsonrpc"] == "2.0" && reply["id"] == 1 && reply.get("chunks_v1").is_none(),
        "Invalid IPC response"
    );
    if let Some(e) = reply.get("error") {
        anyhow::bail!("{}", e["message"].as_str().unwrap_or("IPC error"));
    }
    reply
        .get_mut("result")
        .map(Value::take)
        .context("Missing IPC result")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_trace_is_opt_in_and_does_not_block_when_full() {
        assert!(status_log(None).is_none());
        assert!(status_log(Some("true")).is_none());
        assert!(status_log(Some("1")).is_some());
        let (tx, rx) = mpsc::sync_channel(1);
        let other = StatusTrace::start(&json!("board_list"), Some(&tx));
        other.mark(StatusStage::WritingReply);
        assert!(rx.try_recv().is_err());
        let status = StatusTrace::start(&json!("whoami"), Some(&tx));
        status.mark(StatusStage::WritingReply);
        assert_eq!(rx.try_recv().unwrap().2, StatusStage::Received);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn status_trace_reports_reply_writes_without_request_or_error_data() -> Result<()> {
        let (tx, rx) = mpsc::sync_channel(16);
        let mut request = br#"{"jsonrpc":"2.0","id":"private-id","method":"whoami","params":{"cwd":"private-path"}}
"#.to_vec();
        let handler = |_: u32, _: &str, _: Value, _: &StatusTrace| anyhow::bail!("private error");
        respond(
            &mut std::io::Cursor::new(request.clone()),
            42,
            &handler,
            Some(&tx),
        )?;
        // The fixed-size buffer has no room for the reply.
        let mut full = std::io::Cursor::new(request.as_mut_slice());
        assert!(respond(&mut full, 42, &handler, Some(&tx)).is_err());
        let mut previous = 0;
        for end in [StatusStage::ReplyWritten, StatusStage::WriteFailed] {
            let (seq, start, stage) = rx.try_recv()?;
            assert_eq!(stage, StatusStage::Received);
            assert!(seq > previous);
            previous = seq;
            let mut last = start;
            for expected in [StatusStage::WritingReply, end] {
                let (current, elapsed, stage) = rx.try_recv()?;
                assert_eq!((current, stage), (seq, expected));
                assert!(elapsed >= last);
                last = elapsed;
            }
        }
        assert!(rx.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn rejects_malformed_calls_before_dispatch() {
        for request in [
            json!({"id":1,"method":"claim"}),
            json!({"jsonrpc":"2.0","method":1,"id":"a"}),
            json!({"jsonrpc":"2.0","method":"claim","id":{} }),
            json!({"jsonrpc":"2.0","method":"claim","id":1,"params":[]}),
        ] {
            let reply = dispatch(
                42,
                request,
                &|_, _, _, _| panic!("invalid request"),
                &StatusTrace::default(),
            );
            assert!(reply["error"].is_object());
        }
        assert!(read_frame(&mut &b"{}"[..]).is_err());
    }

    #[test]
    fn oversized_card_uses_chunks_only_after_negotiation() -> Result<()> {
        let mut reply = json!({"jsonrpc":"2.0","id":1,"result":{
            "card":{"id":"R1","approval_hash":"revision","thread":[{"note":""}]},
            "missing":[],"external_input":true
        }});
        let overhead = serde_json::to_vec(&reply)?.len();
        let note = "x".repeat(MAX_FRAME - 1 - overhead);
        reply["result"]["card"]["thread"][0]["note"] = Value::String(note);
        write_frame(&mut std::io::sink(), &reply)?;
        let mut wire = Vec::new();
        write_reply(&mut wire, &reply, true)?;
        assert_eq!(wire.len(), MAX_FRAME);
        assert_eq!(wire.last(), Some(&b'\n'));
        wire.clear();
        let Value::String(text) = &mut reply["result"]["card"]["thread"][0]["note"] else {
            unreachable!()
        };
        text.push('!');
        assert!(write_frame(&mut std::io::sink(), &reply).is_err());
        write_reply(&mut wire, &reply, false)?;
        let legacy = read_frame(&mut &wire[..])?;
        assert_eq!(legacy["id"], 1);
        assert_eq!(legacy["error"]["code"], -32000);
        wire.clear();
        let request = json!({
            "jsonrpc":"2.0","id":1,"method":"task_get","accept_chunks":true,"params":{"card":"R1"}
        });
        write_frame(&mut wire, &request)?;
        let start = wire.len();
        let mut stream = std::io::Cursor::new(wire);
        let result = std::sync::Mutex::new(reply["result"].take());
        respond(
            &mut stream,
            42,
            &move |pid, method, params, _| {
                assert_eq!((pid, method), (42, "task_get"));
                assert_eq!(params, json!({"card":"R1"}));
                let value = result.lock().unwrap().take();
                assert!(!value.is_null(), "request was dispatched twice");
                Ok(value)
            },
            None,
        )?;
        let wire = stream.into_inner();
        assert_eq!(read_frame(&mut &wire[start..])?["chunks_v1"], MAX_FRAME);
        let card = read_reply(&mut &wire[start..])?;
        assert_eq!(card["card"]["approval_hash"], "revision");
        let text = card["card"]["thread"][0]["note"].as_str().unwrap();
        assert_eq!(text.len(), MAX_FRAME - overhead);
        assert!(text.ends_with('!'));
        Ok(())
    }

    #[test]
    fn chunk_reader_requires_matching_ids_offsets_lengths_and_terminator() -> Result<()> {
        let mut reply = json!({"jsonrpc":"2.0","id":1,"result":{"cards":[],"cards_version":"v1"}});
        let mut text = "長".repeat(CHUNK_BYTES / 3 + 1);
        text.push_str("\n💡");
        reply["result"]["cards"] = json!([{"id":"R1","body":text},{"id":"R2"}]);
        let size = serde_json::to_vec(&reply)?.len();
        let mut wire = Vec::new();
        write_large_reply(&mut wire, &reply, true, size)?;
        assert_eq!(read_reply(&mut &wire[..])?, reply["result"]);
        let start = wire.iter().position(|b| *b == b'\n').unwrap() + 1;
        let second = start + 8 + CHUNK_BYTES;
        let terminal = wire.len() - 8;
        for at in [start, start + 4, second, second + 4, terminal, terminal + 4] {
            wire[at] ^= 1;
            assert!(read_reply(&mut &wire[..]).is_err(), "corruption at {at}");
            wire[at] ^= 1;
        }
        for cut in [start, second + 8, terminal, wire.len() - 1] {
            assert!(read_reply(&mut &wire[..cut]).is_err(), "cut at {cut}");
        }
        for (outer, inner) in [(1, 2), (2, 1)] {
            let mut invalid = Vec::new();
            write_frame(
                &mut invalid,
                &json!({"jsonrpc":"2.0","id":outer,"chunks_v1":size}),
            )?;
            reply["id"] = json!(inner);
            write_chunks(&mut invalid, &reply, size)?;
            assert!(read_reply(&mut &invalid[..]).is_err());
        }
        let mut invalid = Vec::new();
        write_large_reply(&mut invalid, &reply, true, MAX_REPLY + 1)?;
        assert_eq!(read_frame(&mut &invalid[..])?["error"]["code"], -32000);
        for size in [0, MAX_REPLY + 1] {
            invalid.clear();
            write_frame(
                &mut invalid,
                &json!({"jsonrpc":"2.0","id":1,"chunks_v1":size}),
            )?;
            assert!(read_reply(&mut &invalid[..]).is_err());
        }
        Ok(())
    }

    #[test]
    #[ignore = "measure initial IPC snapshot and reconnect with synthetic cards"]
    fn measure_snapshot_frames() -> Result<()> {
        struct Transfer(platform::Stream, usize);
        impl Write for Transfer {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                let n = self.0.write(buf)?;
                self.1 += n;
                Ok(n)
            }

            fn flush(&mut self) -> io::Result<()> {
                self.0.flush()
            }
        }

        for count in [3_000, 8_192] {
            let home = tempfile::tempdir()?;
            let path = home.path().to_owned();
            let mut response = json!({"jsonrpc":"2.0","id":1,"result":{
                "cards_version":"one","sessions":[],"cards":[]
            }});
            response["result"]["cards"] = Value::Array((0..count).map(|i| {
                json!({"id":format!("R{i}"),"title":"Test","body":"x".repeat(4096),"thread":[]})
            }).collect());
            let (tx, rx) = mpsc::channel();
            let server = thread::spawn(move || -> Result<()> {
                let mut listener = platform::Listener::bind(&path)?;
                tx.send(0)?;
                for _ in 0..2 {
                    let (mut stream, _) = listener.accept()?;
                    let request = read_frame(&mut stream)?;
                    let mut transfer = Transfer(stream, 0);
                    write_reply(&mut transfer, &response, request["accept_chunks"] == true)?;
                    tx.send(transfer.1)?;
                }
                Ok(())
            });
            rx.recv_timeout(Duration::from_secs(10))?;
            for stage in ["initial", "reconnect"] {
                let start = Instant::now();
                let result = call(home.path(), "snapshot", json!({}))?;
                let elapsed = start.elapsed();
                let bytes = rx.recv_timeout(Duration::from_secs(10))?;
                let cards = result["cards"].as_array().unwrap();
                assert_eq!(cards.len(), count);
                assert_eq!(result["cards_version"], "one");
                for (i, card) in cards.iter().enumerate() {
                    assert_eq!(card["id"], format!("R{i}"));
                    assert_eq!(card["body"].as_str().unwrap().len(), 4096);
                }
                eprintln!("{stage}: {count} cards, {bytes} bytes, total={elapsed:?}");
            }
            server.join().unwrap()?;
        }
        Ok(())
    }

    #[test]
    fn local_roundtrip_uses_kernel_pid_and_preserves_unicode() -> Result<()> {
        let home = tempfile::tempdir()?;
        let home_path = home.path().to_owned();
        let (tx, rx) = std::sync::mpsc::channel();
        let server = thread::spawn(move || -> Result<()> {
            let mut listener = platform::Listener::bind(&home_path)?;
            tx.send(())?;
            for _ in 0..2 {
                let (mut stream, pid) = listener.accept()?;
                respond(
                    &mut stream,
                    pid,
                    &|actual, method, params, _| {
                        Ok(json!({"pid":actual,"method":method,"note":params["note"]}))
                    },
                    None,
                )?;
            }
            // A daemon from before negotiation ignores the extra top-level key.
            let (mut stream, _) = listener.accept()?;
            let request = read_frame(&mut stream)?;
            assert_eq!(request["accept_chunks"], true);
            assert_eq!(request["params"], json!({}));
            write_frame(
                &mut stream,
                &json!({"jsonrpc":"2.0","id":1,"result":{"cards":[{"id":"R1"}]}}),
            )?;
            Ok(())
        });
        rx.recv_timeout(Duration::from_secs(10))?;
        for note in ["こんにちは\nPeglane".to_owned(), "長".repeat(65536)] {
            let reply = call(home.path(), "test", json!({"pid":0,"note":note}))?;
            assert_eq!(reply["pid"], std::process::id());
            assert_eq!(reply["method"], "test");
            assert_eq!(reply["note"], note);
        }
        let legacy = call(home.path(), "snapshot", json!({}))?;
        assert_eq!(legacy["cards"][0]["id"], "R1");
        server.join().unwrap()
    }
}
