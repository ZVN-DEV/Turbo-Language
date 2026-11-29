use std::collections::HashSet;
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};

use turbo_ast::{BinOp, Edition, Expr, Item, Module, Param, Span, Spanned, Stmt, TypeExpr};
use turbo_formatter::render_module;
use turbo_lexer::tokenize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    pub path: PathBuf,
    pub changed: bool,
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationError {
    pub path: PathBuf,
    pub message: String,
}

impl fmt::Display for MigrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.message)
    }
}

impl std::error::Error for MigrationError {}

/// Migrate one legacy Turbo file to the 2027 TypeScript-familiar surface.
///
/// This API is intentionally dry-run by default. Passing `write = true` is the
/// only mode that mutates the file, and even then the file is written only after
/// the legacy source and rendered 2027 source both parse and pass semantic
/// checks. Ambiguous or unroundtrippable input returns an error before any write.
pub fn migrate_file(path: &Path, write: bool) -> Result<MigrationReport, MigrationError> {
    let source = std::fs::read_to_string(path).map_err(|err| MigrationError {
        path: path.to_path_buf(),
        message: format!("could not read file: {err}"),
    })?;

    let output = migrate_source(path, &source)?;
    let changed = output != source;

    if write && changed {
        atomic_write(path, &source, &output)?;
    }

    Ok(MigrationReport {
        path: path.to_path_buf(),
        changed,
        output,
    })
}

pub fn migrate_source(path: &Path, source: &str) -> Result<String, MigrationError> {
    let legacy = parse_source(path, source, Edition::Legacy2026)?;
    let legacy_sema = turbo_sema::check(&legacy);
    if !legacy_sema.errors.is_empty() {
        return Err(MigrationError {
            path: path.to_path_buf(),
            message: format!(
                "legacy source has semantic errors; refusing migration: {}",
                legacy_sema.errors[0].message
            ),
        });
    }

    let mut converted = convert_legacy_module(&legacy)?;
    // This remains Legacy2026 deliberately: render_module uses the requested
    // output edition for syntax, while same-edition formatting additionally
    // enforces AST equality against the input source. Migration is a
    // cross-edition transform, so migrate_source performs its own parse/sema
    // validation on the rendered 2027 output below.
    converted.edition = Edition::Legacy2026;

    let rendered = render_module(&converted, source, Edition::TypeScript2027);
    if rendered == source {
        return Err(MigrationError {
            path: path.to_path_buf(),
            message: "migration could not produce a parse-safe 2027 rendering".to_string(),
        });
    }

    let next = parse_source(path, &rendered, Edition::TypeScript2027)?;
    let (_prepared, next_sema) = turbo_sema::prepare(&next, true);
    if !next_sema.errors.is_empty() {
        return Err(MigrationError {
            path: path.to_path_buf(),
            message: format!(
                "rendered 2027 source has semantic errors; refusing migration: {}",
                next_sema.errors[0].message
            ),
        });
    }

    Ok(rendered)
}

fn atomic_write(path: &Path, original_source: &str, output: &str) -> Result<(), MigrationError> {
    let metadata = std::fs::symlink_metadata(path).map_err(|err| MigrationError {
        path: path.to_path_buf(),
        message: format!("could not stat file before migration write: {err}"),
    })?;
    let file_type = metadata.file_type();
    if file_type.is_symlink() {
        return Err(MigrationError {
            path: path.to_path_buf(),
            message: "refusing to migrate symlink; migrate the target file directly".to_string(),
        });
    }
    if !file_type.is_file() {
        return Err(MigrationError {
            path: path.to_path_buf(),
            message: "refusing to migrate non-regular file".to_string(),
        });
    }

    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|err| MigrationError {
        path: path.to_path_buf(),
        message: format!("could not create temporary migration file: {err}"),
    })?;
    let permissions = metadata.permissions();

    temp.write_all(output.as_bytes())
        .and_then(|_| temp.as_file_mut().sync_all())
        .map_err(|err| MigrationError {
            path: path.to_path_buf(),
            message: format!("could not write migrated temporary file: {err}"),
        })?;
    temp.as_file_mut()
        .set_permissions(permissions)
        .and_then(|_| temp.as_file_mut().sync_all())
        .map_err(|err| MigrationError {
            path: path.to_path_buf(),
            message: format!("could not preserve file permissions: {err}"),
        })?;

    let current_source = std::fs::read_to_string(path).map_err(|err| MigrationError {
        path: path.to_path_buf(),
        message: format!("could not re-read source before migration write: {err}"),
    })?;
    if current_source != original_source {
        return Err(MigrationError {
            path: path.to_path_buf(),
            message: "source changed during migration; refusing to overwrite".to_string(),
        });
    }

    temp.persist(path).map_err(|err| MigrationError {
        path: path.to_path_buf(),
        message: format!("could not replace source with migrated file: {}", err.error),
    })?;
    Ok(())
}

