//! Statement compilation.
//!
//! Contains `compile_stmt()` which handles `Let`, `Expr`, `Return`,
//! `Defer`, and `LetDestructure` statement variants.

use super::*;
use crate::expr::release_buffer_scopes_from;

// ── Statement compilation ───────────────────────────────────────────

/// Whether `e` is a bare, zero-argument `hashmap()` call — the constructor
/// that a `HashMap<K, V>` annotation turns into a typed map.
fn is_bare_hashmap_call(e: &Expr) -> bool {
    if let Expr::Call { callee, args } = e {
        args.is_empty() && matches!(&callee.node, Expr::Ident(n) if n == "hashmap")
    } else {
        false
    }
}

fn borrowed_root_var_for_return<M: Module>(
    cx: &Ctx<'_, M>,
    expr: &Spanned<Expr>,
) -> Option<Variable> {
    match &expr.node {
        Expr::Ident(name) => cx.vars.get(name).map(|(var, _, _)| *var),
        Expr::FieldAccess { object, .. } => borrowed_root_var_for_return(cx, object),
        Expr::Index { object, .. } => borrowed_root_var_for_return(cx, object),
        Expr::Cast { expr, .. } => borrowed_root_var_for_return(cx, expr),
        _ => None,
    }
}

pub(crate) fn return_expr_needs_retain<M: Module>(
    cx: &Ctx<'_, M>,
    expr: &Spanned<Expr>,
    tty: &TurboTy,
) -> bool {
    is_rc_managed_type(cx, tty)
        && borrowed_root_var_for_return(cx, expr).is_some_and(|var| {
            cx.borrowed_param_vars.contains(&var)
                || cx
                    .array_iterations
                    .iter()
                    .any(|iteration| iteration.element == var)
        })
}

