use super::*;

fn enter(m: &mut Machine, name: &str, args: &[u32]) -> u32 {
    let sp = m.cpu.regs[ESP];
    for &v in args.iter().rev() {
        m.cpu.push(&mut m.memory, v).unwrap();
    }
    m.cpu.push(&mut m.memory, 0x123456).unwrap();
    m.cpu.eip = m.imports.bind("wininet.dll", name).unwrap();
    sp
}

fn finish(m: &mut Machine, sp: u32) -> u32 {
    m.step().unwrap();
    assert_eq!(m.cpu.eip, 0x123456);
    assert_eq!(m.cpu.regs[ESP], sp);
    m.cpu.regs[EAX]
}
fn net(m: &mut Machine, name: &str, args: &[u32]) -> u32 {
    let sp = enter(m, name, args);
    finish(m, sp)
}

#[test]
fn wininet_get_retries_same_thunk_and_preserves_binary_body() {
    let mut m = machine();
    let p = 0x16000;
    let url = "https://example.com/resource";
    m.memory.write(p, url.as_bytes()).unwrap();
    let session = net(&mut m, "InternetOpenA", &[0; 5]);
    let args = [session, p, 0, 0, 0, 0];
    assert_eq!(net(&mut m, "InternetOpenUrlA", &args), 0);
    assert_eq!(call(&mut m, "GetLastError", &[]), 12029);
    assert!(m.internet_request().is_none());
    m.set_internet_enabled(true);
    let sp = enter(&mut m, "InternetOpenUrlA", &args);
    let before = (m.cpu.eip, m.cpu.regs[ESP], m.steps);
    for _ in 0..2 {
        assert_eq!(m.step().unwrap(), State::Yield(crate::Yield::Message));
        assert_eq!((m.cpu.eip, m.cpu.regs[ESP], m.steps), before);
        assert_eq!(m.internet_request(), Some(url));
    }
    assert!(m.complete_internet(206, "application/octet-stream", &[1, 0, 0xff, 4], 0));
    assert!(!m.complete_internet(200, "", &[], 0));
    assert!(m.internet_request().is_none());
    let req = finish(&mut m, sp);
    let out = p + 128;
    let size = out + 64;
    assert_eq!(net(&mut m, "HttpQueryInfoW", &[req, 19, 0, size, 0]), 0);
    assert_eq!(call(&mut m, "GetLastError", &[]), 122);
    assert_eq!(m.memory.read_u32(size).unwrap(), 8);
    assert_eq!(net(&mut m, "HttpQueryInfoW", &[req, 19, out, size, 0]), 1);
    assert_eq!(m.memory.read_u32(size).unwrap(), 6);
    assert_eq!(m.memory.string(out, true).unwrap(), "206");
    assert_eq!(
        net(
            &mut m,
            "HttpQueryInfoA",
            &[req, 19 | 0x20000000, out, size, 0]
        ),
        1
    );
    assert_eq!(m.memory.read_u32(out).unwrap(), 206);
    for (i, n) in [(0, 3), (3, 1), (4, 0)] {
        assert_eq!(
            net(&mut m, "InternetQueryDataAvailable", &[req, size, 0, 0]),
            1
        );
        assert_eq!(m.memory.read_u32(size).unwrap(), 4 - i);
        assert_eq!(net(&mut m, "InternetReadFile", &[req, out + i, 3, size]), 1);
        assert_eq!(m.memory.read_u32(size).unwrap(), n);
    }
    assert_eq!(m.memory.bytes(out, 4).unwrap(), [1, 0, 0xff, 4]);
    assert_eq!(
        net(&mut m, "InternetSetFilePointer", &[req, u32::MAX, 0, 2, 0]),
        3
    );
    assert_eq!(net(&mut m, "InternetCloseHandle", &[session]), 1);
    assert_eq!(net(&mut m, "InternetReadFile", &[req, out, 1, size]), 0);
    assert_eq!(m.memory.read_u32(size).unwrap(), 0);
    assert_eq!(call(&mut m, "GetLastError", &[]), 6);
    assert_eq!(
        net(&mut m, "InternetSetFilePointer", &[req, 0, 0, 0, 0]),
        u32::MAX
    );
}

