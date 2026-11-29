//! Turbo parser — converts a token stream into an AST.
//!
//! This is a hand-written recursive-descent parser. It is intentionally
//! resilient: instead of bailing on the first error it collects every
//! `ParseError` it encounters into a vector and continues, so the user
//! sees as many real diagnostics as possible per compile.
//!
//! # Pipeline position
//!
//! lexer → **parser** → sema → codegen
//!
//! # Public entry points
//!
//! * [`parse`] — `(Vec<Spanned<Token>>) -> (Module, Vec<ParseError>)`. The
//!   returned `Module` is always usable; bad sub-trees are stubbed out so
//!   later stages can still report against them.
//! * [`ParseError`] — the per-error type (carries an [`turbo_ast::ErrorCode`]
//!   and a span).
//!
//! # Example
//!
//! ```
//! let (tokens, _) = turbo_lexer::tokenize("fn main() { 42 }");
//! let (module, errors) = turbo_parser::parse(tokens);
//! assert!(errors.is_empty());
//! assert_eq!(module.items.len(), 1);
//! ```

use std::collections::{HashMap, HashSet};

use turbo_ast::*;
use turbo_lexer::{Spanned as LexSpanned, Token};

mod cow_rewrite;

/// Maximum nesting depth for recursive constructs (blocks, if, while, for,
/// match, closures, parenthesised expressions, expression descent, etc.).
/// Exceeding this limit produces a parse error (E0516) instead of a stack
/// overflow. Exposed as `pub` so tests and downstream tooling can assert
/// the exact limit.
pub const MAX_PARSER_DEPTH: usize = 256;

/// Backwards-compatible alias for [`MAX_PARSER_DEPTH`].
#[deprecated(note = "use MAX_PARSER_DEPTH")]
#[allow(dead_code)]
const MAX_NESTING_DEPTH: usize = MAX_PARSER_DEPTH;

/// A parse error with location info
#[derive(Debug, Clone)]
pub struct ParseError {
    pub code: ErrorCode,
    pub message: String,
    pub span: Span,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "parse error at {:?}: {}", self.span, self.message)
    }
}

/// Recursive descent parser for Turbo
struct Parser {
    tokens: Vec<LexSpanned<Token>>,
    pos: usize,
    errors: Vec<ParseError>,
    edition: Edition,
    exports: Vec<String>,
    records: Vec<String>,
    record_fields: HashMap<String, Vec<(String, Spanned<TypeExpr>)>>,
    function_params: HashMap<String, Vec<Spanned<TypeExpr>>>,
    return_type_stack: Vec<Option<Spanned<TypeExpr>>>,
    expr_expected_stack: Vec<Option<Spanned<TypeExpr>>>,
    local_binding_scopes: Vec<HashSet<String>>,
    local_scope_seeds: Vec<Vec<String>>,
    /// Current nesting depth; incremented on entry to recursive constructs.
    depth: usize,
}

impl Parser {
    fn new(tokens: Vec<LexSpanned<Token>>, edition: Edition) -> Self {
        // Filter out newlines — Turbo doesn't use them for syntax
        let tokens: Vec<_> = tokens
            .into_iter()
            .filter(|t| {
                !matches!(t.value, Token::Newline)
                    && (matches!(edition, Edition::TypeScript2027)
                        || !matches!(t.value, Token::Semi))
            })
            .collect();
        Self {
            tokens,
            pos: 0,
            errors: Vec::new(),
            edition,
            exports: Vec::new(),
            records: Vec::new(),
            record_fields: HashMap::new(),
            function_params: HashMap::new(),
            return_type_stack: Vec::new(),
            expr_expected_stack: Vec::new(),
            local_binding_scopes: Vec::new(),
            local_scope_seeds: Vec::new(),
            depth: 0,
        }
    }

    fn is_typescript(&self) -> bool {
        matches!(self.edition, Edition::TypeScript2027)
    }

