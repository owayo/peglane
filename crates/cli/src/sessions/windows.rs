//! One short-lived process handle per lookup. No command line or handle
//! crosses the boundary of this module.
use std::{
    ffi::OsString,
    mem::size_of,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
};

use sysinfo::{Pid, ProcessRefreshKind, UpdateKind};
use windows_sys::{
    Wdk::System::Threading::{
        NtQueryInformationProcess, ProcessBasicInformation, ProcessCommandLineInformation,
    },
    Win32::{
        Foundation::{FILETIME, HANDLE, LocalFree, UNICODE_STRING, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::{
            GetProcessTimes, OpenProcess, PROCESS_BASIC_INFORMATION,
            PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
            WaitForSingleObject,
        },
        UI::Shell::CommandLineToArgvW,
    },
};

use super::{ProcessInfo, is_runtime, process_provider};

/// None asks the caller to fall back to sysinfo for this PID.
pub(super) fn query(pid: Pid, kind: ProcessRefreshKind) -> Option<ProcessInfo> {
    // SAFETY: on success OpenProcess returns an owned, non-null handle.
    let owned = unsafe {
        let handle = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid.as_u32(),
        );
        if handle.is_null() {
            return None;
        }
        OwnedHandle::from_raw_handle(handle)
    };
    let handle = owned.as_raw_handle();
    let mut times = [FILETIME::default(); 4];
    let [created, exit, kernel, user] = &mut times;
    // SAFETY: the handle has query access and the four outputs are distinct.
    if unsafe { GetProcessTimes(handle, created, exit, kernel, user) } == 0 {
        return None;
    }
    let ticks = u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime);
    let mut info = ProcessInfo {
        started: (ticks / 10_000_000).checked_sub(11_644_473_600)?,
        created: Some(ticks),
        ..Default::default()
    };
    let identify = matches!(kind.cmd(), UpdateKind::Always);
    if identify || matches!(kind.exe(), UpdateKind::Always) {
        let mut path = vec![0; 32768];
        let mut len = path.len() as u32;
        // SAFETY: len is the capacity in WCHARs and the handle is still live.
        if unsafe { QueryFullProcessImageNameW(handle, 0, path.as_mut_ptr(), &mut len) } == 0 {
            return None;
        }
        let exe = PathBuf::from(OsString::from_wide(path.get(..len as usize)?));
        if identify {
            info.parent = Some(parent_pid(handle, pid)?);
            let name = exe.file_name()?;
            let script = if is_runtime(name) {
                Some(script_argument(handle)?)
            } else {
                None
            };
            info.provider = process_provider(name, script.as_deref());
        }
        info.exe = Some(exe);
    }
    // SAFETY: the handle includes SYNCHRONIZE. A signalled process has
    // exited, even if its own exit code happens to be STILL_ACTIVE.
    info.exited = match unsafe { WaitForSingleObject(handle, 0) } {
        WAIT_TIMEOUT => false,
        WAIT_OBJECT_0 => true,
        _ => return None,
    };
    Some(info)
}

fn parent_pid(handle: HANDLE, pid: Pid) -> Option<Pid> {
    let mut basic = PROCESS_BASIC_INFORMATION::default();
    let size = size_of::<PROCESS_BASIC_INFORMATION>() as u32;
    let mut returned = 0;
    // SAFETY: the SDK structure and size match ProcessBasicInformation.
    // Check the actual layout and PID before following the parent link.
    let status = unsafe {
        NtQueryInformationProcess(
            handle,
            ProcessBasicInformation,
            (&raw mut basic).cast(),
            size,
            &mut returned,
        )
    };
    if status != 0 || returned != size || basic.UniqueProcessId != pid.as_u32() as usize {
        return None;
    }
    Some(Pid::from_u32(
        u32::try_from(basic.InheritedFromUniqueProcessId).ok()?,
    ))
}

#[repr(C)]
struct CommandLine {
    header: UNICODE_STRING,
    text: [u16; 32768],
}

// Only Node and Bun need this lookup. Copy argv[1] and discard all other text.
fn script_argument(handle: HANDLE) -> Option<OsString> {
    let mut line = Box::new(CommandLine {
        header: UNICODE_STRING::default(),
        text: [0; 32768],
    });
    let mut returned = 0;
    // SAFETY: the aligned buffer includes the UNICODE_STRING header and
    // enough room for a Windows command line. Never follow an unchecked pointer.
    let status = unsafe {
        NtQueryInformationProcess(
            handle,
            ProcessCommandLineInformation,
            (&raw mut *line).cast(),
            size_of::<CommandLine>() as u32,
            &mut returned,
        )
    };
    let bytes = line.header.Length as usize;
    if status != 0
        || line.header.Buffer != line.text.as_mut_ptr()
        || !bytes.is_multiple_of(2)
        || bytes > line.header.MaximumLength as usize
        || (returned as usize) < size_of::<UNICODE_STRING>() + bytes
    {
        return None;
    }
    line.text[bytes / 2] = 0;
    let mut count = 0;
    // SAFETY: the string is NUL terminated. A successful call returns one
    // allocation containing count pointers and their NUL-terminated strings.
    unsafe {
        let argv = CommandLineToArgvW(line.text.as_ptr(), &mut count);
        if argv.is_null() {
            return None;
        }
        let script = if count >= 2 {
            let arg = *argv.add(1);
            let mut len = 0;
            while *arg.add(len) != 0 {
                len += 1;
            }
            OsString::from_wide(std::slice::from_raw_parts(arg, len))
        } else {
            OsString::new()
        };
        LocalFree(argv.cast());
        Some(script)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_queries_identify_the_current_executable_and_its_parent() {
        let pid = Pid::from_u32(std::process::id());
        let kind = ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::Always)
            .with_cmd(UpdateKind::Always);
        let info = query(pid, kind).expect("direct lookup");
        assert!(!info.exited);
        assert!(info.started > 0 && info.created.is_some());
        assert_eq!(
            info.exe.unwrap().canonicalize().unwrap(),
            std::env::current_exe().unwrap().canonicalize().unwrap()
        );
        assert_ne!(info.parent.unwrap(), pid);
        let times = query(pid, ProcessRefreshKind::nothing()).unwrap();
        assert_eq!(times.created, info.created);
        assert!(times.exe.is_none());
        assert!(query(Pid::from_u32(0), kind).is_none());
    }

    #[test]
    fn reads_only_the_runtime_script_argument() {
        // SAFETY: the pseudo-handle belongs to the current process.
        let handle = unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() };
        assert_eq!(
            script_argument(handle).unwrap(),
            std::env::args_os().nth(1).unwrap_or_default()
        );
    }
}