fn convert_legacy_module(module: &Module) -> Result<Module, MigrationError> {
    let mut converted = module.clone();
    converted.exports = Vec::new();
    converted.prepared = false;
    let mut rewriter = MigrationRewriter::default();
    rewriter.rewrite_module(&mut converted)?;
    Ok(converted)
}

#[derive(Default)]
struct MigrationRewriter {
    range_counter: usize,
    used_names: HashSet<String>,
}

impl MigrationRewriter {
    fn rewrite_module(&mut self, module: &mut Module) -> Result<(), MigrationError> {
        for item in &mut module.items {
            match &mut item.node {
                Item::Function(f) => self.rewrite_function_body(f)?,
                Item::Const(c) => {
                    if c.ty.is_none() && integer_like(&c.value) {
                        c.ty = Some(type_i64(c.value.span.clone()));
                    } else if c.ty.is_none() && int_array_literal(&c.value) {
                        c.ty = Some(Spanned::new(
                            TypeExpr::Array(Box::new(type_i64(c.value.span.clone()))),
                            c.value.span.clone(),
                        ));
                    }
                    let bare_native_integer_const = matches!(c.value.node, Expr::IntLit(_))
                        && expected_native_type_name(c.ty.as_ref()).is_some();
                    if !bare_native_integer_const {
                        self.rewrite_expr_with_expected(&mut c.value, c.ty.as_ref())?;
                    }
                }
                Item::Impl(imp) => {
                    for method in &mut imp.methods {
                        self.rewrite_function_body(&mut method.node)?;
                    }
                }
                Item::Trait(_) => {
                    return Err(MigrationError {
                        path: PathBuf::from("<source>"),
                        message:
                            "trait declarations require manual migration; 2027 trait syntax is not yet supported"
                                .to_string(),
                    });
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn rewrite_function_body(&mut self, f: &mut turbo_ast::FnDef) -> Result<(), MigrationError> {
        self.rewrite_callable_body(&f.params, f.return_type.as_ref(), &mut f.body)
    }

    fn rewrite_callable_body(
        &mut self,
        params: &[Param],
        return_type: Option<&Spanned<TypeExpr>>,
        body: &mut Spanned<Expr>,
    ) -> Result<(), MigrationError> {
        self.range_counter = 0;
        self.used_names = params.iter().map(|param| param.name.clone()).collect();
        collect_expr_names(body, &mut self.used_names);

        let returns_value = return_type.is_some();
        let Expr::Block { stmts, tail_expr } = &mut body.node else {
            self.rewrite_expr_with_expected(body, return_type)?;
            return Ok(());
        };
        self.rewrite_stmts(stmts)?;
        let Some(tail) = tail_expr.take() else {
            return Ok(());
        };
        let mut tail_stmt = Spanned::new(Stmt::Expr(*tail), body.span.clone());
        if let Some(mut lowered) = self.try_lower_range_for_stmt(&mut tail_stmt)? {
            stmts.append(&mut lowered);
            return Ok(());
        }
        if returns_value {
            let mut expr = match tail_stmt.node {
                Stmt::Expr(expr) => expr,
                _ => {
                    return Err(MigrationError {
                        path: PathBuf::from("<source>"),
                        message: "unexpected non-expression function tail during migration"
                            .to_string(),
                    });
                }
            };
            self.rewrite_expr_with_expected(&mut expr, return_type)?;
            stmts.push(Spanned::new(Stmt::Return(Some(expr)), tail_stmt.span));
        } else {
            self.rewrite_stmt(&mut tail_stmt)?;
            stmts.push(tail_stmt);
        }
        Ok(())
    }

    fn rewrite_expr(&mut self, expr: &mut Spanned<Expr>) -> Result<(), MigrationError> {
        self.rewrite_expr_with_expected(expr, None)
    }

    fn rewrite_expr_with_expected(
        &mut self,
        expr: &mut Spanned<Expr>,
        expected: Option<&Spanned<TypeExpr>>,
    ) -> Result<(), MigrationError> {
        match &mut expr.node {
            Expr::IntLit(_) => {
                if let Some(native_ty) = expected_native_type_name(expected) {
                    cast_expr_to(expr, native_ty);
                }
            }
            Expr::BinaryOp { left, op, right } => {
                let arithmetic_int = matches!(
                    op,
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
                ) && integer_like(left)
                    && integer_like(right);
                let operand_expected = expected_native_type_name(expected)
                    .map(type_named)
                    .or_else(|| arithmetic_int.then(|| type_i64(expr.span.clone())));
                self.rewrite_expr_with_expected(left, operand_expected.as_ref())?;
                self.rewrite_expr_with_expected(right, operand_expected.as_ref())?;
            }
            Expr::UnaryOp { expr, .. }
            | Expr::Await(expr)
            | Expr::Spawn(expr)
            | Expr::Try(expr)
            | Expr::OkExpr(expr)
            | Expr::ErrExpr(expr)
            | Expr::SomeExpr(expr) => self.rewrite_expr_with_expected(expr, expected)?,
            Expr::Cast { expr, .. } => self.rewrite_expr(expr)?,
            Expr::Call { callee, args } => {
                self.rewrite_expr(callee)?;
                for arg in args {
                    if matches!(arg.node, Expr::IntLit(_)) {
                        self.rewrite_expr_with_expected(arg, Some(&type_i64(arg.span.clone())))?;
                    } else {
                        self.rewrite_expr(arg)?;
                    }
                }
            }
            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.rewrite_expr(condition)?;
                self.rewrite_expr_with_expected(then_branch, expected)?;
                if let Some(else_branch) = else_branch {
                    self.rewrite_expr_with_expected(else_branch, expected)?;
                }
            }
            Expr::IfLet {
                value,
                then_branch,
                else_branch,
                ..
            } => {
                self.rewrite_expr(value)?;
                self.rewrite_expr_with_expected(then_branch, expected)?;
                if let Some(else_branch) = else_branch {
                    self.rewrite_expr_with_expected(else_branch, expected)?;
                }
            }
            Expr::Block { stmts, tail_expr } => {
                self.rewrite_stmts(stmts)?;
                if let Some(tail) = tail_expr {
                    self.rewrite_expr_with_expected(tail, expected)?;
                }
            }
            Expr::Assign { value, .. }
            | Expr::CompoundAssign { value, .. }
            | Expr::FieldAssign { value, .. }
            | Expr::IndexAssign { value, .. }
            | Expr::ArrayPush { value, .. } => self.rewrite_expr_with_expected(value, expected)?,
            Expr::While { condition, body } => {
                self.rewrite_expr(condition)?;
                self.rewrite_expr(body)?;
            }
            Expr::ForIn { iterable, body, .. } => {
                self.rewrite_expr(iterable)?;
                self.rewrite_expr(body)?;
            }
            Expr::ForClassic {
                init,
                condition,
                step,
                body,
            } => {
                if let Some(init) = init {
                    self.rewrite_stmt(init)?;
                }
                self.rewrite_expr(condition)?;
                if let Some(step) = step {
                    self.rewrite_expr(step)?;
                }
                self.rewrite_expr(body)?;
            }
            Expr::Range { start, end } => {
                self.rewrite_expr_with_expected(start, Some(&type_i64(start.span.clone())))?;
                self.rewrite_expr_with_expected(end, Some(&type_i64(end.span.clone())))?;
            }
            Expr::ArrayLit(items) => {
                let elem_expected = expected.and_then(|ty| match &ty.node {
                    TypeExpr::Array(inner) => Some(&**inner),
                    _ => None,
                });
                let preserve_native_elements =
                    elem_expected.is_none() && items.iter().all(integer_like);
                let native_i64 = preserve_native_elements.then(|| type_i64(expr.span.clone()));
                let elem_expected = elem_expected.or(native_i64.as_ref());
                for item in items {
                    self.rewrite_expr_with_expected(item, elem_expected)?;
                }
            }
            Expr::Index { object, index } => {
                self.rewrite_expr(object)?;
                self.rewrite_expr(index)?;
            }
            Expr::StructLit { fields, .. } => {
                for (_, value) in fields {
                    self.rewrite_expr(value)?;
                }
            }
            Expr::FieldAccess { object, .. } | Expr::OptionalChain { object, .. } => {
                self.rewrite_expr(object)?;
            }
            Expr::Match { subject, arms } => {
                self.rewrite_expr(subject)?;
                for arm in arms {
                    if let Some(guard) = &mut arm.guard {
                        self.rewrite_expr(guard)?;
                    }
                    self.rewrite_expr_with_expected(&mut arm.body, expected)?;
                }
            }
            Expr::Closure { body, .. } => self.rewrite_expr(body)?,
            Expr::NullCoalesce { value, default } => {
                self.rewrite_expr_with_expected(value, expected)?;
                self.rewrite_expr_with_expected(default, expected)?;
            }
            Expr::MapLit(entries) => {
                for (key, value) in entries {
                    self.rewrite_expr(key)?;
                    self.rewrite_expr(value)?;
                }
            }
            Expr::FloatLit(_)
            | Expr::StringLit(_)
            | Expr::BoolLit(_)
            | Expr::Unit
            | Expr::Ident(_)
            | Expr::EnumVariant { .. }
            | Expr::Interpolation(_)
            | Expr::NoneExpr
            | Expr::Break
            | Expr::Continue
            | Expr::Update { .. } => {}
        }
        Ok(())
    }

    fn rewrite_stmts(&mut self, stmts: &mut Vec<Spanned<Stmt>>) -> Result<(), MigrationError> {
        let mut rewritten = Vec::with_capacity(stmts.len());
        for mut stmt in std::mem::take(stmts) {
            if let Some(mut lowered) = self.try_lower_range_for_stmt(&mut stmt)? {
                rewritten.append(&mut lowered);
            } else {
                self.rewrite_stmt(&mut stmt)?;
                rewritten.push(stmt);
            }
        }
        *stmts = rewritten;
        Ok(())
    }

    fn rewrite_stmt(&mut self, stmt: &mut Spanned<Stmt>) -> Result<(), MigrationError> {
        match &mut stmt.node {
            Stmt::Let { ty, value, .. } => {
                if ty.is_none() && integer_like(value) {
                    *ty = Some(type_i64(stmt.span.clone()));
                } else if ty.is_none() && int_array_literal(value) {
                    *ty = Some(Spanned::new(
                        TypeExpr::Array(Box::new(type_i64(stmt.span.clone()))),
                        stmt.span.clone(),
                    ));
                }
                reject_ambiguous_push(value)?;
                self.rewrite_expr_with_expected(value, ty.as_ref())?;
            }
            Stmt::Expr(expr) => {
                if !is_legacy_push_self_assign(expr) {
                    reject_ambiguous_push(expr)?;
                }
                rewrite_push_self_assign_to_global_call(expr);
                self.rewrite_expr(expr)?;
            }
            Stmt::Defer(expr) => {
                reject_ambiguous_push(expr)?;
                self.rewrite_expr(expr)?;
            }
            Stmt::Return(Some(expr)) => {
                reject_ambiguous_push(expr)?;
                self.rewrite_expr(expr)?;
            }
            Stmt::Return(None) => {}
            Stmt::LetDestructure { value, .. } => self.rewrite_expr(value)?,
        }
        Ok(())
    }

    fn try_lower_range_for_stmt(
        &mut self,
        stmt: &mut Spanned<Stmt>,
    ) -> Result<Option<Vec<Spanned<Stmt>>>, MigrationError> {
        let Stmt::Expr(expr) = &mut stmt.node else {
            return Ok(None);
        };
        let Expr::ForIn {
            var_name,
            iterable,
            body,
            ..
        } = &mut expr.node
        else {
            return Ok(None);
        };
        let Expr::Range { start, end } = &mut iterable.node else {
            return Ok(None);
        };

        self.rewrite_expr(body)?;
        self.rewrite_expr(start)?;
        self.rewrite_expr(end)?;

        let mut out = Vec::new();
        let temp_name = self.next_range_temp("end");
        out.push(let_stmt(
            false,
            true,
            temp_name.clone(),
            Some(type_i64(end.span.clone())),
            *end.clone(),
            end.span.clone(),
        ));
        let end_expr = Spanned::new(Expr::Ident(temp_name), end.span.clone());
        let start_expr = if simple_expr(start) {
            *start.clone()
        } else {
            let temp_name = self.next_range_temp("start");
            out.push(let_stmt(
                false,
                true,
                temp_name.clone(),
                Some(type_i64(start.span.clone())),
                *start.clone(),
                start.span.clone(),
            ));
            Spanned::new(Expr::Ident(temp_name), start.span.clone())
        };

        let init = let_stmt(
            true,
            true,
            var_name.clone(),
            Some(type_i64(start.span.clone())),
            start_expr,
            stmt.span.clone(),
        );
        let condition = Spanned::new(
            Expr::BinaryOp {
                left: Box::new(Spanned::new(
                    Expr::Ident(var_name.clone()),
                    stmt.span.clone(),
                )),
                op: BinOp::Less,
                right: Box::new(end_expr),
            },
            stmt.span.clone(),
        );
        let step = Spanned::new(
            Expr::Update {
                target: var_name.clone(),
                increment: true,
                prefix: false,
            },
            stmt.span.clone(),
        );
        let classic = Spanned::new(
            Stmt::Expr(Spanned::new(
                Expr::ForClassic {
                    init: Some(Box::new(init)),
                    condition: Box::new(condition),
                    step: Some(Box::new(step)),
                    body: body.clone(),
                },
                expr.span.clone(),
            )),
            stmt.span.clone(),
        );
        out.push(classic);
        Ok(Some(out))
    }

    fn next_range_temp(&mut self, suffix: &str) -> String {
        loop {
            let name = if self.range_counter == 0 {
                format!("__range_{suffix}")
            } else {
                format!("__range_{suffix}_{}", self.range_counter)
            };
            self.range_counter += 1;
            if self.used_names.insert(name.clone()) {
                return name;
            }
        }
    }
}

fn parse_source(
    path: &Path,
    source: &str,
    edition: Edition,
) -> Result<turbo_ast::Module, MigrationError> {
    let (tokens, lex_errors) = tokenize(source);
    if !lex_errors.is_empty() {
        return Err(MigrationError {
            path: path.to_path_buf(),
            message: format!(
                "{} lex error(s) under edition {}; refusing migration",
                lex_errors.len(),
                edition.as_str()
            ),
        });
    }
    let (module, parse_errors) = turbo_parser::parse_with_edition(tokens, edition);
    if !parse_errors.is_empty() {
        return Err(MigrationError {
            path: path.to_path_buf(),
            message: format!(
                "{} parse error(s) under edition {}; first: {}",
                parse_errors.len(),
                edition.as_str(),
                parse_errors[0].message
            ),
        });
    }
    Ok(module)
}

fn type_i64(span: Span) -> Spanned<TypeExpr> {
    type_named_at("i64", span)
}

fn type_named(name: &str) -> Spanned<TypeExpr> {
    type_named_at(name, 0..0)
}

fn type_named_at(name: &str, span: Span) -> Spanned<TypeExpr> {
    Spanned::new(TypeExpr::Named(name.to_string()), span)
}

fn expected_native_type_name(expected: Option<&Spanned<TypeExpr>>) -> Option<&str> {
    match expected.map(|ty| &ty.node) {
        Some(TypeExpr::Named(name)) if is_native_integer_type_name(name) => Some(name.as_str()),
        _ => None,
    }
}

fn is_native_integer_type_name(name: &str) -> bool {
    matches!(
        name,
        "int" | "i64" | "i32" | "i16" | "i8" | "u64" | "u32" | "u16" | "u8" | "usize"
    )
}

fn cast_expr_to(expr: &mut Spanned<Expr>, ty: &str) {
    let span = expr.span.clone();
    let inner = expr.clone();
    expr.node = Expr::Cast {
        expr: Box::new(inner),
        ty: type_named_at(ty, span),
    };
}

fn let_stmt(
    mutable: bool,
    value_mutable: bool,
    name: String,
    ty: Option<Spanned<TypeExpr>>,
    value: Spanned<Expr>,
    span: Span,
) -> Spanned<Stmt> {
    Spanned::new(
        Stmt::Let {
            mutable,
            value_mutable,
            name,
            ty,
            value,
        },
        span,
    )
}

fn simple_expr(expr: &Spanned<Expr>) -> bool {
    matches!(
        expr.node,
        Expr::IntLit(_) | Expr::FloatLit(_) | Expr::BoolLit(_) | Expr::Ident(_)
    )
}

fn collect_stmt_names(stmt: &Spanned<Stmt>, names: &mut HashSet<String>) {
    match &stmt.node {
        Stmt::Let { name, value, .. } => {
            names.insert(name.clone());
            collect_expr_names(value, names);
        }
        Stmt::LetDestructure { fields, value, .. } => {
            names.extend(fields.iter().cloned());
            collect_expr_names(value, names);
        }
        Stmt::Expr(expr) | Stmt::Defer(expr) | Stmt::Return(Some(expr)) => {
            collect_expr_names(expr, names);
        }
        Stmt::Return(None) => {}
    }
}

fn collect_expr_names(expr: &Spanned<Expr>, names: &mut HashSet<String>) {
    match &expr.node {
        Expr::Ident(name) | Expr::Update { target: name, .. } => {
            names.insert(name.clone());
        }
        Expr::Assign { target, value } | Expr::CompoundAssign { target, value, .. } => {
            names.insert(target.clone());
            collect_expr_names(value, names);
        }
        Expr::ArrayPush { target, value } => {
            names.insert(target.clone());
            collect_expr_names(value, names);
        }
        Expr::UnaryOp { expr, .. }
        | Expr::Cast { expr, .. }
        | Expr::FieldAccess { object: expr, .. }
        | Expr::OptionalChain { object: expr, .. }
        | Expr::Await(expr)
        | Expr::Spawn(expr)
        | Expr::Try(expr)
        | Expr::OkExpr(expr)
        | Expr::ErrExpr(expr)
        | Expr::SomeExpr(expr) => collect_expr_names(expr, names),
        Expr::BinaryOp { left, right, .. }
        | Expr::Index {
            object: left,
            index: right,
        }
        | Expr::Range {
            start: left,
            end: right,
        }
        | Expr::NullCoalesce {
            value: left,
            default: right,
        } => {
            collect_expr_names(left, names);
            collect_expr_names(right, names);
        }
        Expr::Call { callee, args } => {
            collect_expr_names(callee, names);
            for arg in args {
                collect_expr_names(arg, names);
            }
        }
        Expr::If {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_expr_names(condition, names);
            collect_expr_names(then_branch, names);
            if let Some(else_branch) = else_branch {
                collect_expr_names(else_branch, names);
            }
        }
        Expr::IfLet {
            value,
            then_branch,
            else_branch,
            ..
        } => {
            collect_expr_names(value, names);
            collect_expr_names(then_branch, names);
            if let Some(else_branch) = else_branch {
                collect_expr_names(else_branch, names);
            }
        }
        Expr::Block { stmts, tail_expr } => {
            for stmt in stmts {
                collect_stmt_names(stmt, names);
            }
            if let Some(tail_expr) = tail_expr {
                collect_expr_names(tail_expr, names);
            }
        }
        Expr::While { condition, body } => {
            collect_expr_names(condition, names);
            collect_expr_names(body, names);
        }
        Expr::ForIn {
            var_name,
            iterable,
            body,
            ..
        } => {
            names.insert(var_name.clone());
            collect_expr_names(iterable, names);
            collect_expr_names(body, names);
        }
        Expr::ForClassic {
            init,
            condition,
            step,
            body,
        } => {
            if let Some(init) = init {
                collect_stmt_names(init, names);
            }
            collect_expr_names(condition, names);
            if let Some(step) = step {
                collect_expr_names(step, names);
            }
            collect_expr_names(body, names);
        }
        Expr::ArrayLit(items) => {
            for item in items {
                collect_expr_names(item, names);
            }
        }
        Expr::StructLit { fields, .. } => {
            for (_, value) in fields {
                collect_expr_names(value, names);
            }
        }
        Expr::FieldAssign { object, value, .. } | Expr::IndexAssign { object, value, .. } => {
            collect_expr_names(object, names);
            collect_expr_names(value, names);
        }
        Expr::Match { subject, arms } => {
            collect_expr_names(subject, names);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    collect_expr_names(guard, names);
                }
                collect_expr_names(&arm.body, names);
            }
        }
        Expr::Closure { params, body, .. } => {
            for param in params {
                names.insert(param.name.clone());
            }
            collect_expr_names(body, names);
        }
        Expr::Interpolation(parts) => {
            for part in parts {
                if let turbo_ast::InterpolPart::Expr(expr) = part {
                    collect_expr_names(expr, names);
                }
            }
        }
        Expr::MapLit(entries) => {
            for (key, value) in entries {
                collect_expr_names(key, names);
                collect_expr_names(value, names);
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

fn int_array_literal(expr: &Spanned<Expr>) -> bool {
    matches!(&expr.node, Expr::ArrayLit(items) if !items.is_empty() && items.iter().all(|item| matches!(item.node, Expr::IntLit(_))))
}

fn integer_like(expr: &Spanned<Expr>) -> bool {
    match &expr.node {
        Expr::IntLit(_) => true,
        Expr::BinaryOp { left, op, right } => {
            !matches!(
                op,
                BinOp::Eq
                    | BinOp::NotEq
                    | BinOp::Less
                    | BinOp::LessEq
                    | BinOp::Greater
                    | BinOp::GreaterEq
                    | BinOp::And
                    | BinOp::Or
            ) && integer_like(left)
                && integer_like(right)
        }
        Expr::UnaryOp { expr, .. } => integer_like(expr),
        _ => false,
    }
}

fn reject_ambiguous_push(expr: &Spanned<Expr>) -> Result<(), MigrationError> {
    if contains_push_call(expr) {
        return Err(MigrationError {
            path: PathBuf::from("<source>"),
            message:
                "ambiguous value-position push requires manual migration; 2027 push returns length"
                    .to_string(),
        });
    }
    Ok(())
}

fn contains_push_call(expr: &Spanned<Expr>) -> bool {
    match &expr.node {
        Expr::Call { callee, args } => is_push_call(callee) || args.iter().any(contains_push_call),
        Expr::BinaryOp { left, right, .. } => contains_push_call(left) || contains_push_call(right),
        Expr::UnaryOp { expr, .. }
        | Expr::Cast { expr, .. }
        | Expr::Await(expr)
        | Expr::Spawn(expr)
        | Expr::Try(expr)
        | Expr::OkExpr(expr)
        | Expr::ErrExpr(expr)
        | Expr::SomeExpr(expr) => contains_push_call(expr),
        Expr::If {
            condition,
            then_branch,
            else_branch,
        } => {
            contains_push_call(condition)
                || contains_push_call(then_branch)
                || else_branch
                    .as_ref()
                    .is_some_and(|else_branch| contains_push_call(else_branch))
        }
        Expr::IfLet {
            value,
            then_branch,
            else_branch,
            ..
        } => {
            contains_push_call(value)
                || contains_push_call(then_branch)
                || else_branch
                    .as_ref()
                    .is_some_and(|else_branch| contains_push_call(else_branch))
        }
        Expr::Block { stmts, tail_expr } => {
            stmts.iter().any(|stmt| match &stmt.node {
                Stmt::Let { value, .. }
                | Stmt::Expr(value)
                | Stmt::Defer(value)
                | Stmt::LetDestructure { value, .. } => contains_push_call(value),
                Stmt::Return(Some(value)) => contains_push_call(value),
                Stmt::Return(None) => false,
            }) || tail_expr
                .as_ref()
                .is_some_and(|tail| contains_push_call(tail))
        }
        Expr::Assign { value, .. }
        | Expr::CompoundAssign { value, .. }
        | Expr::FieldAssign { value, .. }
        | Expr::IndexAssign { value, .. }
        | Expr::ArrayPush { value, .. } => contains_push_call(value),
        Expr::While { condition, body } => {
            contains_push_call(condition) || contains_push_call(body)
        }
        Expr::ForIn { iterable, body, .. } => {
            contains_push_call(iterable) || contains_push_call(body)
        }
        Expr::ForClassic {
            init,
            condition,
            step,
            body,
        } => {
            init.as_ref().is_some_and(|init| match &init.node {
                Stmt::Let { value, .. }
                | Stmt::Expr(value)
                | Stmt::Defer(value)
                | Stmt::LetDestructure { value, .. } => contains_push_call(value),
                Stmt::Return(Some(value)) => contains_push_call(value),
                Stmt::Return(None) => false,
            }) || contains_push_call(condition)
                || step.as_ref().is_some_and(|step| contains_push_call(step))
                || contains_push_call(body)
        }
        Expr::Range { start, end } => contains_push_call(start) || contains_push_call(end),
        Expr::ArrayLit(items) => items.iter().any(contains_push_call),
        Expr::Index { object, index } => contains_push_call(object) || contains_push_call(index),
        Expr::StructLit { fields, .. } => fields.iter().any(|(_, value)| contains_push_call(value)),
        Expr::FieldAccess { object, .. } | Expr::OptionalChain { object, .. } => {
            contains_push_call(object)
        }
        Expr::Match { subject, arms } => {
            contains_push_call(subject)
                || arms.iter().any(|arm| {
                    arm.guard.as_ref().is_some_and(contains_push_call)
                        || contains_push_call(&arm.body)
                })
        }
        Expr::Closure { body, .. } => contains_push_call(body),
        Expr::NullCoalesce { value, default } => {
            contains_push_call(value) || contains_push_call(default)
        }
        Expr::MapLit(entries) => entries
            .iter()
            .any(|(key, value)| contains_push_call(key) || contains_push_call(value)),
        Expr::IntLit(_)
        | Expr::FloatLit(_)
        | Expr::StringLit(_)
        | Expr::BoolLit(_)
        | Expr::Unit
        | Expr::Ident(_)
        | Expr::EnumVariant { .. }
        | Expr::Interpolation(_)
        | Expr::NoneExpr
        | Expr::Break
        | Expr::Continue
        | Expr::Update { .. } => false,
    }
}

fn is_push_call(callee: &Spanned<Expr>) -> bool {
    matches!(&callee.node, Expr::Ident(name) if name == "push")
}

fn is_legacy_push_self_assign(expr: &Spanned<Expr>) -> bool {
    let Expr::Assign { target, value } = &expr.node else {
        return false;
    };
    let Expr::Call { callee, args } = &value.node else {
        return false;
    };
    is_push_call(callee)
        && args
            .first()
            .is_some_and(|receiver| matches!(&receiver.node, Expr::Ident(name) if name == target))
}

fn rewrite_push_self_assign_to_global_call(expr: &mut Spanned<Expr>) {
    let Expr::Assign { target, value } = &mut expr.node else {
        return;
    };
    let Expr::Call { callee, args } = &mut value.node else {
        return;
    };
    if is_push_call(callee)
        && args
            .first()
            .is_some_and(|receiver| matches!(&receiver.node, Expr::Ident(name) if name == target))
    {
        callee.span = 0..0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_refuses_to_overwrite_changed_source() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("program.tb");
        std::fs::write(&path, "fn main() {}\n").expect("write original");
        std::fs::write(&path, "fn main() { print(1) }\n").expect("simulate concurrent edit");

        let err = atomic_write(&path, "fn main() {}\n", "function main(): void {}\n")
            .expect_err("stale source should be refused");

        assert!(
            err.message.contains("source changed"),
            "unexpected error: {err}"
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("read changed source"),
            "fn main() { print(1) }\n"
        );
    }
}
