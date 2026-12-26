//! One newline-delimited JSON-RPC request per local connection. Only the OS
//! supplies the peer PID. Never replay an operation after writing any bytes.

use std::{
    io::{BufRead, BufReader, Read, Write},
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

const MAX_FRAME: usize = 32 * 1024 * 1024;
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
    let mut data = Vec::new();
    BufReader::new(stream.take(MAX_FRAME as u64 + 1)).read_until(b'\n', &mut data)?;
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
        Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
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
    let response = match read_frame(stream) {
        Ok(request) => {
            trace = StatusTrace::start(&request["method"], log);
            dispatch(pid, request, handler, &trace)
        }
        Err(_) => error(Value::Null, -32700, "Parse error"),
    };
    trace.mark(StatusStage::WritingReply);
    let result = write_frame(stream, &response);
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

fn connect(home: &Path) -> Result<platform::Stream> {
    let first = match platform::connect(home) {
        Ok(stream) => return Ok(stream),
        Err(e) => e,
    };
    let hint = "Cannot reach the Peglane daemon. Run 'peglane daemon' or reinstall the login task, then retry.";
    if std::env::var_os("PEGLANE_HOME").is_some() || cfg!(any(test, target_os = "linux")) {
        return Err(first.context(hint));
    }
    platform::start_service().with_context(|| format!("{hint} Initial connection: {first:#}"))?;
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        thread::sleep(Duration::from_millis(100));
        match platform::connect(home) {
            Ok(stream) => return Ok(stream),
            Err(e) if Instant::now() >= deadline => return Err(e.context(hint)),
            Err(_) => {}
        }
    }
}

pub(crate) fn call(home: &Path, method: &str, params: Value) -> Result<Value> {
    let mut stream = connect(home)?;
    write_frame(
        &mut stream,
        &json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}),
    )?;
    let mut reply = read_frame(&mut stream).context("Reading daemon response")?;
    ensure!(
        reply["jsonrpc"] == "2.0" && reply["id"] == 1,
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
            Ok(())
        });
        rx.recv_timeout(Duration::from_secs(10))?;
        for note in ["こんにちは\nPeglane".to_owned(), "長".repeat(65536)] {
            let reply = call(home.path(), "test", json!({"pid":0,"note":note}))?;
            assert_eq!(reply["pid"], std::process::id());
            assert_eq!(reply["method"], "test");
            assert_eq!(reply["note"], note);
        }
        server.join().unwrap()
    }
}