pub(crate) fn compile_stmt<M: Module>(
    cx: &mut Ctx<'_, M>,
    stmt: &Spanned<Stmt>,
) -> Result<(), CodegenError> {
    match &stmt.node {
        Stmt::Let {
            name, value, ty, ..
        } => {
            // Clear any stale concrete fields from a previous struct lit
            cx.last_struct_lit_concrete_fields = None;
            // A `hashmap()` bound to a `HashMap<K, V>` annotation constructs a
            // typed, descriptor-carrying map instead of the legacy str→str
            // handle, so its key hashing and rc value retain/release are set up.
            let typed_map_ctor = ty.as_ref().and_then(|t| {
                match turbo_ty_from_type_expr(&t.node, cx.enum_variants) {
                    TurboTy::HashMap(k, v) if is_bare_hashmap_call(&value.node) => Some((k, v)),
                    _ => None,
                }
            });
            let transfer = match &value.node {
                Expr::Call { callee, args } if args.is_empty() => match &callee.node {
                    Expr::FieldAccess { object, field } if field == "transfer" => {
                        match &object.node {
                            Expr::Ident(source) => cx
                                .vars
                                .get(source)
                                .and_then(|(var, _, ty)| (*ty == TurboTy::Buffer).then_some(*var)),
                            _ => None,
                        }
                    }
                    _ => None,
                },
                _ => None,
            };
            // This is a checked declaration-only handoff, not an ordinary call.
            // Capture the old Variable before a same-name declaration shadows it.
            let result = if let Some(source) = transfer {
                if !cx.moved_buffer_vars.insert(source.index()) {
                    return Err(CodegenError {
                        code: ErrorCode::E0533,
                        message: "Buffer binding is unavailable after transfer".into(),
                    });
                }
                Some((cx.builder.use_var(source), TurboTy::Buffer))
            } else {
                match typed_map_ctor {
                    Some((k, v)) => crate::builtins::compile_typed_hashmap_ctor(cx, &k, &v)?,
                    None => compile_expr(cx, value)?,
                }
            };
            let field_overrides = lower_generic_struct_field_overrides(cx, value);
            let (cl_ty, turbo_ty, val) = if let Some((v, tty)) = result {
                // If there's a type annotation, check if we need to coerce (e.g., int -> u8)
                if let Some(ty_ann) = ty {
                    let target_tty = turbo_ty_from_type_expr(&ty_ann.node, cx.enum_variants);
                    let (coerced_val, coerced_tty) = coerce_value(cx, v, &tty, &target_tty);
                    let coerced_cl = cx.builder.func.dfg.value_type(coerced_val);
                    (coerced_cl, coerced_tty, Some(coerced_val))
                } else {
                    (cx.builder.func.dfg.value_type(v), tty, Some(v))
                }
            } else {
                (types::I64, TurboTy::Unit, None)
            };
            // COW: retain when the RHS aliases an existing heap allocation so
            // the shared object's refcount reflects both bindings (which is
            // what triggers copy-on-write on a later mutation):
            //   - any heap value bound from another variable (`let b = a`)
            //   - a struct or inner array copied out of an array element
            //     (`let s = arr[0]` / `let row = grid[0]`): the outer array
            //     keeps its reference to that element, so the new binding must
            //     be counted too — otherwise a later `s.x = ..` / `row[0] = ..`
            //     sees refcount 1, mutates in place, and silently aliases the
            //     array element (structs: BL-10; nested arrays: BL-27 Part A).
            //     Strings follow the same rule now that they are ARC-managed.
            //     Gated to refcounted element types so scalar indexing (e.g.
            //     `let x = ints[0]`) is left byte-for-byte unchanged.
            let rhs_retains =
                expr_result_borrows_existing_rc(cx, value) && is_rc_managed_type(cx, &turbo_ty);
            if rhs_retains {
                if let Some(v) = val {
                    retain_if_needed(cx, v, &turbo_ty);
                }
            }
            let var = Variable::new(cx.next_var);
            cx.next_var += 1;
            cx.builder.declare_var(var, cl_ty);
            if let Some(v) = val {
                cx.builder.def_var(var, v);
                if let Some(origin) = generic_origin_for_value(cx, v) {
                    cx.generic_var_origins.insert(name.clone(), origin);
                } else {
                    cx.generic_var_origins.remove(name);
                }
            }
            if turbo_ty == TurboTy::Buffer {
                if let Some(scope) = cx.buffer_scopes.last_mut() {
                    scope.push(var);
                }
            }
            cx.vars.insert(name.clone(), (var, cl_ty, turbo_ty));
            if let Some(field_overrides) = field_overrides {
                cx.generic_struct_field_overrides
                    .insert(name.clone(), field_overrides);
            } else {
                cx.generic_struct_field_overrides.remove(name);
            }
            Ok(())
        }
        Stmt::Expr(e) => {
            // COW builtin auto-reassign is handled in the parser now
            // (rewrites `push(items, 4)` → `items = push(items, 4)`)
            if let Some((value, tty)) = compile_expr(cx, e)? {
                release_expr_temp_if_needed(cx, value, &tty, e);
            }
            Ok(())
        }
        Stmt::Return(value) => {
            if let Some(val_expr) = value {
                let result = compile_expr(cx, val_expr)?;
                if let Some((v, tty)) = result {
                    if matches!(tty, TurboTy::View | TurboTy::MutView) {
                        return Err(CodegenError {
                            code: ErrorCode::E0403,
                            message: "View cannot be returned across a function ABI".into(),
                        });
                    }
                    if (tty == TurboTy::Buffer
                        && !expr_produces_owned_rc_temp_or_fn_value(cx, val_expr))
                        || return_expr_needs_retain(cx, val_expr, &tty)
                    {
                        retain_if_needed(cx, v, &tty);
                    }
                    retain_generic_return_if_needed(cx, v);
                    release_buffer_scopes_from(cx, 0);
                    release_array_iterations_for_return(cx);
                    release_mutable_param_vars(cx);
                    cx.builder.ins().return_(&[v]);
                } else {
                    release_buffer_scopes_from(cx, 0);
                    release_array_iterations_for_return(cx);
                    release_mutable_param_vars(cx);
                    cx.builder.ins().return_(&[]);
                }
            } else {
                release_buffer_scopes_from(cx, 0);
                release_array_iterations_for_return(cx);
                release_mutable_param_vars(cx);
                cx.builder.ins().return_(&[]);
            }
            let new_block = cx.builder.create_block();
            cx.builder.switch_to_block(new_block);
            cx.builder.seal_block(new_block);
            Ok(())
        }
        Stmt::Defer(_) => {
            // Defer statements are handled at the block level (compile_expr for Block)
            // — they are collected and emitted in reverse order at the end of the block.
            Ok(())
        }
        Stmt::LetDestructure { fields, value, .. } => {
            cx.last_struct_lit_concrete_fields = None;

            // Compile the value expression (should produce a struct pointer)
            let (struct_ptr, struct_tty) =
                compile_expr(cx, value)?.ok_or_else(|| CodegenError {
                    code: ErrorCode::E0400,
                    message: "destructured value produced no result".to_string(),
                })?;

            let struct_name = match &struct_tty {
                TurboTy::Struct(name) => name.clone(),
                _ => {
                    return Err(CodegenError {
                        code: ErrorCode::E0400,
                        message: "cannot destructure non-struct type".to_string(),
                    })
                }
            };

            let struct_layout = cx
                .struct_fields
                .get(&struct_name)
                .ok_or_else(|| CodegenError {
                    code: ErrorCode::E0400,
                    message: format!("undefined struct: {struct_name}"),
                })?
                .clone();

            let concrete_fields = lower_generic_struct_field_overrides(cx, value);

            for field_name in fields {
                let field_index = struct_layout
                    .iter()
                    .position(|(n, _)| n == field_name)
                    .ok_or_else(|| CodegenError {
                        code: ErrorCode::E0400,
                        message: format!("struct `{struct_name}` has no field `{field_name}`"),
                    })?;

                let mut field_tty = struct_layout[field_index].1.clone();
                if let Expr::Ident(var_name) = &value.node {
                    if let Some(overrides) = cx.generic_struct_field_overrides.get(var_name) {
                        if let Some((_, concrete_tty)) =
                            overrides.iter().find(|(n, _)| n == field_name)
                        {
                            field_tty = concrete_tty.clone();
                        }
                    }
                } else if let Some(overrides) = concrete_fields.as_ref() {
                    if let Some((_, concrete_tty)) = overrides.iter().find(|(n, _)| n == field_name)
                    {
                        field_tty = concrete_tty.clone();
                    }
                }

                let offset = (field_index * 8) as i32;

                let (val, field_tty) = load_struct_field_slot(cx, struct_ptr, offset, &field_tty);
                let cl_ty = cx.builder.func.dfg.value_type(val);
                if is_rc_managed_type(cx, &field_tty) {
                    retain_if_needed(cx, val, &field_tty);
                }

                let var = Variable::new(cx.next_var);
                cx.next_var += 1;
                cx.builder.declare_var(var, cl_ty);
                cx.builder.def_var(var, val);
                cx.vars.insert(field_name.clone(), (var, cl_ty, field_tty));
            }
            if expr_produces_owned_rc_temp(cx, value) {
                if let Some(concrete_fields) = concrete_fields.as_ref() {
                    release_struct_with_concrete_fields(
                        cx,
                        struct_ptr,
                        &struct_layout,
                        concrete_fields,
                    )?;
                } else {
                    release_expr_temp_if_needed(cx, struct_ptr, &struct_tty, value);
                }
            }
            Ok(())
        }
    }
}
