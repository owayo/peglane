use std::{
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use serde_json::json;
use windows_sys::Win32::{
    Foundation::FILETIME,
    System::Threading::{GetCurrentProcess, GetProcessIoCounters, GetProcessTimes, IO_COUNTERS},
};

use super::*;
use crate::ipc;

#[test]
fn startup_retries_a_missing_pipe_but_stops_on_access_failure() -> Result<()> {
    let home = tempfile::tempdir()?;
    assert!(wait_for_installed_daemon(home.path(), ipc::ConnectWait::Once).is_err());
    let mut attempts = 0;
    let mut listener = None;
    let _client = ipc::wait_for_connection(ipc::ConnectWait::Startup, || {
        attempts += 1;
        if attempts == 2 {
            listener = Some(Listener::bind(home.path())?);
        }
        connect(home.path())
    })?;
    assert_eq!(attempts, 2);
    let result = ipc::wait_for_connection(ipc::ConnectWait::Startup, || {
        attempts += 1;
        Err::<(), _>(io::Error::from(io::ErrorKind::PermissionDenied).into())
    });
    assert!(result.is_err());
    assert_eq!(attempts, 3);
    Ok(())
}

#[test]
fn msix_clients_start_their_own_daemon_only() {
    let root = Path::new(r"C:\Program Files\WindowsApps\Example_1.0_x64");
    for name in ["peglane.exe", "peglane-desktop.exe"] {
        let cmd = packaged_daemon(root, &root.join(name)).unwrap();
        assert_eq!(cmd.get_program(), root.join("peglane.exe"));
        assert_eq!(cmd.get_current_dir(), Some(root));
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["daemon"]);
        assert!(packaged_daemon(root, &Path::new(r"C:\portable").join(name)).is_none());
    }
}

fn pair() -> Result<(Stream, Stream)> {
    let home = tempfile::tempdir()?;
    let mut listener = Listener::bind(home.path())?;
    // The connection may arrive before the listener calls ConnectNamedPipe.
    let client = connect(home.path())?;
    let (server, pid) = listener.accept()?;
    assert_eq!(pid, std::process::id());
    Ok((client, server))
}

#[test]
fn timed_out_read_does_not_consume_the_next_message() -> Result<()> {
    let (mut client, mut server) = pair()?;
    client.timeout = Duration::from_millis(25);
    let mut buf = [0; 8];
    assert_eq!(
        client.read(&mut buf).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    server.write_all(b"ok")?;
    client.timeout = Duration::from_secs(5);
    assert_eq!(client.read(&mut buf)?, 2);
    assert_eq!(&buf[..2], b"ok");
    Ok(())
}

#[test]
fn stalled_peer_times_out_writes_beyond_the_pipe_capacity() -> Result<()> {
    let (_client, mut server) = pair()?;
    server.timeout = Duration::from_millis(25);
    let data = vec![b'x'; 1024 * 1024];
    assert_eq!(
        server.write_all(&data).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    Ok(())
}

#[test]
fn partial_transfers_preserve_a_response_larger_than_the_pipe() -> Result<()> {
    let (mut client, mut server) = pair()?;
    let response: Vec<u8> = (0..256 * 1024).map(|i| (i % 251) as u8).collect();
    let mut received = vec![0; response.len()];
    let written = server.write(&response)?;
    assert!((1..response.len()).contains(&written));
    let read = client.read(&mut received)?;
    assert!((1..=written).contains(&read));

    thread::scope(|scope| -> io::Result<()> {
        let writer = scope.spawn(|| server.write_all(&response[written..]));
        client.read_exact(&mut received[read..])?;
        writer.join().unwrap()
    })?;
    assert_eq!(received, response);
    Ok(())
}

#[test]
fn disconnect_after_a_partial_reply_does_not_replay_the_request() -> Result<()> {
    let home = tempfile::tempdir()?;
    let path = home.path().to_owned();
    let (ready, listen) = mpsc::channel();
    let server = thread::spawn(move || -> Result<()> {
        let mut listener = Listener::bind(&path)?;
        ready.send(())?;
        let (mut first, _) = listener.accept()?;
        assert_eq!(ipc::read_frame(&mut first)?["method"], "first");
        first.write_all(br#"{"jsonrpc":"2.0","#)?;
        drop(first);

        let (mut next, _) = listener.accept()?;
        assert_eq!(ipc::read_frame(&mut next)?["method"], "next");
        let reply = br#"{"jsonrpc":"2.0","id":1,"result":true}"#;
        next.write_all(reply)?;
        next.write_all(b"\n")?;
        Ok(())
    });
    listen.recv_timeout(Duration::from_secs(10))?;
    assert!(ipc::call(home.path(), "first", json!({})).is_err());
    assert_eq!(ipc::call(home.path(), "next", json!({}))?, true);
    server.join().unwrap()
}

fn counters() -> io::Result<(IO_COUNTERS, u64, u64)> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryProcessCycleTime(process: HANDLE, cycles: *mut u64) -> i32;
    }
    let mut io = IO_COUNTERS::default();
    let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
    let mut cycles = 0;
    // SAFETY: the pseudo-handle stays valid, and all output buffers are writable.
    unsafe {
        let process = GetCurrentProcess();
        check(GetProcessIoCounters(process, &mut io))?;
        check(GetProcessTimes(
            process,
            &mut start,
            &mut end,
            &mut kernel,
            &mut user,
        ))?;
        check(QueryProcessCycleTime(process, &mut cycles))?;
    }
    let ticks = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
    Ok((io, ticks(kernel) + ticks(user), cycles))
}

#[test]
#[ignore = "run alone in release mode for process-wide I/O and CPU measurements"]
fn measure_pipe_roundtrips() -> Result<()> {
    let home = tempfile::tempdir()?;
    let path = home.path().to_owned();
    // serve runs until this isolated test process exits.
    thread::spawn(move || {
        ipc::serve(&path, |_, _, params, _| {
            thread::sleep(Duration::from_millis(params["delay"].as_u64().unwrap()));
            Ok(json!({"ok":true}))
        })
        .unwrap()
    });
    let warmup = Instant::now();
    while ipc::call(home.path(), "probe", json!({"delay":0})).is_err() {
        assert!(warmup.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(10));
    }
    for delay in [0, 250, 1000] {
        let mut reads = Vec::new();
        let mut latency = Vec::new();
        let (_, start_cpu, start_cycles) = counters()?;
        for _ in 0..7 {
            let params = json!({"delay":delay,"pad":" ".repeat(4 - delay.to_string().len())});
            let (before, _, _) = counters()?;
            let start = Instant::now();
            let result = ipc::call(home.path(), "probe", params)?;
            latency.push(start.elapsed());
            let (after, _, _) = counters()?;
            assert_eq!(result["ok"], true);
            assert_eq!(after.ReadTransferCount - before.ReadTransferCount, 121);
            assert_eq!(after.WriteOperationCount - before.WriteOperationCount, 2);
            reads.push(after.ReadOperationCount - before.ReadOperationCount);
        }
        let (_, cpu, cycles) = counters()?;
        reads.sort_unstable();
        latency.sort_unstable();
        println!(
            "delay {delay} ms, reads {reads:?}, latency {latency:?}, total CPU {:?}, {} cycles",
            Duration::from_nanos((cpu - start_cpu) * 100),
            cycles - start_cycles
        );
    }
    Ok(())
}
