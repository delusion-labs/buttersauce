//! Linux SO_PEERCRED extraction for Unix stream sockets.

use std::os::fd::AsRawFd;

#[derive(Debug, Clone, Copy, Default)]
pub struct PeerCred {
    pub pid: i32,
    pub uid: u32,
    pub gid: u32,
}

#[cfg(target_os = "linux")]
pub fn peer_cred_from_raw_fd(fd: i32) -> Option<PeerCred> {
    #[repr(C)]
    struct UCred {
        pid: libc::pid_t,
        uid: libc::uid_t,
        gid: libc::gid_t,
    }
    let mut cred = UCred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<UCred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut _ as *mut libc::c_void,
            &mut len,
        )
    };
    if rc == 0 {
        Some(PeerCred {
            pid: cred.pid,
            uid: cred.uid,
            gid: cred.gid,
        })
    } else {
        None
    }
}

#[cfg(not(target_os = "linux"))]
pub fn peer_cred_from_raw_fd(_fd: i32) -> Option<PeerCred> {
    None
}

pub fn peer_cred_of_stream(stream: &tokio::net::UnixStream) -> Option<PeerCred> {
    peer_cred_from_raw_fd(stream.as_raw_fd())
}
