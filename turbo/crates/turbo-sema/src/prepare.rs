mod records;

use std::collections::{HashMap, HashSet};

use turbo_ast::*;

use crate::{check, check_library, SemaResult, Ty};

pub(crate) fn prepare(module: &Module, library: bool) -> (Module, SemaResult) {
    let mut prepared = module.clone();
    prepared.prepared = false;

    if prepared.edition == Edition::TypeScript2027 {
        let mut cx = PrepareCtx::default();
        cx.prepare_module(&mut prepared);
    }

    let result = if library {
        check_library(&prepared)
    } else {
        check(&prepared)
    };
    if result.errors.is_empty() {
        prepared.prepared = true;
    }
    (prepared, result)
}

#[derive(Default)]
struct PrepareCtx {
    scopes: Vec<HashMap<String, Ty>>,
    signatures: HashMap<String, (Vec<Ty>, Ty)>,
    return_tys: Vec<Ty>,
    record_aliases: HashMap<String, String>,
    struct_names: HashSet<String>,
    enum_names: HashSet<String>,
    struct_fields: HashMap<String, Vec<(String, Ty)>>,
}

impl PrepareCtx {
    fn prepare_module(&mut self, module: &mut Module) {
        let normalization_skip: HashSet<String> = module
            .preserved_items
            .iter()
            .chain(module.legacy_items.iter())
            .cloned()
            .collect();
        let record_skip: HashSet<String> = module.legacy_items.iter().cloned().collect();
        self.collect_record_aliases(module, &record_skip);
        self.rewrite_record_aliases(module, &record_skip);
        self.collect_signatures(module);
        self.collect_struct_fields(module);
        for item in &mut module.items {
            if item_name(&item.node).is_some_and(|name| normalization_skip.contains(name)) {
                continue;
            }
            match &mut item.node {
                Item::Function(f) => self.prepare_function(f),
                Item::Const(c) => {
                    let expected = c.ty.as_ref().and_then(|ty| self.resolve_type(&ty.node));
                    self.prepare_expr_with(&mut c.value, expected.as_ref());
                }
                _ => {}
            }
        }
    }

    fn resolve_type(&self, ty: &TypeExpr) -> Option<Ty> {
        match ty {
            TypeExpr::Named(name) => match name.as_str() {
                "i8" => Some(Ty::I8),
                "i16" => Some(Ty::I16),
                "i32" => Some(Ty::I32),
                "int" | "i64" => Some(Ty::I64),
                "u8" => Some(Ty::U8),
                "u16" => Some(Ty::U16),
                "u32" => Some(Ty::U32),
                "u64" | "usize" => Some(Ty::U64),
                "f32" => Some(Ty::F32),
                "number" | "float" | "f64" => Some(Ty::F64),
                "boolean" | "bool" => Some(Ty::Bool),
                "string" | "str" => Some(Ty::Str),
                "void" => Some(Ty::Unit),
                _ => {
                    let name = self
                        .record_aliases
                        .get(name)
                        .cloned()
                        .unwrap_or_else(|| name.clone());
                    if self.struct_names.contains(&name) {
                        Some(Ty::Struct(name))
                    } else if self.enum_names.contains(&name) {
                        Some(Ty::Enum(name))
                    } else {
                        None
                    }
                }
            },
            TypeExpr::Unit => Some(Ty::Unit),
            TypeExpr::Buffer(_) => Some(Ty::Buffer),
            TypeExpr::View(_) => Some(Ty::View),
            TypeExpr::MutView(_) => Some(Ty::MutView),
            TypeExpr::Array(inner) => self
                .resolve_type(&inner.node)
                .map(|inner| Ty::Array(Box::new(inner))),
            TypeExpr::FnType { params, ret } => {
                let params = params
                    .iter()
                    .map(|param| self.resolve_type(&param.node))
                    .collect::<Option<Vec<_>>>()?;
                let ret = self.resolve_type(&ret.node)?;
                Some(Ty::Fn(params, Box::new(ret)))
            }
            TypeExpr::Result { ok_type, err_type } => Some(Ty::Result(
                Box::new(self.resolve_type(&ok_type.node)?),
                Box::new(self.resolve_type(&err_type.node)?),
            )),
            TypeExpr::Optional(inner) => self
                .resolve_type(&inner.node)
                .map(|inner| Ty::Optional(Box::new(inner))),
            TypeExpr::Future(inner) => self
                .resolve_type(&inner.node)
                .map(|inner| Ty::Future(Box::new(inner))),
            TypeExpr::HashMap(key, value) => Some(Ty::HashMap(
                Box::new(self.resolve_type(&key.node)?),
                Box::new(self.resolve_type(&value.node)?),
            )),
            TypeExpr::Inferred => None,
        }
    }

    fn collect_signatures(&mut self, module: &Module) {
        for name in crate::UNARY_STRING_TRANSFORMS {
            self.signatures
                .insert(name.to_string(), (vec![Ty::Str], Ty::Str));
        }
        self.signatures.insert(
            "split".to_string(),
            (vec![Ty::Str, Ty::Str], Ty::Array(Box::new(Ty::Str))),
        );
        for item in &module.items {
            match &item.node {
                Item::Function(f) => {
                    let params = f
                        .params
                        .iter()
                        .map(|param| self.resolve_type(&param.ty.node).unwrap_or(Ty::Error))
                        .collect::<Vec<_>>();
                    let ret = f
                        .return_type
                        .as_ref()
                        .and_then(|ret| self.resolve_type(&ret.node))
                        .unwrap_or(Ty::Unit);
                    self.signatures.insert(f.name.clone(), (params, ret));
                }
                Item::Extern(block) => {
                    for f in &block.functions {
                        let params = f
                            .node
                            .params
                            .iter()
                            .map(|param| self.resolve_type(&param.ty.node).unwrap_or(Ty::Error))
                            .collect::<Vec<_>>();
                        let ret = f
                            .node
                            .return_type
                            .as_ref()
                            .and_then(|ret| self.resolve_type(&ret.node))
                            .unwrap_or(Ty::Unit);
                        self.signatures.insert(f.node.name.clone(), (params, ret));
                    }
                }
                _ => {}
            }
        }
    }

