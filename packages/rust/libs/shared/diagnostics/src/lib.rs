use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourceLocation {
    pub path: PathBuf,
    pub line: Option<usize>,
    pub column: Option<usize>,
    pub end_line: Option<usize>,
    pub end_column: Option<usize>,
}

impl SourceLocation {
    pub fn new(path: impl Into<PathBuf>, line: Option<usize>) -> Self {
        Self {
            path: path.into(),
            line,
            column: None,
            end_line: None,
            end_column: None,
        }
    }

    pub fn display_path(&self, root: &Path) -> PathBuf {
        self.path
            .strip_prefix(root)
            .map(Path::to_path_buf)
            .unwrap_or_else(|_| self.path.clone())
    }

    /// [`Self::display_path`] with `/` separators on every platform.
    pub fn display_slash_path(&self, root: &Path) -> String {
        self.display_path(root)
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
    pub location: Option<Box<SourceLocation>>,
    pub notes: Vec<String>,
}

impl Diagnostic {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            location: None,
            notes: Vec::new(),
        }
    }

    pub fn at(mut self, path: impl Into<PathBuf>, line: Option<usize>) -> Self {
        self.location = Some(Box::new(SourceLocation::new(path, line)));
        self
    }

    pub fn note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }

    pub fn at_location(mut self, location: SourceLocation) -> Self {
        self.location = Some(Box::new(location));
        self
    }
}

pub fn sort_diagnostics(diagnostics: &mut [Diagnostic]) {
    diagnostics.sort_by(|left, right| {
        left.location
            .cmp(&right.location)
            .then_with(|| left.code.cmp(&right.code))
            .then_with(|| left.message.cmp(&right.message))
            .then_with(|| left.notes.cmp(&right.notes))
    });
}

pub fn render_diagnostics(root: &Path, diagnostics: &[Diagnostic]) -> String {
    let mut output = String::new();
    for diagnostic in diagnostics {
        output.push_str(&format!(
            "ERROR [{}]:\n  {}\n",
            diagnostic.code, diagnostic.message
        ));
        if let Some(location) = &diagnostic.location {
            let path = location.display_path(root);
            let line = location.line.unwrap_or(1);
            let column = location
                .column
                .map(|value| format!(":{value}"))
                .unwrap_or_default();
            output.push_str(&format!("  --> {}:{}{}\n", path.display(), line, column));
        }
        for note in &diagnostic.notes {
            output.push_str(&format!("  = note: {note}\n"));
        }
        output.push('\n');
    }
    output.push_str(&format!(
        "FAIL: {} error{} detected.\n",
        diagnostics.len(),
        if diagnostics.len() == 1 { "" } else { "s" }
    ));
    output
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INTERFACE-OUTPUT-023"))]
    fn diagnostic_order_breaks_ties_by_code_message_and_notes() {
        let diagnostic = |line, code, message, note| {
            Diagnostic::new(code, message)
                .at("/repo/src/lib.rs", Some(line))
                .note(note)
        };
        let expected = [
            diagnostic(1, "B", "b", "b"),
            diagnostic(2, "A", "a", "a"),
            diagnostic(2, "A", "a", "b"),
            diagnostic(2, "A", "b", "a"),
            diagnostic(2, "B", "a", "a"),
        ];
        let mut actual = expected.clone();
        actual.reverse();
        sort_diagnostics(&mut actual);
        assert_eq!(actual, expected);
        assert!(render_diagnostics(Path::new("/repo"), &actual).contains("--> src/lib.rs:1"));
    }
}
