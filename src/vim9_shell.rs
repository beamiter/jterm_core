//! Child-local shell integration. The GUI does not parse shell command strings
//! or trust terminal output to enter an editor. A tiny PATH shim forwards the
//! actual shell-expanded argv to the owning GUI and waits for Vim to exit.

use std::io;
use std::path::{Path, PathBuf};

const SHIM: crate::vendored_script::VendoredScript = crate::vendored_script::VendoredScript {
    name: "vim",
    source: include_str!("../runtime/vim9/vim-shell.sh"),
};

pub use jterm_runtime::local_shell::VIM9_SHELL_EXEC;

/// Persistent, private cache entries survive this value being dropped. A
/// terminal passes these overrides only to its interactive local shell child.
#[derive(Clone, Debug)]
pub struct Vim9ShellIntegration {
    environment: Vec<(String, String)>,
}

impl Vim9ShellIntegration {
    pub fn prepare(frontend: &Path) -> io::Result<Self> {
        let cache = generated_shim_dir()
            .ok_or_else(|| io::Error::other("no cache directory for native Vim"))?;
        Self::materialize(frontend, &cache, std::env::var_os("PATH").as_deref())
    }

    fn materialize(
        frontend: &Path,
        cache: &Path,
        path: Option<&std::ffi::OsStr>,
    ) -> io::Result<Self> {
        let frontend = std::fs::canonicalize(frontend)?;
        let text = |p: &Path| {
            p.to_str().map(str::to_owned).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "native Vim shell paths must be UTF-8",
                )
            })
        };
        SHIM.materialize(cache)?;
        let cache = std::fs::canonicalize(cache)?;
        let mut paths = vec![cache.clone()];
        if let Some(path) = path {
            paths.extend(std::env::split_paths(path).filter(|entry| entry != &cache));
        }
        let path = std::env::join_paths(paths)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?
            .into_string()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "PATH must be UTF-8"))?;
        let mut environment = vec![
            ("PATH".into(), path),
            ("JTERM_VIM9_FRONTEND".into(), text(&frontend)?),
            ("JTERM_VIM9_SHIM_DIR".into(), text(&cache)?),
            // Bash imports this before its normal startup files. It survives
            // login profiles that reset PATH. A user's later vim alias/function
            // keeps precedence, and `command vim` remains an explicit bypass.
            (
                "BASH_FUNC_vim%%".into(),
                "() { if [ -n \"${JTERM_VIM9_SHIM_DIR-}\" ] && [ -x \"$JTERM_VIM9_SHIM_DIR/vim\" ]; then \"$JTERM_VIM9_SHIM_DIR/vim\" \"$@\"; else command vim \"$@\"; fi; }".into(),
            ),
        ];
        environment.extend(super::shell_host::host_environment()?);
        Ok(Self { environment })
    }

    pub fn env(&self) -> Vec<(String, String)> {
        self.environment.clone()
    }
}

/// Conservative guard shared by VTE and custom PTY hosts. An explicit `-c`,
/// script, remote command, validation subprocess or restored application must
/// not acquire PATH injection merely because its executable resembles a shell.
pub fn shell_argv_eligible(argv: &[String]) -> bool {
    let Some(program) = argv
        .first()
        .and_then(|p| Path::new(p).file_name())
        .and_then(|p| p.to_str())
    else {
        return false;
    };
    if !matches!(
        program.trim_start_matches('-'),
        "bash" | "zsh" | "fish" | "jsh" | "sh" | "dash" | "ksh" | "pwsh"
    ) {
        return false;
    }
    // The GTK hosts start jsh after the user's interactive Bash rc. Recognize
    // only this exact owned exec wrapper; arbitrary -c strings stay excluded.
    if let Some((_, args)) = jterm_runtime::local_shell::wrapped_jsh(argv) {
        return matches!(args, []);
    }
    if program.trim_start_matches('-') == "jsh" && argv.len() == 3 && argv[1] == "--session" {
        return !argv[2].is_empty() && !argv[2].contains('\0');
    }
    argv[1..].iter().all(|arg| {
        matches!(
            arg.as_str(),
            "-i" | "-l"
                | "-il"
                | "-li"
                | "--login"
                | "--noprofile"
                | "--norc"
                | "-NoLogo"
                | "-NoProfile"
        )
    })
}

pub(super) fn generated_shim_dir() -> Option<PathBuf> {
    dirs::cache_dir().map(|cache| cache.join("jterm/vim9-shell/bin"))
}