    fn collect_struct_fields(&mut self, module: &Module) {
        self.struct_fields.clear();
        for item in &module.items {
            let Item::Struct(s) = &item.node else {
                continue;
            };
            let fields = s
                .fields
                .iter()
                .map(|field| {
                    (
                        field.name.clone(),
                        self.resolve_type(&field.ty.node).unwrap_or(Ty::Error),
                    )
                })
                .collect();
            self.struct_fields.insert(s.name.clone(), fields);
        }
    }

    fn prepare_function(&mut self, f: &mut FnDef) {
        self.push_scope();
        for param in &f.params {
            let ty = self.resolve_type(&param.ty.node).unwrap_or(Ty::Error);
            self.define(param.name.clone(), ty);
        }
        let expected = f
            .return_type
            .as_ref()
            .and_then(|ret| self.resolve_type(&ret.node));
        self.return_tys.push(expected.clone().unwrap_or(Ty::Unit));
        self.prepare_expr_in_context(&mut f.body, expected.as_ref(), false);
        self.return_tys.pop();
        self.pop_scope();
    }

    fn prepare_stmt(&mut self, stmt: &mut Spanned<Stmt>) {
        match &mut stmt.node {
            Stmt::Let {
                name, ty, value, ..
            } => {
                let expected = ty.as_ref().and_then(|ty| self.resolve_type(&ty.node));
                let inferred = self.prepare_expr_with(value, expected.as_ref());
                let bound_ty = expected.or(inferred).unwrap_or(Ty::Error);
                self.define(name.clone(), bound_ty);
            }
            Stmt::LetDestructure { value, .. } => {
                self.prepare_expr_with(value, None);
            }
            Stmt::Expr(expr) | Stmt::Defer(expr) => {
                self.prepare_expr_with(expr, None);
            }
            Stmt::Return(Some(expr)) => {
                let expected = self.return_tys.last().cloned();
                self.prepare_expr_with(expr, expected.as_ref());
            }
            Stmt::Return(None) => {}
        }
    }

    fn prepare_expr_with(&mut self, expr: &mut Spanned<Expr>, expected: Option<&Ty>) -> Option<Ty> {
        self.prepare_expr_in_context(expr, expected, true)
    }