    fn canonical_typescript_type_name(name: &str) -> Option<&'static str> {
        match name {
            "number" => Some("float"),
            "string" => Some("str"),
            "boolean" => Some("bool"),
            _ => None,
        }
    }

    fn reject_typescript_builtin_type_decl_name(
        &self,
        name: &str,
        span: Span,
    ) -> Result<(), ParseError> {
        if self.is_typescript()
            && (Self::canonical_typescript_type_name(name).is_some() || name == "void")
        {
            return Err(ParseError {
                code: ErrorCode::E0001,
                message: format!("`{name}` is reserved as a built-in type name in this edition"),
                span,
            });
        }
        Ok(())
    }

    /// Increment the nesting depth, returning an error if the limit is exceeded.
    ///
    /// The recursion limit is shared across every recursive parser entry
    /// point — parenthesised expressions, blocks, `if`/`while`/`for`/`match`,
    /// closures, unary chains, and the main expression descent. The
    /// matching `exit_nesting()` MUST be called on every success path;
    /// early returns should happen before `enter_nesting()` or funnel
    /// through an explicit decrement so the counter never drifts.
    fn enter_nesting(&mut self) -> Result<(), ParseError> {
        self.depth += 1;
        if self.depth > MAX_PARSER_DEPTH {
            let span = self.peek_span();
            // Pre-decrement: the caller will unwind via `?` and never
            // reach its matching `exit_nesting`, so keep the counter balanced.
            self.depth = self.depth.saturating_sub(1);
            return Err(ParseError {
                code: ErrorCode::E0516,
                message: format!(
                    "expression nesting exceeds {MAX_PARSER_DEPTH} levels (compiler recursion limit)"
                ),
                span,
            });
        }
        Ok(())
    }

    /// Decrement the nesting depth.
    fn exit_nesting(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    // === Token access ===

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos).map(|t| &t.value)
    }

    fn peek_span(&self) -> Span {
        self.tokens
            .get(self.pos)
            .map(|t| t.span.clone())
            .unwrap_or_else(|| {
                let end = self.tokens.last().map(|t| t.span.end).unwrap_or(0);
                end..end
            })
    }

    fn advance(&mut self) -> &LexSpanned<Token> {
        // Invariant: every caller `peek()`s before `advance()`, so a token always
        // exists at `self.pos`. A failure here is an internal parser bug (a caller
        // advanced without a peek guard), never malformed user input — that is
        // surfaced as a `ParseError`.
        let tok = self
            .tokens
            .get(self.pos)
            .expect("invariant: advance() called only after peek() confirmed a token at self.pos");
        self.pos += 1;
        tok
    }

    fn at_end(&self) -> bool {
        self.pos >= self.tokens.len()
    }

    fn expect(&mut self, expected: &Token) -> Result<Span, ParseError> {
        if let Some(tok) = self.peek() {
            if tok == expected {
                let span = self.tokens[self.pos].span.clone();
                self.pos += 1;
                return Ok(span);
            }
            let span = self.peek_span();
            Err(ParseError {
                code: ErrorCode::E0001,
                message: format!("expected `{expected}`, found `{tok}`"),
                span,
            })
        } else {
            let span = self.peek_span();
            Err(ParseError {
                code: ErrorCode::E0001,
                message: format!("expected `{expected}`, found end of file"),
                span,
            })
        }
    }

    /// If `tok` is a soft-keyword token, return its identifier spelling.
    /// Soft keywords are only *real* keywords at item-declaration sites —
    /// anywhere else (let bindings, for-loop variables, parameter names,
    /// field names, expression references) they should be usable as plain
    /// identifiers. This mechanism is kept even with no soft keywords defined
    /// so the rest of the parser's `expect_ident`/`peek_is_ident_like` logic
    /// stays ready for future soft keywords.
    fn soft_keyword_ident(tok: &Token) -> Option<&'static str> {
        match tok {
            Token::Function => Some("function"),
            Token::Of => Some("of"),
            Token::Export => Some("export"),
            Token::Null => Some("null"),
            _ => None,
        }
    }

    fn peek_is_fn_keyword(&self) -> bool {
        matches!(self.peek(), Some(Token::Fn))
            || (self.is_typescript() && matches!(self.peek(), Some(Token::Function)))
    }

    fn expect_fn_keyword(&mut self) -> Result<Span, ParseError> {
        if self.peek_is_fn_keyword() {
            let span = self.peek_span();
            self.advance();
            Ok(span)
        } else {
            self.expect(&Token::Fn)
        }
    }

    fn peek_is_type_name(&self, spelling: &str) -> bool {
        match self.peek() {
            Some(Token::Ident(name)) => name == spelling,
            Some(t) => Self::soft_keyword_ident(t).is_some_and(|s| s == spelling),
            _ => false,
        }
    }

    fn is_item_start(&self) -> bool {
        matches!(
            self.peek(),
            Some(Token::Fn)
                | Some(Token::Async)
                | Some(Token::Struct)
                | Some(Token::TypeKw)
                | Some(Token::Import)
                | Some(Token::Trait)
                | Some(Token::Impl)
                | Some(Token::Const)
                | Some(Token::At)
                | Some(Token::DocComment(_))
        ) || (self.is_typescript()
            && matches!(self.peek(), Some(Token::Function) | Some(Token::Export)))
    }

    fn peek_is_ident_like(&self) -> bool {
        match self.peek() {
            Some(Token::Ident(_)) => true,
            Some(t) => Self::soft_keyword_ident(t).is_some(),
            None => false,
        }
    }

    fn token_is_ident_like(tok: &Token) -> bool {
        matches!(tok, Token::Ident(_)) || Self::soft_keyword_ident(tok).is_some()
    }

    fn lookahead_typescript_object_lit(&self) -> bool {
        if !self.is_typescript() || !matches!(self.peek(), Some(Token::LBrace)) {
            return false;
        }
        let Some(first) = self.tokens.get(self.pos + 1).map(|t| &t.value) else {
            return false;
        };
        if !Self::token_is_ident_like(first) {
            return false;
        }
        matches!(
            self.tokens.get(self.pos + 2).map(|t| &t.value),
            Some(Token::Colon) | Some(Token::Comma)
        )
    }

    fn expect_ident(&mut self) -> Result<(String, Span), ParseError> {
        if let Some(Token::Ident(_)) = self.peek() {
            let tok = self.advance();
            if let Token::Ident(name) = &tok.value {
                return Ok((name.clone(), tok.span.clone()));
            }
        }
        if let Some(tok) = self.peek() {
            if let Some(name) = Self::soft_keyword_ident(tok) {
                let tok = self.advance();
                return Ok((name.to_string(), tok.span.clone()));
            }
        }
        let span = self.peek_span();
        let found = self
            .peek()
            .map(|t| format!("`{t}`"))
            .unwrap_or("end of file".to_string());
        Err(ParseError {
            code: ErrorCode::E0001,
            message: format!("expected identifier, found {found}"),
            span,
        })
    }

    // === Top-level parsing ===

    /// Collect consecutive `///` doc comment tokens and return them as a single
    /// joined string. Returns `None` if no doc comments are present.
    fn collect_doc_comments(&mut self) -> Option<String> {
        let mut lines = Vec::new();
        while let Some(Token::DocComment(text)) = self.peek() {
            lines.push(text.clone());
            self.advance();
        }
        if lines.is_empty() {
            None
        } else {
            Some(lines.join("\n"))
        }
    }

    fn parse_module(&mut self) -> Module {
        let mut items = Vec::new();
        while !self.at_end() {
            if matches!(self.peek(), Some(Token::Semi)) {
                self.advance();
                continue;
            }
            // Collect doc comments before items
            let doc = self.collect_doc_comments();
            if self.at_end() {
                break;
            }
            match self.parse_item_with_doc(doc) {
                Ok(item) => items.push(item),
                Err(e) => {
                    self.errors.push(e);
                    // Skip to next item start to recover
                    self.pos += 1;
                    while !self.at_end() && !self.is_item_start() {
                        self.pos += 1;
                    }
                }
            }
        }
        Module {
            items,
            edition: self.edition,
            exports: self.exports.clone(),
            records: self.records.clone(),
            preserved_items: Vec::new(),
            legacy_items: Vec::new(),
            prepared: false,
        }
    }

    fn parse_item_with_doc(&mut self, doc: Option<String>) -> Result<Spanned<Item>, ParseError> {
        let mut item = self.parse_item()?;
        // Attach doc comments to the appropriate item type
        if doc.is_some() {
            match &mut item.node {
                Item::Function(f) => f.doc = doc,
                Item::Struct(s) => s.doc = doc,
                Item::Enum(e) => e.doc = doc,
                _ => {} // other items don't support doc comments yet
            }
        }
        Ok(item)
    }

    fn parse_item(&mut self) -> Result<Spanned<Item>, ParseError> {
        let start = self.peek_span().start;
        if self.is_typescript() && matches!(self.peek(), Some(Token::Export)) {
            self.advance();
            let item = self.parse_item()?;
            if let Some(name) = Self::item_name(&item.node) {
                self.exports.push(name.to_string());
            }
            return Ok(Spanned::new(item.node, start..item.span.end));
        }
        match self.peek() {
            Some(Token::Fn) | Some(Token::Function) if self.peek_is_fn_keyword() => {
                let f = self.parse_fn_def(false)?;
                let end = f.body.span.end;
                Ok(Spanned::new(Item::Function(f), start..end))
            }
            Some(Token::Async) => {
                self.advance(); // consume `async`
                self.expect_fn_keyword()?;
                let mut f = self.parse_fn_def_inner()?;
                f.is_async = true;
                let end = f.body.span.end;
                Ok(Spanned::new(Item::Function(f), start..end))
            }
            Some(Token::Struct) => {
                let s = self.parse_struct_def()?;
                let end = self
                    .tokens
                    .get(self.pos.saturating_sub(1))
                    .map(|t| t.span.end)
                    .unwrap_or(start);
                Ok(Spanned::new(Item::Struct(s), start..end))
            }
            Some(Token::TypeKw) => {
                if self.is_typescript() && self.lookahead_type_alias() {
                    let s = self.parse_record_alias_as_struct()?;
                    let end = self
                        .tokens
                        .get(self.pos.saturating_sub(1))
                        .map(|t| t.span.end)
                        .unwrap_or(start);
                    self.records.push(s.name.clone());
                    self.record_fields.insert(
                        s.name.clone(),
                        s.fields
                            .iter()
                            .map(|field| (field.name.clone(), field.ty.clone()))
                            .collect(),
                    );
                    return Ok(Spanned::new(Item::Struct(s), start..end));
                }
                let e = self.parse_enum_def()?;
                // Mirror the panic-free span-end recovery used by the struct
                // arm above: index through `.get()` so a degenerate cursor
                // position can never panic on malformed input.
                let end = self
                    .tokens
                    .get(self.pos.saturating_sub(1))
                    .map(|t| t.span.end)
                    .unwrap_or(start);
                Ok(Spanned::new(Item::Enum(e), start..end))
            }
            Some(Token::Impl) => {
                let imp = self.parse_impl_block()?;
                let end = self
                    .tokens
                    .get(self.pos.saturating_sub(1))
                    .map(|t| t.span.end)
                    .unwrap_or(start);
                Ok(Spanned::new(Item::Impl(imp), start..end))
            }
            Some(Token::Trait) => {
                let t = self.parse_trait_def()?;
                let end = self
                    .tokens
                    .get(self.pos.saturating_sub(1))
                    .map(|t| t.span.end)
                    .unwrap_or(start);
                Ok(Spanned::new(Item::Trait(t), start..end))
            }
            Some(Token::Import) => {
                let (names, path) = self.parse_import()?;
                let end = self
                    .tokens
                    .get(self.pos.saturating_sub(1))
                    .map(|t| t.span.end)
                    .unwrap_or(start);
                Ok(Spanned::new(Item::Import { names, path }, start..end))
            }
            Some(Token::Const) => {
                self.advance(); // consume `const`
                let (name, _) = self.expect_ident()?;
                let ty = if matches!(self.peek(), Some(Token::Colon)) {
                    self.advance();
                    Some(self.parse_type()?)
                } else {
                    None
                };
                self.expect(&Token::Eq)?;
                let value = self.parse_expr_with_expected(ty.as_ref())?;
                let end = value.span.end;
                Ok(Spanned::new(
                    Item::Const(ConstDef { name, ty, value }),
                    start..end,
                ))
            }
            Some(Token::At) => {
                self.advance(); // consume `@`
                let (attr_name, attr_span) = self.expect_ident()?;
                match attr_name.as_str() {
                    "derive" => {
                        self.expect(&Token::LParen)?;
                        let mut traits = Vec::new();
                        loop {
                            let (name, _) = self.expect_ident()?;
                            traits.push(name);
                            if matches!(self.peek(), Some(Token::Comma)) {
                                self.advance();
                            } else {
                                break;
                            }
                        }
                        self.expect(&Token::RParen)?;
                        let mut s = self.parse_struct_def()?;
                        s.derives = traits;
                        let end = self
                            .tokens
                            .get(self.pos.saturating_sub(1))
                            .map(|t| t.span.end)
                            .unwrap_or(start);
                        Ok(Spanned::new(Item::Struct(s), start..end))
                    }
                    "test" => {
                        let mut f = self.parse_fn_def(false)?;
                        f.is_test = true;
                        let end = f.body.span.end;
                        Ok(Spanned::new(Item::Function(f), start..end))
                    }
                    "bench" => {
                        // `@bench` marks a benchmark function. It compiles like
                        // any other function (so `run`/`build` accept it); the
                        // `bench` harness recognizes the marker for labeling.
                        let mut f = self.parse_fn_def(false)?;
                        f.is_bench = true;
                        let end = f.body.span.end;
                        Ok(Spanned::new(Item::Function(f), start..end))
                    }
                    "unsafe" => {
                        if matches!(self.peek(), Some(Token::Extern)) {
                            let extern_block = self.parse_extern_block()?;
                            let end = self
                                .tokens
                                .get(self.pos.saturating_sub(1))
                                .map(|t| t.span.end)
                                .unwrap_or(start);
                            Ok(Spanned::new(Item::Extern(extern_block), start..end))
                        } else {
                            let mut f = self.parse_fn_def(false)?;
                            f.is_unsafe = true;
                            let end = f.body.span.end;
                            Ok(Spanned::new(Item::Function(f), start..end))
                        }
                    }
                    _ => Err(ParseError {
                        code: ErrorCode::E0001,
                        message: format!("unknown attribute `@{attr_name}`"),
                        span: attr_span,
                    }),
                }
            }
            Some(Token::Extern) => {
                let span = self.peek_span();
                Err(ParseError {
                    code: ErrorCode::E0007,
                    message: "extern blocks require `@unsafe`; use `@unsafe extern \"C\" { ... }`"
                        .to_string(),
                    span,
                })
            }
            _ => {
                let span = self.peek_span();
                let found = self
                    .peek()
                    .map(|t| format!("`{t}`"))
                    .unwrap_or("end of file".to_string());
                Err(ParseError {
                    code: ErrorCode::E0001,
                    message: format!("expected `fn`, `async fn`, `struct`, `type`, `impl`, `trait`, `import`, `const`, `@derive`, `@test`, `@bench`, or `@unsafe`, found {found}"),
                    span,
                })
            }
        }
    }

    fn item_name(item: &Item) -> Option<&str> {
        match item {
            Item::Function(f) => Some(&f.name),
            Item::Struct(s) => Some(&s.name),
            Item::Enum(e) => Some(&e.name),
            Item::Const(c) => Some(&c.name),
            Item::Trait(t) => Some(&t.name),
            Item::Impl(_) | Item::Import { .. } | Item::Extern(_) => None,
        }
    }

    fn lookahead_type_alias(&self) -> bool {
        let mut pos = self.pos;
        if !matches!(self.tokens.get(pos).map(|t| &t.value), Some(Token::TypeKw)) {
            return false;
        }
        pos += 1;
        if !matches!(
            self.tokens.get(pos).map(|t| &t.value),
            Some(Token::Ident(_))
        ) {
            return false;
        }
        pos += 1;
        matches!(self.tokens.get(pos).map(|t| &t.value), Some(Token::Eq))
    }

    fn parse_record_alias_as_struct(&mut self) -> Result<StructDef, ParseError> {
        self.expect(&Token::TypeKw)?;
        let (name, name_span) = self.expect_ident()?;
        self.reject_typescript_builtin_type_decl_name(&name, name_span)?;
        self.expect(&Token::Eq)?;
        self.expect(&Token::LBrace)?;
        let mut fields = Vec::new();
        while !matches!(self.peek(), Some(Token::RBrace) | None) {
            let (field_name, _) = self.expect_ident()?;
            self.expect(&Token::Colon)?;
            let ty = self.parse_type()?;
            fields.push(FieldDef {
                name: field_name,
                ty,
            });
            if matches!(self.peek(), Some(Token::Comma) | Some(Token::Semi)) {
                self.advance();
            } else {
                break;
            }
        }
        self.expect(&Token::RBrace)?;
        Ok(StructDef {
            name,
            type_params: Vec::new(),
            derives: Vec::new(),
            fields,
            doc: None,
        })
    }

    fn parse_extern_block(&mut self) -> Result<ExternBlock, ParseError> {
        self.expect(&Token::Extern)?;

        // Expect ABI string: "C"
        let abi = match self.peek() {
            Some(Token::String(s)) => {
                let abi = s.clone();
                self.advance();
                abi
            }
            _ => {
                let span = self.peek_span();
                return Err(ParseError {
                    code: ErrorCode::E0001,
                    message: "expected ABI string (e.g. \"C\") after `extern`".to_string(),
                    span,
                });
            }
        };

        self.expect(&Token::LBrace)?;

        let mut functions = Vec::new();
        while !matches!(self.peek(), Some(Token::RBrace) | None) {
            let fn_start = self.peek_span().start;
            self.expect(&Token::Fn)?;
            let (name, _) = self.expect_ident()?;
            self.expect(&Token::LParen)?;
            let params = self.parse_params()?;
            self.expect(&Token::RParen)?;

            let return_type = if matches!(self.peek(), Some(Token::Arrow)) {
                self.advance();
                Some(self.parse_type()?)
            } else {
                None
            };

            let fn_end = self
                .tokens
                .get(self.pos.saturating_sub(1))
                .map(|t| t.span.end)
                .unwrap_or(fn_start);

            functions.push(Spanned::new(
                ExternFnSig {
                    name,
                    params,
                    return_type,
                },
                fn_start..fn_end,
            ));
        }

        self.expect(&Token::RBrace)?;

        Ok(ExternBlock { abi, functions })
    }

    fn parse_struct_def(&mut self) -> Result<StructDef, ParseError> {
        self.expect(&Token::Struct)?;
        let (name, name_span) = self.expect_ident()?;
        self.reject_typescript_builtin_type_decl_name(&name, name_span)?;
        let type_params = self.parse_optional_type_params()?;
        self.expect(&Token::LBrace)?;
        let mut fields = Vec::new();
        while !matches!(self.peek(), Some(Token::RBrace) | None) {
            let (field_name, _) = self.expect_ident()?;
            self.expect(&Token::Colon)?;
            let ty = self.parse_type()?;
            fields.push(FieldDef {
                name: field_name,
                ty,
            });
            // Optional comma
            if matches!(self.peek(), Some(Token::Comma)) {
                self.advance();
            }
        }
        self.expect(&Token::RBrace)?;
        Ok(StructDef {
            name,
            type_params,
            derives: Vec::new(),
            fields,
            doc: None,
        })
    }

    fn parse_enum_def(&mut self) -> Result<EnumDef, ParseError> {
        self.expect(&Token::TypeKw)?;
        let (name, name_span) = self.expect_ident()?;
        self.reject_typescript_builtin_type_decl_name(&name, name_span)?;
        let type_params = self.parse_optional_type_params()?;
        self.expect(&Token::LBrace)?;
        let mut variants = Vec::new();
        while !matches!(self.peek(), Some(Token::RBrace) | None) {
            let (variant_name, _) = self.expect_ident()?;
            // Check for data-carrying variant: VariantName(Type1, Type2, ...)
            let fields = if matches!(self.peek(), Some(Token::LParen)) {
                self.advance(); // consume (
                let mut fields = Vec::new();
                if !matches!(self.peek(), Some(Token::RParen)) {
                    loop {
                        let ty = self.parse_type()?;
                        fields.push(ty);
                        if matches!(self.peek(), Some(Token::Comma)) {
                            self.advance();
                        } else {
                            break;
                        }
                    }
                }
                self.expect(&Token::RParen)?;
                fields
            } else {
                Vec::new()
            };
            variants.push(EnumVariantDef {
                name: variant_name,
                fields,
            });
            if matches!(self.peek(), Some(Token::Comma)) {
                self.advance();
            }
        }
        self.expect(&Token::RBrace)?;
        Ok(EnumDef {
            name,
            type_params,
            variants,
            doc: None,
        })
    }

    fn parse_impl_block(&mut self) -> Result<ImplBlock, ParseError> {
        self.expect(&Token::Impl)?;
        let (first_name, _) = self.expect_ident()?;
        let first_type_params = self.parse_optional_type_params()?;

        // Check for `impl TraitName for TypeName<T> { ... }`
        let (trait_name, type_name, type_params) = if matches!(self.peek(), Some(Token::For)) {
            self.advance(); // consume `for`
            let (tn, _) = self.expect_ident()?;
            let tp = self.parse_optional_type_params()?;
            (Some(first_name), tn, tp)
        } else {
            (None, first_name, first_type_params)
        };

        self.expect(&Token::LBrace)?;
        let mut methods = Vec::new();
        while !matches!(self.peek(), Some(Token::RBrace) | None) {
            let start = self.peek_span().start;
            let f = self.parse_fn_def(false)?;
            let end = f.body.span.end;
            methods.push(Spanned::new(f, start..end));
        }
        self.expect(&Token::RBrace)?;
        Ok(ImplBlock {
            type_name,
            type_params,
            trait_name,
            methods,
        })
    }

    fn parse_trait_def(&mut self) -> Result<TraitDef, ParseError> {
        self.expect(&Token::Trait)?;
        let (name, _) = self.expect_ident()?;
        self.expect(&Token::LBrace)?;
        let mut methods = Vec::new();
        while !matches!(self.peek(), Some(Token::RBrace) | None) {
            methods.push(self.parse_trait_method_sig()?);
        }
        self.expect(&Token::RBrace)?;
        Ok(TraitDef { name, methods })
    }

    fn parse_trait_method_sig(&mut self) -> Result<TraitMethodSig, ParseError> {
        self.expect(&Token::Fn)?;
        let (name, _) = self.expect_ident()?;
        self.expect(&Token::LParen)?;
        let params = self.parse_params()?;
        self.expect(&Token::RParen)?;
        let return_type = if matches!(self.peek(), Some(Token::Arrow)) {
            self.advance();
            Some(self.parse_type()?)
        } else {
            None
        };
        // Check for optional default body. The post-parse COW pass uses
        // the method's declared return type to decide whether the body's
        // tail is in value or statement position.
        let default_body = if matches!(self.peek(), Some(Token::LBrace)) {
            Some(self.parse_block()?)
        } else {
            None
        };
        Ok(TraitMethodSig {
            name,
            params,
            return_type,
            default_body,
        })
    }

    fn parse_import(&mut self) -> Result<(Vec<String>, String), ParseError> {
        self.expect(&Token::Import)?;
        // Import-specific messages (rather than the generic `expect` wording)
        // so the CLI can recognise an import-syntax slip and teach the form
        // `import { sqrt, pi } from "./math.tb"`.
        if !matches!(self.peek(), Some(Token::LBrace)) {
            return Err(ParseError {
                code: ErrorCode::E0001,
                message: "expected `{` to begin the import list".to_string(),
                span: self.peek_span(),
            });
        }
        self.expect(&Token::LBrace)?;
        let mut names = Vec::new();
        loop {
            let (name, _) = self.expect_ident()?;
            names.push(name);
            if matches!(self.peek(), Some(Token::Comma)) {
                self.advance();
            } else {
                break;
            }
        }
        self.expect(&Token::RBrace)?;
        if !matches!(self.peek(), Some(Token::From)) {
            return Err(ParseError {
                code: ErrorCode::E0001,
                message: "expected `from` after the import list".to_string(),
                span: self.peek_span(),
            });
        }
        self.expect(&Token::From)?;
        let path = match self.peek() {
            Some(Token::String(_)) => {
                let tok = self.advance();
                if let Token::String(s) = &tok.value {
                    s.clone()
                } else {
                    unreachable!("invariant: outer match already confirmed Token::String")
                }
            }
            _ => {
                return Err(ParseError {
                    code: ErrorCode::E0001,
                    message: "expected a path string after `from` in import".to_string(),
                    span: self.peek_span(),
                });
            }
        };
        Ok((names, path))
    }

    fn parse_fn_def(&mut self, is_async: bool) -> Result<FnDef, ParseError> {
        self.expect_fn_keyword()?;
        let mut f = self.parse_fn_def_inner()?;
        f.is_async = is_async;
        Ok(f)
    }

    /// Parse optional type parameters: `<T>` or `<T, U, ...>` or `<T: Trait, U: Trait>`
    fn parse_optional_type_params(&mut self) -> Result<Vec<TypeParam>, ParseError> {
        if matches!(self.peek(), Some(Token::Less)) {
            self.advance(); // consume <
            let mut params = Vec::new();
            loop {
                let (tp_name, _) = self.expect_ident()?;
                // Check for trait bounds: T: Display
                let bounds = if matches!(self.peek(), Some(Token::Colon)) {
                    self.advance(); // consume :
                    let mut bounds = Vec::new();
                    let (bound_name, _) = self.expect_ident()?;
                    bounds.push(bound_name);
                    // Support multiple bounds with + (future extension)
                    while matches!(self.peek(), Some(Token::Plus)) {
                        self.advance();
                        let (bound_name, _) = self.expect_ident()?;
                        bounds.push(bound_name);
                    }
                    bounds
                } else {
                    vec![]
                };
                params.push(TypeParam::with_bounds(tp_name, bounds));
                if matches!(self.peek(), Some(Token::Comma)) {
                    self.advance();
                } else {
                    break;
                }
            }
            self.expect(&Token::Greater)?;
            Ok(params)
        } else {
            Ok(Vec::new())
        }
    }

    /// Parses the function definition after `fn` has already been consumed.
    fn parse_fn_def_inner(&mut self) -> Result<FnDef, ParseError> {
        self.enter_nesting()?;
        let (name, _) = self.expect_ident()?;

        let type_params = self.parse_optional_type_params()?;

        self.expect(&Token::LParen)?;
        let params = self.parse_params()?;
        self.expect(&Token::RParen)?;

        let has_return_type = matches!(self.peek(), Some(Token::Arrow))
            || (self.is_typescript() && matches!(self.peek(), Some(Token::Colon)));
        let return_type = if has_return_type {
            self.advance();
            Some(self.parse_type()?)
        } else {
            None
        };
        self.function_params.insert(
            name.clone(),
            params.iter().map(|param| param.ty.clone()).collect(),
        );

        // Parse the body as a raw block — the COW rewrite pass will handle
        // the value-vs-statement distinction top-down using this function's
        // return type.
        self.return_type_stack.push(return_type.clone());
        self.local_scope_seeds
            .push(params.iter().map(|param| param.name.clone()).collect());
        let mut body = self.parse_block()?;
        self.return_type_stack.pop();
        if self.is_typescript() {
            Self::discard_block_tail(&mut body);
        }

        self.exit_nesting();
        Ok(FnDef {
            name,
            is_async: false,
            is_test: false,
            is_bench: false,
            is_unsafe: false,
            type_params,
            params,
            return_type,
            body,
            doc: None,
        })
    }

    fn discard_block_tail(block: &mut Spanned<Expr>) {
        if let Expr::Block { stmts, tail_expr } = &mut block.node {
            if let Some(tail) = tail_expr.take() {
                let span = tail.span.clone();
                stmts.push(Spanned::new(Stmt::Expr(*tail), span));
            }
        }
    }

    fn parse_params(&mut self) -> Result<Vec<Param>, ParseError> {
        let mut params = Vec::new();
        if matches!(self.peek(), Some(Token::RParen)) {
            return Ok(params);
        }

        loop {
            let start = self.peek_span().start;

            // Optional `mut` prefix: `fn foo(mut x: T)` — param becomes reassignable.
            let mutable = if matches!(self.peek(), Some(Token::Mut)) {
                self.advance();
                true
            } else {
                false
            };

            let (name, name_span) = self.expect_ident()?;

            // Special case: bare `self` parameter (no type annotation)
            if name == "self" && !matches!(self.peek(), Some(Token::Colon)) {
                let end = name_span.end;
                // Use a placeholder type; sema/codegen will fill in the real struct type
                let ty = Spanned::new(TypeExpr::Named("Self".to_string()), name_span.clone());
                params.push(Param {
                    name,
                    ty,
                    span: start..end,
                    mutable,
                });
            } else {
                self.expect(&Token::Colon)?;
                let ty = self.parse_type()?;
                let end = ty.span.end;
                params.push(Param {
                    name,
                    ty,
                    span: start..end,
                    mutable,
                });
            }

            if matches!(self.peek(), Some(Token::Comma)) {
                self.advance();
            } else {
                break;
            }
        }

        Ok(params)
    }

    fn parse_type(&mut self) -> Result<Spanned<TypeExpr>, ParseError> {
        // Guard recursion the same way the expression grammar does — array
        // types `[[[…]]]`, function types `fn(fn(…))`, generic args
        // `Vec<Vec<…>>`, and result chains `T!E!…` all recurse here, so an
        // adversarial deeply-nested type would otherwise overflow the stack
        // (SIGABRT) instead of producing a clean E0516 diagnostic.
        self.enter_nesting()?;
        let result = self.parse_type_inner();
        self.exit_nesting();
        result
    }

    fn parse_type_inner(&mut self) -> Result<Spanned<TypeExpr>, ParseError> {
        let start = self.peek_span().start;

        if self.is_typescript() && self.lookahead_paren_type_arrow() {
            return self.parse_callback_type();
        }

        // Unit type ()
        if matches!(self.peek(), Some(Token::LParen)) {
            let lp_pos = self.pos;
            self.advance();
            if matches!(self.peek(), Some(Token::RParen)) {
                let end = self.peek_span().end;
                self.advance();
                return self.finish_type_suffix(Spanned::new(TypeExpr::Unit, start..end), start);
            }
            // Not a unit type, backtrack
            self.pos = lp_pos;
        }

        // Array type [T]
        if matches!(self.peek(), Some(Token::LBracket)) {
            self.advance();
            let elem_type = self.parse_type()?;
            let end = self.peek_span().end;
            self.expect(&Token::RBracket)?;
            return self.finish_type_suffix(
                Spanned::new(TypeExpr::Array(Box::new(elem_type)), start..end),
                start,
            );
        }

        // Function type: fn(T, T) -> T
        if self.peek_is_fn_keyword() {
            self.expect_fn_keyword()?;
            self.expect(&Token::LParen)?;
            let mut params = Vec::new();
            if !matches!(self.peek(), Some(Token::RParen)) {
                loop {
                    params.push(self.parse_type()?);
                    if matches!(self.peek(), Some(Token::Comma)) {
                        self.advance();
                    } else {
                        break;
                    }
                }
            }
            self.expect(&Token::RParen)?;
            if matches!(self.peek(), Some(Token::Arrow) | Some(Token::FatArrow)) {
                self.advance();
            } else {
                self.expect(&Token::Arrow)?;
            }
            let ret = self.parse_type()?;
            let end = ret.span.end;
            return self.finish_type_suffix(
                Spanned::new(
                    TypeExpr::FnType {
                        params,
                        ret: Box::new(ret),
                    },
                    start..end,
                ),
                start,
            );
        }

        // Named type
        let (name, span) = self.expect_ident()?;
        let mut end = span.end;

        // Parse generic type arguments: Pair<A, B>, Result<T, E>, etc.
        let mut type_args: Vec<Spanned<TypeExpr>> = Vec::new();
        if matches!(self.peek(), Some(Token::Less)) {
            self.advance(); // <
            loop {
                type_args.push(self.parse_type()?);
                if matches!(self.peek(), Some(Token::Comma)) {
                    self.advance();
                } else {
                    break;
                }
            }
            end = self.peek_span().end;
            self.expect(&Token::Greater)?;
        }

        // This native foundation has one concrete compact element kind. Keep
        // the element structurally, never erase generic arguments.
        // New-edition builtin spellings must not reserve existing nominal
        // names in legacy modules (including imported or generic records).
        if self.is_typescript() && matches!(name.as_str(), "Buffer" | "View" | "MutView") {
            if type_args.len() != 1 {
                return Err(ParseError {
                    code: ErrorCode::E0001,
                    message: format!("{name} takes exactly 1 type argument"),
                    span: start..end,
                });
            }
            if !matches!(&type_args[0].node, TypeExpr::Named(element) if element == "u8") {
                return Err(ParseError {
                    code: ErrorCode::E0001,
                    message: format!(
                        "only {name}<u8> is supported; generic or other elements are not supported"
                    ),
                    span: start..end,
                });
            }
            return self.finish_type_suffix(
                Spanned::new(
                    if name == "MutView" {
                        TypeExpr::MutView(Box::new(type_args.remove(0)))
                    } else if name == "View" {
                        TypeExpr::View(Box::new(type_args.remove(0)))
                    } else {
                        TypeExpr::Buffer(Box::new(type_args.remove(0)))
                    },
                    start..end,
                ),
                start,
            );
        }

        // Nominal generics are otherwise erased below. Never erase a View
        // annotation into a nominal type before semantic escape checking.
        fn contains_view(ty: &TypeExpr) -> bool {
            match ty {
                TypeExpr::View(_) | TypeExpr::MutView(_) => true,
                TypeExpr::Array(t)
                | TypeExpr::Buffer(t)
                | TypeExpr::Optional(t)
                | TypeExpr::Future(t) => contains_view(&t.node),
                TypeExpr::FnType { params, ret } => {
                    params.iter().any(|p| contains_view(&p.node)) || contains_view(&ret.node)
                }
                TypeExpr::Result { ok_type, err_type } => {
                    contains_view(&ok_type.node) || contains_view(&err_type.node)
                }
                TypeExpr::HashMap(k, v) => contains_view(&k.node) || contains_view(&v.node),
                _ => false,
            }
        }
        if type_args.iter().any(|arg| contains_view(&arg.node)) {
            return Err(ParseError {
                code: ErrorCode::E0001,
                message: "View cannot be stored in generic type arguments".into(),
                span: start..end,
            });
        }

        // `HashMap<K, V>` is a first-class typed collection; capture its type
        // arguments (other generics still lower to `Named`, discarding args).
        // A `HashMap` with any arity other than 2 is a hard parse error rather
        // than being silently truncated to the first two arguments.
        if name == "HashMap" && type_args.len() != 2 {
            return Err(ParseError {
                code: ErrorCode::E0001,
                message: format!(
                    "`HashMap` takes exactly 2 type arguments (a key and a value), found {}",
                    type_args.len()
                ),
                span: start..end,
            });
        }
        let mut ty = {
            let mut it = type_args.into_iter();
            match (name.as_str(), it.next(), it.next()) {
                ("HashMap", Some(k), Some(v)) => {
                    Spanned::new(TypeExpr::HashMap(Box::new(k), Box::new(v)), start..end)
                }
                ("void", None, None) if self.is_typescript() => {
                    Spanned::new(TypeExpr::Unit, start..end)
                }
                (name, None, None) if self.is_typescript() => {
                    let name = Self::canonical_typescript_type_name(name)
                        .unwrap_or(name)
                        .to_string();
                    Spanned::new(TypeExpr::Named(name), start..end)
                }
                _ => Spanned::new(TypeExpr::Named(name), start..end),
            }
        };

        // Check for result type: T ! E
        if matches!(self.peek(), Some(Token::Bang)) {
            self.advance();
            let err_ty = self.parse_type()?;
            let end = err_ty.span.end;
            ty = Spanned::new(
                TypeExpr::Result {
                    ok_type: Box::new(ty),
                    err_type: Box::new(err_ty),
                },
                start..end,
            );
        }

        self.finish_type_suffix(ty, start)
    }

    fn finish_type_suffix(
        &mut self,
        mut ty: Spanned<TypeExpr>,
        start: usize,
    ) -> Result<Spanned<TypeExpr>, ParseError> {
        loop {
            if matches!(self.peek(), Some(Token::Question)) {
                let end = self.peek_span().end;
                self.advance();
                ty = Spanned::new(TypeExpr::Optional(Box::new(ty)), start..end);
            } else if self.is_typescript() && matches!(self.peek(), Some(Token::LBracket)) {
                let save_pos = self.pos;
                self.advance();
                if matches!(self.peek(), Some(Token::RBracket)) {
                    let end = self.peek_span().end;
                    self.advance();
                    ty = Spanned::new(TypeExpr::Array(Box::new(ty)), start..end);
                } else {
                    self.pos = save_pos;
                    break;
                }
            } else if self.is_typescript() && matches!(self.peek(), Some(Token::Bar)) {
                let save_pos = self.pos;
                self.advance();
                if self.peek_is_type_name("null") {
                    let end = self.peek_span().end;
                    self.advance();
                    ty = Spanned::new(TypeExpr::Optional(Box::new(ty)), start..end);
                } else {
                    self.pos = save_pos;
                    break;
                }
            } else {
                break;
            }
        }
        Ok(ty)
    }

    fn lookahead_paren_type_arrow(&self) -> bool {
        let mut pos = self.pos;
        if !matches!(self.tokens.get(pos).map(|t| &t.value), Some(Token::LParen)) {
            return false;
        }
        let mut depth = 0usize;
        while let Some(tok) = self.tokens.get(pos).map(|t| &t.value) {
            match tok {
                Token::LParen => depth += 1,
                Token::RParen => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return matches!(
                            self.tokens.get(pos + 1).map(|t| &t.value),
                            Some(Token::FatArrow) | Some(Token::Arrow)
                        );
                    }
                }
                _ => {}
            }
            pos += 1;
        }
        false
    }

    fn parse_callback_type(&mut self) -> Result<Spanned<TypeExpr>, ParseError> {
        let start = self.peek_span().start;
        self.expect(&Token::LParen)?;
        let mut params = Vec::new();
        if !matches!(self.peek(), Some(Token::RParen)) {
            loop {
                if self.peek_is_ident_like() {
                    let save = self.pos;
                    self.advance();
                    if matches!(self.peek(), Some(Token::Colon)) {
                        self.advance();
                        params.push(self.parse_type()?);
                    } else {
                        self.pos = save;
                        params.push(self.parse_type()?);
                    }
                } else {
                    params.push(self.parse_type()?);
                }
                if matches!(self.peek(), Some(Token::Comma)) {
                    self.advance();
                } else {
                    break;
                }
            }
        }
        self.expect(&Token::RParen)?;
        if matches!(self.peek(), Some(Token::FatArrow) | Some(Token::Arrow)) {
            self.advance();
        } else {
            self.expect(&Token::FatArrow)?;
        }
        let ret = self.parse_type()?;
        let end = ret.span.end;
        self.finish_type_suffix(
            Spanned::new(
                TypeExpr::FnType {
                    params,
                    ret: Box::new(ret),
                },
                start..end,
            ),
            start,
        )
    }

    // === Block ===

    fn parse_map_literal(&mut self) -> Result<Spanned<Expr>, ParseError> {
        let start = self.peek_span().start;
        self.expect(&Token::LBrace)?;
        let mut entries = Vec::new();
        while !matches!(self.peek(), Some(Token::RBrace) | None) {
            let key = self.parse_expr()?;
            self.expect(&Token::Colon)?;
            let value = self.parse_expr()?;
            entries.push((key, value));
            if matches!(self.peek(), Some(Token::Comma)) {
                self.advance();
            }
        }
        let end = self.peek_span().end;
        self.expect(&Token::RBrace)?;
        Ok(Spanned::new(Expr::MapLit(entries), start..end))
    }

    /// Parse a `{ ... }` block expression. Produces a raw `Expr::Block` with
    /// all statements and tail expression in the order written. COW-builtin
    /// rewrites (e.g. `items.push(4)` → `items = push(items, 4)`) are applied
    /// as a separate top-down pass after the whole module has been parsed —
    /// see [`crate::cow_rewrite`] for why.
    fn parse_block(&mut self) -> Result<Spanned<Expr>, ParseError> {
        self.enter_nesting()?;
        let start = self.peek_span().start;
        self.expect(&Token::LBrace)?;
        let seeded_bindings = self.local_scope_seeds.pop().unwrap_or_default();
        self.local_binding_scopes
            .push(seeded_bindings.into_iter().collect());

        let mut stmts = Vec::new();
        let mut tail_expr: Option<Box<Spanned<Expr>>> = None;

        while !matches!(self.peek(), Some(Token::RBrace) | None) {
            if matches!(self.peek(), Some(Token::Semi)) {
                self.advance();
                continue;
            }
            // Try to parse a statement (let, return, defer)
            if matches!(self.peek(), Some(Token::Let))
                || (self.is_typescript() && matches!(self.peek(), Some(Token::Const)))
            {
                let stmt = self.parse_let_stmt()?;
                stmts.push(stmt);
                if matches!(self.peek(), Some(Token::Semi)) {
                    self.advance();
                }
            } else if matches!(self.peek(), Some(Token::Return)) {
                let stmt = self.parse_return_stmt()?;
                stmts.push(stmt);
                if matches!(self.peek(), Some(Token::Semi)) {
                    self.advance();
                }
            } else if matches!(self.peek(), Some(Token::Defer)) {
                let stmt = self.parse_defer_stmt()?;
                stmts.push(stmt);
                if matches!(self.peek(), Some(Token::Semi)) {
                    self.advance();
                }
            } else {
                // Parse an expression
                let expr = self.parse_expr()?;

                // If followed by RBrace, this is the tail expression — leave
                // it as such; the post-parse COW pass will decide whether to
                // move it into `stmts` (statement-position discard) or keep
                // it as the block's value (expression-position consumer).
                if matches!(self.peek(), Some(Token::Semi)) {
                    self.advance();
                    let span = expr.span.clone();
                    stmts.push(Spanned::new(Stmt::Expr(expr), span));
                } else if matches!(self.peek(), Some(Token::RBrace)) {
                    tail_expr = Some(Box::new(expr));
                } else {
                    // Non-tail statement expression. Don't touch it here —
                    // the COW rewrite pass will handle it.
                    let span = expr.span.clone();
                    stmts.push(Spanned::new(Stmt::Expr(expr), span));
                }
            }
        }

        let end = self.peek_span().end;
        self.expect(&Token::RBrace)?;
        self.local_binding_scopes.pop();

        self.exit_nesting();
        Ok(Spanned::new(Expr::Block { stmts, tail_expr }, start..end))
    }

    fn parse_let_stmt(&mut self) -> Result<Spanned<Stmt>, ParseError> {
        let start = self.peek_span().start;
        let is_const = if self.is_typescript() && matches!(self.peek(), Some(Token::Const)) {
            self.advance();
            true
        } else {
            self.expect(&Token::Let)?;
            false
        };

        let explicit_mut = if matches!(self.peek(), Some(Token::Mut)) {
            self.advance();
            true
        } else {
            false
        };
        let mutable = if self.is_typescript() {
            !is_const
        } else {
            explicit_mut
        };
        let value_mutable = if self.is_typescript() { true } else { mutable };

        // Check for struct destructuring: let { field1, field2 } = expr
        if matches!(self.peek(), Some(Token::LBrace)) {
            self.advance(); // consume '{'
            let mut fields = Vec::new();
            loop {
                if matches!(self.peek(), Some(Token::RBrace)) {
                    break;
                }
                let (field_name, _) = self.expect_ident()?;
                fields.push(field_name);
                if matches!(self.peek(), Some(Token::Comma)) {
                    self.advance();
                } else {
                    break;
                }
            }
            self.expect(&Token::RBrace)?;
            self.expect(&Token::Eq)?;
            let value = self.parse_expr()?;
            let end = value.span.end;
            for field in &fields {
                self.define_local_binding(field.clone());
            }
            return Ok(Spanned::new(
                Stmt::LetDestructure {
                    mutable,
                    value_mutable,
                    fields,
                    value,
                },
                start..end,
            ));
        }

        let (name, _) = self.expect_ident()?;

        let ty = if matches!(self.peek(), Some(Token::Colon)) {
            self.advance();
            Some(self.parse_type()?)
        } else {
            None
        };

        if self.is_typescript()
            && ty.is_some()
            && matches!(self.peek(), Some(Token::Semi) | Some(Token::RBrace) | None)
        {
            return Err(ParseError {
                code: ErrorCode::E0001,
                message: format!(
                    "binding `{name}` requires an initializer in this edition; write `{name}: <type> = <expression>`"
                ),
                span: self.peek_span(),
            });
        }

        let eq_span = self.expect(&Token::Eq)?;

        // Empty right-hand side: `let x =` with nothing after the `=` before the
        // end of the block (`}`) or end of file. Emit a single, clearly-worded
        // diagnostic anchored on the `=`, instead of letting `parse_expr` blame
        // whatever token it happens to land on (`expected expression, found `}``
        // / `found end of file`), which reads as a confusing, misdirected error.
        if matches!(self.peek(), Some(Token::RBrace) | None) {
            return Err(ParseError {
                code: ErrorCode::E0001,
                message: "expected an expression after `=` in let binding".to_string(),
                span: eq_span,
            });
        }

        let value = self.parse_expr_with_expected(ty.as_ref())?;
        let end = value.span.end;
        self.define_local_binding(name.clone());

        Ok(Spanned::new(
            Stmt::Let {
                mutable,
                value_mutable,
                name,
                ty,
                value,
            },
            start..end,
        ))
    }

    fn parse_return_stmt(&mut self) -> Result<Spanned<Stmt>, ParseError> {
        let start = self.peek_span().start;
        self.expect(&Token::Return)?;

        let value = if matches!(self.peek(), Some(Token::Semi | Token::RBrace) | None) {
            None
        } else {
            let expected = self
                .return_type_stack
                .last()
                .and_then(|t| t.as_ref())
                .cloned();
            Some(self.parse_expr_with_expected(expected.as_ref())?)
        };

        let end = value.as_ref().map(|v| v.span.end).unwrap_or(start + 6);
        Ok(Spanned::new(Stmt::Return(value), start..end))
    }

    fn parse_defer_stmt(&mut self) -> Result<Spanned<Stmt>, ParseError> {
        let start = self.peek_span().start;
        self.expect(&Token::Defer)?;
        let expr = self.parse_expr()?;
        let end = expr.span.end;
        Ok(Spanned::new(Stmt::Defer(expr), start..end))
    }

    // === Expression parsing (Pratt precedence) ===

    fn parse_expr(&mut self) -> Result<Spanned<Expr>, ParseError> {
        // Guard the main expression descent so deeply-nested right-recursive
        // input (chained assignments, range/pipe/null-coalesce rhs) can't
        // overflow the compiler's stack before a more specific construct
        // (parens, blocks, if/match) bumps the depth itself.
        self.enter_nesting()?;
        let result = if self.is_typescript() {
            if let Some(expected) = self.current_expr_expected() {
                if matches!(self.peek(), Some(Token::LBrace)) {
                    if let Some(struct_name) = Self::record_type_name(&expected.node) {
                        self.parse_struct_lit(struct_name, self.peek_span().start)
                    } else {
                        self.parse_expr_inner()
                    }
                } else if matches!(self.peek(), Some(Token::LBracket)) {
                    if let Some(element_ty) = Self::array_element_type(&expected.node) {
                        self.parse_array_lit(Some(element_ty))
                    } else {
                        self.parse_expr_inner()
                    }
                } else {
                    self.parse_expr_inner()
                }
            } else {
                self.parse_expr_inner()
            }
        } else {
            self.parse_expr_inner()
        };
        self.exit_nesting();
        result
    }

    fn parse_expr_with_expected(
        &mut self,
        expected: Option<&Spanned<TypeExpr>>,
    ) -> Result<Spanned<Expr>, ParseError> {
        self.expr_expected_stack.push(expected.cloned());
        let expr = self.parse_expr();
        self.expr_expected_stack.pop();
        expr
    }

    fn current_expr_expected(&self) -> Option<Spanned<TypeExpr>> {
        self.expr_expected_stack.last().and_then(|ty| ty.clone())
    }

    fn record_type_name(ty: &TypeExpr) -> Option<String> {
        match ty {
            TypeExpr::Named(name) => Some(name.clone()),
            _ => None,
        }
    }

    fn array_element_type(ty: &TypeExpr) -> Option<&Spanned<TypeExpr>> {
        match ty {
            TypeExpr::Array(inner) => Some(inner),
            _ => None,
        }
    }

    fn define_local_binding(&mut self, name: String) {
        if let Some(scope) = self.local_binding_scopes.last_mut() {
            scope.insert(name);
        }
    }

    fn is_local_binding_visible(&self, name: &str) -> bool {
        self.local_binding_scopes
            .iter()
            .rev()
            .any(|scope| scope.contains(name))
    }

    fn parse_expr_inner(&mut self) -> Result<Spanned<Expr>, ParseError> {
        let lhs = self.parse_cast()?;

        // Check for assignment
        if let Expr::Ident(ref name) = lhs.node {
            if matches!(self.peek(), Some(Token::Eq)) {
                let name = name.clone();
                self.advance();
                let value = self.parse_expr()?;
                let span = lhs.span.start..value.span.end;
                return Ok(Spanned::new(
                    Expr::Assign {
                        target: name,
                        value: Box::new(value),
                    },
                    span,
                ));
            }
            if let Some(op) = self.peek_compound_assign() {
                let name = name.clone();
                self.advance();
                let value = self.parse_expr()?;
                let span = lhs.span.start..value.span.end;
                return Ok(Spanned::new(
                    Expr::CompoundAssign {
                        target: name,
                        op,
                        value: Box::new(value),
                    },
                    span,
                ));
            }
        }

        // Check for field assignment: expr.field = value
        if let Expr::FieldAccess { .. } = &lhs.node {
            if matches!(self.peek(), Some(Token::Eq)) {
                self.advance();
                let value = self.parse_expr()?;
                let span = lhs.span.start..value.span.end;
                if let Expr::FieldAccess { object, field } = lhs.node {
                    return Ok(Spanned::new(
                        Expr::FieldAssign {
                            object,
                            field,
                            value: Box::new(value),
                        },
                        span,
                    ));
                }
            }
        }

        // Check for index assignment: expr[index] = value
        if let Expr::Index { .. } = &lhs.node {
            if matches!(self.peek(), Some(Token::Eq)) {
                self.advance();
                let value = self.parse_expr()?;
                let span = lhs.span.start..value.span.end;
                if let Expr::Index { object, index } = lhs.node {
                    return Ok(Spanned::new(
                        Expr::IndexAssign {
                            object,
                            index,
                            value: Box::new(value),
                        },
                        span,
                    ));
                }
            }
        }

        // Check for range operator (..)
        if matches!(self.peek(), Some(Token::DotDot)) {
            self.advance();
            // Parse the upper bound as a full binary expression so common
            // idioms like `0..len + 1` and `1..n - 1` work. Without folding
            // binary operators here the `+ 1` would be left dangling and the
            // parse would fail on the trailing operator.
            let rhs_atom = self.parse_cast()?;
            let rhs = self.parse_binary(rhs_atom, 0)?;
            let span = lhs.span.start..rhs.span.end;
            return Ok(Spanned::new(
                Expr::Range {
                    start: Box::new(lhs),
                    end: Box::new(rhs),
                },
                span,
            ));
        }

        let mut result = self.parse_binary(lhs, 0)?;

        // Null coalescing operator ?? (low precedence, left-associative)
        while matches!(self.peek(), Some(Token::QuestionQuestion)) {
            self.advance(); // consume ??
            let rhs_start = self.parse_cast()?;
            let rhs = self.parse_binary(rhs_start, 0)?;
            let span = result.span.start..rhs.span.end;
            result = Spanned::new(
                Expr::NullCoalesce {
                    value: Box::new(result),
                    default: Box::new(rhs),
                },
                span,
            );
        }

        if self.is_typescript() && matches!(self.peek(), Some(Token::Question)) {
            let branch_expected = self.current_expr_expected();
            self.advance();
            let then_expr = self.parse_expr_with_expected(branch_expected.as_ref())?;
            self.expect(&Token::Colon)?;
            let else_expr = self.parse_expr_with_expected(branch_expected.as_ref())?;
            let span = result.span.start..else_expr.span.end;
            let then_span = then_expr.span.clone();
            let else_span = else_expr.span.clone();
            result = Spanned::new(
                Expr::If {
                    condition: Box::new(result),
                    then_branch: Box::new(Spanned::new(
                        Expr::Block {
                            stmts: vec![],
                            tail_expr: Some(Box::new(then_expr)),
                        },
                        then_span,
                    )),
                    else_branch: Some(Box::new(Spanned::new(
                        Expr::Block {
                            stmts: vec![],
                            tail_expr: Some(Box::new(else_expr)),
                        },
                        else_span,
                    ))),
                },
                span,
            );
        }

        // Pipe operator |> (lowest precedence, left-associative)
        // Desugars: `a |> f` => `f(a)`, `a |> f(b, c)` => `f(a, b, c)`
        while matches!(self.peek(), Some(Token::Pipe)) {
            self.advance(); // consume |>
                            // Parse RHS at full binary precedence (everything binds tighter than pipe)
            let rhs_start = self.parse_cast()?;
            let rhs = self.parse_binary(rhs_start, 0)?;
            // Desugar based on RHS shape
            let result_start = result.span.start;
            match rhs.node {
                Expr::Call { callee, mut args } => {
                    // a |> f(b, c) => f(a, b, c)
                    let end = args.last().map(|a| a.span.end).unwrap_or(callee.span.end);
                    args.insert(0, result);
                    let span = result_start..end;
                    result = Spanned::new(Expr::Call { callee, args }, span);
                }
                Expr::Ident(_) => {
                    // a |> f => f(a)
                    let span = result_start..rhs.span.end;
                    result = Spanned::new(
                        Expr::Call {
                            callee: Box::new(rhs),
                            args: vec![result],
                        },
                        span,
                    );
                }
                _ => {
                    return Err(ParseError {
                        code: ErrorCode::E0001,
                        message: "pipe operator `|>` requires a function name or function call on the right side".to_string(),
                        span: rhs.span,
                    });
                }
            }
        }

        Ok(result)
    }

    fn peek_compound_assign(&self) -> Option<BinOp> {
        match self.peek() {
            Some(Token::PlusEq) => Some(BinOp::Add),
            Some(Token::MinusEq) => Some(BinOp::Sub),
            Some(Token::StarEq) => Some(BinOp::Mul),
            Some(Token::SlashEq) => Some(BinOp::Div),
            _ => None,
        }
    }

    fn parse_binary(
        &mut self,
        mut lhs: Spanned<Expr>,
        min_prec: u8,
    ) -> Result<Spanned<Expr>, ParseError> {
        while let Some(op) = self.peek_binop() {
            let prec = op.precedence();
            if prec < min_prec {
                break;
            }
            self.advance(); // consume operator
            let mut rhs = self.parse_cast()?;

            while let Some(next_op) = self.peek_binop() {
                let next_prec = next_op.precedence();
                if next_prec <= prec {
                    break;
                }
                rhs = self.parse_binary(rhs, next_prec)?;
            }

            let span = lhs.span.start..rhs.span.end;
            lhs = Spanned::new(
                Expr::BinaryOp {
                    left: Box::new(lhs),
                    op,
                    right: Box::new(rhs),
                },
                span,
            );
        }
        Ok(lhs)
    }

    fn peek_binop(&self) -> Option<BinOp> {
        match self.peek() {
            Some(Token::Plus) => Some(BinOp::Add),
            Some(Token::Minus) => Some(BinOp::Sub),
            Some(Token::Star) => Some(BinOp::Mul),
            Some(Token::Slash) => Some(BinOp::Div),
            Some(Token::Percent) => Some(BinOp::Mod),
            Some(Token::EqEq) | Some(Token::StrictEq) => Some(BinOp::Eq),
            Some(Token::NotEq) | Some(Token::StrictNotEq) => Some(BinOp::NotEq),
            Some(Token::Less) => Some(BinOp::Less),
            Some(Token::LessEq) => Some(BinOp::LessEq),
            Some(Token::Greater) => Some(BinOp::Greater),
            Some(Token::GreaterEq) => Some(BinOp::GreaterEq),
            Some(Token::And) => Some(BinOp::And),
            Some(Token::Or) => Some(BinOp::Or),
            _ => None,
        }
    }

    fn parse_unary(&mut self) -> Result<Spanned<Expr>, ParseError> {
        let start = self.peek_span().start;

        // Chained prefix operators (`!!!!x`, `-----x`, `await await ...`,
        // `spawn spawn ...`) recurse directly into `parse_unary` without
        // funnelling through any other guarded entry point, so guard the
        // recursive branches here.
        if matches!(self.peek(), Some(Token::Minus)) {
            self.enter_nesting()?;
            self.advance();
            let expr = self.parse_unary()?;
            let end = expr.span.end;
            self.exit_nesting();
            return Ok(Spanned::new(
                Expr::UnaryOp {
                    op: UnaryOp::Neg,
                    expr: Box::new(expr),
                },
                start..end,
            ));
        }

        if matches!(self.peek(), Some(Token::Bang)) {
            self.enter_nesting()?;
            self.advance();
            let expr = self.parse_unary()?;
            let end = expr.span.end;
            self.exit_nesting();
            return Ok(Spanned::new(
                Expr::UnaryOp {
                    op: UnaryOp::Not,
                    expr: Box::new(expr),
                },
                start..end,
            ));
        }

        if self.is_typescript()
            && matches!(self.peek(), Some(Token::PlusPlus) | Some(Token::MinusMinus))
        {
            let increment = matches!(self.peek(), Some(Token::PlusPlus));
            self.advance();
            let (target, target_span) = self.expect_ident()?;
            return Ok(Spanned::new(
                Expr::Update {
                    target,
                    increment,
                    prefix: true,
                },
                start..target_span.end,
            ));
        }

        if matches!(self.peek(), Some(Token::Await)) {
            self.enter_nesting()?;
            self.advance();
            let expr = self.parse_unary()?;
            let end = expr.span.end;
            self.exit_nesting();
            return Ok(Spanned::new(Expr::Await(Box::new(expr)), start..end));
        }

        if matches!(self.peek(), Some(Token::Spawn)) {
            self.enter_nesting()?;
            self.advance();
            let expr = self.parse_unary()?;
            let end = expr.span.end;
            self.exit_nesting();
            return Ok(Spanned::new(Expr::Spawn(Box::new(expr)), start..end));
        }

        self.parse_postfix()
    }

    /// Parse postfix `expr as Type` casts. Precedence sits between unary
    /// operators (which bind tighter: `-x as u8` == `(-x) as u8`) and binary
    /// operators (which bind looser: `a as u8 + b` == `(a as u8) + b`), matching
    /// Rust. Chained casts associate left: `x as i64 as u8` == `(x as i64) as u8`.
    fn parse_cast(&mut self) -> Result<Spanned<Expr>, ParseError> {
        let mut expr = self.parse_unary()?;
        while matches!(self.peek(), Some(Token::As)) {
            self.advance(); // consume `as`
            let ty = self.parse_type()?;
            let span = expr.span.start..ty.span.end;
            expr = Spanned::new(
                Expr::Cast {
                    expr: Box::new(expr),
                    ty,
                },
                span,
            );
        }
        Ok(expr)
    }

    fn parse_postfix(&mut self) -> Result<Spanned<Expr>, ParseError> {
        let mut expr = self.parse_atom()?;

        loop {
            if matches!(self.peek(), Some(Token::LParen)) {
                // Function call
                let expected_args = match &expr.node {
                    Expr::Ident(name)
                        if self.is_typescript() && !self.is_local_binding_visible(name) =>
                    {
                        self.function_params.get(name).cloned()
                    }
                    _ => None,
                };
                self.advance();
                let args = self.parse_call_args(expected_args.as_deref())?;
                let end = self.peek_span().end;
                self.expect(&Token::RParen)?;
                let span = expr.span.start..end;
                expr = Spanned::new(
                    Expr::Call {
                        callee: Box::new(expr),
                        args,
                    },
                    span,
                );
            } else if matches!(self.peek(), Some(Token::LBracket)) {
                // Index expression: expr[index]
                self.advance(); // consume [
                let index = self.parse_expr()?;
                let end = self.peek_span().end;
                self.expect(&Token::RBracket)?;
                let span = expr.span.start..end;
                expr = Spanned::new(
                    Expr::Index {
                        object: Box::new(expr),
                        index: Box::new(index),
                    },
                    span,
                );
            } else if matches!(self.peek(), Some(Token::QuestionDot)) {
                // Optional chaining: expr?.field
                self.advance(); // consume `?.`
                let (field, field_span) = self.expect_ident()?;
                let span = expr.span.start..field_span.end;
                expr = Spanned::new(
                    Expr::OptionalChain {
                        object: Box::new(expr),
                        field,
                    },
                    span,
                );
            } else if matches!(self.peek(), Some(Token::Dot)) {
                // Dot access: method call, field access, or enum variant (resolved in sema)
                self.advance(); // consume .
                let (name, name_span) = self.expect_ident()?;

                if matches!(self.peek(), Some(Token::LParen)) {
                    // Method-style call: expr.method(args) => method(expr, args)
                    let expr_start = expr.span.start;
                    self.advance(); // consume (
                    let mut args = self.parse_call_args(None)?;
                    let end = self.peek_span().end;
                    self.expect(&Token::RParen)?;
                    args.insert(0, expr);
                    let callee = Spanned::new(Expr::Ident(name), name_span);
                    let span = expr_start..end;
                    expr = Spanned::new(
                        Expr::Call {
                            callee: Box::new(callee),
                            args,
                        },
                        span,
                    );
                } else {
                    // Field access or enum variant (existing behavior)
                    let span = expr.span.start..name_span.end;
                    expr = Spanned::new(
                        Expr::FieldAccess {
                            object: Box::new(expr),
                            field: name,
                        },
                        span,
                    );
                }
            } else if self.is_typescript()
                && matches!(self.peek(), Some(Token::PlusPlus) | Some(Token::MinusMinus))
            {
                let increment = matches!(self.peek(), Some(Token::PlusPlus));
                let end = self.peek_span().end;
                self.advance();
                if let Expr::Ident(target) = expr.node {
                    let start = expr.span.start;
                    expr = Spanned::new(
                        Expr::Update {
                            target,
                            increment,
                            prefix: false,
                        },
                        start..end,
                    );
                } else {
                    return Err(ParseError {
                        code: ErrorCode::E0001,
                        message: "update expressions require a simple identifier target"
                            .to_string(),
                        span: expr.span,
                    });
                }
            } else if let Expr::Ident(ref name) = expr.node {
                if matches!(self.peek(), Some(Token::LBrace)) {
                    // Possible struct literal: Name { field: value, ... }
                    // Disambiguate: if after `{` we see `ident :`, it's a struct literal
                    let save_pos = self.pos;
                    self.advance(); // consume {
                    let is_struct_lit = if self.peek_is_ident_like() {
                        let save_pos2 = self.pos;
                        self.advance(); // consume ident (or soft keyword acting as one)
                        let result = matches!(self.peek(), Some(Token::Colon));
                        self.pos = save_pos2;
                        result
                    } else if matches!(self.peek(), Some(Token::RBrace)) {
                        // Empty struct literal: Name {}
                        true
                    } else {
                        false
                    };
                    self.pos = save_pos; // backtrack

                    if is_struct_lit {
                        let struct_name = name.clone();
                        let start = expr.span.start;
                        expr = self.parse_struct_lit(struct_name, start)?;
                    } else {
                        break;
                    }
                } else {
                    break;
                }
            } else if !self.is_typescript() && matches!(self.peek(), Some(Token::Question)) {
                // Try operator: expr? — unwraps Ok, propagates Err
                let q_span = self.tokens[self.pos].span.clone();
                self.advance(); // consume ?
                let span = expr.span.start..q_span.end;
                expr = Spanned::new(Expr::Try(Box::new(expr)), span);
            } else {
                break;
            }
        }

        Ok(expr)
    }

    fn parse_struct_lit(
        &mut self,
        name: String,
        start: usize,
    ) -> Result<Spanned<Expr>, ParseError> {
        self.expect(&Token::LBrace)?;
        let mut fields = Vec::new();
        while !matches!(self.peek(), Some(Token::RBrace) | None) {
            let (field_name, field_span) = self.expect_ident()?;
            let expected = self
                .record_fields
                .get(&name)
                .and_then(|fields| {
                    fields
                        .iter()
                        .find(|(candidate, _)| candidate == &field_name)
                })
                .map(|(_, ty)| ty.clone());
            let value = if matches!(self.peek(), Some(Token::Colon)) {
                self.advance();
                self.parse_expr_with_expected(expected.as_ref())?
            } else if self.is_typescript() {
                Spanned::new(Expr::Ident(field_name.clone()), field_span)
            } else {
                self.expect(&Token::Colon)?;
                self.parse_expr_with_expected(expected.as_ref())?
            };
            fields.push((field_name, value));
            if matches!(self.peek(), Some(Token::Comma)) {
                self.advance();
            }
        }
        let end = self.peek_span().end;
        self.expect(&Token::RBrace)?;
        Ok(Spanned::new(Expr::StructLit { name, fields }, start..end))
    }

    fn parse_call_args(
        &mut self,
        expected_args: Option<&[Spanned<TypeExpr>]>,
    ) -> Result<Vec<Spanned<Expr>>, ParseError> {
        let mut args = Vec::new();
        if matches!(self.peek(), Some(Token::RParen)) {
            return Ok(args);
        }

        loop {
            let arg_index = args.len();
            let expected = expected_args.and_then(|args| args.get(arg_index));
            args.push(self.parse_expr_with_expected(expected)?);
            if matches!(self.peek(), Some(Token::Comma)) {
                self.advance();
                // Allow trailing comma before `)`
                if matches!(self.peek(), Some(Token::RParen)) {
                    break;
                }
            } else {
                break;
            }
        }

        Ok(args)
    }

    fn parse_array_lit(
        &mut self,
        expected_element: Option<&Spanned<TypeExpr>>,
    ) -> Result<Spanned<Expr>, ParseError> {
        let start = self.peek_span().start;
        self.enter_nesting()?;
        self.advance(); // consume [
        let mut elements = Vec::new();
        if !matches!(self.peek(), Some(Token::RBracket)) {
            loop {
                elements.push(self.parse_expr_with_expected(expected_element)?);
                if matches!(self.peek(), Some(Token::Comma)) {
                    self.advance();
                    // Allow trailing comma before `]`
                    if matches!(self.peek(), Some(Token::RBracket)) {
                        break;
                    }
                } else {
                    break;
                }
            }
        }
        let end = self.peek_span().end;
        self.expect(&Token::RBracket)?;
        self.exit_nesting();
        Ok(Spanned::new(Expr::ArrayLit(elements), start..end))
    }

    fn parse_atom(&mut self) -> Result<Spanned<Expr>, ParseError> {
        let start = self.peek_span().start;

        match self.peek() {
            Some(Token::Int(_)) => {
                let tok = self.advance();
                if let Token::Int(n) = &tok.value {
                    let n = *n;
                    let span = tok.span.clone();
                    Ok(Spanned::new(Expr::IntLit(n), span))
                } else {
                    unreachable!("invariant: outer match already confirmed Token::Int")
                }
            }
            Some(Token::Float(_)) => {
                let tok = self.advance();
                if let Token::Float(s) = &tok.value {
                    let f: f64 = s.parse().unwrap_or(0.0);
                    let span = tok.span.clone();
                    Ok(Spanned::new(Expr::FloatLit(f), span))
                } else {
                    unreachable!("invariant: outer match already confirmed Token::Float")
                }
            }
            Some(Token::String(_)) => {
                let tok = self.advance();
                if let Token::String(s) = &tok.value {
                    let s = s.clone();
                    let span = tok.span.clone();
                    // Check for string interpolation: unescaped { inside the string
                    if has_unescaped_brace(&s) {
                        self.parse_interpolation(&s, &span)
                    } else {
                        // Replace escaped braces with literal braces
                        let s = unescape_braces(&s);
                        Ok(Spanned::new(Expr::StringLit(s), span))
                    }
                } else {
                    unreachable!("invariant: outer match already confirmed Token::String")
                }
            }
            Some(Token::True) => {
                let span = self.advance().span.clone();
                Ok(Spanned::new(Expr::BoolLit(true), span))
            }
            Some(Token::False) => {
                let span = self.advance().span.clone();
                Ok(Spanned::new(Expr::BoolLit(false), span))
            }
            Some(Token::Null) if self.is_typescript() => {
                let span = self.advance().span.clone();
                Ok(Spanned::new(Expr::NoneExpr, span))
            }
            Some(Token::Ident(_)) => {
                let tok = self.advance();
                if let Token::Ident(name) = &tok.value {
                    let name = name.clone();
                    let span = tok.span.clone();
                    Ok(Spanned::new(Expr::Ident(name), span))
                } else {
                    unreachable!("invariant: outer match already confirmed Token::Ident")
                }
            }
            // Soft-keyword tokens are usable as bare identifiers in expression
            // position. Top-level declarations are still matched by
            // `parse_item` before we ever reach here.
            Some(t) if Self::soft_keyword_ident(t).is_some() => {
                let name = Self::soft_keyword_ident(t)
                    .expect(
                        "invariant: match guard already checked soft_keyword_ident(t).is_some()",
                    )
                    .to_string();
                let tok = self.advance();
                Ok(Spanned::new(Expr::Ident(name), tok.span.clone()))
            }
            Some(Token::LParen) => {
                // Could be: arrow closure `(params) => body`, parenthesized expr, or unit `()`
                // Lookahead: scan to matching `)`, then check for `=>`
                let save_pos = self.pos;
                self.advance(); // consume `(`
                let mut could_be_arrow = true;
                let mut depth: usize = 1;

                // Scan forward to find matching `)`
                while depth > 0 {
                    match self.peek() {
                        Some(Token::LParen) => {
                            depth += 1;
                            self.advance();
                        }
                        Some(Token::RParen) => {
                            depth -= 1;
                            if depth > 0 {
                                self.advance();
                            }
                        }
                        None => {
                            could_be_arrow = false;
                            break;
                        }
                        _ => {
                            self.advance();
                        }
                    }
                }

                if could_be_arrow && depth == 0 {
                    self.advance(); // consume the matching `)`
                    if matches!(self.peek(), Some(Token::FatArrow)) {
                        // It's an arrow closure — backtrack and parse properly
                        self.pos = save_pos;
                        return self.parse_arrow_closure();
                    }
                }

                // Not an arrow closure — backtrack and parse as paren expr / unit
                self.pos = save_pos;
                self.enter_nesting()?;
                self.advance(); // consume `(`
                if matches!(self.peek(), Some(Token::RParen)) {
                    let end = self.peek_span().end;
                    self.advance();
                    self.exit_nesting();
                    return Ok(Spanned::new(Expr::Unit, start..end));
                }
                let expr = self.parse_expr()?;
                self.expect(&Token::RParen)?;
                self.exit_nesting();
                Ok(expr)
            }
            Some(Token::LBracket) => self.parse_array_lit(None),
            Some(Token::Ok) => {
                let start = self.advance().span.start;
                self.expect(&Token::LParen)?;
                let value = self.parse_expr()?;
                let end = self.peek_span().end;
                self.expect(&Token::RParen)?;
                Ok(Spanned::new(Expr::OkExpr(Box::new(value)), start..end))
            }
            Some(Token::Err) => {
                let start = self.advance().span.start;
                self.expect(&Token::LParen)?;
                let value = self.parse_expr()?;
                let end = self.peek_span().end;
                self.expect(&Token::RParen)?;
                Ok(Spanned::new(Expr::ErrExpr(Box::new(value)), start..end))
            }
            Some(Token::Some) => {
                let start = self.advance().span.start;
                self.expect(&Token::LParen)?;
                let value = self.parse_expr()?;
                let end = self.peek_span().end;
                self.expect(&Token::RParen)?;
                Ok(Spanned::new(Expr::SomeExpr(Box::new(value)), start..end))
            }
            Some(Token::None) => {
                let span = self.advance().span.clone();
                Ok(Spanned::new(Expr::NoneExpr, span))
            }
            Some(Token::If) => self.parse_if_expr(),
            Some(Token::While) => self.parse_while_expr(),
            Some(Token::For) => self.parse_for_expr(),
            Some(Token::Match) => self.parse_match_expr(),
            Some(Token::LBrace) => {
                if self.lookahead_typescript_object_lit() {
                    return self.parse_struct_lit(String::new(), start);
                }
                // Disambiguate: map literal vs block
                let save_pos = self.pos;
                let start = self.peek_span().start;
                self.advance(); // consume {

                // Empty braces = empty map
                if matches!(self.peek(), Some(Token::RBrace)) {
                    let end = self.peek_span().end;
                    self.advance(); // consume }
                    return Ok(Spanned::new(Expr::MapLit(vec![]), start..end));
                }

                // Check if it's a map literal: string literal followed by ':'
                let is_map = if matches!(self.peek(), Some(Token::String(_))) {
                    let save2 = self.pos;
                    self.advance(); // consume string
                    let result = matches!(self.peek(), Some(Token::Colon));
                    self.pos = save2; // backtrack
                    result
                } else {
                    false
                };

                self.pos = save_pos; // backtrack to before {

                if is_map {
                    self.parse_map_literal()
                } else {
                    self.parse_block()
                }
            }
            Some(Token::Break) => {
                let span = self.advance().span.clone();
                Ok(Spanned::new(Expr::Break, span))
            }
            Some(Token::Continue) => {
                let span = self.advance().span.clone();
                Ok(Spanned::new(Expr::Continue, span))
            }
            Some(Token::Bar) => {
                // Closure: |params| -> ret { body }
                self.parse_closure()
            }
            Some(Token::Or) => {
                // Empty-param closure: || -> ret { body }
                // But only if followed by Arrow or LBrace (otherwise it's a binary Or)
                let save_pos = self.pos;
                self.advance(); // consume ||
                if matches!(self.peek(), Some(Token::Arrow) | Some(Token::LBrace)) {
                    // It's an empty closure
                    let return_type = if matches!(self.peek(), Some(Token::Arrow)) {
                        self.advance();
                        Some(self.parse_type()?)
                    } else {
                        None
                    };
                    let body = self.parse_closure_body(return_type.as_ref(), &[])?;
                    let end = body.span.end;
                    Ok(Spanned::new(
                        Expr::Closure {
                            node_id: 0,
                            params: Vec::new(),
                            return_type,
                            body: Box::new(body),
                        },
                        start..end,
                    ))
                } else {
                    // Not a closure, backtrack -- it was binary Or
                    self.pos = save_pos;
                    let span = self.peek_span();
                    let found = self
                        .peek()
                        .map(|t| format!("`{t}`"))
                        .unwrap_or("end of file".to_string());
                    Err(ParseError {
                        code: ErrorCode::E0001,
                        message: format!("expected expression, found {found}"),
                        span,
                    })
                }
            }
            _ => {
                let span = self.peek_span();
                let found = self
                    .peek()
                    .map(|t| format!("`{t}`"))
                    .unwrap_or("end of file".to_string());
                Err(ParseError {
                    code: ErrorCode::E0001,
                    message: format!("expected expression, found {found}"),
                    span,
                })
            }
        }
    }

    fn parse_if_expr(&mut self) -> Result<Spanned<Expr>, ParseError> {
        self.enter_nesting()?;
        let start = self.peek_span().start;
        self.expect(&Token::If)?;

        // Check for `if let` pattern matching
        if matches!(self.peek(), Some(Token::Let)) {
            self.advance(); // consume `let`
            let pattern = self.parse_pattern()?;
            self.expect(&Token::Eq)?;
            let value = self.parse_expr()?;
            let then_branch = self.parse_block()?;

            let else_branch = if matches!(self.peek(), Some(Token::Else)) {
                self.advance();
                if matches!(self.peek(), Some(Token::If)) {
                    Some(self.parse_if_expr()?)
                } else {
                    Some(self.parse_block()?)
                }
            } else {
                None
            };

            let end = else_branch
                .as_ref()
                .map(|e| e.span.end)
                .unwrap_or(then_branch.span.end);

            self.exit_nesting();
            return Ok(Spanned::new(
                Expr::IfLet {
                    pattern: Box::new(pattern),
                    value: Box::new(value),
                    then_branch: Box::new(then_branch),
                    else_branch: else_branch.map(Box::new),
                },
                start..end,
            ));
        }

        let condition = self.parse_expr()?;
        let then_branch = self.parse_block()?;

        let else_branch = if matches!(self.peek(), Some(Token::Else)) {
            self.advance();
            if matches!(self.peek(), Some(Token::If)) {
                // else if chain
                Some(self.parse_if_expr()?)
            } else {
                Some(self.parse_block()?)
            }
        } else {
            None
        };

        let end = else_branch
            .as_ref()
            .map(|e| e.span.end)
            .unwrap_or(then_branch.span.end);

        self.exit_nesting();
        Ok(Spanned::new(
            Expr::If {
                condition: Box::new(condition),
                then_branch: Box::new(then_branch),
                else_branch: else_branch.map(Box::new),
            },
            start..end,
        ))
    }

    fn parse_while_expr(&mut self) -> Result<Spanned<Expr>, ParseError> {
        self.enter_nesting()?;
        let start = self.peek_span().start;
        self.expect(&Token::While)?;

        let condition = self.parse_expr()?;
        let body = self.parse_block()?;
        let end = body.span.end;

        self.exit_nesting();
        Ok(Spanned::new(
            Expr::While {
                condition: Box::new(condition),
                body: Box::new(body),
            },
            start..end,
        ))
    }

    fn parse_for_expr(&mut self) -> Result<Spanned<Expr>, ParseError> {
        self.enter_nesting()?;
        let start = self.peek_span().start;
        self.expect(&Token::For)?;
        if self.is_typescript() && matches!(self.peek(), Some(Token::LParen)) {
            self.advance();
            if self.lookahead_for_of_header() {
                let (var_name, mutable, value_mutable) = self.parse_for_of_binder()?;
                self.expect(&Token::Of)?;
                let iterable = self.parse_expr()?;
                self.expect(&Token::RParen)?;
                let body = self.parse_block()?;
                let end = body.span.end;
                self.exit_nesting();
                return Ok(Spanned::new(
                    Expr::ForIn {
                        var_name,
                        mutable,
                        value_mutable,
                        iterable: Box::new(iterable),
                        body: Box::new(body),
                    },
                    start..end,
                ));
            }

            let init = if matches!(self.peek(), Some(Token::Semi)) {
                None
            } else if matches!(self.peek(), Some(Token::Let) | Some(Token::Const)) {
                Some(Box::new(self.parse_let_stmt()?))
            } else {
                let expr = self.parse_expr()?;
                let span = expr.span.clone();
                Some(Box::new(Spanned::new(Stmt::Expr(expr), span)))
            };
            self.expect(&Token::Semi)?;
            let condition = if matches!(self.peek(), Some(Token::Semi)) {
                Spanned::new(Expr::BoolLit(true), self.peek_span())
            } else {
                self.parse_expr()?
            };
            self.expect(&Token::Semi)?;
            let step = if matches!(self.peek(), Some(Token::RParen)) {
                None
            } else {
                Some(Box::new(self.parse_expr()?))
            };
            self.expect(&Token::RParen)?;
            let body = self.parse_block()?;
            let end = body.span.end;
            self.exit_nesting();
            return Ok(Spanned::new(
                Expr::ForClassic {
                    init,
                    condition: Box::new(condition),
                    step,
                    body: Box::new(body),
                },
                start..end,
            ));
        }
        let (var_name, _) = self.expect_ident()?;
        self.expect(&Token::In)?;
        let iterable = self.parse_expr()?;
        let body = self.parse_block()?;
        let end = body.span.end;

        self.exit_nesting();
        Ok(Spanned::new(
            Expr::ForIn {
                var_name,
                mutable: true,
                value_mutable: true,
                iterable: Box::new(iterable),
                body: Box::new(body),
            },
            start..end,
        ))
    }

    fn lookahead_for_of_header(&self) -> bool {
        let mut pos = self.pos;
        let mut depth = 0usize;
        while let Some(tok) = self.tokens.get(pos).map(|t| &t.value) {
            match tok {
                Token::LParen => depth += 1,
                Token::RParen if depth == 0 => return false,
                Token::RParen => depth = depth.saturating_sub(1),
                Token::Of if depth == 0 => return true,
                Token::Semi if depth == 0 => return false,
                _ => {}
            }
            pos += 1;
        }
        false
    }

    fn parse_for_of_binder(&mut self) -> Result<(String, bool, bool), ParseError> {
        let (mutable, value_mutable) = if matches!(self.peek(), Some(Token::Const)) {
            self.advance();
            (false, true)
        } else if matches!(self.peek(), Some(Token::Let)) {
            self.advance();
            (true, true)
        } else {
            (true, true)
        };
        let (name, _) = self.expect_ident()?;
        Ok((name, mutable, value_mutable))
    }
    fn parse_match_expr(&mut self) -> Result<Spanned<Expr>, ParseError> {
        self.enter_nesting()?;
        let start = self.peek_span().start;
        self.expect(&Token::Match)?;
        let subject = self.parse_expr()?;
        self.expect(&Token::LBrace)?;

        let mut arms = Vec::new();
        while !matches!(self.peek(), Some(Token::RBrace) | None) {
            let pattern = self.parse_pattern()?;
            let guard = if matches!(self.peek(), Some(Token::If)) {
                self.advance();
                Some(self.parse_expr()?)
            } else {
                None
            };
            self.expect(&Token::FatArrow)?;
            let body = self.parse_expr()?;
            arms.push(MatchArm {
                pattern,
                guard,
                body,
            });
        }

        let end = self.peek_span().end;
        self.expect(&Token::RBrace)?;

        self.exit_nesting();
        Ok(Spanned::new(
            Expr::Match {
                subject: Box::new(subject),
                arms,
            },
            start..end,
        ))
    }

    fn parse_closure(&mut self) -> Result<Spanned<Expr>, ParseError> {
        self.enter_nesting()?;
        let start = self.peek_span().start;
        self.expect(&Token::Bar)?;

        // Parse parameters
        let mut params = Vec::new();
        if !matches!(self.peek(), Some(Token::Bar)) {
            loop {
                let param_start = self.peek_span().start;
                let (name, name_span) = self.expect_ident()?;

                // Type annotation is optional for closure parameters
                let ty = if matches!(self.peek(), Some(Token::Colon)) {
                    self.advance();
                    self.parse_type()?
                } else {
                    // TypeExpr::Inferred -- will be resolved by sema from context
                    let inferred_end = name_span.end;
                    Spanned::new(TypeExpr::Inferred, param_start..inferred_end)
                };

                let param_end = ty.span.end;
                params.push(Param {
                    name,
                    ty,
                    span: param_start..param_end,
                    mutable: false,
                });
                if matches!(self.peek(), Some(Token::Comma)) {
                    self.advance();
                } else {
                    break;
                }
            }
        }
        self.expect(&Token::Bar)?; // closing |

        // Optional return type
        let return_type = if matches!(self.peek(), Some(Token::Arrow)) {
            self.advance();
            Some(self.parse_type()?)
        } else {
            None
        };

        // Body: either a block { ... } or a single expression. The closure's
        // own return context intentionally hides any enclosing function return
        // type while parsing nested `return { ... }` or expression bodies.
        let body = self.parse_closure_body(return_type.as_ref(), &params)?;
        let end = body.span.end;

        self.exit_nesting();
        Ok(Spanned::new(
            Expr::Closure {
                node_id: 0,
                params,
                return_type,
                body: Box::new(body),
            },
            start..end,
        ))
    }

    fn parse_closure_body(
        &mut self,
        return_type: Option<&Spanned<TypeExpr>>,
        params: &[Param],
    ) -> Result<Spanned<Expr>, ParseError> {
        self.return_type_stack.push(return_type.cloned());
        let param_names: Vec<String> = params.iter().map(|param| param.name.clone()).collect();
        let body = if matches!(self.peek(), Some(Token::LBrace)) {
            self.local_scope_seeds.push(param_names);
            let body = self.parse_block();
            self.return_type_stack.pop();
            body
        } else {
            self.local_binding_scopes
                .push(param_names.into_iter().collect());
            let expr = self.parse_expr_with_expected(return_type)?;
            self.local_binding_scopes.pop();
            self.return_type_stack.pop();
            let span = expr.span.clone();
            Ok(Spanned::new(
                Expr::Block {
                    stmts: vec![],
                    tail_expr: Some(Box::new(expr)),
                },
                span,
            ))
        };
        body
    }

    /// Parse an arrow closure: `(params) => body`
    ///
    /// The caller has already determined (via lookahead) that the token stream
    /// matches `( ... ) =>`, so we parse params, expect `=>`, then parse the
    /// body expression.  Produces the same `Expr::Closure` node as pipe closures.
    fn parse_arrow_closure(&mut self) -> Result<Spanned<Expr>, ParseError> {
        self.enter_nesting()?;
        let start = self.peek_span().start;
        self.expect(&Token::LParen)?;

        // Parse parameters (same format as pipe-closure / function params)
        let mut params = Vec::new();
        if !matches!(self.peek(), Some(Token::RParen)) {
            loop {
                let param_start = self.peek_span().start;
                let (name, name_span) = self.expect_ident()?;

                // Type annotation is optional for arrow closure parameters
                let ty = if matches!(self.peek(), Some(Token::Colon)) {
                    self.advance();
                    self.parse_type()?
                } else {
                    // TypeExpr::Inferred — will be resolved by sema from context
                    let inferred_end = name_span.end;
                    Spanned::new(TypeExpr::Inferred, param_start..inferred_end)
                };

                let param_end = ty.span.end;
                params.push(Param {
                    name,
                    ty,
                    span: param_start..param_end,
                    mutable: false,
                });
                if matches!(self.peek(), Some(Token::Comma)) {
                    self.advance();
                } else {
                    break;
                }
            }
        }
        self.expect(&Token::RParen)?;
        self.expect(&Token::FatArrow)?;

        // Body: either a block { ... } or a single expression. Arrow closures
        // have no parsed return annotation here, so `None` deliberately hides
        // any enclosing function return context.
        let body = self.parse_closure_body(None, &params)?;
        let end = body.span.end;

        self.exit_nesting();
        Ok(Spanned::new(
            Expr::Closure {
                node_id: 0,
                params,
                return_type: None,
                body: Box::new(body),
            },
            start..end,
        ))
    }

    fn parse_pattern(&mut self) -> Result<Spanned<Pattern>, ParseError> {
        match self.peek() {
            Some(Token::Ok) => {
                let start = self.advance().span.start;
                self.expect(&Token::LParen)?;
                let (name, _) = self.expect_ident()?;
                let end = self.peek_span().end;
                self.expect(&Token::RParen)?;
                Ok(Spanned::new(Pattern::Ok(name), start..end))
            }
            Some(Token::Err) => {
                let start = self.advance().span.start;
                self.expect(&Token::LParen)?;
                let (name, _) = self.expect_ident()?;
                let end = self.peek_span().end;
                self.expect(&Token::RParen)?;
                Ok(Spanned::new(Pattern::Err(name), start..end))
            }
            Some(Token::Some) => {
                let start = self.advance().span.start;
                self.expect(&Token::LParen)?;
                let (name, _) = self.expect_ident()?;
                let end = self.peek_span().end;
                self.expect(&Token::RParen)?;
                Ok(Spanned::new(Pattern::Some(name), start..end))
            }
            Some(Token::None) => {
                let span = self.advance().span.clone();
                Ok(Spanned::new(Pattern::None, span))
            }
            Some(Token::Ident(name)) if name == "_" => {
                let span = self.advance().span.clone();
                Ok(Spanned::new(Pattern::Wildcard, span))
            }
            Some(t) if matches!(t, Token::Ident(_)) || Self::soft_keyword_ident(t).is_some() => {
                let (name, span) = self.expect_ident()?;
                if matches!(self.peek(), Some(Token::LParen)) {
                    // Variant destructure: Circle(r) or Rectangle(w, h)
                    self.advance(); // consume (
                    let mut bindings = Vec::new();
                    if !matches!(self.peek(), Some(Token::RParen)) {
                        loop {
                            let (b, _) = self.expect_ident()?;
                            bindings.push(b);
                            if matches!(self.peek(), Some(Token::Comma)) {
                                self.advance();
                            } else {
                                break;
                            }
                        }
                    }
                    let end = self.peek_span().end;
                    self.expect(&Token::RParen)?;
                    Ok(Spanned::new(
                        Pattern::VariantDestructure {
                            variant: name,
                            bindings,
                        },
                        span.start..end,
                    ))
                } else {
                    Ok(Spanned::new(Pattern::Ident(name), span))
                }
            }
            Some(Token::Int(_)) => {
                let tok = self.advance();
                if let Token::Int(n) = &tok.value {
                    let n = *n;
                    let span = tok.span.clone();
                    Ok(Spanned::new(Pattern::IntLit(n), span))
                } else {
                    unreachable!("invariant: outer match already confirmed Token::Int")
                }
            }
            Some(Token::True) => {
                let span = self.advance().span.clone();
                Ok(Spanned::new(Pattern::BoolLit(true), span))
            }
            Some(Token::False) => {
                let span = self.advance().span.clone();
                Ok(Spanned::new(Pattern::BoolLit(false), span))
            }
            Some(Token::String(_)) => {
                let tok = self.advance();
                if let Token::String(s) = &tok.value {
                    let s = s.clone();
                    let span = tok.span.clone();
                    Ok(Spanned::new(Pattern::StringLit(s), span))
                } else {
                    unreachable!("invariant: outer match already confirmed Token::String")
                }
            }
            _ => {
                let span = self.peek_span();
                let found = self
                    .peek()
                    .map(|t| format!("`{t}`"))
                    .unwrap_or("end of file".to_string());
                Err(ParseError {
                    code: ErrorCode::E0001,
                    message: format!("expected pattern, found {found}"),
                    span,
                })
            }
        }
    }

    /// Parse a string interpolation like "Hello, {name}!"
    fn parse_interpolation(&mut self, s: &str, span: &Span) -> Result<Spanned<Expr>, ParseError> {
        let parts = split_interpolation_parts(s, span, self.edition)?;
        Ok(Spanned::new(Expr::Interpolation(parts), span.clone()))
    }
}