pub(super) fn resolve_vim_program(
    configured: &str,
    path: Option<&std::ffi::OsStr>,
    shim: Option<&Path>,
) -> io::Result<Option<PathBuf>> {
    let owned = shim.and_then(|dir| std::fs::canonicalize(dir.join("vim")).ok());
    let is_owned = |candidate: &Path| {
        owned.as_ref().is_some_and(|owned| {
            std::fs::canonicalize(candidate).is_ok_and(|candidate| candidate == *owned)
        })
    };
    let named = Path::new(configured).file_name() == Some(std::ffi::OsStr::new(configured));
    let filtered = if !named {
        None
    } else {
        path.map(|path| {
            std::env::join_paths(
                std::env::split_paths(path).filter(|entry| !is_owned(&entry.join(configured))),
            )
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
        })
        .transpose()?
    };
    let resolved = crate::host::resolve_configured_program(
        configured,
        if named { filtered.as_deref() } else { path },
    );
    if resolved.as_deref().is_some_and(is_owned) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "JTERM_VIM9_BIN resolves to JTerm's Vim shell shim; select the original Vim executable",
        ));
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_lookup_excludes_only_owned_shim_aliases() {
        use std::os::unix::{fs::symlink, fs::PermissionsExt};

        let root = std::env::temp_dir().join(format!("vim-lookup-{}", uuid::Uuid::new_v4()));
        let shim = root.join("shim");
        let alias = root.join("alias");
        let linked = root.join("linked");
        let custom = root.join("custom");
        for dir in [&shim, &linked, &custom] {
            std::fs::create_dir_all(dir).unwrap();
        }
        for dir in [&shim, &custom] {
            let executable = dir.join("vim");
            std::fs::write(&executable, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        symlink(&shim, &alias).unwrap();
        symlink(shim.join("vim"), linked.join("vim")).unwrap();
        let dotted = shim.join("../shim");
        let path = std::env::join_paths([&shim, &alias, &dotted, &linked, &custom]).unwrap();
        assert_eq!(
            resolve_vim_program("vim", Some(&path), Some(&shim)).unwrap(),
            Some(custom.join("vim"))
        );
        assert!(resolve_vim_program(
            linked.join("vim").to_str().unwrap(),
            Some(&path),
            Some(&shim),
        )
        .is_err());
        assert_eq!(
            resolve_vim_program(custom.join("vim").to_str().unwrap(), None, Some(&shim)).unwrap(),
            Some(custom.join("vim"))
        );
        assert_eq!(
            resolve_vim_program("vim", Some(&path), None).unwrap(),
            Some(shim.join("vim"))
        );
        symlink(shim.join("vim"), linked.join("custom-vim")).unwrap();
        symlink(custom.join("vim"), shim.join("custom-vim")).unwrap();
        let named_path = std::env::join_paths([&linked, &shim]).unwrap();
        assert_eq!(
            resolve_vim_program("custom-vim", Some(&named_path), Some(&shim)).unwrap(),
            Some(shim.join("custom-vim"))
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_interactive_local_shell_argv_gets_a_shim() {
        for words in [
            vec!["/bin/bash"],
            vec!["zsh", "-il"],
            vec!["fish", "-l"],
            vec!["jsh"],
            vec!["bash", "--noprofile", "--norc", "-i"],
        ] {
            assert!(shell_argv_eligible(
                &words.into_iter().map(str::to_owned).collect::<Vec<_>>()
            ));
        }
        for words in [
            vec![],
            vec!["bash", "-c", "vim"],
            vec!["bash", "-lic", "vim"],
            vec!["sh", "script"],
            vec!["ssh", "host"],
            vec!["vim"],
            vec!["env", "bash"],
        ] {
            assert!(!shell_argv_eligible(
                &words.into_iter().map(str::to_owned).collect::<Vec<_>>()
            ));
        }
        assert!(shell_argv_eligible(
            &[
                "/bin/bash",
                "-ic",
                "exec \"$0\" \"$@\"",
                "/usr/local/bin/jsh"
            ]
            .map(str::to_owned)
        ));
        assert!(!shell_argv_eligible(
            &[
                "/bin/bash",
                "-ic",
                "exec \"$0\" \"$@\"",
                "/usr/local/bin/vim"
            ]
            .map(str::to_owned)
        ));
        assert!(shell_argv_eligible(&[
            "/bin/bash".into(),
            "-ic".into(),
            VIM9_SHELL_EXEC.into(),
            "/usr/local/bin/jsh".into()
        ]));
    }

    #[test]
    fn shell_environment_is_child_local_durable_and_does_not_duplicate_path() {
        use std::os::unix::fs::PermissionsExt;

        let directory = std::env::temp_dir().join(format!("vim-shell-{}", uuid::Uuid::new_v4()));
        let before = std::env::var_os("PATH");
        let first = Vim9ShellIntegration::materialize(
            Path::new("/bin/sh"),
            &directory,
            Some("/bin:/usr/bin".as_ref()),
        )
        .unwrap();
        let env = first.env();
        assert_eq!(std::env::var_os("PATH"), before);
        assert!(directory.join("vim").is_file());
        drop(first);
        let second = Vim9ShellIntegration::materialize(
            Path::new("/bin/sh"),
            &directory,
            Some(env[0].1.as_ref()),
        )
        .unwrap();
        assert_eq!(second.env()[0], env[0]);
        assert!(directory.join("vim").is_file());
        if Path::new("/bin/bash").is_file() {
            let output = std::process::Command::new("/bin/bash")
                .args(["--noprofile", "--norc", "-c", "PATH=/bin; type -t vim"])
                .envs(second.env())
                .output()
                .unwrap();
            assert!(output.status.success());
            assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "function");

            let original = directory.join("original");
            std::fs::create_dir(&original).unwrap();
            let vim = original.join("vim");
            std::fs::write(&vim, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
            std::fs::set_permissions(vim, std::fs::Permissions::from_mode(0o700)).unwrap();
            let output = std::process::Command::new("/bin/bash")
                .args([
                    "--noprofile",
                    "--norc",
                    "-c",
                    "unset JTERM_VIM9_SHIM_DIR; vim --version 'with spaces'",
                ])
                .envs(second.env())
                .env("PATH", original)
                .output()
                .unwrap();
            assert!(output.status.success(), "{:?}", output);
            assert_eq!(output.stdout, b"--version\nwith spaces\n");
        }
        std::fs::remove_dir_all(directory).unwrap();
    }
}
