//! Semantic highlight token kinds and structured syntax diagnostics.

/// Semantic token category emitted by the syntax highlighter.
///
/// The numeric `u32` representation is part of the flat `Uint32Array` contract
/// exported to WebAssembly callers (`[start, end, kind, ...]`).
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenKind {
    /// Line or inline comment (`;`, `#`, `//`, and `*` in beancount).
    Comment = 0,
    /// Date (`YYYY-MM-DD`) or zhang timestamp (`YYYY-MM-DD HH:MM[:SS]`).
    Date = 1,
    /// Directive keyword (`open`, `close`, `balance`, `budget-add`, `option`, `pushtag`, ...).
    Directive = 2,
    /// Transaction or posting flag (`*`, `!`, `txn`, `#` in beancount, uppercase letters, ...).
    Flag = 3,
    /// Transaction payee string.
    Payee = 4,
    /// Transaction narration string.
    Narration = 5,
    /// General string literal or bare string argument (options, notes, documents, labels, meta values).
    String = 6,
    /// Top-level account root (`Assets`, `Liabilities`, `Equity`, `Income`, `Expenses`).
    AccountRoot = 7,
    /// Sub-component of an account name after `:`.
    AccountSegment = 8,
    /// Numeric literal (including `,`/`_` separators, decimals, and scientific notation).
    Number = 9,
    /// Arithmetic or annotation operator (`+`, `-`, `*`, `/`, `@`, `@@`, `~`, `#` in compound cost).
    Operator = 10,
    /// Commodity / currency identifier (`CNY`, `USD`, `AAPL`, ...).
    Commodity = 11,
    /// `#tag` token.
    Tag = 12,
    /// `^link` token.
    Link = 13,
    /// Metadata key (bare or quoted) before `:`.
    MetaKey = 14,
    /// Structural punctuation (`{`, `}`, `{{`, `}}`, `:`, `,`, `(`, `)`).
    Punctuation = 15,
}

impl TokenKind {
    /// Ordered list of all token kind names indexed by their numeric `u32` value.
    pub const NAMES: &'static [&'static str] = &[
        "comment",
        "date",
        "directive",
        "flag",
        "payee",
        "narration",
        "string",
        "accountRoot",
        "accountSegment",
        "number",
        "operator",
        "commodity",
        "tag",
        "link",
        "metaKey",
        "punctuation",
    ];

    /// Stable camelCase name for this token kind (matching [`TokenKind::NAMES`]).
    pub const fn as_str(self) -> &'static str {
        Self::NAMES[self as usize]
    }
}

/// A highlighted semantic span expressed in UTF-16 code unit offsets `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    /// Inclusive start offset in UTF-16 code units.
    pub start: u32,
    /// Exclusive end offset in UTF-16 code units.
    pub end: u32,
    /// Semantic token category.
    pub kind: TokenKind,
}

/// Severity of a syntax diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Severity {
    /// Syntax error that prevents the directive or line from parsing.
    Error,
    /// Non-fatal syntax warning.
    Warning,
}

impl Severity {
    /// Lowercase wire name for JSON / JS bindings.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
        }
    }
}

/// A structured syntax diagnostic with UTF-16 document offsets and 1-based line/column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// Inclusive start offset in UTF-16 code units.
    pub start: u32,
    /// Exclusive end offset in UTF-16 code units.
    pub end: u32,
    /// 1-based starting line number.
    pub line: u32,
    /// 1-based starting column in UTF-16 code units.
    pub column: u32,
    /// Diagnostic severity.
    pub severity: Severity,
    /// Human-readable description of the syntax issue.
    pub message: String,
}

/// Combined output of a single-pass document analysis.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Analysis {
    /// Semantic highlight tokens in monotonic document order.
    pub tokens: Vec<Token>,
    /// Syntax diagnostics collected with line/block-level recovery.
    pub diagnostics: Vec<Diagnostic>,
}
