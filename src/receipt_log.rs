//! Receipt-only log surface for portable hosts (issue #3).
//!
//! Log shippers want exactly one JSON line per invocation. This module adds
//! that sink *alongside* the default portable surface (one JSON receipt on
//! stdout) without changing any existing behaviour: `adapters::portable::run`
//! is untouched, and this module is opt-in by import.
use crate::runtime::{handle, Provider, Receipt, MAX_INVOCATION_BYTES};
use std::io::{Read, Write};

/// Run one portable invocation exactly like `adapters::portable::run`, then
/// additionally emit one serialized `Receipt` line (newline-terminated) to
/// `receipt_sink`.
///
/// `output` keeps the default surface (receipt JSON + newline); `receipt_sink`
/// is the configurable log destination (file, pipe, socket). Both receive the
/// identical serialized receipt, so consumers never diverge.
pub fn run_with_receipt_log<R, W, S>(
    input: R,
    mut output: W,
    mut receipt_sink: S,
) -> std::io::Result<Receipt>
where
    R: Read,
    W: Write,
    S: Write,
{
    let mut raw = Vec::with_capacity(4096);
    input
        .take((MAX_INVOCATION_BYTES + 1) as u64)
        .read_to_end(&mut raw)?;
    let receipt = handle(&raw, Provider::Local, "stdin");
    let line = serialize_receipt_line(&receipt);
    output.write_all(line.as_bytes())?;
    receipt_sink.write_all(line.as_bytes())?;
    Ok(receipt)
}

/// Serialize one receipt as a single newline-terminated JSON line.
///
/// The receipt is a bounded JSON tree, so serialization cannot fail on a
/// well-formed receipt; the fallback keeps the line contract (exactly one
/// newline-terminated line) even in a pathological case.
pub fn serialize_receipt_line(receipt: &Receipt) -> String {
    match serde_json::to_string(receipt) {
        Ok(text) => format!("{text}\n"),
        Err(_) => "{}\n".to_owned(),
    }
}