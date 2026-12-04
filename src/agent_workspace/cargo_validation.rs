//! Conservative classification of an explicitly selected Cargo JSON run.
//! The caller verifies the unchanged recipe, shell receipt and output bounds.
use super::validation_analysis::ValidationObservation;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path};

const MAX_OUTPUT: usize = 1024 * 1024;
const MAX_CASES: usize = 512;
const MAX_NAME: usize = 512;

struct Invocation<'a> {
    operation: &'a str,
    target: Option<Target<'a>>,
}

pub(super) fn program(command: &str) -> Option<&str> {
    invocation(command)?;
    command.split_ascii_whitespace().next()
}
#[derive(Clone, Copy)]
enum Target<'a> {
    Library,
    Test(&'a str),
}
struct Harness {
    package: String,
    name: String,
    kind: String,
    source: String,
    executable: String,
}

/// Accept only a bounded, complete transcript from one simple Cargo command.
/// Unsupported shell syntax or tool output remains unclassified.
pub(super) fn observe(
    command: &str,
    output: &[u8],
    exit_code: i32,
) -> Option<ValidationObservation> {
    let invocation = invocation(command)?;
    if output.len() > MAX_OUTPUT || !output.ends_with(b"\n") {
        return None;
    }
    let text = std::str::from_utf8(output).ok()?;
    if text
        .chars()
        .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
    {
        return None;
    }
    let lines = text
        .lines()
        .map(|line| {
            let mut frames = line.rsplit('\r');
            let visible = frames.next()?;
            frames
                .all(|frame| frame.trim().is_empty() || cargo_progress_bar(frame.trim()))
                .then_some(visible)
        })
        .collect::<Option<Vec<_>>>()?;
    let mut errors = 0u32;
    let mut harness = None;
    let mut finished = None;
    for (index, line) in lines.iter().enumerate() {
        let line = line.trim();
        if line.starts_with('{') {
            if finished.is_some() {
                return None;
            }
            jagent::validate_no_duplicate_members(line.as_bytes()).ok()?;
            let event: Value = serde_json::from_str(line).ok()?;
            match event.get("reason")?.as_str()? {
                "compiler-message" => {
                    let level = event.get("message")?.get("level")?.as_str()?;
                    if level == "error" {
                        errors = errors.checked_add(1)?;
                        if errors as usize > MAX_CASES {
                            return None;
                        }
                    } else if !matches!(level, "warning" | "note" | "help" | "failure-note") {
                        return None;
                    }
                }
                "compiler-artifact" => {
                    if event.get("profile")?.get("test")?.as_bool()?
                        && !event.get("executable")?.is_null()
                    {
                        let candidate = parse_harness(&event)?;
                        if let Some(target) = invocation.target {
                            if selected(&candidate, target) {
                                if harness.is_some() {
                                    return None;
                                }
                                harness = Some(candidate);
                            }
                        }
                    }
                }
                "build-script-executed" => {}
                "build-finished" => {
                    finished = Some((index, event.get("success")?.as_bool()?));
                }
                _ => return None,
            }
        } else if finished.is_none() && !cargo_progress(line) {
            return None;
        }
    }
    let (index, success) = finished?;
    if !success {
        return (errors > 0
            && exit_code != 0
            && lines[index + 1..].iter().all(|line| line.trim().is_empty()))
        .then_some(ValidationObservation::CompilationFailed { errors });
    }
    if errors != 0 || invocation.operation != "test" {
        return None;
    }
    let harness = harness?;
    let target = invocation.target?;
    test_result(command, &harness, target, &lines[index + 1..], exit_code)
}

