//! Byte-for-byte NBT/SNBT parity diff between rivet-nbt and the Paper Java
//! oracle (`tools/rivet-reference-oracle`).
//!
//! Corpus: the 432 committed M0 chunk-NBT fixtures plus hand-built SNBT inputs
//! exercising every tag type, numeric suffix, array form, string quoting,
//! Unicode, and the pretty printer's `KEY_ORDER` / `no_indentation` paths.
//!
//! Sections:
//! - `snbt.parse`   — SNBT -> canonical + pretty + tag type, oracle vs Rust.
//! - `nbt.decode`   — binary NBT -> canonical + pretty, oracle vs Rust.
//! - `nbt.encode`   — compound SNBT -> binary NBT, oracle vs Rust (byte-for-byte
//!   for single-key-deep compounds; semantic for multi-key, where the binary
//!   field order is the documented HashMap-iteration-order divergence).
//! - `idem`         — Rust-internal read->write->read structural idempotence.
//! - `component.json` — the committed text corpus (issue #98): Paper's
//!   `ComponentSerialization.CODEC` decode->re-encode under non-compressed
//!   `JsonOps` vs the Rust port, byte-for-byte for accepted entries + strict
//!   accept/reject parity. The `malformed-*-wrong-key` negatives pin the
//!   `ClickEvent`/`HoverEvent` codec field names as load-bearing. Everything
//!   must match Paper byte-for-byte.
//!
//! Output: JSON Lines on stdout (one object per check + a `stats` summary), a
//! human summary on stderr. Run `cargo run -p rivet-parity -- --help`.

mod corpus;
mod ops;
mod oracle;

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use rivet_nbt::compound_tag::CompoundTag;
use rivet_nbt::nbt_accounter::NbtAccounter;
use rivet_nbt::nbt_io;
use rivet_nbt::nbt_ops::NbtOps;
use rivet_nbt::snbt_printer_tag_visitor::SnbtPrinterTagVisitor;
use rivet_nbt::string_tag_visitor::StringTagVisitor;
use rivet_nbt::tag::Tag;
use rivet_nbt::tag_parser::TagParser;
use rivet_serialization::json_ops::JsonOps;
use rivet_text::component::Component;
use rivet_util::{DataInputStream, DataOutputStream};
use serde_json::{Value, json};

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

/// Exit code for "UNVERIFIED": the oracle did not run, so no Paper comparison
/// happened. Machine-stable contract with `scripts/gate.sh`:
///   0 = VERIFIED (oracle booted and ran, no hard mismatches)
///   1 = FAILED (oracle ran; parity diverged)
///   3 = UNVERIFIED (oracle did not boot / not attempted)
/// Any other nonzero exit (e.g. a panic) is a tool failure, which the gate
/// treats as FAILED. Keep in sync with gate.sh's ORACLE_EXIT_UNVERIFIED.
const EXIT_UNVERIFIED: i32 = 3;

/// One checked comparison between the oracle and Rust.
struct Check {
    kind: &'static str,
    id: String,
    input: Option<String>,
    ok: bool,
    skipped: bool,
    divergences: Vec<String>,
    fields: Vec<Value>,
    note: Option<String>,
    invalid_declared: bool,
    rust_accept: Option<bool>,
    oracle_accept: Option<bool>,
}

impl Check {
    fn new(kind: &'static str, id: String, input: Option<String>) -> Self {
        Check {
            kind,
            id,
            input,
            ok: true,
            skipped: false,
            divergences: Vec::new(),
            fields: Vec::new(),
            note: None,
            invalid_declared: false,
            rust_accept: None,
            oracle_accept: None,
        }
    }

    /// Compare a required field; a mismatch fails the check.
    fn field(&mut self, name: &str, expected: &str, got: &str) {
        let ok = expected == got;
        self.ok &= ok;
        let mut f = json!({ "name": name, "ok": ok });
        if !ok {
            f["expected"] = json!(expected);
            f["got"] = json!(got);
        }
        self.fields.push(f);
    }

    /// Compare a soft field; a mismatch is reported but does not fail the check.
    fn field_soft(&mut self, name: &str, expected: &str, got: &str) {
        let ok = expected == got;
        let mut f = json!({ "name": name, "ok": ok, "soft": true });
        if !ok {
            f["expected"] = json!(expected);
            f["got"] = json!(got);
        }
        self.fields.push(f);
    }

    fn divergence(&mut self, name: &str) {
        self.divergences.push(name.to_string());
    }

    fn declared_invalid(&mut self) {
        self.invalid_declared = true;
    }

    fn note(&mut self, text: &str) {
        self.note = Some(text.to_string());
    }

    fn skip(&mut self, why: &str) {
        self.skipped = true;
        self.note(why);
    }

    fn finish(self) -> Value {
        let mut out = json!({
            "kind": self.kind,
            "id": self.id,
            "ok": self.ok,
            "skipped": self.skipped,
            "invalid_declared": self.invalid_declared,
            "rust_accept": self.rust_accept,
            "oracle_accept": self.oracle_accept,
            "divergences": self.divergences,
            "fields": self.fields,
        });
        if let Some(input) = self.input {
            out["input"] = json!(input);
        }
        if let Some(note) = self.note {
            out["note"] = json!(note);
        }
        out
    }
}

/// Aggregated per-kind counts for the human summary.
#[derive(Default)]
struct Summary {
    totals: BTreeMap<String, usize>,
    matched: BTreeMap<String, usize>,
    diverged: BTreeMap<String, usize>,
    mismatched: BTreeMap<String, usize>,
    skipped: BTreeMap<String, usize>,
    hard_ids: Vec<String>,
    invalid_accepted: usize,
    invalid_rejected: usize,
    invalid_unavailable: usize,
}

impl Summary {
    fn record(&mut self, check: &Value) {
        let kind = check["kind"].as_str().unwrap_or("?").to_string();
        let ok = check["ok"].as_bool().unwrap_or(false);
        let skipped = check["skipped"].as_bool().unwrap_or(false);
        let divergences = check["divergences"]
            .as_array()
            .map(|a| a.len())
            .unwrap_or(0);
        let id = check["id"].as_str().unwrap_or("?").to_string();
        if check["invalid_declared"].as_bool().unwrap_or(false) && !skipped {
            let rust_accept = check["rust_accept"].as_bool();
            let oracle_accept = check["oracle_accept"].as_bool();
            if rust_accept == Some(true) || oracle_accept == Some(true) {
                self.invalid_accepted += 1;
            } else if rust_accept == Some(false) && oracle_accept == Some(false) {
                self.invalid_rejected += 1;
            } else {
                self.invalid_unavailable += 1;
            }
        }

        *self.totals.entry(kind.clone()).or_insert(0) += 1;
        if skipped {
            *self.skipped.entry(kind).or_insert(0) += 1;
        } else if !ok {
            *self.mismatched.entry(kind).or_insert(0) += 1;
            self.hard_ids.push(id);
        } else if divergences > 0 {
            *self.diverged.entry(kind).or_insert(0) += 1;
        } else {
            *self.matched.entry(kind).or_insert(0) += 1;
        }
    }
}

// ---- Rust-side NBT/SNBT helpers ----

struct RustDescribe {
    canonical: String,
    pretty: String,
    type_name: String,
    id: i8,
}

fn describe_tag(tag: &Tag) -> RustDescribe {
    RustDescribe {
        canonical: StringTagVisitor::to_string(tag),
        pretty: SnbtPrinterTagVisitor::new().visit(tag),
        type_name: tag.get_type().name(),
        id: tag.id(),
    }
}

fn describe_compound(compound: &CompoundTag) -> RustDescribe {
    describe_tag(&Tag::Compound(compound.clone()))
}

