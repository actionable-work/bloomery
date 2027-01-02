//! Requirement records and canonical EARS statements.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct MarkdownFrontmatter {
    pub id: String,
    pub name: String,
    pub tagline: String,
    pub description: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RequirementGroupFile {
    pub schema_version: Option<toml::Spanned<i64>>,
    pub group: String,
    pub requirements: Vec<RequirementEntry>,
}

pub const CURRENT_REQUIREMENT_SCHEMA_VERSION: i64 = 1;

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RequirementEntry {
    pub id: String,
    pub title: String,
    pub manual: bool,
    #[serde(default)]
    pub planned: bool,
    pub design: Option<String>,
    pub ears: EarsStatement,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum EarsStatement {
    Ubiquitous {
        system: String,
        action: String,
    },
    Event {
        trigger: String,
        system: String,
        action: String,
    },
    State {
        state: String,
        system: String,
        action: String,
    },
    UnwantedBehavior {
        trigger: String,
        system: String,
        action: String,
    },
    Optional {
        feature: String,
        system: String,
        action: String,
    },
    Complex {
        state: String,
        trigger: String,
        system: String,
        action: String,
    },
}

impl EarsStatement {
    pub fn to_statement(&self) -> String {
        match self {
            Self::Ubiquitous { system, action } => format!("The {system} shall {action}."),
            Self::Event {
                trigger,
                system,
                action,
            } => format!("When {trigger}, the {system} shall {action}."),
            Self::State {
                state,
                system,
                action,
            } => format!("While {state}, the {system} shall {action}."),
            Self::UnwantedBehavior {
                trigger,
                system,
                action,
            } => format!("If {trigger}, then the {system} shall {action}."),
            Self::Optional {
                feature,
                system,
                action,
            } => format!("Where {feature}, the {system} shall {action}."),
            Self::Complex {
                state,
                trigger,
                system,
                action,
            } => format!("While {state}, when {trigger}, the {system} shall {action}."),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignReference {
    pub path: PathBuf,
    pub display: String,
    pub anchor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement {
    pub entry: RequirementEntry,
    pub group: String,
    pub path: PathBuf,
    pub line: usize,
    pub design: DesignReference,
}

impl Requirement {
    /// Design reference as displayed to readers: `path` or `path#anchor`.
    pub fn design_ref(&self) -> String {
        match &self.design.anchor {
            Some(anchor) => format!("{}#{anchor}", self.design.display),
            None => self.design.display.clone(),
        }
    }
}

/// Catalogue ordering key for a requirement: area, feature, group, then the
/// identifier's [`requirement_sequence`].
pub fn catalogue_order<'a>(
    area: &'a str,
    feature: &'a str,
    group: &'a str,
    id: &str,
) -> (&'a str, &'a str, &'a str, u32) {
    (area, feature, group, requirement_sequence(id))
}

/// Numeric sequence suffix of a requirement identifier, or `0` when absent.
pub fn requirement_sequence(id: &str) -> u32 {
    id.rsplit('-')
        .next()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequirementGroup {
    pub group: String,
    pub path: PathBuf,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feature {
    pub id: String,
    pub path: PathBuf,
    pub frontmatter: MarkdownFrontmatter,
    pub groups: Vec<RequirementGroup>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Area {
    pub id: String,
    pub path: PathBuf,
    pub frontmatter: MarkdownFrontmatter,
    pub features: Vec<Feature>,
}

#[cfg(test)]
mod tests {
    use super::EarsStatement;

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-REQUIREMENTS-FORMAT-005"))]
    fn renders_all_ears_forms() {
        let cases = [
            (
                EarsStatement::Ubiquitous {
                    system: "system".into(),
                    action: "act".into(),
                },
                "The system shall act.",
            ),
            (
                EarsStatement::Event {
                    trigger: "event".into(),
                    system: "system".into(),
                    action: "act".into(),
                },
                "When event, the system shall act.",
            ),
            (
                EarsStatement::State {
                    state: "state".into(),
                    system: "system".into(),
                    action: "act".into(),
                },
                "While state, the system shall act.",
            ),
            (
                EarsStatement::UnwantedBehavior {
                    trigger: "failure".into(),
                    system: "system".into(),
                    action: "recover".into(),
                },
                "If failure, then the system shall recover.",
            ),
            (
                EarsStatement::Optional {
                    feature: "feature".into(),
                    system: "system".into(),
                    action: "act".into(),
                },
                "Where feature, the system shall act.",
            ),
            (
                EarsStatement::Complex {
                    state: "state".into(),
                    trigger: "event".into(),
                    system: "system".into(),
                    action: "act".into(),
                },
                "While state, when event, the system shall act.",
            ),
        ];
        for (ears, expected) in cases {
            assert_eq!(ears.to_statement(), expected);
        }
    }
}
