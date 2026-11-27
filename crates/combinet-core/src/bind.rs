//! Opens TCP connections that leave through one specific adapter.
//!
//! On Windows, binding the source address alone is not enough: the route is
//! still chosen by destination. `IP_UNICAST_IF` pins the socket to the
//! adapter's interface index, so the packets really go out through it.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use tokio::net::{TcpSocket, TcpStream};

pub async fn connect_via(
    if_index: u32,
    local_ip: Ipv4Addr,
    dest: SocketAddrV4,
    timeout: Duration,
) -> io::Result<TcpStream> {
    let socket = TcpSocket::new_v4()?;
    pin_to_interface(&socket, if_index)?;
    socket.bind(SocketAddr::V4(SocketAddrV4::new(local_ip, 0)))?;
    let stream = tokio::time::timeout(timeout, socket.connect(SocketAddr::V4(dest)))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "connect timed out"))??;
    stream.set_nodelay(true).ok();
    Ok(stream)
}

#[cfg(windows)]
fn pin_to_interface(socket: &TcpSocket, if_index: u32) -> io::Result<()> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{IP_UNICAST_IF, IPPROTO_IP, setsockopt};

    // For IPv4, IP_UNICAST_IF takes the index in network byte order.
    let value: u32 = if_index.to_be();
    let rc = unsafe {
        setsockopt(
            socket.as_raw_socket() as usize,
            IPPROTO_IP as i32,
            IP_UNICAST_IF as i32,
            &value as *const u32 as *const u8,
            std::mem::size_of::<u32>() as i32,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
fn pin_to_interface(_socket: &TcpSocket, _if_index: u32) -> io::Result<()> {
    // Binding the source address is enough on macOS; Linux would need
    // SO_BINDTODEVICE. Windows is the supported platform for now.
    Ok(())
}
