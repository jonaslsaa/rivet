//! Run the same loopback scenarios as the live Paper producer without a JVM.
use std::path::Path;
use std::process::Command;

#[test]
fn replay_paper_server_network() {
    let oracle = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/rivet-oracle");
    let rows = include_str!("../../../tools/rivet-oracle/fixtures/server-network/status.jsonl");
    assert_eq!(rows.lines().count(), 21);
    let result = Command::new("python3")
        .arg(oracle.join("scripts/server_network_probe.py"))
        .arg("--replay")
        .arg(env!("CARGO_BIN_EXE_rivet-server"))
        .status()
        .expect("run Paper network transcript replay");
    assert!(result.success(), "network replay failed: {result}");
}
