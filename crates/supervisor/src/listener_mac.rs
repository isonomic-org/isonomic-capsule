// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! macOS: whether a process holds a TCP listener on a port, read from the
//! system's per-process file information (`proc_pidinfo` lists the open
//! files, `proc_pidfdinfo` describes each socket).
//!
//! The system's socket description is declared here with the layout of
//! the system headers (`struct socket_fdinfo`, 792 bytes on 64-bit
//! macOS). The layout is checked when this file is built, on every
//! platform, so a mistake in it fails the build rather than the check.
//! Only the parts read are named; the rest is padding of the same size.

/// `struct proc_fileinfo`.
#[repr(C)]
pub(crate) struct ProcFileInfo {
    pub fi_openflags: u32,
    pub fi_status: u32,
    pub fi_offset: i64,
    pub fi_type: i32,
    pub fi_guardflags: u32,
}

/// `struct vinfo_stat`.
#[repr(C)]
pub(crate) struct VinfoStat {
    pub vst_dev: u32,
    pub vst_mode: u16,
    pub vst_nlink: u16,
    pub vst_ino: u64,
    pub vst_uid: u32,
    pub vst_gid: u32,
    /// Access, change, modification and birth times, each with its
    /// nanoseconds.
    pub vst_times: [i64; 8],
    pub vst_size: i64,
    pub vst_blocks: i64,
    pub vst_blksize: i32,
    pub vst_flags: u32,
    pub vst_gen: u32,
    pub vst_rdev: u32,
    pub vst_qspare: [i64; 2],
}

/// `struct sockbuf_info`.
#[repr(C)]
pub(crate) struct SockbufInfo {
    pub counts: [u32; 5],
    pub sbi_flags: i16,
    pub sbi_timeo: i16,
}

/// The IPv6 part of `struct in_sockinfo`.
#[repr(C)]
pub(crate) struct InV6 {
    pub in6_hlim: u8,
    pub in6_cksum: i32,
    pub in6_ifindex: u16,
    pub in6_hops: i16,
}

/// `struct in_sockinfo`.
#[repr(C)]
pub(crate) struct InSockinfo {
    pub insi_fport: i32,
    /// The local port, in network byte order.
    pub insi_lport: i32,
    pub insi_gencnt: u64,
    pub insi_flags: u32,
    pub insi_flow: u32,
    pub insi_vflag: u8,
    pub insi_ip_ttl: u8,
    pub rfu_1: u32,
    pub insi_faddr: [u32; 4],
    pub insi_laddr: [u32; 4],
    pub insi_v4_tos: u8,
    pub insi_v6: InV6,
}

/// `struct tcp_sockinfo`.
#[repr(C)]
pub(crate) struct TcpSockinfo {
    pub tcpsi_ini: InSockinfo,
    pub tcpsi_state: i32,
    pub tcpsi_timer: [i32; 4],
    pub tcpsi_mss: i32,
    pub tcpsi_flags: u32,
    pub rfu_1: u32,
    pub tcpsi_tp: u64,
}

/// The union of protocol descriptions in `struct socket_info`; its
/// largest member (the Unix-socket one) is 528 bytes.
#[repr(C)]
pub(crate) union SoiProto {
    pub pri_tcp: std::mem::ManuallyDrop<TcpSockinfo>,
    pub size: [u64; 66],
}

/// `struct socket_info`.
#[repr(C)]
pub(crate) struct SocketInfo {
    pub soi_stat: VinfoStat,
    pub soi_so: u64,
    pub soi_pcb: u64,
    pub soi_type: i32,
    pub soi_protocol: i32,
    pub soi_family: i32,
    /// Options, linger, state, queue lengths and limit, timeout, error.
    pub soi_shorts: [i16; 8],
    pub soi_oobmark: u32,
    pub soi_rcv: SockbufInfo,
    pub soi_snd: SockbufInfo,
    pub soi_kind: i32,
    pub rfu_1: u32,
    pub soi_proto: SoiProto,
}

/// `struct socket_fdinfo`.
#[repr(C)]
pub(crate) struct SocketFdinfo {
    pub pfi: ProcFileInfo,
    pub psi: SocketInfo,
}

/// `PROC_PIDFDSOCKETINFO`.
pub(crate) const PROC_PIDFDSOCKETINFO: i32 = 3;
/// `SOCKINFO_TCP`.
pub(crate) const SOCKINFO_TCP: i32 = 2;
/// `TSI_S_LISTEN`.
pub(crate) const TSI_S_LISTEN: i32 = 1;

// The layout of the system headers, checked at build time.
const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<ProcFileInfo>() == 24);
    assert!(size_of::<VinfoStat>() == 136);
    assert!(size_of::<SockbufInfo>() == 24);
    assert!(size_of::<InSockinfo>() == 80);
    assert!(offset_of!(InSockinfo, insi_lport) == 4);
    assert!(offset_of!(InSockinfo, insi_vflag) == 24);
    assert!(offset_of!(InSockinfo, insi_laddr) == 48);
    assert!(offset_of!(InSockinfo, insi_v6) == 68);
    assert!(size_of::<TcpSockinfo>() == 120);
    assert!(offset_of!(TcpSockinfo, tcpsi_state) == 80);
    assert!(size_of::<SoiProto>() == 528);
    assert!(offset_of!(SocketInfo, soi_family) == 160);
    assert!(offset_of!(SocketInfo, soi_oobmark) == 180);
    assert!(offset_of!(SocketInfo, soi_rcv) == 184);
    assert!(offset_of!(SocketInfo, soi_kind) == 232);
    assert!(offset_of!(SocketInfo, soi_proto) == 240);
    assert!(size_of::<SocketInfo>() == 768);
    assert!(offset_of!(SocketFdinfo, psi) == 24);
    assert!(size_of::<SocketFdinfo>() == 792);
};

