use super::*;

/// A fake value of `len` bytes, assembled at run time so no source line carries one.
fn fake(len: usize) -> String {
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).expect("random bytes");
    let mut value: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    value.insert_str(0, "fk");
    while value.len() < len {
        value.push('q');
    }
    value.truncate(len);
    value
}

fn mask_with(values: &[&str]) -> SecretMask {
    let mut mask = SecretMask::new();
    for value in values {
        mask.register(value);
    }
    mask
}

// ── S1: a registered value becomes the marker and nothing else changes ───────

#[test]
fn every_occurrence_becomes_the_marker_with_surrounding_bytes_unchanged() {
    let value = fake(24);
    let mask = mask_with(&[&value]);
    let text = format!("a {value} b ({value}) é{value}\tend");
    assert_eq!(
        mask.mask_text(&text),
        "a [redacted] b ([redacted]) é[redacted]\tend"
    );
}

#[test]
fn text_without_a_value_comes_back_borrowed_and_identical() {
    let mask = mask_with(&[&fake(20)]);
    let text = "nothing secret here\r\n{\"n\": 1}";
    let masked = mask.mask_text(text);
    assert!(matches!(masked, Cow::Borrowed(_)));
    assert_eq!(masked, text);
    assert!(matches!(mask.mask_bytes(text.as_bytes()), Cow::Borrowed(_)));
    assert!(matches!(mask.mask_json_line(text), Cow::Borrowed(_)));
}

#[test]
fn an_empty_mask_borrows_everything() {
    let mask = SecretMask::new();
    assert!(mask.is_empty());
    assert!(matches!(mask.mask_text("x"), Cow::Borrowed(_)));
    assert!(matches!(mask.mask_bytes(b"x"), Cow::Borrowed(_)));
    assert!(matches!(
        mask.mask_json_line("{\"a\":\"x\"}"),
        Cow::Borrowed(_)
    ));
}

#[test]
fn of_two_values_one_inside_the_other_the_longer_is_masked_whole() {
    let inner = fake(14);
    let outer = format!("pre{inner}post");
    let mask = mask_with(&[&inner, &outer]);
    assert_eq!(
        mask.mask_text(&format!("<{outer}> <{inner}>")),
        "<[redacted]> <[redacted]>"
    );
    let reversed = mask_with(&[&outer, &inner]);
    assert_eq!(reversed.mask_text(&outer), "[redacted]");
}

#[test]
fn overlapping_values_resolve_leftmost_longest() {
    let base = fake(20);
    let first = base[..14].to_string();
    let second = base[6..].to_string();
    let mask = mask_with(&[&first, &second]);
    // The leftmost match wins; what follows it is not part of any value.
    assert_eq!(mask.mask_text(&base), format!("[redacted]{}", &base[14..]));
}

#[test]
fn masking_masked_text_changes_nothing() {
    let value = fake(30);
    let mask = mask_with(&[&value, MARKER]);
    let once = mask.mask_text(&format!("x{value}y")).into_owned();
    let twice = mask.mask_text(&once);
    assert!(matches!(twice, Cow::Borrowed(_)));
    assert_eq!(twice, once);
    let json = mask
        .mask_json_line(&format!("{{\"k\":\"{value}\"}}"))
        .into_owned();
    assert_eq!(mask.mask_json_line(&json), json);
}

#[test]
fn registering_a_held_value_again_is_a_no_op() {
    let value = fake(16);
    let mut mask = SecretMask::new();
    assert!(mask.register(&value));
    assert!(mask.register(&value));
    assert_eq!(mask.values.len(), 1);
}

#[test]
fn debug_names_no_value() {
    let value = fake(16);
    let mask = mask_with(&[&value]);
    let shown = format!("{mask:?}");
    assert!(!shown.contains(&value));
    assert!(!shown.contains(&value[..6]));
}

#[test]
fn mask_bytes_handles_bytes_that_are_not_utf8() {
    let value = fake(16);
    let mask = mask_with(&[&value]);
    let mut bytes = vec![0xff, 0xfe];
    bytes.extend_from_slice(value.as_bytes());
    bytes.push(0x80);
    assert_eq!(
        mask.mask_bytes(&bytes).as_ref(),
        [&[0xff, 0xfe][..], MARKER.as_bytes(), &[0x80]].concat()
    );
}

// ── S2: minimum length and values inside other text ──────────────────────────

