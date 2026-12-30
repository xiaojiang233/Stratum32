use super::*;
use std::{
    io::{Read, Write},
    net::{SocketAddr, SocketAddrV4, TcpListener, UdpSocket},
    time::Duration,
};

const ERROR: u32 = u32::MAX;
const HOST: u32 = 0x16000;
const BUFFER: u32 = HOST + 512;
const ADDR: u32 = HOST + 768;

fn ws(m: &mut Machine, name: &str, args: &[u32]) -> u32 {
    let addr = m.imports.bind("ws2_32.dll", name).unwrap();
    let sp = m.cpu.regs[ESP];
    for v in args.iter().rev() {
        m.cpu.push(&mut m.memory, *v).unwrap();
    }
    m.cpu.push(&mut m.memory, 0x401000).unwrap();
    m.cpu.eip = addr;
    m.step().unwrap();
    assert_eq!(m.cpu.eip, 0x401000);
    assert_eq!(m.cpu.regs[ESP], sp);
    m.cpu.regs[EAX]
}
fn target(m: &mut Machine, addr: SocketAddr) -> SocketAddrV4 {
    let SocketAddr::V4(addr) = addr else { panic!() };
    m.memory.write_u16(ADDR, 2).unwrap();
    m.memory.write_u16(ADDR + 2, addr.port().to_be()).unwrap();
    m.memory.write(ADDR + 4, &addr.ip().octets()).unwrap();
    addr
}
#[test]
fn offline_and_reference_counted_startup() {
    let mut m = machine();
    ws(&mut m, "WSASetLastError", &[10061]);
    assert_eq!(call(&mut m, "GetLastError", &[]), 10061);
    call(&mut m, "SetLastError", &[10060]);
    assert_eq!(ws(&mut m, "WSAGetLastError", &[]), 10060);
    assert!(m.allow_udp("0.0.0.0:0".parse().unwrap()).is_err());
    assert_eq!(ws(&mut m, "WSAStartup", &[0, HOST]), 10092);
    assert_eq!(ws(&mut m, "WSAStartup", &[0x202, HOST]), 0);
    assert_eq!(ws(&mut m, "socket", &[2, 1, 6]), ERROR);
    assert_eq!(ws(&mut m, "WSAGetLastError", &[]), 10051);
    assert_eq!(ws(&mut m, "WSACleanup", &[]), 0);
    assert_eq!(ws(&mut m, "WSACleanup", &[]), ERROR);
    assert_eq!(ws(&mut m, "WSAGetLastError", &[]), 10093);
}

#[test]
fn checked_tcp_peer_and_cleanup() {
    let mut m = machine();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let peer = target(&mut m, listener.local_addr().unwrap());
    m.allow_tcp(peer).unwrap();
    assert_eq!(ws(&mut m, "socket", &[2, 1, 0]), ERROR);
    assert_eq!(ws(&mut m, "WSAGetLastError", &[]), 10093);
    for _ in 0..2 {
        assert_eq!(ws(&mut m, "WSAStartup", &[0x202, HOST]), 0);
    }
    assert_eq!(ws(&mut m, "socket", &[2, 2, 17]), ERROR);
    let h = ws(&mut m, "#23", &[2, 1, 6]);
    assert_ne!(h, ERROR);
    m.memory.write_u32(BUFFER, 1).unwrap();
    assert_eq!(ws(&mut m, "setsockopt", &[h, 6, 1, BUFFER, 4]), 0);
    m.memory.write_u16(ADDR + 2, 0).unwrap();
    assert_eq!(ws(&mut m, "connect", &[h, ADDR, 16]), ERROR);
    assert_eq!(ws(&mut m, "WSAGetLastError", &[]), 10013);
    target(&mut m, peer.into());
    assert_eq!(ws(&mut m, "connect", &[h, ADDR, 16]), 0);
    let (mut host, _) = listener.accept().unwrap();
    m.memory.write_u32(BUFFER + 4, 4).unwrap();
    m.memory.write_u32(BUFFER, 0).unwrap();
    assert_eq!(ws(&mut m, "getsockopt", &[h, 6, 1, BUFFER, BUFFER + 4]), 0);
    assert_eq!(m.memory.read_u32(BUFFER).unwrap(), 1);
    host.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    assert_eq!(ws(&mut m, "WSACleanup", &[]), 0);
    m.memory.write(BUFFER, b"ping").unwrap();
    assert_eq!(ws(&mut m, "send", &[h, BUFFER, 4, 0]), 4);
    let mut bytes = [0; 4];
    host.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, b"ping");
    host.write_all(b"pong").unwrap();
    assert_eq!(ws(&mut m, "recv", &[h, 0x401000, 4, 0]), ERROR);
    assert_eq!(ws(&mut m, "WSAGetLastError", &[]), 10014);
    assert_eq!(ws(&mut m, "recv", &[h, BUFFER, 1, 2]), 1); // MSG_PEEK
    assert_eq!(m.memory.read_u8(BUFFER).unwrap(), b'p');
    let mut received = 0;
    while received < 4 {
        let n = ws(&mut m, "recv", &[h, BUFFER + received, 4 - received, 0]);
        assert!((1..=4 - received).contains(&n));
        received += n;
    }
    assert_eq!(m.memory.bytes(BUFFER, 4).unwrap(), b"pong");
    assert_eq!(ws(&mut m, "shutdown", &[h, 1]), 0);
    assert_eq!(ws(&mut m, "WSACleanup", &[]), 0);
    assert_eq!(ws(&mut m, "WSAStartup", &[0x202, HOST]), 0);
    assert_eq!(ws(&mut m, "closesocket", &[h]), ERROR);
    assert_eq!(ws(&mut m, "WSAGetLastError", &[]), 10038);
}