    fn prepare_expr_in_context(
        &mut self,
        expr: &mut Spanned<Expr>,
        expected: Option<&Ty>,
        allow_ambiguous_record: bool,
    ) -> Option<Ty> {
        // Untyped singleton braces and empty maps remain source-facing syntax.
        // Only a real semantic record context can reinterpret them as records.
        if let Some(Ty::Struct(name)) = expected {
            let fields = match &expr.node {
                Expr::MapLit(entries) if entries.is_empty() => Some(Vec::new()),
                Expr::Block { stmts, tail_expr } if allow_ambiguous_record => {
                    let value = match (stmts.as_slice(), tail_expr.as_deref()) {
                        ([], Some(value)) => Some(value),
                        (
                            [Spanned {
                                node: Stmt::Expr(value),
                                ..
                            }],
                            None,
                        ) => Some(value),
                        _ => None,
                    };
                    value.and_then(|value| {
                        if let Expr::Ident(field) = &value.node {
                            self.struct_fields
                                .get(name)
                                .filter(|fields| fields.iter().any(|(name, _)| name == field))
                                .map(|_| vec![(field.clone(), value.clone())])
                        } else {
                            None
                        }
                    })
                }
                _ => None,
            };
            if let Some(fields) = fields {
                expr.node = Expr::StructLit {
                    name: name.clone(),
                    fields,
                };
            }
        }
        let span = expr.span.clone();
        match &mut expr.node {
            Expr::IntLit(n) => {
                if expected.map_or(true, |ty| !is_native_int_ty(ty)) {
                    let value = *n as f64;
                    expr.node = Expr::FloatLit(value);
                    Some(Ty::F64)
                } else {
                    Some(expected.cloned().unwrap_or(Ty::I64))
                }
            }
            Expr::FloatLit(_) => Some(Ty::F64),
            Expr::BoolLit(_) => Some(Ty::Bool),
            Expr::StringLit(_) => Some(Ty::Str),
            Expr::Unit => Some(Ty::Unit),
            Expr::Ident(name) => self.lookup(name),
            Expr::Cast { expr, ty } => {
                let target_ty = self.resolve_type(&ty.node);
                self.prepare_expr_with(expr, target_ty.as_ref());
                target_ty
            }
            Expr::UnaryOp { expr, op } => {
                let inner = self.prepare_expr_with(expr, expected);
                match op {
                    UnaryOp::Not => Some(Ty::Bool),
                    UnaryOp::Neg => inner,
                }
            }
            Expr::BinaryOp { left, op, right } => {
                let operand_expected = self.binary_operand_expected(op, expected, left, right);
                let lhs = self.prepare_expr_with(left, operand_expected.as_ref().or(expected));
                let rhs_expected = operand_expected.as_ref().or(lhs.as_ref()).or(expected);
                let rhs = self.prepare_expr_with(right, rhs_expected);
                match op {
                    BinOp::Eq
                    | BinOp::NotEq
                    | BinOp::Less
                    | BinOp::LessEq
                    | BinOp::Greater
                    | BinOp::GreaterEq
                    | BinOp::And
                    | BinOp::Or => Some(Ty::Bool),
                    BinOp::Add if matches!(lhs, Some(Ty::Str)) || matches!(rhs, Some(Ty::Str)) => {
                        Some(Ty::Str)
                    }
                    _ => lhs.or(rhs).or_else(|| expected.cloned()),
                }
            }
            Expr::Call { callee, args } => {
                if let Expr::FieldAccess { object, field } = &mut callee.node {
                    if matches!(field.as_str(), "view" | "viewMut" | "transfer")
                        && matches!(
                            self.prepare_expr_with(object, None),
                            Some(Ty::Buffer | Ty::View | Ty::MutView)
                        )
                    {
                        for arg in args {
                            self.prepare_expr_with(arg, None);
                        }
                        return Some(if field == "transfer" {
                            Ty::Buffer
                        } else if field == "viewMut" {
                            Ty::MutView
                        } else {
                            Ty::View
                        });
                    }
                }
                if matches!(&callee.node, Expr::Ident(name) if name == "buffer" && self.lookup(name).is_none() && !self.signatures.contains_key(name))
                {
                    for arg in args {
                        self.prepare_expr_with(arg, None);
                    }
                    return Some(Ty::Buffer);
                }
                let shadows_global =
                    matches!(&callee.node, Expr::Ident(name) if self.lookup(name).is_some());
                if !shadows_global
                    || matches!(&callee.node, Expr::Ident(name) if matches!(name.as_str(), "view" | "viewMut" | "transfer") && callee.span.start > span.start)
                {
                    if let Some(replacement) = self.prepare_special_call(callee, args, &span) {
                        expr.node = replacement.0;
                        return Some(replacement.1);
                    }
                }
                let callee_ty = self.prepare_expr_with(callee, None);
                let signature = match callee_ty {
                    Some(Ty::Fn(params, ret)) => Some((params, *ret)),
                    Some(_) => None,
                    None => match &callee.node {
                        Expr::Ident(name) => self.signatures.get(name).cloned(),
                        _ => None,
                    },
                };
                if let Some((param_tys, ret_ty)) = signature {
                    for (arg, param_ty) in args.iter_mut().zip(param_tys.iter()) {
                        self.prepare_expr_with(arg, Some(param_ty));
                    }
                    for arg in args.iter_mut().skip(param_tys.len()) {
                        self.prepare_expr_with(arg, None);
                    }
                    Some(ret_ty)
                } else {
                    for arg in args {
                        self.prepare_expr_with(arg, None);
                    }
                    None
                }
            }
            Expr::FieldAccess { object, field } if field == "length" => {
                let object_ty = self.prepare_expr_with(object, None);
                if matches!(object_ty, Some(Ty::Buffer | Ty::View | Ty::MutView)) {
                    Some(Ty::F64)
                } else if matches!(object_ty, Some(Ty::Array(_))) {
                    let len_call = Expr::Call {
                        callee: Box::new(Spanned::new(
                            Expr::Ident("len".to_string()),
                            span.clone(),
                        )),
                        args: vec![*object.clone()],
                    };
                    expr.node = Expr::Cast {
                        expr: Box::new(Spanned::new(len_call, span.clone())),
                        ty: Spanned::new(TypeExpr::Named("float".to_string()), span),
                    };
                    Some(Ty::F64)
                } else {
                    None
                }
            }
            Expr::FieldAccess { object, field } => {
                let obj_ty = self.prepare_expr_with(object, None);
                if obj_ty == Some(Ty::Buffer) && field == "capacity" {
                    Some(Ty::F64)
                } else if let Some(Ty::Struct(struct_name)) = obj_ty {
                    self.struct_fields
                        .get(&struct_name)
                        .and_then(|fields| {
                            fields
                                .iter()
                                .find(|(name, _)| name == field)
                                .map(|(_, ty)| ty.clone())
                        })
                        .or(Some(Ty::Error))
                } else {
                    obj_ty.and(Some(Ty::Error))
                }
            }
            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.prepare_expr_with(condition, Some(&Ty::Bool));
                let then_ty = self.prepare_expr_in_context(then_branch, expected, false);
                let else_ty = else_branch
                    .as_mut()
                    .and_then(|branch| self.prepare_expr_in_context(branch, expected, false));
                then_ty.or(else_ty)
            }
            Expr::Block { stmts, tail_expr } => {
                self.push_scope();
                for stmt in stmts {
                    self.prepare_stmt(stmt);
                }
                let ty = tail_expr
                    .as_mut()
                    .and_then(|tail| self.prepare_expr_with(tail, expected))
                    .or(Some(Ty::Unit));
                self.pop_scope();
                ty
            }
            Expr::While { condition, body } => {
                self.prepare_expr_with(condition, Some(&Ty::Bool));
                self.prepare_expr_with(body, None);
                Some(Ty::Unit)
            }
            Expr::Range { start, end } => {
                self.prepare_expr_with(start, Some(&Ty::I64));
                self.prepare_expr_with(end, Some(&Ty::I64));
                None
            }
            Expr::ForIn {
                var_name,
                iterable,
                body,
                ..
            } => {
                let iter_ty = self.prepare_expr_with(iterable, None);
                self.push_scope();
                match iter_ty {
                    Some(Ty::Array(inner)) => self.define(var_name.clone(), *inner),
                    Some(Ty::Str) => self.define(var_name.clone(), Ty::Str),
                    _ => {}
                }
                self.prepare_expr_with(body, None);
                self.pop_scope();
                Some(Ty::Unit)
            }
            Expr::ForClassic {
                init,
                condition,
                step,
                body,
            } => {
                self.push_scope();
                if let Some(init) = init {
                    self.prepare_stmt(init);
                }
                self.prepare_expr_with(condition, Some(&Ty::Bool));
                self.prepare_expr_with(body, None);
                if let Some(step) = step {
                    self.prepare_expr_with(step, None);
                }
                self.pop_scope();
                Some(Ty::Unit)
            }
            Expr::ArrayLit(elems) => {
                let elem_expected = match expected {
                    Some(Ty::Array(inner)) => Some(&**inner),
                    _ => None,
                };
                let mut elem_ty = elem_expected.cloned();
                for elem in elems {
                    elem_ty = self.prepare_expr_with(elem, elem_expected).or(elem_ty);
                }
                Some(Ty::Array(Box::new(elem_ty.unwrap_or(Ty::F64))))
            }
            Expr::Index { object, index } => {
                let obj_ty = self.prepare_expr_with(object, None);
                self.prepare_expr_with(index, Some(&Ty::F64));
                match obj_ty {
                    Some(Ty::Array(inner)) => Some(*inner),
                    Some(Ty::Buffer | Ty::View | Ty::MutView) => Some(Ty::U8),
                    _ => None,
                }
            }
            Expr::Assign { target, value } => {
                let expected = self.lookup(target);
                self.prepare_expr_with(value, expected.as_ref());
                expected
            }
            Expr::CompoundAssign { target, value, .. } => {
                let expected = self.lookup(target);
                self.prepare_expr_with(value, expected.as_ref());
                expected
            }
            Expr::ArrayPush { target, value } => {
                if let Some(Ty::Array(elem_ty)) = self.lookup(target) {
                    self.prepare_expr_with(value, Some(&elem_ty));
                } else {
                    self.prepare_expr_with(value, None);
                }
                Some(Ty::F64)
            }
            Expr::Update { target, .. } => self.lookup(target),
            Expr::Closure {
                params,
                return_type,
                body,
                ..
            } => {
                let expected_fn = match expected {
                    Some(Ty::Fn(params, ret)) => Some((params.clone(), *ret.clone())),
                    _ => None,
                };
                self.push_scope();
                let mut param_tys = Vec::new();
                for (i, param) in params.iter_mut().enumerate() {
                    if matches!(param.ty.node, TypeExpr::Inferred) {
                        if let Some((expected_params, _)) = &expected_fn {
                            if let Some(param_ty) = expected_params.get(i) {
                                param.ty.node = ty_to_type_expr(param_ty);
                            }
                        }
                    }
                    let ty = self.resolve_type(&param.ty.node).unwrap_or(Ty::Error);
                    self.define(param.name.clone(), ty.clone());
                    param_tys.push(ty);
                }
                let ret_expected = return_type
                    .as_ref()
                    .and_then(|ret| self.resolve_type(&ret.node))
                    .or_else(|| expected_fn.as_ref().map(|(_, ret)| ret.clone()))
                    .filter(|ty| !matches!(ty, Ty::Error));
                let ret_ty = self
                    .prepare_expr_in_context(body, ret_expected.as_ref(), false)
                    .unwrap_or(Ty::Unit);
                let final_ret_ty = ret_expected.unwrap_or(ret_ty);
                if return_type.is_none() && !matches!(final_ret_ty, Ty::Error) {
                    *return_type = Some(Spanned::new(ty_to_type_expr(&final_ret_ty), span));
                }
                self.pop_scope();
                Some(Ty::Fn(param_tys, Box::new(final_ret_ty)))
            }
            Expr::StructLit { name, fields } => {
                if name.is_empty() {
                    if let Some(Ty::Struct(expected_name)) = expected {
                        *name = expected_name.clone();
                    }
                }
                if let Some(canonical) = self.record_aliases.get(name) {
                    *name = canonical.clone();
                }
                let field_tys = self
                    .struct_fields
                    .get(name)
                    .cloned()
                    .unwrap_or_else(Vec::new);
                for (field_name, value) in fields {
                    let expected = field_tys
                        .iter()
                        .find(|(name, _)| name == field_name)
                        .map(|(_, ty)| ty);
                    self.prepare_expr_with(value, expected);
                }
                Some(Ty::Struct(name.clone()))
            }
            Expr::FieldAssign {
                object,
                field,
                value,
            } => {
                let obj_ty = self.prepare_expr_with(object, None);
                let expected = match obj_ty {
                    Some(Ty::Struct(struct_name)) => {
                        self.struct_fields.get(&struct_name).and_then(|fields| {
                            fields
                                .iter()
                                .find(|(name, _)| name == field)
                                .map(|(_, ty)| ty.clone())
                        })
                    }
                    _ => None,
                };
                self.prepare_expr_with(value, expected.as_ref());
                Some(Ty::Unit)
            }
            Expr::IndexAssign {
                object,
                index,
                value,
            } => {
                let obj_ty = self.prepare_expr_with(object, None);
                self.prepare_expr_with(index, Some(&Ty::F64));
                let expected = match obj_ty {
                    Some(Ty::Array(inner)) => Some(*inner),
                    _ => None,
                };
                self.prepare_expr_with(value, expected.as_ref());
                Some(Ty::Unit)
            }
            Expr::OptionalChain { object, .. } => self.prepare_expr_with(object, None),
            Expr::Match { subject, arms } => {
                self.prepare_expr_with(subject, None);
                let mut result = None;
                for arm in arms {
                    if let Some(guard) = &mut arm.guard {
                        self.prepare_expr_with(guard, Some(&Ty::Bool));
                    }
                    result = self.prepare_expr_with(&mut arm.body, expected).or(result);
                }
                result
            }
            Expr::Interpolation(parts) => {
                for part in parts {
                    if let InterpolPart::Expr(expr) = part {
                        self.prepare_expr_with(expr, None);
                    }
                }
                Some(Ty::Str)
            }
            Expr::OkExpr(v)
            | Expr::ErrExpr(v)
            | Expr::SomeExpr(v)
            | Expr::Spawn(v)
            | Expr::Try(v) => self.prepare_expr_with(v, None),
            Expr::IfLet {
                value,
                then_branch,
                else_branch,
                ..
            } => {
                self.prepare_expr_with(value, None);
                self.prepare_expr_with(then_branch, expected);
                if let Some(else_branch) = else_branch {
                    self.prepare_expr_with(else_branch, expected);
                }
                None
            }
            Expr::MapLit(entries) => {
                for (key, value) in entries {
                    self.prepare_expr_with(key, None);
                    self.prepare_expr_with(value, None);
                }
                None
            }
            Expr::NullCoalesce { value, default } => {
                self.prepare_expr_with(value, expected);
                self.prepare_expr_with(default, expected)
            }
            Expr::EnumVariant { .. } | Expr::NoneExpr | Expr::Break | Expr::Continue => None,
            Expr::Await(v) => self.prepare_expr_with(v, None),
        }
    }

    fn prepare_special_call(
        &mut self,
        callee: &mut Box<Spanned<Expr>>,
        args: &mut Vec<Spanned<Expr>>,
        span: &Span,
    ) -> Option<(Expr, Ty)> {
        if let Expr::FieldAccess { object, field } = &mut callee.node {
            if field == "push" {
                if let Some(Ty::Array(elem_ty)) = self.prepare_expr_with(object, None) {
                    for arg in args.iter_mut() {
                        self.prepare_expr_with(arg, Some(&elem_ty));
                    }
                    if let Expr::Ident(target) = &object.node {
                        if args.len() == 1 {
                            return Some((
                                Expr::ArrayPush {
                                    target: target.clone(),
                                    value: Box::new(args.remove(0)),
                                },
                                Ty::F64,
                            ));
                        }
                    }
                    return Some((
                        Expr::Call {
                            callee: callee.clone(),
                            args: std::mem::take(args),
                        },
                        Ty::F64,
                    ));
                }
            }
        }

        if let Expr::Ident(name) = &callee.node {
            // Parser UFCS retains method-token provenance in the callee span.
            // A free `view(bytes)` is still a user call, not this intrinsic.
            if matches!(name.as_str(), "view" | "viewMut" | "transfer")
                && callee.span.start > span.start
                && !args.is_empty()
                && matches!(
                    self.prepare_expr_with(&mut args[0], None),
                    Some(Ty::Buffer | Ty::View | Ty::MutView)
                )
            {
                let object = Box::new(args.remove(0));
                for arg in args.iter_mut() {
                    self.prepare_expr_with(arg, None);
                }
                return Some((
                    Expr::Call {
                        callee: Box::new(Spanned::new(
                            Expr::FieldAccess {
                                object,
                                field: name.clone(),
                            },
                            callee.span.clone(),
                        )),
                        args: std::mem::take(args),
                    },
                    if name == "transfer" {
                        Ty::Buffer
                    } else if name == "viewMut" {
                        Ty::MutView
                    } else {
                        Ty::View
                    },
                ));
            }
            if (name == "push" || name == "reserve")
                && !args.is_empty()
                && self.prepare_expr_with(&mut args[0], None) == Some(Ty::Buffer)
            {
                let object = Box::new(args.remove(0));
                for arg in args.iter_mut() {
                    self.prepare_expr_with(arg, None);
                }
                let ret = if name == "push" { Ty::F64 } else { Ty::Unit };
                return Some((
                    Expr::Call {
                        callee: Box::new(Spanned::new(
                            Expr::FieldAccess {
                                object,
                                field: name.clone(),
                            },
                            callee.span.clone(),
                        )),
                        args: std::mem::take(args),
                    },
                    ret,
                ));
            }
            if name == "args" && args.is_empty() {
                return Some((
                    Expr::Call {
                        callee: callee.clone(),
                        args: Vec::new(),
                    },
                    Ty::Array(Box::new(Ty::Str)),
                ));
            }

            if name == "push" && !args.is_empty() {
                let is_method_style = callee.span.start > span.start;
                if is_method_style {
                    if let Some(Ty::Array(elem_ty)) = self.prepare_expr_with(&mut args[0], None) {
                        for arg in args.iter_mut().skip(1) {
                            self.prepare_expr_with(arg, Some(&elem_ty));
                        }
                        if let Expr::Ident(target) = &args[0].node {
                            let target = target.clone();
                            if args.len() == 2 {
                                return Some((
                                    Expr::ArrayPush {
                                        target,
                                        value: Box::new(args.remove(1)),
                                    },
                                    Ty::F64,
                                ));
                            }
                        }
                        let receiver = args.remove(0);
                        return Some((
                            Expr::Call {
                                callee: Box::new(Spanned::new(
                                    Expr::FieldAccess {
                                        object: Box::new(receiver),
                                        field: "push".to_string(),
                                    },
                                    span.clone(),
                                )),
                                args: std::mem::take(args),
                            },
                            Ty::F64,
                        ));
                    }
                }
                if args.len() != 2 {
                    return None;
                }
                if let Some(Ty::Array(elem_ty)) = self.prepare_expr_with(&mut args[0], None) {
                    self.prepare_expr_with(&mut args[1], Some(&elem_ty));
                    return Some((
                        Expr::Call {
                            callee: callee.clone(),
                            args: std::mem::take(args),
                        },
                        Ty::Array(elem_ty),
                    ));
                }
            }

            if (name == "map" || name == "filter") && args.len() == 2 {
                let arr_ty = self.prepare_expr_with(&mut args[0], None);
                if let Some(Ty::Array(elem_ty)) = arr_ty {
                    let ret_ty = if name == "filter" {
                        Ty::Bool
                    } else {
                        Ty::Error
                    };
                    let expected_fn = Ty::Fn(vec![*elem_ty.clone()], Box::new(ret_ty.clone()));
                    let fn_ty = self.prepare_expr_with(&mut args[1], Some(&expected_fn));
                    let result_ty = if name == "filter" {
                        Ty::Array(elem_ty)
                    } else if let Some(Ty::Fn(_, ret)) = fn_ty {
                        Ty::Array(ret)
                    } else {
                        Ty::Array(Box::new(Ty::Error))
                    };
                    return Some((
                        Expr::Call {
                            callee: callee.clone(),
                            args: args.clone(),
                        },
                        result_ty,
                    ));
                }
            }
        }
        let _ = span;
        None
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    fn define(&mut self, name: String, ty: Ty) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name, ty);
        }
    }

    fn lookup(&self, name: &str) -> Option<Ty> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).cloned())
    }

    fn binary_operand_expected(
        &self,
        op: &BinOp,
        expected: Option<&Ty>,
        left: &Spanned<Expr>,
        right: &Spanned<Expr>,
    ) -> Option<Ty> {
        if matches!(op, BinOp::And | BinOp::Or) {
            return Some(Ty::Bool);
        }
        if expected.is_some_and(is_native_int_ty) {
            return expected.cloned();
        }
        let lhs = self.expr_type_hint(&left.node);
        if lhs.as_ref().is_some_and(is_native_int_ty) {
            return lhs;
        }
        let rhs = self.expr_type_hint(&right.node);
        if rhs.as_ref().is_some_and(is_native_int_ty) {
            return rhs;
        }
        None
    }

    fn expr_type_hint(&self, expr: &Expr) -> Option<Ty> {
        match expr {
            Expr::FloatLit(_) => Some(Ty::F64),
            Expr::BoolLit(_) => Some(Ty::Bool),
            Expr::StringLit(_) => Some(Ty::Str),
            Expr::Unit => Some(Ty::Unit),
            Expr::Ident(name) => self.lookup(name),
            Expr::Cast { ty, .. } => self.resolve_type(&ty.node),
            Expr::Call { callee, .. } => match &callee.node {
                Expr::Ident(name) => match self.lookup(name) {
                    Some(Ty::Fn(_, ret)) => Some(*ret),
                    Some(_) => None,
                    None => self.signatures.get(name).map(|(_, ret)| ret.clone()),
                },
                _ => None,
            },
            Expr::FieldAccess { object, field } => match self.expr_type_hint(&object.node) {
                Some(Ty::Buffer) if field == "length" || field == "capacity" => Some(Ty::F64),
                Some(Ty::View | Ty::MutView) if field == "length" => Some(Ty::F64),
                Some(Ty::Struct(struct_name)) => {
                    self.struct_fields.get(&struct_name).and_then(|fields| {
                        fields
                            .iter()
                            .find(|(name, _)| name == field)
                            .map(|(_, ty)| ty.clone())
                    })
                }
                _ => None,
            },
            Expr::Index { object, .. } => match self.expr_type_hint(&object.node) {
                Some(Ty::Array(inner)) => Some(*inner),
                Some(Ty::Buffer | Ty::View | Ty::MutView) => Some(Ty::U8),
                _ => None,
            },
            Expr::StructLit { name, .. } => Some(Ty::Struct(
                self.record_aliases
                    .get(name)
                    .cloned()
                    .unwrap_or_else(|| name.clone()),
            )),
            _ => None,
        }
    }
}

