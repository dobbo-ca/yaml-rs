use std::fmt;

/// A position in the input. All fields are 0-based and count characters (not bytes),
/// like PyYAML's `Mark` (`index`, `line`, `column`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mark {
    pub index: usize,
    pub line: usize,
    pub column: usize,
}

/// Which PyYAML stage produced an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Reader,
    Scanner,
    Parser,
    Composer,
    Constructor,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub context: Option<String>,
    pub context_mark: Option<Mark>,
    pub problem: String,
    pub problem_mark: Option<Mark>,
}

/// Internal result type: the error is boxed to keep stack frames of the recursive parser small.
pub(crate) type Res<T> = Result<T, Box<Error>>;

impl Error {
    pub(crate) fn new(
        kind: ErrorKind,
        context: Option<&str>,
        context_mark: Option<Mark>,
        problem: impl Into<String>,
        problem_mark: Option<Mark>,
    ) -> Error {
        Error {
            kind,
            context: context.map(String::from),
            context_mark,
            problem: problem.into(),
            problem_mark,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let at = |m: &Mark| format!("line {}, column {}", m.line + 1, m.column + 1);
        if let Some(c) = &self.context {
            write!(f, "{c}")?;
            if let Some(m) = &self.context_mark {
                write!(f, " ({})", at(m))?;
            }
            write!(f, ": ")?;
        }
        write!(f, "{}", self.problem)?;
        if let Some(m) = &self.problem_mark {
            write!(f, " ({})", at(m))?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}

/// Python-ish `repr` of a char for error messages.
pub(crate) fn repr(c: char) -> String {
    match c {
        '\'' => "\"'\"".into(),
        '\\' => "'\\\\'".into(),
        '\t' => "'\\t'".into(),
        '\n' => "'\\n'".into(),
        '\r' => "'\\r'".into(),
        c if (c as u32) < 0x20 || c as u32 == 0x7f => format!("'\\x{:02x}'", c as u32),
        c => format!("'{c}'"),
    }
}