/// The port a socket listens on, if it is a TCP listener.
pub(crate) fn tcp_listen_port(info: &SocketFdinfo) -> Option<u16> {
    if info.psi.soi_kind != SOCKINFO_TCP {
        return None;
    }
    // SAFETY: the kind says the TCP member is the one filled in; every
    // field of it is a plain integer, valid for any bytes.
    let tcp = unsafe { &info.psi.soi_proto.pri_tcp };
    (tcp.tcpsi_state == TSI_S_LISTEN).then(|| u16::from_be(tcp.tcpsi_ini.insi_lport as u16))
}

/// A description with every field zero: a valid value of the type.
pub(crate) fn zeroed() -> SocketFdinfo {
    // SAFETY: every field is an integer or an array of them.
    unsafe { std::mem::zeroed() }
}

/// Whether `pid` holds a TCP listener on `port`: `None` when its open
/// files cannot be listed (it is gone, or not this user's).
#[cfg(target_os = "macos")]
pub(crate) fn listens_on(pid: u32, port: u16) -> Option<bool> {
    use std::mem::size_of;
    let pid = pid as libc::c_int;
    // SAFETY: a null buffer asks for the size the list needs.
    let needed =
        unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
    if needed <= 0 {
        return None;
    }
    // Room for a few files opened since.
    let room = needed as usize / size_of::<libc::proc_fdinfo>() + 16;
    let mut files: Vec<libc::proc_fdinfo> = Vec::with_capacity(room);
    let bytes = (room * size_of::<libc::proc_fdinfo>()) as libc::c_int;
    // SAFETY: the buffer holds `bytes` bytes; the call writes at most that.
    let got = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDLISTFDS,
            0,
            files.as_mut_ptr().cast(),
            bytes,
        )
    };
    if got <= 0 {
        return None;
    }
    // SAFETY: the call wrote `got` bytes of whole entries.
    unsafe { files.set_len(got as usize / size_of::<libc::proc_fdinfo>()) };
    let held = files
        .iter()
        .filter(|f| f.proc_fdtype == libc::PROX_FDTYPE_SOCKET as u32)
        .any(|f| socket(pid, f.proc_fd).and_then(|s| tcp_listen_port(&s)) == Some(port));
    Some(held)
}

/// The description of the socket `fd` of `pid`.
#[cfg(target_os = "macos")]
fn socket(pid: libc::c_int, fd: i32) -> Option<SocketFdinfo> {
    let size = std::mem::size_of::<SocketFdinfo>() as libc::c_int;
    let mut info = zeroed();
    // SAFETY: `info` is `size` bytes; the call writes at most that and
    // says how much it wrote.
    let got = unsafe {
        libc::proc_pidfdinfo(
            pid,
            fd,
            PROC_PIDFDSOCKETINFO,
            (&mut info as *mut SocketFdinfo).cast(),
            size,
        )
    };
    (got == size).then_some(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_tcp_listener_names_its_port() {
        let mut info = zeroed();
        let set = |info: &mut SocketFdinfo, kind: i32, state: i32, port: u16| {
            info.psi.soi_kind = kind;
            // SAFETY: plain integers.
            let tcp = unsafe { &mut info.psi.soi_proto.pri_tcp };
            tcp.tcpsi_state = state;
            // The port's network-order bytes in the field's first two, as
            // the system leaves them: so on little-endian hosts, which is
            // every Mac this runs on.
            tcp.tcpsi_ini.insi_lport = i32::from(port.to_be());
        };
        set(&mut info, SOCKINFO_TCP, TSI_S_LISTEN, 6333);
        assert_eq!(tcp_listen_port(&info), Some(6333));
        set(&mut info, SOCKINFO_TCP, 4, 6333);
        assert_eq!(tcp_listen_port(&info), None, "connected, not listening");
        set(&mut info, 1, TSI_S_LISTEN, 6333);
        assert_eq!(tcp_listen_port(&info), None, "not TCP");
    }

    /// The bytes as the system lays them out (`<sys/proc_info.h>`, 64-bit):
    /// the socket description starts 24 bytes in, its kind is 232 bytes
    /// into it and its protocol part 240; in that part the local port is 4
    /// bytes in (network order) and the TCP state 80. Read through the
    /// declared types, those bytes name the listener's port. The integers
    /// are written in the host's order, which is how the system writes
    /// them; the layout is the one of little-endian hosts, every Mac this
    /// runs on.
    #[test]
    fn the_declared_layout_reads_the_systems_bytes() {
        let mut bytes = [0u8; 792];
        let psi = 24;
        let proto = psi + 240;
        bytes[psi + 232..psi + 236].copy_from_slice(&SOCKINFO_TCP.to_ne_bytes());
        bytes[proto + 80..proto + 84].copy_from_slice(&TSI_S_LISTEN.to_ne_bytes());
        bytes[proto + 4..proto + 6].copy_from_slice(&6333u16.to_be_bytes());
        assert_eq!(std::mem::size_of::<SocketFdinfo>(), bytes.len());
        // SAFETY: the type is made of plain integers, so any 792 bytes are
        // a valid value; the read is unaligned-safe.
        let info: SocketFdinfo = unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast()) };
        assert_eq!(tcp_listen_port(&info), Some(6333));
        bytes[proto + 80..proto + 84].copy_from_slice(&4i32.to_ne_bytes());
        // SAFETY: as above.
        let info: SocketFdinfo = unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast()) };
        assert_eq!(tcp_listen_port(&info), None, "not listening");
    }
}
