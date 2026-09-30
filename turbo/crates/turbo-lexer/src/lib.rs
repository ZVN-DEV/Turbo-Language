//! Turbo lexer — the first stage of the compiler pipeline.
//!
//! Built on the [`logos`] crate, this crate turns a `.tb` source string into
//! a stream of [`Spanned<Token>`]s that the parser consumes. The lexer is
//! whitespace-insensitive (newlines/semicolons are emitted as tokens and the
//! parser filters them) and supports doc comments (`///`), block comments
//! (`/* */`), single- and triple-quoted strings, integer/float literals
//! (with `_` separators), identifiers, keywords, and the full operator set.
//!
//! # Pipeline position
//!
//! `lexer` → parser → sema → codegen
//!
//! # Public entry points
//!
//! * [`tokenize`] — convert a source string into `(Vec<Spanned<Token>>, Vec<Span>)`
//!   where the second vector contains spans of unrecognized characters
//!   (lexer errors).
//! * [`Token`] — the token enum.
//! * [`Spanned`] — wraps any token with its byte-range span.
//!
//! # Example
//!
//! ```
//! let (tokens, errors) = turbo_lexer::tokenize("fn main() { 42 }");
//! assert!(errors.is_empty());
//! assert!(!tokens.is_empty());
//! ```

use logos::Logos;
use std::fmt;

/// A span in source code: byte offset range [start, end)
pub type Span = std::ops::Range<usize>;

/// A token with its span in the source
#[derive(Debug, Clone, PartialEq)]
pub struct Spanned<T> {
    pub value: T,
    pub span: Span,
}

impl<T> Spanned<T> {
    pub fn new(value: T, span: Span) -> Self {
        Self { value, span }
    }
}

#[derive(Logos, Debug, Clone, PartialEq, Eq, Hash)]
#[logos(skip r"[ \t\r]+")]
pub enum Token {
    // --- Keywords ---
    #[token("fn")]
    Fn,
    #[token("function")]
    Function,
    #[token("let")]
    Let,
    #[token("mut")]
    Mut,
    #[token("const")]
    Const,
    #[token("if")]
    If,
    #[token("else")]
    Else,
    #[token("while")]
    While,
    #[token("for")]
    For,
    #[token("in")]
    In,
    #[token("of")]
    Of,
    #[token("export")]
    Export,
    #[token("return")]
    Return,
    #[token("true")]
    True,
    #[token("false")]
    False,
    #[token("match")]
    Match,
    #[token("struct")]
    Struct,
    #[token("type")]
    TypeKw,
    #[token("impl")]
    Impl,
    #[token("trait")]
    Trait,
    #[token("pub")]
    Pub,
    #[token("import")]
    Import,
    #[token("from")]
    From,
    #[token("async")]
    Async,
    #[token("await")]
    Await,
    #[token("spawn")]
    Spawn,
    #[token("defer")]
    Defer,
    #[token("none")]
    None,
    #[token("some")]
    Some,
    #[token("ok")]
    Ok,
    #[token("err")]
    Err,
    #[token("break")]
    Break,
    #[token("continue")]
    Continue,
    #[token("extern")]
    Extern,
    #[token("as")]
    As,
    #[token("null")]
    Null,

    // --- Literals ---
    #[regex(r"[0-9][0-9_]*\.[0-9][0-9_]*", |lex| Some(lex.slice().replace('_', "")))]
    Float(std::string::String),

    #[regex(r"[0-9][0-9_]*", |lex| lex.slice().replace('_', "").parse::<i64>().ok(), priority = 2)]
    Int(i64),

    #[token(r#"""""#, lex_triple_quote_string, priority = 10)]
    #[token("\"", lex_string, priority = 5)]
    #[token("`", lex_template_string, priority = 5)]
    #[token("r\"", lex_raw_string, priority = 6)]
    String(std::string::String),

    // --- Identifiers ---
    #[regex(r"[a-zA-Z_][a-zA-Z0-9_]*", |lex| lex.slice().to_string(), priority = 1)]
    Ident(std::string::String),

