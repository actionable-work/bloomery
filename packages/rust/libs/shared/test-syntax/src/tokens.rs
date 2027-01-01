//! Per-file token identities for exact duplicate matching across Rust files.
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

/// Lexical identity for CLI scoring without per-token coordinates.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub enum CompactToken {
    #[serde(rename = "i")]
    Ident(Arc<str>),
    #[serde(rename = "l")]
    Literal(Arc<str>),
    #[serde(rename = "p")]
    Punct { ch: char, joint: bool },
    #[serde(rename = "d")]
    Delimiter(char),
}

/// The order of first use determines the file-local symbols. The map
/// is transient, only the vocabulary and body indices cross commands.
#[derive(Default)]
pub struct Vocabulary {
    symbols: HashMap<CompactToken, u32>,
    words: Vec<CompactToken>,
}

impl Vocabulary {
    pub fn intern(&mut self, token: &CompactToken) -> u32 {
        if let Some(&id) = self.symbols.get(token) {
            return id;
        }
        let id = self.words.len() as u32;
        self.words.push(token.clone());
        self.symbols.insert(token.clone(), id);
        id
    }

    pub fn into_words(self) -> Vec<CompactToken> {
        self.words
    }
}

/// Assign one comparison ID to each exact spelling in the current report.
#[derive(Default)]
pub struct ReportTokens(HashMap<CompactToken, u32>);

impl ReportTokens {
    pub fn translation(&mut self, words: Vec<CompactToken>) -> Vec<u32> {
        words
            .into_iter()
            .map(|word| {
                let next = self.0.len() as u32;
                *self.0.entry(word).or_insert(next)
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HealthToken {
    pub kind: String,
    pub text: String,
    pub start_line: usize,
    pub start_column: usize,
    pub end_line: usize,
    pub end_column: usize,
}

#[derive(Clone, Copy)]
pub struct SourceRange {
    pub start: (usize, usize),
    pub end: (usize, usize),
}

impl SourceRange {
    pub fn contains(&self, position: (usize, usize)) -> bool {
        position >= self.start && position <= self.end
    }
}

// Keep selection and deduplication identical for both projections. Only
// callers requesting detailed tokens pay to expand each spelling and span.
pub trait TokenProjection: Clone + Send + Sync + 'static {
    type Key<'a>: Eq + std::hash::Hash;
    fn project(located: &LocatedToken, words: &mut Vocabulary) -> Self;
    fn translate(_body: &mut [Self], _ids: &[u32]) {}
    fn key(&self) -> Self::Key<'_>;

    fn ids<'a>(body: &'a [Self], tokens: &mut HashMap<Self::Key<'a>, u32>) -> Cow<'a, [u32]> {
        body.iter()
            .map(|token| {
                let next = tokens.len() as u32;
                *tokens.entry(token.key()).or_insert(next)
            })
            .collect::<Vec<_>>()
            .into()
    }
}

impl TokenProjection for u32 {
    type Key<'a> = u32;

    fn project(located: &LocatedToken, words: &mut Vocabulary) -> Self {
        words.intern(&located.token)
    }

    fn translate(body: &mut [Self], ids: &[u32]) {
        for word in body {
            *word = ids[*word as usize];
        }
    }

    fn key(&self) -> u32 {
        *self
    }

    fn ids<'a>(body: &'a [Self], _: &mut HashMap<u32, u32>) -> Cow<'a, [u32]> {
        Cow::Borrowed(body)
    }
}

impl TokenProjection for CompactToken {
    type Key<'a> = &'a Self;
    fn project(located: &LocatedToken, _: &mut Vocabulary) -> Self {
        located.token.clone()
    }

    fn key(&self) -> &Self {
        self
    }
}

impl TokenProjection for HealthToken {
    type Key<'a> = (&'a str, &'a str);
    fn project(located: &LocatedToken, _: &mut Vocabulary) -> Self {
        let (kind, text) = match &located.token {
            CompactToken::Ident(text) => ("ident".to_owned(), text.to_string()),
            CompactToken::Literal(text) => ("literal".to_owned(), text.to_string()),
            CompactToken::Punct { ch, joint } => {
                let kind = if *joint { "punct:Joint" } else { "punct:Alone" };
                (kind.to_owned(), ch.to_string())
            }
            CompactToken::Delimiter(ch) => delimiter_spelling(*ch),
        };
        let SourceRange { start, end } = located.range;
        Self {
            kind,
            text,
            start_line: start.0,
            start_column: start.1,
            end_line: end.0,
            end_column: end.1,
        }
    }

    fn key(&self) -> (&str, &str) {
        (&self.kind, &self.text)
    }
}

fn delimiter_spelling(ch: char) -> (String, String) {
    let (side, shape) = match ch {
        '(' => ("open", "paren"),
        ')' => ("close", "paren"),
        '[' => ("open", "bracket"),
        ']' => ("close", "bracket"),
        '{' => ("open", "brace"),
        '}' => ("close", "brace"),
        _ => unreachable!("only group delimiters have a spelling"),
    };
    (format!("{side}:{shape}"), format!("{shape}:{side}"))
}

pub struct LocatedToken {
    pub token: CompactToken,
    pub range: SourceRange,
}

impl LocatedToken {
    pub fn within(&self, range: SourceRange) -> bool {
        range.contains(self.range.start) && range.contains(self.range.end)
    }
}