#[test]
fn an_eleven_byte_value_is_not_registered_and_a_twelve_byte_one_is() {
    let short = fake(MIN_MASKED_LEN - 1);
    let exact = fake(MIN_MASKED_LEN);
    let mut mask = SecretMask::new();
    assert!(!mask.register(&short));
    assert!(mask.is_empty());
    assert!(mask.register(&exact));
    let text = format!("{short} {exact}");
    assert_eq!(mask.mask_text(&text), format!("{short} [redacted]"));
}

#[test]
fn a_short_common_word_leaves_prose_alone() {
    let mut mask = SecretMask::new();
    assert!(!mask.register("release"));
    let prose = "the release was released on time";
    let masked = mask.mask_text(prose);
    assert!(matches!(masked, Cow::Borrowed(_)));
    assert_eq!(masked, prose);
}

#[test]
fn a_value_inside_a_longer_word_and_a_url_is_masked_in_place() {
    let value = fake(20);
    let mask = mask_with(&[&value]);
    assert_eq!(mask.mask_text(&format!("xx{value}yy")), "xx[redacted]yy");
    assert_eq!(
        mask.mask_text(&format!("https://user:{value}@example.test/path")),
        "https://user:[redacted]@example.test/path"
    );
}

// ── S3: values split across lines, and streams ───────────────────────────────

#[test]
fn a_value_broken_by_line_breaks_becomes_one_marker() {
    let value = fake(24);
    let mask = mask_with(&[&value]);
    let (head, tail) = value.split_at(10);
    assert_eq!(
        mask.mask_text(&format!("a {head}\n{tail} b")),
        "a [redacted] b"
    );
    assert_eq!(
        mask.mask_text(&format!("a {head}\r\n{tail} b")),
        "a [redacted] b"
    );
    let (one, rest) = value.split_at(5);
    let (two, three) = rest.split_at(9);
    assert_eq!(
        mask.mask_text(&format!("<{one}\n{two}\r\n\n{three}>")),
        "<[redacted]>"
    );
    // Breaks outside the value stay.
    assert_eq!(mask.mask_text(&format!("\n{value}\n")), "\n[redacted]\n");
}

#[test]
fn a_value_broken_by_a_space_is_not_masked() {
    let value = fake(24);
    let mask = mask_with(&[&value]);
    let (head, tail) = value.split_at(10);
    let text = format!("{head} {tail}");
    assert!(matches!(mask.mask_text(&text), Cow::Borrowed(_)));
    let text = format!("{head}\t{tail}");
    assert!(matches!(mask.mask_text(&text), Cow::Borrowed(_)));
}

fn stream(mask: &SecretMask, chunks: &[&[u8]]) -> Vec<u8> {
    let mut masker = StreamMasker::over(mask.clone());
    let mut out = Vec::new();
    for chunk in chunks {
        out.extend(masker.push(chunk));
    }
    out.extend(masker.finish());
    out
}

#[test]
fn stream_masker_masks_a_value_split_across_two_pushes() {
    let value = fake(24);
    let mask = mask_with(&[&value]);
    let text = format!("before {value} after\n");
    for split in 0..=text.len() {
        let (a, b) = text.as_bytes().split_at(split);
        assert_eq!(
            stream(&mask, &[a, b]),
            b"before [redacted] after\n",
            "split at {split}"
        );
    }
}

#[test]
fn stream_masker_masks_across_a_chunk_boundary_next_to_a_line_break() {
    let value = fake(24);
    let mask = mask_with(&[&value]);
    let (head, tail) = value.split_at(12);
    let first = format!("out: {head}\n");
    let second = format!("{tail} done\n");
    assert_eq!(
        stream(&mask, &[first.as_bytes(), second.as_bytes()]),
        b"out: [redacted] done\n"
    );
    let first = format!("out: {head}");
    let second = format!("\r\n{tail} done\n");
    assert_eq!(
        stream(&mask, &[first.as_bytes(), second.as_bytes()]),
        b"out: [redacted] done\n"
    );
}

#[test]
fn stream_masker_emits_every_held_byte_at_finish() {
    let value = fake(40);
    let mask = mask_with(&[&value]);
    let text = b"short tail without any value";
    let mut masker = StreamMasker::over(mask);
    let mut out = masker.push(text);
    assert!(out.len() < text.len(), "a tail is held back");
    out.extend(masker.finish());
    assert_eq!(out, text);
}

#[test]
fn stream_masker_passes_text_through_one_byte_at_a_time() {
    let value = fake(18);
    let mask = mask_with(&[&value]);
    let text = format!("x{value}\ny{value}z");
    let chunks: Vec<&[u8]> = text.as_bytes().chunks(1).collect();
    assert_eq!(stream(&mask, &chunks), b"x[redacted]\ny[redacted]z");
}