    // --- Operators (multi-char first for priority) ---
    #[token("==")]
    EqEq,
    #[token("===", priority = 4)]
    StrictEq,
    #[token("!=")]
    NotEq,
    #[token("!==", priority = 4)]
    StrictNotEq,
    #[token("<=")]
    LessEq,
    #[token(">=")]
    GreaterEq,
    #[token("&&")]
    And,
    #[token("||")]
    Or,
    #[token("->")]
    Arrow,
    #[token("=>")]
    FatArrow,
    #[token("|>")]
    Pipe,
    #[token("..")]
    DotDot,
    #[token("?.")]
    QuestionDot,
    #[token("??")]
    QuestionQuestion,
    #[token("+=")]
    PlusEq,
    #[token("-=")]
    MinusEq,
    #[token("*=")]
    StarEq,
    #[token("/=")]
    SlashEq,
    #[token("++", priority = 4)]
    PlusPlus,
    #[token("--", priority = 4)]
    MinusMinus,

    // --- Single pipe (for closures) ---
    #[token("|")]
    Bar,

    // --- Single-char operators ---
    #[token("+")]
    Plus,
    #[token("-")]
    Minus,
    #[token("*")]
    Star,
    #[token("/")]
    Slash,
    #[token("%")]
    Percent,
    #[token("=")]
    Eq,
    #[token("<")]
    Less,
    #[token(">")]
    Greater,
    #[token("!")]
    Bang,
    #[token("?")]
    Question,
    #[token(".")]
    Dot,

    // --- Delimiters ---
    #[token("(")]
    LParen,
    #[token(")")]
    RParen,
    #[token("{")]
    LBrace,
    #[token("}")]
    RBrace,
    #[token("[")]
    LBracket,
    #[token("]")]
    RBracket,

    // --- Punctuation ---
    #[token(",")]
    Comma,
    #[token(":")]
    Colon,
    #[token(";")]
    Semi,
    #[token("@")]
    At,

    // --- Comments & whitespace ---
    /// A `///` doc comment. The payload is the text after `///` (trimmed).
    #[regex(r"///[^\n]*", lex_doc_comment)]
    DocComment(String),

    #[regex(r"//[^\n]*", logos::skip)]
    LineComment,

    #[token("/*", lex_block_comment)]
    BlockComment,

    #[token("\n")]
    Newline,
}

fn lex_doc_comment(lex: &mut logos::Lexer<Token>) -> String {
    let slice = lex.slice();
    // Strip the leading `///` and trim leading whitespace from the content
    slice
        .strip_prefix("///")
        .unwrap_or("")
        .trim_start()
        .to_string()
}

fn lex_block_comment(lex: &mut logos::Lexer<Token>) -> logos::FilterResult<(), ()> {
    let remainder = lex.remainder();
    let mut depth: u32 = 1;
    let mut chars = remainder.char_indices();
    while let Some((_i, c)) = chars.next() {
        match c {
            '/' => {
                if let Some((_, '*')) = chars.clone().next() {
                    chars.next();
                    depth += 1;
                }
            }
            '*' => {
                if let Some((j, '/')) = chars.clone().next() {
                    chars.next();
                    depth -= 1;
                    if depth == 0 {
                        lex.bump(j + 1);
                        return logos::FilterResult::Skip;
                    }
                }
            }
            _ => {}
        }
    }
    // Unclosed comment - bump to end
    lex.bump(remainder.len());
    logos::FilterResult::Skip
}

fn lex_triple_quote_string(lex: &mut logos::Lexer<Token>) -> Option<std::string::String> {
    let remainder = lex.remainder();
    // Find closing """
    if let Some(end_idx) = remainder.find(r#"""""#) {
        let content = &remainder[..end_idx];
        lex.bump(end_idx + 3); // skip content + closing """

        // Strip leading newline if present (the newline right after opening """)
        let content = if let Some(stripped) = content.strip_prefix('\n') {
            stripped
        } else if let Some(stripped) = content.strip_prefix("\r\n") {
            stripped
        } else {
            content
        };

        // Strip trailing whitespace-only line + newline before closing """
        let content = content.trim_end();

        // Find the minimum indentation (non-empty lines only)
        let min_indent = content
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| line.len() - line.trim_start().len())
            .min()
            .unwrap_or(0);

        // Strip common leading whitespace
        let dedented: std::string::String = content
            .lines()
            .map(|line| {
                if line.trim().is_empty() {
                    ""
                } else if line.len() >= min_indent {
                    &line[min_indent..]
                } else {
                    line
                }
            })
            .collect::<Vec<_>>()
            .join("\n");

        Some(dedented)
    } else {
        // Unclosed triple-quote string — consume to end
        lex.bump(remainder.len());
        Some(remainder.to_string())
    }
}

