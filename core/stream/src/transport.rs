//! UDP sockets of a session: bound, connected to the host and sized for their traffic.
use anyhow::Result;
use socket2::{Domain, Protocol, Socket, Type};
use std::{
    io::ErrorKind,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket},
    time::Duration,
};

pub(crate) fn socket(remote: SocketAddr, buffer: usize) -> Result<UdpSocket> {
    let domain = Domain::for_address(remote);
    let socket = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
    #[cfg(windows)]
    ignore_connection_reset(&socket);
    socket.set_recv_buffer_size(buffer)?;
    let any: SocketAddr = if remote.is_ipv4() {
        (Ipv4Addr::UNSPECIFIED, 0).into()
    } else {
        (Ipv6Addr::UNSPECIFIED, 0).into()
    };
    socket.bind(&any.into())?;
    socket.connect(&remote.into())?;
    socket.set_read_timeout(Some(Duration::from_millis(10)))?;
    Ok(socket.into())
}

/// Windows reports an ICMP "port unreachable" for an earlier datagram as an error of the next
/// receive on a UDP socket, which would end a running stream. Moonlight turns this off too.
#[cfg(windows)]
fn ignore_connection_reset(socket: &Socket) {
    use std::os::windows::io::AsRawSocket;
    #[link(name = "ws2_32")]
    unsafe extern "system" {
        fn WSAIoctl(
            socket: usize,
            code: u32,
            input: *const std::ffi::c_void,
            input_length: u32,
            output: *mut std::ffi::c_void,
            output_length: u32,
            returned: *mut u32,
            overlapped: *mut std::ffi::c_void,
            completion: *mut std::ffi::c_void,
        ) -> i32;
    }
    const SIO_UDP_CONNRESET: u32 = 0x9800_000C;
    let disabled: u32 = 0;
    let mut returned = 0;
    // SAFETY: A synchronous ioctl on a socket this function borrows, with a four-byte input
    // that outlives the call and no output, overlapped I/O or completion routine.
    let status = unsafe {
        WSAIoctl(
            socket.as_raw_socket() as usize,
            SIO_UDP_CONNRESET,
            (&raw const disabled).cast(),
            4,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if status != 0 {
        eprintln!("SIO_UDP_CONNRESET: {}", std::io::Error::last_os_error());
    }
}

/// Datagrams of a socket, one at a time. Linux and Android take up to [`BATCH`] per system
/// call with `recvmmsg`: a video frame is a burst of packets, and one call per packet costs a
/// few percent of a core at high bitrates. Elsewhere it is one `recv` per datagram.
pub(crate) struct Datagrams {
    buffers: Vec<[u8; DATAGRAM]>,
    lengths: Vec<usize>,
    filled: usize,
    next: usize,
}

/// Larger than any datagram of the protocol; a datagram this long or longer is dropped.
const DATAGRAM: usize = 4096;
#[cfg(any(target_os = "linux", target_os = "android"))]
const BATCH: usize = 16;
#[cfg(not(any(target_os = "linux", target_os = "android")))]
const BATCH: usize = 1;

impl Datagrams {
    pub(crate) fn new() -> Self {
        Self {
            buffers: vec![[0; DATAGRAM]; BATCH],
            lengths: vec![0; BATCH],
            filled: 0,
            next: 0,
        }
    }

    /// The next datagram, waiting up to the socket's read timeout for the first of a batch.
    /// `Ok(None)` for a datagram too long to be the protocol's.
    pub(crate) fn recv(&mut self, socket: &UdpSocket) -> std::io::Result<Option<&mut [u8]>> {
        if self.next == self.filled {
            self.next = 0;
            self.filled = 0;
            self.fill(socket)?;
        }
        let index = self.next;
        self.next += 1;
        let length = self.lengths[index];
        Ok((length < DATAGRAM).then(|| &mut self.buffers[index][..length]))
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    fn fill(&mut self, socket: &UdpSocket) -> std::io::Result<()> {
        /// Windows fails a receive into a buffer too small for the datagram (WSAEMSGSIZE);
        /// macOS cuts the datagram to the buffer.
        const TOO_LONG: i32 = 10040;
        self.lengths[0] = match socket.recv(&mut self.buffers[0]) {
            Err(error) if cfg!(windows) && error.raw_os_error() == Some(TOO_LONG) => DATAGRAM,
            result => result?,
        };
        self.filled = 1;
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn fill(&mut self, socket: &UdpSocket) -> std::io::Result<()> {
        use std::os::fd::AsRawFd;
        // SAFETY: Plain C structs, all zero is valid; the pointers are set below.
        let mut vectors: [libc::iovec; BATCH] = unsafe { std::mem::zeroed() };
        // SAFETY: As above.
        let mut headers: [libc::mmsghdr; BATCH] = unsafe { std::mem::zeroed() };
        for ((vector, header), buffer) in
            vectors.iter_mut().zip(&mut headers).zip(&mut self.buffers)
        {
            vector.iov_base = buffer.as_mut_ptr().cast();
            vector.iov_len = DATAGRAM;
            header.msg_hdr.msg_iov = vector;
            header.msg_hdr.msg_iovlen = 1;
        }
        // SAFETY: BATCH headers, each with one vector over a buffer of this struct that
        // outlives the call. MSG_WAITFORONE waits (up to SO_RCVTIMEO) for the first datagram
        // only and takes whatever else is queued.
        let received = unsafe {
            libc::recvmmsg(
                socket.as_raw_fd(),
                headers.as_mut_ptr(),
                BATCH as _,
                libc::MSG_WAITFORONE as _,
                std::ptr::null_mut(),
            )
        };
        if received < 0 {
            return Err(std::io::Error::last_os_error());
        }
        for (length, header) in self.lengths.iter_mut().zip(&headers[..received as usize]) {
            let truncated = header.msg_hdr.msg_flags & libc::MSG_TRUNC != 0;
            *length = if truncated {
                DATAGRAM
            } else {
                header.msg_len as usize
            };
        }
        self.filled = received as usize;
        Ok(())
    }
}

/// A UDP call that failed without the socket being broken: the next call works. Besides
/// timeouts, Windows sometimes fails a blocking send or receive on an overlapped socket, which
/// socket2 creates, with ERROR_IO_PENDING (997). Ending the session there cut streams off
/// mid-play in the Rustyshine lab; a receive of nothing or a datagram lost on the wire is what
/// the protocol already recovers from.
pub(crate) fn udp_retry(error: &std::io::Error) -> bool {
    /// ERROR_IO_PENDING, also WSA_IO_PENDING.
    const IO_PENDING: i32 = 997;
    matches!(
        error.kind(),
        ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
    ) || (cfg!(windows) && error.raw_os_error() == Some(IO_PENDING))
}

pub(crate) fn udp_peer_not_ready(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::ConnectionReset | ErrorKind::ConnectionRefused
    )
}

#[cfg(test)]
mod tests {
    use super::Datagrams;

    #[test]
    fn datagrams_come_out_whole_in_order_and_an_oversized_one_is_dropped() {
        let receiver = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        receiver
            .set_read_timeout(Some(std::time::Duration::from_millis(200)))
            .unwrap();
        // Windows drops a loopback burst beyond its small default buffer.
        socket2::SockRef::from(&receiver)
            .set_recv_buffer_size(1 << 20)
            .unwrap();
        let sender = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        sender.connect(receiver.local_addr().unwrap()).unwrap();
        // More than one batch, and on Linux and Android, where batches are read (`recvmmsg`
        // cuts a long datagram, MSG_TRUNC), one too long for the protocol. Their loopback
        // keeps a burst whole and in order; Windows drops and reorders parts of it under load,
        // so there only the contents of what arrives are checked.
        let batched = cfg!(any(target_os = "linux", target_os = "android"));
        let oversized = batched.then_some(7);
        for index in 0..40u8 {
            let datagram = if Some(index) == oversized {
                vec![index; 5000]
            } else {
                vec![index; 100 + usize::from(index)]
            };
            sender.send(&datagram).unwrap();
        }
        let mut datagrams = Datagrams::new();
        let mut received = Vec::new();
        // Until the read timeout: nothing is left.
        while let Ok(datagram) = datagrams.recv(&receiver) {
            received.push(datagram.map(|bytes| {
                let index = bytes[0];
                assert_eq!(bytes, vec![index; 100 + usize::from(index)]);
                index
            }));
        }
        if batched {
            let expected: Vec<_> = (0..40u8)
                .map(|index| (index != 7).then_some(index))
                .collect();
            assert_eq!(received, expected);
        } else {
            // Every datagram that arrived was checked whole above.
            assert!(received.iter().flatten().count() > 0);
        }
    }

    use super::{udp_peer_not_ready, udp_retry};
    use std::io::{Error, ErrorKind};

    #[test]
    fn transient_udp_errors_retry_and_broken_ones_do_not() {
        for kind in [
            ErrorKind::TimedOut,
            ErrorKind::WouldBlock,
            ErrorKind::Interrupted,
        ] {
            assert!(udp_retry(&Error::from(kind)), "{kind:?}");
        }
        // ERROR_IO_PENDING from an overlapped socket on Windows.
        assert_eq!(udp_retry(&Error::from_raw_os_error(997)), cfg!(windows));
        let refused = Error::from(ErrorKind::ConnectionRefused);
        assert!(!udp_retry(&refused) && udp_peer_not_ready(&refused));
        assert!(!udp_retry(&Error::from(ErrorKind::AddrNotAvailable)));
    }
}
