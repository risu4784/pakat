use std::path::Path;

/// Reject reparse points in every existing path component, including junctions.
pub fn reject_links(path: &Path) -> std::io::Result<()> {
    let absolute = std::path::absolute(path)?;
    let mut current = std::path::PathBuf::new();
    for component in absolute.components() {
        current.push(component);
        let meta = match std::fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        #[cfg(windows)]
        let reparse = {
            use std::os::windows::fs::MetadataExt;
            meta.file_attributes() & 0x400 != 0
        };
        #[cfg(not(windows))]
        let reparse = meta.file_type().is_symlink();
        if reparse {
            return Err(std::io::Error::other(format!(
                "Links and junctions are not allowed: {}",
                current.display()
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn rejects_junctions_in_tool_paths() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        assert!(super::reject_links(&real.join("ffmpeg.exe")).is_ok());
        #[cfg(windows)]
        {
            let link = dir.path().join("linked");
            // Junction creation does not require developer mode or administrator privileges.
            let result = std::os::windows::fs::symlink_dir(&real, &link);
            if result.is_ok() {
                assert!(super::reject_links(&link.join("ffmpeg.exe")).is_err());
                std::fs::remove_dir(link).unwrap();
            }
        }
    }
}

#[cfg(windows)]
pub fn initialize() -> std::io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::{JobObjects::*, LibraryLoader::*, Threading::*};
    // SAFETY: constants and structures follow the Win32 ABI; owned handle is non-inheritable.
    unsafe {
        if SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if raw.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(raw);
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        // Descendants inherit membership atomically. Only the verified updater restart
        // explicitly requests breakaway so it can survive the old process exiting.
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        if SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            &limits as *const _ as *const _,
            std::mem::size_of_val(&limits) as u32,
        ) == 0
            || AssignProcessToJobObject(job.as_raw_handle(), GetCurrentProcess()) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }
}
