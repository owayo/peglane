use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::Path,
    process::Command,
    ptr::{NonNull, null_mut},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Result, ensure};
use windows_sys::Win32::{
    Foundation::{
        ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
        LocalFree,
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
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
    },
    System::{
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId,
            GetNamedPipeServerProcessId, PIPE_NOWAIT, PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES, PeekNamedPipe, SetNamedPipeHandleState,
        },
        Threading::{
            CREATE_NO_WINDOW, GetCurrentProcess, OpenProcess, OpenProcessToken,
            PROCESS_QUERY_LIMITED_INFORMATION,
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

    fn create(&self, name: &[u16], first: bool) -> io::Result<File> {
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
        // the call. Each successful instance is transferred to exactly one File.
        unsafe {
            let pipe = CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | flags,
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
            Ok(File::from_raw_handle(pipe))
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
    next: File,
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
            // SAFETY: next is a live synchronous server pipe. The client may
            // already have connected between CreateNamedPipe and this call.
            let result = check(unsafe { ConnectNamedPipe(self.next.as_raw_handle(), null_mut()) });
            let next = self.security.create(&self.name, false)?;
            let pipe = std::mem::replace(&mut self.next, next);
            if let Err(e) = result {
                match e.raw_os_error().map(|n| n as u32) {
                    Some(ERROR_PIPE_CONNECTED) => {}
                    Some(ERROR_NO_DATA) => continue,
                    _ => return Err(e.into()),
                }
            }
            let mut pid = 0;
            // SAFETY: pid is writable and the server still owns the instance.
            if unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut pid) } != 0
                && pid != 0
                && let Ok(stream) = Stream::new(pipe, 10)
            {
                return Ok((stream, pid));
            }
        }
    }
}

pub(super) fn connect(home: &Path) -> Result<Stream> {
    let sid = current_account()?;
    let name = name(home, &sid)?;
    let deadline = Instant::now() + Duration::from_secs(1);
    let pipe = loop {
        match OpenOptions::new()
            .read(true)
            .write(true)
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
    Ok(Stream::new(pipe, 120)?)
}

// Synchronous named pipes have no read/write timeout. Limit how long an
// abandoned connection can keep a worker or a CLI invocation waiting.
pub(super) struct Stream {
    pipe: File,
    timeout: Duration,
}

impl Stream {
    fn new(pipe: File, seconds: u64) -> io::Result<Self> {
        // SAFETY: this call only changes the mode of the supplied live handle.
        check(unsafe {
            SetNamedPipeHandleState(pipe.as_raw_handle(), &PIPE_NOWAIT, null_mut(), null_mut())
        })?;
        Ok(Self {
            pipe,
            timeout: Duration::from_secs(seconds),
        })
    }

    fn wait(
        &mut self,
        mut operation: impl FnMut(&mut File) -> io::Result<usize>,
    ) -> io::Result<usize> {
        let deadline = Instant::now() + self.timeout;
        loop {
            match operation(&mut self.pipe) {
                Err(e) if e.raw_os_error() == Some(ERROR_NO_DATA as i32) => {}
                Ok(0) => {}
                result => return result,
            }
            // File::read can map a temporarily empty PIPE_NOWAIT pipe and a
            // broken pipe to the same Ok(0). Check liveness before retrying.
            // SAFETY: the pipe is live. No data or counts are requested.
            check(unsafe {
                PeekNamedPipe(
                    self.pipe.as_raw_handle(),
                    null_mut(),
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            })?;
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.wait(|file| file.read(buf))
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        // A nonblocking write larger than the pipe quota can repeatedly make
        // no progress even when the reader is already waiting.
        self.wait(|file| file.write(&buf[..buf.len().min(16384)]))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.pipe.flush()
    }
}

pub(super) fn start_service() -> Result<()> {
    let task = format!("Peglane Daemon {}", current_account()?);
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
