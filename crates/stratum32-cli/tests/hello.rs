#[test]
fn cli_hello() {
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_stratum32-cli"))
        .args(["--trace", "--regs", "../../web/public/hello.exe"])
        .output()
        .unwrap();
    assert!(result.status.success());
    assert_eq!(result.stdout, b"Hello from Stratum32!\r\n");
    let debug = String::from_utf8(result.stderr).unwrap();
    assert!(debug.contains("kernel32.dll!ExitProcess(0x00000000)"));
    assert!(debug.contains("EIP=00401038"));
}
#[test]
fn cli_gui_input_and_close() {
    check_gui("../../web/public/controls.exe", "user32.dll!MessageBoxW(");
}

fn check_gui(path: &str, expected_api: &str) {
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_stratum32-cli"))
        .args(["--trace", "--gui-test", path])
        .output()
        .unwrap();
    let log = String::from_utf8(result.stderr).unwrap();
    assert!(result.status.success(), "{log}");
    for label in [
        "[gui] Space changed",
        "[gui] Click changed",
        "user32.dll!PostQuitMessage(0x00000000)",
        expected_api,
        "kernel32.dll!ExitProcess(0x00000000)",
    ] {
        assert!(log.contains(label), "{label} missing");
    }
}