#[test]
fn stream_masker_never_holds_more_than_64_kib() {
    let value = fake(20);
    let mask = mask_with(&[&value]);
    let mut masker = StreamMasker::over(mask);
    let breaks = vec![b'\n'; 200 * 1024];
    let mut out = Vec::new();
    for chunk in breaks.chunks(7 * 1024) {
        out.extend(masker.push(chunk));
        assert!(masker.held_len() <= STREAM_HOLD_CAP);
    }
    out.extend(masker.finish());
    assert_eq!(out, breaks);
}

#[test]
fn stream_masker_with_nothing_registered_holds_nothing() {
    let mut masker = StreamMasker::over(SecretMask::new());
    assert_eq!(masker.push(b"abc"), b"abc");
    assert_eq!(masker.held_len(), 0);
    assert!(masker.finish().is_empty());
}

// ── S4: JSON lines stay valid JSON ───────────────────────────────────────────

fn keys_in_order(line: &str) -> Vec<String> {
    let value: serde_json::Value = serde_json::from_str(line).expect("masked line parses");
    let object = value.as_object().expect("an object");
    let mut keys: Vec<(usize, String)> = object
        .keys()
        .map(|key| {
            let quoted = serde_json::to_string(key).unwrap();
            let position = line
                .match_indices(&quoted)
                .map(|(at, _)| at)
                .find(|at| line[at + quoted.len()..].trim_start().starts_with(':'))
                .expect("key in line");
            (position, key.clone())
        })
        .collect();
    keys.sort();
    keys.into_iter().map(|(_, key)| key).collect()
}

#[test]
fn mask_json_line_masks_strings_and_keys_and_keeps_key_order() {
    let value = fake(20);
    let mask = mask_with(&[&value]);
    let line = format!("{{\"z\":\"cat {value}\",\"{value}\":1,\"a\":[\"{value}\",true,null,2.5]}}");
    let masked = mask.mask_json_line(&line);
    assert_eq!(
        masked,
        "{\"z\":\"cat [redacted]\",\"[redacted]\":1,\"a\":[\"[redacted]\",true,null,2.5]}"
    );
    assert_eq!(keys_in_order(&masked), ["z", "[redacted]", "a"]);
}

#[test]
fn mask_json_line_leaves_an_all_digit_number_alone() {
    let digits: String = fake(40)
        .bytes()
        .map(|byte| char::from(b'1' + byte % 9))
        .take(16)
        .collect();
    let mask = mask_with(&[&digits]);
    let line = format!("{{\"n\":{digits},\"s\":\"{digits}\"}}");
    let masked = mask.mask_json_line(&line);
    assert_eq!(masked, format!("{{\"n\":{digits},\"s\":\"[redacted]\"}}"));
    serde_json::from_str::<serde_json::Value>(&masked).expect("parses");
}

#[test]
fn mask_json_line_masks_a_value_with_quote_and_backslash_through_its_escaped_form() {
    let base = fake(16);
    let value = format!("{}\"q\\b{}", &base[..8], &base[8..]);
    let mask = mask_with(&[&value]);
    let line = serde_json::json!({ "out": format!("got {value}!"), "n": 3 }).to_string();
    let masked = mask.mask_json_line(&line);
    assert!(!masked.contains(&base[..8]), "{masked}");
    let parsed: serde_json::Value = serde_json::from_str(&masked).expect("parses");
    assert_eq!(parsed["out"], "got [redacted]!");
    assert_eq!(parsed["n"], 3);
}

#[test]
fn mask_json_line_treats_the_newline_escape_as_a_break() {
    let value = fake(24);
    let mask = mask_with(&[&value]);
    let (head, tail) = value.split_at(9);
    for broken in [format!("{head}\n{tail}"), format!("{head}\r\n{tail}")] {
        let line = serde_json::json!({ "text": format!("a {broken} b") }).to_string();
        let masked = mask.mask_json_line(&line);
        let parsed: serde_json::Value = serde_json::from_str(&masked).expect("parses");
        assert_eq!(parsed["text"], "a [redacted] b");
    }
    // An escaped backslash followed by `n` is not a break.
    let line = format!("{{\"t\":\"{head}\\\\n{tail}\"}}");
    assert!(matches!(mask.mask_json_line(&line), Cow::Borrowed(_)));
}

