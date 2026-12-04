//! Bounded Node 22 TAP observations from an unchanged reviewed recipe.
use super::validation_analysis::ValidationObservation;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

const MAX_OUTPUT: usize = 1024 * 1024;
const MAX_CASES: usize = 512;
const MAX_NAME: usize = 512;
const MAX_DETAILS: usize = 64 * 1024;

/// Recognize one literal Node test invocation with an explicit TAP reporter.
/// The caller resolves and verifies the selected executable before execution.
pub(super) fn program(command: &str) -> Option<&str> {
    if command.is_empty()
        || command.len() > 8192
        || command
            .bytes()
            .any(|byte| !(byte.is_ascii_alphanumeric() || b" /_-.=:".contains(&byte)))
    {
        return None;
    }
    let words: Vec<_> = command.split_ascii_whitespace().collect();
    let program = *words.first()?;
    if program != "node" && !(program.starts_with('/') && program.ends_with("/node")) {
        return None;
    }
    let mut test = false;
    let mut tap = false;
    let mut file = None;
    for word in words.iter().skip(1) {
        match *word {
            "--test" if !test => test = true,
            "--test-reporter=tap" if !tap => tap = true,
            "--test-concurrency=1" => {}
            path if !path.starts_with('-')
                && file.is_none()
                && [".js", ".cjs", ".mjs"]
                    .iter()
                    .any(|extension| path.ends_with(extension)) =>
            {
                file = Some(path)
            }
            _ => return None,
        }
    }
    (test && tap && file.is_some()).then_some(program)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Passed,
    Failed,
    Skipped,
}

/// Only complete flat TAP runs with first-party assertion diagnostics produce
/// failed test evidence. Loader, timeout and infrastructure failures are unknown.
pub(super) fn observe(
    command: &str,
    output: &[u8],
    exit_code: i32,
) -> Option<ValidationObservation> {
    program(command)?;
    if output.len() > MAX_OUTPUT || !output.ends_with(b"\n") {
        return None;
    }
    let text = std::str::from_utf8(output).ok()?;
    if text
        .chars()
        .any(|character| character.is_control() && !matches!(character, '\r' | '\n'))
    {
        return None;
    }
    let lines: Vec<_> = text.lines().collect();
    if lines.first().copied() != Some("TAP version 13") {
        return None;
    }
    let mut position = 1;
    let mut cases = BTreeMap::new();
    while position < lines.len() {
        let line = lines[position];
        if line.starts_with("1..") {
            break;
        }
        if let Some(name) = line.strip_prefix("# Subtest: ") {
            if name.is_empty()
                || name.len() > MAX_NAME
                || name.contains(['\\', '#'])
                || cases.len() >= MAX_CASES
            {
                return None;
            }
            position += 1;
            let status = test_status(lines.get(position)?, cases.len() + 1, name)?;
            position += 1;
            let assertion = details(&lines, &mut position)?;
            if (status == Status::Failed) != assertion {
                return None;
            }
            if cases.insert(name, status).is_some() {
                return None;
            }
        } else if line.starts_with("# ") && !reserved_comment(line) {
            // Node's TAP reporter escapes user stdout/stderr into comments.
            position += 1;
        } else {
            return None;
        }
    }
    if cases.is_empty() {
        return None;
    }
    let count: usize = lines.get(position)?.strip_prefix("1..")?.parse().ok()?;
    if count != cases.len() {
        return None;
    }
    position += 1;
    let passed = cases
        .values()
        .filter(|status| **status == Status::Passed)
        .count();
    let failed = cases
        .values()
        .filter(|status| **status == Status::Failed)
        .count();
    let skipped = cases
        .values()
        .filter(|status| **status == Status::Skipped)
        .count();
    for (key, expected) in [
        ("tests", count),
        ("suites", 0),
        ("pass", passed),
        ("fail", failed),
        ("cancelled", 0),
        ("skipped", skipped),
        ("todo", 0),
    ] {
        let prefix = format!("# {key} ");
        let observed: usize = lines.get(position)?.strip_prefix(&prefix)?.parse().ok()?;
        if observed != expected {
            return None;
        }
        position += 1;
    }
    finite_duration(lines.get(position)?.strip_prefix("# duration_ms ")?)?;
    position += 1;
    if lines[position..].iter().any(|line| !line.is_empty())
        || passed + failed == 0
        || (failed == 0 && exit_code != 0)
        || (failed > 0 && exit_code != 1)
    {
        return None;
    }
    let identities = |status| {
        cases
            .iter()
            .filter(|(_, found)| **found == status)
            .map(|(name, _)| digest(&["node-tap-case-v1", name]))
            .collect()
    };
    Some(ValidationObservation::Tests {
        suite: digest(&["node22-tap-flat-v1", command]),
        passed: identities(Status::Passed),
        failed: identities(Status::Failed),
    })
}

