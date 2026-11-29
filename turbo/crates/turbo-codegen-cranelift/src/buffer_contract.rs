//! Whole-AST native-only gate, including dead code that C emission can skip.
use turbo_ast::*;

pub(crate) fn ty_uses_view(ty: &TypeExpr) -> bool {
    match ty {
        TypeExpr::View(_) | TypeExpr::MutView(_) => true,
        TypeExpr::Array(t) | TypeExpr::Buffer(t) | TypeExpr::Optional(t) | TypeExpr::Future(t) => {
            ty_uses_view(&t.node)
        }
        TypeExpr::FnType { params, ret } => {
            params.iter().any(|p| ty_uses_view(&p.node)) || ty_uses_view(&ret.node)
        }
        TypeExpr::Result { ok_type, err_type } => {
            ty_uses_view(&ok_type.node) || ty_uses_view(&err_type.node)
        }
        TypeExpr::HashMap(k, v) => ty_uses_view(&k.node) || ty_uses_view(&v.node),
        _ => false,
    }
}

/// Defense in depth for direct backend users that bypass semantic analysis.
/// Reject storage as well, so a nominal parameter cannot conceal View fields.
pub(crate) fn module_has_view_abi(module: &Module) -> bool {
    let signature = |params: &[Param], ret: Option<&Spanned<TypeExpr>>| {
        params.iter().any(|p| ty_uses_view(&p.ty.node))
            || ret.is_some_and(|r| ty_uses_view(&r.node))
    };
    module.items.iter().any(|item| match &item.node {
        Item::Function(f) => signature(&f.params, f.return_type.as_ref()),
        Item::Struct(s) => s.fields.iter().any(|f| ty_uses_view(&f.ty.node)),
        Item::Enum(e) => e
            .variants
            .iter()
            .flat_map(|v| &v.fields)
            .any(|t| ty_uses_view(&t.node)),
        Item::Impl(i) => i
            .methods
            .iter()
            .any(|f| signature(&f.node.params, f.node.return_type.as_ref())),
        Item::Trait(t) => t
            .methods
            .iter()
            .any(|m| signature(&m.params, m.return_type.as_ref())),
        Item::Extern(e) => e
            .functions
            .iter()
            .any(|f| signature(&f.node.params, f.node.return_type.as_ref())),
        Item::Const(c) => c.ty.as_ref().is_some_and(|t| ty_uses_view(&t.node)),
        Item::Import { .. } => false,
    })
}

fn ty_uses_buffer(ty: &TypeExpr, mutable_only: bool) -> bool {
    match ty {
        TypeExpr::MutView(_) => true,
        TypeExpr::Buffer(t) | TypeExpr::View(t) => {
            !mutable_only || ty_uses_buffer(&t.node, mutable_only)
        }
        TypeExpr::Array(t) | TypeExpr::Optional(t) | TypeExpr::Future(t) => {
            ty_uses_buffer(&t.node, mutable_only)
        }
        TypeExpr::FnType { params, ret } => {
            params.iter().any(|t| ty_uses_buffer(&t.node, mutable_only))
                || ty_uses_buffer(&ret.node, mutable_only)
        }
        TypeExpr::Result { ok_type, err_type } => {
            ty_uses_buffer(&ok_type.node, mutable_only)
                || ty_uses_buffer(&err_type.node, mutable_only)
        }
        TypeExpr::HashMap(k, v) => {
            ty_uses_buffer(&k.node, mutable_only) || ty_uses_buffer(&v.node, mutable_only)
        }
        TypeExpr::Named(_) | TypeExpr::Unit | TypeExpr::Inferred => false,
    }
}

fn signature_uses_buffer(
    params: &[Param],
    ret: Option<&Spanned<TypeExpr>>,
    mutable_only: bool,
) -> bool {
    params
        .iter()
        .any(|p| ty_uses_buffer(&p.ty.node, mutable_only))
        || ret.is_some_and(|t| ty_uses_buffer(&t.node, mutable_only))
}

fn function_uses_buffer(f: &FnDef, shadowed: bool, mutable_only: bool) -> bool {
    signature_uses_buffer(&f.params, f.return_type.as_ref(), mutable_only)
        || expr_uses_buffer(
            &f.body,
            shadowed || f.params.iter().any(|p| p.name == "buffer"),
            mutable_only,
        )
}

pub(crate) fn module_uses_buffer(module: &Module) -> bool {
    module_uses_memory(module, false)
}

pub(crate) fn module_uses_memory_capability(module: &Module) -> bool {
    module_uses_memory(module, true)
}