fn rust_read_compound(bytes: &[u8]) -> Result<CompoundTag, String> {
    let mut input = DataInputStream::new(std::io::Cursor::new(bytes));
    nbt_io::read(&mut input, &mut NbtAccounter::unlimited_heap()).map_err(|e| e.to_string())
}

fn rust_parse_snbt(input: &str) -> Result<Tag, String> {
    TagParser::create(NbtOps::instance())
        .parse_fully(input)
        .map_err(|e| e.to_string())
}

fn rust_encode_compound(input: &str) -> Result<Vec<u8>, String> {
    let compound = tag_parser_parse_compound(input)?;
    let mut buf: Vec<u8> = Vec::new();
    let mut out = DataOutputStream::new(&mut buf);
    nbt_io::write(&compound, &mut out).map_err(|e| e.to_string())?;
    Ok(buf)
}

fn tag_parser_parse_compound(input: &str) -> Result<CompoundTag, String> {
    rivet_nbt::tag_parser::parse_compound_fully(input).map_err(|e| e.to_string())
}

/// Every compound at every nesting level has at most one key -> binary field
/// order is trivially deterministic on both sides.
fn is_single_key_deep(tag: &Tag) -> bool {
    match tag {
        Tag::Compound(c) => {
            if c.size() > 1 {
                return false;
            }
            c.values().all(is_single_key_deep)
        }
        Tag::List(l) => l.iter().all(is_single_key_deep),
        _ => true,
    }
}

// ---- section runners ----

fn extract_tag_fields(result: &Value) -> Result<(&str, &str, &str, i64), &'static str> {
    let snbt = result["snbt"].as_str().ok_or("missing string field snbt")?;
    let pretty = result["pretty_snbt"]
        .as_str()
        .ok_or("missing string field pretty_snbt")?;
    let tag_type = result["tag_type"]
        .as_str()
        .ok_or("missing string field tag_type")?;
    let tag_id = result["tag_id"]
        .as_i64()
        .ok_or("missing integer field tag_id")?;
    Ok((snbt, pretty, tag_type, tag_id))
}

fn check_snbt_parse<O: oracle::OracleCall>(
    oracle: Option<&mut O>,
    id: &str,
    input: &str,
    expected_accept: bool,
) -> Value {
    let mut check = Check::new("snbt.parse", id.to_string(), Some(input.to_string()));
    if !expected_accept {
        check.declared_invalid();
    }
    let rust = rust_parse_snbt(input);
    check.rust_accept = Some(rust.is_ok());

    let Some(handle) = oracle else {
        check.skip("oracle unavailable");
        return check.finish();
    };
    match handle.call("snbt.parse", &[("input", input)]) {
        Ok(result) => {
            check.oracle_accept = Some(true);
            if !expected_accept {
                // The oracle accepted an input we classified as invalid: flag it.
                check.field("reject", "rejected", "accepted");
                return check.finish();
            }
            match &rust {
                Ok(tag) => {
                    let rd = describe_tag(tag);
                    let (oc, op, ot, oi) = match extract_tag_fields(&result) {
                        Ok(fields) => fields,
                        Err(err) => {
                            check.field("oracle_output", "valid tag fields", err);
                            return check.finish();
                        }
                    };
                    check.field("tag_type", ot, &rd.type_name);
                    check.field("tag_id", &oi.to_string(), &rd.id.to_string());
                    check.field("canonical", oc, &rd.canonical);
                    check.field("pretty", op, &rd.pretty);
                }
                Err(rust_err) => {
                    check.field("accept", "true", "false");
                    check.note(&format!("rust parse error: {rust_err}"));
                }
            }
        }
        Err(oracle::OracleCallError::Rejected(oracle_err)) => {
            check.oracle_accept = Some(false);
            match &rust {
                Ok(_) => {
                    check.field("accept", "true", "false");
                    check.note(&format!("oracle error: {oracle_err}"));
                }
                Err(rust_err) => {
                    if expected_accept {
                        check.field("valid_fixture", "accepted", "both rejected");
                        check.note(&format!(
                        "valid SNBT failed on both implementations; oracle: {oracle_err}; rust: {rust_err}"
                    ));
                    } else {
                        // Only manifest-declared invalid inputs use accept/reject parity.
                        check.field_soft("error_text", "rejected", "rejected");
                        check.note(&format!(
                            "both rejected as declared invalid; oracle: {oracle_err}"
                        ));
                    }
                }
            }
        }
        Err(oracle::OracleCallError::Unavailable(oracle_err)) => {
            // A transport/protocol/process failure is not a Paper rejection,
            // including for an explicitly invalid fixture. Keep the check hard
            // so the run cannot report VERIFIED on an unverified comparison.
            check.field("oracle", "reachable", "error");
            if let Err(rust_err) = &rust {
                check.note(&format!(
                    "oracle unavailable (Rust also rejected): {oracle_err}; rust: {rust_err}"
                ));
            } else {
                check.note(&format!("oracle unavailable: {oracle_err}"));
            }
        }
    }
    check.finish()
}

fn check_nbt_decode<O: oracle::OracleCall>(
    oracle: Option<&mut O>,
    id: &str,
    label: &str,
    bytes: &[u8],
) -> Value {
    let mut check = Check::new("nbt.decode", id.to_string(), Some(label.to_string()));
    let rust = rust_read_compound(bytes);

    let Some(handle) = oracle else {
        match &rust {
            Ok(c) => {
                let _ = describe_compound(c);
            }
            Err(_) => check.field("rust_read", "ok", "err"),
        }
        check.skip("oracle unavailable");
        return check.finish();
    };

    let base64 = B64.encode(bytes);
    match handle.call("nbt.decode", &[("input_base64", &base64)]) {
        Ok(result) => match &rust {
            Ok(compound) => {
                let rd = describe_compound(compound);
                let (oc, op, ot, oi) = match extract_tag_fields(&result) {
                    Ok(fields) => fields,
                    Err(err) => {
                        check.field("oracle_output", "valid tag fields", err);
                        return check.finish();
                    }
                };
                check.field("tag_type", ot, &rd.type_name);
                check.field("tag_id", &oi.to_string(), &rd.id.to_string());
                check.field("canonical", oc, &rd.canonical);
                check.field("pretty", op, &rd.pretty);
            }
            Err(rust_err) => {
                check.field("rust_read", "ok", "err");
                check.note(&format!("rust read error: {rust_err}"));
            }
        },
        Err(oracle_err) => match &rust {
            Ok(_) => {
                check.field("oracle_read", "ok", "err");
                check.note(&format!("oracle error: {oracle_err}"));
            }
            Err(rust_err) => {
                check.field("valid_fixture", "decoded", "both rejected");
                check.note(&format!(
                    "valid NBT failed on both implementations; oracle: {oracle_err}; rust: {rust_err}"
                ));
            }
        },
    }
    check.finish()
}

