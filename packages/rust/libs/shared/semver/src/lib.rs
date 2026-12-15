//! Cargo selectors used by RustSec. Build metadata does not affect precedence.
use std::cmp::Ordering;

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Identifier {
    // Numeric identifiers sort by digit count then lexicographically.
    Number(usize, String),
    Text(String),
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Release {
    Pre(Vec<Identifier>),
    Stable,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    core: Vec<u64>,
    release: Release,
}

fn valid_part(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn identifier(s: &str) -> Option<Identifier> {
    if !valid_part(s) {
        return None;
    }
    if s.bytes().all(|b| b.is_ascii_digit()) {
        return (s == "0" || !s.starts_with('0')).then(|| Identifier::Number(s.len(), s.into()));
    }
    Some(Identifier::Text(s.into()))
}

fn number(s: &str) -> Option<u64> {
    if s.starts_with('0') && s.len() > 1 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn wildcard(s: &str) -> bool {
    matches!(s, "*" | "x" | "X")
}

impl Version {
    pub fn locked(s: &str) -> Result<Self, String> {
        Self::partial(s)
            .filter(|(v, _)| v.core.len() == 3)
            .map(|(v, _)| v)
            .ok_or_else(|| format!("unsupported Cargo version '{s}' in dependency lock graph"))
    }

    fn partial(s: &str) -> Option<(Self, bool)> {
        let (s, build) = s.split_once('+').map_or((s, None), |(v, b)| (v, Some(b)));
        if build.is_some_and(|b| !b.split('.').all(valid_part)) {
            return None;
        }
        let (s, release) = match s.split_once('-') {
            Some((v, pre)) => (
                v,
                Release::Pre(pre.split('.').map(identifier).collect::<Option<_>>()?),
            ),
            None => (s, Release::Stable),
        };
        let parts: Vec<_> = s.split('.').collect();
        if parts.len() > 3 {
            return None;
        }
        let core: Vec<_> = parts
            .iter()
            .take_while(|p| !wildcard(p))
            .map(|p| number(p))
            .collect::<Option<_>>()?;
        if core.is_empty() || !parts[core.len()..].iter().all(|s| wildcard(s)) {
            return None;
        }
        if core.len() < 3 && (release != Release::Stable || build.is_some()) {
            return None;
        }
        let has_wildcard = core.len() < parts.len();
        Some((Self { core, release }, has_wildcard))
    }
}

#[derive(Debug)]
struct Comparator {
    op: &'static str,
    bound: Version,
}

impl Comparator {
    fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        let prefix = [">=", "<=", ">", "<", "=", "~", "^"]
            .into_iter()
            .find(|op| raw.starts_with(op));
        let (bound, wild) = Version::partial(raw[prefix.unwrap_or("").len()..].trim_start())?;
        Some(Self {
            op: prefix.unwrap_or(if wild { "=" } else { "^" }),
            bound,
        })
    }

    fn matches(&self, v: &Version) -> bool {
        let b = &self.bound;
        let core = &b.core[..];
        let order = v.core[..core.len()].cmp(core).then_with(|| {
            if core.len() == 3 {
                v.release.cmp(&b.release)
            } else {
                Ordering::Equal
            }
        });
        let exact = order.is_eq() && v.release == b.release;
        match self.op {
            "=" => exact,
            ">" => order.is_gt(),
            "<" => order.is_lt(),
            ">=" => exact || order.is_gt(),
            "<=" => exact || order.is_lt(),
            "~" => {
                let n = core.len().min(2);
                v.core[..n] == core[..n] && !order.is_lt()
            }
            "^" => {
                // The first nonzero component and all preceding zeros are fixed.
                let n = core
                    .iter()
                    .position(|&x| x != 0)
                    .map_or(core.len(), |i| i + 1);
                v.core[..n] == core[..n] && !order.is_lt()
            }
            _ => unreachable!(),
        }
    }
}

#[derive(Debug)]
pub struct Range(Vec<Comparator>);

impl Range {
    pub fn parse(s: &str) -> Option<Self> {
        if wildcard(s.trim()) {
            return Some(Self(vec![]));
        }
        Some(Self(
            s.split(',').map(Comparator::parse).collect::<Option<_>>()?,
        ))
    }

    pub fn matches(&self, v: &Version) -> bool {
        self.0.iter().all(|c| c.matches(v))
            && (v.release == Release::Stable
                || self
                    .0
                    .iter()
                    .any(|c| c.bound.core == v.core && c.bound.release != Release::Stable))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-004"))]
    fn cargo_ranges() {
        for (version, selector, expected) in [
            ("1.4.0", "^1.2.3", true),
            ("2.0.0", "^1.2.3", false),
            ("0.3.0", "^0.2.3", false),
            ("0.9.0", "0.*", true),
            ("1.2.4", ">= 1.2.3, < 1.3.0", true),
            ("1.2.3-alpha.1", ">= 1.2.3", false),
            ("1.2.4-alpha.1", ">= 1.2.3", false),
            ("1.2.3-beta.1", ">= 1.2.3-alpha.1, < 1.2.3", true),
            ("1.2.8", ">= 1.2", true),
            ("1.2.8", "> 1.2", false),
            ("1.2.3-alpha.1", "^1.2.3-beta.1", false),
            ("1.2.3-beta.2", "^1.2.3-beta.1", true),
            ("1.2.3-beta.10", "~1.2.3-beta.2", true),
            ("1.2.3+foo", "=1.2.3+bar", true),
            ("1.2.3-alpha", "*", false),
            ("0.0.4", "0.0.3", false),
            ("1.3.0", "~1.2", false),
        ] {
            assert_eq!(
                Range::parse(selector)
                    .unwrap()
                    .matches(&Version::locked(version).unwrap()),
                expected,
                "{version} {selector}"
            );
        }
        for bad in ["1.2.3.*", "1.2.3+a..b", "1 2.0.0", "01.2.3", "1.2.3-01"] {
            assert!(Range::parse(bad).is_none(), "{bad}");
            assert!(Version::locked(bad).is_err(), "{bad}");
        }
    }
}
