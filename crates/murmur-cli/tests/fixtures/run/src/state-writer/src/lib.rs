// A tool that exercises the `state` preopen the way a real artifact would: one append per
// invocation, then a read-back of everything previous invocations left. The line count it
// returns is what makes durability observable from outside the guest — a fresh session workdir
// on every launch means the count can only grow if the store itself survived.
//
// Each invocation also files `reports/<count>.json` twice, in the store and in the work folder,
// creating each `reports/` when it is missing. The same guest creating the same entries in both
// places shows what differs between them.
//
// Failures are reported rather than trapped, so the default-deny case (no `capabilities.state`,
// so no `state` preopen) is a readable outcome instead of an indistinguishable crash.
wit_bindgen::generate!({
    path: "../../../../../../capsule-runtime/wit/guest",
    world: "tool",
    generate_all,
});

use std::io::Write;

const NOTES: &str = "state/notes.jsonl";
const REPORTS: [&str; 2] = ["state/reports", "reports"];

struct StateWriter;

impl exports::murmur::tool::run::Guest for StateWriter {
    fn run(input: exports::murmur::tool::run::ToolInput) -> exports::murmur::tool::run::ToolResult {
        let summary =
            match append_and_count(input.data.as_deref().unwrap_or("note")).and_then(file_report) {
                Ok(lines) => lines.to_string(),
                Err(message) => format!("state-denied: {message}"),
            };

        exports::murmur::tool::run::ToolResult {
            status: exports::murmur::tool::run::Status::Passed,
            summary: Some(summary),
            data: None,
            data_path: None,
            truncated: false,
            metadata: Vec::new(),
            attachments: Vec::new(),
        }
    }
}

/// Append one line to the store, then report how many lines are readable there.
fn append_and_count(note: &str) -> Result<usize, String> {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(NOTES)
        .map_err(|err| err.to_string())?;
    writeln!(file, "{{\"note\":\"{note}\"}}").map_err(|err| err.to_string())?;
    drop(file);

    let contents = std::fs::read_to_string(NOTES).map_err(|err| err.to_string())?;
    Ok(contents.lines().filter(|line| !line.is_empty()).count())
}

/// Write `<lines>.json` into each of [`REPORTS`], creating the folder first when it is missing.
fn file_report(lines: usize) -> Result<usize, String> {
    for reports in REPORTS {
        match std::fs::create_dir(reports) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err.to_string()),
        }
        std::fs::write(
            format!("{reports}/{lines}.json"),
            format!("{{\"lines\":{lines}}}\n"),
        )
        .map_err(|err| err.to_string())?;
    }
    Ok(lines)
}

export!(StateWriter);
