use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};

use turbo_ast::{
    BinOp, Edition, Expr, FnDef, InterpolPart, Item, Module, Spanned, Stmt, TypeExpr, UnaryOp,
};
use turbo_formatter::render_module;
use turbo_lexer::tokenize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversionReport {
    pub path: PathBuf,
    pub destination: Option<PathBuf>,
    pub changed: bool,
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversionError {
    pub path: PathBuf,
    pub message: String,
    pub span: Option<Range<usize>>,
}

impl fmt::Display for ConversionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.span {
            Some(span) => write!(
                f,
                "{}:{}..{}: {}",
                self.path.display(),
                span.start,
                span.end,
                self.message
            ),
            None => write!(f, "{}: {}", self.path.display(), self.message),
        }
    }
}

impl std::error::Error for ConversionError {}

#[derive(Debug, Clone)]
struct Partition {
    declarations: String,
    script: String,
    declared_functions: HashSet<String>,
}

impl Partition {
    fn has_script(&self) -> bool {
        !self.script.trim().is_empty()
    }
}

fn normalize_ts_string_literals(path: &Path, source: &str) -> Result<String, ConversionError> {
    let mut replacements = Vec::new();
    let mut i = 0usize;
    while i < source.len() {
        if source[i..].starts_with("//") {
            i = source[i..]
                .find('\n')
                .map(|offset| i + offset + 1)
                .unwrap_or(source.len());
            continue;
        }
        if source[i..].starts_with("/*") {
            i = source[i + 2..]
                .find("*/")
                .map(|offset| i + 2 + offset + 2)
                .unwrap_or(source.len());
            continue;
        }
        let byte = source.as_bytes()[i];
        if byte == b'`' {
            i = skip_template_literal(path, source, i)?;
            continue;
        }
        if byte == b'"' {
            let end = ts_json_string_end(path, source, i)?;
            let literal = &source[i..end];
            let value: String = serde_json::from_str(literal).map_err(|err| ConversionError {
                path: path.to_path_buf(),
                message: format!(
                    "unsupported TypeScript string literal escape for conversion: {err}"
                ),
                span: Some(i..end),
            })?;
            let encoded = encode_ts_string_for_turbo(path, &value, i..end)?;
            if encoded != literal {
                replacements.push((i..end, encoded));
            }
            i = end;
            continue;
        }
        i += char_len_at(path, source, i)?;
    }
    apply_replacements(source, replacements)
}

fn ts_json_string_end(path: &Path, source: &str, start: usize) -> Result<usize, ConversionError> {
    debug_assert_eq!(source.as_bytes()[start], b'"');
    let mut escaped = false;
    let mut i = start + 1;
    while i < source.len() {
        let ch = next_char_at(path, source, i)?;
        if escaped {
            escaped = false;
            i += ch.len_utf8();
            continue;
        }
        match ch {
            '\\' => {
                escaped = true;
                i += 1;
            }
            '"' => return Ok(i + 1),
            '\n' | '\r' => {
                return Err(ConversionError {
                    path: path.to_path_buf(),
                    message: "unterminated TypeScript string literal before newline".to_string(),
                    span: Some(start..i),
                });
            }
            _ => i += ch.len_utf8(),
        }
    }
    Err(ConversionError {
        path: path.to_path_buf(),
        message: "unterminated TypeScript string literal".to_string(),
        span: Some(start..source.len()),
    })
}

fn encode_ts_string_for_turbo(
    path: &Path,
    value: &str,
    span: Range<usize>,
) -> Result<String, ConversionError> {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\0' => {
                return Err(ConversionError {
                    path: path.to_path_buf(),
                    message:
                        "NUL characters in strings are outside the supported TS conversion subset"
                            .to_string(),
                    span: Some(span),
                });
            }
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '{' => out.push_str("\\{"),
            '}' => out.push_str("\\}"),
            ch if ch.is_control() => {
                return Err(ConversionError {
                    path: path.to_path_buf(),
                    message: format!(
                        "control character U+{:04X} in a string is outside the supported TS conversion subset",
                        ch as u32
                    ),
                    span: Some(span),
                });
            }
            other => out.push(other),
        }
    }
    out.push('"');
    Ok(out)
}

fn skip_template_literal(
    path: &Path,
    source: &str,
    start: usize,
) -> Result<usize, ConversionError> {
    let mut escaped = false;
    let mut i = start + 1;
    while i < source.len() {
        let ch = next_char_at(path, source, i)?;
        if escaped {
            escaped = false;
            i += ch.len_utf8();
            continue;
        }
        match ch {
            '\\' => {
                escaped = true;
                i += 1;
            }
            '`' => return Ok(i + 1),
            _ => i += ch.len_utf8(),
        }
    }
    Err(ConversionError {
        path: path.to_path_buf(),
        message: "unterminated template string".to_string(),
        span: Some(start..source.len()),
    })
}

fn char_len_at(path: &Path, source: &str, i: usize) -> Result<usize, ConversionError> {
    next_char_at(path, source, i).map(|ch| ch.len_utf8())
}

fn next_char_at(path: &Path, source: &str, i: usize) -> Result<char, ConversionError> {
    if i >= source.len() || !source.is_char_boundary(i) {
        return Err(ConversionError {
            path: path.to_path_buf(),
            message: "internal conversion cursor reached an invalid UTF-8 boundary".to_string(),
            span: None,
        });
    }
    source[i..].chars().next().ok_or_else(|| ConversionError {
        path: path.to_path_buf(),
        message: "internal conversion cursor reached end of source unexpectedly".to_string(),
        span: None,
    })
}

/// Convert a bounded, TS-familiar file into canonical Turbo 2027 source.
///
/// The converter lexically separates top-level declarations from script
/// statements, then parses a synthetic Turbo 2027 module and performs all body
/// rewrites and semantic guard checks on Turbo's real AST.
pub fn convert_source(path: &Path, source: &str) -> Result<ConversionReport, ConversionError> {
    let original_source = source;
    let source = normalize_ts_string_literals(path, source)?;
    reject_unsupported_tokens(path, &source)?;
    reject_native_surface(path, &source)?;
    reject_uninitialized_bindings(path, &source)?;

    let partition = partition_top_level(path, &source)?;
    if partition.declared_functions.contains("main") {
        return Err(ConversionError {
            path: path.to_path_buf(),
            message:
                "`function main` is reserved during TS conversion because JavaScript does not auto-execute it; use a different function name and call it at top level"
                    .to_string(),
            span: find_code(&source, "function main").map(|pos| pos..pos + "function main".len()),
        });
    }

    let synthetic_source = synthetic_parse_source(&partition);
    let module = parse_generated_module(path, &synthetic_source, "synthetic `main` wrapper")?;
    let type_context = ConversionTypeContext::from_module(&module);
    let transformed_source = apply_replacements(
        &synthetic_source,
        collect_ts_compat_replacements(path, &module, &type_context, &synthetic_source)?,
    )?;
    let mut module = parse_generated_module(path, &transformed_source, "console/string lowering")?;
    validate_and_rewrite_module(path, &mut module)?;

    let rendered = render_module(&module, &transformed_source, Edition::TypeScript2027);
    validate_rendered(path, &rendered, !partition.has_script())?;

    Ok(ConversionReport {
        path: path.to_path_buf(),
        destination: None,
        changed: rendered != original_source,
        output: rendered,
    })
}

/// Convert a TypeScript file. Without a destination this is a dry run and only
/// returns the converted source. With a destination, the write is create-new
/// only and refuses symlinks, non-regular destinations, and source races.
pub fn convert_file(
    path: &Path,
    destination: Option<&Path>,
) -> Result<ConversionReport, ConversionError> {
    let initial_metadata = std::fs::symlink_metadata(path).map_err(|err| ConversionError {
        path: path.to_path_buf(),
        message: format!("could not stat source file: {err}"),
        span: None,
    })?;
    if !initial_metadata.file_type().is_file() {
        return Err(ConversionError {
            path: path.to_path_buf(),
            message: "refusing to convert non-regular source file".to_string(),
            span: None,
        });
    }
    let source = std::fs::read_to_string(path).map_err(|err| ConversionError {
        path: path.to_path_buf(),
        message: format!("could not read source file: {err}"),
        span: None,
    })?;
    let mut report = convert_source(path, &source)?;

    if let Some(destination) = destination {
        if destination.extension().and_then(|s| s.to_str()) != Some("tb") {
            return Err(ConversionError {
                path: destination.to_path_buf(),
                message: "conversion output path must end in `.tb`".to_string(),
                span: None,
            });
        }
        if let Ok(metadata) = std::fs::symlink_metadata(destination) {
            return Err(ConversionError {
                path: destination.to_path_buf(),
                message: if metadata.file_type().is_symlink() {
                    "refusing to overwrite existing symlink destination".to_string()
                } else {
                    "refusing to overwrite existing conversion destination".to_string()
                },
                span: None,
            });
        }

        let current_source = std::fs::read_to_string(path).map_err(|err| ConversionError {
            path: path.to_path_buf(),
            message: format!("could not re-read source before conversion write: {err}"),
            span: None,
        })?;
        let current_metadata = std::fs::symlink_metadata(path).map_err(|err| ConversionError {
            path: path.to_path_buf(),
            message: format!("could not re-stat source before conversion write: {err}"),
            span: None,
        })?;
        if current_source != source
            || !same_source_file_metadata(&initial_metadata, &current_metadata)
        {
            return Err(ConversionError {
                path: path.to_path_buf(),
                message: "source changed during conversion; refusing to write output".to_string(),
                span: None,
            });
        }

        let parent = destination.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent).map_err(|err| ConversionError {
            path: destination.to_path_buf(),
            message: format!("could not create conversion output directory: {err}"),
            span: None,
        })?;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(destination)
            .map_err(|err| ConversionError {
                path: destination.to_path_buf(),
                message: format!("could not create conversion output file: {err}"),
                span: None,
            })?;
        file.write_all(report.output.as_bytes())
            .and_then(|_| file.sync_all())
            .map_err(|err| ConversionError {
                path: destination.to_path_buf(),
                message: format!("could not write conversion output: {err}"),
                span: None,
            })?;
        report.destination = Some(destination.to_path_buf());
    }

    Ok(report)
}