fn module_uses_memory(module: &Module, mutable_only: bool) -> bool {
    let shadowed = module.items.iter().any(|item| match &item.node {
        Item::Function(f) => f.name == "buffer",
        Item::Extern(ext) => ext.functions.iter().any(|f| f.node.name == "buffer"),
        Item::Const(c) => c.name == "buffer",
        _ => false,
    });
    module.items.iter().any(|item| match &item.node {
        Item::Function(f) => function_uses_buffer(f, shadowed, mutable_only),
        Item::Struct(s) => s
            .fields
            .iter()
            .any(|f| ty_uses_buffer(&f.ty.node, mutable_only)),
        Item::Enum(e) => e
            .variants
            .iter()
            .flat_map(|v| &v.fields)
            .any(|t| ty_uses_buffer(&t.node, mutable_only)),
        Item::Impl(imp) => imp
            .methods
            .iter()
            .any(|f| function_uses_buffer(&f.node, shadowed, mutable_only)),
        Item::Trait(t) => t
            .methods
            .iter()
            .any(|m| signature_uses_buffer(&m.params, m.return_type.as_ref(), mutable_only)),
        Item::Extern(ext) => ext.functions.iter().any(|f| {
            signature_uses_buffer(&f.node.params, f.node.return_type.as_ref(), mutable_only)
        }),
        Item::Const(c) => {
            c.ty.as_ref()
                .is_some_and(|t| ty_uses_buffer(&t.node, mutable_only))
                || expr_uses_buffer(&c.value, shadowed, mutable_only)
        }
        Item::Import { .. } => false,
    })
}

fn stmt_uses_buffer(stmt: &Spanned<Stmt>, shadowed: &mut bool, mutable_only: bool) -> bool {
    match &stmt.node {
        Stmt::Let {
            name, ty, value, ..
        } => {
            let found = ty
                .as_ref()
                .is_some_and(|t| ty_uses_buffer(&t.node, mutable_only))
                || expr_uses_buffer(value, *shadowed, mutable_only);
            *shadowed |= name == "buffer";
            found
        }
        Stmt::LetDestructure { fields, value, .. } => {
            let found = expr_uses_buffer(value, *shadowed, mutable_only);
            *shadowed |= fields.iter().any(|name| name == "buffer");
            found
        }
        Stmt::Expr(e) | Stmt::Defer(e) => expr_uses_buffer(e, *shadowed, mutable_only),
        Stmt::Return(e) => e
            .as_ref()
            .is_some_and(|e| expr_uses_buffer(e, *shadowed, mutable_only)),
    }
}

fn pattern_shadows_buffer(pattern: &Pattern) -> bool {
    match pattern {
        Pattern::Ident(name) | Pattern::Ok(name) | Pattern::Err(name) | Pattern::Some(name) => {
            name == "buffer"
        }
        Pattern::VariantDestructure { bindings, .. } => {
            bindings.iter().any(|name| name == "buffer")
        }
        _ => false,
    }
}

