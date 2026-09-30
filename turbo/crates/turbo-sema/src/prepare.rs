use std::collections::{BTreeMap, HashMap, HashSet};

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

    fn collect_record_aliases(&mut self, module: &Module, preserved: &HashSet<String>) {
        self.struct_names = module
            .items
            .iter()
            .filter_map(|item| match &item.node {
                Item::Struct(s) => Some(s.name.clone()),
                _ => None,
            })
            .collect();
        self.enum_names = module
            .items
            .iter()
            .filter_map(|item| match &item.node {
                Item::Enum(e) => Some(e.name.clone()),
                _ => None,
            })
            .collect();

        let records: HashSet<String> = module
            .records
            .iter()
            .filter(|name| !preserved.contains(*name))
            .cloned()
            .collect();
        self.record_aliases = records
            .iter()
            .map(|name| (name.clone(), name.clone()))
            .collect();

        let record_structs = module
            .items
            .iter()
            .filter_map(|item| match &item.node {
                Item::Struct(s) if records.contains(&s.name) => Some(s),
                _ => None,
            })
            .collect::<Vec<_>>();

        for _ in 0..=record_structs.len() {
            let mut shapes: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for s in &record_structs {
                shapes
                    .entry(record_shape_key(s, &self.record_aliases))
                    .or_default()
                    .push(s.name.clone());
            }

            let mut next = HashMap::new();
            for (_shape, mut names) in shapes {
                names.sort();
                let canonical = names[0].clone();
                for name in names {
                    next.insert(name, canonical.clone());
                }
            }

            if next == self.record_aliases {
                break;
            }
            self.record_aliases = next;
        }
    }

    fn rewrite_record_aliases(&self, module: &mut Module, preserved: &HashSet<String>) {
        let records = module
            .records
            .iter()
            .filter(|name| !preserved.contains(*name))
            .cloned()
            .collect::<HashSet<_>>();
        for item in &mut module.items {
            if item_name(&item.node).is_some_and(|name| preserved.contains(name)) {
                continue;
            }
            self.rewrite_item_types(item, &records);
        }
    }

    fn rewrite_item_types(&self, item: &mut Spanned<Item>, records: &HashSet<String>) {
        match &mut item.node {
            Item::Function(f) => self.rewrite_fn_types(f),
            Item::Struct(s) => {
                for field in &mut s.fields {
                    self.rewrite_type_expr(&mut field.ty.node);
                }
                if records.contains(&s.name) {
                    s.fields.sort_by(|a, b| a.name.cmp(&b.name));
                }
            }
            Item::Enum(e) => {
                for variant in &mut e.variants {
                    for field_ty in &mut variant.fields {
                        self.rewrite_type_expr(&mut field_ty.node);
                    }
                }
            }
            Item::Impl(imp) => {
                if let Some(canonical) = self.record_aliases.get(&imp.type_name) {
                    imp.type_name = canonical.clone();
                }
                if let Some(trait_name) = &mut imp.trait_name {
                    if let Some(canonical) = self.record_aliases.get(trait_name) {
                        *trait_name = canonical.clone();
                    }
                }
                for type_param in &mut imp.type_params {
                    for bound in &mut type_param.bounds {
                        if let Some(canonical) = self.record_aliases.get(bound) {
                            *bound = canonical.clone();
                        }
                    }
                }
                for method in &mut imp.methods {
                    self.rewrite_fn_types(&mut method.node);
                }
            }
            Item::Trait(t) => {
                for method in &mut t.methods {
                    for param in &mut method.params {
                        self.rewrite_type_expr(&mut param.ty.node);
                    }
                    if let Some(ret) = &mut method.return_type {
                        self.rewrite_type_expr(&mut ret.node);
                    }
                    if let Some(body) = &mut method.default_body {
                        self.rewrite_expr_record_names(body);
                    }
                }
            }
            Item::Const(c) => {
                if let Some(ty) = &mut c.ty {
                    self.rewrite_type_expr(&mut ty.node);
                }
                self.rewrite_expr_record_names(&mut c.value);
            }
            Item::Extern(block) => {
                for f in &mut block.functions {
                    for param in &mut f.node.params {
                        self.rewrite_type_expr(&mut param.ty.node);
                    }
                    if let Some(ret) = &mut f.node.return_type {
                        self.rewrite_type_expr(&mut ret.node);
                    }
                }
            }
            Item::Import { .. } => {}
        }
    }

    fn rewrite_fn_types(&self, f: &mut FnDef) {
        for param in &mut f.params {
            self.rewrite_type_expr(&mut param.ty.node);
        }
        if let Some(ret) = &mut f.return_type {
            self.rewrite_type_expr(&mut ret.node);
        }
        self.rewrite_expr_record_names(&mut f.body);
    }

    fn rewrite_type_expr(&self, ty: &mut TypeExpr) {
        match ty {
            TypeExpr::Named(name) => {
                if let Some(canonical) = self.record_aliases.get(name) {
                    *name = canonical.clone();
                }
            }
            TypeExpr::Array(inner) | TypeExpr::Optional(inner) | TypeExpr::Future(inner) => {
                self.rewrite_type_expr(&mut inner.node);
            }
            TypeExpr::FnType { params, ret } => {
                for param in params {
                    self.rewrite_type_expr(&mut param.node);
                }
                self.rewrite_type_expr(&mut ret.node);
            }
            TypeExpr::Result { ok_type, err_type } => {
                self.rewrite_type_expr(&mut ok_type.node);
                self.rewrite_type_expr(&mut err_type.node);
            }
            TypeExpr::HashMap(key, value) => {
                self.rewrite_type_expr(&mut key.node);
                self.rewrite_type_expr(&mut value.node);
            }
            TypeExpr::Unit | TypeExpr::Inferred => {}
        }
    }

    fn rewrite_expr_record_names(&self, expr: &mut Spanned<Expr>) {
        match &mut expr.node {
            Expr::StructLit { name, fields } => {
                if let Some(canonical) = self.record_aliases.get(name) {
                    *name = canonical.clone();
                }
                for (_, value) in fields {
                    self.rewrite_expr_record_names(value);
                }
            }
            Expr::Cast { expr, ty } => {
                self.rewrite_expr_record_names(expr);
                self.rewrite_type_expr(&mut ty.node);
            }
            Expr::UnaryOp { expr, .. }
            | Expr::Await(expr)
            | Expr::Spawn(expr)
            | Expr::Try(expr)
            | Expr::OkExpr(expr)
            | Expr::ErrExpr(expr)
            | Expr::SomeExpr(expr) => self.rewrite_expr_record_names(expr),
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
                self.rewrite_expr_record_names(left);
                self.rewrite_expr_record_names(right);
            }
            Expr::Call { callee, args } => {
                self.rewrite_expr_record_names(callee);
                for arg in args {
                    self.rewrite_expr_record_names(arg);
                }
            }
            Expr::FieldAccess { object, .. } | Expr::OptionalChain { object, .. } => {
                self.rewrite_expr_record_names(object);
            }
            Expr::Assign { value, .. }
            | Expr::CompoundAssign { value, .. }
            | Expr::ArrayPush { value, .. } => self.rewrite_expr_record_names(value),
            Expr::FieldAssign { object, value, .. } | Expr::IndexAssign { object, value, .. } => {
                self.rewrite_expr_record_names(object);
                self.rewrite_expr_record_names(value);
            }
            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.rewrite_expr_record_names(condition);
                self.rewrite_expr_record_names(then_branch);
                if let Some(else_branch) = else_branch {
                    self.rewrite_expr_record_names(else_branch);
                }
            }
            Expr::Block { stmts, tail_expr } => {
                for stmt in stmts {
                    self.rewrite_stmt_record_names(stmt);
                }
                if let Some(tail) = tail_expr {
                    self.rewrite_expr_record_names(tail);
                }
            }
            Expr::While { condition, body } => {
                self.rewrite_expr_record_names(condition);
                self.rewrite_expr_record_names(body);
            }
            Expr::ForIn { iterable, body, .. } => {
                self.rewrite_expr_record_names(iterable);
                self.rewrite_expr_record_names(body);
            }
            Expr::ForClassic {
                init,
                condition,
                step,
                body,
            } => {
                if let Some(init) = init {
                    self.rewrite_stmt_record_names(init);
                }
                self.rewrite_expr_record_names(condition);
                if let Some(step) = step {
                    self.rewrite_expr_record_names(step);
                }
                self.rewrite_expr_record_names(body);
            }
            Expr::ArrayLit(elems) => {
                for elem in elems {
                    self.rewrite_expr_record_names(elem);
                }
            }
            Expr::Closure {
                params,
                return_type,
                body,
                ..
            } => {
                for param in params {
                    self.rewrite_type_expr(&mut param.ty.node);
                }
                if let Some(return_type) = return_type {
                    self.rewrite_type_expr(&mut return_type.node);
                }
                self.rewrite_expr_record_names(body);
            }
            Expr::Match { subject, arms } => {
                self.rewrite_expr_record_names(subject);
                for arm in arms {
                    if let Some(guard) = &mut arm.guard {
                        self.rewrite_expr_record_names(guard);
                    }
                    self.rewrite_expr_record_names(&mut arm.body);
                }
            }
            Expr::Interpolation(parts) => {
                for part in parts {
                    if let InterpolPart::Expr(expr) = part {
                        self.rewrite_expr_record_names(expr);
                    }
                }
            }
            Expr::IfLet {
                value,
                then_branch,
                else_branch,
                ..
            } => {
                self.rewrite_expr_record_names(value);
                self.rewrite_expr_record_names(then_branch);
                if let Some(else_branch) = else_branch {
                    self.rewrite_expr_record_names(else_branch);
                }
            }
            Expr::MapLit(entries) => {
                for (key, value) in entries {
                    self.rewrite_expr_record_names(key);
                    self.rewrite_expr_record_names(value);
                }
            }
            Expr::Ident(_)
            | Expr::IntLit(_)
            | Expr::FloatLit(_)
            | Expr::BoolLit(_)
            | Expr::StringLit(_)
            | Expr::Unit
            | Expr::EnumVariant { .. }
            | Expr::NoneExpr
            | Expr::Break
            | Expr::Continue
            | Expr::Update { .. } => {}
        }
    }

    fn rewrite_stmt_record_names(&self, stmt: &mut Spanned<Stmt>) {
        match &mut stmt.node {
            Stmt::Let { ty, value, .. } => {
                if let Some(ty) = ty {
                    self.rewrite_type_expr(&mut ty.node);
                }
                self.rewrite_expr_record_names(value);
            }
            Stmt::LetDestructure { value, .. }
            | Stmt::Expr(value)
            | Stmt::Defer(value)
            | Stmt::Return(Some(value)) => self.rewrite_expr_record_names(value),
            Stmt::Return(None) => {}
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
        self.prepare_expr_with(&mut f.body, expected.as_ref());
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
                self.rewrite_statement_field_push(expr);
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
                if let Some(replacement) = self.prepare_special_call(callee, args, &span) {
                    expr.node = replacement.0;
                    return Some(replacement.1);
                }
                if let Expr::Ident(name) = &callee.node {
                    if let Some((param_tys, ret_ty)) = self.signatures.get(name).cloned() {
                        for (arg, param_ty) in args.iter_mut().zip(param_tys.iter()) {
                            self.prepare_expr_with(arg, Some(param_ty));
                        }
                        for arg in args.iter_mut().skip(param_tys.len()) {
                            self.prepare_expr_with(arg, None);
                        }
                        return Some(ret_ty);
                    }
                }
                self.prepare_expr_with(callee, None);
                for arg in args {
                    self.prepare_expr_with(arg, None);
                }
                None
            }
            Expr::FieldAccess { object, field } if field == "length" => {
                if matches!(self.prepare_expr_with(object, None), Some(Ty::Array(_))) {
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
                if let Some(Ty::Struct(struct_name)) = obj_ty {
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
                let then_ty = self.prepare_expr_with(then_branch, expected);
                let else_ty = else_branch
                    .as_mut()
                    .and_then(|branch| self.prepare_expr_with(branch, expected));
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
                if let Some(Ty::Array(inner)) = iter_ty {
                    self.define(var_name.clone(), *inner);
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
                    .prepare_expr_with(body, ret_expected.as_ref())
                    .unwrap_or(Ty::Unit);
                let final_ret_ty = ret_expected.unwrap_or(ret_ty);
                if return_type.is_none() && !matches!(final_ret_ty, Ty::Error) {
                    *return_type = Some(Spanned::new(ty_to_type_expr(&final_ret_ty), span));
                }
                self.pop_scope();
                Some(Ty::Fn(param_tys, Box::new(final_ret_ty)))
            }
            Expr::StructLit { name, fields } => {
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

    fn rewrite_statement_field_push(&self, expr: &mut Spanned<Expr>) {
        let Expr::Call { callee, args } = &expr.node else {
            return;
        };
        if !matches!(&callee.node, Expr::Ident(name) if name == "push") || args.is_empty() {
            return;
        }
        let Expr::FieldAccess { object, field } = &args[0].node else {
            return;
        };
        let value = expr.clone();
        expr.node = Expr::FieldAssign {
            object: object.clone(),
            field: field.clone(),
            value: Box::new(value),
        };
    }

    fn prepare_special_call(
        &mut self,
        callee: &mut Box<Spanned<Expr>>,
        args: &mut Vec<Spanned<Expr>>,
        span: &Span,
    ) -> Option<(Expr, Ty)> {
        if let Expr::FieldAccess { object, field } = &mut callee.node {
            if field == "push" && args.len() == 1 {
                if let Expr::Ident(target) = &object.node {
                    if let Some(Ty::Array(elem_ty)) = self.lookup(target) {
                        self.prepare_expr_with(&mut args[0], Some(&elem_ty));
                        return Some((
                            Expr::ArrayPush {
                                target: target.clone(),
                                value: Box::new(args.remove(0)),
                            },
                            Ty::F64,
                        ));
                    }
                }
                if let Expr::FieldAccess {
                    object: base_object,
                    field: receiver_field,
                } = &object.node
                {
                    let base_object = base_object.clone();
                    let receiver_field = receiver_field.clone();
                    if let Some(Ty::Array(elem_ty)) = self.prepare_expr_with(object, None) {
                        let mut value = args.remove(0);
                        self.prepare_expr_with(&mut value, Some(&elem_ty));
                        let receiver = *object.clone();
                        return Some((
                            Expr::FieldAssign {
                                object: base_object,
                                field: receiver_field,
                                value: Box::new(Spanned::new(
                                    Expr::Call {
                                        callee: Box::new(Spanned::new(
                                            Expr::Ident("push".to_string()),
                                            span.clone(),
                                        )),
                                        args: vec![receiver, value],
                                    },
                                    span.clone(),
                                )),
                            },
                            Ty::Unit,
                        ));
                    }
                }
            }
        }

        if let Expr::Ident(name) = &callee.node {
            if name == "args" && args.is_empty() {
                return Some((
                    Expr::Call {
                        callee: callee.clone(),
                        args: Vec::new(),
                    },
                    Ty::Array(Box::new(Ty::Str)),
                ));
            }

            if name == "push" && args.len() == 2 {
                if let Expr::Ident(target) = &args[0].node {
                    let target = target.clone();
                    if let Some(Ty::Array(elem_ty)) = self.lookup(&target) {
                        self.prepare_expr_with(&mut args[1], Some(&elem_ty));
                        return Some((
                            Expr::ArrayPush {
                                target,
                                value: Box::new(args.remove(1)),
                            },
                            Ty::F64,
                        ));
                    }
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
                Expr::Ident(name) => self.signatures.get(name).map(|(_, ret)| ret.clone()),
                _ => None,
            },
            Expr::FieldAccess { object, field } => match self.expr_type_hint(&object.node) {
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

fn record_shape_key(s: &StructDef, aliases: &HashMap<String, String>) -> String {
    let mut fields = s
        .fields
        .iter()
        .map(|field| {
            format!(
                "{}:{}",
                field.name,
                type_expr_shape_key(&field.ty.node, aliases)
            )
        })
        .collect::<Vec<_>>();
    fields.sort();
    fields.join(";")
}

fn type_expr_shape_key(ty: &TypeExpr, aliases: &HashMap<String, String>) -> String {
    match ty {
        TypeExpr::Named(name) => match name.as_str() {
            "int" | "i64" => "i64".to_string(),
            "number" | "float" | "f64" => "f64".to_string(),
            "boolean" | "bool" => "bool".to_string(),
            "string" | "str" => "str".to_string(),
            "void" => "void".to_string(),
            _ => aliases.get(name).cloned().unwrap_or_else(|| name.clone()),
        },
        TypeExpr::Unit => "void".to_string(),
        TypeExpr::Array(inner) => format!("[{}]", type_expr_shape_key(&inner.node, aliases)),
        TypeExpr::FnType { params, ret } => {
            let params = params
                .iter()
                .map(|param| type_expr_shape_key(&param.node, aliases))
                .collect::<Vec<_>>()
                .join(",");
            format!("fn({params})->{}", type_expr_shape_key(&ret.node, aliases))
        }
        TypeExpr::Result { ok_type, err_type } => format!(
            "{}!{}",
            type_expr_shape_key(&ok_type.node, aliases),
            type_expr_shape_key(&err_type.node, aliases)
        ),
        TypeExpr::Optional(inner) => format!("{}?", type_expr_shape_key(&inner.node, aliases)),
        TypeExpr::Future(inner) => {
            format!("Future<{}>", type_expr_shape_key(&inner.node, aliases))
        }
        TypeExpr::HashMap(key, value) => format!(
            "HashMap<{},{}>",
            type_expr_shape_key(&key.node, aliases),
            type_expr_shape_key(&value.node, aliases)
        ),
        TypeExpr::Inferred => "_".to_string(),
    }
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
        Ty::Unit => TypeExpr::Unit,
        Ty::Array(inner) => TypeExpr::Array(Box::new(Spanned::new(ty_to_type_expr(inner), 0..0))),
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