/// Lex a raw string `r"..."`. The opening `r"` has already been consumed by
/// logos, so [`lex.remainder`](logos::Lexer::remainder) starts at the content.
///
/// Raw strings are taken **verbatim**: there is no escape processing at all, so
/// a backslash is just a backslash (`r"C:\new\path"` is the literal 11
/// characters `C:\new\path`, not a newline + tab). Because nothing is escaped,
/// a raw string ends at the very first `"` and therefore cannot itself contain
/// a `"` — that is the standard simple-form trade-off.
///
/// To flow through the shared [`Token::String`] pipeline without any sema or
/// codegen changes, literal `{`/`}` are re-encoded as `\{`/`\}` here so the
/// parser treats them as literal braces rather than `{expr}` interpolation
/// markers (the parser's `unescape_braces` pass collapses them back). No other
/// character is touched, which is the whole point of a raw string.
fn lex_raw_string(lex: &mut logos::Lexer<Token>) -> Option<std::string::String> {
    let remainder = lex.remainder();
    let content = if let Some(end_idx) = remainder.find('"') {
        lex.bump(end_idx + 1); // skip content + closing "
        &remainder[..end_idx]
    } else {
        // Unterminated raw string — consume to end of input.
        lex.bump(remainder.len());
        remainder
    };

    let mut result = std::string::String::with_capacity(content.len());
    for c in content.chars() {
        if c == '{' || c == '}' {
            result.push('\\');
        }
        result.push(c);
    }
    Some(result)
}

/// Lex a TypeScript-style template string delimited by backticks.
///
/// The parser's interpolation splitter understands `${...}` markers, so this
/// lexer keeps the marker spelling intact and only consumes through the
/// matching backtick while respecting nested quoted strings inside templates.
fn lex_template_string(lex: &mut logos::Lexer<Token>) -> Option<std::string::String> {
    let remainder = lex.remainder();
    let mut brace_depth: u32 = 0;
    let mut in_inner_string: Option<char> = None;
    let mut escape_next = false;
    let mut skip_open_after_dollar = false;
    let mut end_offset: Option<usize> = None;

    for (i, c) in remainder.char_indices() {
        if skip_open_after_dollar && c == '{' {
            skip_open_after_dollar = false;
            continue;
        }
        skip_open_after_dollar = false;
        if escape_next {
            escape_next = false;
            continue;
        }
        if c == '\\' {
            escape_next = true;
            continue;
        }

        if let Some(quote) = in_inner_string {
            if c == quote {
                in_inner_string = None;
            }
            continue;
        }

        if brace_depth == 0 {
            if c == '`' {
                end_offset = Some(i);
                break;
            }
            if c == '$' && remainder[i + c.len_utf8()..].starts_with('{') {
                brace_depth += 1;
                skip_open_after_dollar = true;
            }
        } else {
            match c {
                '"' | '\'' | '`' => in_inner_string = Some(c),
                '{' => brace_depth += 1,
                '}' => brace_depth = brace_depth.saturating_sub(1),
                _ => {}
            }
        }
    }

    if let Some(end) = end_offset {
        let content = &remainder[..end];
        lex.bump(end + 1);
        Some(content.to_string())
    } else {
        lex.bump(remainder.len());
        Some(remainder.to_string())
    }
}

