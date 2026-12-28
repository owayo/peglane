use std::{
    fs::OpenOptions,
    io::{self, Read, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::Path,
    process::{Command, Stdio},
    ptr::{NonNull, null_mut},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Result, ensure};
use windows_sys::Win32::{
    Foundation::{
        ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE,
        INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SDDL_REVISION_1,
        },
        GetTokenInformation, SECURITY_ATTRIBUTES, SECURITY_MAX_SID_SIZE, TOKEN_QUERY, TOKEN_USER,
        TokenUser,
    },
    Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, ReadFile,
        SECURITY_IDENTIFICATION, WriteFile,
    },
    System::{
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId,
            GetNamedPipeServerProcessId, PIPE_REJECT_REMOTE_CLIENTS, PIPE_UNLIMITED_INSTANCES,
        },
        Threading::{
            CREATE_NO_WINDOW, CreateEventW, GetCurrentProcess, INFINITE, OpenProcess,
            OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            WaitForSingleObject,
        },
    },
};

fn check(status: i32) -> io::Result<()> {
    if status == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Read the account SID, not a possibly shared display or account name.
fn account(process: HANDLE) -> io::Result<String> {
    #[repr(C)]
    struct TokenInfo {
        user: TOKEN_USER,
        sid: [u8; SECURITY_MAX_SID_SIZE as usize],
    }
    // SAFETY: OpenProcessToken creates an owned token. The aligned TokenInfo
    // buffer owns the SID until conversion. The returned wide string is a
    // NUL-terminated LocalAlloc allocation, freed after copying it.
    unsafe {
        let mut token = null_mut();
        check(OpenProcessToken(process, TOKEN_QUERY, &mut token))?;
        let token = OwnedHandle::from_raw_handle(token);
        let mut info = std::mem::MaybeUninit::<TokenInfo>::uninit();
        let mut len = 0;
        check(GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            info.as_mut_ptr().cast(),
            size_of::<TokenInfo>() as u32,
            &mut len,
        ))?;
        let mut text = null_mut();
        check(ConvertSidToStringSidW(
            (*info.as_ptr()).user.User.Sid,
            &mut text,
        ))?;
        let mut chars = 0;
        while *text.add(chars) != 0 {
            chars += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, chars));
        LocalFree(text.cast());
        Ok(sid)
    }
}

fn current_account() -> io::Result<String> {
    // SAFETY: the pseudo-handle stays valid for the current process.
    account(unsafe { GetCurrentProcess() })
}

fn name(home: &Path, sid: &str) -> io::Result<String> {
    let key = blake3::hash(home.canonicalize()?.as_os_str().as_encoded_bytes());
    Ok(format!(r"\\.\pipe\peglane-{sid}-{}", &key.to_hex()[..24]))
}

/// The pipe accepts only local connections by the current user. Keep this
/// descriptor alive while creating each instance of the listening pipe.
struct Security(NonNull<std::ffi::c_void>);

impl Security {
    fn new(sid: &str) -> io::Result<Self> {
        let sddl: Vec<_> = format!("D:P(A;;GA;;;{sid})\0").encode_utf16().collect();
        let mut ptr = null_mut();
        // SAFETY: sddl is NUL-terminated, and ptr receives the allocation.
        unsafe {
            check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut ptr,
                null_mut(),
            ))?;
        }
        Ok(Self(NonNull::new(ptr).ok_or(io::ErrorKind::InvalidData)?))
    }

    fn create(&self, name: &[u16], first: bool) -> io::Result<Stream> {
        let attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0.as_ptr(),
            bInheritHandle: 0,
        };
        let flags = if first {
            FILE_FLAG_FIRST_PIPE_INSTANCE
        } else {
            0
        };
        // SAFETY: name is NUL-terminated, attrs and the descriptor live for
        // the call. Each successful instance is transferred to one OwnedHandle.
        unsafe {
            let pipe = CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | flags,
                PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                65536,
                65536,
                0,
                &attrs,
            );
            if pipe == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            Stream::new(OwnedHandle::from_raw_handle(pipe), 10)
        }
    }
}

impl Drop for Security {
    fn drop(&mut self) {
        // SAFETY: the descriptor came from ConvertStringSecurityDescriptor...
        unsafe {
            LocalFree(self.0.as_ptr());
        }
    }
}

