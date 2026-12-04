//! Observe the fresh report named by an approved validation recipe.
use sha2::{Digest, Sha256};
use std::{
    ffi::CString,
    fs::{File, Metadata},
    io::{self, Read},
    os::{
        fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd},
        unix::fs::MetadataExt,
    },
};

const MAX_REPORT_BYTES: u64 = 1024 * 1024;
const MAX_COMPONENTS: usize = 12;

pub(super) struct FreshReport {
    root: OwnedFd,
    names: Vec<CString>,
    before: Opened,
    before_digest: Option<[u8; 32]>,
}

struct Opened {
    ancestors: Vec<File>,
    leaf: Option<(File, Stamp)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    dev: u64,
    ino: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Stamp {
    fn from_report(metadata: &Metadata) -> Option<Self> {
        (metadata.is_file() && metadata.nlink() == 1).then(|| Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
            size: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    }
}

impl FreshReport {
    pub fn prepare(root: BorrowedFd<'_>, relative: &str) -> Option<Self> {
        if relative.len() > 512 {
            return None;
        }
        let names: Vec<_> = relative
            .split('/')
            .map(|name| {
                if name.is_empty() || matches!(name, "." | "..") || name.len() > 255 {
                    return None;
                }
                CString::new(name).ok()
            })
            .collect::<Option<_>>()?;
        if names.len() > MAX_COMPONENTS {
            return None;
        }
        let mut before = open_beneath(root, &names).ok()?;
        let before_digest = match before.leaf.as_mut() {
            Some((file, stamp)) => Some(Sha256::digest(read_stable(file, *stamp)?).into()),
            None => None,
        };
        Some(Self {
            root: root.try_clone_to_owned().ok()?,
            names,
            before,
            before_digest,
        })
    }

    pub fn read_fresh(&self) -> Option<Vec<u8>> {
        use std::os::fd::AsFd;
        let after = open_beneath(self.root.as_fd(), &self.names).ok()?;
        if !same_ancestors(&self.before.ancestors, &after.ancestors) {
            return None;
        }
        let (mut file, stamp) = after.leaf?;
        if self
            .before
            .leaf
            .as_ref()
            .is_some_and(|(_, old)| *old == stamp)
        {
            return None;
        }
        let data = read_stable(&mut file, stamp)?;
        let digest: [u8; 32] = Sha256::digest(&data).into();
        if self.before_digest == Some(digest) {
            return None;
        }
        let current = open_beneath(self.root.as_fd(), &self.names).ok()?;
        (same_ancestors(&after.ancestors, &current.ancestors) && current.leaf?.1 == stamp)
            .then_some(data)
    }

    pub fn still_at_start(&self) -> bool {
        use std::os::fd::AsFd;
        open_beneath(self.root.as_fd(), &self.names).is_ok_and(|now| {
            same_ancestors(&self.before.ancestors, &now.ancestors)
                && self.before.leaf.as_ref().map(|(_, stamp)| stamp)
                    == now.leaf.as_ref().map(|(_, stamp)| stamp)
        })
    }
}

fn read_stable(file: &mut File, stamp: Stamp) -> Option<Vec<u8>> {
    if stamp.size > MAX_REPORT_BYTES {
        return None;
    }
    let mut data = Vec::new();
    file.by_ref()
        .take(MAX_REPORT_BYTES + 1)
        .read_to_end(&mut data)
        .ok()?;
    (data.len() as u64 == stamp.size && Stamp::from_report(&file.metadata().ok()?)? == stamp)
        .then_some(data)
}

fn same_ancestors(before: &[File], after: &[File]) -> bool {
    before.len() <= after.len()
        && before.iter().zip(after).all(|(left, right)| {
            left.metadata()
                .ok()
                .zip(right.metadata().ok())
                .is_some_and(|(a, b)| a.dev() == b.dev() && a.ino() == b.ino())
        })
}

fn open_beneath(root: BorrowedFd<'_>, names: &[CString]) -> io::Result<Opened> {
    let mut ancestors: Vec<File> = Vec::new();
    for (index, name) in names.iter().enumerate() {
        let last = index + 1 == names.len();
        let parent = ancestors
            .last()
            .map_or_else(|| root.as_raw_fd(), File::as_raw_fd);
        let flags = libc::O_RDONLY
            | libc::O_CLOEXEC
            | libc::O_NOFOLLOW
            | libc::O_NONBLOCK
            | if last { 0 } else { libc::O_DIRECTORY };
        let fd = unsafe { libc::openat(parent, name.as_ptr(), flags) };
        if fd < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::NotFound {
                return Ok(Opened {
                    ancestors,
                    leaf: None,
                });
            }
            return Err(error);
        }
        let file = unsafe { File::from_raw_fd(fd) };
        if last {
            let stamp = Stamp::from_report(&file.metadata()?)
                .ok_or_else(|| io::Error::other("Invalid validation report file"))?;
            return Ok(Opened {
                ancestors,
                leaf: Some((file, stamp)),
            });
        }
        ancestors.push(file);
    }
    Err(io::Error::other("Validation report path has no file name"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::{fd::AsFd, unix::fs::symlink},
        path::PathBuf,
    };

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("jterm-report-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn capture(&self, path: &str) -> Option<FreshReport> {
            FreshReport::prepare(File::open(&self.0).unwrap().as_fd(), path)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn fresh_report_may_appear_in_a_new_descendant_but_a_stale_file_is_rejected() {
        let fixture = Fixture::new();
        let report = "target/results.xml";
        let fresh = fixture.capture(report).unwrap();
        fs::create_dir(fixture.0.join("target")).unwrap();
        fs::write(fixture.0.join(report), b"<testsuites/>").unwrap();
        assert_eq!(
            fresh.read_fresh().as_deref(),
            Some(b"<testsuites/>".as_slice())
        );
        let stale = fixture.capture(report).unwrap();
        assert!(stale.read_fresh().is_none());
        let replacement = fixture.0.join("target/replacement");
        fs::write(&replacement, b"<testsuites/>").unwrap();
        fs::rename(replacement, fixture.0.join(report)).unwrap();
        assert!(stale.read_fresh().is_none());
        fs::write(fixture.0.join(report), b"<testsuites />").unwrap();
        assert_eq!(
            stale.read_fresh().as_deref(),
            Some(b"<testsuites />".as_slice())
        );
    }

    #[test]
    fn traversal_symlinks_hardlinks_and_replaced_ancestors_are_rejected() {
        let fixture = Fixture::new();
        assert!(fixture.capture("../results.xml").is_none());
        assert!(fixture.capture("/tmp/results.xml").is_none());
        let directory = fixture.0.join("target");
        fs::create_dir(&directory).unwrap();
        let path = "target/results.xml";
        let replaced = fixture.capture(path).unwrap();
        fs::rename(&directory, fixture.0.join("old-target")).unwrap();
        fs::create_dir(&directory).unwrap();
        fs::write(fixture.0.join(path), b"replacement").unwrap();
        assert!(replaced.read_fresh().is_none());
        let linked = "target/linked.xml";
        symlink(fixture.0.join(path), fixture.0.join(linked)).unwrap();
        assert!(fixture.capture(linked).is_none());
        fs::hard_link(fixture.0.join(path), fixture.0.join("second-link")).unwrap();
        assert!(fixture.capture(path).is_none());
    }
}