fn same_source_file_metadata(initial: &std::fs::Metadata, current: &std::fs::Metadata) -> bool {
    if !current.file_type().is_file() || initial.len() != current.len() {
        return false;
    }
    same_source_file_identity(initial, current)
}

#[cfg(unix)]
fn same_source_file_identity(initial: &std::fs::Metadata, current: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;

    initial.dev() == current.dev() && initial.ino() == current.ino()
}

#[cfg(not(unix))]
fn same_source_file_identity(initial: &std::fs::Metadata, current: &std::fs::Metadata) -> bool {
    initial.file_type() == current.file_type()
}

fn synthetic_parse_source(partition: &Partition) -> String {
    let mut source = String::new();
    source.push_str(partition.declarations.trim());
    if partition.has_script() {
        if !source.is_empty() {
            source.push_str("\n\n");
        }
        source.push_str("function main(): void {\n");
        source.push_str(partition.script.trim());
        source.push_str("\n}\n");
    }
    source
}

fn parse_generated_module(
    path: &Path,
    source: &str,
    phase: &'static str,
) -> Result<Module, ConversionError> {
    let (tokens, lex_errors) = tokenize(source);
    if !lex_errors.is_empty() {
        return Err(ConversionError {
            path: path.to_path_buf(),
            message: format!("generated Turbo after {phase} has lex errors"),
            span: None,
        });
    }
    let (module, parse_errors) = turbo_parser::parse_with_edition(tokens, Edition::TypeScript2027);
    if !parse_errors.is_empty() {
        return Err(ConversionError {
            path: path.to_path_buf(),
            message: format!(
                "generated Turbo after {phase} has parse errors: {}",
                parse_errors[0].message
            ),
            span: None,
        });
    }
    Ok(module)
}

fn validate_rendered(path: &Path, source: &str, library: bool) -> Result<(), ConversionError> {
    let module = parse_generated_module(path, source, "formatting rendered output")?;
    let (_prepared, sema) = turbo_sema::prepare(&module, library);
    if !sema.errors.is_empty() {
        return Err(ConversionError {
            path: path.to_path_buf(),
            message: format!(
                "generated Turbo after formatting rendered output has semantic errors: {}",
                sema.errors[0].message
            ),
            span: None,
        });
    }
    Ok(())
}

#[derive(Default)]
struct ConversionTypeContext {
    records: HashMap<String, HashMap<String, TypeExpr>>,
    function_returns: HashMap<String, TypeExpr>,
}

impl ConversionTypeContext {
    fn from_module(module: &Module) -> Self {
        let mut context = Self::default();
        for item in &module.items {
            match &item.node {
                Item::Struct(record) => {
                    context.records.insert(
                        record.name.clone(),
                        record
                            .fields
                            .iter()
                            .map(|field| (field.name.clone(), field.ty.node.clone()))
                            .collect(),
                    );
                }
                Item::Function(function) => {
                    if let Some(return_type) = &function.return_type {
                        context
                            .function_returns
                            .insert(function.name.clone(), return_type.node.clone());
                    }
                }
                _ => {}
            }
        }
        context
    }
}

#[derive(Default, Clone)]
struct ReplacementScope {
    bindings: HashMap<String, TypeExpr>,
}

impl ReplacementScope {
    fn child(&self) -> Self {
        self.clone()
    }
}

fn collect_ts_compat_replacements(
    path: &Path,
    module: &Module,
    context: &ConversionTypeContext,
    source: &str,
) -> Result<Vec<(Range<usize>, String)>, ConversionError> {
    let mut replacements = Vec::new();
    for item in &module.items {
        if let Item::Function(function) = &item.node {
            let mut scope = ReplacementScope::default();
            for param in &function.params {
                scope
                    .bindings
                    .insert(param.name.clone(), param.ty.node.clone());
            }
            collect_ts_compat_expr(
                path,
                &function.body,
                &mut scope,
                context,
                source,
                &mut replacements,
            )?;
        }
    }
    Ok(replacements)
}

fn collect_ts_compat_stmt(
    path: &Path,
    stmt: &Spanned<Stmt>,
    scope: &mut ReplacementScope,
    context: &ConversionTypeContext,
    source: &str,
    replacements: &mut Vec<(Range<usize>, String)>,
) -> Result<(), ConversionError> {
    match &stmt.node {
        Stmt::Let {
            name, ty, value, ..
        } => {
            collect_ts_compat_expr(path, value, scope, context, source, replacements)?;
            if let Some(ty) = ty {
                scope.bindings.insert(name.clone(), ty.node.clone());
            } else if let Some(inferred) = infer_expr_type(value, scope, context) {
                scope.bindings.insert(name.clone(), inferred);
            }
        }
        Stmt::LetDestructure { value, .. }
        | Stmt::Expr(value)
        | Stmt::Defer(value)
        | Stmt::Return(Some(value)) => {
            collect_ts_compat_expr(path, value, scope, context, source, replacements)?;
        }
        Stmt::Return(None) => {}
    }
    Ok(())
}

fn collect_ts_compat_expr(
    path: &Path,
    expr: &Spanned<Expr>,
    scope: &mut ReplacementScope,
    context: &ConversionTypeContext,
    source: &str,
    replacements: &mut Vec<(Range<usize>, String)>,
) -> Result<(), ConversionError> {
    match &expr.node {
        Expr::Call { callee, args } => {
            let mut lowered_console = false;
            match &callee.node {
                Expr::FieldAccess { object, field }
                    if field == "log"
                        && matches!(&object.node, Expr::Ident(name) if name == "console") =>
                {
                    lower_console_args(path, args, scope, context, source, replacements)?;
                    replacements.push((callee.span.clone(), "print".to_string()));
                    lowered_console = true;
                }
                Expr::Ident(name)
                    if name == "log"
                        && matches!(args.first().map(|arg| &arg.node), Some(Expr::Ident(name)) if name == "console") =>
                {
                    if args.len() != 2 {
                        return Err(ConversionError {
                            path: path.to_path_buf(),
                            message:
                                "console.log conversion currently supports exactly one printed value"
                                    .to_string(),
                            span: Some(expr.span.clone()),
                        });
                    }
                    lower_console_args(path, &args[1..], scope, context, source, replacements)?;
                    if let Some(receiver) = args.first() {
                        replacements
                            .push((receiver.span.start..callee.span.end, "print".to_string()));
                    }
                    lowered_console = true;
                }
                _ => {}
            }
            if !lowered_console {
                collect_ts_compat_expr(path, callee, scope, context, source, replacements)?;
            }
            for arg in args {
                collect_ts_compat_expr(path, arg, scope, context, source, replacements)?;
            }
        }
        Expr::Block { stmts, tail_expr } => {
            let mut inner = scope.child();
            for stmt in stmts {
                collect_ts_compat_stmt(path, stmt, &mut inner, context, source, replacements)?;
            }
            if let Some(tail) = tail_expr {
                collect_ts_compat_expr(path, tail, &mut inner, context, source, replacements)?;
            }
        }
        Expr::If {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_ts_compat_expr(path, condition, scope, context, source, replacements)?;
            collect_ts_compat_expr(
                path,
                then_branch,
                &mut scope.child(),
                context,
                source,
                replacements,
            )?;
            if let Some(else_branch) = else_branch {
                collect_ts_compat_expr(
                    path,
                    else_branch,
                    &mut scope.child(),
                    context,
                    source,
                    replacements,
                )?;
            }
        }
        Expr::While { condition, body } => {
            collect_ts_compat_expr(path, condition, scope, context, source, replacements)?;
            collect_ts_compat_expr(
                path,
                body,
                &mut scope.child(),
                context,
                source,
                replacements,
            )?;
        }
        Expr::ForIn {
            var_name,
            iterable,
            body,
            ..
        } => {
            collect_ts_compat_expr(path, iterable, scope, context, source, replacements)?;
            let mut inner = scope.child();
            if let Some(TypeExpr::Array(item)) = infer_expr_type(iterable, scope, context) {
                inner.bindings.insert(var_name.clone(), item.node.clone());
            }
            collect_ts_compat_expr(path, body, &mut inner, context, source, replacements)?;
        }
        Expr::ForClassic {
            init,
            condition,
            step,
            body,
        } => {
            let mut inner = scope.child();
            if let Some(init) = init {
                collect_ts_compat_stmt(path, init, &mut inner, context, source, replacements)?;
            }
            collect_ts_compat_expr(path, condition, &mut inner, context, source, replacements)?;
            if let Some(step) = step {
                collect_ts_compat_expr(path, step, &mut inner, context, source, replacements)?;
            }
            collect_ts_compat_expr(path, body, &mut inner, context, source, replacements)?;
        }
        Expr::Assign { value, .. }
        | Expr::CompoundAssign { value, .. }
        | Expr::FieldAssign { value, .. }
        | Expr::IndexAssign { value, .. }
        | Expr::ArrayPush { value, .. } => {
            collect_ts_compat_expr(path, value, scope, context, source, replacements)?;
        }
        Expr::BinaryOp { left, right, .. } => {
            collect_ts_compat_expr(path, left, scope, context, source, replacements)?;
            collect_ts_compat_expr(path, right, scope, context, source, replacements)?;
        }
        Expr::UnaryOp { expr, .. }
        | Expr::Cast { expr, .. }
        | Expr::Await(expr)
        | Expr::Spawn(expr)
        | Expr::Try(expr)
        | Expr::OkExpr(expr)
        | Expr::ErrExpr(expr)
        | Expr::SomeExpr(expr)
        | Expr::OptionalChain { object: expr, .. } => {
            collect_ts_compat_expr(path, expr, scope, context, source, replacements)?;
        }
        Expr::ArrayLit(items) => {
            for item in items {
                collect_ts_compat_expr(path, item, scope, context, source, replacements)?;
            }
        }
        Expr::Index { object, index } => {
            collect_ts_compat_expr(path, object, scope, context, source, replacements)?;
            collect_ts_compat_expr(path, index, scope, context, source, replacements)?;
        }
        Expr::StructLit { fields, .. } => {
            for (_, value) in fields {
                collect_ts_compat_expr(path, value, scope, context, source, replacements)?;
            }
        }
        Expr::FieldAccess { object, .. } => {
            collect_ts_compat_expr(path, object, scope, context, source, replacements)?;
        }
        Expr::Interpolation(parts) => {
            for part in parts {
                if let InterpolPart::Expr(expr) = part {
                    if is_number_expr(expr, scope, context) {
                        replacements.push((
                            expr.span.clone(),
                            format!("__ts_number_text({})", &source[expr.span.clone()]),
                        ));
                    } else if !is_string_or_bool_expr(expr, scope, context) {
                        return Err(ConversionError {
                            path: path.to_path_buf(),
                            message:
                                "template interpolation uses an unknown or reference value; TS stringification is only converted for known number/string/boolean expressions"
                                    .to_string(),
                            span: Some(expr.span.clone()),
                        });
                    }
                    collect_ts_compat_expr(path, expr, scope, context, source, replacements)?;
                }
            }
        }
        Expr::Closure { params, body, .. } => {
            let mut inner = ReplacementScope::default();
            for param in params {
                inner
                    .bindings
                    .insert(param.name.clone(), param.ty.node.clone());
            }
            collect_ts_compat_expr(path, body, &mut inner, context, source, replacements)?;
        }
        Expr::Match { subject, arms } => {
            collect_ts_compat_expr(path, subject, scope, context, source, replacements)?;
            for arm in arms {
                collect_ts_compat_expr(
                    path,
                    &arm.body,
                    &mut scope.child(),
                    context,
                    source,
                    replacements,
                )?;
            }
        }
        Expr::IfLet {
            value,
            then_branch,
            else_branch,
            ..
        } => {
            collect_ts_compat_expr(path, value, scope, context, source, replacements)?;
            collect_ts_compat_expr(
                path,
                then_branch,
                &mut scope.child(),
                context,
                source,
                replacements,
            )?;
            if let Some(else_branch) = else_branch {
                collect_ts_compat_expr(
                    path,
                    else_branch,
                    &mut scope.child(),
                    context,
                    source,
                    replacements,
                )?;
            }
        }
        Expr::Range { start, end }
        | Expr::NullCoalesce {
            value: start,
            default: end,
        } => {
            collect_ts_compat_expr(path, start, scope, context, source, replacements)?;
            collect_ts_compat_expr(path, end, scope, context, source, replacements)?;
        }
        Expr::MapLit(entries) => {
            for (key, value) in entries {
                collect_ts_compat_expr(path, key, scope, context, source, replacements)?;
                collect_ts_compat_expr(path, value, scope, context, source, replacements)?;
            }
        }
        Expr::IntLit(_)
        | Expr::FloatLit(_)
        | Expr::StringLit(_)
        | Expr::BoolLit(_)
        | Expr::Unit
        | Expr::Ident(_)
        | Expr::EnumVariant { .. }
        | Expr::NoneExpr
        | Expr::Break
        | Expr::Continue
        | Expr::Update { .. } => {}
    }
    Ok(())
}