#[test]
fn mask_json_line_never_touches_structure_outside_strings() {
    let value = fake(20);
    let mask = mask_with(&[&value]);
    let line = format!("{{\"a\" : [ 1 , \"x{value}\" ] , \"b\":{{\"c\":false}}}}  ");
    let masked = mask.mask_json_line(&line);
    assert_eq!(
        masked,
        "{\"a\" : [ 1 , \"x[redacted]\" ] , \"b\":{\"c\":false}}  "
    );
    assert_eq!(keys_in_order(masked.trim()), ["a", "b"]);
}

#[test]
fn mask_json_line_survives_an_unterminated_string() {
    let value = fake(20);
    let mask = mask_with(&[&value]);
    let line = format!("{{\"a\":\"{value}");
    assert_eq!(mask.mask_json_line(&line), "{\"a\":\"[redacted]");
    assert_eq!(mask.mask_json_line("\"\\"), "\"\\");
}

// ── The process-wide mask ─────────────────────────────────────────────────────

#[test]
fn process_register_masks_through_every_free_function() {
    let value = fake(22);
    assert!(register(&value));
    assert!(!register(&fake(5)));
    assert_eq!(mask_text(&format!("x{value}")), "x[redacted]");
    assert_eq!(mask_bytes(value.as_bytes()).as_ref(), MARKER.as_bytes());
    assert_eq!(
        mask_json_line(&format!("{{\"v\":\"{value}\"}}")),
        "{\"v\":\"[redacted]\"}"
    );
    let mut masker = stream_masker();
    let mut out = masker.push(&value.as_bytes()[..7]);
    out.extend(masker.push(&value.as_bytes()[7..]));
    out.extend(masker.finish());
    assert_eq!(out, MARKER.as_bytes());
}

#[test]
fn config_credentials_of_any_shape_are_registered() {
    let dir = tempfile::tempdir().unwrap();
    let (map_value, scalar_list_item, nested) = (fake(20), fake(21), fake(22));
    let path = dir.path().join("config.yaml");
    std::fs::write(
        &path,
        format!(
            "registry: x\ncredentials:\n  A: {map_value}\n  B:\n    - {scalar_list_item}\n  \
             C:\n    deep: \"{nested}\"\n  SHORT: abc\n"
        ),
    )
    .unwrap();
    register_config_credentials(&path);
    for value in [&map_value, &scalar_list_item, &nested] {
        assert_eq!(mask_text(value), MARKER);
    }
    assert_eq!(mask_text("registry: x abc"), "registry: x abc");

    let lone = fake(25);
    let scalar = dir.path().join("scalar.yaml");
    std::fs::write(&scalar, format!("credentials: {lone}\n")).unwrap();
    register_config_credentials(&scalar);
    assert_eq!(mask_text(&lone), MARKER);
}

#[test]
fn a_missing_or_unparseable_config_registers_nothing() {
    let dir = tempfile::tempdir().unwrap();
    register_config_credentials(&dir.path().join("absent.yaml"));
    let broken = dir.path().join("broken.yaml");
    let value = fake(20);
    std::fs::write(&broken, format!("credentials: [{value}\n  : : {{")).unwrap();
    register_config_credentials(&broken);
    assert_eq!(mask_text(&value), value);
}

#[test]
fn manifest_secrets_register_literals_references_and_kept_env_grants() {
    let (literal, referenced, granted, dropped) = (fake(20), fake(21), fake(22), fake(23));
    let suffix = &fake(8)[2..];
    let referenced_name = format!("SM_REF_{suffix}");
    let granted_name = format!("SM_PROBE_{suffix}_API_TOKEN");
    let plain_name = format!("SM_PLAIN_{suffix}");
    let dropped_name = "GITHUB_TOKEN".to_string();
    std::env::set_var(&referenced_name, &referenced);
    std::env::set_var(&granted_name, &granted);
    std::env::set_var(&plain_name, fake(24));
    let policy = CapabilityPolicy {
        env_allow: vec![granted_name.clone(), plain_name.clone(), dropped_name],
        ..CapabilityPolicy::default()
    };
    assert!(is_credential_shaped_env_name(&granted_name));
    assert!(!crate::shell::credential_backstop_drops(&granted_name, &[]));
    let references = [
        ApiKeyReference::Literal(literal.clone()),
        ApiKeyReference::Environment(referenced_name),
    ];
    register_manifest_secrets(&policy, &references);
    for value in [&literal, &referenced, &granted] {
        assert_eq!(mask_text(value), MARKER);
    }
    let plain_value = std::env::var(&plain_name).unwrap();
    assert_eq!(mask_text(&plain_value), plain_value);
    // The dropped name's host value never reaches a guest and is not read here.
    assert_eq!(mask_text(&dropped), dropped);
}
