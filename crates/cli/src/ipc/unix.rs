use std::{
    fs, io,
    os::{
        fd::AsRawFd,
        unix::{
            fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Result, ensure};

pub(super) type Stream = UnixStream;

fn uid() -> libc::uid_t {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

fn socket_path(home: &Path) -> Result<PathBuf> {
    let path = home.join("daemon.sock");
    // macOS allows only 103 bytes of pathname. This can affect temporary
    // PEGLANE_HOME directories and accounts with long non-ASCII names.
    if path.as_os_str().len() <= 103 {
        return Ok(path);
    }
    let key = blake3::hash(home.canonicalize()?.as_os_str().as_encoded_bytes());
    let dir = Path::new("/tmp").join(format!("peglane-{}-{}", uid(), &key.to_hex()[..24]));
    if let Err(e) = fs::DirBuilder::new().mode(0o700).create(&dir)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    let meta = dir.symlink_metadata()?;
    ensure!(
        meta.is_dir() && meta.uid() == uid() && meta.mode() & 0o077 == 0,
        "Insecure local socket directory"
    );
    Ok(dir.join("daemon.sock"))
}

#[cfg(target_os = "macos")]
fn credentials(socket: &Stream) -> io::Result<(libc::uid_t, libc::pid_t)> {
    let fd = socket.as_raw_fd();
    let (mut user, mut group, mut pid) = (0, 0, 0 as libc::pid_t);
    let mut size = size_of::<libc::pid_t>() as libc::socklen_t;
    // SAFETY: fd is borrowed from a live socket and the output buffers have
    // the uid_t, gid_t and pid_t layouts expected by these calls.
    unsafe {
        if libc::getpeereid(fd, &mut user, &mut group) != 0
            || libc::getsockopt(
                fd,
                libc::SOL_LOCAL,
                libc::LOCAL_PEERPID,
                (&raw mut pid).cast(),
                &mut size,
            ) != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok((user, pid))
}

#[cfg(target_os = "linux")]
fn credentials(socket: &Stream) -> io::Result<(libc::uid_t, libc::pid_t)> {
    let mut peer = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut size = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: peer points to a writable ucred of the supplied size.
    let status = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut peer).cast(),
            &mut size,
        )
    };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((peer.uid, peer.pid))
}

pub(super) struct Listener {
    socket: UnixListener,
    path: PathBuf,
}

impl Listener {
    pub(super) fn bind(home: &Path) -> Result<Self> {
        let path = socket_path(home)?;
        // The daemon holds its per-home lock before calling bind. A crashed
        // process leaves the socket behind. Never delete other files or links.
        match path.symlink_metadata() {
            Ok(meta) => {
                ensure!(
                    meta.file_type().is_socket() && meta.uid() == uid(),
                    "Unsafe socket path"
                );
                fs::remove_file(&path)?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let socket = UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        Ok(Self { socket, path })
    }

    pub(super) fn accept(&mut self) -> Result<(Stream, u32)> {
        loop {
            let (socket, _) = match self.socket.accept() {
                Ok(pair) => pair,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted
                    ) =>
                {
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            if let Ok((user, pid)) = credentials(&socket)
                && user == uid()
                && pid > 0
            {
                socket.set_read_timeout(Some(Duration::from_secs(10)))?;
                socket.set_write_timeout(Some(Duration::from_secs(30)))?;
                return Ok((socket, pid as u32));
            }
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub(super) fn connect(home: &Path) -> Result<Stream> {
    let socket = Stream::connect(socket_path(home)?)?;
    ensure!(credentials(&socket)?.0 == uid(), "Unexpected socket owner");
    socket.set_read_timeout(Some(Duration::from_secs(120)))?;
    socket.set_write_timeout(Some(Duration::from_secs(10)))?;
    Ok(socket)
}

pub(super) fn start_service() -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("/bin/launchctl")
            .arg("kickstart")
            .arg(format!("gui/{}/com.owayo.peglane.daemon", uid()))
            .output()?;
        ensure!(
            output.status.success(),
            "launchctl: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}