fn check_nbt_encode<O: oracle::OracleCall>(
    oracle: Option<&mut O>,
    id: &str,
    input: &str,
    single_key: bool,
) -> Value {
    let mut check = Check::new("nbt.encode", id.to_string(), Some(input.to_string()));
    let rust_bytes = rust_encode_compound(input);

    let Some(handle) = oracle else {
        match &rust_bytes {
            Ok(_) => {}
            Err(_) => check.field("rust_encode", "ok", "err"),
        }
        check.skip("oracle unavailable");
        return check.finish();
    };

    match handle.call("nbt.encode", &[("input", input)]) {
        Ok(result) => match &rust_bytes {
            Ok(rbytes) => {
                let (oc, op, ot, oi) = match extract_tag_fields(&result) {
                    Ok(fields) => fields,
                    Err(err) => {
                        check.field("oracle_output", "valid tag fields", err);
                        return check.finish();
                    }
                };
                let Some(oracle_len) = result["bytes"].as_i64() else {
                    check.field("oracle_output", "integer field bytes", "missing");
                    return check.finish();
                };
                let Some(oracle_b64) = result["output_base64"].as_str() else {
                    check.field("oracle_output", "string field output_base64", "missing");
                    return check.finish();
                };

                let rust_tag = match rust_parse_snbt(input) {
                    Ok(tag) => tag,
                    Err(err) => {
                        // `rust_bytes` succeeded above, so this is genuinely
                        // unreachable — but a panic here would truncate the
                        // transcript, so fail this check instead.
                        check.field("rust_parse", "ok", &err);
                        return check.finish();
                    }
                };
                let rd = describe_tag(&rust_tag);
                check.field("tag_type", ot, &rd.type_name);
                check.field("tag_id", &oi.to_string(), &rd.id.to_string());
                check.field("canonical", oc, &rd.canonical);
                check.field("pretty", op, &rd.pretty);
                check.field(
                    "bytes_len",
                    &oracle_len.to_string(),
                    &rbytes.len().to_string(),
                );

                // Binary field order.
                let oracle_bytes = match B64.decode(oracle_b64) {
                    Ok(b) => b,
                    Err(e) => {
                        check.field("oracle_base64", "valid", "invalid");
                        check.note(&format!("oracle base64 decode: {e}"));
                        return check.finish();
                    }
                };
                if single_key {
                    // Single-key-deep: byte order is deterministic on both sides,
                    // so differing bytes are a real encoding bug (byte_for_byte is
                    // binding).
                    if rbytes == &oracle_bytes {
                        check.field("byte_for_byte", "match", "match");
                    } else {
                        check.field(
                            "byte_for_byte",
                            &B64.encode(&oracle_bytes),
                            &B64.encode(rbytes),
                        );
                        check.note("single-key-deep compound: binary bytes must match");
                    }
                } else {
                    // Multi-key compound: binary field order is the documented
                    // insertion-order divergence (DECISIONS.md D12) — Java's
                    // fastutil hash order vs Rust's insertion-ordered IndexMap
                    // put sequence — so byte_for_byte is not binding. It is
                    // reported as a soft field (this run may coincidentally
                    // match), and `semantic` below — both binaries re-read to
                    // the same canonical SNBT — is the binding check.
                    check.divergence("compound_key_order");
                    if rbytes == &oracle_bytes {
                        check.field_soft("byte_for_byte", "match", "match");
                    } else {
                        check.field_soft(
                            "byte_for_byte",
                            &B64.encode(&oracle_bytes),
                            &B64.encode(rbytes),
                        );
                    }
                }

                // Semantic: both binaries must read back to the same canonical SNBT.
                match (
                    rust_read_compound(&oracle_bytes),
                    rust_read_compound(rbytes),
                ) {
                    (Ok(o), Ok(r)) => {
                        let o_canon = describe_compound(&o).canonical;
                        let r_canon = describe_compound(&r).canonical;
                        check.field("semantic", &o_canon, &r_canon);
                    }
                    (Err(e1), _) => {
                        check.field("semantic_read_oracle", "ok", "err");
                        check.note(&format!("oracle bytes unreadable in rust: {e1}"));
                    }
                    (_, Err(e2)) => {
                        check.field("semantic_read_rust", "ok", "err");
                        check.note(&format!("rust bytes unreadable in rust: {e2}"));
                    }
                }
            }
            Err(rust_err) => {
                check.field("rust_encode", "ok", "err");
                check.note(&format!("rust encode error: {rust_err}"));
            }
        },
        Err(oracle_err) => match &rust_bytes {
            Ok(_) => {
                check.field("oracle_encode", "ok", "err");
                check.note(&format!("oracle error: {oracle_err}"));
            }
            Err(rust_err) => {
                check.field("valid_fixture", "encoded", "both rejected");
                check.note(&format!(
                    "valid encode fixture failed on both implementations; oracle: {oracle_err}; rust: {rust_err}"
                ));
            }
        },
    }
    check.finish()
}

/// Rust-internal read->write->read structural idempotence.
fn check_idem(id: &str, label: &str, bytes: &[u8]) -> Value {
    let mut check = Check::new("idem", id.to_string(), Some(label.to_string()));
    match rust_read_compound(bytes) {
        Err(e) => {
            check.field("read", "ok", "err");
            check.note(&format!("rust read error: {e}"));
            return check.finish();
        }
        Ok(first) => {
            let mut buf: Vec<u8> = Vec::new();
            {
                let mut out = DataOutputStream::new(&mut buf);
                if let Err(e) = nbt_io::write(&first, &mut out) {
                    check.field("write", "ok", "err");
                    check.note(&format!("rust write error: {e}"));
                    return check.finish();
                }
            }
            match rust_read_compound(&buf) {
                Err(e) => {
                    check.field("read_after_write", "ok", "err");
                    check.note(&format!("rust read-after-write error: {e}"));
                }
                Ok(second) => {
                    let ok = first == second;
                    check.field("structural", "equal", if ok { "equal" } else { "differ" });
                    if !ok {
                        check.note("read->write->read changed the tag tree");
                    }
                }
            }
        }
    }
    check.finish()
}

/// `component.json`: Paper's `ComponentSerialization.CODEC` decode->re-encode
/// under non-compressed `JsonOps` (the chat/title/player-info/scoreboard wire
/// form), vs the Rust port's decode->re-encode of the same input (issue #98).
///
/// - `accept` parity: does the Rust codec accept/reject what Paper accepts/
///   rejects?
/// - `canonical` byte identity: for accepted inputs, the Rust re-encode must
///   equal the live oracle's canonical AND the committed golden's canonical,
///   byte for byte (both sides serialize compactly with insertion order and no
///   HTML escaping).
/// - `golden_accept` provenance: the committed golden must agree with the live
///   oracle — a drift means Paper moved under us, not that Rust is wrong.
/// - Oracle infrastructure errors (the oracle process dies mid-session, e.g. a
///   dead/stale Paper runtime) are ALWAYS a hard mismatch — even when Rust also
///   rejects the input, the comparison produced no verdict and must never be
///   recorded as a match.
fn check_component_json<O: oracle::OracleCall>(
    oracle: Option<&mut O>,
    id: &str,
    input: &str,
    golden_accept: bool,
    golden_canonical: Option<&str>,
    codec: &std::sync::Arc<dyn rivet_serialization::codec::Codec<Component, JsonOps>>,
) -> Value {
    let mut check = Check::new("component.json", id.to_string(), Some(input.to_string()));
    if !golden_accept {
        check.declared_invalid();
    }

    let rust = rust_component_json(input, codec);
    check.rust_accept = Some(rust.is_ok());

    let Some(handle) = oracle else {
        // No Paper comparison possible. The Rust-vs-golden byte identity is
        // covered by the offline corpus tests in rivet-text; here just mark
        // the check skipped (consistent with the NBT kinds under --no-oracle).
        check.skip("oracle unavailable");
        return check.finish();
    };

    match handle.call("component.json", &[("input", input)]) {
        Ok(result) => {
            // Only an explicit boolean `accept` is a genuine Paper verdict.
            // A success response with `accept` missing or non-boolean produced
            // no verdict — fail closed (hard mismatch) rather than treat it as
            // a rejection, which could fabricate an accept/reject match.
            let Some(oracle_accept) = result["accept"].as_bool() else {
                check.field("oracle_accept", "boolean", "missing");
                check.note("oracle success without a boolean accept verdict");
                return check.finish();
            };
            check.oracle_accept = Some(oracle_accept);
            // Provenance: the committed golden is what this pinned Paper
            // produced at capture time; the live oracle must still agree.
            check.field(
                "golden_accept",
                &oracle_accept.to_string(),
                &golden_accept.to_string(),
            );

            match &rust {
                Ok(rust_canonical) => {
                    if oracle_accept {
                        let Some(oracle_canonical) = result["canonical"].as_str() else {
                            check.field("oracle_canonical", "string", "missing");
                            check.note("oracle accepted component without string canonical output");
                            return check.finish();
                        };
                        check.field("canonical_oracle", oracle_canonical, rust_canonical);
                        if let Some(golden) = golden_canonical {
                            check.field("canonical_golden", golden, rust_canonical);
                        }
                    } else {
                        check.field("accept", "reject", "accept");
                        check.note("Rust accepted a component Paper rejects");
                    }
                }
                Err(rust_err) => {
                    if oracle_accept {
                        check.field("accept", "accept", "reject");
                        check.note(&format!(
                            "Rust rejected a component Paper accepts: {rust_err}"
                        ));
                    } else {
                        // Both rejected — accept/reject parity holds; error text
                        // is informational only.
                        check.field_soft("accept", "reject", "reject");
                        check.note(&format!("both rejected; rust error: {rust_err}"));
                    }
                }
            }
        }
        Err(oracle_err) => match &rust {
            Ok(rust_canonical) => {
                check.field("oracle_accept", "accept", "error");
                check.note(&format!("oracle error: {oracle_err}"));
                let _ = rust_canonical;
            }
            Err(_) => {
                // Neither side produced a verdict — this is an unverified
                // comparison, not a match. Mark it explicitly so the gate never
                // records it under `matched` (Summary::record counts `!ok` as a
                // mismatch). The oracle may have died mid-session.
                check.field("oracle", "reachable", "error");
                check.note(&format!("oracle error (rust also rejected): {oracle_err}"));
            }
        },
    }
    check.finish()
}