pub(super) struct Listener {
    name: Vec<u16>,
    security: Security,
    next: Stream,
}

impl Listener {
    pub(super) fn bind(home: &Path) -> Result<Self> {
        let sid = current_account()?;
        let name: Vec<u16> = name(home, &sid)?.encode_utf16().chain([0]).collect();
        let security = Security::new(&sid)?;
        let next = security.create(&name, true)?;
        Ok(Self {
            name,
            security,
            next,
        })
    }

    pub(super) fn accept(&mut self) -> Result<(Stream, u32)> {
        loop {
            // A client may connect between CreateNamedPipe and this call.
            let result = self.next.perform(Operation::Connect);
            let next = self.security.create(&self.name, false)?;
            let stream = std::mem::replace(&mut self.next, next);
            if let Err(e) = result {
                match e.raw_os_error().map(|n| n as u32) {
                    Some(ERROR_PIPE_CONNECTED) => {}
                    Some(ERROR_NO_DATA) => continue,
                    _ => return Err(e.into()),
                }
            }
            let mut pid = 0;
            // SAFETY: pid is writable and the server still owns the instance.
            if unsafe { GetNamedPipeClientProcessId(stream.pipe.as_raw_handle(), &mut pid) } != 0
                && pid != 0
            {
                return Ok((stream, pid));
            }
        }
    }
}

pub(super) fn connect(home: &Path) -> Result<Stream> {
    Ok(connect_with_server(home)?.0)
}

pub(super) fn startup_pending(error: &anyhow::Error) -> bool {
    error.downcast_ref::<io::Error>().is_some_and(|e| {
        e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
    })
}

fn connect_with_server(home: &Path) -> Result<(Stream, OwnedHandle)> {
    let sid = current_account()?;
    let name = name(home, &sid)?;
    let deadline = Instant::now() + Duration::from_secs(1);
    let pipe = loop {
        match OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(&name)
        {
            Err(e)
                if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(5));
            }
            result => break result?,
        }
    };
    // Also check the server before sending local data. Pipe names are global
    // and another account could create one while the daemon is stopped.
    // SAFETY: pipe owns a client handle. OpenProcess returns an owned handle
    // on success, and the PID comes from the connected pipe.
    let server = unsafe {
        let mut pid = 0;
        check(GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid))?;
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        OwnedHandle::from_raw_handle(handle)
    };
    ensure!(
        account(server.as_raw_handle())? == sid,
        "Unexpected pipe owner"
    );
    Ok((Stream::new(pipe.into(), 120)?, server))
}

pub(super) fn wait_for_installed_daemon(home: &Path, wait: super::ConnectWait) -> Result<()> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};

    // The listener is bound after initialization. Keep the verified pipe and
    // process handle alive while checking which installation owns the endpoint.
    let (_stream, server) = super::wait_for_connection(wait, || connect_with_server(home))?;
    let mut path = vec![0; 32768];
    let mut len = path.len() as u32;
    // SAFETY: server has query access and len is the buffer capacity in WCHARs.
    unsafe {
        check(QueryFullProcessImageNameW(
            server.as_raw_handle(),
            0,
            path.as_mut_ptr(),
            &mut len,
        ))?;
    }
    let exe = OsString::from_wide(&path[..len as usize]);
    ensure!(
        Path::new(&exe).canonicalize()? == std::env::current_exe()?.canonicalize()?,
        "A different copy of Peglane is running"
    );
    Ok(())
}

// Only one operation can use the pipe and its manual-reset event at a time.
pub(super) struct Stream {
    pipe: OwnedHandle,
    event: OwnedHandle,
    timeout: Duration,
}