fn reserved_comment(line: &str) -> bool {
    [
        "# tests ",
        "# suites ",
        "# pass ",
        "# fail ",
        "# cancelled ",
        "# skipped ",
        "# todo ",
        "# duration_ms ",
    ]
    .iter()
    .any(|prefix| line.starts_with(prefix))
}

fn test_status(line: &str, ordinal: usize, expected_name: &str) -> Option<Status> {
    let (status, rest) = if let Some(rest) = line.strip_prefix("ok ") {
        (Status::Passed, rest)
    } else {
        (Status::Failed, line.strip_prefix("not ok ")?)
    };
    let (number, name) = rest.split_once(" - ")?;
    if number.parse::<usize>().ok()? != ordinal {
        return None;
    }
    if let Some((name, reason)) = name.split_once(" # SKIP") {
        return (status == Status::Passed
            && name == expected_name
            && (reason.is_empty() || reason.starts_with(' '))
            && reason.len() <= 1024)
            .then_some(Status::Skipped);
    }
    (name == expected_name).then_some(status)
}

fn details(lines: &[&str], position: &mut usize) -> Option<bool> {
    if lines.get(*position).copied() != Some("  ---") {
        return None;
    }
    *position += 1;
    let mut yaml = String::new();
    let mut keys = BTreeSet::new();
    let mut block_scalar = false;
    loop {
        let line = *lines.get(*position)?;
        *position += 1;
        if line == "  ..." {
            break;
        }
        let content = line.strip_prefix("  ")?;
        if !content.starts_with(' ') {
            let (key, value) = content.split_once(':')?;
            if !keys.insert(key) {
                return None;
            }
            block_scalar = matches!(value.trim(), "|" | "|-" | "|+" | ">" | ">-" | ">+");
        }
        if !block_scalar
            && (content.contains(['&', '*'])
                || content
                    .split_whitespace()
                    .any(|word| word.starts_with(['!', '%'])))
        {
            return None;
        }
        yaml.push_str(content);
        yaml.push('\n');
        if yaml.len() > MAX_DETAILS {
            return None;
        }
    }
    // Reuse the existing bounded-recursion YAML decoder, with aliases/tags
    // rejected above and duplicate top-level diagnostic keys rejected explicitly.
    let details: BTreeMap<String, serde_norway::Value> = serde_norway::from_str(&yaml).ok()?;
    if details.get("type")?.as_str()? != "test" {
        return None;
    }
    let duration = details.get("duration_ms")?.as_f64()?;
    if !duration.is_finite() || duration < 0.0 {
        return None;
    }
    let assertion = details
        .get("failureType")
        .and_then(serde_norway::Value::as_str)
        == Some("testCodeFailure")
        && details.get("code").and_then(serde_norway::Value::as_str) == Some("ERR_ASSERTION")
        && details.get("name").and_then(serde_norway::Value::as_str) == Some("AssertionError")
        && details.contains_key("error")
        && !details.contains_key("exitCode")
        && !details.contains_key("signal");
    if !assertion
        && ["failureType", "error", "code", "exitCode", "signal", "name"]
            .iter()
            .any(|key| details.contains_key(*key))
    {
        return None;
    }
    Some(assertion)
}

fn finite_duration(value: &str) -> Option<()> {
    if value.len() > 32
        || value
            .bytes()
            .any(|byte| !byte.is_ascii_digit() && byte != b'.')
    {
        return None;
    }
    let value: f64 = value.parse().ok()?;
    (value.is_finite() && value >= 0.0).then_some(())
}