/// Rust side of `component.json`. Shared with the offline corpus tests via
/// `rivet_text::component_serialization::json_canonical`, so the offline and
/// live compare can never drift apart.
fn rust_component_json(
    input: &str,
    codec: &std::sync::Arc<dyn rivet_serialization::codec::Codec<Component, JsonOps>>,
) -> Result<String, String> {
    rivet_text::component_serialization::json_canonical(codec, input)
}

// ---- main ----

/// Workspace-root `PARITY.md` scoreboard path. Points at the workspace root
/// (this crate is `tools/rivet-parity`, two levels down), so the file is
/// written in-place even when run from a worktree.
fn scoreboard_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("rivet-parity is exactly two levels under the workspace root")
        .join("PARITY.md")
}

/// The M1 terminal acceptance section of the scoreboard: the three live-server
/// scenario rows that this fixture-diff tool does not measure but
/// `scripts/gate.sh` exercises via `run-scenario`. Two are Paper-vs-Rivet
/// differentials (`join --server both`, `move --server both`); the third is the
/// Rivet-only `dwell --server rivet` wall-clock keepalive-survival gate, which
/// has no Paper comparison. Kept as a pure string function so the checked-in
/// PARITY.md and a regenerated scoreboard stay byte-identical — the unit test
/// asserts that identity against the committed file.
fn m1_scenario_gate_section() -> String {
    let mut s = String::new();
    s.push_str("\n### M1 scenario gate (join/move/dwell)\n\n");
    s.push_str(
        "The M1 terminal acceptance (issues #157/#160: keepalive survival + terminal M1 gate) \
         adds three live-server scenario rows that this fixture-diff tool does not measure: they \
         are exercised by `scripts/gate.sh` via `run-scenario` (exit 0 PASS / 1 FAIL / 3 \
         UNVERIFIED), never by `rivet-parity`. They are listed here so the DoD's PARITY.md rows \
         are present and explicit: two Paper-vs-Rivet differentials (`join --server both` and \
         `move --server both`) plus the Rivet-only `dwell --server rivet` wall-clock \
         keepalive-survival row.\n\n",
    );
    s.push_str("| scenario | servers | comparison | gate.sh row |\n");
    s.push_str("|---|---|---|---|\n");
    s.push_str("| `join --server both` | Paper + Rivet | Paper-vs-Rivet play transcript | `run-scenario.sh join --server both` |\n");
    s.push_str("| `move --server both` | Paper + Rivet | Paper-vs-Rivet authoritative movement transcript | `run-scenario.sh move --server both` |\n");
    s.push_str("| `dwell --server rivet` | Rivet only | Rivet-only wall-clock keepalive survival past the 30 s kick limit (no Paper comparison) | `run-scenario.sh dwell --server rivet` |\n");
    s
}

/// Counts for the live fixture snapshot, including any deliberate corpus cap.
struct ClosureReport {
    manifest_sha256: String,
    declared: usize,
    discovered: usize,
    executed: usize,
    matched: usize,
    diverged: usize,
    mismatched: usize,
    invalid_accepted: usize,
    invalid_rejected: usize,
    invalid_unavailable: usize,
    unreadable: usize,
    unlisted: usize,
    fixture_limit: Option<usize>,
}

impl ClosureReport {
    fn to_json(&self) -> Value {
        json!({
            "manifest_sha256": self.manifest_sha256,
            "declared": self.declared,
            "discovered": self.discovered,
            "executed": self.executed,
            "matched": self.matched,
            "diverged": self.diverged,
            "mismatched": self.mismatched,
            "invalid_accepted": self.invalid_accepted,
            "invalid_rejected": self.invalid_rejected,
            "invalid_unavailable": self.invalid_unavailable,
            "unreadable": self.unreadable,
            "unlisted": self.unlisted,
            "fixture_limit": self.fixture_limit,
        })
    }
}

