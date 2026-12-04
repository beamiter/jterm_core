//! Literal pytest report admission and bounded, status-only JUnit observations.
use super::validation_analysis::ValidationObservation;
use roxmltree::{Document, Node, ParsingOptions};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path};

const MAX_COMMAND: usize = 8192;
const MAX_REPORT_PATH: usize = 4096;
const MAX_XML: usize = 1024 * 1024;
const MAX_NODES: u32 = 4096;
const MAX_DEPTH: usize = 16;
const MAX_CASES: usize = 512;
const MAX_NAME: usize = 512;

pub(super) struct Recipe<'a> {
    pub program: &'a str,
    pub report: &'a str,
}

/// The path is relative to the approved cwd. The collector independently pins
/// and rechecks its filesystem components before trusting any report bytes.
fn report_path(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_REPORT_PATH
        && !value.starts_with(['/', '-'])
        && value
            .split('/')
            .all(|component| !matches!(component, "" | "." | ".."))
}

fn python(name: &str) -> bool {
    name == "python"
        || name == "python3"
        || name.strip_prefix("python3.").is_some_and(|minor| {
            !minor.is_empty() && minor.bytes().all(|byte| byte.is_ascii_digit())
        })
}

pub(super) fn recipe(command: &str) -> Option<Recipe<'_>> {
    if command.is_empty()
        || command.len() > MAX_COMMAND
        || command
            .bytes()
            .any(|byte| !(byte.is_ascii_alphanumeric() || b" /_-.+:=,".contains(&byte)))
    {
        return None;
    }
    let mut words = command.split_ascii_whitespace();
    let first = words.next()?;
    let program = if first == "PYTEST_DISABLE_PLUGIN_AUTOLOAD=1" {
        words.next()?
    } else {
        first
    };
    let name = Path::new(program).file_name()?.to_str()?;
    if program != name && !program.starts_with('/') {
        return None;
    }
    if program.split('/').any(|part| matches!(part, "." | "..")) {
        return None;
    }
    if python(name) {
        let flag = words.next()?;
        if (flag == "-B" && words.next()? != "-m") || (flag != "-B" && flag != "-m") {
            return None;
        }
        if words.next()? != "pytest" {
            return None;
        }
    } else if name != "pytest" {
        return None;
    }
    let mut report = None;
    while let Some(word) = words.next() {
        // These modes can stop or resume a session without running the selected
        // suite. Retain the underlying generic validation result in those cases.
        if matches!(
            word,
            "--" | "-x"
                | "--exitfirst"
                | "--collect-only"
                | "--co"
                | "--lf"
                | "--last-failed"
                | "--stepwise"
                | "--sw"
                | "--stepwise-skip"
                | "--sw-skip"
                | "-o"
                | "--override-ini"
        ) || word.starts_with("--maxfail")
            || word.starts_with("--override-ini=")
        {
            return None;
        }
        let value = if matches!(word, "--junitxml" | "--junit-xml") {
            Some(words.next()?)
        } else {
            word.strip_prefix("--junitxml=")
                .or_else(|| word.strip_prefix("--junit-xml="))
        };
        if let Some(value) = value {
            if report.is_some() || !report_path(value) {
                return None;
            }
            report = Some(value);
        }
    }
    Some(Recipe {
        program,
        report: report?,
    })
}

fn digest(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    format!("{:x}", hash.finalize())
}

fn name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_NAME
        && !value.chars().any(char::is_control)
        && !value.chars().all(char::is_whitespace)
}

fn number(node: Node<'_, '_>, attribute: &str) -> Option<usize> {
    let text = node.attribute(attribute)?;
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Passed,
    Failed,
    Skipped,
}

fn case(node: Node<'_, '_>, suite: &str) -> Option<(String, Status)> {
    let class = node.attribute("classname")?;
    let test = node.attribute("name")?;
    if !name(class) || !name(test) {
        return None;
    }
    let mut status = Status::Passed;
    for child in node.children().filter(Node::is_element) {
        match child.tag_name().name() {
            "failure" if status == Status::Passed => status = Status::Failed,
            "skipped" if status == Status::Passed => status = Status::Skipped,
            "properties" | "system-out" | "system-err" => {}
            _ => return None,
        }
    }
    Some((digest(&["pytest-case-v1", suite, class, test]), status))
}

fn counts_match(node: Node<'_, '_>, counts: [usize; 3], required: bool) -> bool {
    let [passed, failed, skipped] = counts;
    [
        ("tests", passed + failed + skipped),
        ("failures", failed),
        ("skipped", skipped),
        ("errors", 0),
    ]
    .iter()
    .all(|(attribute, expected)| {
        if !required && node.attribute(*attribute).is_none() {
            true
        } else {
            number(node, attribute) == Some(*expected)
        }
    }) && node
        .attribute("disabled")
        .is_none_or(|_| number(node, "disabled") == Some(0))
}