fn lower_console_args(
    path: &Path,
    args: &[Spanned<Expr>],
    scope: &ReplacementScope,
    context: &ConversionTypeContext,
    source: &str,
    replacements: &mut Vec<(Range<usize>, String)>,
) -> Result<(), ConversionError> {
    if args.len() != 1 {
        return Err(ConversionError {
            path: path.to_path_buf(),
            message: "console.log conversion currently supports exactly one printed value"
                .to_string(),
            span: args
                .first()
                .and_then(|first| args.last().map(|last| first.span.start..last.span.end)),
        });
    }
    let arg = &args[0];
    if matches!(arg.node, Expr::Interpolation(_)) {
        return Ok(());
    }
    if is_number_expr(arg, scope, context) {
        replacements.push((
            arg.span.clone(),
            format!("__ts_number_text({})", &source[arg.span.clone()]),
        ));
    } else if !is_string_or_bool_expr(arg, scope, context) {
        return Err(ConversionError {
            path: path.to_path_buf(),
            message:
                "console.log argument has unknown/reference TS stringification semantics; only known number/string/boolean values are converted"
                    .to_string(),
            span: Some(arg.span.clone()),
        });
    }
    Ok(())
}

fn infer_expr_type(
    expr: &Spanned<Expr>,
    scope: &ReplacementScope,
    context: &ConversionTypeContext,
) -> Option<TypeExpr> {
    match &expr.node {
        Expr::IntLit(_) | Expr::FloatLit(_) => Some(TypeExpr::Named("float".to_string())),
        Expr::StringLit(_) => Some(TypeExpr::Named("str".to_string())),
        Expr::BoolLit(_) => Some(TypeExpr::Named("bool".to_string())),
        Expr::Ident(name) => scope.bindings.get(name).cloned(),
        Expr::Call { callee, .. } => {
            if let Expr::Ident(name) = &callee.node {
                context.function_returns.get(name).cloned()
            } else {
                None
            }
        }
        Expr::StructLit { name, .. } => Some(TypeExpr::Named(name.clone())),
        Expr::FieldAccess { object, field } if field == "length" => {
            infer_expr_type(object, scope, context).and_then(|ty| {
                if matches!(ty, TypeExpr::Array(_)) {
                    Some(TypeExpr::Named("float".to_string()))
                } else {
                    None
                }
            })
        }
        Expr::FieldAccess { object, field } => {
            let object_ty = infer_expr_type(object, scope, context)?;
            let TypeExpr::Named(record) = object_ty else {
                return None;
            };
            context
                .records
                .get(&record)
                .and_then(|fields| fields.get(field).cloned())
        }
        Expr::Index { object, .. } => {
            let object_ty = infer_expr_type(object, scope, context)?;
            if let TypeExpr::Array(item) = object_ty {
                Some(item.node)
            } else {
                None
            }
        }
        Expr::BinaryOp { op, .. } => match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod => {
                Some(TypeExpr::Named("float".to_string()))
            }
            BinOp::Eq
            | BinOp::NotEq
            | BinOp::Less
            | BinOp::LessEq
            | BinOp::Greater
            | BinOp::GreaterEq
            | BinOp::And
            | BinOp::Or => Some(TypeExpr::Named("bool".to_string())),
        },
        _ => None,
    }
}

fn is_number_expr(
    expr: &Spanned<Expr>,
    scope: &ReplacementScope,
    context: &ConversionTypeContext,
) -> bool {
    infer_expr_type(expr, scope, context).is_some_and(|ty| is_number_type(&ty))
}

fn is_string_or_bool_expr(
    expr: &Spanned<Expr>,
    scope: &ReplacementScope,
    context: &ConversionTypeContext,
) -> bool {
    infer_expr_type(expr, scope, context).is_some_and(|ty| is_string_type(&ty) || is_bool_type(&ty))
}

fn is_number_type(ty: &TypeExpr) -> bool {
    matches!(ty, TypeExpr::Named(name) if matches!(name.as_str(), "number" | "float" | "f64" | "int" | "i64"))
}

fn is_string_type(ty: &TypeExpr) -> bool {
    matches!(ty, TypeExpr::Named(name) if matches!(name.as_str(), "string" | "str"))
}

fn is_bool_type(ty: &TypeExpr) -> bool {
    matches!(ty, TypeExpr::Named(name) if matches!(name.as_str(), "boolean" | "bool"))
}

fn apply_replacements(
    source: &str,
    mut replacements: Vec<(Range<usize>, String)>,
) -> Result<String, ConversionError> {
    replacements.sort_by_key(|(range, _)| range.start);
    for pair in replacements.windows(2) {
        if pair[0].0.end > pair[1].0.start {
            return Err(ConversionError {
                path: PathBuf::from("<converted>"),
                message: "internal conversion error: overlapping source replacements".to_string(),
                span: Some(pair[0].0.clone()),
            });
        }
    }
    let mut out = source.to_string();
    for (range, replacement) in replacements.into_iter().rev() {
        out.replace_range(range, &replacement);
    }
    Ok(out)
}

fn validate_and_rewrite_module(path: &Path, module: &mut Module) -> Result<(), ConversionError> {
    let mut function_sigs = HashSet::new();
    let mut function_returns = HashMap::new();
    for item in &module.items {
        if let Item::Function(function) = &item.node {
            if function.name != "main" {
                reject_reserved_name(path, &function.name, item.span.clone())?;
            }
            function_sigs.insert(function.name.clone());
            if let Some(return_type) = &function.return_type {
                function_returns.insert(function.name.clone(), return_type.node.clone());
            }
        }
    }

    for item in &mut module.items {
        if let Item::Function(function) = &mut item.node {
            validate_and_rewrite_function(path, function, &function_sigs, &function_returns)?;
        }
    }
    Ok(())
}

fn validate_and_rewrite_function(
    path: &Path,
    function: &mut FnDef,
    function_sigs: &HashSet<String>,
    function_returns: &HashMap<String, TypeExpr>,
) -> Result<(), ConversionError> {
    let mut scope = AstScope {
        function_returns: function_returns.clone(),
        ..Default::default()
    };
    for param in &function.params {
        reject_reserved_name(path, &param.name, param.span.clone())?;
        scope.bindings.insert(param.name.clone());
        scope
            .binding_types
            .insert(param.name.clone(), param.ty.node.clone());
        if is_managed_type_expr(&param.ty.node) {
            scope.managed_params.insert(param.name.clone());
            scope.reference_bindings.insert(param.name.clone());
        }
    }
    validate_and_rewrite_expr(path, &mut function.body, function_sigs, &mut scope)
}

