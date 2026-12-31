//! Explicit desktop paste in a remote Codex TUI. The screen is a routing
//! hint only. Neither the SSH destination nor the pasted path comes from it.
use crate::{
    codex_ide::{PastedImage, IMAGE_MIMES, MAX_PASTE_BYTES},
    helper::{bounded_command_with_input, TrustedHelper},
    jsh_remote::{self, ObservedSshTarget},
    process::{self, ObservedSshCommand},
};
use std::{
    fs::{self, File},
    io::{Seek, Write},
    os::fd::FromRawFd,
    process::Command,
    time::Duration,
};

const SSH: TrustedHelper = TrustedHelper::new("ssh", &["/usr/bin/ssh", "/bin/ssh"]);
const CHANGED: &str = "SSH image paste cancelled: foreground session changed";
const UNSUPPORTED: &str = "Cannot safely reuse this SSH command for image paste";
const FAILED: &str =
    "SSH image upload failed. Check connection sharing or key login and remote /tmp access.";

// Keep argv (potentially sensitive) out of diagnostics and UI snapshots.
#[derive(Clone, PartialEq, Eq)]
pub struct Target {
    shell: i32,
    foreground: i32,
    started: u64,
    command: ObservedSshCommand,
}

impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SshImageTarget")
            .field("pid", &self.foreground)
            .finish_non_exhaustive()
    }
}

impl Target {
    /// Only call on an explicit user paste. The shell can be ssh itself,
    /// a shell running ssh, or jsh running its verified deployment launcher.
    pub fn observe(shell: i32) -> Option<Self> {
        let foreground = process::foreground_pgid_via_stat(shell)?;
        let stat = fs::read_to_string(format!("/proc/{foreground}/stat")).ok()?;
        let started = stat
            .rsplit_once(')')?
            .1
            .split_whitespace()
            .nth(19)?
            .parse()
            .ok()?;
        let mut command = process::observed_ssh_command_via_stat(shell)?;
        if !jsh_remote::is_jsh_remote_launcher_argv(&command.argv) {
            let exe = fs::read_link(format!("/proc/{foreground}/exe")).ok()?;
            if exe != SSH.resolve()? || process::read_proc_cmdline(foreground)? != command.argv {
                return None;
            }
            // A direct "ssh -t host codex" has one fixed remote command.
            // Do not replay that command or broaden Files' login grammar.
            if matches!(command.target, ObservedSshTarget::Unsupported(_))
                && command.argv.last().is_some_and(|arg| arg == "codex")
            {
                command.target =
                    jsh_remote::observed_ssh_target(&command.argv[..command.argv.len() - 1]);
            }
        }
        Some(Self {
            shell,
            foreground,
            started,
            command,
        })
    }

    pub fn is_current(&self) -> bool {
        Self::observe(self.shell).as_ref() == Some(self)
    }

    /// Blocking. Run on a worker and recheck the pane and target again
    /// before admitting the returned path as one bracketed paste.
    pub fn upload(&self, bytes: &[u8]) -> Result<String, String> {
        if !self.is_current() {
            return Err(CHANGED.into());
        }
        let path = upload(&self.command, bytes)?;
        if !self.is_current() {
            return Err(CHANGED.into());
        }
        Ok(path)
    }
}

/// Managed SSH panes get an endpoint from their native connection registry,
/// never from a WebView, a remote response, or the terminal's title.
pub fn upload_to_endpoint(host: &str, port: Option<u16>, bytes: &[u8]) -> Result<String, String> {
    upload(&managed_endpoint(host, port), bytes)
}

fn managed_endpoint(host: &str, port: Option<u16>) -> ObservedSshCommand {
    let mut argv = vec!["ssh".to_string()];
    if let Some(port) = port {
        argv.extend(["-p".to_owned(), port.to_string()]);
    }
    argv.extend(["--".to_owned(), host.to_owned()]);
    ObservedSshCommand {
        target: jsh_remote::observed_ssh_target(&argv),
        argv,
        // Match the managed relay's ControlPath=none. ControlMaster=no
        // alone still lets ssh join a configured master for another login.
        reusable_control_path: Some("none".into()),
    }
}

