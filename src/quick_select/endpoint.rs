//! Filters over the text of a frozen candidate. Nothing here resolves a
//! host or infers a default port from a URL scheme.
use super::{explicit_port, PositionGroup, PositionRange, URL_SCHEMES};

// Reserve a separate bit for non-URLs. Excluding every supported scheme
// should leave the paths, identifiers and bare addresses in the snapshot.
const _: () = assert!(URL_SCHEMES.len() < u16::BITS as usize);
const OTHER: u16 = 1 << URL_SCHEMES.len();
const ALL: u16 = OTHER | (OTHER - 1);

fn scheme_bit(label: &str) -> Option<u16> {
    URL_SCHEMES
        .iter()
        .position(|scheme| label.eq_ignore_ascii_case(scheme))
        .map(|index| 1 << index)
}

/// Intersection of the validated scheme groups in one Quick Select query.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SchemeFilter(u16);

impl Default for SchemeFilter {
    fn default() -> Self {
        Self(ALL)
    }
}

impl SchemeFilter {
    /// Add a comma-separated group. Validate the entire list before
    /// complementing an exclusion, so a typo cannot broaden a bulk copy.
    #[must_use]
    pub fn intersect(self, list: &str, exclude: bool) -> Option<Self> {
        let mut group = 0;
        for label in list.split([',', '，', '、']) {
            group |= scheme_bit(label)?;
        }
        Some(Self(self.0 & if exclude { !group } else { group }))
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Examine only the outer scheme. A value in a query or fragment,
    /// or a path whose name resembles a URL, cannot supply the scheme.
    pub fn matches(self, kind: &str, value: &str) -> bool {
        if self.0 == ALL {
            return true;
        }
        if kind != "URL" {
            return self.0 & OTHER != 0;
        }
        value
            .split_once("://")
            .and_then(|(scheme, _)| scheme_bit(scheme))
            .is_some_and(|bit| self.0 & bit != 0)
    }
}

/// One positive or negative port group. Reuse sorted, coalesced ranges
/// for bounded lookups, including long comma-separated lists.
pub struct PortGroup(PositionGroup);

impl PortGroup {
    /// Permit an explicit zero without treating a missing port as zero.
    pub fn parse(list: &str, exclude: bool) -> Option<Self> {
        Self::parse_from(list, exclude, 0)
    }

    /// Support pickers whose documented port range starts at one.
    pub fn parse_nonzero(list: &str, exclude: bool) -> Option<Self> {
        Self::parse_from(list, exclude, 1)
    }

    fn parse_from(list: &str, exclude: bool, minimum: u16) -> Option<Self> {
        PositionGroup::parse_with(list, exclude, |text| {
            explicit_port(text).filter(|n| *n >= minimum).map(u32::from)
        })
        .map(Self)
    }

    pub fn matches(&self, port: Option<u16>) -> bool {
        self.0
            .matches(port.map(|n| PositionRange::single(u32::from(n))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemes_preserve_the_scanners_full_vocabulary_and_non_url_exclusions() {
        let all = SchemeFilter::default();
        for scheme in URL_SCHEMES {
            let one = all.intersect(&scheme.to_ascii_uppercase(), false).unwrap();
            let url = format!("{scheme}://example.test/a?next=https://target.test");
            assert!(one.matches("URL", &url));
            assert!(!one.matches("Path", &url));
            assert!(!all.intersect(scheme, true).unwrap().matches("URL", &url));
            assert!(one.intersect(scheme, true).unwrap().is_empty());
        }
        let none = all.intersect(&URL_SCHEMES.join("、"), true).unwrap();
        assert!(!none.is_empty());
        assert!(!none.matches("URL", "file:///tmp/x.txt"));
        assert!(none.matches("Address", "192.0.2.7:8080"));
        let selected = all
            .intersect("ssh，git+ssh,https", false)
            .unwrap()
            .intersect("ssh、https", true)
            .unwrap();
        assert!(selected.matches("URL", "Git+SSH://host/path"));
        assert!(!selected.matches("URL", "https://host/git+ssh://other"));
        assert!(!selected.matches("URL", "unrecognized://git+ssh://other"));
        for list in [
            "",
            "ftp,",
            ",ssh",
            "http,,https",
            "ssh、x",
            "https://",
            " https",
        ] {
            assert!(all.intersect(list, true).is_none());
        }
    }

    #[test]
    fn port_lists_intersect_without_confusing_zero_and_missing_ports() {
        let list = "00000,65535、443,8000-8100，8098-8180,443";
        let include = PortGroup::parse(list, false).unwrap();
        let exclude = PortGroup::parse(list, true).unwrap();
        assert!(!include.matches(None));
        assert!(exclude.matches(None));
        for n in 0..=u16::MAX {
            let hit = matches!(n, 0 | 443 | 8000..=8180 | 65535);
            assert_eq!(include.matches(Some(n)), hit, "{n}");
            assert_eq!(exclude.matches(Some(n)), !hit, "{n}");
        }
        for list in [
            "",
            "0-",
            "+1",
            "-0",
            "0-65536",
            "22,",
            "22,unknown",
            "10-1",
            "1--2",
            "1.5",
            "０",
            " 80",
        ] {
            assert!(PortGroup::parse(list, true).is_none(), "{list}");
        }
        for list in ["0", "00", "0-65535", "1，0"] {
            assert!(PortGroup::parse_nonzero(list, true).is_none());
        }
        let positive = PortGroup::parse_nonzero("1-65535", false).unwrap();
        assert!(positive.matches(Some(65535)));
        assert!(!positive.matches(Some(0)));
        assert!(!positive.matches(None));
    }
}
