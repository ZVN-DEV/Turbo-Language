use std::collections::{BTreeMap, HashMap, HashSet};

use turbo_ast::*;

use super::{item_name, PrepareCtx};

impl PrepareCtx {
    pub(super) fn collect_record_aliases(&mut self, module: &Module, preserved: &HashSet<String>) {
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

    pub(super) fn rewrite_record_aliases(&self, module: &mut Module, preserved: &HashSet<String>) {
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
            TypeExpr::Array(inner)
            | TypeExpr::Buffer(inner)
            | TypeExpr::View(inner)
            | TypeExpr::MutView(inner)
            | TypeExpr::Optional(inner)
            | TypeExpr::Future(inner) => {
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
        TypeExpr::Buffer(inner) => format!("Buffer<{}>", type_expr_shape_key(&inner.node, aliases)),
        TypeExpr::View(inner) => format!("View<{}>", type_expr_shape_key(&inner.node, aliases)),
        TypeExpr::MutView(inner) => {
            format!("MutView<{}>", type_expr_shape_key(&inner.node, aliases))
        }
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
