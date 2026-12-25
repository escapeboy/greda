//! ADR-0006 gate: `greda connect <agent> --print` must write **nothing**.

use std::process::Command;

#[test]
fn connect_print_writes_no_file() {
    let dir = std::env::temp_dir().join(format!("greda-connect-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");

    let output = Command::new(env!("CARGO_BIN_EXE_greda"))
        .args(["connect", "claude-code", "--print"])
        .current_dir(&dir)
        .output()
        .expect("run greda connect");

    assert!(output.status.success(), "connect --print exits 0");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("mcpServers"),
        "prints the config JSON to stdout"
    );

    // The whole point: no config file was created anywhere in the working dir.
    assert!(
        !dir.join(".mcp.json").exists(),
        ".mcp.json must NOT be written by --print (ADR-0006)"
    );
    let entries: Vec<_> = std::fs::read_dir(&dir)
        .expect("read temp dir")
        .filter_map(Result::ok)
        .collect();
    assert!(entries.is_empty(), "--print created files: {entries:?}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn connect_write_keeps_a_file_it_cannot_merge() {
    let dir = std::env::temp_dir().join(format!("greda-connect-keep-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(".mcp.json");
    let write = |text: &str| {
        std::fs::write(&file, text).unwrap();
        Command::new(env!("CARGO_BIN_EXE_greda"))
            .args(["connect", "claude-code", "--write"])
            .current_dir(&dir)
            .output()
            .unwrap()
            .status
            .success()
    };

    let commented = "{ // mine\n \"mcpServers\": { \"other\": {} } }";
    for kept in [
        commented,
        r#"{ "mcpServers": [1] }"#,
        r#"{ "mcpServers": null }"#,
    ] {
        assert!(!write(kept));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), kept);
    }

    assert!(write(""));
    assert!(std::fs::read_to_string(&file).unwrap().contains("greda"));

    assert!(write(r#"{ "mcpServers": { "other": {} } }"#));
    let merged = std::fs::read_to_string(&file).unwrap();
    assert!(merged.contains("other") && merged.contains("greda"));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);

    std::fs::remove_dir_all(&dir).unwrap();
}
