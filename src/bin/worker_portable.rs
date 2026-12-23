fn main() -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    // Opt-in receipt-log sink (issue #10): when ATTO_RECEIPT_LOG_PATH is set,
    // each receipt line is additionally mirrored to that file (append mode).
    // Unset or empty keeps the default stdout-only surface exactly as before.
    let receipt = match std::env::var("ATTO_RECEIPT_LOG_PATH") {
        Ok(path) if !path.is_empty() => {
            let sink = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)?;
            atto_lambdas::receipt_log::run_with_receipt_log(stdin.lock(), stdout.lock(), sink)?
        }
        _ => atto_lambdas::adapters::portable::run(stdin.lock(), stdout.lock())?,
    };
    std::process::exit(if receipt.ok { 0 } else { 2 });
}