#[derive(Default, Clone)]
struct AstScope {
    bindings: HashSet<String>,
    aliases: HashMap<String, String>,
    mutated: HashSet<String>,
    managed_params: HashSet<String>,
    reference_bindings: HashSet<String>,
    binding_types: HashMap<String, TypeExpr>,
    function_returns: HashMap<String, TypeExpr>,
}

impl AstScope {
    fn child(&self) -> Self {
        Self {
            bindings: self.bindings.clone(),
            aliases: self.aliases.clone(),
            mutated: self.mutated.clone(),
            managed_params: self.managed_params.clone(),
            reference_bindings: self.reference_bindings.clone(),
            binding_types: self.binding_types.clone(),
            function_returns: self.function_returns.clone(),
        }
    }

    fn merge_outer_aliases_from(&mut self, child: &AstScope) {
        for (alias, original) in &child.aliases {
            if self.bindings.contains(alias) {
                self.aliases.insert(alias.clone(), original.clone());
            }
        }
        for name in &child.reference_bindings {
            if self.bindings.contains(name) {
                self.reference_bindings.insert(name.clone());
            }
        }
    }

    fn mark_mutated(
        &mut self,
        path: &Path,
        name: &str,
        span: Range<usize>,
    ) -> Result<(), ConversionError> {
        if self.managed_params.contains(name) {
            return Err(ConversionError {
                path: path.to_path_buf(),
                message: format!(
                    "mutation of managed parameter `{name}` would mutate the caller in JavaScript but not in Turbo"
                ),
                span: Some(span),
            });
        }
        self.mutated.insert(name.to_string());
        for (alias, original) in &self.aliases {
            if alias == name || original == name {
                return Err(ConversionError {
                    path: path.to_path_buf(),
                    message: format!(
                        "shared-reference alias `{alias} = {original}` is mutated; Turbo copy-on-write semantics would not match JavaScript aliasing"
                    ),
                    span: Some(span),
                });
            }
        }
        Ok(())
    }
}

fn validate_and_rewrite_stmt(
    path: &Path,
    stmt: &mut Spanned<Stmt>,
    function_sigs: &HashSet<String>,
    scope: &mut AstScope,
) -> Result<(), ConversionError> {
    match &mut stmt.node {
        Stmt::Let {
            name, ty, value, ..
        } => {
            reject_reserved_name(path, name, stmt.span.clone())?;
            reject_reference_shadowing(path, name, scope, stmt.span.clone())?;
            validate_and_rewrite_expr(path, value, function_sigs, scope)?;
            track_reference_binding(path, name, value, scope, stmt.span.clone())?;
            if let Some(ty) = ty {
                scope.binding_types.insert(name.clone(), ty.node.clone());
            }
            scope.bindings.insert(name.clone());
        }
        Stmt::LetDestructure { fields, value, .. } => {
            for field in fields.iter() {
                reject_reserved_name(path, field, stmt.span.clone())?;
                reject_reference_shadowing(path, field, scope, stmt.span.clone())?;
            }
            validate_and_rewrite_expr(path, value, function_sigs, scope)?;
            scope.bindings.extend(fields.iter().cloned());
        }
        Stmt::Expr(expr) | Stmt::Defer(expr) => {
            validate_and_rewrite_expr(path, expr, function_sigs, scope)?;
        }
        Stmt::Return(Some(expr)) => {
            reject_reference_choice(path, "return value", expr, scope, expr.span.clone())?;
            if let Some(name) = alias_reference_root(expr, scope) {
                reject_returned_reference(path, &name, expr.span.clone(), scope)?;
            }
            if expr_embeds_reference(expr, scope) {
                return Err(ConversionError {
                    path: path.to_path_buf(),
                    message:
                        "return value embeds an existing JavaScript reference; Turbo copy-on-write semantics cannot preserve that alias"
                            .to_string(),
                    span: Some(expr.span.clone()),
                });
            }
            validate_and_rewrite_expr(path, expr, function_sigs, scope)?;
        }
        Stmt::Return(None) => {}
    }
    Ok(())
}

fn validate_and_rewrite_expr(
    path: &Path,
    expr: &mut Spanned<Expr>,
    function_sigs: &HashSet<String>,
    scope: &mut AstScope,
) -> Result<(), ConversionError> {
    match &mut expr.node {
        Expr::Call { callee, args } => {
            validate_and_rewrite_expr(path, callee, function_sigs, scope)?;
            for arg in args.iter_mut() {
                validate_and_rewrite_expr(path, arg, function_sigs, scope)?;
            }
            validate_known_call(path, expr, function_sigs)?;
            if let Expr::Call { callee, args } = &expr.node {
                if matches!(&callee.node, Expr::Ident(name) if name == "push") {
                    if let Some(Spanned {
                        node: Expr::Ident(target),
                        span,
                    }) = args.first()
                    {
                        scope.mark_mutated(path, target, span.clone())?;
                    } else if let Some(first) = args.first() {
                        if let Some(target) = root_ident(first) {
                            scope.mark_mutated(path, &target, first.span.clone())?;
                        }
                    }
                }
            }
        }
        Expr::Block { stmts, tail_expr } => {
            let mut inner = scope.child();
            for stmt in stmts {
                validate_and_rewrite_stmt(path, stmt, function_sigs, &mut inner)?;
            }
            if let Some(tail) = tail_expr {
                validate_and_rewrite_expr(path, tail, function_sigs, &mut inner)?;
            }
            scope.merge_outer_aliases_from(&inner);
        }
        Expr::If {
            condition,
            then_branch,
            else_branch,
        } => {
            validate_condition(path, condition)?;
            validate_and_rewrite_expr(path, condition, function_sigs, scope)?;
            let mut then_scope = scope.child();
            validate_and_rewrite_expr(path, then_branch, function_sigs, &mut then_scope)?;
            scope.merge_outer_aliases_from(&then_scope);
            if let Some(else_branch) = else_branch {
                let mut else_scope = scope.child();
                validate_and_rewrite_expr(path, else_branch, function_sigs, &mut else_scope)?;
                scope.merge_outer_aliases_from(&else_scope);
            }
        }
        Expr::While { condition, body } => {
            validate_condition(path, condition)?;
            validate_and_rewrite_expr(path, condition, function_sigs, scope)?;
            let mut inner = scope.child();
            validate_and_rewrite_expr(path, body, function_sigs, &mut inner)?;
            scope.merge_outer_aliases_from(&inner);
        }
        Expr::ForIn {
            var_name,
            iterable,
            body,
            ..
        } => {
            reject_reference_shadowing(path, var_name, scope, expr.span.clone())?;
            validate_and_rewrite_expr(path, iterable, function_sigs, scope)?;
            let mut inner = scope.child();
            inner.bindings.insert(var_name.clone());
            validate_and_rewrite_expr(path, body, function_sigs, &mut inner)?;
            scope.merge_outer_aliases_from(&inner);
        }
        Expr::ForClassic {
            init,
            condition,
            step,
            body,
        } => {
            let mut inner = scope.child();
            if let Some(init) = init {
                validate_and_rewrite_stmt(path, init, function_sigs, &mut inner)?;
            }
            validate_condition(path, condition)?;
            validate_and_rewrite_expr(path, condition, function_sigs, &mut inner)?;
            if let Some(step) = step {
                validate_and_rewrite_expr(path, step, function_sigs, &mut inner)?;
            }
            validate_and_rewrite_expr(path, body, function_sigs, &mut inner)?;
            scope.merge_outer_aliases_from(&inner);
        }
        Expr::Assign { target, value } => {
            validate_and_rewrite_expr(path, value, function_sigs, scope)?;
            let target = target.clone();
            scope.aliases.remove(&target);
            track_reference_binding(path, &target, value, scope, expr.span.clone())?;
        }
        Expr::CompoundAssign { target, value, .. } => {
            scope.mark_mutated(path, target, expr.span.clone())?;
            validate_and_rewrite_expr(path, value, function_sigs, scope)?;
        }
        Expr::FieldAssign { object, value, .. } => {
            if let Some(target) = root_ident(object) {
                scope.mark_mutated(path, &target, object.span.clone())?;
            }
            validate_and_rewrite_expr(path, object, function_sigs, scope)?;
            validate_and_rewrite_expr(path, value, function_sigs, scope)?;
        }
        Expr::IndexAssign {
            object,
            index,
            value,
        } => {
            if let Some(target) = root_ident(object) {
                scope.mark_mutated(path, &target, object.span.clone())?;
            }
            validate_and_rewrite_expr(path, object, function_sigs, scope)?;
            validate_and_rewrite_expr(path, index, function_sigs, scope)?;
            validate_and_rewrite_expr(path, value, function_sigs, scope)?;
        }
        Expr::Update { target, .. } => {
            scope.mark_mutated(path, target, expr.span.clone())?;
        }
        Expr::Closure { params, body, .. } => {
            for param in params.iter() {
                reject_reference_shadowing(path, &param.name, scope, param.span.clone())?;
            }
            let param_names = params
                .iter()
                .map(|p| p.name.clone())
                .collect::<HashSet<_>>();
            let mut used = HashSet::new();
            let mut bound = param_names.clone();
            collect_free_idents(body, &mut bound, function_sigs, &mut used);
            if !used.is_empty() {
                return Err(ConversionError {
                    path: path.to_path_buf(),
                    message: format!(
                        "closures that capture outer variables are not converted yet: {}",
                        sorted_names(&used).join(", ")
                    ),
                    span: Some(expr.span.clone()),
                });
            }
            let mut inner = AstScope::default();
            inner.bindings.extend(param_names);
            validate_and_rewrite_expr(path, body, function_sigs, &mut inner)?;
        }
        Expr::BinaryOp { left, right, .. } => {
            validate_and_rewrite_expr(path, left, function_sigs, scope)?;
            validate_and_rewrite_expr(path, right, function_sigs, scope)?;
        }
        Expr::UnaryOp { expr, .. }
        | Expr::Cast { expr, .. }
        | Expr::Await(expr)
        | Expr::Spawn(expr)
        | Expr::Try(expr)
        | Expr::OkExpr(expr)
        | Expr::ErrExpr(expr)
        | Expr::SomeExpr(expr) => {
            validate_and_rewrite_expr(path, expr, function_sigs, scope)?;
        }
        Expr::ArrayLit(items) => {
            for item in items {
                validate_and_rewrite_expr(path, item, function_sigs, scope)?;
            }
        }
        Expr::Index { object, index } => {
            validate_and_rewrite_expr(path, object, function_sigs, scope)?;
            validate_and_rewrite_expr(path, index, function_sigs, scope)?;
        }
        Expr::StructLit { fields, .. } => {
            for (_, value) in fields {
                validate_and_rewrite_expr(path, value, function_sigs, scope)?;
            }
        }
        Expr::FieldAccess { object, .. } => {
            validate_and_rewrite_expr(path, object, function_sigs, scope)?;
        }
        Expr::Interpolation(parts) => {
            for part in parts {
                if let InterpolPart::Expr(expr) = part {
                    validate_and_rewrite_expr(path, expr, function_sigs, scope)?;
                }
            }
        }
        Expr::Match { subject, arms } => {
            validate_and_rewrite_expr(path, subject, function_sigs, scope)?;
            for arm in arms {
                reject_pattern_reference_shadowing(
                    path,
                    &arm.pattern.node,
                    scope,
                    arm.pattern.span.clone(),
                )?;
                validate_and_rewrite_expr(path, &mut arm.body, function_sigs, &mut scope.child())?;
            }
        }
        Expr::IfLet {
            pattern,
            value,
            then_branch,
            else_branch,
        } => {
            reject_pattern_reference_shadowing(path, &pattern.node, scope, pattern.span.clone())?;
            validate_and_rewrite_expr(path, value, function_sigs, scope)?;
            validate_and_rewrite_expr(path, then_branch, function_sigs, &mut scope.child())?;
            if let Some(else_branch) = else_branch {
                validate_and_rewrite_expr(path, else_branch, function_sigs, &mut scope.child())?;
            }
        }
        Expr::Range { start, end }
        | Expr::NullCoalesce {
            value: start,
            default: end,
        } => {
            validate_and_rewrite_expr(path, start, function_sigs, scope)?;
            validate_and_rewrite_expr(path, end, function_sigs, scope)?;
        }
        Expr::MapLit(entries) => {
            for (key, value) in entries {
                validate_and_rewrite_expr(path, key, function_sigs, scope)?;
                validate_and_rewrite_expr(path, value, function_sigs, scope)?;
            }
        }
        Expr::OptionalChain { object, .. } => {
            validate_and_rewrite_expr(path, object, function_sigs, scope)?;
        }
        Expr::ArrayPush { target, value } => {
            scope.mark_mutated(path, target, expr.span.clone())?;
            validate_and_rewrite_expr(path, value, function_sigs, scope)?;
        }
        Expr::IntLit(_)
        | Expr::FloatLit(_)
        | Expr::StringLit(_)
        | Expr::BoolLit(_)
        | Expr::Unit
        | Expr::Ident(_)
        | Expr::EnumVariant { .. }
        | Expr::NoneExpr
        | Expr::Break
        | Expr::Continue => {}
    }
    Ok(())
}