/// Lex a double-quoted string, handling `{...}` interpolation blocks that may
/// contain nested quotes (e.g. `"{hashmap_get(m, "key")}"`).
///
/// Called after the opening `"` has been consumed by logos. We walk the
/// remainder character-by-character, tracking interpolation brace depth so
/// that `"` inside `{...}` is treated as part of the interpolated expression
/// rather than ending the outer string.
fn lex_string(lex: &mut logos::Lexer<Token>) -> Option<std::string::String> {
    let remainder = lex.remainder();
    let chars = remainder.char_indices();
    let mut brace_depth: u32 = 0; // > 0 means we are inside {…} interpolation
    let mut in_inner_string = false; // inside a quoted string within interpolation
    let mut escape_next = false;
    let mut end_offset: Option<usize> = None;

    for (i, c) in chars {
        if escape_next {
            escape_next = false;
            continue;
        }
        if c == '\\' {
            escape_next = true;
            continue;
        }

        if brace_depth == 0 {
            // At the top level of the string literal
            if c == '"' {
                // This is the closing quote
                end_offset = Some(i);
                break;
            }
            if c == '{' {
                brace_depth += 1;
            }
            // `}` at depth 0 is just a literal char (or escaped) — keep going
        } else {
            // Inside an interpolation block
            if in_inner_string {
                if c == '"' {
                    in_inner_string = false;
                }
                // Everything else (including braces) is part of the inner string
            } else {
                match c {
                    '"' => {
                        in_inner_string = true;
                    }
                    '{' => {
                        brace_depth += 1;
                    }
                    '}' => {
                        brace_depth -= 1;
                        // If depth returns to 0, we're back in the outer string
                    }
                    _ => {}
                }
            }
        }
    }

    if let Some(end) = end_offset {
        let content = &remainder[..end];
        lex.bump(end + 1); // skip content + closing "

        // Process escape sequences (same logic as parse_string)
        let mut result = std::string::String::new();
        let mut chars = content.chars();
        while let std::option::Option::Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    std::option::Option::Some('n') => result.push('\n'),
                    std::option::Option::Some('t') => result.push('\t'),
                    std::option::Option::Some('r') => result.push('\r'),
                    std::option::Option::Some('\\') => result.push('\\'),
                    std::option::Option::Some('"') => result.push('"'),
                    std::option::Option::Some('{') => {
                        result.push('\\');
                        result.push('{');
                    }
                    std::option::Option::Some('}') => {
                        result.push('\\');
                        result.push('}');
                    }
                    std::option::Option::Some(other) => {
                        result.push('\\');
                        result.push(other);
                    }
                    std::option::Option::None => result.push('\\'),
                }
            } else {
                result.push(c);
            }
        }
        std::option::Option::Some(result)
    } else {
        // Unterminated string — consume to end
        lex.bump(remainder.len());
        std::option::Option::Some(remainder.to_string())
    }
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Token::Fn => write!(f, "fn"),
            Token::Function => write!(f, "function"),
            Token::Let => write!(f, "let"),
            Token::Mut => write!(f, "mut"),
            Token::Const => write!(f, "const"),
            Token::If => write!(f, "if"),
            Token::Else => write!(f, "else"),
            Token::While => write!(f, "while"),
            Token::For => write!(f, "for"),
            Token::In => write!(f, "in"),
            Token::Of => write!(f, "of"),
            Token::Export => write!(f, "export"),
            Token::Return => write!(f, "return"),
            Token::True => write!(f, "true"),
            Token::False => write!(f, "false"),
            Token::Match => write!(f, "match"),
            Token::Struct => write!(f, "struct"),
            Token::TypeKw => write!(f, "type"),
            Token::Impl => write!(f, "impl"),
            Token::Trait => write!(f, "trait"),
            Token::Pub => write!(f, "pub"),
            Token::Import => write!(f, "import"),
            Token::From => write!(f, "from"),
            Token::Async => write!(f, "async"),
            Token::Await => write!(f, "await"),
            Token::Spawn => write!(f, "spawn"),
            Token::Defer => write!(f, "defer"),
            Token::None => write!(f, "none"),
            Token::Some => write!(f, "some"),
            Token::Ok => write!(f, "ok"),
            Token::Err => write!(f, "err"),
            Token::Break => write!(f, "break"),
            Token::Continue => write!(f, "continue"),
            Token::Extern => write!(f, "extern"),
            Token::As => write!(f, "as"),
            Token::Null => write!(f, "null"),
            Token::Float(v) => write!(f, "{v}"),
            Token::Int(v) => write!(f, "{v}"),
            Token::String(s) => write!(f, "\"{s}\""),
            Token::Ident(s) => write!(f, "{s}"),
            Token::EqEq => write!(f, "=="),
            Token::StrictEq => write!(f, "==="),
            Token::NotEq => write!(f, "!="),
            Token::StrictNotEq => write!(f, "!=="),
            Token::LessEq => write!(f, "<="),
            Token::GreaterEq => write!(f, ">="),
            Token::And => write!(f, "&&"),
            Token::Or => write!(f, "||"),
            Token::Arrow => write!(f, "->"),
            Token::FatArrow => write!(f, "=>"),
            Token::Pipe => write!(f, "|>"),
            Token::DotDot => write!(f, ".."),
            Token::QuestionDot => write!(f, "?."),
            Token::QuestionQuestion => write!(f, "??"),
            Token::PlusEq => write!(f, "+="),
            Token::MinusEq => write!(f, "-="),
            Token::StarEq => write!(f, "*="),
            Token::SlashEq => write!(f, "/="),
            Token::PlusPlus => write!(f, "++"),
            Token::MinusMinus => write!(f, "--"),
            Token::Bar => write!(f, "|"),
            Token::Plus => write!(f, "+"),
            Token::Minus => write!(f, "-"),
            Token::Star => write!(f, "*"),
            Token::Slash => write!(f, "/"),
            Token::Percent => write!(f, "%"),
            Token::Eq => write!(f, "="),
            Token::Less => write!(f, "<"),
            Token::Greater => write!(f, ">"),
            Token::Bang => write!(f, "!"),
            Token::Question => write!(f, "?"),
            Token::Dot => write!(f, "."),
            Token::LParen => write!(f, "("),
            Token::RParen => write!(f, ")"),
            Token::LBrace => write!(f, "{{"),
            Token::RBrace => write!(f, "}}"),
            Token::LBracket => write!(f, "["),
            Token::RBracket => write!(f, "]"),
            Token::Comma => write!(f, ","),
            Token::Colon => write!(f, ":"),
            Token::Semi => write!(f, ";"),
            Token::At => write!(f, "@"),
            Token::DocComment(text) => write!(f, "/// {text}"),
            Token::LineComment => write!(f, "// comment"),
            Token::BlockComment => write!(f, "/* comment */"),
            Token::Newline => write!(f, "\\n"),
        }
    }
}

