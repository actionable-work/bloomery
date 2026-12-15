use crate::{Entry, Findings};
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Deserialize, Default)]
pub struct Config {
    #[serde(deserialize_with = "policy_keys")]
    allow: Vec<String>,
    #[serde(deserialize_with = "policy_keys")]
    deny: Vec<String>,
    exceptions: Vec<String>,
    overrides: HashMap<String, String>,
}

// Use the same key for a configured pair and its spelling in Cargo metadata.
fn policy_keys<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Vec<String>, D::Error> {
    Vec::<String>::deserialize(input)?
        .into_iter()
        .map(|s| match Expression::parse(&s) {
            Some(Expression::Key(key)) => Ok(key),
            _ => Err(serde::de::Error::custom(format!(
                "invalid SPDX policy entry '{s}'"
            ))),
        })
        .collect()
}

#[derive(Debug, PartialEq)]
enum Expression {
    Key(String),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
}

fn identifier(token: &str) -> bool {
    let valid = |s: &str| {
        s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    };
    !matches!(token, "AND" | "OR" | "WITH")
        && token
            .split_once(':')
            .map_or_else(|| valid(token), |(a, b)| valid(a) && valid(b))
}

type Tokens<'a> = std::iter::Peekable<std::str::SplitWhitespace<'a>>;

impl Expression {
    fn parse(s: &str) -> Option<Self> {
        let spaced = s
            .replace('(', " ( ")
            .replace(')', " ) ")
            .replace('/', " OR ");
        let mut tokens = spaced.split_whitespace().peekable();
        let result = Self::or(&mut tokens)?;
        tokens.next().is_none().then_some(result)
    }

    fn or(tokens: &mut Tokens) -> Option<Self> {
        let mut expr = Self::and(tokens)?;
        while tokens.next_if_eq(&"OR").is_some() {
            expr = Self::Or(Box::new(expr), Box::new(Self::and(tokens)?));
        }
        Some(expr)
    }

    fn and(tokens: &mut Tokens) -> Option<Self> {
        let mut expr = Self::term(tokens)?;
        while tokens.next_if_eq(&"AND").is_some() {
            expr = Self::And(Box::new(expr), Box::new(Self::term(tokens)?));
        }
        Some(expr)
    }

    fn term(tokens: &mut Tokens) -> Option<Self> {
        let mut expr = match tokens.next()? {
            "(" => {
                let nested = Self::or(tokens)?;
                tokens.next_if_eq(&")")?;
                nested
            }
            id if identifier(id) => Self::Key(id.into()),
            _ => return None,
        };
        if tokens.next_if_eq(&"WITH").is_some() {
            let Self::Key(id) = &mut expr else {
                return None;
            };
            let exception = tokens.next()?;
            if id.contains(' ') || !identifier(exception) {
                return None;
            }
            id.push_str(" WITH ");
            id.push_str(exception);
        }
        Some(expr)
    }

    fn allowed(&self, config: &Config) -> bool {
        match self {
            Self::And(a, b) => a.allowed(config) && b.allowed(config),
            Self::Or(a, b) => a.allowed(config) || b.allowed(config),
            Self::Key(key) => {
                (config.allow.is_empty() || config.allow.contains(key))
                    && !config.deny.contains(key)
            }
        }
    }
}