fn validate_known_call(
    path: &Path,
    expr: &Spanned<Expr>,
    function_sigs: &HashSet<String>,
) -> Result<(), ConversionError> {
    let Expr::Call { callee, .. } = &expr.node else {
        return Ok(());
    };
    let Expr::Ident(name) = &callee.node else {
        return Ok(());
    };
    if turbo_sema::is_builtin_function(name) || function_sigs.contains(name) {
        return Ok(());
    }
    Err(ConversionError {
        path: path.to_path_buf(),
        message: format!("unknown call `{name}` is outside the checked TS conversion subset"),
        span: Some(callee.span.clone()),
    })
}

const RESERVED_CONVERSION_NAMES: &[&str] = &["main", "console"];

fn reject_reserved_name(
    path: &Path,
    name: &str,
    span: Range<usize>,
) -> Result<(), ConversionError> {
    if RESERVED_CONVERSION_NAMES.contains(&name) || turbo_sema::is_builtin_function(name) {
        return Err(ConversionError {
            path: path.to_path_buf(),
            message: format!(
                "`{name}` is reserved by the TypeScript converter; rename the source binding before conversion"
            ),
            span: Some(span),
        });
    }
    Ok(())
}

fn reject_returned_reference(
    path: &Path,
    name: &str,
    span: Range<usize>,
    scope: &AstScope,
) -> Result<(), ConversionError> {
    if scope.managed_params.contains(name) {
        return Err(ConversionError {
            path: path.to_path_buf(),
            message: format!(
                "returning managed parameter `{name}` can create aliasing semantics that the bounded converter cannot prove"
            ),
            span: Some(span),
        });
    }
    if scope.reference_bindings.contains(name) {
        return Err(ConversionError {
            path: path.to_path_buf(),
            message: format!(
                "returning existing JavaScript reference `{name}` can create aliasing semantics that the bounded converter cannot prove"
            ),
            span: Some(span),
        });
    }
    Ok(())
}

fn reject_reference_shadowing(
    path: &Path,
    name: &str,
    scope: &AstScope,
    span: Range<usize>,
) -> Result<(), ConversionError> {
    if scope.reference_bindings.contains(name) {
        return Err(ConversionError {
            path: path.to_path_buf(),
            message: format!(
                "inner binding `{name}` shadows a reference-tracked outer binding; the bounded converter cannot safely distinguish those aliases yet"
            ),
            span: Some(span),
        });
    }
    Ok(())
}

fn reject_pattern_reference_shadowing(
    path: &Path,
    pattern: &turbo_ast::Pattern,
    scope: &AstScope,
    span: Range<usize>,
) -> Result<(), ConversionError> {
    match pattern {
        turbo_ast::Pattern::Ident(name)
        | turbo_ast::Pattern::Ok(name)
        | turbo_ast::Pattern::Err(name)
        | turbo_ast::Pattern::Some(name) => {
            reject_reference_shadowing(path, name, scope, span)?;
        }
        turbo_ast::Pattern::VariantDestructure { bindings, .. } => {
            for name in bindings {
                reject_reference_shadowing(path, name, scope, span.clone())?;
            }
        }
        turbo_ast::Pattern::Wildcard
        | turbo_ast::Pattern::IntLit(_)
        | turbo_ast::Pattern::BoolLit(_)
        | turbo_ast::Pattern::StringLit(_)
        | turbo_ast::Pattern::None => {}
    }
    Ok(())
}

fn track_reference_binding(
    path: &Path,
    name: &str,
    value: &Spanned<Expr>,
    scope: &mut AstScope,
    span: Range<usize>,
) -> Result<(), ConversionError> {
    reject_reference_choice(path, name, value, scope, span.clone())?;
    if let Some(original) = alias_reference_root(value, scope) {
        scope.aliases.insert(name.to_string(), original);
        scope.reference_bindings.insert(name.to_string());
    }

    let embedded = embedded_reference_roots(value, scope);
    match embedded.as_slice() {
        [] => {}
        [root] => {
            scope.aliases.insert(name.to_string(), root.clone());
            scope.reference_bindings.insert(name.to_string());
        }
        _ => {
            return Err(ConversionError {
                path: path.to_path_buf(),
                message: format!(
                    "binding `{name}` embeds multiple existing JavaScript references; the converter cannot prove Turbo copy-on-write aliasing matches"
                ),
                span: Some(span),
            });
        }
    }

    if expr_allocates_reference(value) {
        scope.reference_bindings.insert(name.to_string());
    }
    Ok(())
}

fn reject_reference_choice(
    path: &Path,
    name: &str,
    expr: &Spanned<Expr>,
    scope: &AstScope,
    span: Range<usize>,
) -> Result<(), ConversionError> {
    if expr_contains_reference_choice(expr, scope) {
        return Err(ConversionError {
            path: path.to_path_buf(),
            message: format!(
                "binding `{name}` chooses between JavaScript reference values; the bounded converter cannot preserve conditional aliasing under Turbo copy-on-write semantics"
            ),
            span: Some(span),
        });
    }
    Ok(())
}