pub(super) fn observe(xml: &[u8], exit: i32) -> Option<ValidationObservation> {
    if xml.is_empty() || xml.len() > MAX_XML || !matches!(exit, 0 | 1) {
        return None;
    }
    let text = std::str::from_utf8(xml).ok()?;
    let document = Document::parse_with_options(
        text,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: MAX_NODES,
            ..ParsingOptions::default()
        },
    )
    .ok()?;
    for node in document.descendants().filter(Node::is_element) {
        if node.tag_name().namespace().is_some()
            || node.ancestors().take(MAX_DEPTH + 1).count() > MAX_DEPTH
            || node.tag_name().name() == "error"
        {
            return None;
        }
        if node.tag_name().name() == "testcase" && node.parent()?.tag_name().name() != "testsuite" {
            return None;
        }
    }
    let root = document.root_element();
    let suites: Vec<_> = match root.tag_name().name() {
        "testsuite" => vec![root],
        "testsuites" => {
            let children: Vec<_> = root.children().filter(Node::is_element).collect();
            if children
                .iter()
                .any(|child| child.tag_name().name() != "testsuite")
            {
                return None;
            }
            children
        }
        _ => return None,
    };
    if suites.is_empty() || suites.len() > MAX_CASES {
        return None;
    }
    let mut cases = BTreeMap::new();
    let mut suite_names = Vec::new();
    let mut total = [0usize; 3];
    for suite in suites {
        let suite_name = suite.attribute("name")?;
        if !name(suite_name) {
            return None;
        }
        suite_names.push(suite_name);
        let mut counts = [0usize; 3];
        for child in suite.children().filter(Node::is_element) {
            match child.tag_name().name() {
                "testcase" => {
                    let (id, status) = case(child, suite_name)?;
                    let index = match status {
                        Status::Passed => 0,
                        Status::Failed => 1,
                        Status::Skipped => 2,
                    };
                    counts[index] += 1;
                    if cases.insert(id, status).is_some() || cases.len() > MAX_CASES {
                        return None;
                    }
                }
                "properties" | "system-out" | "system-err" => {}
                _ => return None,
            }
        }
        if !counts_match(suite, counts, true) {
            return None;
        }
        for index in 0..3 {
            total[index] += counts[index];
        }
    }
    if total[0] + total[1] == 0
        || !counts_match(root, total, root.tag_name().name() == "testsuite")
        || (exit == 0) != (total[1] == 0)
    {
        return None;
    }
    suite_names.sort_unstable();
    suite_names.dedup();
    let mut identity = vec!["pytest-suite-v1"];
    identity.extend(suite_names);
    identity.extend(cases.keys().map(String::as_str));
    let suite = digest(&identity);
    let selected = |status| {
        cases
            .iter()
            .filter(|(_, actual)| **actual == status)
            .map(|(id, _)| id.clone())
            .collect()
    };
    Some(ValidationObservation::Tests {
        suite,
        passed: selected(Status::Passed),
        failed: selected(Status::Failed),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Captured from installed pytest 6.2.5 through the exact approved jsh
    // command. Timestamps and failure text are excluded from observation IDs.
    const PASS: &str = r#"<?xml version="1.0" encoding="utf-8"?><testsuites><testsuite name="pytest" errors="0" failures="0" skipped="0" tests="1" time="0.008" timestamp="2026-12-04T13:42:53.105280" hostname="ubuntu-Bellator-N176B"><testcase classname="test_example" name="test_same_suite" time="0.000" /></testsuite></testsuites>"#;
    const FAIL: &str = r#"<?xml version="1.0" encoding="utf-8"?><testsuites><testsuite name="pytest" errors="0" failures="1" skipped="0" tests="1" time="0.008" timestamp="2026-12-04T13:42:53.297376" hostname="ubuntu-Bellator-N176B"><testcase classname="test_example" name="test_same_suite" time="0.000"><failure message="assert 1 == 200">def test_same_suite():
&gt;       assert 1 == 200
E       assert 1 == 200

test_example.py:2: AssertionError</failure></testcase></testsuite></testsuites>"#;

    #[test]
    fn literal_recipes_require_one_explicit_beneath_cwd_report() {
        for command in [
            "pytest --junitxml=target/result.xml",
            "/usr/bin/pytest --junit-xml target/result.xml -q test_example.py",
            "python -m pytest --junitxml target/result.xml",
            "python3.12 -B -m pytest --junit-xml=target/result.xml",
            "PYTEST_DISABLE_PLUGIN_AUTOLOAD=1 /usr/bin/python3 -m pytest --junitxml=.validation/pytest.xml --color=no -q -p no:cacheprovider test_example.py",
        ] {
            let admitted = recipe(command).unwrap();
            assert!(admitted.program.contains("py"));
            assert!(admitted.report.ends_with(".xml"));
        }
        for command in [
            "pytest test_example.py",
            "pytest --junitxml=../outside.xml",
            "pytest --junitxml=/outside.xml",
            "pytest --junitxml=target//result.xml",
            "pytest --junitxml=target/./result.xml",
            "pytest --junitxml=target/../result.xml",
            "pytest --junitxml=target/",
            "pytest --junitxml=a.xml --junit-xml=b.xml",
            "pytest --junitxml=a.xml; echo done",
            "pytest --junitxml=a.xml | cat",
            "pytest --junitxml=$REPORT",
            "pytest --junitxml='target/result.xml'",
            "python3 -c pytest --junitxml=a.xml",
            "PYTEST_DISABLE_PLUGIN_AUTOLOAD=0 pytest --junitxml=a.xml",
            "pytest --junitxml=a.xml -x",
            "pytest --junitxml=a.xml --maxfail=1",
            "pytest --junitxml=a.xml --lf",
            "pytest --junitxml=a.xml --collect-only",
            "pytest --junitxml=a.xml -o addopts=--maxfail=1",
        ] {
            assert!(recipe(command).is_none(), "{command}");
        }
    }

    #[test]
    fn real_pytest_reports_keep_only_stable_suite_and_case_digests() {
        let Some(ValidationObservation::Tests {
            suite,
            passed,
            failed,
        }) = observe(PASS.as_bytes(), 0)
        else {
            panic!("real passing pytest report was rejected");
        };
        assert_eq!(suite.len(), 64);
        assert_eq!(passed.len(), 1);
        assert!(failed.is_empty());
        assert_eq!(passed[0].len(), 64);
        let Some(ValidationObservation::Tests {
            suite: failed_suite,
            passed: now_passed,
            failed: now_failed,
        }) = observe(FAIL.as_bytes(), 1)
        else {
            panic!("real failed pytest report was rejected");
        };
        assert_eq!(suite, failed_suite);
        assert!(now_passed.is_empty());
        assert_eq!(passed, now_failed);
    }

    #[test]
    fn incomplete_ambiguous_or_infrastructure_reports_are_unclassified() {
        for exit in [1, 2, 3, 4, 5, 7, 130] {
            assert!(observe(PASS.as_bytes(), exit).is_none());
        }
        assert!(observe(FAIL.as_bytes(), 0).is_none());
        for invalid in [
            String::new(),
            PASS.trim_end_matches("</testsuites>").into(),
            PASS.replace("tests=\"1\"", "tests=\"2\""),
            PASS.replace("errors=\"0\"", "errors=\"1\""),
            PASS.replace("failures=\"0\"", "failures=\"1\""),
            PASS.replace("skipped=\"0\"", "skipped=\"1\""),
            PASS.replace("classname=\"test_example\"", "classname=\"\""),
            PASS.replace("<testcase", "<testcase xmlns=\"other\""),
            PASS.replace(
                "</testsuite>",
                "<testcase classname=\"test_example\" name=\"test_same_suite\"/></testsuite>",
            ),
            PASS.replace(
                "<testcase classname=\"test_example\" name=\"test_same_suite\" time=\"0.000\" />",
                "<testcase classname=\"test_example\" name=\"test_same_suite\"><error>collection failure</error></testcase>",
            ),
            PASS.replace(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
                "<!DOCTYPE testsuites [<!ENTITY external SYSTEM \"file:///unreviewed\">]>",
            ),
        ] {
            assert!(observe(invalid.as_bytes(), 0).is_none());
        }
        assert!(observe(&vec![b' '; MAX_XML + 1], 0).is_none());
        assert!(observe(&[0xff], 0).is_none());
        let too_many_nodes = PASS.replace(
            "</testsuite>",
            &format!(
                "<properties>{}</properties></testsuite>",
                r#"<property name="fixture" value="ignored"/>"#.repeat(MAX_NODES as usize)
            ),
        );
        assert!(observe(too_many_nodes.as_bytes(), 0).is_none());
        let too_deep = PASS.replace(
            "</testsuite>",
            &format!(
                "<system-out>{}content{}</system-out></testsuite>",
                "<nested>".repeat(MAX_DEPTH),
                "</nested>".repeat(MAX_DEPTH),
            ),
        );
        assert!(observe(too_deep.as_bytes(), 0).is_none());
    }

    #[test]
    fn skipped_cases_never_become_passes_and_suite_membership_is_exact() {
        let skipped = PASS
            .replace("tests=\"1\"", "tests=\"2\"")
            .replace("skipped=\"0\"", "skipped=\"1\"")
            .replace("</testsuite>", "<testcase classname=\"test_example\" name=\"expected_failure\"><skipped message=\"expected\"/></testcase></testsuite>");
        let Some(ValidationObservation::Tests { passed, failed, .. }) =
            observe(skipped.as_bytes(), 0)
        else {
            panic!("complete pytest report with a skipped case was rejected");
        };
        assert_eq!(passed.len(), 1);
        assert!(failed.is_empty());
        let only_skipped = skipped.replace("tests=\"2\"", "tests=\"1\"").replace(
            "<testcase classname=\"test_example\" name=\"test_same_suite\" time=\"0.000\" />",
            "",
        );
        assert!(observe(only_skipped.as_bytes(), 0).is_none());
    }
}
