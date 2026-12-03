//! `reference/credential-masking.md` held against `capsule_runtime::secret_mask`: it names the
//! marker and the minimum length the code uses, says what is masked and what is not, states the
//! line-break rule and that masking is a second line of defence and not a permission, and is in
//! the site's nav.

use std::{fs, path::PathBuf};

use capsule_runtime::secret_mask::{MARKER, MIN_MASKED_LEN};

const PAGE: &str = "reference/credential-masking.md";

fn docs_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs")
}

fn page() -> String {
    fs::read_to_string(docs_dir().join("content").join(PAGE))
        .unwrap_or_else(|err| panic!("{PAGE}: {err}"))
}

/// The text of the `##` section whose heading carries `{ #anchor }`, up to the next `##`.
fn section(page: &str, anchor: &str) -> String {
    let marker = format!("{{ #{anchor} }}");
    let start = page
        .lines()
        .position(|line| line.starts_with("## ") && line.contains(&marker))
        .unwrap_or_else(|| panic!("no `## ... {marker}` section in {PAGE}"));
    page.lines()
        .skip(start + 1)
        .take_while(|line| !line.starts_with("## "))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn the_page_names_the_marker_and_the_minimum_the_code_uses() {
    let page = page();
    let matching = section(&page, "matching");
    assert!(
        matching.contains(&format!("`{MARKER}`")),
        "the matching table names the marker `{MARKER}`"
    );
    assert!(
        matching.contains(&format!("`{MIN_MASKED_LEN}` bytes")),
        "the matching table names the minimum of {MIN_MASKED_LEN} bytes"
    );
    let not_masked = section(&page, "what-is-not-masked");
    assert!(
        not_masked.contains(&format!("shorter than `{MIN_MASKED_LEN}` bytes")),
        "the not-masked table lists values under the minimum"
    );
}

#[test]
fn the_page_states_the_line_break_rule() {
    let matching = section(&page(), "matching");
    let row = matching
        .lines()
        .find(|line| line.starts_with("| Line breaks |"))
        .expect("a `Line breaks` row");
    for needed in [
        "`\\n`",
        "`\\r\\n`",
        "masked whole",
        "one marker",
        "No other separator",
    ] {
        assert!(
            row.contains(needed),
            "the line-break row says {needed}: {row}"
        );
    }
}

#[test]
fn the_page_has_a_masked_and_a_not_masked_section() {
    let page = page();
    let masked = section(&page, "what-is-masked");
    for sink in [
        "`trace.jsonl`",
        "`blobs/<sha256>`",
        "`logs/shell-<ms>.log`",
        "`out/result.txt`",
        "`completion.json`",
        "`mur run --output`",
        "~/.murmur/conversations/",
    ] {
        assert!(masked.contains(sink), "what-is-masked names {sink}");
    }
    let not_masked = section(&page, "what-is-not-masked");
    for case in [
        "What a hook receives",
        "Image blobs",
        "What is sent upstream",
        "A transformed value",
        "all-digit",
        "Records written before masking existed",
    ] {
        assert!(not_masked.contains(case), "what-is-not-masked lists {case}");
    }
}

#[test]
fn the_page_says_masking_is_a_second_line_of_defence_not_a_permission() {
    let page = page();
    let intro: String = page
        .lines()
        .take_while(|line| !line.starts_with("## "))
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        intro.contains("Masking is a second line of defence, not a permission."),
        "{intro}"
    );
    assert!(
        intro.contains("does not stop a capsule reading or"),
        "{intro}"
    );
}

#[test]
fn mkdocs_lists_the_page_and_its_neighbours_link_it() {
    let mkdocs = fs::read_to_string(docs_dir().join("mkdocs.yml")).unwrap();
    assert!(
        mkdocs.contains(&format!("Credential Masking: {PAGE}")),
        "docs/mkdocs.yml lists {PAGE}"
    );
    for linking in ["reference/config.md", "reference/untrusted-fence.md"] {
        let text = fs::read_to_string(docs_dir().join("content").join(linking)).unwrap();
        assert!(
            text.contains("(credential-masking.md"),
            "{linking} links the masking page"
        );
    }
}