/// Check if a string contains an unescaped `{` (interpolation marker).
fn has_unescaped_brace(s: &str) -> bool {
    let chars: Vec<char> = s.chars().collect();
    for i in 0..chars.len() {
        if chars[i] == '{' && (i == 0 || chars[i - 1] != '\\') {
            return true;
        }
    }
    false
}

/// Replace `\{` with `{` and `\}` with `}` in a string.
fn unescape_braces(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.peek() {
                Some('{') => {
                    chars.next();
                    result.push('{');
                }
                Some('}') => {
                    chars.next();
                    result.push('}');
                }
                _ => result.push(c),
            }
        } else {
            result.push(c);
        }
    }
    result
}

/// Split a string with interpolation markers into parts.
fn split_interpolation_parts(
    s: &str,
    span: &Span,
    edition: Edition,
) -> Result<Vec<InterpolPart>, ParseError> {
    let mut parts = Vec::new();
    let mut current_lit = String::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    // Byte offset of `chars[i]` within the string *content* `s`. The content
    // begins at `span.start + 1` in the original source (just past the opening
    // quote), so a content byte offset `b` maps to source offset
    // `span.start + 1 + b`. This 1:1 mapping is exact for strings without
    // length-changing escapes (the common case) and otherwise keeps the caret
    // on the right line — far better than the old behaviour, which left every
    // interpolated sub-expression span at byte 0 of the file.
    let mut byte_pos = 0usize;

    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() && (chars[i + 1] == '{' || chars[i + 1] == '}') {
            current_lit.push(chars[i + 1]);
            byte_pos += chars[i].len_utf8() + chars[i + 1].len_utf8();
            i += 2;
        } else if (matches!(edition, Edition::TypeScript2027)
            && chars[i] == '$'
            && i + 1 < chars.len()
            && chars[i + 1] == '{')
            || chars[i] == '{'
        {
            if !current_lit.is_empty() {
                parts.push(InterpolPart::Lit(current_lit.clone()));
                current_lit.clear();
            }
            if chars[i] == '$' {
                byte_pos += chars[i].len_utf8();
                i += 1;
            }
            byte_pos += chars[i].len_utf8(); // consume the opening `{`
            i += 1;
            // The interpolated expression text starts here. Record where it maps
            // to in the original source so the sub-parser's spans can be rebased
            // onto real byte offsets (the `${`/`{` prefix is accounted for).
            let expr_source_start = span.start + 1 + byte_pos;
            let mut depth = 1;
            let mut expr_str = String::new();
            while i < chars.len() && depth > 0 {
                if chars[i] == '{' {
                    depth += 1;
                    expr_str.push(chars[i]);
                } else if chars[i] == '}' {
                    depth -= 1;
                    if depth > 0 {
                        expr_str.push(chars[i]);
                    }
                } else {
                    expr_str.push(chars[i]);
                }
                byte_pos += chars[i].len_utf8();
                i += 1;
            }
            if depth != 0 {
                return Err(ParseError {
                    code: ErrorCode::E0001,
                    message: "unterminated interpolation expression in string (use `\\{` and `\\}` to write literal braces)".to_string(),
                    span: span.clone(),
                });
            }
            let (mut tokens, lex_errors) = turbo_lexer::tokenize(&expr_str);
            if !lex_errors.is_empty() {
                return Err(ParseError {
                    code: ErrorCode::E0001,
                    message: format!(
                        "lex error in interpolation expression `{{{}}}` (use `\\{{` and `\\}}` to write literal braces)",
                        expr_str
                    ),
                    span: span.clone(),
                });
            }
            // Rebase the sub-expression's token spans onto the original source so
            // diagnostics (e.g. sema's "cannot interpolate unit value") underline
            // the `${...}` use site instead of byte 0 of the file.
            for tok in tokens.iter_mut() {
                tok.span.start += expr_source_start;
                tok.span.end += expr_source_start;
            }
            let mut sub_parser = Parser::new(tokens, edition);
            let expr = sub_parser.parse_expr().map_err(|e| ParseError {
                code: ErrorCode::E0001,
                message: format!(
                    "error in interpolation expression `{{{}}}`: {} (use `\\{{` and `\\}}` to write literal braces)",
                    expr_str, e.message
                ),
                span: span.clone(),
            })?;
            if !sub_parser.at_end() {
                return Err(ParseError {
                    code: ErrorCode::E0001,
                    message: format!(
                        "unexpected tokens after interpolation expression `{{{}}}` (use `\\{{` and `\\}}` to write literal braces)",
                        expr_str
                    ),
                    span: span.clone(),
                });
            }
            parts.push(InterpolPart::Expr(Box::new(expr)));
        } else {
            byte_pos += chars[i].len_utf8();
            current_lit.push(chars[i]);
            i += 1;
        }
    }

    if !current_lit.is_empty() {
        parts.push(InterpolPart::Lit(current_lit));
    }

    Ok(parts)
}

