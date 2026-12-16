//! Bounded workspace-read policy for the experimental Claux worker.
use crate::claux_gate::GateRequest;
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use std::{
    ffi::CString,
    fs::File,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Component, Path},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadInput {
    file_path: String,
    offset: Option<u64>,
    limit: Option<u64>,
}
#[repr(C)]
struct OpenHow {
    flags: u64,
    mode: u64,
    resolve: u64,
}

/// Validate only a regular, single-link file under the pinned workspace. The
/// worker mount must be read-only; hostile concurrent host mutation remains
/// outside this check's guarantees.
pub(crate) fn validate(
    request: &GateRequest,
    workspace: &File,
    device: &str,
    inode: &str,
) -> Result<()> {
    ensure!(
        request.tool == "Read"
            && request.read_only
            && request.proposed_decision != "deny"
            && request.cwd == "/workspace",
        "unsupported worker read"
    );
    let input: ReadInput = serde_json::from_value(request.input.clone())?;
    if let Some(offset) = input.offset {
        ensure!((1..=1_000_000).contains(&offset), "invalid read offset");
    }
    if let Some(limit) = input.limit {
        ensure!((1..=2000).contains(&limit), "invalid read limit");
    }
    ensure!(
        !input.file_path.is_empty() && input.file_path.len() <= 4096,
        "invalid read path"
    );
    let original = Path::new(&input.file_path);
    let relative = if original.is_absolute() {
        original
            .strip_prefix("/workspace")
            .context("path outside workspace")?
    } else {
        original
    };
    ensure!(
        !relative.as_os_str().is_empty()
            && relative
                .components()
                .all(|c| matches!(c, Component::Normal(_))),
        "invalid workspace path"
    );
    let root = workspace.metadata()?;
    ensure!(
        root.is_dir() && root.dev().to_string() == device && root.ino().to_string() == inode,
        "workspace identity changed"
    );
    let file = open_beneath(workspace, relative, libc::O_PATH)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file()
            && metadata.nlink() == 1
            && metadata.len() <= crate::workspace::MAX_READ_BYTES as u64,
        "file is not an eligible bounded regular file"
    );
    Ok(())
}

pub(crate) fn open_beneath(workspace: &File, relative: &Path, flags: i32) -> Result<File> {
    let path = CString::new(relative.as_os_str().as_bytes())?;
    let how = OpenHow {
        flags: (flags | libc::O_CLOEXEC | libc::O_NOFOLLOW) as u64,
        mode: 0,
        resolve: 0x01 | 0x02 | 0x04 | 0x08,
    };
    // SAFETY: the directory fd, C string and open_how buffer remain valid;
    // an unavailable syscall or unsupported resolution mode fails closed.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            workspace.as_raw_fd(),
            path.as_ptr(),
            &how,
            std::mem::size_of::<OpenHow>(),
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    // SAFETY: openat2 returned a fresh file descriptor.
    Ok(unsafe { File::from_raw_fd(fd as i32) })
}
