//! Complete frame payloads captured by the pinned Paper network probe.
pub fn payload(case: &str) -> Vec<u8> {
    let rows = include_str!("../../../../tools/rivet-oracle/fixtures/server-network/status.jsonl");
    let row = rows
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .find(|row| row["case"] == case)
        .expect("missing network capture");
    let hex = row["payload"].as_str().unwrap();
    assert!(hex.len().is_multiple_of(2));
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}