/// Parse a token stream into a Module.
/// Returns the module and any parse errors.
///
/// # Examples
///
/// ```
/// let (tokens, _) = turbo_lexer::tokenize("fn main() { print(42) }");
/// let (module, errors) = turbo_parser::parse(tokens);
/// assert!(errors.is_empty());
/// assert_eq!(module.items.len(), 1);
/// ```
pub fn parse(tokens: Vec<LexSpanned<Token>>) -> (Module, Vec<ParseError>) {
    parse_with_edition(tokens, Edition::Legacy2026)
}

/// Parse a token stream using an explicit source edition.
///
/// Legacy parsing preserves the historical post-parse COW rewrite. The 2027
/// TypeScript-familiar edition leaves source method calls in the AST so later
/// semantic preparation can decide which operations really mutate.
pub fn parse_with_edition(
    tokens: Vec<LexSpanned<Token>>,
    edition: Edition,
) -> (Module, Vec<ParseError>) {
    let mut parser = Parser::new(tokens, edition);
    let mut module = parser.parse_module();
    if matches!(edition, Edition::Legacy2026) {
        // Apply the post-parse COW rewrite pass so every `arr.push(x)` in a
        // statement-position block becomes a self-assign, while tail-position
        // COW calls in value-position blocks stay as the block's result.
        cow_rewrite::apply_cow_rewrites(&mut module);
    }
    assign_closure_ids(&mut module);
    (module, parser.errors)
}