fn render_scoreboard(summary: &Summary, closure: &ClosureReport, date: &str) -> String {
    let mut rows: BTreeMap<String, (usize, usize, usize, usize)> = BTreeMap::new();
    // NBT/SNBT checks are `rivet-nbt:*`; the component-JSON corpus (issue #98)
    // is `rivet-text:component.json`.
    for (kind, crate_name) in [
        ("snbt.parse", "rivet-nbt"),
        ("nbt.decode", "rivet-nbt"),
        ("nbt.encode", "rivet-nbt"),
        ("idem", "rivet-nbt"),
        ("component.json", "rivet-text"),
    ] {
        let total = summary.totals.get(kind).copied().unwrap_or(0);
        let skipped = summary.skipped.get(kind).copied().unwrap_or(0);
        // Skipped checks (e.g. oracle unavailable) were not measured; a row of
        // zeros would read as a total parity failure. Render only what ran.
        if total == 0 || total == skipped {
            continue;
        }
        rows.insert(
            format!("{crate_name}:{kind}"),
            (
                total - skipped,
                summary.matched.get(kind).copied().unwrap_or(0),
                summary.diverged.get(kind).copied().unwrap_or(0),
                summary.mismatched.get(kind).copied().unwrap_or(0),
            ),
        );
    }

    let mut md = String::new();
    md.push_str("# PARITY scoreboard\n\n");
    md.push_str(&format!(
        "Differential parity vs the pinned Paper Java oracle. Refreshed by the \
         `rivet-parity` tool (`cargo run -p rivet-parity -- --scoreboard`). \
         _Run date: {date}_\n\n"
    ));
    md.push_str("| crate/check | inputs | matched | diverged | mismatched | date |\n");
    md.push_str("|---|---|---|---|---|---|\n");
    for (check, (total, matched, diverged, mismatched)) in &rows {
        md.push_str(&format!(
            "| {check} | {total} | {matched} | {diverged} | {mismatched} | {date} |\n"
        ));
    }
    if let Some(cap) = closure.fixture_limit {
        md.push_str(&format!(
            "\n_Snapshot: fixture-backed rows above were generated with `--limit-fixtures={cap}` \
             (a deliberate capped run); the full corpus is the 432 committed M0 chunk-NBT fixtures._\n"
        ));
    }
    md.push_str("\n### Corpus closure\n\n");
    md.push_str(&format!(
        "Manifest SHA-256: `{}`\n\n",
        closure.manifest_sha256
    ));
    md.push_str("| declared | discovered | executed | matched | diverged | mismatched | invalid_accepted | invalid_rejected | invalid_unavailable | unreadable | unlisted |\n");
    md.push_str("|---|---|---|---|---|---|---|---|---|---|---|\n");
    md.push_str(&format!(
        "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
        closure.declared,
        closure.discovered,
        closure.executed,
        closure.matched,
        closure.diverged,
        closure.mismatched,
        closure.invalid_accepted,
        closure.invalid_rejected,
        closure.invalid_unavailable,
        closure.unreadable,
        closure.unlisted,
    ));
    md.push_str(&m1_scenario_gate_section());
    md.push_str("\n### Divergences\n\n");
    md.push_str("`compound_key_order` is the documented insertion-order divergence (DECISIONS.md D12): Rust's `CompoundTag` is insertion-ordered, so hand-built compounds emit Rust's put sequence while Java emits fastutil hash order; read-back fixtures round-trip byte-for-byte. All such checks remain `ok` and are counted under `diverged`, never under `mismatched`.\n");
    md.push_str("\n`component.json` must match Paper byte-for-byte: accept/reject parity and, for accepted entries, the canonical decode->re-encode under non-compressed `JsonOps`. The corpus's four `malformed-*-wrong-key` negatives pin the `ClickEvent`/`HoverEvent` codec field names (ShowText `value`, OpenUrl `url`, RunCommand `command`, CopyToClipboard `value`) as load-bearing. Any divergence is counted under `mismatched`.\n");
    md
}

fn write_scoreboard(summary: &Summary, closure: &ClosureReport) -> std::io::Result<()> {
    let date = chrono::Local::now().format("%Y-%m-%d").to_string();
    let md = render_scoreboard(summary, closure, &date);
    let path = scoreboard_path();
    let root = path.parent().expect("workspace root");
    // Use the same validated ledger, subsystem boundaries and LOC caps as the gate.
    let ledger = std::process::Command::new("python3")
        .current_dir(root)
        .args(["scripts/verify_debt.py", "--scoreboard"])
        .stderr(std::process::Stdio::inherit())
        .output()?;
    if !ledger.status.success() || ledger.stdout.is_empty() {
        return Err(std::io::Error::other(
            "could not render verification ledger",
        ));
    }
    let mut report = tempfile::NamedTempFile::new_in(root)?;
    writeln!(report, "{md}")?;
    report.write_all(&ledger.stdout)?;
    report.persist(&path)?;
    eprintln!("[rivet-parity] scoreboard written to {}", path.display());
    Ok(())
}