fn digest(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    format!("{:x}", hash.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMAND: &str = "node --test --test-reporter=tap fixture.test.cjs";
    const PASSED: &str = "TAP version 13\n# Subtest: arithmetic example\nok 1 - arithmetic example\n  ---\n  duration_ms: 1.930604\n  type: 'test'\n  ...\n# Subtest: pending example\nok 2 - pending example # SKIP deliberate\n  ---\n  duration_ms: 0.323998\n  type: 'test'\n  ...\n1..2\n# tests 2\n# suites 0\n# pass 1\n# fail 0\n# cancelled 0\n# skipped 1\n# todo 0\n# duration_ms 135.795102\n";
    const FAILED: &str = "TAP version 13\n# Subtest: arithmetic example\nnot ok 1 - arithmetic example\n  ---\n  duration_ms: 2.30308\n  type: 'test'\n  location: '/fixture/fixture.test.cjs:1:78'\n  failureType: 'testCodeFailure'\n  error: |-\n    Expected values to be strictly equal:\n    \n    4 !== 5\n    \n  code: 'ERR_ASSERTION'\n  name: 'AssertionError'\n  expected: 5\n  actual: 4\n  operator: 'strictEqual'\n  stack: |-\n    TestContext.<anonymous> (/fixture/fixture.test.cjs:1:115)\n    Test.run (node:internal/test_runner/test:1047:25)\n  ...\n# Subtest: pending example\nok 2 - pending example # SKIP deliberate\n  ---\n  duration_ms: 0.220589\n  type: 'test'\n  ...\n1..2\n# tests 2\n# suites 0\n# pass 0\n# fail 1\n# cancelled 0\n# skipped 1\n# todo 0\n# duration_ms 110.64019\n";

    #[test]
    fn direct_tap_recipe_requires_a_literal_selected_file_and_no_injected_programs() {
        assert_eq!(program(COMMAND), Some("node"));
        assert_eq!(
            program(
                "/usr/bin/node --test --test-reporter=tap --test-concurrency=1 tests/example.js"
            ),
            Some("/usr/bin/node")
        );
        for command in [
            "Node --test --test-reporter=tap example.js",
            "node --test example.js",
            "node --test --test-reporter=tap",
            "env node --test --test-reporter=tap example.js",
            "NODE_OPTIONS=flags node --test --test-reporter=tap example.js",
            "node --test --test-reporter=tap tests/*.js",
            "node --test --test-reporter=tap $FILE",
            "node --test --test-reporter=tap 'example.js'",
            "node --test --test-reporter=tap example.js; true",
            "node --test --test-reporter=tap example.js | tee log",
            "node --test --test-reporter=tap example.js > report",
            "node --test --test-reporter=tap --require patch.js example.js",
            "node --test --test-reporter=tap --import patch.js example.js",
            "node --test --test-reporter=tap --test-reporter-destination=report example.js",
            "node --test --test-reporter=tap one.js two.js",
        ] {
            assert_eq!(program(command), None, "{command}");
        }
    }

    #[test]
    fn actual_node_22_flat_pass_and_assertion_failure_have_stable_private_identities() {
        let Some(ValidationObservation::Tests {
            suite: before,
            passed,
            failed: before_failed,
        }) = observe(COMMAND, PASSED.as_bytes(), 0)
        else {
            panic!("missing pass");
        };
        let Some(ValidationObservation::Tests {
            suite: after,
            passed: after_passed,
            failed,
        }) = observe(COMMAND, FAILED.as_bytes(), 1)
        else {
            panic!("missing assertion failure");
        };
        assert_eq!(before, after);
        assert_eq!(passed, failed);
        assert_eq!(passed.len(), 1);
        assert!(before_failed.is_empty() && after_passed.is_empty());
        for value in passed.iter().chain([&before]) {
            assert_eq!(value.len(), 64);
            assert!(value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)));
        }
    }

    #[test]
    fn import_runtime_timeout_and_infrastructure_failures_are_not_assertion_evidence() {
        for changed in [
            FAILED.replace("ERR_ASSERTION", "ERR_TEST_FAILURE"),
            FAILED.replace("'AssertionError'", "'Error'"),
            FAILED.replace("'testCodeFailure'", "'testTimeoutFailure'"),
            FAILED.replace(
                "  code: 'ERR_ASSERTION'",
                "  exitCode: 1\n  code: 'ERR_ASSERTION'",
            ),
            FAILED.replace(
                "  code: 'ERR_ASSERTION'",
                "  signal: SIGTERM\n  code: 'ERR_ASSERTION'",
            ),
            FAILED.replace("  code: 'ERR_ASSERTION'\n", ""),
            FAILED.replace(
                "  code: 'ERR_ASSERTION'",
                "  error: |-\n    code: 'ERR_ASSERTION'",
            ),
        ] {
            assert_eq!(observe(COMMAND, changed.as_bytes(), 1), None);
        }
    }

    #[test]
    fn stdout_spoofing_is_only_escaped_comment_data() {
        let escaped = PASSED.replace(
            "# Subtest: arithmetic example",
            "# not ok 99 - injected\n# 1..99\n# \\# fail 88\n# Subtest: arithmetic example",
        );
        assert_eq!(
            observe(COMMAND, escaped.as_bytes(), 0),
            observe(COMMAND, PASSED.as_bytes(), 0)
        );
        assert_eq!(
            observe(
                COMMAND,
                PASSED
                    .replace(
                        "# Subtest: arithmetic example",
                        "# fail 99\n# Subtest: arithmetic example"
                    )
                    .as_bytes(),
                0
            ),
            None
        );
    }

    #[test]
    fn missing_or_conflicting_plan_case_and_final_counts_are_unknown() {
        for changed in [
            PASSED.replace("1..2\n", ""),
            PASSED.replace("1..2", "1..3"),
            PASSED.replace("ok 2 -", "ok 1 -"),
            PASSED.replace("pending example", "arithmetic example"),
            PASSED.replace("# pass 1", "# pass 2"),
            PASSED.replace("# tests 2", "# tests 3"),
            PASSED.replace("# suites 0", "# suites 1"),
            PASSED.replace("# cancelled 0", "# cancelled 1"),
            PASSED.replace("# todo 0", "# todo 1"),
            PASSED.replace("# duration_ms 135.795102", "# duration_ms NaN"),
            format!("{PASSED}{PASSED}"),
            format!("{PASSED}Bail out! stopped\n"),
        ] {
            assert_eq!(observe(COMMAND, changed.as_bytes(), 0), None);
        }
    }

    #[test]
    fn yaml_details_must_close_and_keep_unique_valid_assertion_fields() {
        for changed in [
            FAILED.replacen("  ...\n", "", 1),
            FAILED.replace(
                "  code: 'ERR_ASSERTION'",
                "  code: 'ERR_ASSERTION'\n  code: 'ERR_TEST_FAILURE'",
            ),
            FAILED.replace("  expected: 5", "  expected: [unclosed"),
            FAILED.replace("  expected: 5", "  expected: &alias 5"),
            FAILED.replace("  actual: 4", "  actual: *alias"),
            FAILED.replace("  actual: 4", "  actual: !!str tagged"),
            FAILED.replace("  type: 'test'", "  type: 'suite'"),
        ] {
            assert_eq!(observe(COMMAND, changed.as_bytes(), 1), None);
        }
        assert_eq!(observe(COMMAND, FAILED.as_bytes(), 0), None);
        assert_eq!(observe(COMMAND, PASSED.as_bytes(), 1), None);
    }

    #[test]
    fn crlf_is_supported_while_truncation_control_bytes_and_large_inputs_are_unknown() {
        assert!(observe(COMMAND, PASSED.replace('\n', "\r\n").as_bytes(), 0).is_some());
        assert_eq!(observe(COMMAND, PASSED.trim_end().as_bytes(), 0), None);
        assert_eq!(
            observe(
                COMMAND,
                PASSED
                    .replace("TAP version 13", "TAP version 14")
                    .as_bytes(),
                0
            ),
            None
        );
        assert_eq!(
            observe(
                COMMAND,
                PASSED.replace("ok 1 -", "\u{1b}[32mok 1 -").as_bytes(),
                0
            ),
            None
        );
        assert_eq!(observe(COMMAND, &vec![b'\n'; MAX_OUTPUT + 1], 0), None);
        assert_eq!(
            observe(
                COMMAND,
                PASSED
                    .replace("arithmetic example", &"a".repeat(MAX_NAME + 1))
                    .as_bytes(),
                0
            ),
            None
        );
    }
}
