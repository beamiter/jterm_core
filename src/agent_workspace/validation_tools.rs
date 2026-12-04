//! Optional tool evidence for a validation recipe executed by jsh.
use super::{
    cargo_validation,
    host::RuntimeHandle,
    node_validation, pytest_validation,
    validation_analysis::{self, ValidationObservation},
    validation_report::FreshReport,
    WorkspaceValidationEvidence,
};

pub(super) struct Probe {
    runner: Runner,
    recipe_key: String,
}

enum Runner {
    Cargo,
    Node,
    Pytest(FreshReport),
}

pub(super) struct Captured {
    recipe_key: String,
    command: String,
    payload: Payload,
}

enum Payload {
    Cargo(Vec<u8>),
    Node(Vec<u8>),
    Pytest(FreshReport),
}

impl Probe {
    pub fn prepare(
        evidence: &WorkspaceValidationEvidence,
        search_path: Option<&str>,
        report: Option<FreshReport>,
    ) -> Option<Self> {
        let runner = if cargo_validation::program(&evidence.command).is_some() {
            Runner::Cargo
        } else if node_validation::program(&evidence.command).is_some() {
            Runner::Node
        } else {
            let report = report?;
            if !report.still_at_start() {
                return None;
            }
            Runner::Pytest(report)
        };
        Some(Self {
            recipe_key: runner.key(evidence, search_path)?,
            runner,
        })
    }

    pub fn capture(
        self,
        evidence: &WorkspaceValidationEvidence,
        search_path: Option<&str>,
        runtime: &RuntimeHandle,
    ) -> Option<Captured> {
        if self.runner.key(evidence, search_path)? != self.recipe_key {
            return None;
        }
        let payload = match self.runner {
            runner @ (Runner::Cargo | Runner::Node) => {
                let output = runtime.output.lock();
                if output.truncated {
                    return None;
                }
                let bytes = output.raw.iter().copied().collect();
                if matches!(runner, Runner::Cargo) {
                    Payload::Cargo(bytes)
                } else {
                    Payload::Node(bytes)
                }
            }
            Runner::Pytest(report) => Payload::Pytest(report),
        };
        Some(Captured {
            recipe_key: self.recipe_key,
            command: evidence.command.clone(),
            payload,
        })
    }
}

impl Captured {
    /// Run in the evidence worker after the supervised shell receipt agrees.
    pub fn observe(self, exit_code: i32) -> Option<(String, ValidationObservation)> {
        let observation = match self.payload {
            Payload::Cargo(bytes) => cargo_validation::observe(&self.command, &bytes, exit_code),
            Payload::Node(bytes) => node_validation::observe(&self.command, &bytes, exit_code),
            Payload::Pytest(report) => pytest_validation::observe(&report.read_fresh()?, exit_code),
        }?;
        Some((self.recipe_key, observation))
    }
}

impl Runner {
    fn key(
        &self,
        evidence: &WorkspaceValidationEvidence,
        search_path: Option<&str>,
    ) -> Option<String> {
        match self {
            Self::Cargo => validation_analysis::recipe_key(evidence, search_path),
            Self::Node => validation_analysis::runner_recipe_key(
                evidence,
                search_path,
                "node-tap-v1",
                node_validation::program(&evidence.command)?,
                &["NODE_OPTIONS", "NODE_PATH", "NODE_ENV"],
            ),
            Self::Pytest(_) => validation_analysis::runner_recipe_key(
                evidence,
                search_path,
                "pytest-junit-v1",
                pytest_validation::recipe(&evidence.command)?.program,
                &[
                    "PYTHONPATH",
                    "PYTHONHOME",
                    "VIRTUAL_ENV",
                    "PYTEST_ADDOPTS",
                    "PYTEST_PLUGINS",
                    "PYTEST_DISABLE_PLUGIN_AUTOLOAD",
                ],
            ),
        }
    }
}
