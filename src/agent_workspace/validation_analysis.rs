//! Private validation history and status-only findings for approved tool runs.
use super::{WorkspaceShellValidationReceipt, WorkspaceValidationEvidence};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    env,
    ffi::OsStr,
    fs,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::Path,
};

const MAX_CASES: usize = 512;
const MAX_FINDING_COUNT: u32 = 1024;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ValidationObservation {
    CompilationFailed {
        errors: u32,
    },
    Tests {
        suite: String,
        passed: Vec<String>,
        failed: Vec<String>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceValidationFindingKind {
    CompilationFailed,
    TestFailed,
    TestRegression,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceValidationFinding {
    pub schema_version: u32,
    pub origin_operation_id: String,
    pub validation_operation_id: uuid::Uuid,
    pub run_id: String,
    pub validation_attempt: u64,
    pub kind: WorkspaceValidationFindingKind,
    pub count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_attempt: Option<u64>,
}

impl WorkspaceValidationFinding {
    pub(super) fn matches(&self, receipt: &WorkspaceShellValidationReceipt) -> bool {
        self.schema_version == 1
            && self.origin_operation_id == receipt.origin_operation_id
            && self.validation_operation_id == receipt.validation_operation_id
            && self.run_id == receipt.run_id
            && self.validation_attempt == receipt.validation_attempt
            && receipt.exit_code != 0
            && (1..=MAX_FINDING_COUNT).contains(&self.count)
            && match self.kind {
                WorkspaceValidationFindingKind::TestRegression => self
                    .baseline_attempt
                    .is_some_and(|attempt| attempt > 0 && attempt < self.validation_attempt),
                _ => self.baseline_attempt.is_none(),
            }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Baseline {
    recipe: String,
    suite: String,
    attempt: u64,
    passed: Vec<String>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::agent_workspace) struct ValidationAnalysis {
    baseline: Option<Baseline>,
    pub finding: Option<WorkspaceValidationFinding>,
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl ValidationAnalysis {
    pub(super) fn record(
        &mut self,
        recipe: String,
        receipt: &WorkspaceShellValidationReceipt,
        observation: ValidationObservation,
    ) {
        use WorkspaceValidationFindingKind::*;
        let (kind, count, baseline_attempt) = match observation {
            ValidationObservation::CompilationFailed { errors } => {
                (CompilationFailed, errors, None)
            }
            ValidationObservation::Tests {
                suite,
                mut passed,
                failed,
            } => {
                if failed.is_empty() {
                    passed.sort_unstable();
                    passed.dedup();
                    if receipt.exit_code == 0 && !passed.is_empty() {
                        self.baseline = Some(Baseline {
                            recipe,
                            suite,
                            attempt: receipt.validation_attempt,
                            passed,
                        });
                    }
                    self.finding = None;
                    return;
                }
                let regression = self
                    .baseline
                    .as_ref()
                    .filter(|baseline| {
                        baseline.recipe == recipe
                            && baseline.suite == suite
                            && (1..receipt.validation_attempt).contains(&baseline.attempt)
                    })
                    .and_then(|baseline| {
                        let count = failed
                            .iter()
                            .filter(|name| baseline.passed.binary_search(name).is_ok())
                            .count() as u32;
                        (count > 0).then_some((TestRegression, count, Some(baseline.attempt)))
                    });
                regression.unwrap_or((TestFailed, failed.len() as u32, None))
            }
        };
        self.finding = Some(WorkspaceValidationFinding {
            schema_version: 1,
            origin_operation_id: receipt.origin_operation_id.clone(),
            validation_operation_id: receipt.validation_operation_id,
            run_id: receipt.run_id.clone(),
            validation_attempt: receipt.validation_attempt,
            kind,
            count,
            baseline_attempt,
        });
    }

    pub(in crate::agent_workspace) fn valid(&self) -> bool {
        self.baseline.as_ref().is_none_or(|baseline| {
            baseline.attempt > 0
                && digest(&baseline.recipe)
                && digest(&baseline.suite)
                && !baseline.passed.is_empty()
                && baseline.passed.len() <= MAX_CASES
                && baseline.passed.iter().all(|case| digest(case))
                && baseline.passed.windows(2).all(|pair| pair[0] < pair[1])
        })
    }
}

/// Fingerprint the admitted recipe and the selected local tool environment.
pub(super) fn recipe_key(
    evidence: &WorkspaceValidationEvidence,
    search_path: Option<&str>,
) -> Option<String> {
    let program = evidence.command.split_ascii_whitespace().next()?;
    if Path::new(program).file_name()? != "cargo" {
        return None;
    }
    let inherited_path = env::var_os("PATH");
    let path = search_path.map(OsStr::new).or(inherited_path.as_deref());
    let rustc_program = env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let mut key = Sha256::new();
    let mut add = |bytes: &[u8]| {
        key.update((bytes.len() as u64).to_be_bytes());
        key.update(bytes);
    };
    for value in [&evidence.command, &evidence.cwd, &evidence.shell] {
        add(value.as_bytes());
    }
    add(path.unwrap_or_default().as_bytes());
    for executable in [program, &rustc_program] {
        let canonical = crate::host::resolve_executable(executable, path, Some(&evidence.cwd))
            .ok()?
            .canonicalize()
            .ok()?;
        let metadata = fs::metadata(&canonical).ok()?;
        add(canonical.as_os_str().as_bytes());
        for value in [
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            metadata.mtime() as u64,
            metadata.mtime_nsec() as u64,
        ] {
            add(&value.to_be_bytes());
        }
    }
    for variable in [
        "RUSTUP_TOOLCHAIN",
        "CARGO_HOME",
        "RUSTC",
        "RUSTC_WRAPPER",
        "RUSTC_WORKSPACE_WRAPPER",
        "RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "CARGO_BUILD_TARGET",
    ] {
        add(env::var_os(variable)
            .as_deref()
            .unwrap_or_default()
            .as_bytes());
    }
    Some(format!("{:x}", key.finalize()))
}

pub(super) fn runner_recipe_key(
    evidence: &WorkspaceValidationEvidence,
    search_path: Option<&str>,
    runner: &str,
    program: &str,
    environment: &[&str],
) -> Option<String> {
    let inherited_path = env::var_os("PATH");
    let path = search_path.map(OsStr::new).or(inherited_path.as_deref());
    let executable = crate::host::resolve_executable(program, path, Some(&evidence.cwd))
        .ok()?
        .canonicalize()
        .ok()?;
    let metadata = fs::metadata(&executable).ok()?;
    let mut key = Sha256::new();
    let mut add = |bytes: &[u8]| {
        key.update((bytes.len() as u64).to_be_bytes());
        key.update(bytes);
    };
    add(runner.as_bytes());
    for value in [&evidence.command, &evidence.cwd, &evidence.shell] {
        add(value.as_bytes());
    }
    add(path.unwrap_or_default().as_bytes());
    add(executable.as_os_str().as_bytes());
    for value in [
        metadata.dev(),
        metadata.ino(),
        metadata.len(),
        metadata.mtime() as u64,
        metadata.mtime_nsec() as u64,
    ] {
        add(&value.to_be_bytes());
    }
    for variable in environment {
        add(env::var_os(variable)
            .as_deref()
            .unwrap_or_default()
            .as_bytes());
    }
    Some(format!("{:x}", key.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receipt(attempt: u64, exit_code: i32) -> WorkspaceShellValidationReceipt {
        WorkspaceShellValidationReceipt {
            schema_version: 1,
            origin_operation_id: "op-fixture".into(),
            validation_operation_id: uuid::Uuid::new_v4(),
            run_id: format!("validation-{}", uuid::Uuid::new_v4()),
            validation_attempt: attempt,
            started_at_ms: 1,
            completed_at_ms: 2,
            duration_ms: 1,
            exit_code,
        }
    }

    #[test]
    fn regression_requires_a_case_previously_passed_in_the_same_recipe_and_suite() {
        let recipe = "a".repeat(64);
        let suite = "b".repeat(64);
        let passed_case = "c".repeat(64);
        let other_case = "d".repeat(64);
        let mut state = ValidationAnalysis::default();
        state.record(
            recipe.clone(),
            &receipt(1, 0),
            ValidationObservation::Tests {
                suite: suite.clone(),
                passed: vec![passed_case.clone()],
                failed: vec![],
            },
        );
        let encoded = serde_json::to_vec(&state).unwrap();
        let mut state: ValidationAnalysis = serde_json::from_slice(&encoded).unwrap();
        assert!(state.valid());
        let current = receipt(2, 101);
        state.record(
            recipe.clone(),
            &current,
            ValidationObservation::Tests {
                suite: suite.clone(),
                passed: vec![],
                failed: vec![passed_case.clone(), other_case],
            },
        );
        let finding = state.finding.as_ref().unwrap();
        assert!(finding.matches(&current));
        assert_eq!(finding.kind, WorkspaceValidationFindingKind::TestRegression);
        assert_eq!(finding.count, 1);
        assert_eq!(finding.baseline_attempt, Some(1));
        state.record(
            "e".repeat(64),
            &receipt(3, 101),
            ValidationObservation::Tests {
                suite,
                passed: vec![],
                failed: vec![passed_case],
            },
        );
        assert_eq!(
            state.finding.unwrap().kind,
            WorkspaceValidationFindingKind::TestFailed
        );
    }
}
