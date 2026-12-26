//! One newline-delimited JSON-RPC request per local connection. Only the OS
//! supplies the peer PID. Never replay an operation after writing any bytes.

use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    sync::Arc,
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
type Handler = dyn Fn(u32, &str, Value) -> Result<Value> + Send + Sync;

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

fn dispatch(pid: u32, mut request: Value, handler: &Handler) -> Value {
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
    match handler(pid, request["method"].as_str().unwrap(), params) {
        Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
        Err(e) => error(id, -32000, &format!("{e:#}")),
    }
}

pub(crate) fn serve(
    home: &Path,
    handler: impl Fn(u32, &str, Value) -> Result<Value> + Send + Sync + 'static,
) -> Result<()> {
    let mut listener = platform::Listener::bind(home)?;
    let handler = Arc::new(handler);
    loop {
        let (mut stream, pid) = listener.accept()?;
        // One Arc per worker plus this listener. Bound both concurrent threads
        // and the number of outstanding Windows pipe instances.
        if Arc::strong_count(&handler) > MAX_WORKERS {
            continue;
        }
        let handler = Arc::clone(&handler);
        thread::Builder::new()
            .name("peglane-ipc".into())
            .spawn(move || {
                let response = match read_frame(&mut stream) {
                    Ok(request) => dispatch(pid, request, &*handler),
                    Err(_) => error(Value::Null, -32700, "Parse error"),
                };
                // A client that exits during the operation must not stop the daemon.
                let _ = write_frame(&mut stream, &response);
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
    fn rejects_malformed_calls_before_dispatch() {
        for request in [
            json!({"id":1,"method":"claim"}),
            json!({"jsonrpc":"2.0","method":1,"id":"a"}),
            json!({"jsonrpc":"2.0","method":"claim","id":{} }),
            json!({"jsonrpc":"2.0","method":"claim","id":1,"params":[]}),
        ] {
            let reply = dispatch(42, request, &|_, _, _| panic!("invalid request"));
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
                let request = read_frame(&mut stream)?;
                let reply = dispatch(pid, request, &|actual, method, params| {
                    Ok(json!({"pid":actual,"method":method,"note":params["note"]}))
                });
                write_frame(&mut stream, &reply)?;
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