fn invocation(command: &str) -> Option<Invocation<'_>> {
    if command.is_empty()
        || command.len() > 8192
        || command
            .bytes()
            .any(|byte| !(byte.is_ascii_alphanumeric() || b" /_-.+:=,".contains(&byte)))
    {
        return None;
    }
    let words: Vec<_> = command.split_ascii_whitespace().collect();
    let program = *words.first()?;
    if program != "cargo" && !(program.starts_with('/') && program.ends_with("/cargo")) {
        return None;
    }
    let mut index = 1;
    if words.get(index).is_some_and(|word| word.starts_with('+')) {
        if words[index].len() == 1 {
            return None;
        }
        index += 1;
    }
    let operation = *words.get(index)?;
    if !matches!(operation, "check" | "build" | "test") {
        return None;
    }
    index += 1;
    let mut json = false;
    let mut target = None;
    while index < words.len() {
        let word = words[index];
        match word {
            "--message-format=json" => {
                if json {
                    return None;
                }
                json = true;
            }
            "--message-format" => {
                if json || *words.get(index + 1)? != "json" {
                    return None;
                }
                json = true;
                index += 1;
            }
            "--lib" => {
                if target.is_some() {
                    return None;
                }
                target = Some(Target::Library);
            }
            "--test" => {
                let name = *words.get(index + 1)?;
                if target.is_some() || name.starts_with('-') || name.is_empty() {
                    return None;
                }
                target = Some(Target::Test(name));
                index += 1;
            }
            "--offline"
            | "--locked"
            | "--frozen"
            | "--release"
            | "--all-features"
            | "--no-default-features"
            | "--quiet"
            | "-q" => {}
            "--manifest-path" | "--target" | "--target-dir" | "--package" | "-p" | "--features"
            | "--color" => {
                if words.get(index + 1)?.starts_with('-') {
                    return None;
                }
                index += 1;
            }
            "--" => {
                // Only presentation and deterministic scheduling flags are supported.
                return (json
                    && operation == "test"
                    && target.is_some()
                    && words[index + 1..].iter().all(|argument| {
                        matches!(*argument, "--color=never" | "--test-threads=1")
                    }))
                .then_some(Invocation { operation, target });
            }
            value if value.starts_with("--color=") => {
                if !matches!(value, "--color=never" | "--color=auto" | "--color=always") {
                    return None;
                }
            }
            _ => return None,
        }
        index += 1;
    }
    json.then_some(Invocation { operation, target })
}

fn cargo_progress(line: &str) -> bool {
    line.is_empty()
        || cargo_progress_bar(line)
        || [
            "Compiling ",
            "Checking ",
            "Fresh ",
            "Finished ",
            "Blocking waiting for file lock",
            "warning: ",
            "error: could not compile ",
        ]
        .iter()
        .any(|prefix| line.starts_with(prefix))
}

fn cargo_progress_bar(line: &str) -> bool {
    let Some((bar, caption)) = line
        .strip_prefix("Building [")
        .and_then(|rest| rest.split_once(']'))
    else {
        return false;
    };
    let Some((counts, _)) = caption.trim_start().split_once(':') else {
        return false;
    };
    let Some((done, total)) = counts.split_once('/') else {
        return false;
    };
    bar.len() <= 256
        && bar.bytes().all(|byte| b" =>-#".contains(&byte))
        && done
            .parse::<u32>()
            .ok()
            .zip(total.parse::<u32>().ok())
            .is_some_and(|(done, total)| total > 0 && done <= total)
}