#[test]
fn wininet_wide_request_errors_and_http_status_are_distinct() {
    let mut m = machine();
    m.set_internet_enabled(true);
    let p = 0x16000;
    for (at, s) in [(p, "example.com"), (p + 64, "/docs"), (p + 96, "POST")] {
        m.memory
            .write(
                at,
                &s.encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
    }
    let s = net(&mut m, "InternetOpenW", &[0, 1, 0, 0, 0]);
    let c = net(&mut m, "InternetConnectW", &[s, p, 443, 0, 0, 3, 0, 0]);
    assert_ne!(c, 0);
    assert_eq!(
        net(
            &mut m,
            "HttpOpenRequestW",
            &[c, p + 96, p + 64, 0, 0, 0, 0x800000, 0]
        ),
        0
    );
    assert_eq!(
        net(&mut m, "HttpOpenRequestW", &[c, 0, p + 64, 0, 0, 0, 0, 0]),
        0
    );
    let req = net(
        &mut m,
        "HttpOpenRequestW",
        &[c, 0, p + 64, 0, 0, 0, 0x800000, 0],
    );
    for err in [12002, 0] {
        let sp = enter(&mut m, "HttpSendRequestW", &[req, 0, 0, 0, 0]);
        m.step().unwrap();
        assert_eq!(m.internet_request(), Some("https://example.com/docs"));
        m.complete_internet(404, "text/plain", b"missing", err);
        assert_eq!(finish(&mut m, sp), u32::from(err == 0));
        if err != 0 {
            assert_eq!(call(&mut m, "GetLastError", &[]), err);
        }
    }
    assert_eq!(net(&mut m, "InternetReadFile", &[req, p, 20, p + 32]), 1);
    assert_eq!(m.memory.bytes(p, 7).unwrap(), b"missing");
    assert_eq!(net(&mut m, "InternetCloseHandle", &[c]), 1);
    assert_eq!(net(&mut m, "InternetCloseHandle", &[req]), 0);
}

#[test]
fn full_http_carries_binary_upload_and_revoke_never_replays() {
    let mut m = machine();
    let p = 0x16000;
    m.set_internet_access(true, true);
    let session = net(&mut m, "InternetOpenA", &[0; 5]);
    m.memory.write(p, b"localhost\0").unwrap();
    m.memory.write(p + 32, b"POST\0").unwrap();
    m.memory.write(p + 48, b"/save\0").unwrap();
    let conn = net(
        &mut m,
        "InternetConnectA",
        &[session, p, 8080, 0, 0, 3, 0, 0],
    );
    let req = net(
        &mut m,
        "HttpOpenRequestA",
        &[conn, p + 32, p + 48, 0, 0, 0, 0, 0],
    );
    assert_ne!(req, 0);
    m.memory.write(p + 64, b"Cookie: forbidden\r\n\0").unwrap();
    let send = [req, p + 64, u32::MAX, p + 128, 3];
    assert_eq!(net(&mut m, "HttpSendRequestA", &send), 0);
    m.memory
        .write(p + 64, b"Content-Type: application/octet-stream\r\n\0")
        .unwrap();
    m.memory.write(p + 128, &[255, 0, 1]).unwrap();
    for cancel in [false, true] {
        let sp = enter(&mut m, "HttpSendRequestA", &send);
        m.step().unwrap();
        assert_eq!(m.internet_request(), Some("http://localhost:8080/save"));
        assert_eq!(m.internet_method(), Some("POST"));
        assert_eq!(m.internet_upload(), Some([255, 0, 1].as_slice()));
        assert_eq!(
            m.internet_headers(),
            Some("Content-Type: application/octet-stream")
        );
        if cancel {
            m.set_internet_enabled(false);
            m.set_internet_access(true, true);
            assert!(m.internet_request().is_none());
            assert!(!m.complete_internet(200, "", &[], 0));
            assert_eq!(finish(&mut m, sp), 0);
            assert_eq!(call(&mut m, "GetLastError", &[]), 12017);
        } else {
            assert!(m.complete_internet(201, "text/plain", b"saved", 0));
            assert_eq!(finish(&mut m, sp), 1);
        }
    }
    m.set_internet_enabled(true);
    assert_eq!(net(&mut m, "HttpSendRequestA", &send), 0);
    assert!(m.internet_request().is_none());
}