fn ssh_command(observed: &ObservedSshCommand) -> Result<Command, String> {
    let ObservedSshTarget::Target(profile) = &observed.target else {
        return Err(UNSUPPORTED.into());
    };
    let destination = profile.destination();
    if profile.docker
        || destination.starts_with('-')
        || !destination
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_@:%[]".contains(&b))
    {
        return Err(UNSUPPORTED.into());
    }
    let mut ssh = Command::new(SSH.resolve().ok_or("OpenSSH client unavailable")?);
    ssh.args([
        "-T",
        "-x",
        "-a",
        "-oBatchMode=yes",
        "-oStrictHostKeyChecking=yes",
        "-oConnectTimeout=5",
        "-oClearAllForwardings=yes",
        "-oPermitLocalCommand=no",
        "-oControlMaster=no",
        "-oControlPersist=no",
        "-oUpdateHostKeys=no",
    ])
    .env("SSH_ASKPASS_REQUIRE", "never");
    if let Some(socket) = &observed.reusable_control_path {
        ssh.arg("-S").arg(socket);
    }
    ssh.args(&profile.ssh_args).arg("--").arg(destination);
    Ok(ssh)
}

fn upload(observed: &ObservedSshCommand, bytes: &[u8]) -> Result<String, String> {
    let extension = match PastedImage::image_mime(bytes)? {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => return Err("Unsupported clipboard image".into()),
    };
    let mut ssh = ssh_command(observed)?;
    // A local random name and an exclusive directory. SSH stdout (including
    // banners) can never supply keystrokes. No binary data on the PTY.
    let dir = format!("/tmp/jterm-codex-{}", uuid::Uuid::new_v4().simple());
    let path = format!("{dir}/image.{extension}");
    ssh.arg(receiver(&dir, &path, bytes.len()));
    // An anonymous file works with OpenSSH multiplexing and avoids a blocked
    // stdin writer if authentication, the network or the receiver stalls.
    let input = image_input(bytes).map_err(|_| "Cannot buffer clipboard image")?;
    let result =
        bounded_command_with_input(&mut ssh, input.into(), 4096, 16384, Duration::from_secs(20))
            .map_err(|_| FAILED)?;
    if !result.status.success() || !result.stdout.ends_with(b"jterm-image-ok\n") {
        return Err(FAILED.into());
    }
    Ok(path)
}

fn receiver(dir: &str, path: &str, len: usize) -> String {
    // Only generated hex, a fixed extension and a decimal length are substituted.
    format!(
        r#"sh -c 'umask 077
mkdir {dir} || exit 1
trap "rm -f {path}; rmdir {dir}" 0
trap "exit 1" HUP INT TERM PIPE
cat > {path} && [ "$(wc -c < {path})" -eq {len} ] && echo jterm-image-ok || exit 1
trap - 0'"#
    )
}