fn expr_contains_reference_choice(expr: &Spanned<Expr>, scope: &AstScope) -> bool {
    match &expr.node {
        Expr::IntLit(_)
        | Expr::FloatLit(_)
        | Expr::StringLit(_)
        | Expr::BoolLit(_)
        | Expr::Unit
        | Expr::Ident(_)
        | Expr::EnumVariant { .. }
        | Expr::NoneExpr
        | Expr::Break
        | Expr::Continue
        | Expr::Update { .. } => false,
        Expr::BinaryOp { left, right, .. } => {
            expr_contains_reference_choice(left, scope)
                || expr_contains_reference_choice(right, scope)
        }
        Expr::UnaryOp { expr, .. }
        | Expr::Cast { expr, .. }
        | Expr::OkExpr(expr)
        | Expr::ErrExpr(expr)
        | Expr::SomeExpr(expr)
        | Expr::Await(expr)
        | Expr::Spawn(expr)
        | Expr::Try(expr) => expr_contains_reference_choice(expr, scope),
        Expr::Call { callee, args } => {
            expr_contains_reference_choice(callee, scope)
                || args
                    .iter()
                    .any(|arg| expr_contains_reference_choice(arg, scope))
        }
        Expr::If {
            condition,
            then_branch,
            else_branch,
        } => {
            expr_contains_reference_choice(condition, scope)
                || branch_may_choose_existing_reference(then_branch, scope)
                || else_branch
                    .as_deref()
                    .is_some_and(|branch| branch_may_choose_existing_reference(branch, scope))
        }
        Expr::Block { stmts, tail_expr } => {
            stmts
                .iter()
                .any(|stmt| stmt_contains_reference_choice(stmt, scope))
                || tail_expr
                    .as_deref()
                    .is_some_and(|tail| expr_contains_reference_choice(tail, scope))
        }
        Expr::Assign { value, .. }
        | Expr::CompoundAssign { value, .. }
        | Expr::ArrayPush { value, .. } => expr_contains_reference_choice(value, scope),
        Expr::FieldAssign { object, value, .. } => {
            expr_contains_reference_choice(object, scope)
                || expr_contains_reference_choice(value, scope)
        }
        Expr::IndexAssign {
            object,
            index,
            value,
        } => {
            expr_contains_reference_choice(object, scope)
                || expr_contains_reference_choice(index, scope)
                || expr_contains_reference_choice(value, scope)
        }
        Expr::While { condition, body } => {
            expr_contains_reference_choice(condition, scope)
                || expr_contains_reference_choice(body, scope)
        }
        Expr::ForIn { iterable, body, .. } => {
            expr_contains_reference_choice(iterable, scope)
                || expr_contains_reference_choice(body, scope)
        }
        Expr::ForClassic {
            init,
            condition,
            step,
            body,
        } => {
            init.as_deref()
                .is_some_and(|stmt| stmt_contains_reference_choice(stmt, scope))
                || expr_contains_reference_choice(condition, scope)
                || step
                    .as_deref()
                    .is_some_and(|step| expr_contains_reference_choice(step, scope))
                || expr_contains_reference_choice(body, scope)
        }
        Expr::Range { start, end } => {
            expr_contains_reference_choice(start, scope)
                || expr_contains_reference_choice(end, scope)
        }
        Expr::ArrayLit(items) => items
            .iter()
            .any(|item| expr_contains_reference_choice(item, scope)),
        Expr::Index { object, index } => {
            expr_contains_reference_choice(object, scope)
                || expr_contains_reference_choice(index, scope)
        }
        Expr::StructLit { fields, .. } => fields
            .iter()
            .any(|(_, value)| expr_contains_reference_choice(value, scope)),
        Expr::FieldAccess { object, .. } | Expr::OptionalChain { object, .. } => {
            expr_contains_reference_choice(object, scope)
        }
        Expr::Match { subject, arms } => {
            expr_contains_reference_choice(subject, scope)
                || arms.iter().any(|arm| {
                    arm.guard
                        .as_ref()
                        .is_some_and(|guard| expr_contains_reference_choice(guard, scope))
                        || expr_contains_reference_choice(&arm.body, scope)
                })
        }
        Expr::Interpolation(parts) => parts.iter().any(|part| match part {
            InterpolPart::Lit(_) => false,
            InterpolPart::Expr(expr) => expr_contains_reference_choice(expr, scope),
        }),
        Expr::Closure { body, .. } => expr_contains_reference_choice(body, scope),
        Expr::NullCoalesce { value, default } => {
            branch_may_choose_existing_reference(value, scope)
                || branch_may_choose_existing_reference(default, scope)
        }
        Expr::IfLet {
            value,
            then_branch,
            else_branch,
            ..
        } => {
            expr_contains_reference_choice(value, scope)
                || expr_contains_reference_choice(then_branch, scope)
                || else_branch
                    .as_deref()
                    .is_some_and(|branch| expr_contains_reference_choice(branch, scope))
        }
        Expr::MapLit(entries) => entries.iter().any(|(key, value)| {
            expr_contains_reference_choice(key, scope)
                || expr_contains_reference_choice(value, scope)
        }),
    }
}

fn stmt_contains_reference_choice(stmt: &Spanned<Stmt>, scope: &AstScope) -> bool {
    match &stmt.node {
        Stmt::Let { value, .. } | Stmt::LetDestructure { value, .. } => {
            expr_contains_reference_choice(value, scope)
        }
        Stmt::Expr(expr) | Stmt::Defer(expr) | Stmt::Return(Some(expr)) => {
            expr_contains_reference_choice(expr, scope)
        }
        Stmt::Return(None) => false,
    }
}

fn branch_may_choose_existing_reference(expr: &Spanned<Expr>, scope: &AstScope) -> bool {
    if let Expr::Block {
        stmts,
        tail_expr: Some(tail),
    } = &expr.node
    {
        if stmts.is_empty() {
            return branch_may_choose_existing_reference(tail, scope);
        }
    }

    alias_reference_root(expr, scope).is_some()
        || expr_embeds_reference(expr, scope)
        || managed_return_call(expr, scope)
        || expr_contains_reference_choice(expr, scope)
}

fn managed_return_call(expr: &Spanned<Expr>, scope: &AstScope) -> bool {
    let Expr::Call { callee, .. } = &expr.node else {
        return false;
    };
    let Expr::Ident(name) = &callee.node else {
        return false;
    };
    scope
        .function_returns
        .get(name)
        .is_some_and(is_managed_type_expr)
}

fn embedded_reference_roots(expr: &Spanned<Expr>, scope: &AstScope) -> Vec<String> {
    let mut roots = HashSet::new();
    collect_embedded_reference_roots(expr, scope, &mut roots);
    let mut roots = roots.into_iter().collect::<Vec<_>>();
    roots.sort();
    roots
}

fn collect_embedded_reference_roots(
    expr: &Spanned<Expr>,
    scope: &AstScope,
    roots: &mut HashSet<String>,
) {
    match &expr.node {
        Expr::StructLit { fields, .. } => {
            for (_, value) in fields {
                collect_reference_expr_roots(value, scope, roots);
            }
        }
        Expr::ArrayLit(items) => {
            for item in items {
                collect_reference_expr_roots(item, scope, roots);
            }
        }
        _ => {}
    }
}

fn collect_reference_expr_roots(
    expr: &Spanned<Expr>,
    scope: &AstScope,
    roots: &mut HashSet<String>,
) {
    if let Some(root) = alias_reference_root(expr, scope) {
        roots.insert(root);
    }
    collect_embedded_reference_roots(expr, scope, roots);
}

fn expr_embeds_reference(expr: &Spanned<Expr>, scope: &AstScope) -> bool {
    !embedded_reference_roots(expr, scope).is_empty()
}

fn expr_allocates_reference(expr: &Spanned<Expr>) -> bool {
    matches!(
        expr.node,
        Expr::ArrayLit(_) | Expr::StructLit { .. } | Expr::Closure { .. }
    )
}

fn validate_condition(path: &Path, condition: &Spanned<Expr>) -> Result<(), ConversionError> {
    match &condition.node {
        Expr::BoolLit(_)
        | Expr::Ident(_)
        | Expr::FieldAccess { .. }
        | Expr::BinaryOp {
            op:
                BinOp::Eq
                | BinOp::NotEq
                | BinOp::Less
                | BinOp::LessEq
                | BinOp::Greater
                | BinOp::GreaterEq
                | BinOp::And
                | BinOp::Or,
            ..
        }
        | Expr::UnaryOp {
            op: UnaryOp::Not, ..
        } => Ok(()),
        _ => Err(ConversionError {
            path: path.to_path_buf(),
            message:
                "truthiness/coercion conditions are outside the supported TS conversion subset"
                    .to_string(),
            span: Some(condition.span.clone()),
        }),
    }
}

fn root_ident(expr: &Spanned<Expr>) -> Option<String> {
    match &expr.node {
        Expr::Ident(name) => Some(name.clone()),
        Expr::FieldAccess { object, .. } | Expr::Index { object, .. } => root_ident(object),
        _ => None,
    }
}