#[test]
fn udp_peer_filter_sender_and_truncation() {
    let mut m = machine();
    let host = UdpSocket::bind("127.0.0.1:0").unwrap();
    let other = UdpSocket::bind("127.0.0.1:0").unwrap();
    host.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let peer = target(&mut m, host.local_addr().unwrap());
    m.allow_udp(peer).unwrap();
    assert_eq!(ws(&mut m, "WSAStartup", &[0x202, HOST]), 0);
    let h = ws(&mut m, "socket", &[2, 2, 17]);
    m.memory.write_u32(BUFFER, 1).unwrap();
    assert_eq!(
        ws(&mut m, "setsockopt", &[h, 0xffff, 0x20, BUFFER, 4]),
        ERROR
    );
    assert_eq!(ws(&mut m, "WSAGetLastError", &[]), 10013);
    assert_ne!(h, ERROR);
    m.memory.write(BUFFER, b"packet").unwrap();
    let args = [h, BUFFER, 6, 0, ADDR, 16];
    target(&mut m, other.local_addr().unwrap());
    assert_eq!(ws(&mut m, "sendto", &args), ERROR);
    assert_eq!(ws(&mut m, "WSAGetLastError", &[]), 10013);
    other.set_nonblocking(true).unwrap();
    assert_eq!(
        other.recv(&mut [0; 16]).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    target(&mut m, peer.into());
    assert_eq!(ws(&mut m, "sendto", &args), 6);
    let mut bytes = [0; 6];
    let (got, src) = host.recv_from(&mut bytes).unwrap();
    assert_eq!(got, 6);
    assert_eq!(&bytes, b"packet");
    other.send_to(b"outside", src).unwrap();
    host.send_to(b"answer", src).unwrap();
    m.memory.write_u32(ADDR + 64, 16).unwrap();
    assert_eq!(
        ws(&mut m, "recvfrom", &[h, BUFFER, 6, 0, ADDR + 32, ADDR + 64]),
        6
    );
    assert_eq!(m.memory.bytes(BUFFER, 6).unwrap(), b"answer");
    assert_eq!(
        m.memory.bytes(ADDR, 16).unwrap(),
        m.memory.bytes(ADDR + 32, 16).unwrap()
    );
    host.send_to(b"truncate", src).unwrap();
    assert_eq!(ws(&mut m, "recv", &[h, BUFFER, 3, 0]), ERROR);
    assert_eq!(ws(&mut m, "WSAGetLastError", &[]), 10040);
    assert_eq!(m.memory.bytes(BUFFER, 3).unwrap(), b"tru");
    assert_eq!(ws(&mut m, "closesocket", &[h]), 0);
}

#[test]
fn numeric_winsock_conversions_work_without_network_grants() {
    let mut m = machine();
    assert_eq!(ws(&mut m, "WSAStartup", &[0x202, HOST]), 0);
    let size = ADDR + 64;
    for suffix in ["A", "W"] {
        let text = "192.0.2.1:1234\0";
        let bytes = if suffix == "A" {
            text.as_bytes().to_vec()
        } else {
            text.encode_utf16().flat_map(u16::to_le_bytes).collect()
        };
        m.memory.write(BUFFER, &bytes).unwrap();
        m.memory.write_u32(size, 16).unwrap();
        assert_eq!(
            ws(
                &mut m,
                &format!("WSAStringToAddress{suffix}"),
                &[BUFFER, 2, 0, ADDR, size]
            ),
            0
        );
        assert_eq!(
            m.memory.bytes(ADDR, 8).unwrap(),
            [2, 0, 4, 210, 192, 0, 2, 1]
        );
        let name = format!("WSAAddressToString{suffix}");
        let dst = BUFFER + 64;
        m.memory.write_u32(size, 2).unwrap();
        assert_eq!(ws(&mut m, &name, &[ADDR, 16, 0, dst, size]), ERROR);
        assert_eq!(m.memory.read_u32(size).unwrap(), text.len() as u32);
        assert_eq!(ws(&mut m, &name, &[ADDR, 16, 0, dst, size]), 0);
        assert_eq!(m.memory.bytes(dst, bytes.len()).unwrap(), bytes);
    }
}

#[test]
fn full_mode_dns_and_udp_keep_the_bound_client_port() {
    let mut m = machine();
    m.memory.write(BUFFER, b"localhost\0").unwrap();
    assert_eq!(ws(&mut m, "WSAStartup", &[0x202, HOST]), 0);
    assert_eq!(ws(&mut m, "#52", &[BUFFER]), 0);
    m.set_network_full(true);
    let ent = ws(&mut m, "#52", &[BUFFER]);
    assert_ne!(ent, 0);
    assert_eq!(m.memory.read_u32(ent + 8).unwrap(), 0x40002);
    let list = m.memory.read_u32(ent + 12).unwrap();
    let addr = m.memory.read_u32(list).unwrap();
    assert_eq!(m.memory.bytes(addr, 4).unwrap(), [127, 0, 0, 1]);
    assert_eq!(ws(&mut m, "#52", &[BUFFER]), ent);
    let h = ws(&mut m, "socket", &[2, 2, 17]);
    assert_ne!(h, ERROR);
    // Set SO_BROADCAST before bind. No broadcast packets leave the host.
    m.memory.write_u32(BUFFER, 1).unwrap();
    assert_eq!(ws(&mut m, "#21", &[h, 0xffff, 0x20, BUFFER, 4]), 0);
    target(&mut m, "127.0.0.1:0".parse().unwrap());
    assert_eq!(ws(&mut m, "bind", &[h, ADDR, 16]), 0);
    m.memory.write_u32(BUFFER, 16).unwrap();
    assert_eq!(ws(&mut m, "getsockname", &[h, ADDR, BUFFER]), 0);
    for (opt, expected) in [(0x20, 1), (0x1008, 2), (0x1007, 0)] {
        m.memory.write_u32(BUFFER + 4, 8).unwrap();
        assert_eq!(ws(&mut m, "#7", &[h, 0xffff, opt, BUFFER, BUFFER + 4]), 0);
        assert_eq!(m.memory.read_u32(BUFFER).unwrap(), expected);
        assert_eq!(m.memory.read_u32(BUFFER + 4).unwrap(), 4);
    }
    assert_eq!(
        ws(
            &mut m,
            "getsockopt",
            &[h, 0xffff, 0x1007, 0x401000, BUFFER + 4]
        ),
        ERROR
    );
    assert_eq!(ws(&mut m, "WSAGetLastError", &[]), 10014);
    let port = m.memory.read_u16(ADDR + 2).unwrap().to_be();
    assert_ne!(port, 0);
    m.memory.write_u32(BUFFER, 1).unwrap();
    assert_eq!(ws(&mut m, "ioctlsocket", &[h, 0x8004667e, BUFFER]), 0);
    assert_eq!(ws(&mut m, "recvfrom", &[h, BUFFER, 8, 0, 0, 0]), ERROR);
    assert_eq!(ws(&mut m, "WSAGetLastError", &[]), 10035);
    for _ in 0..2 {
        let remote = UdpSocket::bind("127.0.0.1:0").unwrap();
        remote
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let peer = target(&mut m, remote.local_addr().unwrap());
        m.memory.write(BUFFER, b"ping").unwrap();
        assert_eq!(ws(&mut m, "sendto", &[h, BUFFER, 4, 0, ADDR, 16]), 4);
        let mut b = [0; 4];
        let (_, client) = remote.recv_from(&mut b).unwrap();
        assert_eq!(b, *b"ping");
        assert_eq!(client.port(), port);
        remote.send_to(b"pong", client).unwrap();
        m.memory.write_u32(BUFFER + 8, 16).unwrap();
        m.memory.write_u32(BUFFER + 16, 0).unwrap();
        assert_eq!(ws(&mut m, "ioctlsocket", &[h, 0x8004667e, BUFFER + 16]), 0);
        assert_eq!(
            ws(&mut m, "recvfrom", &[h, BUFFER, 4, 2, ADDR, BUFFER + 8]),
            4
        );
        assert_eq!(m.memory.bytes(BUFFER, 4).unwrap(), b"pong");
        m.memory.write_u32(BUFFER, 0).unwrap();
        assert_eq!(
            ws(&mut m, "recvfrom", &[h, BUFFER, 4, 0, ADDR, BUFFER + 8]),
            4
        );
        assert_eq!(m.memory.bytes(BUFFER, 4).unwrap(), b"pong");
        assert_eq!(m.memory.read_u16(ADDR + 2).unwrap().to_be(), peer.port());
    }
    m.set_network_full(false);
    m.set_network_full(true);
    assert_eq!(ws(&mut m, "closesocket", &[h]), ERROR);
    assert_eq!(ws(&mut m, "WSAGetLastError", &[]), 10038);
}