impl Config {
    pub fn scan(&self, member: &str, entries: &[Entry], findings: &mut Findings) {
        let mut verdicts = HashMap::new();
        for entry in entries.iter().filter(|e| !e.is_workspace) {
            let exact = format!("{}@{}", entry.name, entry.version);
            let expression = self
                .overrides
                .get(&exact)
                .or_else(|| self.overrides.get(&entry.name))
                .or(entry.license.as_ref());
            let detail = if let Some(s) = expression {
                let verdict = verdicts
                    .entry(s)
                    .or_insert_with(|| Expression::parse(s).map(|e| e.allowed(self)));
                match verdict {
                    None => format!("has malformed SPDX license expression '{s}'"),
                    Some(true) => continue,
                    Some(false)
                        if self.exceptions.contains(&exact)
                            || self.exceptions.contains(&entry.name) =>
                    {
                        continue;
                    }
                    Some(false) => format!("license {s} is incompatible"),
                }
            } else {
                "has no SPDX license expression; configure checks.licenses.overrides".into()
            };
            findings.violations.push(entry.message(member, &detail));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Expression::*;

    fn key(s: &str) -> Box<Expression> {
        Box::new(Key(s.into()))
    }

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-010"))]
    fn precedence_and_parentheses() {
        assert_eq!(
            Expression::parse("MIT OR Apache-2.0 AND BSD-3-Clause"),
            Some(Or(
                key("MIT"),
                Box::new(And(key("Apache-2.0"), key("BSD-3-Clause")))
            ))
        );
        assert_eq!(
            Expression::parse("(MIT OR Apache-2.0) AND BSD-3-Clause"),
            Some(And(
                Box::new(Or(key("MIT"), key("Apache-2.0"))),
                key("BSD-3-Clause")
            ))
        );
    }

    fn allowed(s: &str, allow: &str) -> bool {
        Expression::parse(s).unwrap().allowed(&Config {
            allow: vec![allow.into()],
            ..Config::default()
        })
    }

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-018"))]
    fn legacy_slash() {
        for (s, left, right) in [
            ("MIT/Apache-2.0", "MIT", "Apache-2.0"),
            ("Apache-2.0 / MIT", "Apache-2.0", "MIT"),
            ("BSD-3-Clause/MIT", "BSD-3-Clause", "MIT"),
        ] {
            assert_eq!(Expression::parse(s), Some(Or(key(left), key(right))));
        }
        assert!(allowed("MIT/Apache-2.0", "Apache-2.0"));
        assert!(!allowed("MIT/Apache-2.0", "BSD-3-Clause"));
        assert!(Expression::parse("MIT//Apache-2.0").is_none());
    }

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-010"))]
    fn allow_deny_and_with() {
        assert!(allowed("MIT OR Apache-2.0", "Apache-2.0"));
        assert!(!allowed("MIT AND Apache-2.0", "MIT"));
        let pair = "GPL-2.0-only WITH Classpath-exception-2.0";
        assert!(allowed(pair, pair));
        assert!(!Expression::parse("MIT").unwrap().allowed(&Config {
            deny: vec!["MIT".into()],
            ..Config::default()
        }));
        assert!(!allowed("MIT OR Apache-2.0", "BSD-3-Clause"));
        for bad in [
            "",
            "MIT OR",
            "MIT WITH",
            "MIT AND (Apache-2.0",
            "MIT WITH OR",
        ] {
            assert!(Expression::parse(bad).is_none());
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-010"))]
    fn configured_keys_use_the_same_spacing_as_metadata() {
        let config: Config = serde_json::from_str(
            r#"{
            "allow": [], "deny": ["(MIT)", "Apache-2.0  WITH   LLVM-exception"],
            "overrides": {}, "exceptions": []
        }"#,
        )
        .unwrap();
        assert!(
            !Expression::parse("MIT OR Apache-2.0 WITH LLVM-exception")
                .unwrap()
                .allowed(&config)
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-011"))]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-012"))]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-015"))]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-019"))]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-013"))]
    fn external_metadata_overrides_and_exceptions() {
        let entry = |name: &str, license: Option<&str>, is_workspace| Entry {
            name: name.into(),
            version: "2.0.0".into(),
            license: license.map(str::to_owned),
            path_text: format!("app (1.0.0) -> {name} (2.0.0)"),
            is_workspace,
            ..Entry::default()
        };
        let entries = [
            entry("middle", Some("MIT"), false),
            entry("leaf", Some("GPL-3.0-only"), false),
            entry("unlicensed", None, false),
            entry("workspace-unlicensed", None, true),
            entry("workspace-gpl", Some("GPL-3.0-only"), true),
        ];
        let scan = |config: &Config| {
            let mut f = Findings::default();
            config.scan("app-1.0.0", &entries, &mut f);
            f.violations
        };
        let mut config = Config {
            allow: vec!["MIT".into()],
            exceptions: vec!["leaf".into()],
            overrides: HashMap::from([("unlicensed".into(), "MIT OR Apache-2.0".into())]),
            ..Config::default()
        };
        assert!(scan(&config).is_empty());
        config.exceptions.clear();
        config.overrides = HashMap::from([("leaf@2.0.0".into(), "MIT".into())]);
        assert_eq!(
            scan(&config),
            [
                "app-1.0.0 policy finding: unlicensed-2.0.0 has no SPDX license expression; configure checks.licenses.overrides\n  path: app (1.0.0) -> unlicensed (2.0.0)"
            ]
        );
        config.exceptions.push("unlicensed@2.0.0".into());
        assert_eq!(scan(&config).len(), 1);
        config
            .overrides
            .insert("unlicensed".into(), "MIT OR".into());
        assert!(scan(&config)[0].contains("has malformed SPDX license expression 'MIT OR'"));
        config.overrides.clear();
        assert!(scan(&config)[0].contains("license GPL-3.0-only is incompatible"));
    }
}