fn expr_uses_buffer(expr: &Spanned<Expr>, shadowed: bool, mutable_only: bool) -> bool {
    let walk = |e: &Spanned<Expr>| expr_uses_buffer(e, shadowed, mutable_only);
    match &expr.node {
        Expr::Cast { expr, ty } => ty_uses_buffer(&ty.node, mutable_only) || walk(expr),
        Expr::Call { callee, args } => {
            (mutable_only
                && (matches!(&callee.node, Expr::FieldAccess { field, .. } if matches!(field.as_str(), "viewMut" | "transfer"))
                    || matches!(&callee.node, Expr::Ident(name) if matches!(name.as_str(), "viewMut" | "transfer") && callee.span.start > expr.span.start)))
                || (!mutable_only
                    && !shadowed
                    && matches!(&callee.node, Expr::Ident(name) if name == "buffer"))
                || walk(callee)
                || args.iter().any(walk)
        }
        Expr::Block { stmts, tail_expr } => {
            let mut shadowed = shadowed;
            stmts
                .iter()
                .any(|stmt| stmt_uses_buffer(stmt, &mut shadowed, mutable_only))
                || tail_expr
                    .as_deref()
                    .is_some_and(|e| expr_uses_buffer(e, shadowed, mutable_only))
        }
        Expr::Closure {
            params,
            return_type,
            body,
            ..
        } => {
            signature_uses_buffer(params, return_type.as_ref(), mutable_only)
                || expr_uses_buffer(
                    body,
                    shadowed || params.iter().any(|p| p.name == "buffer"),
                    mutable_only,
                )
        }
        Expr::UnaryOp { expr, .. }
        | Expr::Await(expr)
        | Expr::Spawn(expr)
        | Expr::Try(expr)
        | Expr::OkExpr(expr)
        | Expr::ErrExpr(expr)
        | Expr::SomeExpr(expr) => walk(expr),
        Expr::Assign { value, .. }
        | Expr::CompoundAssign { value, .. }
        | Expr::ArrayPush { value, .. } => walk(value),
        Expr::FieldAccess { object, .. } | Expr::OptionalChain { object, .. } => walk(object),
        Expr::BinaryOp { left, right, .. } => walk(left) || walk(right),
        Expr::Range { start, end } => walk(start) || walk(end),
        Expr::Index { object, index } => walk(object) || walk(index),
        Expr::While { condition, body } => walk(condition) || walk(body),
        Expr::ForIn {
            var_name,
            iterable,
            body,
            ..
        } => {
            walk(iterable) || expr_uses_buffer(body, shadowed || var_name == "buffer", mutable_only)
        }
        Expr::ForClassic {
            init,
            condition,
            step,
            body,
        } => {
            let mut inner_shadowed = shadowed;
            init.as_deref()
                .is_some_and(|s| stmt_uses_buffer(s, &mut inner_shadowed, mutable_only))
                || expr_uses_buffer(condition, inner_shadowed, mutable_only)
                || step
                    .as_deref()
                    .is_some_and(|e| expr_uses_buffer(e, inner_shadowed, mutable_only))
                || expr_uses_buffer(body, inner_shadowed, mutable_only)
        }
        Expr::NullCoalesce { value, default } => walk(value) || walk(default),
        Expr::FieldAssign { object, value, .. } => walk(object) || walk(value),
        Expr::IndexAssign {
            object,
            index,
            value,
        } => walk(object) || walk(index) || walk(value),
        Expr::If {
            condition,
            then_branch,
            else_branch,
        } => walk(condition) || walk(then_branch) || else_branch.as_deref().is_some_and(walk),
        Expr::IfLet {
            pattern,
            value,
            then_branch,
            else_branch,
        } => {
            walk(value)
                || expr_uses_buffer(
                    then_branch,
                    shadowed || pattern_shadows_buffer(&pattern.node),
                    mutable_only,
                )
                || else_branch.as_deref().is_some_and(walk)
        }
        Expr::ArrayLit(items) => items.iter().any(walk),
        Expr::StructLit { fields, .. } => fields.iter().any(|(_, value)| walk(value)),
        Expr::MapLit(entries) => entries.iter().any(|(key, value)| walk(key) || walk(value)),
        Expr::Match { subject, arms } => {
            walk(subject)
                || arms.iter().any(|arm| {
                    let shadowed = shadowed || pattern_shadows_buffer(&arm.pattern.node);
                    arm.guard
                        .as_ref()
                        .is_some_and(|e| expr_uses_buffer(e, shadowed, mutable_only))
                        || expr_uses_buffer(&arm.body, shadowed, mutable_only)
                })
        }
        Expr::Interpolation(parts) => parts
            .iter()
            .any(|part| matches!(part, InterpolPart::Expr(e) if walk(e))),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(source: &str) -> Module {
        let (tokens, errors) = turbo_lexer::tokenize(source);
        assert!(errors.is_empty());
        let (module, errors) = turbo_parser::parse_with_edition(tokens, Edition::TypeScript2027);
        assert!(errors.is_empty(), "{errors:?}");
        module
    }

    #[test]
    fn transfer_revalidates_raw_and_forged_prepared_modules_without_an_entrypoint() {
        for source in [
            "function f(): void { const a = buffer(2); const b = a.transfer(); print(a.length); }",
            "function f(): void { const a = buffer(2); const b = a.transfer(); const c = a.transfer(); }",
            "function f(): void { const a = buffer(2); if (true) { const b = a.transfer(); } }",
            "function f(): Buffer<u8> { const a = buffer(2); return a.transfer(); }",
            "function f(mut a: Buffer<u8>): void { const b = a.transfer(); }",
        ] {
            let raw = module(source);
            assert!(module_uses_memory_capability(&raw));
            let error = crate::jit::compile_jit_program(&raw, &[]).err().expect("invalid transfer must be rejected");
            assert_eq!(error.code, ErrorCode::E0403, "{source}: {error:?}");
            assert!(error.message.contains("E0533"), "{source}: {error:?}");
            let (mut forged, _) = turbo_sema::prepare(&raw, true);
            forged.prepared = true;
            let error = crate::jit::compile_jit_program(&forged, &[]).err().expect("prepared flag is not an ownership proof");
            assert_eq!(error.code, ErrorCode::E0403, "{source}: {error:?}");
            assert!(error.message.contains("E0533"), "{source}: {error:?}");
        }
        let raw = module(
            "function f(): Buffer<u8> { const a = buffer(2); const b = a.transfer(); return b; }",
        );
        assert!(crate::jit::compile_jit_program(&raw, &[]).is_ok());
        let (prepared, checked) = turbo_sema::prepare(&raw, true);
        assert!(checked.errors.is_empty(), "{:?}", checked.errors);
        assert!(crate::jit::compile_jit_program(&prepared, &[]).is_ok());
    }

    #[test]
    fn mutable_capabilities_revalidate_raw_and_forged_prepared_modules() {
        for source in [
            "function main(): void { const b = buffer(2); const w = b.viewMut(); print(b.length); }",
            "function main(): void { const b = buffer(2); const w = b.viewMut(); const alias = w; alias[0] = 1 as u8; }",
            "function main(): void { const b = buffer(2); const r = b.view(); const w = b.viewMut(); w[0] = 1 as u8; }",
            "function unused(v: MutView<u8>): void {} function main(): void {}",
            "type Holder = { v: MutView<u8> }; function unused(h: Holder): void {} function main(): void {}",
        ] {
            let raw = module(source);
            assert!(module_uses_memory_capability(&raw));
            assert!(crate::jit::compile_jit_program(&raw, &[]).is_err(), "{source}");
            let (mut forged, _) = turbo_sema::prepare(&raw, true);
            forged.prepared = true;
            assert!(crate::jit::compile_jit_program(&forged, &[]).is_err(), "{source}");
        }
        // Libraries have no main requirement. Raw input is prepared once;
        // already-prepared input is checked again without a second lowering.
        let raw = module(
            "function edit(): void { const b = buffer(2); const w = b.viewMut(); w[0] = 7 as u8; }",
        );
        assert!(crate::jit::compile_jit_program(&raw, &[]).is_ok());
        let (prepared, checked) = turbo_sema::prepare(&raw, true);
        assert!(checked.errors.is_empty(), "{:?}", checked.errors);
        assert!(crate::jit::compile_jit_program(&prepared, &[]).is_ok());
    }

    #[test]
    fn raw_native_backend_rejects_view_signatures_and_nominal_storage() {
        for source in [
            "function unused(v: View<u8>): void {} function main(): void {}",
            "type Holder = { v: View<u8> }; function unused(h: Holder): void {} function main(): void {}",
        ] {
            let error = crate::jit::compile_jit_program(&module(source), &[]).err().expect("raw backend must reject View ABI");
            assert_eq!(error.code, ErrorCode::E0403);
        }
    }

    #[test]
    fn byte_buffer_wasm_gate_checks_unused_types_and_unreachable_constructors() {
        for source in [
            "function unused(bytes: MutView<u8>): void {} function main(): void {}",
            "function unused(bytes: Buffer<u8>): void { const local = buffer(1); const moved = local.transfer(); } function main(): void {}",
            "function main(): void { if (false) { const b = buffer(1); const moved = b.transfer(); } }",
            "function main(): void { if (false) { const b = buffer(1); const w = b.viewMut(); } }",
            "function unused(bytes: View<u8>): void {} function main(): void {}",
            "function unused(): View<u8> { return buffer(0).view(); } function main(): void {}",
            "function main(): void { if (false) { const b = buffer(1); const v = b.view(); } }",
            "function unused(bytes: Buffer<u8>): void {} function main(): void {}",
            "function main(): number { return 0; buffer(1); }",
            "function main(): void { if (false) { const b = buffer(1); } }",
            "function main(): void { const f = () => { const b = buffer(1); }; }",
        ] {
            let module = module(source);
            assert!(module_uses_buffer(&module), "{source}");
            let err = crate::wasm_codegen::generate_c(&module).unwrap_err();
            assert_eq!(err.code, ErrorCode::E0403);
            assert!(err.message.contains("Buffer"));
        }
    }

    #[test]
    fn byte_buffer_wasm_gate_respects_user_functions_and_lexical_shadowing() {
        for source in [
            "function buffer(): number { return 7; } function main(): void { print(buffer()); }",
            "function main(): void { const buffer = () => 8; print(buffer()); }",
        ] {
            assert!(!module_uses_buffer(&module(source)), "{source}");
        }
        let source = "function main(): void { { const buffer = () => 8; print(buffer()); } const bytes = buffer(1); }";
        assert!(module_uses_buffer(&module(source)));
    }
}