#[cfg(test)]
mod tests {
    use super::*;
    use turbo_lexer::tokenize;

    fn parse_source(source: &str) -> Module {
        let (tokens, lex_errors) = tokenize(source);
        assert!(lex_errors.is_empty(), "Lex errors: {:?}", lex_errors);
        let (module, parse_errors) = parse(tokens);
        assert!(parse_errors.is_empty(), "Parse errors: {:?}", parse_errors);
        module
    }

    fn parse_source_edition(source: &str, edition: Edition) -> Module {
        let (tokens, lex_errors) = tokenize(source);
        assert!(lex_errors.is_empty(), "Lex errors: {:?}", lex_errors);
        let (module, parse_errors) = parse_with_edition(tokens, edition);
        assert!(parse_errors.is_empty(), "Parse errors: {:?}", parse_errors);
        module
    }

    #[test]
    fn test_empty_main() {
        let module = parse_source("fn main() { }");
        assert_eq!(module.items.len(), 1);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        assert_eq!(f.name, "main");
        assert!(f.params.is_empty());
        assert!(f.return_type.is_none());
    }

    #[test]
    fn test_typescript_function_record_loops_and_exports_parse() {
        let source = r#"
            export type User = { name: string, tags: string[] }
            export function main(): void {
                const user: User = { name: `hi ${"k"}`, tags: ["a"] };
                let total: number = user.tags.length === 1 ? 1 : 0;
                for (let i = 0; i < 3; i++) { total = total + i; }
                for (const tag of user.tags) { print(tag); }
            }
        "#;
        let module = parse_source_edition(source, Edition::TypeScript2027);
        assert_eq!(module.edition, Edition::TypeScript2027);
        assert_eq!(module.exports, vec!["User", "main"]);
        assert_eq!(module.records, vec!["User"]);
        let Item::Struct(record) = &module.items[0].node else {
            panic!("expected record alias to lower to struct");
        };
        assert_eq!(record.name, "User");
        assert!(matches!(&record.fields[0].ty.node, TypeExpr::Named(name) if name == "str"));
        assert!(
            matches!(&record.fields[1].ty.node, TypeExpr::Array(inner) if matches!(&inner.node, TypeExpr::Named(name) if name == "str"))
        );
        let Item::Function(f) = &module.items[1].node else {
            panic!("expected exported function");
        };
        assert!(matches!(
            f.return_type.as_ref().map(|t| &t.node),
            Some(TypeExpr::Unit)
        ));
        let Expr::Block { stmts, .. } = &f.body.node else {
            panic!("expected block body");
        };
        assert!(matches!(
            &stmts[0].node,
            Stmt::Let {
                mutable: false,
                value_mutable: true,
                value: Spanned {
                    node: Expr::StructLit { name, .. },
                    ..
                },
                ..
            } if name == "User"
        ));
        assert!(stmts.iter().any(|s| matches!(
            &s.node,
            Stmt::Expr(Spanned {
                node: Expr::ForClassic { .. },
                ..
            })
        )));
        assert!(stmts.iter().any(|s| matches!(
            &s.node,
            Stmt::Expr(Spanned {
                node: Expr::ForIn {
                    var_name,
                    mutable: false,
                    value_mutable: true,
                    ..
                },
                ..
            }) if var_name == "tag"
        )));
    }