fn image_input(bytes: &[u8]) -> std::io::Result<File> {
    // SAFETY: a valid C string, and the returned fd is exclusively owned here.
    let fd = unsafe { libc::memfd_create(c"jterm-image".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut file = unsafe { File::from_raw_fd(fd) };
    file.write_all(bytes)?;
    file.rewind()?;
    Ok(file)
}

/// For toolkits with a text-only API. Never read a text or file offer as
/// an image. The bytes are validated again before spawning SSH.
pub fn read_clipboard() -> Result<Option<Vec<u8>>, String> {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|s| !s.is_empty());
    let read = |mime: Option<&str>, limit| {
        let (helper, args) = if wayland {
            (
                TrustedHelper::new("wl-paste", &["/usr/bin/wl-paste", "/bin/wl-paste"]),
                mime.map_or_else(
                    || vec!["--list-types"],
                    |m| vec!["--no-newline", "--type", m],
                ),
            )
        } else {
            (
                TrustedHelper::new("xclip", &["/usr/bin/xclip", "/bin/xclip"]),
                vec![
                    "-selection",
                    "clipboard",
                    "-o",
                    "-t",
                    mime.unwrap_or("TARGETS"),
                ],
            )
        };
        helper
            .run(args, limit, 4096, Duration::from_secs(2))
            .map(|out| out.stdout)
            .map_err(|_| {
                format!(
                    "Cannot read clipboard with {} (8 MiB image limit)",
                    helper.name()
                )
            })
    };
    let types = read(None, 32768)?;
    let types = std::str::from_utf8(&types).map_err(|_| "Invalid clipboard types")?;
    image_offer(types)
        .map(|mime| read(Some(mime), MAX_PASTE_BYTES))
        .transpose()
}

fn image_offer(types: &str) -> Option<&'static str> {
    if !types.lines().all(|m| {
        m.starts_with("image/")
            || matches!(
                m,
                "TARGETS"
                    | "TIMESTAMP"
                    | "MULTIPLE"
                    | "SAVE_TARGETS"
                    | "application/ico"
                    | "text/ico"
                    | "audio/x-riff"
                    | ""
            )
    }) {
        return None;
    }
    IMAGE_MIMES
        .into_iter()
        .find(|mime| types.lines().any(|m| m == *mime))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn observed(args: &[&str]) -> ObservedSshCommand {
        let argv = args.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        ObservedSshCommand {
            target: jsh_remote::observed_ssh_target(&argv),
            argv,
            reusable_control_path: None,
        }
    }

    #[test]
    fn paste_preserves_login_and_uses_no_unattended_prompts() {
        let managed = ssh_command(&managed_endpoint("me@host", Some(2222))).unwrap();
        let args = managed.get_args().collect::<Vec<_>>();
        assert!(args
            .ends_with(&["-S", "none", "-p", "2222", "--", "me@host"].map(std::ffi::OsStr::new)));
        let mut cmd = observed(&["ssh", "-A", "-X", "-p", "2222", "me@host"]);
        cmd.reusable_control_path = Some("/run/user/1000/cm-%C".into());
        let ssh = ssh_command(&cmd).unwrap();
        let args = ssh
            .get_args()
            .map(|s| s.to_str().unwrap())
            .collect::<Vec<_>>();
        assert!(args.ends_with(&["-S", "/run/user/1000/cm-%C", "-p", "2222", "--", "me@host"]));
        assert!(
            args.contains(&"-oBatchMode=yes") && !args.contains(&"-X") && !args.contains(&"-A")
        );
        for args in [
            &["ssh", "host", "cat"][..],
            &["ssh", "host;echo"],
            &["ssh", "-oProxyCommand=echo", "host"],
        ] {
            assert!(ssh_command(&observed(args)).is_err());
        }
    }

    #[test]
    fn only_unambiguous_images() {
        assert_eq!(image_offer("TARGETS\nimage/png\n"), Some("image/png"));
        for offers in [
            "text/plain",
            "image/png\ntext/uri-list",
            "image/png\nUTF8_STRING",
            "image/png\ntext/html",
        ] {
            assert_eq!(image_offer(offers), None);
        }
        assert!(upload(&observed(&["ssh", "host"]), b"not an image").is_err());
    }

    #[test]
    fn private_receiver_rejects_short_input_and_existing_directory() {
        use std::os::unix::fs::PermissionsExt;
        let dir = format!("/tmp/jterm-codex-{}", uuid::Uuid::new_v4().simple());
        let path = format!("{dir}/image.png");
        let bytes = b"\x00\xffbinary\x1b\r\n";
        let run = |n| {
            Command::new("/bin/sh")
                .arg("-c")
                .arg(receiver(&dir, &path, n))
                .stdin(image_input(bytes).unwrap())
                .output()
                .unwrap()
        };
        assert!(!run(bytes.len() + 1).status.success());
        assert!(!std::path::Path::new(&dir).exists());
        let no_ack = Command::new("/bin/sh")
            .arg("-c")
            .arg(receiver(&dir, &path, bytes.len()))
            .stdin(image_input(bytes).unwrap())
            .stdout(File::options().write(true).open("/dev/full").unwrap())
            .output()
            .unwrap();
        assert!(!no_ack.status.success());
        assert!(!std::path::Path::new(&dir).exists());
        assert!(run(bytes.len()).status.success());
        assert!(!run(bytes.len()).status.success());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        for name in [&dir, &path] {
            assert_eq!(fs::metadata(name).unwrap().permissions().mode() & 0o077, 0);
        }
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