fn is_native_int_ty(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::I8 | Ty::I16 | Ty::I32 | Ty::I64 | Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64
    )
}

fn ty_to_type_expr(ty: &Ty) -> TypeExpr {
    match ty {
        Ty::I8 => TypeExpr::Named("i8".to_string()),
        Ty::I16 => TypeExpr::Named("i16".to_string()),
        Ty::I32 => TypeExpr::Named("i32".to_string()),
        Ty::I64 => TypeExpr::Named("int".to_string()),
        Ty::U8 => TypeExpr::Named("u8".to_string()),
        Ty::U16 => TypeExpr::Named("u16".to_string()),
        Ty::U32 => TypeExpr::Named("u32".to_string()),
        Ty::U64 => TypeExpr::Named("u64".to_string()),
        Ty::F32 => TypeExpr::Named("f32".to_string()),
        Ty::F64 => TypeExpr::Named("float".to_string()),
        Ty::Bool => TypeExpr::Named("bool".to_string()),
        Ty::Str => TypeExpr::Named("str".to_string()),
        Ty::Struct(name) | Ty::Enum(name) | Ty::TypeParam(name) => TypeExpr::Named(name.clone()),
        Ty::Unit => TypeExpr::Unit,
        Ty::Array(inner) => TypeExpr::Array(Box::new(Spanned::new(ty_to_type_expr(inner), 0..0))),
        Ty::Buffer => TypeExpr::Buffer(Box::new(Spanned::new(TypeExpr::Named("u8".into()), 0..0))),
        Ty::View => TypeExpr::View(Box::new(Spanned::new(TypeExpr::Named("u8".into()), 0..0))),
        Ty::MutView => {
            TypeExpr::MutView(Box::new(Spanned::new(TypeExpr::Named("u8".into()), 0..0)))
        }
        Ty::Optional(inner) => {
            TypeExpr::Optional(Box::new(Spanned::new(ty_to_type_expr(inner), 0..0)))
        }
        Ty::Result(ok, err) => TypeExpr::Result {
            ok_type: Box::new(Spanned::new(ty_to_type_expr(ok), 0..0)),
            err_type: Box::new(Spanned::new(ty_to_type_expr(err), 0..0)),
        },
        Ty::Future(inner) => TypeExpr::Future(Box::new(Spanned::new(ty_to_type_expr(inner), 0..0))),
        Ty::HashMap(key, value) => TypeExpr::HashMap(
            Box::new(Spanned::new(ty_to_type_expr(key), 0..0)),
            Box::new(Spanned::new(ty_to_type_expr(value), 0..0)),
        ),
        Ty::Fn(params, ret) => TypeExpr::FnType {
            params: params
                .iter()
                .map(|p| Spanned::new(ty_to_type_expr(p), 0..0))
                .collect(),
            ret: Box::new(Spanned::new(ty_to_type_expr(ret), 0..0)),
        },
        _ => TypeExpr::Inferred,
    }
}

