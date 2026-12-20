//! Run the same loopback scenarios as the live Paper producer without a JVM.
use std::path::Path;
use std::process::Command;

#[test]
fn replay_paper_server_network() {
    let rows = include_str!("../../../tools/rivet-oracle/fixtures/server-network/status.jsonl");
    assert_eq!(rows.lines().count(), 21);
    replay("server_network_probe.py");
}

#[test]
fn replay_paper_player_admission() {
    let rows =
        include_str!("../../../tools/rivet-oracle/fixtures/player-admission/admission.jsonl");
    assert_eq!(rows.lines().count(), 20);
    replay("player_admission_probe.py");
}

fn replay(probe: &str) {
    let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/rivet-oracle/scripts");
    let result = Command::new("python3")
        .arg("-B")
        .arg(scripts.join(probe))
        .arg("--replay")
        .arg(env!("CARGO_BIN_EXE_rivet-server"))
        .status()
        .expect("run Paper network transcript replay");
    assert!(result.success(), "network replay failed: {result}");
}