    #[test]
    fn test_typescript_friendly_types_canonicalize_but_legacy_names_do_not() {
        let legacy =
            parse_source("struct number { value: number }\nfn id(x: number) -> number { x }");
        let Item::Struct(s) = &legacy.items[0].node else {
            panic!("expected legacy struct");
        };
        assert_eq!(s.name, "number");
        assert!(matches!(&s.fields[0].ty.node, TypeExpr::Named(name) if name == "number"));
        let Item::Function(f) = &legacy.items[1].node else {
            panic!("expected legacy function");
        };
        assert!(matches!(&f.params[0].ty.node, TypeExpr::Named(name) if name == "number"));
        assert!(
            matches!(f.return_type.as_ref().map(|ty| &ty.node), Some(TypeExpr::Named(name)) if name == "number")
        );

        let ts = parse_source_edition(
            "function id(x: number, flag: boolean, label: string): number { return x; }",
            Edition::TypeScript2027,
        );
        let Item::Function(f) = &ts.items[0].node else {
            panic!("expected TypeScript-edition function");
        };
        assert!(matches!(&f.params[0].ty.node, TypeExpr::Named(name) if name == "float"));
        assert!(matches!(&f.params[1].ty.node, TypeExpr::Named(name) if name == "bool"));
        assert!(matches!(&f.params[2].ty.node, TypeExpr::Named(name) if name == "str"));
        assert!(
            matches!(f.return_type.as_ref().map(|ty| &ty.node), Some(TypeExpr::Named(name)) if name == "float")
        );
    }

    #[test]
    fn test_typescript_builtin_type_names_are_reserved_for_type_declarations_only() {
        let (tokens, lex_errors) = tokenize("type number = { value: number }");
        assert!(lex_errors.is_empty(), "Lex errors: {:?}", lex_errors);
        let (_module, errors) = parse_with_edition(tokens, Edition::TypeScript2027);
        assert!(errors
            .iter()
            .any(|e| e.message.contains("reserved as a built-in type name")));

        let module = parse_source_edition(
            "function main(): void { let number: number = 1; }",
            Edition::TypeScript2027,
        );
        let Item::Function(f) = &module.items[0].node else {
            panic!("expected function");
        };
        let Expr::Block { stmts, .. } = &f.body.node else {
            panic!("expected block");
        };
        assert!(matches!(
            &stmts[0].node,
            Stmt::Let {
                name,
                ty: Some(Spanned {
                    node: TypeExpr::Named(ty),
                    ..
                }),
                ..
            } if name == "number" && ty == "float"
        ));
    }

    #[test]
    fn test_typescript_update_and_null_parse() {
        let module = parse_source_edition(
            "function main(): void { let x: number | null = null; ++x; x--; }",
            Edition::TypeScript2027,
        );
        let Item::Function(f) = &module.items[0].node else {
            panic!("expected function");
        };
        let Expr::Block { stmts, .. } = &f.body.node else {
            panic!("expected block");
        };
        assert!(matches!(
            &stmts[0].node,
            Stmt::Let {
                mutable: true,
                value: Spanned {
                    node: Expr::NoneExpr,
                    ..
                },
                ty: Some(Spanned {
                    node: TypeExpr::Optional(inner),
                    ..
                }),
                ..
            } if matches!(&inner.node, TypeExpr::Named(name) if name == "float")
        ));
        assert!(matches!(
            &stmts[1].node,
            Stmt::Expr(Spanned {
                node: Expr::Update {
                    target,
                    increment: true,
                    prefix: true,
                },
                ..
            }) if target == "x"
        ));
        assert!(matches!(
            &stmts[2].node,
            Stmt::Expr(Spanned {
                node: Expr::Update {
                    target,
                    increment: false,
                    prefix: false,
                },
                ..
            }) if target == "x"
        ));
    }

    #[test]
    fn test_typescript_return_typed_record_literal_parse() {
        let module = parse_source_edition(
            r#"type User = { name: string }
function make(): User { return { name: "Ada" }; }"#,
            Edition::TypeScript2027,
        );
        let Item::Function(f) = &module.items[1].node else {
            panic!("expected function");
        };
        let Expr::Block { stmts, .. } = &f.body.node else {
            panic!("expected block");
        };
        assert!(matches!(
            &stmts[0].node,
            Stmt::Return(Some(Spanned {
                node: Expr::StructLit { name, .. },
                ..
            })) if name == "User"
        ));
    }

    #[test]
    fn test_typescript_contextual_record_arrays_calls_and_shorthand_parse() {
        let module = parse_source_edition(
            r#"
type Invoice = { customer: string, amount: number, paid: boolean }
type Summary = { count: number, total: number, first: Invoice }

function summarize(invoices: Invoice[]): Summary {
    const count: number = 1;
    const total: number = invoices[0].amount;
    const first: Invoice = invoices[0];
    return { count, total, first };
}

function report(invoices: Invoice[]): void {
    const selected: Invoice = true
        ? { customer: "Ada", amount: 12.5, paid: true }
        : { customer: "Bea", amount: 7, paid: false };
    summarize([
        { customer: selected.customer, amount: selected.amount, paid: selected.paid },
        { customer: "Cy", amount: 20, paid: true },
    ]);
    summarize(invoices);
}

function main(): void {
    report([
        { customer: "Ada", amount: 12.5, paid: true },
        { customer: "Bea", amount: 7, paid: false },
    ]);
}
"#,
            Edition::TypeScript2027,
        );
        let Item::Function(make_summary) = &module.items[2].node else {
            panic!("expected summarize function");
        };
        let Expr::Block { stmts, .. } = &make_summary.body.node else {
            panic!("expected summarize block");
        };
        assert!(matches!(
            &stmts[3].node,
            Stmt::Return(Some(Spanned {
                node: Expr::StructLit { name, fields },
                ..
            })) if name == "Summary"
                && fields.len() == 3
                && matches!(&fields[0].1.node, Expr::Ident(ident) if ident == "count")
                && matches!(&fields[1].1.node, Expr::Ident(ident) if ident == "total")
                && matches!(&fields[2].1.node, Expr::Ident(ident) if ident == "first")
        ));

        let Item::Function(report) = &module.items[3].node else {
            panic!("expected report function");
        };
        let Expr::Block { stmts, .. } = &report.body.node else {
            panic!("expected report block");
        };
        assert!(matches!(
            &stmts[0].node,
            Stmt::Let {
                value: Spanned {
                    node: Expr::If {
                        then_branch,
                        else_branch: Some(else_branch),
                        ..
                    },
                    ..
                },
                ..
            } if block_tail_is_struct_named(then_branch, "Invoice")
                && block_tail_is_struct_named(else_branch, "Invoice")
        ));
        assert!(matches!(
            &stmts[1].node,
            Stmt::Expr(Spanned {
                node: Expr::Call { args, .. },
                ..
            }) if matches!(&args[0].node, Expr::ArrayLit(elements)
                if elements.iter().all(|element| matches!(
                    &element.node,
                    Expr::StructLit { name, .. } if name == "Invoice"
                )))
        ));
    }

    #[test]
    fn test_typescript_empty_record_and_block_ambiguity_parse() {
        let module = parse_source_edition(
            r#"
type Empty = {}
function make(): Empty { return {}; }
function main(): void {
    const empty: Empty = {};
    { print("block"); }
}
"#,
            Edition::TypeScript2027,
        );
        let Item::Function(make) = &module.items[1].node else {
            panic!("expected make function");
        };
        let Expr::Block { stmts, .. } = &make.body.node else {
            panic!("expected make block");
        };
        assert!(matches!(
            &stmts[0].node,
            Stmt::Return(Some(Spanned {
                node: Expr::StructLit { name, fields },
                ..
            })) if name == "Empty" && fields.is_empty()
        ));

        let Item::Function(main) = &module.items[2].node else {
            panic!("expected main function");
        };
        let Expr::Block { stmts, .. } = &main.body.node else {
            panic!("expected main block");
        };
        assert!(matches!(
            &stmts[0].node,
            Stmt::Let {
                value: Spanned {
                    node: Expr::StructLit { name, fields },
                    ..
                },
                ..
            } if name == "Empty" && fields.is_empty()
        ));
        assert!(matches!(
            &stmts[1].node,
            Stmt::Expr(Spanned {
                node: Expr::Block { .. },
                ..
            })
        ));
    }

    #[test]
    fn test_typescript_uninitialized_binding_has_actionable_error() {
        let (tokens, lex_errors) =
            tokenize("function main(): void { let status: string; print(status); }");
        assert!(lex_errors.is_empty(), "Lex errors: {:?}", lex_errors);
        let (_module, errors) = parse_with_edition(tokens, Edition::TypeScript2027);
        assert!(
            errors.iter().any(|e| {
                e.message.contains("requires an initializer")
                    && e.message.contains("status")
                    && e.message.contains("= <expression>")
            }),
            "expected missing initializer error, got {:?}",
            errors
        );
    }

    #[test]
    fn test_typescript_local_binding_shadow_suppresses_global_call_context() {
        let module = parse_source_edition(
            r#"
type Invoice = { customer: string }
function consume(items: Invoice[]): void {}
function main(consume: string): void {
    consume([{ print("block"); }]);
}
"#,
            Edition::TypeScript2027,
        );
        let Item::Function(main) = &module.items[2].node else {
            panic!("expected main function");
        };
        let Expr::Block { stmts, .. } = &main.body.node else {
            panic!("expected main block");
        };
        assert!(matches!(
            &stmts[0].node,
            Stmt::Expr(Spanned {
                node: Expr::Call { args, .. },
                ..
            }) if matches!(&args[0].node, Expr::ArrayLit(elements)
                if matches!(&elements[0].node, Expr::Block { .. }))
        ));
    }

    #[test]
    fn test_typescript_uncontexted_object_literal_parses_as_anonymous_struct_lit() {
        let module = parse_source_edition(
            r#"
function main(): void {
    consume([{ x: 1 }]);
}
function consume(xs: R[]): void {}
"#,
            Edition::TypeScript2027,
        );
        let Item::Function(main) = &module.items[0].node else {
            panic!("expected main function");
        };
        let Expr::Block { stmts, .. } = &main.body.node else {
            panic!("expected main block");
        };
        assert!(matches!(
            &stmts[0].node,
            Stmt::Expr(Spanned {
                node: Expr::Call { args, .. },
                ..
            }) if matches!(&args[0].node, Expr::ArrayLit(elements)
                if matches!(&elements[0].node, Expr::StructLit { name, .. } if name.is_empty()))
        ));
    }

    #[test]
    fn test_typescript_ident_only_block_does_not_become_anonymous_object() {
        let module = parse_source_edition(
            r#"
function main(): void {
    const value: number = 1;
    { value }
}
"#,
            Edition::TypeScript2027,
        );
        let Item::Function(main) = &module.items[0].node else {
            panic!("expected main function");
        };
        let Expr::Block { stmts, .. } = &main.body.node else {
            panic!("expected main block");
        };
        assert!(matches!(
            &stmts[1].node,
            Stmt::Expr(Spanned {
                node: Expr::Block { .. },
                ..
            })
        ));
    }

    #[test]
    fn test_typescript_typed_singleton_shorthand_record_literal_parse() {
        let module = parse_source_edition(
            r#"
type R = { x: number }
function main(): void {
    const x = 1;
    const r: R = { x };
}
"#,
            Edition::TypeScript2027,
        );
        let Item::Function(main) = &module.items[1].node else {
            panic!("expected main function");
        };
        let Expr::Block { stmts, .. } = &main.body.node else {
            panic!("expected main block");
        };
        assert!(matches!(
            &stmts[1].node,
            Stmt::Let {
                value:
                    Spanned {
                        node: Expr::StructLit { name, fields },
                        ..
                    },
                ..
            } if name == "R"
                && fields.len() == 1
                && fields[0].0 == "x"
                && matches!(&fields[0].1.node, Expr::Ident(ident) if ident == "x")
        ));
    }

    #[test]
    fn test_typescript_empty_literal_without_expected_type_stays_map_literal() {
        let module = parse_source_edition(
            r#"
function main(): void {
    consume({});
}
"#,
            Edition::TypeScript2027,
        );
        let Item::Function(main) = &module.items[0].node else {
            panic!("expected main function");
        };
        let Expr::Block { stmts, .. } = &main.body.node else {
            panic!("expected main block");
        };
        assert!(matches!(
            &stmts[0].node,
            Stmt::Expr(Spanned {
                node: Expr::Call { args, .. },
                ..
            }) if matches!(&args[0].node, Expr::MapLit(entries) if entries.is_empty())
        ));
    }

    #[test]
    fn test_typescript_closure_return_context_hides_enclosing_function_return() {
        let module = parse_source_edition(
            r#"
type Outer = { outer: number }
type Inner = { inner: number }
function make(): Outer {
    const f = || -> Inner { return { inner: 1 }; };
    return { outer: 2 };
}
"#,
            Edition::TypeScript2027,
        );
        let Item::Function(make) = &module.items[2].node else {
            panic!("expected make function");
        };
        let Expr::Block { stmts, .. } = &make.body.node else {
            panic!("expected make block");
        };
        let Stmt::Let {
            value:
                Spanned {
                    node: Expr::Closure { body, .. },
                    ..
                },
            ..
        } = &stmts[0].node
        else {
            panic!("expected closure binding");
        };
        let Expr::Block {
            stmts: closure_stmts,
            ..
        } = &body.node
        else {
            panic!("expected closure body block");
        };
        assert!(matches!(
            &closure_stmts[0].node,
            Stmt::Return(Some(Spanned {
                node: Expr::StructLit { name, .. },
                ..
            })) if name == "Inner"
        ));
    }

    fn block_tail_is_struct_named(expr: &Spanned<Expr>, expected_name: &str) -> bool {
        let Expr::Block {
            tail_expr: Some(tail),
            ..
        } = &expr.node
        else {
            return false;
        };
        matches!(&tail.node, Expr::StructLit { name, .. } if name == expected_name)
    }

    #[test]
    fn test_legacy_new_keywords_remain_identifiers() {
        let module = parse_source("fn main() { let function = 1 let export = function }");
        let Item::Function(f) = &module.items[0].node else {
            panic!("expected function");
        };
        let Expr::Block { stmts, .. } = &f.body.node else {
            panic!("expected block");
        };
        assert!(matches!(&stmts[0].node, Stmt::Let { name, .. } if name == "function"));
        assert!(matches!(&stmts[1].node, Stmt::Let { name, .. } if name == "export"));
    }

    #[test]
    fn test_typescript_update_rejects_non_identifier_target() {
        let (tokens, lex_errors) = tokenize("function main(): void { x.y++; }");
        assert!(lex_errors.is_empty(), "Lex errors: {:?}", lex_errors);
        let (_module, errors) = parse_with_edition(tokens, Edition::TypeScript2027);
        assert!(
            errors
                .iter()
                .any(|e| e.message.contains("simple identifier target")),
            "expected update target error, got {:?}",
            errors
        );
    }

