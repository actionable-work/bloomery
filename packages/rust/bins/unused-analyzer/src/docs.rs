//! Recognize crate roots in documentation without interpreting names as patterns.
use std::collections::BTreeSet;
use std::path::Path;
use std::{fs, io};

pub(super) fn scan(names: &str, used: &mut BTreeSet<String>) -> io::Result<()> {
    let mut pending: Vec<_> = names
        .split_whitespace()
        .filter(|name| !used.contains(*name))
        .collect();
    visit(Path::new("."), &mut pending)?;
    for name in names.split_whitespace() {
        if !pending.contains(&name) && used.insert(name.to_owned()) {
            println!("Documentation tests reference {name}.");
        }
    }
    Ok(())
}

fn visit(dir: &Path, pending: &mut Vec<&str>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        if pending.is_empty() {
            break;
        }
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            if !matches!(
                entry.file_name().to_str(),
                Some("_deps" | "_deps_bs" | "_unused")
            ) {
                visit(&path, pending)?;
            }
        } else if kind.is_file() {
            let markdown = match path.extension().and_then(|ext| ext.to_str()) {
                Some("md") => true,
                Some("rs") => false,
                _ => continue,
            };
            let bytes = fs::read(path)?;
            collect(&String::from_utf8_lossy(&bytes), markdown, pending);
        }
    }
    Ok(())
}

fn collect(text: &str, markdown: bool, pending: &mut Vec<&str>) {
    for line in text.lines() {
        let line = line.trim_start();
        if markdown {
            pending.retain(|name| !references(line, name));
        } else if let Some(doc) = line
            .strip_prefix("///")
            .filter(|rest| !rest.starts_with('/'))
            .or_else(|| line.strip_prefix("//!"))
        {
            pending.retain(|name| !references(doc.trim_start(), name));
        }
    }
}

fn identifier(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

fn references(line: &str, name: &str) -> bool {
    line.match_indices(name).any(|(at, _)| {
        let before = &line[..at];
        let after = &line[at + name.len()..];
        let prefix = before.strip_suffix("::").unwrap_or(before);
        if after.starts_with("::") && !prefix.ends_with(|c| identifier(c) || matches!(c, '.' | ':'))
        {
            return true;
        }
        if after.starts_with(identifier) || !prefix.ends_with(char::is_whitespace) {
            return false;
        }
        let import = prefix
            .trim_start_matches(['#', ' ', '\t'])
            .split_whitespace()
            .collect::<Vec<_>>();
        matches!(
            import.as_slice(),
            ["use"] | ["pub", "use"] | [.., "extern", "crate"]
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-UNUSED-012"))]
    fn doctest_only_uses_include_hidden_imports_and_markdown() {
        let mut names = vec!["hidden", "alias", "path", "markdown", "ordinary"];
        collect(
            "/// # pub use ::hidden as _;\n//! extern crate alias;\n /// ::path::go();\n// ordinary::go();\nordinary::go();",
            false,
            &mut names,
        );
        assert_eq!(names, ["markdown", "ordinary"]);
        collect("use markdown;", true, &mut names);
        assert_eq!(names, ["ordinary"]);
    }

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-UNUSED-012"))]
    fn roots_are_literal_and_complete() {
        assert!(references("a+b::run()", "a+b"));
        assert!(references("use a[b;", "a[b"));
        assert!(!references("aab::run()", "a+b"));
        for line in [
            "xdep::go()",
            "λdep::go()",
            "other::dep::go()",
            "x.dep::go()",
            "use dep_extra;",
            "extern crate dependency;",
        ] {
            assert!(!references(line, "dep"), "{line}");
        }
    }
}