fn field(event: &Value, name: &str, limit: usize) -> Option<String> {
    let value = event.get(name)?.as_str()?;
    (!value.is_empty() && value.len() <= limit && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}

fn parse_harness(event: &Value) -> Option<Harness> {
    let target = event.get("target")?;
    let kinds = target.get("kind")?.as_array()?;
    if kinds.len() != 1 {
        return None;
    }
    let kind = kinds[0].as_str()?;
    if !matches!(kind, "lib" | "test") || !target.get("test")?.as_bool()? {
        return None;
    }
    let executable = field(event, "executable", 4096)?;
    if !Path::new(&executable).is_absolute()
        || !event
            .get("filenames")?
            .as_array()?
            .iter()
            .any(|name| name.as_str() == Some(&executable))
    {
        return None;
    }
    let source = field(target, "src_path", 4096)?;
    if !Path::new(&source).is_absolute() {
        return None;
    }
    Some(Harness {
        package: field(event, "package_id", 4096)?,
        name: field(target, "name", 128)?,
        kind: kind.into(),
        source,
        executable,
    })
}

fn selected(harness: &Harness, target: Target<'_>) -> bool {
    match target {
        Target::Library => harness.kind == "lib",
        Target::Test(name) => harness.kind == "test" && harness.name == name,
    }
}

fn digest(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    format!("{:x}", hash.finalize())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CaseStatus {
    Passed,
    Failed,
    Ignored,
}

fn test_result(
    command: &str,
    harness: &Harness,
    target: Target<'_>,
    lines: &[&str],
    exit_code: i32,
) -> Option<ValidationObservation> {
    let mut lines = lines
        .iter()
        .copied()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let mut header = lines.next()?;
    if header.starts_with("Finished ") {
        header = lines.next()?;
    }
    let header = header.strip_prefix("Running ")?;
    let (source, executable) = header.strip_suffix(')')?.rsplit_once(" (")?;
    let source = source.strip_prefix("unittests ").unwrap_or(source);
    if !Path::new(&harness.source).ends_with(source)
        || !Path::new(&harness.executable).ends_with(executable)
    {
        return None;
    }
    let running = lines.next()?.strip_prefix("running ")?;
    let count: usize = running
        .strip_suffix(" tests")
        .or_else(|| running.strip_suffix(" test"))?
        .parse()
        .ok()?;
    if count == 0 || count > MAX_CASES {
        return None;
    }
    let remaining: Vec<_> = lines.collect();
    let summaries: Vec<_> = remaining
        .iter()
        .enumerate()
        .filter(|(_, line)| line.starts_with("test result: "))
        .collect();
    if summaries.len() != 1 {
        return None;
    }
    let (summary_index, summary) = summaries[0];
    let mut cases = BTreeMap::new();
    for line in remaining.iter().take(count) {
        let (name, status) = line.strip_prefix("test ")?.rsplit_once(" ... ")?;
        if name.is_empty() || name.len() > MAX_NAME || name.chars().any(char::is_whitespace) {
            return None;
        }
        let status = match status {
            "ok" => CaseStatus::Passed,
            "FAILED" => CaseStatus::Failed,
            "ignored" => CaseStatus::Ignored,
            status if status.starts_with("ignored, ") => CaseStatus::Ignored,
            _ => return None,
        };
        if cases.insert(name, status).is_some() {
            return None;
        }
    }
    if summary_index < count {
        return None;
    }
    let counts = summary_counts(summary)?;
    let passed = cases
        .values()
        .filter(|status| **status == CaseStatus::Passed)
        .count();
    let failed = cases
        .values()
        .filter(|status| **status == CaseStatus::Failed)
        .count();
    let ignored = cases
        .values()
        .filter(|status| **status == CaseStatus::Ignored)
        .count();
    if counts != (passed, failed, ignored) || passed + failed == 0 {
        return None;
    }
    let before_summary = &remaining[count..summary_index];
    if failed == 0 {
        if !before_summary.is_empty()
            || exit_code != 0
            || !summary.starts_with("test result: ok.")
            || summary_index + 1 != remaining.len()
        {
            return None;
        }
    } else {
        if exit_code != 101
            || !summary.starts_with("test result: FAILED.")
            || before_summary.first().copied() != Some("failures:")
        {
            return None;
        }
        let failure_lists: Vec<_> = before_summary
            .iter()
            .enumerate()
            .filter(|(_, line)| **line == "failures:")
            .collect();
        if failure_lists.len() != 2 {
            return None;
        }
        let listed = &before_summary[failure_lists[1].0 + 1..];
        if listed.len() != failed
            || listed
                .iter()
                .any(|name| cases.get(name) != Some(&CaseStatus::Failed))
        {
            return None;
        }
        let expected = match target {
            Target::Library => "error: test failed, to rerun pass `--lib`".into(),
            Target::Test(name) => format!("error: test failed, to rerun pass `--test {name}`"),
        };
        if remaining.get(summary_index + 1).copied() != Some(expected.as_str())
            || summary_index + 2 != remaining.len()
        {
            return None;
        }
    }
    let suite = digest(&[
        "cargo-test-suite-v1",
        command,
        &harness.package,
        &harness.name,
        &harness.kind,
        &harness.source,
    ]);
    let select = |status| {
        cases
            .iter()
            .filter(|(_, found)| **found == status)
            .map(|(name, _)| digest(&["cargo-test-case-v1", name]))
            .collect()
    };
    Some(ValidationObservation::Tests {
        suite,
        passed: select(CaseStatus::Passed),
        failed: select(CaseStatus::Failed),
    })
}

fn summary_counts(line: &str) -> Option<(usize, usize, usize)> {
    let line = line
        .strip_prefix("test result: ok. ")
        .or_else(|| line.strip_prefix("test result: FAILED. "))?;
    let fields: Vec<_> = line.split("; ").collect();
    if fields.len() != 6 {
        return None;
    }
    let number = |field: &str, suffix: &str| -> Option<usize> {
        let value: usize = field.strip_suffix(suffix)?.parse().ok()?;
        (value <= MAX_CASES).then_some(value)
    };
    let passed = number(fields[0], " passed")?;
    let failed = number(fields[1], " failed")?;
    let ignored = number(fields[2], " ignored")?;
    if number(fields[3], " measured")? != 0 {
        return None;
    }
    number(fields[4], " filtered out")?;
    let duration = fields[5].strip_prefix("finished in ")?.strip_suffix('s')?;
    if duration.is_empty()
        || duration.len() > 32
        || duration
            .bytes()
            .any(|byte| !byte.is_ascii_digit() && byte != b'.')
        || duration.matches('.').count() > 1
    {
        return None;
    }
    Some((passed, failed, ignored))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const COMMAND: &str = "cargo +1.100.0 test --offline --message-format=json --lib --color=never";

    fn artifact(kind: &str, name: &str, source: &str) -> String {
        json!({
            "reason":"compiler-artifact", "package_id":"path+file:///fixture#product@0.1.0",
            "target":{"kind":[kind],"name":name,"src_path":source,"test":true},
            "profile":{"test":true}, "filenames":["/fixture/target/debug/deps/product-test"],
            "executable":"/fixture/target/debug/deps/product-test", "fresh":false,
        })
        .to_string()
    }
    fn passed() -> String {
        format!("   Compiling product v0.1.0 (/fixture)\n{}\n{{\"reason\":\"build-finished\",\"success\":true}}\n    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.12s\n     Running unittests src/lib.rs (target/debug/deps/product-test)\n\nrunning 2 tests\ntest tests::private_example ... ok\ntest tests::ignored ... ignored\n\ntest result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n", artifact("lib", "product", "/fixture/src/lib.rs"))
    }
    fn failed() -> String {
        passed().replace("tests::private_example ... ok", "tests::private_example ... FAILED")
            .replace("test result: ok. 1 passed; 0 failed;", "failures:\n\n---- tests::private_example stdout ----\n\nthread 'tests::private_example' panicked at src/lib.rs:1:1:\nassertion failed\n\nfailures:\n    tests::private_example\n\ntest result: FAILED. 0 passed; 1 failed;")
            + "error: test failed, to rerun pass `--lib`\n"
    }
    fn compiler_failure() -> String {
        format!(
            "{}\nerror: could not compile `product` (lib) due to 1 previous error\n{}\n",
            json!({"reason":"compiler-message","message":{"level":"error","message":"private source content"}}),
            json!({"reason":"build-finished","success":false})
        )
    }

    #[test]
    fn compile_and_test_failures_with_the_same_exit_code_remain_distinct() {
        assert_eq!(
            observe(COMMAND, compiler_failure().as_bytes(), 101),
            Some(ValidationObservation::CompilationFailed { errors: 1 })
        );
        assert!(
            matches!(observe(COMMAND, failed().as_bytes(), 101), Some(ValidationObservation::Tests { passed, failed, .. }) if passed.is_empty() && failed.len() == 1)
        );
        assert_eq!(observe("cargo test --lib", failed().as_bytes(), 101), None);
    }

    #[test]
    fn cargo_pty_progress_frames_can_precede_machine_readable_output() {
        let progress = "    Building [                             ] 0/1: product          \r";
        let failure = format!("{progress}{}", compiler_failure());
        assert_eq!(
            observe(COMMAND, failure.as_bytes(), 101),
            Some(ValidationObservation::CompilationFailed { errors: 1 })
        );
        let tests = passed().replacen("\n{", &format!("\n{progress}{{"), 1);
        assert!(matches!(
            observe(COMMAND, tests.as_bytes(), 0),
            Some(ValidationObservation::Tests { .. })
        ));
        let unexpected = format!("arbitrary line replacement\r{}", compiler_failure());
        assert_eq!(observe(COMMAND, unexpected.as_bytes(), 101), None);
    }

    #[test]
    fn stable_libtest_success_and_failure_share_a_suite_and_hash_private_names() {
        let Some(ValidationObservation::Tests {
            suite: before,
            passed,
            failed: initial_failed,
        }) = observe(COMMAND, passed().as_bytes(), 0)
        else {
            panic!("missing passed suite");
        };
        let Some(ValidationObservation::Tests {
            suite: after,
            passed: later_passed,
            failed,
        }) = observe(COMMAND, failed().as_bytes(), 101)
        else {
            panic!("missing failed suite");
        };
        assert_eq!(before, after);
        assert_eq!(passed, failed);
        assert!(initial_failed.is_empty() && later_passed.is_empty());
        for hash in passed.iter().chain([&before]) {
            assert_eq!(hash.len(), 64);
            assert!(hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)));
        }
    }

    #[test]
    fn direct_selected_integration_test_is_matched_to_its_actual_artifact() {
        let transcript = passed()
            .replace(
                &artifact("lib", "product", "/fixture/src/lib.rs"),
                &artifact("test", "integration", "/fixture/tests/integration.rs"),
            )
            .replace("unittests src/lib.rs", "tests/integration.rs");
        assert!(matches!(
            observe(
                "cargo test --test integration --message-format=json",
                transcript.as_bytes(),
                0
            ),
            Some(ValidationObservation::Tests { .. })
        ));
        assert_eq!(
            observe(
                "cargo test --test foreign --message-format=json",
                transcript.as_bytes(),
                0
            ),
            None
        );
    }

    #[test]
    fn compound_dynamic_and_environment_commands_are_never_interpreted() {
        for command in [
            "Cargo test --message-format=json --lib",
            "RUSTFLAGS=one cargo test --message-format=json --lib",
            "env cargo test --message-format=json --lib",
            "cargo test --message-format=json --lib; true",
            "cargo test --message-format=json --lib && echo done",
            "cargo test --message-format=json --lib | tee output",
            "cargo test --message-format=json --lib > output",
            "cargo test --message-format=json --test $TARGET",
            "cargo test --message-format=json --test 'literal'",
            "cargo test --message-format=json --workspace",
            "cargo test --message-format=json --lib -- --nocapture",
        ] {
            assert_eq!(observe(command, passed().as_bytes(), 0), None, "{command}");
        }
    }

    #[test]
    fn ordinary_exit_and_incomplete_compiler_messages_prove_no_stage() {
        assert_eq!(
            observe(
                "cargo build --message-format=json",
                b"error: network unavailable\n",
                101
            ),
            None
        );
        assert_eq!(
            observe(
                COMMAND,
                b"{\"reason\":\"build-finished\",\"success\":false}\n",
                101
            ),
            None
        );
        assert_eq!(observe(COMMAND, compiler_failure().as_bytes(), 0), None);
        assert_eq!(
            observe(COMMAND, compiler_failure().trim_end().as_bytes(), 101),
            None
        );
        let duplicate =
            compiler_failure().replace("\"success\":false", "\"success\":false,\"success\":false");
        assert_eq!(observe(COMMAND, duplicate.as_bytes(), 101), None);
    }

    #[test]
    fn missing_wrong_and_ambiguous_harness_identity_is_unknown() {
        let transcript = passed();
        for changed in [
            transcript.replace(
                "\"executable\":\"/fixture/target/debug/deps/product-test\"",
                "\"executable\":null",
            ),
            transcript.replace(
                "Running unittests src/lib.rs (target/debug/deps/product-test)",
                "Running unittests src/lib.rs (target/debug/deps/foreign-test)",
            ),
            format!(
                "{}\n{transcript}",
                artifact("lib", "other", "/fixture/src/other.rs")
            ),
            format!("{transcript}{transcript}"),
        ] {
            assert_eq!(observe(COMMAND, changed.as_bytes(), 0), None);
        }
    }

    #[test]
    fn summary_counts_duplicates_exit_and_forged_final_output_fail_closed() {
        let transcript = passed();
        for changed in [
            transcript.replace("running 2 tests", "running 3 tests"),
            transcript.replace("1 passed; 0 failed", "2 passed; 0 failed"),
            transcript.replace("tests::ignored ... ignored", "tests::private_example ... ignored"),
            transcript.replace("tests::private_example ... ok", "tests::private_example ... FAILED"),
            transcript.replace("tests::private_example", "tests::private example"),
            transcript + "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n",
        ] { assert_eq!(observe(COMMAND, changed.as_bytes(), 0), None); }
        assert_eq!(observe(COMMAND, failed().as_bytes(), 0), None);
        assert_eq!(observe(COMMAND, passed().as_bytes(), 101), None);
        assert_eq!(
            observe(
                COMMAND,
                failed()
                    .replace(
                        "failures:\n    tests::private_example",
                        "failures:\n    tests::foreign"
                    )
                    .as_bytes(),
                101
            ),
            None
        );
    }

    #[test]
    fn output_case_counts_and_control_bytes_are_bounded() {
        assert_eq!(observe(COMMAND, &vec![b'\n'; MAX_OUTPUT + 1], 0), None);
        assert_eq!(
            observe(
                COMMAND,
                passed()
                    .replace("running 2 tests", "running 513 tests")
                    .as_bytes(),
                0
            ),
            None
        );
        assert_eq!(
            observe(
                COMMAND,
                passed().replace(" ... ok", " ... \u{1b}[32mok").as_bytes(),
                0
            ),
            None
        );
        let crlf = passed().replace('\n', "\r\n");
        assert!(matches!(
            observe(COMMAND, crlf.as_bytes(), 0),
            Some(ValidationObservation::Tests { .. })
        ));
    }
}