fn alias_reference_root(expr: &Spanned<Expr>, scope: &AstScope) -> Option<String> {
    match &expr.node {
        Expr::Ident(name)
            if scope.reference_bindings.contains(name) || scope.managed_params.contains(name) =>
        {
            Some(name.clone())
        }
        Expr::FieldAccess { object, field } if field != "length" => {
            let root = root_ident(object)?;
            if scope.reference_bindings.contains(&root) || scope.managed_params.contains(&root) {
                Some(root)
            } else {
                None
            }
        }
        Expr::Index { object, .. } => {
            let root = root_ident(object)?;
            let object_ty = infer_ast_scope_expr_type(object, scope)?;
            if indexed_value_is_reference(&object_ty) {
                Some(root)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn infer_ast_scope_expr_type(expr: &Spanned<Expr>, scope: &AstScope) -> Option<TypeExpr> {
    match &expr.node {
        Expr::Ident(name) => scope.binding_types.get(name).cloned(),
        Expr::Index { object, .. } => {
            let object_ty = infer_ast_scope_expr_type(object, scope)?;
            if let TypeExpr::Array(item) = object_ty {
                Some(item.node)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn indexed_value_is_reference(object_ty: &TypeExpr) -> bool {
    match object_ty {
        TypeExpr::Array(item) => is_managed_type_expr(&item.node),
        _ => false,
    }
}

fn collect_free_idents(
    expr: &Spanned<Expr>,
    bound: &mut HashSet<String>,
    function_sigs: &HashSet<String>,
    out: &mut HashSet<String>,
) {
    match &expr.node {
        Expr::Ident(name) => {
            note_free_ident(name, bound, function_sigs, out);
        }
        Expr::BinaryOp { left, right, .. } => {
            collect_free_idents(left, bound, function_sigs, out);
            collect_free_idents(right, bound, function_sigs, out);
        }
        Expr::UnaryOp { expr, .. }
        | Expr::Cast { expr, .. }
        | Expr::Await(expr)
        | Expr::Spawn(expr)
        | Expr::Try(expr)
        | Expr::OkExpr(expr)
        | Expr::ErrExpr(expr)
        | Expr::SomeExpr(expr) => collect_free_idents(expr, bound, function_sigs, out),
        Expr::Call { callee, args } => {
            collect_free_idents(callee, bound, function_sigs, out);
            for arg in args {
                collect_free_idents(arg, bound, function_sigs, out);
            }
        }
        Expr::FieldAccess { object, .. } | Expr::OptionalChain { object, .. } => {
            collect_free_idents(object, bound, function_sigs, out)
        }
        Expr::Index { object, index } => {
            collect_free_idents(object, bound, function_sigs, out);
            collect_free_idents(index, bound, function_sigs, out);
        }
        Expr::IndexAssign {
            object,
            index,
            value,
        } => {
            collect_free_idents(object, bound, function_sigs, out);
            collect_free_idents(index, bound, function_sigs, out);
            collect_free_idents(value, bound, function_sigs, out);
        }
        Expr::ArrayLit(items) => {
            for item in items {
                collect_free_idents(item, bound, function_sigs, out);
            }
        }
        Expr::StructLit { fields, .. } => {
            for (_, value) in fields {
                collect_free_idents(value, bound, function_sigs, out);
            }
        }
        Expr::Block { stmts, tail_expr } => {
            let mut inner = bound.clone();
            for stmt in stmts {
                collect_stmt_free_idents(stmt, &mut inner, function_sigs, out);
            }
            if let Some(tail) = tail_expr {
                collect_free_idents(tail, &mut inner, function_sigs, out);
            }
        }
        Expr::If {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_free_idents(condition, bound, function_sigs, out);
            collect_free_idents(then_branch, &mut bound.clone(), function_sigs, out);
            if let Some(else_branch) = else_branch {
                collect_free_idents(else_branch, &mut bound.clone(), function_sigs, out);
            }
        }
        Expr::While { condition, body } => {
            collect_free_idents(condition, bound, function_sigs, out);
            collect_free_idents(body, &mut bound.clone(), function_sigs, out);
        }
        Expr::ForIn {
            var_name,
            iterable,
            body,
            ..
        } => {
            collect_free_idents(iterable, bound, function_sigs, out);
            let mut inner = bound.clone();
            inner.insert(var_name.clone());
            collect_free_idents(body, &mut inner, function_sigs, out);
        }
        Expr::ForClassic {
            init,
            condition,
            step,
            body,
        } => {
            let mut inner = bound.clone();
            if let Some(init) = init {
                collect_stmt_free_idents(init, &mut inner, function_sigs, out);
            }
            collect_free_idents(condition, &mut inner, function_sigs, out);
            if let Some(step) = step {
                collect_free_idents(step, &mut inner, function_sigs, out);
            }
            collect_free_idents(body, &mut inner, function_sigs, out);
        }
        Expr::Assign { target, value } | Expr::CompoundAssign { target, value, .. } => {
            note_free_ident(target, bound, function_sigs, out);
            collect_free_idents(value, bound, function_sigs, out);
        }
        Expr::FieldAssign { object, value, .. } => {
            collect_free_idents(object, bound, function_sigs, out);
            collect_free_idents(value, bound, function_sigs, out);
        }
        Expr::ArrayPush { target, value } => {
            note_free_ident(target, bound, function_sigs, out);
            collect_free_idents(value, bound, function_sigs, out);
        }
        Expr::Update { target, .. } => {
            note_free_ident(target, bound, function_sigs, out);
        }
        Expr::Interpolation(parts) => {
            for part in parts {
                match part {
                    InterpolPart::Lit(_) => {}
                    InterpolPart::Expr(expr) => {
                        collect_free_idents(expr, bound, function_sigs, out);
                    }
                }
            }
        }
        Expr::Closure { params, body, .. } => {
            let mut inner = bound.clone();
            for param in params {
                inner.insert(param.name.clone());
            }
            collect_free_idents(body, &mut inner, function_sigs, out);
        }
        Expr::Match { subject, arms } => {
            collect_free_idents(subject, bound, function_sigs, out);
            for arm in arms {
                let mut inner = bound.clone();
                collect_pattern_bindings(&arm.pattern.node, &mut inner);
                if let Some(guard) = &arm.guard {
                    collect_free_idents(guard, &mut inner, function_sigs, out);
                }
                collect_free_idents(&arm.body, &mut inner, function_sigs, out);
            }
        }
        Expr::IfLet {
            pattern,
            value,
            then_branch,
            else_branch,
        } => {
            collect_free_idents(value, bound, function_sigs, out);
            let mut then_bound = bound.clone();
            collect_pattern_bindings(&pattern.node, &mut then_bound);
            collect_free_idents(then_branch, &mut then_bound, function_sigs, out);
            if let Some(else_branch) = else_branch {
                collect_free_idents(else_branch, &mut bound.clone(), function_sigs, out);
            }
        }
        Expr::Range { start, end }
        | Expr::NullCoalesce {
            value: start,
            default: end,
        } => {
            collect_free_idents(start, bound, function_sigs, out);
            collect_free_idents(end, bound, function_sigs, out);
        }
        Expr::MapLit(entries) => {
            for (key, value) in entries {
                collect_free_idents(key, bound, function_sigs, out);
                collect_free_idents(value, bound, function_sigs, out);
            }
        }
        Expr::IntLit(_)
        | Expr::FloatLit(_)
        | Expr::StringLit(_)
        | Expr::BoolLit(_)
        | Expr::Unit
        | Expr::EnumVariant { .. }
        | Expr::NoneExpr
        | Expr::Break
        | Expr::Continue => {}
    }
}

fn collect_stmt_free_idents(
    stmt: &Spanned<Stmt>,
    bound: &mut HashSet<String>,
    function_sigs: &HashSet<String>,
    out: &mut HashSet<String>,
) {
    match &stmt.node {
        Stmt::Let { name, value, .. } => {
            collect_free_idents(value, bound, function_sigs, out);
            bound.insert(name.clone());
        }
        Stmt::LetDestructure { fields, value, .. } => {
            collect_free_idents(value, bound, function_sigs, out);
            bound.extend(fields.iter().cloned());
        }
        Stmt::Expr(value) | Stmt::Defer(value) | Stmt::Return(Some(value)) => {
            collect_free_idents(value, bound, function_sigs, out);
        }
        Stmt::Return(None) => {}
    }
}

fn note_free_ident(
    name: &str,
    bound: &HashSet<String>,
    function_sigs: &HashSet<String>,
    out: &mut HashSet<String>,
) {
    if !bound.contains(name)
        && !function_sigs.contains(name)
        && !turbo_sema::is_builtin_function(name)
    {
        out.insert(name.to_string());
    }
}

fn collect_pattern_bindings(pattern: &turbo_ast::Pattern, bound: &mut HashSet<String>) {
    match pattern {
        turbo_ast::Pattern::Ident(name)
        | turbo_ast::Pattern::Ok(name)
        | turbo_ast::Pattern::Err(name)
        | turbo_ast::Pattern::Some(name) => {
            bound.insert(name.clone());
        }
        turbo_ast::Pattern::VariantDestructure { bindings, .. } => {
            bound.extend(bindings.iter().cloned());
        }
        turbo_ast::Pattern::Wildcard
        | turbo_ast::Pattern::IntLit(_)
        | turbo_ast::Pattern::BoolLit(_)
        | turbo_ast::Pattern::StringLit(_)
        | turbo_ast::Pattern::None => {}
    }
}

fn is_managed_type_expr(ty: &TypeExpr) -> bool {
    match ty {
        TypeExpr::Array(_)
        | TypeExpr::HashMap(_, _)
        | TypeExpr::Future(_)
        | TypeExpr::FnType { .. } => true,
        TypeExpr::Named(name) => name.chars().next().is_some_and(char::is_uppercase),
        TypeExpr::Optional(inner) => is_managed_type_expr(&inner.node),
        _ => false,
    }
}

fn sorted_names(names: &HashSet<String>) -> Vec<String> {
    let mut names = names.iter().cloned().collect::<Vec<_>>();
    names.sort();
    names
}

fn reject_unsupported_tokens(path: &Path, source: &str) -> Result<(), ConversionError> {
    let checks = [
        (
            "class ",
            "classes are outside the supported TS conversion subset",
        ),
        (
            "interface ",
            "interfaces are outside the supported TS conversion subset; use closed `type` records",
        ),
        (
            "Promise<",
            "Promise/async JS APIs are outside the supported TS conversion subset",
        ),
        (
            "try {",
            "exceptions are outside the supported TS conversion subset",
        ),
        (
            "catch ",
            "exceptions are outside the supported TS conversion subset",
        ),
        (
            "new ",
            "`new` object construction is outside the supported TS conversion subset",
        ),
        (
            "this.",
            "`this` is outside the supported TS conversion subset",
        ),
        (
            "require(",
            "CommonJS globals are outside the supported TS conversion subset",
        ),
        (
            "document.",
            "browser globals are outside the supported TS conversion subset",
        ),
        (
            "window.",
            "browser globals are outside the supported TS conversion subset",
        ),
        (
            "Number(",
            "JS coercion helpers are outside the supported TS conversion subset",
        ),
        (
            "String(",
            "JS coercion helpers are outside the supported TS conversion subset",
        ),
        (
            "Boolean(",
            "JS coercion helpers are outside the supported TS conversion subset",
        ),
    ];
    for (needle, message) in checks {
        if let Some(pos) = find_code(source, needle) {
            return Err(ConversionError {
                path: path.to_path_buf(),
                message: message.to_string(),
                span: Some(pos..pos + needle.len()),
            });
        }
    }
    if let Some(pos) = find_code(source, "import ") {
        return Err(ConversionError {
            path: path.to_path_buf(),
            message: "import graphs are not converted yet; convert one closed file at a time"
                .to_string(),
            span: Some(pos..pos + "import ".len()),
        });
    }
    if let Some(pos) = find_loose_equality(source) {
        return Err(ConversionError {
            path: path.to_path_buf(),
            message:
                "loose equality/coercion is outside the supported TS conversion subset; use strict equality"
                    .to_string(),
            span: Some(pos..pos + 2),
        });
    }
    if let Some(pos) = find_any_type(source) {
        return Err(ConversionError {
            path: path.to_path_buf(),
            message: "`any` is outside the supported TS conversion subset".to_string(),
            span: Some(pos..pos + 3),
        });
    }
    Ok(())
}

fn reject_native_surface(path: &Path, source: &str) -> Result<(), ConversionError> {
    for name in ["print", "len", "push", "map"] {
        if let Some(pos) = find_standalone_call(source, name) {
            return Err(ConversionError {
                path: path.to_path_buf(),
                message: format!(
                    "native Turbo call `{name}()` is not valid TypeScript input for conversion"
                ),
                span: Some(pos..pos + name.len()),
            });
        }
    }
    for ty in [
        "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "usize", "f32", "f64", "float",
        "int", "str", "bool",
    ] {
        if let Some(pos) = find_word(source, ty) {
            return Err(ConversionError {
                path: path.to_path_buf(),
                message: format!(
                    "native Turbo type `{ty}` is not valid TypeScript input for conversion"
                ),
                span: Some(pos..pos + ty.len()),
            });
        }
    }
    Ok(())
}

fn reject_uninitialized_bindings(path: &Path, source: &str) -> Result<(), ConversionError> {
    let mut i = 0usize;
    while let Some(pos) = find_code_from(source, "let ", i) {
        let Some(end) = take_until_top_level_semicolon(source, pos) else {
            return Ok(());
        };
        let statement = source[pos..end].trim();
        if statement.contains(':') && !statement.contains('=') {
            let name = statement
                .strip_prefix("let ")
                .and_then(|rest| rest.split_once(':').map(|(name, _)| name.trim()))
                .unwrap_or("<binding>");
            return Err(ConversionError {
                path: path.to_path_buf(),
                message: format!(
                    "uninitialized binding `{name}` needs an explicit initializer before TS conversion"
                ),
                span: Some(pos..end),
            });
        }
        i = end;
    }
    Ok(())
}

fn partition_top_level(path: &Path, source: &str) -> Result<Partition, ConversionError> {
    let mut declarations = String::new();
    let mut script = String::new();
    let mut declared_functions = HashSet::new();
    let mut i = 0usize;

    while i < source.len() {
        i = skip_ws_comments(source, i);
        if i >= source.len() {
            break;
        }
        let start = i;
        let mut declaration_start = start;
        if starts_keyword(source, i, "export") {
            i = skip_ws_comments(source, i + "export".len());
            declaration_start = i;
        }
        if starts_keyword(source, i, "type") {
            let end = take_until_top_level_semicolon(source, i).ok_or_else(|| ConversionError {
                path: path.to_path_buf(),
                message: "unterminated type alias; expected top-level `;`".to_string(),
                span: Some(start..source.len()),
            })?;
            declarations.push_str(&source[declaration_start..end]);
            declarations.push('\n');
            i = end;
        } else if starts_keyword(source, i, "function") {
            let open = find_code_from(source, "{", i).ok_or_else(|| ConversionError {
                path: path.to_path_buf(),
                message: "function declaration missing body".to_string(),
                span: Some(start..source.len()),
            })?;
            let close = matching_delim(source, open, '{', '}').ok_or_else(|| ConversionError {
                path: path.to_path_buf(),
                message: "function body has unbalanced braces".to_string(),
                span: Some(open..source.len()),
            })?;
            if let Some(name) = function_name_from_header(&source[i..open]) {
                declared_functions.insert(name);
            }
            declarations.push_str(&source[declaration_start..close + 1]);
            declarations.push('\n');
            i = close + 1;
        } else {
            let end = take_until_top_level_semicolon(source, i).ok_or_else(|| ConversionError {
                path: path.to_path_buf(),
                message: "unterminated top-level statement; expected `;`".to_string(),
                span: Some(start..source.len()),
            })?;
            script.push_str(&source[start..end]);
            script.push('\n');
            i = end;
        }
    }

    Ok(Partition {
        declarations,
        script,
        declared_functions,
    })
}

fn function_name_from_header(header: &str) -> Option<String> {
    let rest = header.trim().strip_prefix("function ")?;
    let name_end = rest.find('(')?;
    Some(rest[..name_end].trim().to_string())
}

fn take_until_top_level_semicolon(source: &str, start: usize) -> Option<usize> {
    let mut stack = Vec::new();
    let mut i = start;
    while i < source.len() {
        let ch = source.as_bytes()[i] as char;
        if ch == '"' || ch == '\'' || ch == '`' {
            i = skip_string_like(source, i)?;
            continue;
        }
        match ch {
            '(' | '[' | '{' => stack.push(ch),
            ')' => {
                if stack.last() == Some(&'(') {
                    stack.pop();
                }
            }
            ']' => {
                if stack.last() == Some(&'[') {
                    stack.pop();
                }
            }
            '}' => {
                if stack.last() == Some(&'{') {
                    stack.pop();
                }
            }
            ';' if stack.is_empty() => return Some(i + 1),
            _ => {}
        }
        i += 1;
    }
    None
}

fn matching_delim(source: &str, open_pos: usize, open: char, close: char) -> Option<usize> {
    if source.as_bytes().get(open_pos).copied()? as char != open {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open_pos;
    while i < source.len() {
        let ch = source.as_bytes()[i] as char;
        if ch == '"' || ch == '\'' || ch == '`' {
            i = skip_string_like(source, i)?;
            continue;
        }
        if ch == open {
            depth += 1;
        } else if ch == close {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn skip_string_like(source: &str, start: usize) -> Option<usize> {
    let quote = source.as_bytes().get(start).copied()? as char;
    let mut i = start + 1;
    while i < source.len() {
        let ch = source.as_bytes()[i] as char;
        if ch == '\\' {
            i += 2;
            continue;
        }
        if ch == quote {
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

fn skip_ws_comments(source: &str, mut i: usize) -> usize {
    loop {
        while i < source.len() && source.as_bytes()[i].is_ascii_whitespace() {
            i += 1;
        }
        if source[i.min(source.len())..].starts_with("//") {
            i = source[i..]
                .find('\n')
                .map_or(source.len(), |rel| i + rel + 1);
        } else if source[i.min(source.len())..].starts_with("/*") {
            i = source[i + 2..]
                .find("*/")
                .map_or(source.len(), |rel| i + 2 + rel + 2);
        } else {
            break;
        }
    }
    i
}

fn starts_keyword(source: &str, pos: usize, keyword: &str) -> bool {
    source[pos..].starts_with(keyword) && is_word_boundary(source, pos, keyword)
}

fn is_word_boundary(source: &str, pos: usize, word: &str) -> bool {
    let before = pos == 0 || !is_ident_char(source.as_bytes()[pos - 1] as char);
    let after_pos = pos + word.len();
    let after = after_pos >= source.len() || !is_ident_char(source.as_bytes()[after_pos] as char);
    before && after
}

fn is_ident_char(ch: char) -> bool {
    ch == '_' || ch.is_ascii_alphanumeric()
}

fn find_code(source: &str, needle: &str) -> Option<usize> {
    find_code_from(source, needle, 0)
}

fn find_code_from(source: &str, needle: &str, from: usize) -> Option<usize> {
    let mut i = from;
    while let Some(rel) = source[i..].find(needle) {
        let pos = i + rel;
        if !inside_string_or_comment(source, pos) {
            return Some(pos);
        }
        i = pos + needle.len();
    }
    None
}

fn find_word(source: &str, word: &str) -> Option<usize> {
    let mut i = 0usize;
    while let Some(rel) = source[i..].find(word) {
        let pos = i + rel;
        if is_word_boundary(source, pos, word) && !inside_string_or_comment(source, pos) {
            return Some(pos);
        }
        i = pos + word.len();
    }
    None
}

fn find_standalone_call(source: &str, name: &str) -> Option<usize> {
    let mut i = 0usize;
    while let Some(rel) = source[i..].find(name) {
        let pos = i + rel;
        if !is_word_boundary(source, pos, name) || inside_string_or_comment(source, pos) {
            i = pos + name.len();
            continue;
        }
        let prev = source[..pos]
            .chars()
            .rev()
            .find(|ch| !ch.is_ascii_whitespace());
        if prev == Some('.') {
            i = pos + name.len();
            continue;
        }
        let after = skip_ws_comments(source, pos + name.len());
        if source.as_bytes().get(after) == Some(&b'(') {
            return Some(pos);
        }
        i = pos + name.len();
    }
    None
}

fn find_any_type(source: &str) -> Option<usize> {
    let mut i = 0usize;
    while let Some(rel) = source[i..].find("any") {
        let pos = i + rel;
        if is_word_boundary(source, pos, "any") && !inside_string_or_comment(source, pos) {
            return Some(pos);
        }
        i = pos + 3;
    }
    None
}

fn find_loose_equality(source: &str) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        if inside_string_or_comment(source, i) {
            i += 1;
            continue;
        }
        if bytes[i] == b'=' && bytes[i + 1] == b'=' {
            let prev = i.checked_sub(1).and_then(|idx| bytes.get(idx)).copied();
            let third = bytes.get(i + 2).copied();
            if prev != Some(b'=') && third != Some(b'=') {
                return Some(i);
            }
        }
        if bytes[i] == b'!' && bytes[i + 1] == b'=' {
            let prev = i.checked_sub(1).and_then(|idx| bytes.get(idx)).copied();
            let third = bytes.get(i + 2).copied();
            if prev != Some(b'!') && third != Some(b'=') {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn inside_string_or_comment(source: &str, pos: usize) -> bool {
    let bytes = source.as_bytes();
    let mut i = 0usize;
    while i < pos {
        if bytes[i..].starts_with(b"//") {
            let end = bytes[i..]
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(source.len(), |rel| i + rel);
            if pos < end {
                return true;
            }
            i = end.saturating_add(1);
            continue;
        }
        if bytes[i..].starts_with(b"/*") {
            let end = find_bytes(bytes, i + 2, b"*/").map_or(source.len(), |idx| idx + 2);
            if pos < end {
                return true;
            }
            i = end;
            continue;
        }
        let ch = source.as_bytes()[i] as char;
        if ch == '"' || ch == '\'' || ch == '`' {
            let end = skip_string_like(source, i).unwrap_or(source.len());
            if pos < end {
                return true;
            }
            i = end;
            continue;
        }
        i += 1;
    }
    false
}

fn find_bytes(haystack: &[u8], start: usize, needle: &[u8]) -> Option<usize> {
    haystack
        .get(start..)?
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|rel| start + rel)
}
