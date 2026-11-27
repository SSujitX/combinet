//! UDP sockets that leave through one specific network link, so tunnel
//! traffic goes out every link instead of following the routing table (which
//! points into the tunnel itself while it is up).

use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

use tokio::net::UdpSocket;

/// How to pin a socket to one link.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum LinkBind {
    /// Windows: interface index (for `IP_UNICAST_IF`) and the link's address.
    Interface { index: u32, ip: Ipv4Addr },
    /// Linux: interface name (for `SO_BINDTODEVICE`).
    Device(String),
}

/// A UDP socket bound to `link` and connected to `peer`.
pub fn udp_via(link: &LinkBind, peer: SocketAddr) -> io::Result<UdpSocket> {
    let std_sock = match link {
        LinkBind::Interface { index, ip } => {
            let s = std::net::UdpSocket::bind(SocketAddrV4::new(*ip, 0))?;
            pin_interface(&s, *index)?;
            s
        }
        LinkBind::Device(name) => {
            let s = std::net::UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))?;
            bind_device(&s, name)?;
            s
        }
    };
    std_sock.connect(peer)?;
    std_sock.set_nonblocking(true)?;
    UdpSocket::from_std(std_sock)
}

#[cfg(windows)]
fn pin_interface(s: &std::net::UdpSocket, index: u32) -> io::Result<()> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{IP_UNICAST_IF, IPPROTO_IP, setsockopt};
    // For IPv4, IP_UNICAST_IF takes the index in network byte order.
    let value: u32 = index.to_be();
    let rc = unsafe {
        setsockopt(
            s.as_raw_socket() as usize,
            IPPROTO_IP as i32,
            IP_UNICAST_IF as i32,
            &value as *const u32 as *const u8,
            4,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
fn pin_interface(_s: &std::net::UdpSocket, _index: u32) -> io::Result<()> {
    Ok(())
}

#[cfg(target_os = "linux")]
fn bind_device(s: &std::net::UdpSocket, name: &str) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let rc = unsafe {
        libc::setsockopt(
            s.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_BINDTODEVICE,
            name.as_ptr() as *const libc::c_void,
            name.len() as libc::socklen_t,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn bind_device(_s: &std::net::UdpSocket, name: &str) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!("binding to device {name} is only supported on Linux"),
    ))
}