fn item_name(item: &Item) -> Option<&str> {
    match item {
        Item::Function(f) => Some(&f.name),
        Item::Struct(s) => Some(&s.name),
        Item::Enum(e) => Some(&e.name),
        Item::Impl(imp) => Some(&imp.type_name),
        Item::Trait(t) => Some(&t.name),
        Item::Const(c) => Some(&c.name),
        Item::Import { .. } | Item::Extern(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sp<T>(node: T) -> Spanned<T> {
        Spanned::new(node, 0..0)
    }

    fn named(name: &str) -> Spanned<TypeExpr> {
        sp(TypeExpr::Named(name.to_string()))
    }

    fn unit_ty() -> Spanned<TypeExpr> {
        sp(TypeExpr::Unit)
    }

    fn param(name: &str, ty: TypeExpr) -> Param {
        Param {
            name: name.to_string(),
            ty: sp(ty),
            span: 0..0,
            mutable: false,
        }
    }

    fn library_module(body: Expr) -> Module {
        Module {
            edition: Edition::TypeScript2027,
            items: vec![sp(Item::Function(FnDef {
                name: "f".to_string(),
                is_async: false,
                is_test: false,
                is_bench: false,
                is_unsafe: false,
                type_params: Vec::new(),
                params: Vec::new(),
                return_type: Some(unit_ty()),
                body: sp(body),
                doc: None,
            }))],
            ..Module::default()
        }
    }

    fn first_function_body(module: &Module) -> &Spanned<Expr> {
        match &module.items[0].node {
            Item::Function(f) => &f.body,
            _ => panic!("expected function"),
        }
    }

    fn nth_function_body(module: &Module, idx: usize) -> &Spanned<Expr> {
        match &module.items[idx].node {
            Item::Function(f) => &f.body,
            _ => panic!("expected function"),
        }
    }

    #[test]
    fn inferred_callback_metadata_preserves_nominal_return_types() {
        assert_eq!(
            ty_to_type_expr(&Ty::Struct("Point".into())),
            TypeExpr::Named("Point".into())
        );
        assert_eq!(
            ty_to_type_expr(&Ty::Enum("State".into())),
            TypeExpr::Named("State".into())
        );
    }

    #[test]
    fn prepare_marks_checked_typescript_module() {
        let module = library_module(Expr::Unit);

        let (prepared, result) = prepare(&module, true);

        assert!(
            result.errors.is_empty(),
            "unexpected errors: {:?}",
            result.errors
        );
        assert!(prepared.prepared);
        assert!(!module.prepared);
    }

    #[test]
    fn prepare_leaves_failed_module_unprepared() {
        let module = library_module(Expr::Block {
            stmts: vec![sp(Stmt::Let {
                mutable: false,
                value_mutable: false,
                name: "bad".to_string(),
                ty: Some(named("bool")),
                value: sp(Expr::IntLit(1)),
            })],
            tail_expr: None,
        });

        let (prepared, result) = prepare(&module, true);

        assert!(!result.errors.is_empty());
        assert!(!prepared.prepared);
    }

    #[test]
    fn prepare_normalizes_unconstrained_int_literals_to_number() {
        let module = library_module(Expr::Block {
            stmts: vec![sp(Stmt::Let {
                mutable: false,
                value_mutable: false,
                name: "x".to_string(),
                ty: None,
                value: sp(Expr::IntLit(7)),
            })],
            tail_expr: None,
        });

        let (prepared, result) = prepare(&module, true);

        assert!(
            result.errors.is_empty(),
            "unexpected errors: {:?}",
            result.errors
        );
        let Expr::Block { stmts, .. } = &first_function_body(&prepared).node else {
            panic!("expected block")
        };
        let Stmt::Let { value, .. } = &stmts[0].node else {
            panic!("expected let")
        };
        assert!(matches!(value.node, Expr::FloatLit(7.0)));
    }

    #[test]
    fn prepare_preserves_native_int_literals_in_typed_context() {
        let module = library_module(Expr::Block {
            stmts: vec![sp(Stmt::Let {
                mutable: false,
                value_mutable: false,
                name: "x".to_string(),
                ty: Some(named("u32")),
                value: sp(Expr::IntLit(7)),
            })],
            tail_expr: None,
        });

        let (prepared, result) = prepare(&module, true);

        assert!(
            result.errors.is_empty(),
            "unexpected errors: {:?}",
            result.errors
        );
        let Expr::Block { stmts, .. } = &first_function_body(&prepared).node else {
            panic!("expected block")
        };
        let Stmt::Let { value, .. } = &stmts[0].node else {
            panic!("expected let")
        };
        assert!(matches!(value.node, Expr::IntLit(7)));
    }

    #[test]
    fn prepare_uses_user_function_param_type_for_call_arguments() {
        let module = Module {
            edition: Edition::TypeScript2027,
            items: vec![
                sp(Item::Function(FnDef {
                    name: "takes_u32".to_string(),
                    is_async: false,
                    is_test: false,
                    is_bench: false,
                    is_unsafe: false,
                    type_params: Vec::new(),
                    params: vec![param("x", TypeExpr::Named("u32".to_string()))],
                    return_type: Some(unit_ty()),
                    body: sp(Expr::Unit),
                    doc: None,
                })),
                sp(Item::Function(FnDef {
                    name: "f".to_string(),
                    is_async: false,
                    is_test: false,
                    is_bench: false,
                    is_unsafe: false,
                    type_params: Vec::new(),
                    params: Vec::new(),
                    return_type: Some(unit_ty()),
                    body: sp(Expr::Block {
                        stmts: vec![sp(Stmt::Expr(sp(Expr::Call {
                            callee: Box::new(sp(Expr::Ident("takes_u32".to_string()))),
                            args: vec![sp(Expr::IntLit(7))],
                        })))],
                        tail_expr: None,
                    }),
                    doc: None,
                })),
            ],
            ..Module::default()
        };

        let (prepared, result) = prepare(&module, true);

        assert!(
            result.errors.is_empty(),
            "unexpected errors: {:?}",
            result.errors
        );
        let Expr::Block { stmts, .. } = &nth_function_body(&prepared, 1).node else {
            panic!("expected block")
        };
        let Stmt::Expr(call) = &stmts[0].node else {
            panic!("expected expression statement")
        };
        let Expr::Call { args, .. } = &call.node else {
            panic!("expected call")
        };
        assert!(matches!(args[0].node, Expr::IntLit(7)));
    }

    #[test]
    fn prepare_uses_fn_typed_call_argument_for_closure_context() {
        let fn_float_float = TypeExpr::FnType {
            params: vec![named("float")],
            ret: Box::new(named("float")),
        };
        let module = Module {
            edition: Edition::TypeScript2027,
            items: vec![
                sp(Item::Function(FnDef {
                    name: "apply".to_string(),
                    is_async: false,
                    is_test: false,
                    is_bench: false,
                    is_unsafe: false,
                    type_params: Vec::new(),
                    params: vec![param("f", fn_float_float)],
                    return_type: Some(unit_ty()),
                    body: sp(Expr::Unit),
                    doc: None,
                })),
                sp(Item::Function(FnDef {
                    name: "f".to_string(),
                    is_async: false,
                    is_test: false,
                    is_bench: false,
                    is_unsafe: false,
                    type_params: Vec::new(),
                    params: Vec::new(),
                    return_type: Some(unit_ty()),
                    body: sp(Expr::Block {
                        stmts: vec![sp(Stmt::Expr(sp(Expr::Call {
                            callee: Box::new(sp(Expr::Ident("apply".to_string()))),
                            args: vec![sp(Expr::Closure {
                                node_id: 0,
                                params: vec![param("x", TypeExpr::Inferred)],
                                return_type: None,
                                body: Box::new(sp(Expr::BinaryOp {
                                    left: Box::new(sp(Expr::Ident("x".to_string()))),
                                    op: BinOp::Mul,
                                    right: Box::new(sp(Expr::IntLit(2))),
                                })),
                            })],
                        })))],
                        tail_expr: None,
                    }),
                    doc: None,
                })),
            ],
            ..Module::default()
        };

        let (prepared, result) = prepare(&module, true);

        assert!(
            result.errors.is_empty(),
            "unexpected errors: {:?}",
            result.errors
        );
        let Expr::Block { stmts, .. } = &nth_function_body(&prepared, 1).node else {
            panic!("expected block")
        };
        let Stmt::Expr(call) = &stmts[0].node else {
            panic!("expected expression statement")
        };
        let Expr::Call { args, .. } = &call.node else {
            panic!("expected call")
        };
        let Expr::Closure { params, body, .. } = &args[0].node else {
            panic!("expected closure")
        };
        assert!(matches!(params[0].ty.node, TypeExpr::Named(ref name) if name == "float"));
        let Expr::BinaryOp { right, .. } = &body.node else {
            panic!("expected closure binary body")
        };
        assert!(matches!(right.node, Expr::FloatLit(2.0)));
    }
}