enum Operation<'a> {
    Connect,
    Read(&'a mut [u8]),
    Write(&'a [u8]),
}

impl Stream {
    fn new(pipe: OwnedHandle, seconds: u64) -> io::Result<Self> {
        // SAFETY: default security, unnamed event, initially nonsignaled.
        let event = unsafe { CreateEventW(null_mut(), 1, 0, null_mut()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            pipe,
            // SAFETY: CreateEventW returned a fresh, owned event handle.
            event: unsafe { OwnedHandle::from_raw_handle(event) },
            timeout: Duration::from_secs(seconds),
        })
    }

    fn perform(&mut self, operation: Operation<'_>) -> io::Result<usize> {
        let pipe = self.pipe.as_raw_handle();
        let event = self.event.as_raw_handle();
        let mut state = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        let pending = &raw mut state;
        let timeout = match operation {
            Operation::Connect => INFINITE,
            _ => self.timeout.as_millis() as u32,
        };
        // SAFETY: both ends are opened for overlapped I/O. The buffers,
        // handles and OVERLAPPED stay live until completion, even on timeout.
        // Windows resets the event when queuing an operation.
        let started = unsafe {
            match operation {
                Operation::Connect => ConnectNamedPipe(pipe, pending),
                Operation::Read(buf) => ReadFile(
                    pipe,
                    buf.as_mut_ptr(),
                    buf.len().min(u32::MAX as usize) as u32,
                    null_mut(),
                    pending,
                ),
                // Bound each write so a progressing peer gets a fresh timeout
                // even for a frame much larger than the pipe buffer.
                Operation::Write(buf) => WriteFile(
                    pipe,
                    buf.as_ptr(),
                    buf.len().min(16384) as u32,
                    null_mut(),
                    pending,
                ),
            }
        };
        let wait_error = if started == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(error);
            }
            // SAFETY: only this operation can signal the live event.
            match unsafe { WaitForSingleObject(event, timeout) } {
                WAIT_OBJECT_0 => None,
                WAIT_TIMEOUT => Some(io::ErrorKind::TimedOut.into()),
                _ => Some(io::Error::last_os_error()),
            }
        } else {
            None
        };
        // SAFETY: cancellation only requests completion. Drain the operation
        // before releasing the buffers or reusing the event. If completion
        // won the race, report its actual byte count instead of retrying it.
        let mut transferred = 0;
        let result = unsafe {
            if wait_error.is_some() {
                CancelIoEx(pipe, pending);
            }
            check(GetOverlappedResult(pipe, pending, &mut transferred, 1))
        };
        match result {
            Ok(()) => Ok(transferred as usize),
            Err(error) => Err(wait_error.unwrap_or(error)),
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.perform(Operation::Read(buf))
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.perform(Operation::Write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// A terminal can itself be packaged. Only use MSIX startup for a client
// installed in its own package root, never for a portable copy it launched.
fn package_root() -> io::Result<Option<std::path::PathBuf>> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::{
        Foundation::{APPMODEL_ERROR_NO_PACKAGE, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS},
        Storage::Packaging::Appx::GetCurrentPackagePath,
    };

    let mut len = 0;
    // SAFETY: A null buffer requests the required size including the terminator.
    match unsafe { GetCurrentPackagePath(&mut len, null_mut()) } {
        APPMODEL_ERROR_NO_PACKAGE => return Ok(None),
        ERROR_INSUFFICIENT_BUFFER => {}
        code => return Err(io::Error::from_raw_os_error(code as i32)),
    }
    let mut path = vec![0; len as usize];
    // SAFETY: The buffer holds len writable UTF-16 units.
    let code = unsafe { GetCurrentPackagePath(&mut len, path.as_mut_ptr()) };
    if code != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    Ok(Some(OsString::from_wide(&path[..len as usize - 1]).into()))
}

fn packaged_daemon(root: &Path, client: &Path) -> Option<Command> {
    if client.parent()? != root {
        return None;
    }
    let mut daemon = Command::new(root.join("peglane.exe"));
    daemon
        .arg("daemon")
        .current_dir(root)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Some(daemon)
}

pub fn windows_daemon_task_name() -> io::Result<String> {
    Ok(format!("Peglane Daemon {}", current_account()?))
}

pub(super) fn start_service() -> Result<()> {
    if let Some(root) = package_root()?
        && let Some(mut daemon) = packaged_daemon(&root, &std::env::current_exe()?)
    {
        // The existing per-home lock serializes simultaneous first launches.
        // Do not keep the invoking MCP client's stdio pipes open.
        drop(daemon.spawn()?);
        return Ok(());
    }
    let task = windows_daemon_task_name()?;
    let output = Command::new("schtasks.exe")
        .args(["/Run", "/TN", &task])
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    ensure!(
        output.status.success(),
        "schtasks: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

#[cfg(test)]
#[path = "windows_tests.rs"]
mod tests;