/// Tokenize source code into a vector of spanned tokens.
/// Returns tokens and any error spans.
pub fn tokenize(source: &str) -> (Vec<Spanned<Token>>, Vec<Span>) {
    let mut tokens = Vec::new();
    let mut errors = Vec::new();
    let mut lexer = Token::lexer(source);

    while let std::option::Option::Some(result) = lexer.next() {
        let span = lexer.span();
        match result {
            std::result::Result::Ok(token) => {
                tokens.push(Spanned::new(token, span));
            }
            std::result::Result::Err(()) => {
                errors.push(span);
            }
        }
    }

    (tokens, errors)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_hello_world() {
        let source = r#"fn main() {
    print("Hello, world!")
}"#;
        let (tokens, errors) = tokenize(source);
        assert!(errors.is_empty(), "Unexpected lex errors: {:?}", errors);

        let kinds: Vec<_> = tokens.iter().map(|t| &t.value).collect();
        assert!(matches!(kinds[0], Token::Fn));
        assert!(matches!(kinds[1], Token::Ident(s) if s == "main"));
        assert!(matches!(kinds[2], Token::LParen));
        assert!(matches!(kinds[3], Token::RParen));
        assert!(matches!(kinds[4], Token::LBrace));
        assert!(matches!(kinds[5], Token::Newline));
        assert!(matches!(kinds[6], Token::Ident(s) if s == "print"));
        assert!(matches!(kinds[7], Token::LParen));
        assert!(matches!(kinds[8], Token::String(s) if s == "Hello, world!"));
        assert!(matches!(kinds[9], Token::RParen));
        assert!(matches!(kinds[10], Token::Newline));
        assert!(matches!(kinds[11], Token::RBrace));
    }

    #[test]
    fn test_operators() {
        let source = "x + y == z && a || !b";
        let (tokens, errors) = tokenize(source);
        assert!(errors.is_empty());

        let kinds: Vec<_> = tokens.iter().map(|t| &t.value).collect();
        assert!(matches!(kinds[1], Token::Plus));
        assert!(matches!(kinds[3], Token::EqEq));
        assert!(matches!(kinds[5], Token::And));
        assert!(matches!(kinds[7], Token::Or));
        assert!(matches!(kinds[8], Token::Bang));
    }

    #[test]
    fn test_typescript_surface_tokens() {
        let source =
            "export function f() { for (let i = 0; i !== 3; i++) { `v=${i}` } for (const x of xs) {} }";
        let (tokens, errors) = tokenize(source);
        assert!(errors.is_empty(), "Unexpected lex errors: {:?}", errors);
        let kinds: Vec<_> = tokens.iter().map(|t| &t.value).collect();
        assert!(kinds.iter().any(|t| matches!(t, Token::Export)));
        assert!(kinds.iter().any(|t| matches!(t, Token::Function)));
        assert!(kinds.iter().any(|t| matches!(t, Token::Of)));
        assert!(kinds.iter().any(|t| matches!(t, Token::StrictNotEq)));
        assert!(kinds.iter().any(|t| matches!(t, Token::PlusPlus)));
        assert!(kinds
            .iter()
            .any(|t| matches!(t, Token::String(s) if s == "v=${i}")));
    }

    #[test]
    fn test_let_binding() {
        let source = "let mut x = 42";
        let (tokens, errors) = tokenize(source);
        assert!(errors.is_empty());

        let kinds: Vec<_> = tokens.iter().map(|t| &t.value).collect();
        assert!(matches!(kinds[0], Token::Let));
        assert!(matches!(kinds[1], Token::Mut));
        assert!(matches!(kinds[2], Token::Ident(s) if s == "x"));
        assert!(matches!(kinds[3], Token::Eq));
        assert!(matches!(kinds[4], Token::Int(42)));
    }

    #[test]
    fn test_comments_skipped() {
        let source = "let x = 1 // this is a comment\nlet y = 2";
        let (tokens, errors) = tokenize(source);
        assert!(errors.is_empty());

        // Comments should be skipped — no comment token present
        let has_comment = tokens.iter().any(|t| matches!(t.value, Token::LineComment));
        assert!(!has_comment);
    }

    #[test]
    fn test_float_literal() {
        let source = "3.14";
        let (tokens, errors) = tokenize(source);
        assert!(errors.is_empty());
        assert!(matches!(&tokens[0].value, Token::Float(s) if s == "3.14"));
    }

    #[test]
    fn test_string_escapes() {
        let source = r#""hello\nworld""#;
        let (tokens, errors) = tokenize(source);
        assert!(errors.is_empty());
        assert!(matches!(&tokens[0].value, Token::String(s) if s == "hello\nworld"));
    }

    #[test]
    fn test_underscore_numbers() {
        let source = "1_000_000";
        let (tokens, errors) = tokenize(source);
        assert!(errors.is_empty());
        assert!(matches!(tokens[0].value, Token::Int(1_000_000)));
    }

    #[test]
    fn test_nested_block_comments() {
        let source = "/* outer /* inner */ still comment */ visible";
        let (tokens, errors) = tokenize(source);
        assert!(errors.is_empty(), "Unexpected lex errors: {:?}", errors);

        // Only the identifier "visible" should remain after the nested comment is skipped
        assert_eq!(tokens.len(), 1, "Expected 1 token, got {:?}", tokens);
        assert!(matches!(&tokens[0].value, Token::Ident(s) if s == "visible"));
    }

    #[test]
    fn test_empty_string_literal() {
        let source = r#""""#;
        let (tokens, errors) = tokenize(source);
        assert!(errors.is_empty(), "Unexpected lex errors: {:?}", errors);
        assert_eq!(tokens.len(), 1);
        assert!(matches!(&tokens[0].value, Token::String(s) if s.is_empty()));
    }

    #[test]
    fn test_all_keywords_tokenize() {
        let keywords = vec![
            ("fn", Token::Fn),
            ("function", Token::Function),
            ("let", Token::Let),
            ("mut", Token::Mut),
            ("const", Token::Const),
            ("if", Token::If),
            ("else", Token::Else),
            ("while", Token::While),
            ("for", Token::For),
            ("in", Token::In),
            ("of", Token::Of),
            ("export", Token::Export),
            ("return", Token::Return),
            ("true", Token::True),
            ("false", Token::False),
            ("match", Token::Match),
            ("struct", Token::Struct),
            ("type", Token::TypeKw),
            ("impl", Token::Impl),
            ("trait", Token::Trait),
            ("pub", Token::Pub),
            ("import", Token::Import),
            ("from", Token::From),
            ("async", Token::Async),
            ("await", Token::Await),
            ("spawn", Token::Spawn),
            ("defer", Token::Defer),
            ("none", Token::None),
            ("some", Token::Some),
            ("ok", Token::Ok),
            ("err", Token::Err),
            ("break", Token::Break),
            ("continue", Token::Continue),
            ("extern", Token::Extern),
            ("as", Token::As),
            ("null", Token::Null),
        ];
        for (source, expected) in keywords {
            let (tokens, errors) = tokenize(source);
            assert!(errors.is_empty(), "Lex errors for `{source}`: {:?}", errors);
            assert_eq!(
                tokens.len(),
                1,
                "Expected 1 token for `{source}`, got {:?}",
                tokens
            );
            assert_eq!(
                tokens[0].value, expected,
                "Keyword `{source}` should tokenize as {:?}, got {:?}",
                expected, tokens[0].value
            );
            // Ensure it did NOT tokenize as an Ident
            assert!(
                !matches!(&tokens[0].value, Token::Ident(_)),
                "Keyword `{source}` was incorrectly tokenized as Ident"
            );
        }
    }

    #[test]
    fn test_adjacent_operators() {
        let source = "x+y";
        let (tokens, errors) = tokenize(source);
        assert!(errors.is_empty(), "Unexpected lex errors: {:?}", errors);
        assert_eq!(tokens.len(), 3, "Expected 3 tokens, got {:?}", tokens);
        assert!(matches!(&tokens[0].value, Token::Ident(s) if s == "x"));
        assert!(matches!(&tokens[1].value, Token::Plus));
        assert!(matches!(&tokens[2].value, Token::Ident(s) if s == "y"));
    }

    #[test]
    fn test_interpolation_with_nested_quotes() {
        // "{hashmap_get(m, "key")}" should be a single string token
        let source = r#""{hashmap_get(m, "key")}""#;
        let (tokens, errors) = tokenize(source);
        assert!(errors.is_empty(), "Unexpected lex errors: {:?}", errors);
        assert_eq!(tokens.len(), 1, "Expected 1 token, got {:?}", tokens);
        assert!(matches!(&tokens[0].value, Token::String(s) if s == r#"{hashmap_get(m, "key")}"#));
    }

    #[test]
    fn test_interpolation_with_multiple_nested_quotes() {
        // Two interpolation blocks each containing quoted strings
        let source = r#""x={get("a")} y={get("b")}""#;
        let (tokens, errors) = tokenize(source);
        assert!(errors.is_empty(), "Unexpected lex errors: {:?}", errors);
        assert_eq!(tokens.len(), 1, "Expected 1 token, got {:?}", tokens);
        assert!(
            matches!(&tokens[0].value, Token::String(s) if s == r#"x={get("a")} y={get("b")}"#)
        );
    }

    #[test]
    fn test_interpolation_with_nested_braces() {
        // Nested braces inside interpolation (e.g. a block expression)
        let source = r#""{if true { "yes" } else { "no" }}""#;
        let (tokens, errors) = tokenize(source);
        assert!(errors.is_empty(), "Unexpected lex errors: {:?}", errors);
        assert_eq!(tokens.len(), 1, "Expected 1 token, got {:?}", tokens);
        assert!(
            matches!(&tokens[0].value, Token::String(s) if s == r#"{if true { "yes" } else { "no" }}"#)
        );
    }

    #[test]
    fn test_simple_interpolation_still_works() {
        // Simple interpolation without nested quotes
        let source = r#""Hello, {name}!""#;
        let (tokens, errors) = tokenize(source);
        assert!(errors.is_empty(), "Unexpected lex errors: {:?}", errors);
        assert_eq!(tokens.len(), 1, "Expected 1 token, got {:?}", tokens);
        assert!(matches!(&tokens[0].value, Token::String(s) if s == "Hello, {name}!"));
    }

    #[test]
    fn test_string_after_interpolation_string() {
        // Ensure the lexer correctly advances past the interpolated string
        let source = r#""{get("k")}" "normal""#;
        let (tokens, errors) = tokenize(source);
        assert!(errors.is_empty(), "Unexpected lex errors: {:?}", errors);
        assert_eq!(tokens.len(), 2, "Expected 2 tokens, got {:?}", tokens);
        assert!(matches!(&tokens[0].value, Token::String(s) if s == r#"{get("k")}"#));
        assert!(matches!(&tokens[1].value, Token::String(s) if s == "normal"));
    }

    #[test]
    fn test_raw_string_backslashes_are_literal() {
        // BL-26: `r"..."` takes its contents verbatim — backslashes do NOT
        // start escape sequences, so this is the literal 11 chars `C:\new\path`.
        let source = r#"r"C:\new\path""#;
        let (tokens, errors) = tokenize(source);
        assert!(errors.is_empty(), "Unexpected lex errors: {:?}", errors);
        assert_eq!(tokens.len(), 1, "Expected 1 token, got {:?}", tokens);
        assert!(matches!(&tokens[0].value, Token::String(s) if s == r"C:\new\path"));
    }

    #[test]
    fn test_raw_string_span_covers_prefix_and_quotes() {
        // The token span must cover the whole `r"..."` lexeme so the formatter
        // can slice it back verbatim from source.
        let source = r#"r"ab""#;
        let (tokens, _errors) = tokenize(source);
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].span, 0..source.len());
    }

    #[test]
    fn test_raw_string_braces_are_literal_not_interpolation() {
        // Braces are re-encoded as escaped braces (`\{`/`\}`) so the parser
        // treats them as literal rather than `{expr}` interpolation.
        let source = r#"r"{a}""#;
        let (tokens, errors) = tokenize(source);
        assert!(errors.is_empty(), "Unexpected lex errors: {:?}", errors);
        assert_eq!(tokens.len(), 1, "Expected 1 token, got {:?}", tokens);
        assert!(matches!(&tokens[0].value, Token::String(s) if s == r"\{a\}"));
    }

    #[test]
    fn test_raw_string_empty() {
        let source = r#"r"""#;
        let (tokens, errors) = tokenize(source);
        assert!(errors.is_empty(), "Unexpected lex errors: {:?}", errors);
        assert_eq!(tokens.len(), 1, "Expected 1 token, got {:?}", tokens);
        assert!(matches!(&tokens[0].value, Token::String(s) if s.is_empty()));
    }

    #[test]
    fn test_identifier_starting_with_r_is_not_raw_string() {
        // `result`, `r`, and `r` used as a variable must lex as identifiers —
        // only `r` immediately followed by `"` starts a raw string.
        let (tokens, errors) = tokenize("let result = r");
        assert!(errors.is_empty(), "Unexpected lex errors: {:?}", errors);
        assert!(matches!(&tokens[0].value, Token::Let));
        assert!(matches!(&tokens[1].value, Token::Ident(s) if s == "result"));
        assert!(matches!(&tokens[2].value, Token::Eq));
        assert!(matches!(&tokens[3].value, Token::Ident(s) if s == "r"));
    }

    #[test]
    fn test_normal_string_still_unescapes_alongside_raw() {
        // A normal string keeps its escape processing — raw-ness is opt-in.
        let (tokens, errors) = tokenize(r#""a\nb" r"a\nb""#);
        assert!(errors.is_empty(), "Unexpected lex errors: {:?}", errors);
        assert_eq!(tokens.len(), 2, "Expected 2 tokens, got {:?}", tokens);
        assert!(matches!(&tokens[0].value, Token::String(s) if s == "a\nb"));
        assert!(matches!(&tokens[1].value, Token::String(s) if s == r"a\nb"));
    }
}