fn parse_fixture_limit(value: &str) -> usize {
    match value.parse() {
        Ok(limit) => limit,
        Err(_) => {
            eprintln!("invalid fixture limit {value:?}; expected a non-negative integer");
            std::process::exit(2);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("ops") {
        std::process::exit(ops::run_cli(&args[2..]));
    }
    let mut limit_fixtures: Option<usize> = None;
    let mut no_oracle = false;
    let mut require_oracle = false;
    let mut write_scoreboard_flag = false;
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--no-oracle" => no_oracle = true,
            "--require-oracle" => require_oracle = true,
            "--scoreboard" => write_scoreboard_flag = true,
            "--limit-fixtures" => {
                let Some(value) = args.get(index + 1) else {
                    eprintln!("--limit-fixtures requires a value");
                    std::process::exit(2);
                };
                limit_fixtures = Some(parse_fixture_limit(value));
                index += 1;
            }
            "--help" | "-h" => {
                eprintln!(
                    "rivet-parity: byte-for-byte NBT/SNBT parity diff vs the Paper Java oracle\n\
                     \n\
                     usage: cargo run -p rivet-parity [--no-oracle | --require-oracle] [--scoreboard] [--limit-fixtures N]\n\
                     \x20      cargo run -p rivet-parity -- ops <check|live|emit-corpus> ...  (oracle-op framework)\n\
                     \n\
                     JSON-Lines transcript on stdout, human summary on stderr.\n\
                     Exit codes: 0 VERIFIED (oracle ran, no hard mismatches);\n\
                     1 FAILED (oracle ran; parity diverged); 3 UNVERIFIED\n\
                     (oracle did not run — not a Paper comparison).\n\
                     --no-oracle      run the Rust-only checks without spawning the\n\
                                      oracle (the run is UNVERIFIED, exit 3)\n\
                     --require-oracle oracle boot failure is UNVERIFIED (exit 3) and\n\
                                      the run stops immediately instead of degrading.\n\
                                      The merge gate always passes this flag.\n\
                     --scoreboard     also emit/refresh PARITY.md at the workspace root.\n\
                     The oracle needs the M0 Paper runtime; point RIVET_PAPER_JAR,\n\
                     RIVET_PAPER_LIBRARIES, RIVET_PAPER_RUNTIME_JAR at it."
                );
                return;
            }
            other => {
                if let Some(value) = other.strip_prefix("--limit-fixtures=") {
                    if value.is_empty() {
                        eprintln!("--limit-fixtures requires a value");
                        std::process::exit(2);
                    }
                    limit_fixtures = Some(parse_fixture_limit(value));
                } else {
                    eprintln!("unknown argument: {other}");
                    std::process::exit(2);
                }
            }
        }
        index += 1;
    }
    if no_oracle && require_oracle {
        eprintln!("--no-oracle and --require-oracle are mutually exclusive");
        std::process::exit(2);
    }

    let closure = match corpus::load_fixture_closure() {
        Ok(closure) => closure,
        Err(corpus::ClosureError::Absent(error)) => {
            eprintln!("[rivet-parity] CORPUS BLOCKER: {error}");
            std::process::exit(EXIT_UNVERIFIED);
        }
        Err(corpus::ClosureError::Invalid(error)) => {
            eprintln!("[rivet-parity] FATAL: {error}");
            std::process::exit(1);
        }
    };

    let mut summary = Summary::default();
    let mut transcript: Vec<Value> = Vec::new();
    // Whether any Paper comparison actually ran. Decides VERIFIED vs
    // UNVERIFIED at the end — an oracle that could not boot never exits 0.
    let mut oracle_ran = false;

    let mut oracle_handle = if no_oracle {
        None
    } else {
        match oracle::Oracle::spawn() {
            Ok(mut o) => {
                oracle_ran = true;
                match o.provenance() {
                    Ok(p) => eprintln!(
                        "[rivet-parity] oracle: Paper {} ({}) sha256 {}",
                        p["paper_implementation"].as_str().unwrap_or("?"),
                        p["paper_commit"].as_str().unwrap_or("?"),
                        p["paper_sha256"]
                            .as_str()
                            .unwrap_or("?")
                            .get(..12)
                            .unwrap_or("?"),
                    ),
                    Err(e) => eprintln!("[rivet-parity] oracle ping warning: {e}"),
                }
                Some(o)
            }
            Err(e) => {
                eprintln!("[rivet-parity] ORACLE BLOCKER: {e}");
                if require_oracle {
                    eprintln!(
                        "[rivet-parity] --require-oracle: oracle boot failure is UNVERIFIED (exit {EXIT_UNVERIFIED})"
                    );
                    std::process::exit(EXIT_UNVERIFIED);
                }
                eprintln!(
                    "[rivet-parity] continuing with Rust-only checks (idem + internal round-trips)"
                );
                None
            }
        }
    };
    let mut oracle = oracle_handle.as_mut();

    // ---- snbt.parse: hand-built corpus ----
    for (label, input) in corpus::parse_corpus() {
        let check = check_snbt_parse(
            oracle.as_deref_mut(),
            &format!("parse.{label}"),
            input,
            true,
        );
        summary.record(&check);
        transcript.push(check);
    }

    // ---- snbt.parse: deliberately-invalid corpus (accept/reject parity) ----
    for (label, input) in corpus::invalid_corpus() {
        let check = check_snbt_parse(
            oracle.as_deref_mut(),
            &format!("parse-invalid.{label}"),
            input,
            false,
        );
        summary.record(&check);
        transcript.push(check);
    }

    // ---- exact-manifest chunk fixtures ----
    let mut fixture_files = closure.files.iter().collect::<Vec<_>>();
    if let Some(n) = limit_fixtures {
        fixture_files.truncate(n);
    }
    eprintln!(
        "[rivet-parity] fixtures: executing {} of {} manifest-closed chunk-NBT files under {}",
        fixture_files.len(),
        closure.declared,
        closure.chunk_root.display()
    );

    for fixture in &fixture_files {
        let label = &fixture.label;
        let bytes = &fixture.bytes;

        let check = check_nbt_decode(
            oracle.as_deref_mut(),
            &format!("decode.{label}"),
            label,
            bytes,
        );
        summary.record(&check);
        transcript.push(check);

        let check = check_idem(&format!("idem.{label}"), label, bytes);
        summary.record(&check);
        transcript.push(check);
    }

    // ---- snbt.parse of fixture canonical SNBT + nbt.encode of it ----
    for fixture in &fixture_files {
        let label = &fixture.label;
        let bytes = &fixture.bytes;
        let compound = match rust_read_compound(bytes) {
            Ok(compound) => compound,
            Err(error) => {
                let mut check = Check::new(
                    "fixture.prepare",
                    format!("prepare.{label}"),
                    Some(label.clone()),
                );
                check.field("valid_fixture", "decoded", "rust rejected");
                check.note(&format!(
                    "manifest-declared valid NBT is unreadable: {error}"
                ));
                let check = check.finish();
                summary.record(&check);
                transcript.push(check);
                continue;
            }
        };
        let canonical = describe_compound(&compound).canonical;

        let check = check_snbt_parse(
            oracle.as_deref_mut(),
            &format!("parse-fixture.{label}"),
            &canonical,
            true,
        );
        summary.record(&check);
        transcript.push(check);

        let single_key = is_single_key_deep(&Tag::Compound(compound.clone()));
        let check = check_nbt_encode(
            oracle.as_deref_mut(),
            &format!("encode-fixture.{label}"),
            &canonical,
            single_key,
        );
        summary.record(&check);
        transcript.push(check);
    }

    // ---- nbt.encode: hand-built corpus ----
    for (label, input) in corpus::encode_corpus() {
        let single_key = rust_parse_snbt(&input)
            .map(|t| is_single_key_deep(&t))
            .unwrap_or(false);
        let check = check_nbt_encode(
            oracle.as_deref_mut(),
            &format!("encode.{label}"),
            &input,
            single_key,
        );
        summary.record(&check);
        transcript.push(check);
    }

    // ---- component.json: exact bytes validated during closure preflight ----
    let codec = rivet_text::component_serialization::codec();
    for entry in &closure.text_entries {
        let check = check_component_json(
            oracle.as_deref_mut(),
            &format!("component.{id}", id = entry.id),
            &entry.input,
            entry.accept,
            entry.canonical.as_deref(),
            &codec,
        );
        summary.record(&check);
        transcript.push(check);
    }
    eprintln!(
        "[rivet-parity] text corpus: {} component.json entries under {}",
        closure.text_entries.len(),
        corpus::text_fixtures_dir()
            .map(|d| d.display().to_string())
            .unwrap_or_else(|| "?".into())
    );

    // ---- emit transcript + summary ----
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    for check in &transcript {
        let line = serde_json::to_string(check).expect("serialize check");
        let _ = writeln!(out, "{line}");
    }

    let skipped = summary.skipped.values().sum::<usize>();
    let full_declared_checks = corpus::parse_corpus().len()
        + corpus::invalid_corpus().len()
        + corpus::encode_corpus().len()
        + closure.declared * 4
        + closure.text_entries.len();
    let closure_report = ClosureReport {
        manifest_sha256: closure.manifest_sha256,
        declared: full_declared_checks,
        discovered: corpus::parse_corpus().len()
            + corpus::invalid_corpus().len()
            + corpus::encode_corpus().len()
            + closure.discovered * 4
            + closure.text_entries.len(),
        executed: transcript.len() - skipped,
        matched: summary.matched.values().sum::<usize>(),
        diverged: summary.diverged.values().sum::<usize>(),
        mismatched: summary.mismatched.values().sum::<usize>(),
        invalid_accepted: summary.invalid_accepted,
        invalid_rejected: summary.invalid_rejected,
        invalid_unavailable: summary.invalid_unavailable,
        unreadable: 0,
        unlisted: 0,
        fixture_limit: limit_fixtures,
    };
    let stats = json!({
        "total": transcript.len(),
        "matched": closure_report.matched,
        "diverged": closure_report.diverged,
        "mismatched": closure_report.mismatched,
        "skipped": skipped,
        "closure": closure_report.to_json(),
    });
    let _ = writeln!(
        out,
        "{}",
        serde_json::to_string(&json!({"kind": "stats", "stats": stats})).expect("stats")
    );
    let _ = out.flush();

    // Refresh the checked-in PARITY.md scoreboard (in place, at the workspace
    // root) when asked. Runs regardless of hard mismatches so a red gate is
    // reflected in the committed numbers.
    if write_scoreboard_flag && let Err(error) = write_scoreboard(&summary, &closure_report) {
        eprintln!("[rivet-parity] scoreboard write failed: {error}");
        std::process::exit(1);
    }

    // Human summary on stderr.
    eprintln!();
    eprintln!("=== rivet-nbt vs Paper Java oracle — parity summary ===");
    // Invalid-corpus checks carry kind "snbt.parse" too; their ids are
    // prefixed `parse-invalid.` in the transcript.
    let kinds = [
        "snbt.parse",
        "nbt.decode",
        "nbt.encode",
        "idem",
        "component.json",
    ];
    for kind in kinds {
        let total = summary.totals.get(kind).copied().unwrap_or(0);
        if total == 0 {
            continue;
        }
        let matched = summary.matched.get(kind).copied().unwrap_or(0);
        let diverged = summary.diverged.get(kind).copied().unwrap_or(0);
        let mismatched = summary.mismatched.get(kind).copied().unwrap_or(0);
        let skipped = summary.skipped.get(kind).copied().unwrap_or(0);
        eprintln!(
            "  {kind:<18} total={total:<5} matched={matched:<5} diverged={diverged:<5} mismatched={mismatched:<4} skipped={skipped}"
        );
    }
    eprintln!();
    eprintln!(
        "  TOTAL matched={} diverged={} mismatched={} skipped={}",
        stats["matched"], stats["diverged"], stats["mismatched"], stats["skipped"]
    );
    eprintln!(
        "  CLOSURE declared={} discovered={} executed={} invalid_rejected={} invalid_accepted={} invalid_unavailable={} unreadable=0 unlisted=0 manifest={}",
        stats["closure"]["declared"],
        stats["closure"]["discovered"],
        stats["closure"]["executed"],
        stats["closure"]["invalid_rejected"],
        stats["closure"]["invalid_accepted"],
        stats["closure"]["invalid_unavailable"],
        stats["closure"]["manifest_sha256"].as_str().unwrap_or("?")
    );
    if !summary.hard_ids.is_empty() {
        eprintln!();
        eprintln!("  HARD MISMATCHES ({}):", summary.hard_ids.len());
        for id in &summary.hard_ids {
            eprintln!("    - {id}");
        }
        eprintln!();
        eprintln!("  STATUS: FAILED (parity diverged vs Paper)");
        std::process::exit(1);
    }
    if !oracle_ran {
        eprintln!();
        eprintln!("  STATUS: UNVERIFIED (oracle did not run; no Paper comparison was made)");
        std::process::exit(EXIT_UNVERIFIED);
    }
    if summary.mismatched.values().sum::<usize>() == 0 {
        eprintln!("  RESULT: byte-for-byte parity holds (within documented divergences)");
    }
    eprintln!("  STATUS: VERIFIED (all oracle checks ran)");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regeneration identity for the M1 scenario-gate section: the checked-in
    /// PARITY.md is produced by `rivet-parity --scoreboard`, so the generator's
    /// section must appear in the committed file byte-for-byte. A hand-edited
    /// PARITY.md that drifts from the generator (or a generator change that
    /// forgets the committed file) fails here.
    #[test]
    fn m1_scenario_gate_section_matches_committed_parity_md() {
        let committed = std::fs::read_to_string(scoreboard_path())
            .expect("workspace-root PARITY.md must exist next to the crate");
        let section = m1_scenario_gate_section();
        assert!(
            committed.contains(&section),
            "committed PARITY.md must contain the generator's M1 section verbatim;\nmissing:\n{section}"
        );
    }

    use rivet_serialization::codec::Codec;

    /// A stub oracle that answers every `component.json` call with one canned
    /// outcome — the JVM never boots. Lets the accept/canonical decision logic
    /// in `check_component_json` be exercised directly (issue #98).
    struct StubOracle {
        response: Result<serde_json::Value, oracle::OracleCallError>,
    }

    impl oracle::OracleCall for StubOracle {
        fn call(
            &mut self,
            _op: &str,
            _fields: &[(&str, &str)],
        ) -> Result<Value, oracle::OracleCallError> {
            self.response.clone()
        }
    }

    fn component_codec() -> std::sync::Arc<dyn Codec<Component, JsonOps>> {
        rivet_text::component_serialization::codec()
    }

    /// The load-bearing counterfactual for the oracle-error path: when the
    /// oracle process dies (a dead/stale Paper runtime), the check is a HARD
    /// mismatch — even when Rust also rejects the input, the comparison
    /// produced no verdict and must never be recorded as a match.
    #[test]
    fn component_json_oracle_error_hard_fails_even_when_rust_rejects() {
        let mut oracle = StubOracle {
            response: Err(oracle::OracleCallError::Unavailable(
                "oracle closed stdout (did it crash?)".to_string(),
            )),
        };
        // Not valid JSON, so Rust rejects it too — both sides are "down".
        let check = check_component_json(
            Some(&mut oracle),
            "component.broken",
            "{broken",
            /* golden_accept */ false,
            /* golden_canonical */ None,
            &component_codec(),
        );
        assert!(
            !check["ok"].as_bool().unwrap(),
            "oracle infra error must never be recorded as a match"
        );
        let note = check["note"].as_str().unwrap();
        assert!(
            note.contains("oracle error"),
            "note should surface the oracle error, got: {note}"
        );

        // And it lands under `mismatched`, never `matched`.
        let mut summary = Summary::default();
        summary.record(&check);
        assert_eq!(summary.mismatched.get("component.json"), Some(&1));
        assert!(!summary.matched.contains_key("component.json"));
    }

    /// Fail-closed on a missing/non-boolean `accept`: a success response whose
    /// `accept` is absent (or not a JSON boolean) produced no Paper verdict and
    /// must be a HARD mismatch — it must never be interpreted as Paper
    /// rejecting, which could fabricate an accept/reject match when Rust also
    /// rejects. Only an explicit `Some(false)` is a genuine rejection.
    #[test]
    fn component_json_non_boolean_accept_hard_fails() {
        for bad_response in [
            json!({}),                   // accept key absent
            json!({ "accept": "true" }), // string, not boolean
            json!({ "accept": 1 }),      // number, not boolean
            json!({ "accept": null }),   // null, not boolean
        ] {
            let mut oracle = StubOracle {
                response: Ok(bad_response),
            };
            // Rust rejects this input too — the old `unwrap_or(false)` would
            // have recorded a bogus accept/reject match.
            let check = check_component_json(
                Some(&mut oracle),
                "component.no-verdict",
                "{broken",
                /* golden_accept */ false,
                /* golden_canonical */ None,
                &component_codec(),
            );
            assert!(
                !check["ok"].as_bool().unwrap(),
                "missing/non-boolean accept must never be recorded as a match: {check}"
            );
            let mut summary = Summary::default();
            summary.record(&check);
            assert_eq!(summary.mismatched.get("component.json"), Some(&1));
            assert!(!summary.matched.contains_key("component.json"));
        }
    }

    /// The genuine rejection is explicit `Some(false)` — a boolean `accept:
    /// false` with Rust also rejecting is an accept/reject parity match.
    #[test]
    fn component_json_explicit_false_accept_is_a_genuine_rejection() {
        let mut oracle = StubOracle {
            response: Ok(json!({ "accept": false })),
        };
        let check = check_component_json(
            Some(&mut oracle),
            "component.reject",
            "{broken",
            /* golden_accept */ false,
            /* golden_canonical */ None,
            &component_codec(),
        );
        assert!(
            check["ok"].as_bool().unwrap(),
            "explicit boolean accept:false with Rust rejecting is a genuine match: {check}"
        );
    }

    /// The happy path: Paper accepts with a canonical that equals Rust's
    /// re-encode — the check passes.
    #[test]
    fn component_json_both_accept_and_canonical_identical_passes() {
        let mut oracle = StubOracle {
            response: Ok(json!({
                "accept": true,
                "canonical": "{\"text\":\"hello\",\"bold\":true}",
            })),
        };
        let check = check_component_json(
            Some(&mut oracle),
            "component.hello",
            "{\"text\":\"hello\",\"bold\":true}",
            /* golden_accept */ true,
            Some("{\"text\":\"hello\",\"bold\":true}"),
            &component_codec(),
        );
        assert!(
            check["ok"].as_bool().unwrap(),
            "matching accept + canonical should pass: {check}"
        );
    }

    /// Both sides reject (Paper's verdict is reject and the Rust codec rejects
    /// the same input) — accept/reject parity holds, so the check passes.
    #[test]
    fn component_json_both_reject_passes() {
        let mut oracle = StubOracle {
            response: Ok(json!({ "accept": false })),
        };
        // Wrong field name inside hover_event: Paper rejects it and the Rust
        // codec rejects the hover_event itself.
        let check = check_component_json(
            Some(&mut oracle),
            "component.wrong-key",
            "{\"text\":\"h\",\"hover_event\":{\"action\":\"show_text\",\"contents\":\"x\"}}",
            /* golden_accept */ false,
            None,
            &component_codec(),
        );
        assert!(
            check["ok"].as_bool().unwrap(),
            "both-reject accept parity should pass: {check}"
        );
    }

    #[test]
    fn valid_snbt_both_fail_is_a_hard_mismatch() {
        let mut oracle = StubOracle {
            response: Err(oracle::OracleCallError::Rejected(
                "Paper rejected".to_string(),
            )),
        };
        let check = check_snbt_parse(Some(&mut oracle), "valid.broken", "{broken", true);
        assert!(!check["ok"].as_bool().unwrap(), "{check}");
    }

    #[test]
    fn declared_invalid_snbt_both_reject_is_a_match() {
        let mut oracle = StubOracle {
            response: Err(oracle::OracleCallError::Rejected(
                "Paper rejected".to_string(),
            )),
        };
        let check = check_snbt_parse(Some(&mut oracle), "parse-invalid.broken", "{broken", false);
        assert!(check["ok"].as_bool().unwrap(), "{check}");
    }

    #[test]
    fn declared_invalid_snbt_oracle_unavailable_is_a_hard_mismatch() {
        let mut oracle = StubOracle {
            response: Err(oracle::OracleCallError::Unavailable(
                "oracle closed stdout".to_string(),
            )),
        };
        let check = check_snbt_parse(Some(&mut oracle), "parse-invalid.broken", "{broken", false);
        assert!(!check["ok"].as_bool().unwrap(), "{check}");
        let mut summary = Summary::default();
        summary.record(&check);
        assert_eq!(summary.mismatched.get("snbt.parse"), Some(&1));
        assert!(!summary.matched.contains_key("snbt.parse"));
        assert_eq!(summary.invalid_accepted, 0);
        assert_eq!(summary.invalid_rejected, 0);
        assert_eq!(summary.invalid_unavailable, 1);
    }

    #[test]
    fn invalid_snbt_accounting_uses_verdicts_instead_of_comparison_success() {
        use oracle::OracleCallError::{Rejected, Unavailable};
        for (input, response, expected) in [
            ("{broken", Err(Rejected("parse error".into())), (0, 1, 0)),
            ("1", Err(Rejected("parse error".into())), (1, 0, 0)),
            ("{broken", Ok(json!({})), (1, 0, 0)),
            ("1", Err(Unavailable("closed stdout".into())), (1, 0, 0)),
            (
                "{broken",
                Err(Unavailable("closed stdout".into())),
                (0, 0, 1),
            ),
        ] {
            let mut oracle = StubOracle { response };
            let check = check_snbt_parse(Some(&mut oracle), "invalid.verdict", input, false);
            let mut summary = Summary::default();
            summary.record(&check);
            assert_eq!(
                (
                    summary.invalid_accepted,
                    summary.invalid_rejected,
                    summary.invalid_unavailable
                ),
                expected,
                "{check}"
            );
            assert_eq!(
                check["ok"],
                expected.1 == 1,
                "only genuine both-rejection passes: {check}"
            );
        }
    }

    #[test]
    fn invalid_component_missing_oracle_verdict_does_not_fabricate_acceptance() {
        for response in [
            Ok(json!({})),
            Err(oracle::OracleCallError::Unavailable("closed stdout".into())),
        ] {
            let mut oracle = StubOracle { response };
            let check = check_component_json(
                Some(&mut oracle),
                "component.invalid",
                "{",
                false,
                None,
                &component_codec(),
            );
            let mut summary = Summary::default();
            summary.record(&check);
            assert_eq!(summary.invalid_accepted, 0, "{check}");
            assert_eq!(summary.invalid_rejected, 0, "{check}");
            assert_eq!(summary.invalid_unavailable, 1, "{check}");
            assert_eq!(summary.mismatched.get("component.json"), Some(&1));
        }
    }

    #[test]
    fn valid_nbt_both_fail_is_a_hard_mismatch() {
        let mut oracle = StubOracle {
            response: Err(oracle::OracleCallError::Rejected(
                "Paper rejected".to_string(),
            )),
        };
        let check = check_nbt_decode(Some(&mut oracle), "decode.broken", "broken.nbt", b"bad");
        assert!(!check["ok"].as_bool().unwrap(), "{check}");
    }

    #[test]
    fn valid_encode_both_fail_is_a_hard_mismatch() {
        let mut oracle = StubOracle {
            response: Err(oracle::OracleCallError::Rejected(
                "Paper rejected".to_string(),
            )),
        };
        let check = check_nbt_encode(Some(&mut oracle), "encode.broken", "{broken", true);
        assert!(!check["ok"].as_bool().unwrap(), "{check}");
    }

    #[test]
    fn valid_component_both_fail_is_a_hard_mismatch() {
        let mut oracle = StubOracle {
            response: Ok(json!({ "accept": false, "error": "SyntaxException" })),
        };
        let check = check_component_json(
            Some(&mut oracle),
            "component.valid-but-broken",
            "{not-valid-json",
            true,
            Some("\"ok\""),
            &component_codec(),
        );
        assert!(!check["ok"].as_bool().unwrap(), "{check}");
    }

    #[test]
    fn valid_snbt_malformed_oracle_output_is_a_hard_mismatch() {
        let mut oracle = StubOracle {
            response: Ok(json!({ "snbt": "1b" })),
        };
        let check = check_snbt_parse(Some(&mut oracle), "parse.malformed-oracle", "1b", true);
        assert!(!check["ok"].as_bool().unwrap(), "{check}");
    }

    #[test]
    fn valid_nbt_decode_malformed_oracle_output_is_a_hard_mismatch() {
        let bytes = rust_encode_compound("{a:1}").unwrap();
        let mut oracle = StubOracle {
            response: Ok(json!({ "snbt": "{a:1}" })),
        };
        let check = check_nbt_decode(
            Some(&mut oracle),
            "decode.malformed-oracle",
            "fixture.nbt",
            &bytes,
        );
        assert!(!check["ok"].as_bool().unwrap(), "{check}");
    }

    #[test]
    fn valid_nbt_encode_missing_base64_is_a_hard_mismatch() {
        let mut oracle = StubOracle {
            response: Ok(json!({
                "snbt": "{a:1}",
                "pretty_snbt": "{\n    a: 1\n}",
                "tag_type": "TAG_Compound",
                "tag_id": 10,
                "bytes": 10,
            })),
        };
        let check = check_nbt_encode(Some(&mut oracle), "encode.missing-base64", "{a:1}", true);
        assert!(!check["ok"].as_bool().unwrap(), "{check}");
    }

    #[test]
    fn valid_component_missing_canonical_is_a_hard_mismatch() {
        let mut oracle = StubOracle {
            response: Ok(json!({ "accept": true })),
        };
        let check = check_component_json(
            Some(&mut oracle),
            "component.missing-canonical",
            "\"hi\"",
            true,
            Some("\"hi\""),
            &component_codec(),
        );
        assert!(!check["ok"].as_bool().unwrap(), "{check}");
    }

    #[test]
    fn scoreboard_records_exact_corpus_closure_counts_and_manifest_hash() {
        let mut summary = Summary::default();
        summary.totals.insert("snbt.parse".to_string(), 170);
        summary.matched.insert("snbt.parse".to_string(), 170);
        let closure = ClosureReport {
            manifest_sha256: "deadbeef".to_string(),
            declared: 1995,
            discovered: 1995,
            executed: 1995,
            matched: 1974,
            diverged: 21,
            mismatched: 0,
            invalid_accepted: 0,
            invalid_rejected: 37,
            invalid_unavailable: 0,
            unreadable: 0,
            unlisted: 0,
            fixture_limit: None,
        };
        let md = render_scoreboard(&summary, &closure, "2026-11-21");
        assert!(md.contains("### Corpus closure"), "{md}");
        assert!(md.contains("Manifest SHA-256: `deadbeef`"), "{md}");
        assert!(
            md.contains("| 1995 | 1995 | 1995 | 1974 | 21 | 0 | 0 | 37 | 0 | 0 | 0 |"),
            "{md}"
        );
    }
}