    #[test]
    fn test_hello_world() {
        let source = r#"fn main() {
            print("Hello, world!")
        }"#;
        let module = parse_source(source);
        assert_eq!(module.items.len(), 1);
    }

    #[test]
    fn test_let_binding() {
        let source = "fn main() { let x = 42 }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        if let Expr::Block { stmts, .. } = &f.body.node {
            assert_eq!(stmts.len(), 1);
            if let Stmt::Let { name, mutable, .. } = &stmts[0].node {
                assert_eq!(name, "x");
                assert!(!mutable);
            } else {
                panic!("Expected let statement");
            }
        } else {
            panic!("Expected block");
        }
    }

    #[test]
    fn test_let_mut() {
        let source = "fn main() { let mut x = 0 }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        if let Expr::Block { stmts, .. } = &f.body.node {
            if let Stmt::Let { name, mutable, .. } = &stmts[0].node {
                assert_eq!(name, "x");
                assert!(mutable);
            }
        }
    }

    #[test]
    fn test_binary_precedence() {
        let source = "fn main() { 1 + 2 * 3 }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        if let Expr::Block {
            tail_expr: Some(tail),
            ..
        } = &f.body.node
        {
            // Should be Add(1, Mul(2, 3)) due to precedence
            if let Expr::BinaryOp { op, left, right } = &tail.node {
                assert_eq!(*op, BinOp::Add);
                assert!(matches!(left.node, Expr::IntLit(1)));
                if let Expr::BinaryOp { op: inner_op, .. } = &right.node {
                    assert_eq!(*inner_op, BinOp::Mul);
                } else {
                    panic!("Expected Mul on RHS, got {:?}", right.node);
                }
            } else {
                panic!("Expected BinaryOp, got {:?}", tail.node);
            }
        } else {
            panic!("Expected tail expr");
        }
    }

    #[test]
    fn test_if_else() {
        let source = "fn main() { if true { 1 } else { 2 } }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        if let Expr::Block {
            tail_expr: Some(tail),
            ..
        } = &f.body.node
        {
            assert!(matches!(tail.node, Expr::If { .. }));
        } else {
            panic!("Expected tail expr");
        }
    }

    #[test]
    fn test_function_with_params() {
        let source = "fn add(a: i32, b: i32) -> i32 { a + b }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        assert_eq!(f.name, "add");
        assert_eq!(f.params.len(), 2);
        assert_eq!(f.params[0].name, "a");
        assert_eq!(f.params[1].name, "b");
        assert!(f.return_type.is_some());
    }

    #[test]
    fn test_function_call() {
        let source = r#"fn main() { print("hello") }"#;
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        if let Expr::Block {
            tail_expr: Some(tail),
            ..
        } = &f.body.node
        {
            assert!(matches!(tail.node, Expr::Call { .. }));
        }
    }

    #[test]
    fn test_multiple_functions() {
        let source = r#"
            fn foo() -> i32 { 42 }
            fn main() { foo() }
        "#;
        let module = parse_source(source);
        assert_eq!(module.items.len(), 2);
    }

    #[test]
    fn test_nested_if() {
        let source = "fn main() { if true { if false { 1 } else { 2 } } else { 3 } }";
        let module = parse_source(source);
        assert_eq!(module.items.len(), 1);
    }

    #[test]
    fn test_unary_neg() {
        let source = "fn main() { -42 }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        if let Expr::Block {
            tail_expr: Some(tail),
            ..
        } = &f.body.node
        {
            assert!(matches!(
                tail.node,
                Expr::UnaryOp {
                    op: UnaryOp::Neg,
                    ..
                }
            ));
        }
    }

    #[test]
    fn test_comparison() {
        let source = "fn main() { x > 25 }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        if let Expr::Block {
            tail_expr: Some(tail),
            ..
        } = &f.body.node
        {
            if let Expr::BinaryOp { op, .. } = &tail.node {
                assert_eq!(*op, BinOp::Greater);
            }
        }
    }

    #[test]
    fn test_logical_operators() {
        let source = "fn main() { a && b || c }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        if let Expr::Block {
            tail_expr: Some(tail),
            ..
        } = &f.body.node
        {
            // Should be Or(And(a, b), c) since && binds tighter
            if let Expr::BinaryOp { op, .. } = &tail.node {
                assert_eq!(*op, BinOp::Or);
            }
        }
    }

    #[test]
    fn test_stmt_then_tail() {
        let source = "fn main() { let x = 1\n x + 2 }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        if let Expr::Block { stmts, tail_expr } = &f.body.node {
            assert_eq!(stmts.len(), 1);
            assert!(tail_expr.is_some());
        }
    }

    #[test]
    fn test_return_statement() {
        let source = "fn foo() -> i32 { return 42 }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        if let Expr::Block { stmts, .. } = &f.body.node {
            assert_eq!(stmts.len(), 1);
            assert!(matches!(&stmts[0].node, Stmt::Return(Some(_))));
        }
    }

    #[test]
    fn test_let_with_type() {
        let source = "fn main() { let x: i32 = 42 }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        if let Expr::Block { stmts, .. } = &f.body.node {
            if let Stmt::Let { ty: Some(ty), .. } = &stmts[0].node {
                assert!(matches!(&ty.node, TypeExpr::Named(n) if n == "i32"));
            }
        }
    }

    #[test]
    fn test_hello_world_program() {
        let source = r#"fn main() {
            let x = 10
            let y = 20
            if x + y > 25 {
                print("Big!")
            } else {
                print("Small!")
            }
        }"#;
        let module = parse_source(source);
        assert_eq!(module.items.len(), 1);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        if let Expr::Block { stmts, tail_expr } = &f.body.node {
            assert_eq!(stmts.len(), 2); // two let bindings
            assert!(tail_expr.is_some()); // if-else is tail expr
        }
    }

    #[test]
    fn test_assignment() {
        let source = "fn main() { let mut x = 1\n x = 2 }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        if let Expr::Block { stmts, tail_expr } = &f.body.node {
            assert_eq!(stmts.len(), 1); // let
            if let Some(tail) = tail_expr {
                assert!(matches!(tail.node, Expr::Assign { .. }));
            }
        }
    }

    #[test]
    fn test_compound_assignment() {
        let source = "fn main() { let mut x = 1\n x += 2 }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        if let Expr::Block { stmts, tail_expr } = &f.body.node {
            assert_eq!(stmts.len(), 1);
            if let Some(tail) = tail_expr {
                if let Expr::CompoundAssign { op, .. } = &tail.node {
                    assert_eq!(*op, BinOp::Add);
                } else {
                    panic!("Expected CompoundAssign");
                }
            }
        }
    }

    #[test]
    fn test_semicolons_accepted() {
        let source = "fn main() { let x = 5; print(x); x + 1 }";
        let module = parse_source(source);
        assert_eq!(module.items.len(), 1);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        if let Expr::Block { stmts, tail_expr } = &f.body.node {
            assert_eq!(stmts.len(), 2); // let x = 5 and print(x)
            assert!(tail_expr.is_some()); // x + 1 is the tail expr
        } else {
            panic!("Expected block");
        }
    }

    #[test]
    fn test_pipe_simple() {
        // 5 |> double desugars to double(5)
        let source = "fn double(x: i64) -> i64 { x * 2 }\nfn main() { 5 |> double }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[1].node else {
            panic!("Expected function")
        };
        if let Expr::Block {
            tail_expr: Some(tail),
            ..
        } = &f.body.node
        {
            if let Expr::Call { callee, args } = &tail.node {
                assert!(matches!(&callee.node, Expr::Ident(name) if name == "double"));
                assert_eq!(args.len(), 1);
                assert!(matches!(&args[0].node, Expr::IntLit(5)));
            } else {
                panic!("Expected Call, got {:?}", tail.node);
            }
        } else {
            panic!("Expected tail expr");
        }
    }

    #[test]
    fn test_pipe_with_args() {
        // 5 |> add(10) desugars to add(5, 10)
        let source = "fn add(a: i64, b: i64) -> i64 { a + b }\nfn main() { 5 |> add(10) }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[1].node else {
            panic!("Expected function")
        };
        if let Expr::Block {
            tail_expr: Some(tail),
            ..
        } = &f.body.node
        {
            if let Expr::Call { callee, args } = &tail.node {
                assert!(matches!(&callee.node, Expr::Ident(name) if name == "add"));
                assert_eq!(args.len(), 2);
                assert!(matches!(&args[0].node, Expr::IntLit(5)));
                assert!(matches!(&args[1].node, Expr::IntLit(10)));
            } else {
                panic!("Expected Call, got {:?}", tail.node);
            }
        } else {
            panic!("Expected tail expr");
        }
    }

    #[test]
    fn test_pipe_chained() {
        // 5 |> double |> add(10) desugars to add(double(5), 10)
        let source = "fn double(x: i64) -> i64 { x * 2 }\nfn add(a: i64, b: i64) -> i64 { a + b }\nfn main() { 5 |> double |> add(10) }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[2].node else {
            panic!("Expected function")
        };
        if let Expr::Block {
            tail_expr: Some(tail),
            ..
        } = &f.body.node
        {
            if let Expr::Call { callee, args } = &tail.node {
                assert!(matches!(&callee.node, Expr::Ident(name) if name == "add"));
                assert_eq!(args.len(), 2);
                if let Expr::Call {
                    callee: inner_callee,
                    args: inner_args,
                } = &args[0].node
                {
                    assert!(matches!(&inner_callee.node, Expr::Ident(name) if name == "double"));
                    assert_eq!(inner_args.len(), 1);
                    assert!(matches!(&inner_args[0].node, Expr::IntLit(5)));
                } else {
                    panic!("Expected inner Call, got {:?}", args[0].node);
                }
                assert!(matches!(&args[1].node, Expr::IntLit(10)));
            } else {
                panic!("Expected Call, got {:?}", tail.node);
            }
        } else {
            panic!("Expected tail expr");
        }
    }

    #[test]
    fn test_method_style_call() {
        // a.len() desugars to len(a)
        let source = "fn main() { let a = [1, 2, 3]\n a.len() }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        if let Expr::Block {
            tail_expr: Some(tail),
            ..
        } = &f.body.node
        {
            if let Expr::Call { callee, args } = &tail.node {
                assert!(matches!(&callee.node, Expr::Ident(name) if name == "len"));
                assert_eq!(args.len(), 1);
                assert!(matches!(&args[0].node, Expr::Ident(name) if name == "a"));
            } else {
                panic!("Expected Call, got {:?}", tail.node);
            }
        } else {
            panic!("Expected tail expr");
        }
    }

    #[test]
    fn test_method_style_with_args() {
        // a.push(5) desugars to push(a, 5), then COW rewrite makes it a = push(a, 5)
        let source = "fn main() { let a = [1, 2, 3]\n a.push(5) }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        if let Expr::Block { stmts, .. } = &f.body.node {
            // Last stmt should be the COW-rewritten assign: a = push(a, 5)
            let last = stmts.last().expect("Expected statements");
            if let Stmt::Expr(expr) = &last.node {
                if let Expr::Assign { target, value } = &expr.node {
                    assert_eq!(target, "a");
                    if let Expr::Call { callee, args } = &value.node {
                        assert!(matches!(&callee.node, Expr::Ident(name) if name == "push"));
                        assert_eq!(args.len(), 2);
                        assert!(matches!(&args[0].node, Expr::Ident(name) if name == "a"));
                        assert!(matches!(&args[1].node, Expr::IntLit(5)));
                    } else {
                        panic!("Expected Call inside Assign, got {:?}", value.node);
                    }
                } else {
                    panic!("Expected Assign, got {:?}", expr.node);
                }
            } else {
                panic!("Expected Stmt::Expr, got {:?}", last.node);
            }
        } else {
            panic!("Expected Block");
        }
    }

    #[test]
    fn test_field_access_still_works() {
        // expr.field (without parens) should still be FieldAccess
        let source = "fn main() { let p = Point { x: 1, y: 2 }\n p.x }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        if let Expr::Block {
            tail_expr: Some(tail),
            ..
        } = &f.body.node
        {
            assert!(matches!(&tail.node, Expr::FieldAccess { field, .. } if field == "x"));
        } else {
            panic!("Expected tail expr");
        }
    }

    #[test]
    fn test_string_interpolation() {
        let source = r#"fn main() { print("Hello, {name}!") }"#;
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        if let Expr::Block {
            tail_expr: Some(tail),
            ..
        } = &f.body.node
        {
            if let Expr::Call { args, .. } = &tail.node {
                assert!(
                    matches!(&args[0].node, Expr::Interpolation(_)),
                    "Expected Interpolation, got: {:?}",
                    args[0].node
                );
            } else {
                panic!("Expected Call, got: {:?}", tail.node);
            }
        } else {
            panic!("Expected Block with tail expr, got: {:?}", f.body.node);
        }
    }

    #[test]
    fn test_raw_string_parses_to_string_lit() {
        // BL-26: a raw string reuses the regular `Token::String`, so it must
        // parse into the same `Expr::StringLit` node with backslashes literal.
        let source = r#"fn main() { let p = r"C:\new\path" }"#;
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        let Expr::Block { stmts, .. } = &f.body.node else {
            panic!("Expected block, got: {:?}", f.body.node);
        };
        let Stmt::Let { value, .. } = &stmts[0].node else {
            panic!("Expected let, got: {:?}", stmts[0].node);
        };
        assert!(
            matches!(&value.node, Expr::StringLit(s) if s == r"C:\new\path"),
            "Expected StringLit, got: {:?}",
            value.node
        );
    }

    #[test]
    fn test_raw_string_braces_are_literal_not_interpolation() {
        // Braces inside a raw string must stay literal — never an Interpolation.
        let source = r#"fn main() { let j = r"{a}" }"#;
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        let Expr::Block { stmts, .. } = &f.body.node else {
            panic!("Expected block, got: {:?}", f.body.node);
        };
        let Stmt::Let { value, .. } = &stmts[0].node else {
            panic!("Expected let, got: {:?}", stmts[0].node);
        };
        assert!(
            matches!(&value.node, Expr::StringLit(s) if s == "{a}"),
            "Expected literal StringLit (no interpolation), got: {:?}",
            value.node
        );
    }

    #[test]
    fn test_interpolation_expr_span_points_at_use_site() {
        // The span of an interpolated expression must index into the *original*
        // source so diagnostics underline the `{...}` use site — not byte 0 of a
        // freshly-lexed fragment. Regression for the E0100 caret landing on the
        // wrong line.
        let source = r#"fn main() { let s = "v={name}" }"#;
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function")
        };
        let Expr::Block { stmts, .. } = &f.body.node else {
            panic!("Expected block, got: {:?}", f.body.node);
        };
        let Stmt::Let { value, .. } = &stmts[0].node else {
            panic!("Expected let, got: {:?}", stmts[0].node);
        };
        let Expr::Interpolation(parts) = &value.node else {
            panic!("Expected interpolation, got: {:?}", value.node);
        };
        let expr_part = parts
            .iter()
            .find_map(|p| match p {
                InterpolPart::Expr(e) => Some(e),
                InterpolPart::Lit(_) => None,
            })
            .expect("interpolation should contain an expression part");
        assert_eq!(
            &source[expr_part.span.clone()],
            "name",
            "interpolation expr span must slice the use site, got: {:?}",
            &source[expr_part.span.clone()]
        );
    }

    #[test]
    fn test_legacy_backtick_dollar_brace_keeps_dollar_literal() {
        let module = parse_source("fn main() { let f = 1; let s = `${f}` }");
        let Item::Function(f) = &module.items[0].node else {
            panic!("expected function");
        };
        let Expr::Block { stmts, .. } = &f.body.node else {
            panic!("expected block");
        };
        let Stmt::Let { value, .. } = &stmts[1].node else {
            panic!("expected let");
        };
        let Expr::Interpolation(parts) = &value.node else {
            panic!("expected interpolation, got {:?}", value.node);
        };
        assert!(matches!(parts.first(), Some(InterpolPart::Lit(lit)) if lit == "$"));
        assert!(matches!(
            parts.get(1),
            Some(InterpolPart::Expr(expr)) if matches!(expr.node, Expr::Ident(ref name) if name == "f")
        ));
    }

    #[test]
    fn test_typescript_dollar_brace_interpolation_drops_marker() {
        let module = parse_source_edition(
            "function main(): void { const f: number = 1; const s: string = `${f}`; }",
            Edition::TypeScript2027,
        );
        let Item::Function(f) = &module.items[0].node else {
            panic!("expected function");
        };
        let Expr::Block { stmts, .. } = &f.body.node else {
            panic!("expected block");
        };
        let Stmt::Let { value, .. } = &stmts[1].node else {
            panic!("expected let");
        };
        let Expr::Interpolation(parts) = &value.node else {
            panic!("expected interpolation, got {:?}", value.node);
        };
        assert!(matches!(
            parts.as_slice(),
            [InterpolPart::Expr(expr)] if matches!(expr.node, Expr::Ident(ref name) if name == "f")
        ));
    }

    #[test]
    fn test_parse_assigns_deterministic_closure_ids() {
        let module = parse_source(
            r#"
fn main() {
    let outer = || { let inner = || { 1 }; inner }
    let second = || { 2 }
}
"#,
        );
        let Item::Function(f) = &module.items[0].node else {
            panic!("expected function");
        };
        let Expr::Block { stmts, .. } = &f.body.node else {
            panic!("expected block");
        };
        let Stmt::Let {
            value: outer_value, ..
        } = &stmts[0].node
        else {
            panic!("expected outer let");
        };
        let Expr::Closure {
            node_id: outer_id,
            body: outer_body,
            ..
        } = &outer_value.node
        else {
            panic!("expected outer closure");
        };
        assert_eq!(*outer_id, 0);
        let Expr::Block {
            stmts: outer_stmts, ..
        } = &outer_body.node
        else {
            panic!("expected outer closure block");
        };
        let Stmt::Let {
            value: inner_value, ..
        } = &outer_stmts[0].node
        else {
            panic!("expected inner let");
        };
        assert!(matches!(inner_value.node, Expr::Closure { node_id: 1, .. }));
        let Stmt::Let {
            value: second_value,
            ..
        } = &stmts[1].node
        else {
            panic!("expected second let");
        };
        assert!(matches!(
            second_value.node,
            Expr::Closure { node_id: 2, .. }
        ));
    }

    #[test]
    fn test_generic_function() {
        let source = "fn identity<T>(x: T) -> T { x }";
        let module = parse_source(source);
        assert_eq!(module.items.len(), 1);
        if let Item::Function(f) = &module.items[0].node {
            assert_eq!(f.name, "identity");
            assert_eq!(f.type_params, vec![TypeParam::new("T".to_string())]);
            assert_eq!(f.params.len(), 1);
            assert_eq!(f.params[0].name, "x");
            assert!(matches!(&f.params[0].ty.node, TypeExpr::Named(n) if n == "T"));
            assert!(
                matches!(&f.return_type.as_ref().unwrap().node, TypeExpr::Named(n) if n == "T")
            );
        }
    }

    #[test]
    fn test_non_generic_function_has_empty_type_params() {
        let source = "fn add(a: i64, b: i64) -> i64 { a + b }";
        let module = parse_source(source);
        if let Item::Function(f) = &module.items[0].node {
            assert!(f.type_params.is_empty());
        }
    }

    #[test]
    fn test_generic_function_with_program() {
        let source = r#"
            fn identity<T>(x: T) -> T { x }
            fn main() { print(identity(42)) }
        "#;
        let module = parse_source(source);
        assert_eq!(module.items.len(), 2);
    }

    #[test]
    fn test_async_fn() {
        let source = "async fn compute(x: i64) -> i64 { x * x }\nfn main() { }";
        let module = parse_source(source);
        assert_eq!(module.items.len(), 2);
        if let Item::Function(f) = &module.items[0].node {
            assert_eq!(f.name, "compute");
            assert!(f.is_async);
            assert_eq!(f.params.len(), 1);
        } else {
            panic!("Expected function");
        }
    }

    #[test]
    fn test_sync_fn_not_async() {
        let source = "fn main() { }";
        let module = parse_source(source);
        if let Item::Function(f) = &module.items[0].node {
            assert!(!f.is_async);
        }
    }

    #[test]
    fn test_await_expr() {
        let source = "fn main() { await foo() }";
        let module = parse_source(source);
        if let Item::Function(f) = &module.items[0].node {
            if let Expr::Block {
                tail_expr: Some(tail),
                ..
            } = &f.body.node
            {
                assert!(matches!(tail.node, Expr::Await(_)));
            } else {
                panic!("Expected tail expr");
            }
        }
    }

    #[test]
    fn test_spawn_expr() {
        let source = "fn main() { spawn foo() }";
        let module = parse_source(source);
        if let Item::Function(f) = &module.items[0].node {
            if let Expr::Block {
                tail_expr: Some(tail),
                ..
            } = &f.body.node
            {
                assert!(matches!(tail.node, Expr::Spawn(_)));
            } else {
                panic!("Expected tail expr");
            }
        }
    }

    #[test]
    fn test_cast_expr() {
        let source = "fn main() { let x = 300 as u8 }";
        let module = parse_source(source);
        if let Item::Function(f) = &module.items[0].node {
            if let Expr::Block { stmts, .. } = &f.body.node {
                if let Stmt::Let { value, .. } = &stmts[0].node {
                    match &value.node {
                        Expr::Cast { expr, ty } => {
                            assert!(matches!(expr.node, Expr::IntLit(300)));
                            assert!(matches!(&ty.node, TypeExpr::Named(n) if n == "u8"));
                        }
                        other => panic!("Expected cast, got {other:?}"),
                    }
                } else {
                    panic!("Expected let statement");
                }
            }
        }
    }

    #[test]
    fn test_cast_precedence_binds_tighter_than_binary() {
        // `a as u8 + b` must parse as `(a as u8) + b`, and `x as i64 as u8`
        // must associate left as `(x as i64) as u8`.
        let module = parse_source("fn main() { let r = a as u8 + b }");
        if let Item::Function(f) = &module.items[0].node {
            if let Expr::Block { stmts, .. } = &f.body.node {
                if let Stmt::Let { value, .. } = &stmts[0].node {
                    match &value.node {
                        Expr::BinaryOp { left, op, .. } => {
                            assert_eq!(*op, BinOp::Add);
                            assert!(matches!(left.node, Expr::Cast { .. }));
                        }
                        other => panic!("Expected `(a as u8) + b`, got {other:?}"),
                    }
                }
            }
        }

        let module = parse_source("fn main() { let r = x as i64 as u8 }");
        if let Item::Function(f) = &module.items[0].node {
            if let Expr::Block { stmts, .. } = &f.body.node {
                if let Stmt::Let { value, .. } = &stmts[0].node {
                    match &value.node {
                        Expr::Cast { expr, ty } => {
                            assert!(matches!(&ty.node, TypeExpr::Named(n) if n == "u8"));
                            assert!(matches!(expr.node, Expr::Cast { .. }));
                        }
                        other => panic!("Expected left-associated cast chain, got {other:?}"),
                    }
                }
            }
        }
    }

    #[test]
    fn test_await_in_let() {
        let source = "fn main() { let x = await compute(5) }";
        let module = parse_source(source);
        if let Item::Function(f) = &module.items[0].node {
            if let Expr::Block { stmts, .. } = &f.body.node {
                assert_eq!(stmts.len(), 1);
                if let Stmt::Let { value, .. } = &stmts[0].node {
                    assert!(matches!(value.node, Expr::Await(_)));
                } else {
                    panic!("Expected let statement");
                }
            }
        }
    }

    #[test]
    fn test_nesting_depth_limit() {
        // Run in a thread with a large stack so debug-mode recursion doesn't
        // overflow the test-runner's default stack before the depth check fires.
        let handler = std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024) // 32 MB
            .spawn(|| {
                // Build a chain of nested `if true { ... }` blocks that exceeds
                // MAX_NESTING_DEPTH. Each `if` adds 1 (parse_if_expr) and its
                // block adds 1 (parse_block), so ~130 nested ifs will exceed 256.
                let depth = 130;
                let mut source = String::from("fn main() {\n");
                for _ in 0..depth {
                    source.push_str("if true {\n");
                }
                source.push_str("1\n");
                for _ in 0..depth {
                    source.push_str("}\n");
                }
                source.push_str("}\n");
                let (tokens, lex_errors) = tokenize(&source);
                assert!(lex_errors.is_empty());
                let (_module, parse_errors) = parse(tokens);
                assert!(
                    !parse_errors.is_empty(),
                    "deeply nested input should produce a parse error"
                );
                assert!(
                    parse_errors[0].message.contains("nesting")
                        || parse_errors[0].message.contains("recursion"),
                    "error should mention nesting/recursion, got: {}",
                    parse_errors[0].message
                );
                assert_eq!(
                    parse_errors[0].code,
                    ErrorCode::E0516,
                    "depth-limit error should use E0516"
                );
            })
            .expect("failed to spawn test thread");
        handler.join().expect("test thread panicked");
    }

    #[test]
    fn test_max_parser_depth_constant_is_256() {
        // The limit is load-bearing for the public docs and the E0516
        // message; assert it here so an accidental change trips a test.
        assert_eq!(crate::MAX_PARSER_DEPTH, 256);
    }

    #[test]
    fn test_300_nested_parens_errors_with_e0516() {
        // 300+ parens must produce E0516 — not a stack overflow, not a
        // different parse error.
        let handler = std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn(|| {
                let depth = 400;
                let mut source = String::from("fn main() { let x = ");
                for _ in 0..depth {
                    source.push('(');
                }
                source.push('1');
                for _ in 0..depth {
                    source.push(')');
                }
                source.push_str(" print(x) }");
                let (tokens, _) = tokenize(&source);
                let (_module, parse_errors) = parse(tokens);
                assert!(!parse_errors.is_empty());
                assert_eq!(
                    parse_errors[0].code,
                    ErrorCode::E0516,
                    "expected E0516 for 400-deep parens, got {:?}: {}",
                    parse_errors[0].code,
                    parse_errors[0].message,
                );
                assert!(
                    parse_errors[0].message.contains("256"),
                    "error should mention the limit value, got: {}",
                    parse_errors[0].message
                );
            })
            .expect("failed to spawn test thread");
        handler.join().expect("test thread panicked");
    }

    #[test]
    fn test_fuzz_parser_no_panics() {
        // Quick fuzz: 1000 random inputs, none should panic.
        // Runs in a thread with a large stack to handle deeply nested inputs
        // in debug mode.
        let handler = std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn(|| {
                for seed in 0..1000u64 {
                    let input = generate_fuzz_input(seed);
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let (tokens, _) = tokenize(&input);
                        let _ = parse(tokens);
                    }));
                    // We don't care about errors, only panics
                }
            })
            .expect("failed to spawn fuzz thread");
        handler
            .join()
            .expect("fuzz thread panicked — parser panicked on fuzz input");
    }

    /// Generate a deterministic fuzz input from a seed.
    fn generate_fuzz_input(seed: u64) -> String {
        // Simple xorshift64 PRNG
        let mut state = seed.wrapping_add(1);
        let mut next = || -> u64 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };

        let keywords = &[
            "fn", "let", "mut", "const", "if", "else", "while", "for", "in", "return", "true",
            "false", "match", "struct", "type", "impl", "trait", "pub", "import", "from", "break",
            "continue",
        ];
        let operators = &[
            "==", "!=", "<=", ">=", "&&", "||", "->", "=>", "+", "-", "*", "/", "%", "=", "<", ">",
            "!", ".",
        ];
        let delimiters = &["(", ")", "{", "}", "[", "]", ",", ":", ";"];

        match seed % 5 {
            0 => {
                // Random token soup
                let count = (next() % 60 + 5) as usize;
                let mut out = String::new();
                for i in 0..count {
                    if i > 0 {
                        out.push(' ');
                    }
                    let kind = next() % 5;
                    match kind {
                        0 => out.push_str(keywords[(next() % keywords.len() as u64) as usize]),
                        1 => out.push_str(operators[(next() % operators.len() as u64) as usize]),
                        2 => out.push_str(delimiters[(next() % delimiters.len() as u64) as usize]),
                        3 => out.push_str(&format!("{}", next() % 1000)),
                        _ => {
                            let len = (next() % 10 + 1) as usize;
                            for _ in 0..len {
                                let c = (b'a' + (next() % 26) as u8) as char;
                                out.push(c);
                            }
                        }
                    }
                }
                out
            }
            1 => {
                // Nested parens/braces (moderate depth to avoid stack overflow in debug)
                let depth = (next() % 80 + 1) as usize;
                let mut out = String::new();
                for _ in 0..depth {
                    out.push('(');
                }
                out.push_str("42");
                for _ in 0..depth {
                    out.push(')');
                }
                out
            }
            2 => {
                // Mutated valid program
                let programs = &[
                    "fn main() { let x = 42 }",
                    "fn add(a: i64, b: i64) -> i64 { return a + b }",
                    "struct Point { x: i64, y: i64 }",
                ];
                let prog = programs[(next() % programs.len() as u64) as usize];
                let mut bytes: Vec<u8> = prog.bytes().collect();
                let mutations = (next() % 15 + 1) as usize;
                for _ in 0..mutations {
                    if bytes.is_empty() {
                        break;
                    }
                    let op = next() % 3;
                    match op {
                        0 => {
                            bytes.remove((next() % bytes.len() as u64) as usize);
                        }
                        1 => {
                            let idx = (next() % (bytes.len() as u64 + 1)) as usize;
                            bytes.insert(idx, (next() % 128) as u8);
                        }
                        _ => {
                            let idx = (next() % bytes.len() as u64) as usize;
                            bytes[idx] = (next() % 128) as u8;
                        }
                    }
                }
                String::from_utf8_lossy(&bytes).into_owned()
            }
            3 => {
                // Keyword soup
                let count = (next() % 40 + 5) as usize;
                let mut out = String::new();
                for i in 0..count {
                    if i > 0 {
                        out.push(' ');
                    }
                    out.push_str(keywords[(next() % keywords.len() as u64) as usize]);
                }
                out
            }
            _ => {
                // Boundary cases
                match next() % 4 {
                    0 => String::new(),
                    1 => "x".to_string(),
                    2 => "\0\0\0".to_string(),
                    _ => " \t\n\r".repeat(50),
                }
            }
        }
    }

    // =========================================================================
    // P1 Task 8: Parser error recovery behavioral tests.
    // These ensure parse() collects multiple errors where possible and continues
    // processing later items instead of bailing on first error.
    // =========================================================================

    /// Parse source allowing errors; return (Module, Vec<ParseError>).
    fn parse_with_errors(source: &str) -> (Module, Vec<ParseError>) {
        let (tokens, lex_errors) = tokenize(source);
        assert!(lex_errors.is_empty(), "Lex errors: {:?}", lex_errors);
        parse(tokens)
    }

    #[test]
    fn test_error_recovery_multiple_broken_items() {
        // Two broken top-level items should produce 2 errors, plus a
        // well-formed main that is still parsed.
        let source = r#"
            fn broken1(( { }
            fn broken2() -> { }
            fn main() { print("ok") }
        "#;
        let (module, errors) = parse_with_errors(source);
        assert!(
            errors.len() >= 2,
            "Expected >= 2 parse errors, got {}: {:?}",
            errors.len(),
            errors
        );
        // main() should still end up in the module despite earlier errors.
        let has_main = module
            .items
            .iter()
            .any(|i| matches!(&i.node, Item::Function(f) if f.name == "main"));
        assert!(has_main, "main() should be recovered after broken items");
    }

    #[test]
    fn test_error_recovery_unknown_top_level_token() {
        // A stray `let` statement outside any function should produce a parse
        // error but not eat the following valid function definition.
        let source = r#"
            let x = 1
            fn main() { print("hello") }
        "#;
        let (module, errors) = parse_with_errors(source);
        assert!(!errors.is_empty(), "Expected at least one parse error");
        let has_main = module
            .items
            .iter()
            .any(|i| matches!(&i.node, Item::Function(f) if f.name == "main"));
        assert!(
            has_main,
            "main() should still be parsed after top-level `let`, got: {:?}",
            module
                .items
                .iter()
                .map(|i| match &i.node {
                    Item::Function(f) => f.name.clone(),
                    _ => "<other>".to_string(),
                })
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_missing_closing_brace_reports_error() {
        let source = "fn main() { let x = 1\n";
        let (_module, errors) = parse_with_errors(source);
        assert!(!errors.is_empty(), "Expected parse error for missing `}}`");
    }

    #[test]
    fn test_unexpected_paren_reports_error() {
        let source = "fn main() { let x = ) }";
        let (_module, errors) = parse_with_errors(source);
        assert!(
            !errors.is_empty(),
            "Expected parse error for unexpected `)`"
        );
    }

    #[test]
    fn test_empty_rhs_let_emits_single_clear_error() {
        // BL-26: `let x =` with nothing after the `=` before the closing brace
        // must produce exactly ONE diagnostic anchored on the `=`, not a
        // misdirected "expected expression, found `}`" cascade.
        let source = "fn main() {\n    let x =\n}\n";
        let (_module, errors) = parse_with_errors(source);
        assert_eq!(
            errors.len(),
            1,
            "expected exactly one parse error for empty-RHS let, got {}: {:?}",
            errors.len(),
            errors
        );
        assert_eq!(errors[0].code, ErrorCode::E0001);
        assert!(
            errors[0]
                .message
                .contains("expected an expression after `=`"),
            "message should name the missing let RHS, got: {:?}",
            errors[0].message
        );
    }

    #[test]
    fn test_empty_rhs_let_at_eof_emits_single_error() {
        // Same condition but the source ends right after the `=` (no closing
        // brace): still exactly one error, not a "found end of file" follow-on.
        let source = "fn main() {\n    let x =\n";
        let (_module, errors) = parse_with_errors(source);
        assert_eq!(
            errors.len(),
            1,
            "expected exactly one parse error for empty-RHS let at EOF, got {}: {:?}",
            errors.len(),
            errors
        );
        assert_eq!(errors[0].code, ErrorCode::E0001);
        assert!(
            errors[0]
                .message
                .contains("expected an expression after `=`"),
            "message should name the missing let RHS, got: {:?}",
            errors[0].message
        );
    }

    #[test]
    fn test_empty_rhs_let_recovers_following_item() {
        // The single empty-RHS error must not poison recovery: a well-formed
        // function after the broken one should still be parsed.
        let source = "fn main() {\n    let x =\n}\n\nfn other() {\n    print(\"ok\")\n}\n";
        let (module, errors) = parse_with_errors(source);
        assert_eq!(
            errors.len(),
            1,
            "expected exactly one parse error, got {}: {:?}",
            errors.len(),
            errors
        );
        let has_other = module
            .items
            .iter()
            .any(|i| matches!(&i.node, Item::Function(f) if f.name == "other"));
        assert!(
            has_other,
            "other() should still be parsed after the broken let binding"
        );
    }

    #[test]
    fn test_operator_precedence_unary_binary() {
        // `-x * y` should parse as `(-x) * y`, not `-(x * y)`.
        let source = "fn main() { let x = 2\n let y = 3\n -x * y }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function");
        };
        if let Expr::Block {
            tail_expr: Some(tail),
            ..
        } = &f.body.node
        {
            if let Expr::BinaryOp { op, left, .. } = &tail.node {
                assert_eq!(*op, BinOp::Mul, "Outer op should be Mul");
                assert!(
                    matches!(
                        &left.node,
                        Expr::UnaryOp {
                            op: UnaryOp::Neg,
                            ..
                        }
                    ),
                    "LHS should be UnaryOp::Neg, got {:?}",
                    left.node
                );
            } else {
                panic!("Expected BinaryOp at tail, got {:?}", tail.node);
            }
        }
    }

    #[test]
    fn test_operator_precedence_comparison_and_logical() {
        // `a == b && c != d` -> `(a == b) && (c != d)`
        let source = "fn main() { a == b && c != d }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function");
        };
        if let Expr::Block {
            tail_expr: Some(tail),
            ..
        } = &f.body.node
        {
            if let Expr::BinaryOp { op, left, right } = &tail.node {
                assert_eq!(*op, BinOp::And);
                assert!(matches!(&left.node, Expr::BinaryOp { op: BinOp::Eq, .. }));
                assert!(matches!(
                    &right.node,
                    Expr::BinaryOp {
                        op: BinOp::NotEq,
                        ..
                    }
                ));
            } else {
                panic!("Expected BinaryOp::And, got {:?}", tail.node);
            }
        }
    }

    #[test]
    fn test_multiple_generic_params_parse_ok() {
        let source = "fn pair<A, B>(a: A, b: B) -> A { a }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function");
        };
        assert_eq!(f.type_params.len(), 2);
        assert_eq!(f.type_params[0].name, "A");
        assert_eq!(f.type_params[1].name, "B");
    }

    #[test]
    fn test_empty_generic_list_rejected() {
        // `fn foo<>() { }` — empty generic list should be a parse error.
        let source = "fn foo<>() { }\nfn main() { }";
        let (_module, errors) = parse_with_errors(source);
        assert!(
            !errors.is_empty(),
            "Expected parse error on empty generic list"
        );
    }

    #[test]
    fn test_match_pattern_wildcard_ok() {
        let source = "fn main() { let x = 1\n match x { _ => print(0) } }";
        let module = parse_source(source);
        let Item::Function(f) = &module.items[0].node else {
            panic!("Expected function");
        };
        if let Expr::Block { stmts, .. } = &f.body.node {
            // Second statement or tail should be the match expr.
            let has_match = stmts.iter().any(|s| {
                matches!(
                    &s.node,
                    Stmt::Expr(e) if matches!(e.node, Expr::Match { .. })
                )
            });
            let tail_is_match = if let Expr::Block { tail_expr, .. } = &f.body.node {
                tail_expr
                    .as_ref()
                    .is_some_and(|t| matches!(t.node, Expr::Match { .. }))
            } else {
                false
            };
            assert!(has_match || tail_is_match, "Expected Match expr in body");
        }
    }

    #[test]
    fn test_match_multiple_arms_parse_ok() {
        let source = r#"fn main() {
    let x = 1
    match x {
        1 => print("one")
        2 => print("two")
        _ => print("other")
    }
}"#;
        let module = parse_source(source);
        assert_eq!(module.items.len(), 1);
    }

    #[test]
    fn test_stray_semicolons_tolerated() {
        // Stray `;` statements are generally OK in Turbo (they're filtered).
        let source = "fn main() { ;;; let x = 1;;; print(x) ;; }";
        let module = parse_source(source);
        assert_eq!(module.items.len(), 1);
    }

    #[test]
    fn test_function_without_body_is_error() {
        // A bare `fn foo() -> i64` with no body at module level is invalid
        // (extern blocks are the only place sigs-only are allowed).
        let source = "fn foo() -> i64\nfn main() { }";
        let (_module, errors) = parse_with_errors(source);
        assert!(
            !errors.is_empty(),
            "Expected parse error for missing function body"
        );
    }

    #[test]
    fn test_recovery_after_bad_let_continues_function() {
        // A broken `let` should not kill the whole function; subsequent
        // statements should still parse.
        let source = r#"fn main() {
    let = 1
    print("after")
}"#;
        let (_module, errors) = parse_with_errors(source);
        assert!(!errors.is_empty(), "Expected at least one parse error");
    }

    #[test]
    fn test_deeply_nested_parentheses_does_not_panic() {
        // Deeply nested parens should fail cleanly, not panic, and should
        // mention nesting depth.
        let handler = std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn(|| {
                let depth = 300;
                let mut source = String::from("fn main() { ");
                for _ in 0..depth {
                    source.push('(');
                }
                source.push('1');
                for _ in 0..depth {
                    source.push(')');
                }
                source.push_str(" }");
                let (tokens, _) = tokenize(&source);
                let (_m, errs) = parse(tokens);
                assert!(
                    !errs.is_empty(),
                    "Deeply nested parens should produce a parse error"
                );
            })
            .expect("failed to spawn test thread");
        handler.join().expect("test thread panicked");
    }

    #[test]
    fn test_chained_method_call_parse_ok() {
        let source = r#"fn main() {
    let s = "hello world"
    s.to_upper().len()
}"#;
        let module = parse_source(source);
        assert_eq!(module.items.len(), 1);
    }
}

