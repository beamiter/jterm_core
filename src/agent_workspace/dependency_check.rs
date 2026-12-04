//! Bounded dependency identity checks below a caller-admitted directory.
//! Results contain package identities and revisions, never manifest contents.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    ffi::CString,
    fs::File,
    io::Read,
    os::{
        fd::{AsRawFd, BorrowedFd, FromRawFd},
        unix::fs::MetadataExt,
    },
};

const INPUT_BYTES: usize = 512 * 1024;
const MAX_DEPENDENCIES: usize = 128;
const MAX_ISSUES: usize = 16;
const CARGO_INPUTS: [&str; 2] = ["Cargo.toml", "Cargo.lock"];
const AETHER_INPUTS: [(&str, &str, &str); 3] = [
    (
        "session/Cargo.toml",
        "session/Cargo.lock",
        "jterm-headless-session-spike",
    ),
    (
        "bridge/Cargo.toml",
        "bridge/Cargo.lock",
        "tauri-terminal-frame-bridge",
    ),
    (
        "src-tauri/Cargo.toml",
        "src-tauri/Cargo.lock",
        "tauri-terminal-lab",
    ),
];
const RECEIPT: &str = "packaging/jterm-core-production.json";
const BUNDLE: &str = "vendor/host-adapter-bundle.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyCheckState {
    Healthy,
    Conflict,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyIssueKind {
    LockedSourceMismatch,
    MissingLockedDependency,
    SplitCoreRevision,
    ProductionReceiptMismatch,
    RequiredCorePinMismatch,
    BundlePinMismatch,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DependencyIssue {
    pub kind: DependencyIssueKind,
    pub package: String,
    pub declared_revision: String,
    pub observed_revision: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyUnavailableReason {
    MissingManifest,
    MissingLock,
    UnreadableInput,
    InputTooLarge,
    InputChanged,
    MalformedInput,
    UnsupportedManifest,
    DependencyLimit,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDependencyCheck {
    pub state: DependencyCheckState,
    pub revision: String,
    pub issues: Vec<DependencyIssue>,
    pub unavailable_reason: Option<DependencyUnavailableReason>,
    pub truncated: bool,
}

struct Dependency {
    package: String,
    repository: String,
    revision: String,
    optional: bool,
}

/// Inspect fixed Cargo inputs beneath an already-authorized root descriptor.
/// The caller owns project selection and authorization. Descendant symlinks,
/// special files and changing inputs yield unavailable evidence. Independent
/// projects may legitimately declare different dependency revisions.
pub fn inspect_project_dependencies(
    root: BorrowedFd<'_>,
    required_core_pin: Option<&str>,
) -> ProjectDependencyCheck {
    let mut fingerprint = Sha256::new();
    fingerprint.update(required_core_pin.unwrap_or_default().as_bytes());
    let mut inputs = Vec::new();
    let result = inspect_inputs(root, required_core_pin, &mut inputs);
    for (name, bytes) in &inputs {
        fingerprint.update(name.as_bytes());
        fingerprint.update([u8::from(bytes.is_some())]);
        if let Some(bytes) = bytes {
            fingerprint.update((bytes.len() as u64).to_be_bytes());
            fingerprint.update(bytes);
        }
    }
    if let Err(reason) = &result {
        fingerprint.update(format!("{reason:?}"));
    }
    let revision = format!("{:x}", fingerprint.finalize());
    for (name, expected) in &inputs {
        if read_input(root, name).as_ref() != Ok(expected) {
            return unavailable(revision, DependencyUnavailableReason::InputChanged);
        }
    }
    match result {
        Ok(mut issues) => {
            issues.sort();
            issues.dedup();
            let truncated = issues.len() > MAX_ISSUES;
            issues.truncate(MAX_ISSUES);
            ProjectDependencyCheck {
                state: if issues.is_empty() {
                    DependencyCheckState::Healthy
                } else {
                    DependencyCheckState::Conflict
                },
                revision,
                issues,
                unavailable_reason: None,
                truncated,
            }
        }
        Err(reason) => unavailable(revision, reason),
    }
}

type Input = (&'static str, Option<Vec<u8>>);

fn capture(
    root: BorrowedFd<'_>,
    name: &'static str,
    inputs: &mut Vec<Input>,
) -> Result<Option<Vec<u8>>, DependencyUnavailableReason> {
    let bytes = read_input(root, name)?;
    inputs.push((name, bytes.clone()));
    Ok(bytes)
}

fn inspect_inputs(
    root: BorrowedFd<'_>,
    required: Option<&str>,
    inputs: &mut Vec<Input>,
) -> Result<Vec<DependencyIssue>, DependencyUnavailableReason> {
    use DependencyUnavailableReason::*;
    if required.is_some_and(|pin| !full_revision(pin)) {
        return Err(UnsupportedManifest);
    }
    let mut declared = Vec::new();
    let mut issues = Vec::new();
    if let Some(manifest) = capture(root, CARGO_INPUTS[0], inputs)? {
        let lock = capture(root, CARGO_INPUTS[1], inputs)?.ok_or(MissingLock)?;
        let (found, dependencies) = check_documents(&manifest, &lock)?;
        issues.extend(found);
        declared.extend(dependencies);
    } else {
        for (manifest_path, lock_path, expected_package) in AETHER_INPUTS {
            let manifest = capture(root, manifest_path, inputs)?.ok_or(MissingManifest)?;
            let parsed = parse_toml(&manifest)?;
            if parsed
                .get("package")
                .and_then(|package| package.get("name"))
                .and_then(toml::Value::as_str)
                != Some(expected_package)
            {
                return Err(UnsupportedManifest);
            }
            let lock = capture(root, lock_path, inputs)?.ok_or(MissingLock)?;
            let (found, dependencies) = check_documents(&manifest, &lock)?;
            issues.extend(found);
            declared.extend(dependencies);
        }
    }
    let receipt = capture(root, RECEIPT, inputs)?;
    let bundle = capture(root, BUNDLE, inputs)?;
    issues.extend(check_policy(
        &declared,
        required,
        receipt.as_deref(),
        bundle.as_deref(),
    )?);
    Ok(issues)
}

fn unavailable(revision: String, reason: DependencyUnavailableReason) -> ProjectDependencyCheck {
    ProjectDependencyCheck {
        state: DependencyCheckState::Unavailable,
        revision,
        issues: Vec::new(),
        unavailable_reason: Some(reason),
        truncated: false,
    }
}

fn read_input(
    root: BorrowedFd<'_>,
    path: &str,
) -> Result<Option<Vec<u8>>, DependencyUnavailableReason> {
    use DependencyUnavailableReason::*;
    let mut parent = root.try_clone_to_owned().map_err(|_| UnreadableInput)?;
    if !File::from(parent.try_clone().map_err(|_| UnreadableInput)?)
        .metadata()
        .map_err(|_| UnreadableInput)?
        .is_dir()
    {
        return Err(UnreadableInput);
    }
    let parts: Vec<_> = path.split('/').collect();
    for (index, part) in parts.iter().enumerate() {
        let last = index == parts.len() - 1;
        let name = CString::new(*part).map_err(|_| UnreadableInput)?;
        let flags = libc::O_RDONLY
            | libc::O_CLOEXEC
            | libc::O_NOFOLLOW
            | libc::O_NONBLOCK
            | if last { 0 } else { libc::O_DIRECTORY };
        // SAFETY: parent is an owned directory capability and the component is
        // a fixed NUL-free input name. A successful descriptor is owned below.
        let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return if std::io::Error::last_os_error().kind() == std::io::ErrorKind::NotFound {
                Ok(None)
            } else {
                Err(UnreadableInput)
            };
        }
        // SAFETY: openat returned a new descriptor on success.
        let mut file = unsafe { File::from_raw_fd(fd) };
        if last {
            let before = file.metadata().map_err(|_| UnreadableInput)?;
            if !before.is_file() {
                return Err(UnreadableInput);
            }
            if before.len() > INPUT_BYTES as u64 {
                return Err(InputTooLarge);
            }
            let mut bytes = Vec::new();
            file.by_ref()
                .take(INPUT_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| UnreadableInput)?;
            if bytes.len() > INPUT_BYTES {
                return Err(InputTooLarge);
            }
            let after = file.metadata().map_err(|_| UnreadableInput)?;
            if (
                before.len(),
                before.mtime(),
                before.mtime_nsec(),
                before.ctime(),
                before.ctime_nsec(),
            ) != (
                after.len(),
                after.mtime(),
                after.mtime_nsec(),
                after.ctime(),
                after.ctime_nsec(),
            ) {
                return Err(InputChanged);
            }
            return Ok(Some(bytes));
        }
        parent = file.into();
    }
    Err(UnreadableInput)
}

fn full_revision(text: &str) -> bool {
    text.len() == 40
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn repository(text: &str) -> String {
    text.trim_end_matches('/')
        .trim_end_matches(".git")
        .to_owned()
}

fn core_repository(text: &str) -> bool {
    repository(text) == "https://github.com/beamiter/jterm_core"
}

fn dependencies(manifest: &toml::Value) -> Result<Vec<Dependency>, DependencyUnavailableReason> {
    use DependencyUnavailableReason::*;
    if !manifest.get("package").is_some_and(toml::Value::is_table)
        && !manifest.get("workspace").is_some_and(toml::Value::is_table)
    {
        return Err(UnsupportedManifest);
    }
    let workspace = manifest
        .get("workspace")
        .and_then(|value| value.get("dependencies"))
        .and_then(toml::Value::as_table);
    let scopes = std::iter::once(manifest).chain(
        manifest
            .get("target")
            .and_then(toml::Value::as_table)
            .into_iter()
            .flat_map(|targets| targets.values()),
    );
    let mut result = Vec::new();
    for scope in scopes {
        for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
            let Some(value) = scope.get(section) else {
                continue;
            };
            let table = value.as_table().ok_or(UnsupportedManifest)?;
            for (name, value) in table {
                if value.is_str() {
                    continue;
                }
                let mut detail = value.as_table().ok_or(UnsupportedManifest)?;
                let optional = detail
                    .get("optional")
                    .and_then(toml::Value::as_bool)
                    .unwrap_or(false);
                if detail.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
                    detail = workspace
                        .and_then(|table| table.get(name))
                        .and_then(toml::Value::as_table)
                        .ok_or(UnsupportedManifest)?;
                }
                let Some(git) = detail.get("git").and_then(toml::Value::as_str) else {
                    continue;
                };
                let revision = detail
                    .get("rev")
                    .and_then(toml::Value::as_str)
                    .filter(|revision| full_revision(revision))
                    .ok_or(UnsupportedManifest)?;
                if detail.contains_key("branch")
                    || detail.contains_key("tag")
                    || detail.contains_key("path")
                {
                    return Err(UnsupportedManifest);
                }
                let package = detail
                    .get("package")
                    .and_then(toml::Value::as_str)
                    .unwrap_or(name);
                if package.is_empty()
                    || package.len() > 128
                    || !package
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
                {
                    return Err(UnsupportedManifest);
                }
                if result.len() >= MAX_DEPENDENCIES {
                    return Err(DependencyLimit);
                }
                result.push(Dependency {
                    package: package.into(),
                    repository: repository(git),
                    revision: revision.into(),
                    optional,
                });
            }
        }
    }
    Ok(result)
}

fn parse_toml(bytes: &[u8]) -> Result<toml::Value, DependencyUnavailableReason> {
    let text =
        std::str::from_utf8(bytes).map_err(|_| DependencyUnavailableReason::MalformedInput)?;
    toml::from_str(text).map_err(|_| DependencyUnavailableReason::MalformedInput)
}

fn check_documents(
    manifest: &[u8],
    lock: &[u8],
) -> Result<(Vec<DependencyIssue>, Vec<Dependency>), DependencyUnavailableReason> {
    use DependencyUnavailableReason::*;
    let manifest = parse_toml(manifest)?;
    let lock = parse_toml(lock)?;
    let locked = lock
        .get("package")
        .and_then(toml::Value::as_array)
        .ok_or(MalformedInput)?;
    if !matches!(
        lock.get("version").and_then(toml::Value::as_integer),
        Some(3 | 4)
    ) {
        return Err(UnsupportedManifest);
    }
    let dependencies = dependencies(&manifest)?;
    if manifest.get("replace").is_some()
        || manifest
            .get("patch")
            .and_then(toml::Value::as_table)
            .is_some_and(|sources| {
                sources
                    .values()
                    .filter_map(toml::Value::as_table)
                    .any(|patches| {
                        dependencies
                            .iter()
                            .any(|dependency| patches.contains_key(&dependency.package))
                    })
            })
    {
        return Err(UnsupportedManifest);
    }
    if locked.iter().any(|package| {
        package.get("name").and_then(toml::Value::as_str).is_none()
            || package
                .get("version")
                .and_then(toml::Value::as_str)
                .is_none()
            || package.get("source").is_some_and(|source| !source.is_str())
    }) {
        return Err(MalformedInput);
    }
    let mut issues = Vec::new();
    for dependency in &dependencies {
        let matches: Vec<_> = locked
            .iter()
            .filter(|package| {
                package.get("name").and_then(toml::Value::as_str)
                    == Some(dependency.package.as_str())
            })
            .collect();
        if matches.iter().any(|package| {
            package
                .get("source")
                .and_then(toml::Value::as_str)
                .is_some_and(|source| locked_source(source, dependency))
        }) {
            continue;
        }
        if dependency.optional && matches.is_empty() {
            continue;
        }
        let observed_revision = matches
            .iter()
            .filter_map(|package| package.get("source").and_then(toml::Value::as_str))
            .find_map(|source| {
                source
                    .rsplit_once('#')
                    .map(|(_, revision)| revision)
                    .filter(|revision| full_revision(revision))
            })
            .map(str::to_owned);
        issues.push(DependencyIssue {
            kind: if matches.is_empty() {
                DependencyIssueKind::MissingLockedDependency
            } else {
                DependencyIssueKind::LockedSourceMismatch
            },
            package: dependency.package.clone(),
            declared_revision: dependency.revision.clone(),
            observed_revision,
        });
    }
    Ok((issues, dependencies))
}

fn check_policy(
    dependencies: &[Dependency],
    required: Option<&str>,
    receipt: Option<&[u8]>,
    bundle: Option<&[u8]>,
) -> Result<Vec<DependencyIssue>, DependencyUnavailableReason> {
    use DependencyUnavailableReason::*;
    let mut issues = Vec::new();
    let core_revisions: BTreeSet<_> = dependencies
        .iter()
        .filter(|dependency| core_repository(&dependency.repository))
        .map(|dependency| dependency.revision.as_str())
        .collect();
    if core_revisions.len() > 1 {
        let expected = *core_revisions.first().expect("multiple core revisions");
        for dependency in dependencies.iter().filter(|dependency| {
            core_repository(&dependency.repository) && dependency.revision != expected
        }) {
            issues.push(DependencyIssue {
                kind: DependencyIssueKind::SplitCoreRevision,
                package: dependency.package.clone(),
                declared_revision: expected.into(),
                observed_revision: Some(dependency.revision.clone()),
            });
        }
    }
    if let Some(receipt) = receipt {
        jagent::validate_no_duplicate_members(receipt).map_err(|_| MalformedInput)?;
        let receipt: serde_json::Value =
            serde_json::from_slice(receipt).map_err(|_| MalformedInput)?;
        let repo = receipt
            .get("repository")
            .and_then(serde_json::Value::as_str)
            .ok_or(MalformedInput)?;
        let revision = receipt
            .get("revision")
            .and_then(serde_json::Value::as_str)
            .filter(|revision| full_revision(revision))
            .ok_or(MalformedInput)?;
        for dependency in dependencies
            .iter()
            .filter(|dependency| core_repository(&dependency.repository))
        {
            if !core_repository(repo) || revision != dependency.revision {
                issues.push(DependencyIssue {
                    kind: DependencyIssueKind::ProductionReceiptMismatch,
                    package: dependency.package.clone(),
                    declared_revision: dependency.revision.clone(),
                    observed_revision: Some(revision.into()),
                });
            }
        }
    }
    if let Some(required) = required {
        if core_revisions.is_empty() {
            return Err(DependencyUnavailableReason::UnsupportedManifest);
        }
        for revision in &core_revisions {
            if *revision != required {
                issues.push(DependencyIssue {
                    kind: DependencyIssueKind::RequiredCorePinMismatch,
                    package: "jterm_core".into(),
                    declared_revision: required.into(),
                    observed_revision: Some((*revision).into()),
                });
            }
        }
    }
    if let Some(bundle) = bundle {
        jagent::validate_no_duplicate_members(bundle).map_err(|_| MalformedInput)?;
        let bundle: serde_json::Value =
            serde_json::from_slice(bundle).map_err(|_| MalformedInput)?;
        let pin = bundle
            .get("frontend_core_revision")
            .or_else(|| bundle.get("public_core_base"))
            .and_then(serde_json::Value::as_str)
            .filter(|pin| full_revision(pin))
            .ok_or(MalformedInput)?;
        for revision in &core_revisions {
            if pin != *revision {
                issues.push(DependencyIssue {
                    kind: DependencyIssueKind::BundlePinMismatch,
                    package: "jterm_core".into(),
                    declared_revision: (*revision).into(),
                    observed_revision: Some(pin.into()),
                });
            }
        }
    }
    Ok(issues)
}

fn locked_source(source: &str, dependency: &Dependency) -> bool {
    let Some((git, resolved)) = source
        .strip_prefix("git+")
        .and_then(|source| source.rsplit_once('#'))
    else {
        return false;
    };
    let Some((url, query)) = git.split_once('?') else {
        return false;
    };
    repository(url) == dependency.repository
        && query == format!("rev={}", dependency.revision)
        && resolved == dependency.revision
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::{
        fd::AsFd,
        unix::fs::{symlink, OpenOptionsExt},
    };
    use std::path::PathBuf;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    struct Project(PathBuf);
    impl Project {
        fn new() -> Self {
            let path = std::env::temp_dir()
                .join(format!("jterm-dependency-check-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn write(&self, name: &str, contents: impl AsRef<[u8]>) {
            let path = self.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
        fn inspect(&self, required: Option<&str>) -> ProjectDependencyCheck {
            let root = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(&self.0)
                .unwrap();
            inspect_project_dependencies(root.as_fd(), required)
        }
        fn cargo(&self, declared: &str, locked: &str) {
            self.write("Cargo.toml", manifest("product", declared));
            self.write("Cargo.lock", lock(locked));
        }
    }
    impl Drop for Project {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn manifest(package: &str, revision: &str) -> String {
        format!("[package]\nname = {package:?}\nversion = '1.0.0'\n[dependencies]\njterm_core = {{git='https://github.com/beamiter/jterm_core.git', rev='{revision}'}}\n")
    }
    fn lock(revision: &str) -> String {
        format!("version = 4\n[[package]]\nname = 'jterm_core'\nversion = '0.2.0'\nsource = 'git+https://github.com/beamiter/jterm_core.git?rev={revision}#{revision}'\n")
    }

    #[test]
    fn independent_project_revisions_are_healthy_until_the_user_requires_a_pin() {
        for revision in [A, B] {
            let project = Project::new();
            project.cargo(revision, revision);
            let healthy = project.inspect(None);
            assert_eq!(healthy.state, DependencyCheckState::Healthy);
            assert_eq!(healthy.revision.len(), 64);
            assert_eq!(
                project.inspect(Some(revision)).state,
                DependencyCheckState::Healthy
            );
            if revision == B {
                let required = project.inspect(Some(A));
                assert_eq!(required.state, DependencyCheckState::Conflict);
                assert_eq!(
                    required.issues[0].kind,
                    DependencyIssueKind::RequiredCorePinMismatch
                );
            }
        }
    }

    #[test]
    fn source_and_internal_family_splits_are_reported_with_bounded_metadata() {
        let project = Project::new();
        project.cargo(A, B);
        let mismatch = project.inspect(None);
        assert_eq!(mismatch.state, DependencyCheckState::Conflict);
        assert_eq!(
            mismatch.issues[0].kind,
            DependencyIssueKind::LockedSourceMismatch
        );
        project.write(
            "Cargo.toml",
            format!(
                "{}jterm_engine = {{git='https://github.com/beamiter/jterm_core',rev='{B}'}}\n",
                manifest("product", A)
            ),
        );
        project.write("Cargo.lock", format!("{}\n[[package]]\nname='jterm_engine'\nversion='0.1.0'\nsource='git+https://github.com/beamiter/jterm_core?rev={B}#{B}'\n", lock(A)));
        let split = project.inspect(None);
        assert!(split
            .issues
            .iter()
            .any(|issue| issue.kind == DependencyIssueKind::SplitCoreRevision));
    }

    #[test]
    fn receipt_checks_use_frontend_pin_and_ignore_historical_adapter_bases() {
        let project = Project::new();
        project.cargo(A, A);
        project.write(BUNDLE, format!(r#"{{"frontend_core_revision":"{A}","public_core_base":"{B}","adapter_source_core_base":"{B}"}}"#));
        assert_eq!(project.inspect(None).state, DependencyCheckState::Healthy);
        project.write(
            RECEIPT,
            format!(
                r#"{{"repository":"https://github.com/beamiter/jterm_core.git","revision":"{B}"}}"#
            ),
        );
        let report = project.inspect(None);
        assert!(report
            .issues
            .iter()
            .any(|issue| issue.kind == DependencyIssueKind::ProductionReceiptMismatch));
        assert!(!report
            .issues
            .iter()
            .any(|issue| issue.kind == DependencyIssueKind::BundlePinMismatch));
    }

    #[test]
    fn fixed_aether_layout_requires_all_three_actual_cargo_packages() {
        let project = Project::new();
        for (manifest_path, lock_path, name) in AETHER_INPUTS {
            project.write(manifest_path, manifest(name, A));
            project.write(lock_path, lock(A));
        }
        assert_eq!(
            project.inspect(Some(A)).state,
            DependencyCheckState::Healthy
        );
        project.write(
            "bridge/Cargo.toml",
            manifest("tauri-terminal-frame-bridge", B),
        );
        project.write("bridge/Cargo.lock", lock(B));
        assert!(project
            .inspect(None)
            .issues
            .iter()
            .any(|issue| issue.kind == DependencyIssueKind::SplitCoreRevision));
        project.write("bridge/Cargo.toml", manifest("unrelated-product", B));
        assert_eq!(
            project.inspect(None).state,
            DependencyCheckState::Unavailable
        );
    }

    #[test]
    fn missing_malformed_and_unrecognized_inputs_do_not_invent_a_conflict() {
        let project = Project::new();
        assert_eq!(
            project.inspect(None).state,
            DependencyCheckState::Unavailable
        );
        project.write("Cargo.toml", manifest("product", A));
        assert_eq!(
            project.inspect(None).unavailable_reason,
            Some(DependencyUnavailableReason::MissingLock)
        );
        project.write("Cargo.lock", "malformed = [");
        assert_eq!(
            project.inspect(None).unavailable_reason,
            Some(DependencyUnavailableReason::MalformedInput)
        );
        project.cargo(A, A);
        project.write("Cargo.toml", manifest("product", "master"));
        assert_eq!(
            project.inspect(None).state,
            DependencyCheckState::Unavailable
        );
    }

    #[test]
    fn dependency_overrides_and_missing_core_declarations_keep_required_pin_unknown() {
        let project = Project::new();
        project.cargo(A, A);
        project.write("Cargo.toml", format!(
            "{}\n[patch.'https://github.com/beamiter/jterm_core.git']\njterm_core={{path='local'}}\n",
            manifest("product", A)
        ));
        assert_eq!(
            project.inspect(Some(A)).state,
            DependencyCheckState::Unavailable
        );
        project.write(
            "Cargo.toml",
            "[package]\nname='unrelated'\nversion='1.0.0'\n",
        );
        assert_eq!(
            project.inspect(Some(A)).state,
            DependencyCheckState::Unavailable
        );
        assert!(project.inspect(Some(A)).issues.is_empty());
        project.cargo(A, A);
        project.write(RECEIPT, format!(
            r#"{{"repository":"https://github.com/beamiter/jterm_core.git","revision":"{A}","revision":"{B}"}}"#
        ));
        assert_eq!(
            project.inspect(None).unavailable_reason,
            Some(DependencyUnavailableReason::MalformedInput)
        );
    }

    #[test]
    fn symlinks_and_oversized_files_are_unavailable_without_following_them() {
        let project = Project::new();
        let foreign = Project::new();
        foreign.cargo(A, B);
        symlink(foreign.0.join("Cargo.toml"), project.0.join("Cargo.toml")).unwrap();
        assert_eq!(
            project.inspect(None).unavailable_reason,
            Some(DependencyUnavailableReason::UnreadableInput)
        );
        std::fs::remove_file(project.0.join("Cargo.toml")).unwrap();
        project.cargo(A, A);
        symlink(&foreign.0, project.0.join("packaging")).unwrap();
        assert_eq!(
            project.inspect(None).unavailable_reason,
            Some(DependencyUnavailableReason::UnreadableInput)
        );
        std::fs::remove_file(project.0.join("packaging")).unwrap();
        project.write("Cargo.lock", vec![b' '; INPUT_BYTES + 1]);
        assert_eq!(
            project.inspect(None).unavailable_reason,
            Some(DependencyUnavailableReason::InputTooLarge)
        );
    }

    #[test]
    fn file_root_is_pinned_across_path_replacement_and_raw_text_is_not_returned() {
        let project = Project::new();
        project.cargo(A, B);
        project.write(
            "Cargo.toml",
            format!("{}# PRIVATE-COMMENT-NEVER-RETURN\n", manifest("product", A)),
        );
        let root = File::open(&project.0).unwrap();
        let moved = project.0.with_extension("moved");
        std::fs::rename(&project.0, &moved).unwrap();
        std::fs::create_dir(&project.0).unwrap();
        let report = inspect_project_dependencies(root.as_fd(), None);
        assert_eq!(report.state, DependencyCheckState::Conflict);
        let serialized = serde_json::to_string(&report).unwrap();
        assert!(!serialized.contains("PRIVATE-COMMENT"));
        assert!(!serialized.contains("https://"));
        std::fs::remove_dir_all(moved).unwrap();
    }
}