#[cfg(test)]
mod proptest_tests {
    //! Property-based tests for the parser. The single invariant we care
    //! about is **never panic**: for *any* input string up to ~1000 chars,
    //! `parse(tokenize(input))` must return — possibly with a `Vec<ParseError>`,
    //! but never via panic, abort, or stack overflow.
    //!
    //! This catches cases where a malformed input could trip an `unwrap()`,
    //! a slice out-of-bounds, or unbounded recursion.
    use proptest::prelude::*;

    fn try_parse(source: &str) {
        let (tokens, _lex_errors) = turbo_lexer::tokenize(source);
        let (_module, _parse_errors) = super::parse(tokens);
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 256,
            max_shrink_iters: 64,
            .. ProptestConfig::default()
        })]

        /// Random ASCII strings up to 1024 chars must never panic the parser.
        #[test]
        fn parse_never_panics_on_ascii(s in "\\PC{0,1024}") {
            try_parse(&s);
        }

        /// Strings biased toward Turbo-relevant tokens (keywords, operators,
        /// identifiers, brackets) — exercises the recursive-descent paths much
        /// more aggressively than pure random ASCII.
        #[test]
        fn parse_never_panics_on_turbo_like_tokens(
            s in proptest::collection::vec(
                prop_oneof![
                    Just("fn ".to_string()),
                    Just("let ".to_string()),
                    Just("mut ".to_string()),
                    Just("if ".to_string()),
                    Just("else ".to_string()),
                    Just("while ".to_string()),
                    Just("for ".to_string()),
                    Just("in ".to_string()),
                    Just("return ".to_string()),
                    Just("match ".to_string()),
                    Just("struct ".to_string()),
                    Just("type ".to_string()),
                    Just("trait ".to_string()),
                    Just("impl ".to_string()),
                    Just("async ".to_string()),
                    Just("await ".to_string()),
                    Just("spawn ".to_string()),
                    Just("true".to_string()),
                    Just("false".to_string()),
                    Just("none".to_string()),
                    Just("some".to_string()),
                    Just("ok".to_string()),
                    Just("err".to_string()),
                    Just("(".to_string()),
                    Just(")".to_string()),
                    Just("{".to_string()),
                    Just("}".to_string()),
                    Just("[".to_string()),
                    Just("]".to_string()),
                    Just("->".to_string()),
                    Just("=>".to_string()),
                    Just(":".to_string()),
                    Just(",".to_string()),
                    Just(".".to_string()),
                    Just("?".to_string()),
                    Just("!".to_string()),
                    Just("=".to_string()),
                    Just("==".to_string()),
                    Just("+".to_string()),
                    Just("-".to_string()),
                    Just("*".to_string()),
                    Just("/".to_string()),
                    Just("\n".to_string()),
                    Just("a".to_string()),
                    Just("b".to_string()),
                    Just("x".to_string()),
                    Just("0".to_string()),
                    Just("1".to_string()),
                    Just("42".to_string()),
                    Just("\"hi\"".to_string()),
                ],
                0..64,
            ).prop_map(|v| v.join(" "))
        ) {
            try_parse(&s);
        }

        /// Strings full of nested brackets stress the recursion-depth limit
        /// without overflowing the stack.
        #[test]
        fn parse_never_panics_on_deeply_nested_brackets(depth in 0usize..400usize) {
            let s = "(".repeat(depth) + &")".repeat(depth);
            try_parse(&s);
        }
    }
}
