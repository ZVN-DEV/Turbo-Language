//! Control-flow lowering: if, while, for, match, and optional chaining.

use cranelift::codegen::ir::{StackSlotData, StackSlotKind};
use cranelift::prelude::*;
use cranelift_module::Module;
use std::collections::HashMap;
use turbo_ast::*;

use crate::turbo_types::{CodegenError, MaybeTyped, TurboTy};
use crate::{
    adapt_value, coerce_value, compile_expr, compile_stmt, expr_produces_owned_rc_temp,
    generic_origin_for_value, generic_return_retain_flag_for_value, is_rc_managed_type,
    mark_generic_value_origin, mark_generic_value_origin_with_retain_flag, release_if_needed,
    retain_if_needed, turbo_ty_to_cl_type, value_from_slot, Ctx,
};

#[derive(Clone)]
pub(crate) struct OwnedIteration {
    source: Value,
    source_ty: TurboTy,
    element: Variable,
    element_ty: TurboTy,
    loop_depth: usize,
}

/// Break/continue release the element of the innermost loop they exit.
pub(crate) fn release_iteration_element_for_loop_exit<M: Module>(cx: &mut Ctx<'_, M>) {
    let depth = cx.loop_stack.len();
    let elements: Vec<_> = cx
        .owned_iterations
        .iter()
        .filter(|iteration| iteration.loop_depth == depth)
        .map(|iteration| (iteration.element, iteration.element_ty.clone()))
        .collect();
    for (var, ty) in elements {
        let value = cx.builder.use_var(var);
        release_if_needed(cx, value, &ty);
    }
}

/// Returns unwind every active iteration, from the innermost owner outward.
pub(crate) fn release_owned_iterations_for_return<M: Module>(cx: &mut Ctx<'_, M>) {
    for iteration in cx.owned_iterations.clone().into_iter().rev() {
        let element = cx.builder.use_var(iteration.element);
        release_if_needed(cx, element, &iteration.element_ty);
        release_if_needed(cx, iteration.source, &iteration.source_ty);
    }
}

fn extract_single_assign(branch: &Spanned<Expr>) -> Option<(&str, &Spanned<Expr>)> {
    match &branch.node {
        Expr::Block { stmts, tail_expr } if stmts.len() == 1 && tail_expr.is_none() => {
            if let Stmt::Expr(ref inner) = stmts[0].node {
                if let Expr::Assign { target, value } = &inner.node {
                    return Some((target.as_str(), value));
                }
            }
            None
        }
        Expr::Assign { target, value } => Some((target.as_str(), value)),
        _ => None,
    }
}

fn is_pure_expr(expr: &Expr) -> bool {
    match expr {
        Expr::IntLit(_) | Expr::FloatLit(_) | Expr::BoolLit(_) | Expr::Ident(_) => true,
        Expr::BinaryOp { left, op, right } => {
            // Division/modulo by a non-literal (or literal zero) can trap, so
            // it isn't pure.
            if matches!(op, BinOp::Div | BinOp::Mod)
                && !matches!(right.node, Expr::IntLit(n) if n != 0)
            {
                return false;
            }
            is_pure_expr(&left.node) && is_pure_expr(&right.node)
        }
        Expr::UnaryOp { expr, .. } => is_pure_expr(&expr.node),
        _ => false,
    }
}

struct MatchResultState {
    has_result: bool,
    origin_seen: bool,
    origin: Option<String>,
    turbo_ty: TurboTy,
}

pub(crate) fn compile_if<M: Module>(
    cx: &mut Ctx<'_, M>,
    condition: &Spanned<Expr>,
    then_branch: &Spanned<Expr>,
    else_branch: Option<&Spanned<Expr>>,
) -> Result<MaybeTyped, CodegenError> {
    // Select optimization: if cond { x = a } else { x = b }
    // → compute both a and b, then x = select(cond, a, b)
    if let Some(else_br) = else_branch {
        if let (Some((then_target, then_val)), Some((else_target, else_val))) = (
            extract_single_assign(then_branch),
            extract_single_assign(else_br),
        ) {
            if then_target == else_target
                && is_pure_expr(&then_val.node)
                && is_pure_expr(&else_val.node)
            {
                // Managed assignments must retain the selected value and drop
                // the previous owner through normal assignment lowering.
                if let Some((var, _, target_ty)) = cx
                    .vars
                    .get(then_target)
                    .filter(|(_, _, ty)| !is_rc_managed_type(cx, ty))
                {
                    let var = *var;
                    let target_ty = target_ty.clone();
                    let (then_v, then_ty) =
                        compile_expr(cx, then_val)?.ok_or_else(|| CodegenError {
                            code: ErrorCode::E0400,
                            message:
                                "compile_if: `then_val` produced no value during code generation"
                                    .to_string(),
                        })?;
                    let (else_v, else_ty) =
                        compile_expr(cx, else_val)?.ok_or_else(|| CodegenError {
                            code: ErrorCode::E0400,
                            message:
                                "compile_if: `else_val` produced no value during code generation"
                                    .to_string(),
                        })?;
                    let (cond, _) = compile_expr(cx, condition)?.ok_or_else(|| CodegenError {
                        code: ErrorCode::E0400,
                        message: "compile_if: `condition` produced no value during code generation"
                            .to_string(),
                    })?;
                    let cond_bool = cx.to_bool(cond);
                    let (then_v, _) = coerce_value(cx, then_v, &then_ty, &target_ty);
                    let (else_v, _) = coerce_value(cx, else_v, &else_ty, &target_ty);
                    let result = cx.builder.ins().select(cond_bool, then_v, else_v);
                    cx.builder.def_var(var, result);
                    return Ok(None);
                }
            }
        }
    }

    let (cond, _) = compile_expr(cx, condition)?.ok_or_else(|| CodegenError {
        code: ErrorCode::E0400,
        message: "compile_if: `condition` produced no value during code generation".to_string(),
    })?;
    let cond_bool = cx.to_bool(cond);

    let then_block = cx.builder.create_block();
    let else_block = cx.builder.create_block();
    let merge_block = cx.builder.create_block();

    cx.builder
        .ins()
        .brif(cond_bool, then_block, &[], else_block, &[]);

    // An `if` yields a value only when it has an `else` and both arms produce
    // one (checked below). Without an `else` it is a statement, so the
    // then-branch's value must be discarded — passing it into the merge block
    // (which then has zero params) produces malformed SSA that crashes
    // Cranelift's remove_constant_phis pass. This bit gates the then-jump's
    // argument so its count always matches the merge block's param count.
    let can_yield_value = else_branch.is_some();
    let thread_generic_retain_flag = can_yield_value && cx.return_type_param.is_some();
    let mut merge_value_param_appended = false;

    // Then
    cx.builder.switch_to_block(then_block);
    cx.builder.seal_block(then_block);
    let then_result = compile_expr(cx, then_branch)?;
    let then_needs_jump = !cx.builder.is_unreachable();
    if then_needs_jump {
        match then_result.as_ref() {
            Some((v, _)) if can_yield_value => {
                let v = *v;
                let ty = cx.builder.func.dfg.value_type(v);
                cx.builder.append_block_param(merge_block, ty);
                if thread_generic_retain_flag {
                    cx.builder.append_block_param(merge_block, types::I8);
                    let retain_flag = generic_return_retain_flag_for_value(cx, v);
                    cx.builder.ins().jump(merge_block, &[v, retain_flag]);
                } else {
                    cx.builder.ins().jump(merge_block, &[v]);
                }
                merge_value_param_appended = true;
            }
            _ => {
                cx.builder.ins().jump(merge_block, &[]);
            }
        };
    }

    // Else
    cx.builder.switch_to_block(else_block);
    cx.builder.seal_block(else_block);
    let else_result = if let Some(else_expr) = else_branch {
        compile_expr(cx, else_expr)?
    } else {
        None
    };
    let else_needs_jump = !cx.builder.is_unreachable();
    if else_needs_jump {
        if let Some((v, _)) = else_result.as_ref() {
            let v = *v;
            if !merge_value_param_appended {
                let ty = cx.builder.func.dfg.value_type(v);
                cx.builder.append_block_param(merge_block, ty);
                if thread_generic_retain_flag {
                    cx.builder.append_block_param(merge_block, types::I8);
                }
            }
            if thread_generic_retain_flag {
                let retain_flag = generic_return_retain_flag_for_value(cx, v);
                cx.builder.ins().jump(merge_block, &[v, retain_flag]);
            } else {
                cx.builder.ins().jump(merge_block, &[v]);
            }
        } else {
            cx.builder.ins().jump(merge_block, &[]);
        }
    }

    // Merge
    cx.builder.switch_to_block(merge_block);

    // A branch contributes a value-carrying edge to the merge block iff it is
    // reachable (`*_needs_jump`), the `if` can yield a value (`can_yield_value`),
    // and the branch actually produced one. The merge block needs exactly one
    // param iff at least one such edge exists. Crucially we must NOT require
    // *both* arms to yield: when one arm diverges (`exit`/`panic`/`return`) it
    // emits no jump, so the surviving arm alone defines the value and the merge
    // block has a single value-carrying predecessor. Requiring both-`Some` here
    // appended zero params while the live arm still jumped with an argument —
    // malformed SSA that crashed Cranelift's remove_constant_phis pass.
    let then_edge = then_needs_jump && can_yield_value;
    let else_edge = else_needs_jump && can_yield_value;
    let then_yielded = then_edge && then_result.is_some();
    let else_yielded = else_edge && else_result.is_some();

    if then_yielded || else_yielded {
        let then_origin = then_result
            .as_ref()
            .and_then(|(value, _)| generic_origin_for_value(cx, *value));
        let else_origin = else_result
            .as_ref()
            .and_then(|(value, _)| generic_origin_for_value(cx, *value));
        let tty = match (&then_result, &else_result) {
            (Some((_, t)), _) if then_yielded => t.clone(),
            (_, Some((_, t))) => t.clone(),
            _ => unreachable!("then_yielded || else_yielded guarantees one Some"),
        };
        let param = cx.builder.block_params(merge_block)[0];
        let merged_origin = match (then_yielded, else_yielded, then_origin, else_origin) {
            (true, false, Some(origin), _) => Some(origin),
            (false, true, _, Some(origin)) => Some(origin),
            (true, true, Some(then_origin), Some(else_origin)) if then_origin == else_origin => {
                Some(then_origin)
            }
            _ => None,
        };
        if let Some(origin) = merged_origin {
            if thread_generic_retain_flag {
                let retain_flag = cx.builder.block_params(merge_block)[1];
                mark_generic_value_origin_with_retain_flag(cx, param, origin, retain_flag);
            } else {
                mark_generic_value_origin(cx, param, origin);
            }
        }
        cx.builder.seal_block(merge_block);
        Ok(Some((param, tty)))
    } else {
        cx.builder.seal_block(merge_block);
        Ok(None)
    }
}

// ── If-let pattern matching ────────────────────────────────────────

pub(crate) fn compile_if_let<M: Module>(
    cx: &mut Ctx<'_, M>,
    pattern: &Spanned<Pattern>,
    value: &Spanned<Expr>,
    then_branch: &Spanned<Expr>,
    else_branch: Option<&Spanned<Expr>>,
) -> Result<MaybeTyped, CodegenError> {
    // Compile the value expression
    let (val, val_tty) = compile_expr(cx, value)?.ok_or_else(|| CodegenError {
        code: ErrorCode::E0400,
        message: "compile_if_let: `value` produced no value during code generation".to_string(),
    })?;

    // Determine the tag check based on the pattern
    let matches_cond = match &pattern.node {
        Pattern::Some(_) => {
            let tag_fid = cx.rt_fns["rt_option_tag"];
            let tag_fref = cx.module.declare_func_in_func(tag_fid, cx.builder.func);
            let tag_call = cx.builder.ins().call(tag_fref, &[val]);
            let tag = cx.builder.inst_results(tag_call)[0];
            let one = cx.builder.ins().iconst(types::I64, 1);
            cx.builder.ins().icmp(IntCC::Equal, tag, one)
        }
        Pattern::None => {
            let tag_fid = cx.rt_fns["rt_option_tag"];
            let tag_fref = cx.module.declare_func_in_func(tag_fid, cx.builder.func);
            let tag_call = cx.builder.ins().call(tag_fref, &[val]);
            let tag = cx.builder.inst_results(tag_call)[0];
            let zero = cx.builder.ins().iconst(types::I64, 0);
            cx.builder.ins().icmp(IntCC::Equal, tag, zero)
        }
        Pattern::Ok(_) => {
            let tag_fid = cx.rt_fns["rt_result_tag"];
            let tag_fref = cx.module.declare_func_in_func(tag_fid, cx.builder.func);
            let tag_call = cx.builder.ins().call(tag_fref, &[val]);
            let tag = cx.builder.inst_results(tag_call)[0];
            let zero = cx.builder.ins().iconst(types::I64, 0);
            cx.builder.ins().icmp(IntCC::Equal, tag, zero)
        }
        Pattern::Err(_) => {
            let tag_fid = cx.rt_fns["rt_result_tag"];
            let tag_fref = cx.module.declare_func_in_func(tag_fid, cx.builder.func);
            let tag_call = cx.builder.ins().call(tag_fref, &[val]);
            let tag = cx.builder.inst_results(tag_call)[0];
            let one = cx.builder.ins().iconst(types::I64, 1);
            cx.builder.ins().icmp(IntCC::Equal, tag, one)
        }
        _ => {
            return Err(CodegenError {
                code: ErrorCode::E0400,
                message: "unsupported pattern in `if let`".to_string(),
            });
        }
    };

    let then_block = cx.builder.create_block();
    let else_block = cx.builder.create_block();
    let merge_block = cx.builder.create_block();

    cx.builder
        .ins()
        .brif(matches_cond, then_block, &[], else_block, &[]);

    // Then block: bind the pattern variable and compile the then branch
    cx.builder.switch_to_block(then_block);
    cx.builder.seal_block(then_block);

    let saved_vars = cx.vars.clone();

    // Bind the extracted value to the pattern variable
    match &pattern.node {
        Pattern::Some(binding) => {
            let val_fid = cx.rt_fns["rt_option_value"];
            let val_fref = cx.module.declare_func_in_func(val_fid, cx.builder.func);
            let val_call = cx.builder.ins().call(val_fref, &[val]);
            let raw_val = cx.builder.inst_results(val_call)[0];

            let turbo_ty = match &val_tty {
                TurboTy::Optional(inner_tty) => *inner_tty.clone(),
                _ => TurboTy::Int,
            };

            let bind_val = value_from_slot(cx, raw_val, &turbo_ty);
            let cl_ty = cx.builder.func.dfg.value_type(bind_val);

            let var = Variable::new(cx.next_var);
            cx.next_var += 1;
            cx.builder.declare_var(var, cl_ty);
            cx.builder.def_var(var, bind_val);
            cx.vars.insert(binding.clone(), (var, cl_ty, turbo_ty));
        }
        Pattern::Ok(binding) | Pattern::Err(binding) => {
            let val_fid = cx.rt_fns["rt_result_value"];
            let val_fref = cx.module.declare_func_in_func(val_fid, cx.builder.func);
            let val_call = cx.builder.ins().call(val_fref, &[val]);
            let raw_val = cx.builder.inst_results(val_call)[0];

            let turbo_ty = match &val_tty {
                TurboTy::Result(ok_tty, err_tty) => {
                    if matches!(&pattern.node, Pattern::Ok(_)) {
                        *ok_tty.clone()
                    } else {
                        *err_tty.clone()
                    }
                }
                _ => TurboTy::Int,
            };

            let bind_val = value_from_slot(cx, raw_val, &turbo_ty);
            let cl_ty = cx.builder.func.dfg.value_type(bind_val);

            let var = Variable::new(cx.next_var);
            cx.next_var += 1;
            cx.builder.declare_var(var, cl_ty);
            cx.builder.def_var(var, bind_val);
            cx.vars.insert(binding.clone(), (var, cl_ty, turbo_ty));
        }
        Pattern::None => {
            // No binding for none pattern
        }
        _ => {}
    }

    let then_result = compile_expr(cx, then_branch)?;
    let then_needs_jump = !cx.builder.is_unreachable();
    if then_needs_jump {
        if let Some((v, _)) = then_result {
            cx.builder.ins().jump(merge_block, &[v]);
        } else {
            cx.builder.ins().jump(merge_block, &[]);
        }
    }

    // Restore variables
    cx.vars = saved_vars;

    // Else block
    cx.builder.switch_to_block(else_block);
    cx.builder.seal_block(else_block);
    let else_result = if let Some(else_expr) = else_branch {
        compile_expr(cx, else_expr)?
    } else {
        None
    };
    let else_needs_jump = !cx.builder.is_unreachable();
    if else_needs_jump {
        if let Some((v, _)) = else_result {
            cx.builder.ins().jump(merge_block, &[v]);
        } else {
            cx.builder.ins().jump(merge_block, &[]);
        }
    }

    // Merge block. As in `compile_if`, append the param iff at least one
    // reachable arm yields a value — requiring both-`Some` would emit zero
    // params while a live arm jumps with an argument when the other arm
    // diverges (`exit`/`panic`/`return`), crashing remove_constant_phis.
    cx.builder.switch_to_block(merge_block);
    cx.builder.seal_block(merge_block);

    let then_yielded = then_needs_jump && then_result.is_some();
    let else_yielded = else_needs_jump && else_result.is_some();

    if then_yielded || else_yielded {
        let (val_for_ty, tty) = match (&then_result, &else_result) {
            (Some((v, t)), _) if then_yielded => (*v, t.clone()),
            (_, Some((v, t))) => (*v, t.clone()),
            _ => unreachable!("then_yielded || else_yielded guarantees one Some"),
        };
        let ty = cx.builder.func.dfg.value_type(val_for_ty);
        cx.builder.append_block_param(merge_block, ty);
        let param = cx.builder.block_params(merge_block)[0];
        Ok(Some((param, tty)))
    } else {
        Ok(None)
    }
}

// ── String operations ───────────────────────────────────────────────

pub(crate) fn compile_while<M: Module>(
    cx: &mut Ctx<'_, M>,
    condition: &Spanned<Expr>,
    body: &Spanned<Expr>,
) -> Result<MaybeTyped, CodegenError> {
    let header_block = cx.builder.create_block();
    let body_block = cx.builder.create_block();
    let exit_block = cx.builder.create_block();

    cx.builder.ins().jump(header_block, &[]);

    // Header: evaluate condition
    cx.builder.switch_to_block(header_block);
    let (cond, _) = compile_expr(cx, condition)?.ok_or_else(|| CodegenError {
        code: ErrorCode::E0400,
        message: "compile_while: `condition` produced no value during code generation".to_string(),
    })?;
    let cond_bool = cx.to_bool(cond);

    cx.builder
        .ins()
        .brif(cond_bool, body_block, &[], exit_block, &[]);

    // Body
    cx.builder.switch_to_block(body_block);
    cx.builder.seal_block(body_block);
    cx.loop_stack.push((header_block, exit_block));
    cx.local_loop_depths.push(cx.local_scopes.len());
    compile_expr(cx, body)?;
    cx.loop_stack.pop();
    cx.local_loop_depths.pop();

    if !cx.builder.is_unreachable() {
        cx.builder.ins().jump(header_block, &[]);
    }

    cx.builder.seal_block(header_block);

    cx.builder.switch_to_block(exit_block);
    cx.builder.seal_block(exit_block);

    Ok(None)
}

pub(crate) fn compile_for_classic<M: Module>(
    cx: &mut Ctx<'_, M>,
    init: Option<&Spanned<Stmt>>,
    condition: &Spanned<Expr>,
    step: Option<&Spanned<Expr>>,
    body: &Spanned<Expr>,
) -> Result<MaybeTyped, CodegenError> {
    let saved_vars = cx.vars.clone();
    cx.local_scopes.push(Vec::new());
    let saved_generic_var_origins = cx.generic_var_origins.clone();
    let saved_generic_struct_field_overrides = cx.generic_struct_field_overrides.clone();

    if let Some(init) = init {
        compile_stmt(cx, init)?;
    }

    let header_block = cx.builder.create_block();
    let body_block = cx.builder.create_block();
    let step_block = cx.builder.create_block();
    let exit_block = cx.builder.create_block();

    cx.builder.ins().jump(header_block, &[]);

    cx.builder.switch_to_block(header_block);
    let (cond, _) = compile_expr(cx, condition)?.ok_or_else(|| CodegenError {
        code: ErrorCode::E0400,
        message: "compile_for_classic: `condition` produced no value during code generation"
            .to_string(),
    })?;
    let cond_bool = cx.to_bool(cond);
    cx.builder
        .ins()
        .brif(cond_bool, body_block, &[], exit_block, &[]);

    cx.builder.switch_to_block(body_block);
    cx.builder.seal_block(body_block);
    cx.loop_stack.push((step_block, exit_block));
    cx.local_loop_depths.push(cx.local_scopes.len());
    compile_expr(cx, body)?;
    cx.loop_stack.pop();
    cx.local_loop_depths.pop();

    if !cx.builder.is_unreachable() {
        cx.builder.ins().jump(step_block, &[]);
    }

    cx.builder.switch_to_block(step_block);
    if let Some(step) = step {
        compile_expr(cx, step)?;
    }
    if !cx.builder.is_unreachable() {
        cx.builder.ins().jump(header_block, &[]);
    }

    cx.builder.seal_block(step_block);
    cx.builder.seal_block(header_block);

    cx.builder.switch_to_block(exit_block);
    cx.builder.seal_block(exit_block);

    crate::expr::release_local_scopes_from(cx, cx.local_scopes.len() - 1);
    cx.local_scopes.pop();
    cx.vars = saved_vars;
    cx.generic_var_origins = saved_generic_var_origins;
    cx.generic_struct_field_overrides = saved_generic_struct_field_overrides;

    Ok(None)
}

// ── For-in loop ─────────────────────────────────────────────────────

pub(crate) fn compile_for_in<M: Module>(
    cx: &mut Ctx<'_, M>,
    var_name: &str,
    iterable: &Spanned<Expr>,
    body: &Spanned<Expr>,
) -> Result<MaybeTyped, CodegenError> {
    match &iterable.node {
        Expr::Range { start, end } => compile_for_in_range(cx, var_name, start, end, body),
        _ => compile_for_in_sequence(cx, var_name, iterable, body),
    }
}

pub(crate) fn compile_for_in_range<M: Module>(
    cx: &mut Ctx<'_, M>,
    var_name: &str,
    start: &Spanned<Expr>,
    end: &Spanned<Expr>,
    body: &Spanned<Expr>,
) -> Result<MaybeTyped, CodegenError> {
    let (range_start, start_ty) = compile_expr(cx, start)?.ok_or_else(|| CodegenError {
        code: ErrorCode::E0400,
        message: "compile_for_in_range: `start` produced no value during code generation"
            .to_string(),
    })?;
    let (range_end, end_ty) = compile_expr(cx, end)?.ok_or_else(|| CodegenError {
        code: ErrorCode::E0400,
        message: "compile_for_in_range: `end` produced no value during code generation".to_string(),
    })?;

    // Sema permits mixed-width endpoints and gives the visible loop binding
    // type int. A signed endpoint and a full-width unsigned endpoint need a
    // wider induction variable to represent both mathematical bounds.
    let mixed_u64 = (start_ty == TurboTy::U64 && !end_ty.is_unsigned())
        || (end_ty == TurboTy::U64 && !start_ty.is_unsigned());
    let count_ty = if mixed_u64 { types::I128 } else { types::I64 };
    let cc = if start_ty.is_unsigned() && end_ty.is_unsigned() {
        IntCC::UnsignedLessThan
    } else {
        IntCC::SignedLessThan
    };
    let range_start = adapt_value(cx, range_start, &start_ty, count_ty);
    let range_end = adapt_value(cx, range_end, &end_ty, count_ty);
    let counter = cx.fresh_var(count_ty, TurboTy::Int);
    cx.builder.def_var(counter, range_start);

    // Create blocks: header, body, continue (increment), exit
    let header_block = cx.builder.create_block();
    let body_block = cx.builder.create_block();
    let continue_block = cx.builder.create_block();
    let exit_block = cx.builder.create_block();

    cx.builder.ins().jump(header_block, &[]);

    // Header: check i < end
    // Do NOT seal header yet -- it has predecessors (entry + continue back edge + possible continue jumps)
    cx.builder.switch_to_block(header_block);

    let current_i = cx.builder.use_var(counter);
    let cond = cx.builder.ins().icmp(cc, current_i, range_end);
    cx.builder
        .ins()
        .brif(cond, body_block, &[], exit_block, &[]);

    // Body
    cx.builder.switch_to_block(body_block);
    cx.builder.seal_block(body_block);

    let var = cx.fresh_var(types::I64, TurboTy::Int);
    let visible = adapt_value(cx, current_i, &TurboTy::Int, types::I64);
    cx.builder.def_var(var, visible);
    let previous = cx
        .vars
        .insert(var_name.to_owned(), (var, types::I64, TurboTy::Int));

    cx.loop_stack.push((continue_block, exit_block));
    cx.local_loop_depths.push(cx.local_scopes.len());
    compile_expr(cx, body)?;
    cx.loop_stack.pop();
    cx.local_loop_depths.pop();
    if let Some(previous) = previous {
        cx.vars.insert(var_name.to_owned(), previous);
    } else {
        cx.vars.remove(var_name);
    }

    // Fall through to continue block
    if !cx.builder.is_unreachable() {
        cx.builder.ins().jump(continue_block, &[]);
    }

    // Continue block: increment i = i + 1, then jump to header
    cx.builder.switch_to_block(continue_block);
    // Don't seal continue_block yet -- it can have predecessors from body fallthrough + continue jumps
    let current_i = cx.builder.use_var(counter);
    let next_i = cx.builder.ins().iadd_imm(current_i, 1);
    cx.builder.def_var(counter, next_i);
    cx.builder.ins().jump(header_block, &[]);

    // NOW seal the header and continue block (all predecessors are known)
    cx.builder.seal_block(continue_block);
    cx.builder.seal_block(header_block);

    // Exit
    cx.builder.switch_to_block(exit_block);
    cx.builder.seal_block(exit_block);

    Ok(None)
}

fn compile_for_in_sequence<M: Module>(
    cx: &mut Ctx<'_, M>,
    var_name: &str,
    iterable: &Spanned<Expr>,
    body: &Spanned<Expr>,
) -> Result<MaybeTyped, CodegenError> {
    let (source, source_ty) = compile_expr(cx, iterable)?.ok_or_else(|| CodegenError {
        code: ErrorCode::E0400,
        message: "loop iterable produced no value during code generation".into(),
    })?;

    // Hold the original source even if the body replaces the binding. A fresh
    // temporary already supplies that reference.
    if !expr_produces_owned_rc_temp(cx, iterable) {
        retain_if_needed(cx, source, &source_ty);
    }

    let header_block = cx.builder.create_block();
    let body_block = cx.builder.create_block();
    let exit_block = cx.builder.create_block();

    let (element, element_ty) = match &source_ty {
        TurboTy::Array(inner) => {
            let len = cx
                .builder
                .ins()
                .load(types::I64, MemFlags::trusted(), source, 0);
            let index = cx.fresh_var(types::I64, TurboTy::Int);
            let zero = cx.builder.ins().iconst(types::I64, 0);
            cx.builder.def_var(index, zero);
            cx.builder.ins().jump(header_block, &[]);

            cx.builder.switch_to_block(header_block);
            let current = cx.builder.use_var(index);
            let has_element = cx.builder.ins().icmp(IntCC::SignedLessThan, current, len);
            cx.builder
                .ins()
                .brif(has_element, body_block, &[], exit_block, &[]);

            cx.builder.switch_to_block(body_block);
            cx.builder.seal_block(body_block);
            let offset = cx.builder.ins().ishl_imm(current, 3);
            let base = cx.builder.ins().iadd(source, offset);
            let raw = cx
                .builder
                .ins()
                .load(types::I64, MemFlags::trusted(), base, 8);
            let element = value_from_slot(cx, raw, inner);
            // Each binding owns its element independently of the array slot.
            retain_if_needed(cx, element, inner);
            let next = cx.builder.ins().iadd_imm(current, 1);
            cx.builder.def_var(index, next);
            (element, *inner.clone())
        }
        TurboTy::Str => {
            // The cursor borrows bytes from the owned source. Only the runtime
            // advances it, so a continue resumes at the next scalar boundary.
            let ptr_bytes = cx.ptr_type.bytes();
            let slot = cx.builder.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                ptr_bytes,
                ptr_bytes.trailing_zeros() as u8,
            ));
            cx.builder.ins().stack_store(source, slot, 0);
            let cursor = cx.builder.ins().stack_addr(cx.ptr_type, slot, 0);
            let next = cx
                .module
                .declare_func_in_func(cx.rt_fns["rt_str_iter_next"], cx.builder.func);
            cx.builder.ins().jump(header_block, &[]);

            cx.builder.switch_to_block(header_block);
            let call = cx.builder.ins().call(next, &[cursor]);
            let element = cx.builder.inst_results(call)[0];
            let has_element = cx.builder.ins().icmp_imm(IntCC::NotEqual, element, 0);
            cx.builder
                .ins()
                .brif(has_element, body_block, &[], exit_block, &[]);

            cx.builder.switch_to_block(body_block);
            cx.builder.seal_block(body_block);
            // The runtime hands the loop an owned or immortal scalar string.
            (element, TurboTy::Str)
        }
        _ => {
            return Err(CodegenError {
                code: ErrorCode::E0400,
                message: "iteration requires an ordinary slot array or a string".into(),
            });
        }
    };

    let element_cl_ty = turbo_ty_to_cl_type(&element_ty, cx.ptr_type);
    let element_var = cx.fresh_var(element_cl_ty, element_ty.clone());
    cx.builder.def_var(element_var, element);
    let previous = cx.vars.insert(
        var_name.to_owned(),
        (element_var, element_cl_ty, element_ty.clone()),
    );

    cx.loop_stack.push((header_block, exit_block));
    cx.local_loop_depths.push(cx.local_scopes.len());
    cx.owned_iterations.push(OwnedIteration {
        source,
        source_ty: source_ty.clone(),
        element: element_var,
        element_ty: element_ty.clone(),
        loop_depth: cx.loop_stack.len(),
    });
    compile_expr(cx, body)?;
    cx.owned_iterations.pop();
    cx.loop_stack.pop();
    cx.local_loop_depths.pop();

    if !cx.builder.is_unreachable() {
        let value = cx.builder.use_var(element_var);
        release_if_needed(cx, value, &element_ty);
        cx.builder.ins().jump(header_block, &[]);
    }

    cx.builder.seal_block(header_block);
    cx.builder.switch_to_block(exit_block);
    cx.builder.seal_block(exit_block);
    release_if_needed(cx, source, &source_ty);

    if let Some(previous) = previous {
        cx.vars.insert(var_name.to_owned(), previous);
    } else {
        cx.vars.remove(var_name);
    }

    Ok(None)
}

// ── Match expression ────────────────────────────────────────────────

pub(crate) fn compile_match<M: Module>(
    cx: &mut Ctx<'_, M>,
    subject: &Spanned<Expr>,
    arms: &[MatchArm],
) -> Result<MaybeTyped, CodegenError> {
    // An owned subject must also unwind if an arm returns/breaks/continues.
    // Normal completion still releases it after retaining the selected value.
    cx.local_scopes.push(Vec::new());
    let result = compile_match_inner(cx, subject, arms);
    cx.local_scopes.pop();
    result
}

fn compile_match_inner<M: Module>(
    cx: &mut Ctx<'_, M>,
    subject: &Spanned<Expr>,
    arms: &[MatchArm],
) -> Result<MaybeTyped, CodegenError> {
    let (subj_val, subj_tty) = compile_expr(cx, subject)?.ok_or_else(|| CodegenError {
        code: ErrorCode::E0400,
        message: "compile_match: `subject` produced no value during code generation".to_string(),
    })?;
    let release_owned_subject =
        is_rc_managed_type(cx, &subj_tty) && expr_produces_owned_rc_temp(cx, subject);
    if release_owned_subject {
        let var = cx.fresh_var(cx.builder.func.dfg.value_type(subj_val), subj_tty.clone());
        cx.builder.def_var(var, subj_val);
        cx.local_scopes
            .last_mut()
            .unwrap()
            .push((var, subj_tty.clone()));
    }

    if arms.is_empty() {
        if release_owned_subject {
            release_if_needed(cx, subj_val, &subj_tty);
        }
        return Ok(None);
    }

    let merge_block = cx.builder.create_block();
    let mut result_state = MatchResultState {
        has_result: false,
        origin_seen: false,
        origin: None,
        turbo_ty: TurboTy::Unit,
    };
    let mut hit_catchall = false;

    for (i, arm) in arms.iter().enumerate() {
        let is_last = i == arms.len() - 1;
        let has_guard = arm.guard.is_some();
        // A catch-all pattern is only truly unconditional when it has no guard.
        let is_catchall_pattern = matches!(&arm.pattern.node, Pattern::Wildcard)
            || matches!(&arm.pattern.node, Pattern::Ident(name)
                if lookup_variant_tag_static(cx.enum_variants, name).is_none());
        let is_catchall = is_catchall_pattern && !has_guard;

        if is_catchall {
            // Unconditional arm -- bind variable if ident pattern, compile body
            let saved_vars = cx.vars.clone();
            if let Pattern::Ident(name) = &arm.pattern.node {
                let cl_ty = cx.builder.func.dfg.value_type(subj_val);
                let var = Variable::new(cx.next_var);
                cx.next_var += 1;
                cx.builder.declare_var(var, cl_ty);
                cx.builder.def_var(var, subj_val);
                cx.vars.insert(name.clone(), (var, cl_ty, subj_tty.clone()));
            }
            let body_result = compile_match_arm_value(cx, &arm.body)?;
            let body_origin = body_result
                .as_ref()
                .and_then(|(value, _)| generic_origin_for_value(cx, *value));
            cx.vars = saved_vars;
            emit_match_arm_jump(cx, merge_block, body_result, body_origin, &mut result_state);
            hit_catchall = true;

            if !is_last {
                let dead_block = cx.builder.create_block();
                cx.builder.switch_to_block(dead_block);
                cx.builder.seal_block(dead_block);
            }
            break;
        }

        // For catch-all patterns with a guard, skip pattern condition check.
        let next_block = cx.builder.create_block();

        if is_catchall_pattern && has_guard {
            let match_block = cx.builder.create_block();
            cx.builder.ins().jump(match_block, &[]);
            cx.builder.switch_to_block(match_block);
            cx.builder.seal_block(match_block);
        } else {
            // Conditional arm: compute whether the pattern matches
            let matches_cond = match &arm.pattern.node {
                Pattern::Ident(name) => {
                    let tag_val = lookup_variant_tag_static(cx.enum_variants, name).unwrap();
                    let pat_val = cx.builder.ins().iconst(types::I64, tag_val as i64);
                    let actual_tag = if let TurboTy::Enum(ref enum_name) = subj_tty {
                        if cx.enum_max_slots.contains_key(enum_name.as_str()) {
                            cx.builder
                                .ins()
                                .load(types::I64, MemFlags::new(), subj_val, 0)
                        } else {
                            subj_val
                        }
                    } else {
                        subj_val
                    };
                    cx.builder.ins().icmp(IntCC::Equal, actual_tag, pat_val)
                }
                Pattern::IntLit(n) => {
                    let actual = crate::value_to_slot(cx, subj_val, &subj_tty);
                    cx.builder.ins().icmp_imm(IntCC::Equal, actual, *n)
                }
                Pattern::BoolLit(b) => {
                    let pat_val = cx.builder.ins().iconst(types::I8, *b as i64);
                    let subj_narrowed = if cx.builder.func.dfg.value_type(subj_val) != types::I8 {
                        cx.builder.ins().ireduce(types::I8, subj_val)
                    } else {
                        subj_val
                    };
                    cx.builder.ins().icmp(IntCC::Equal, subj_narrowed, pat_val)
                }
                Pattern::StringLit(s) => {
                    let pat_ptr = cx.create_string(s)?;
                    let fid = cx.rt_fns["rt_str_eq"];
                    let fref = cx.module.declare_func_in_func(fid, cx.builder.func);
                    let call = cx.builder.ins().call(fref, &[subj_val, pat_ptr]);
                    let eq_result = cx.builder.inst_results(call)[0];
                    let zero = cx.builder.ins().iconst(types::I8, 0);
                    cx.builder.ins().icmp(IntCC::NotEqual, eq_result, zero)
                }
                Pattern::Wildcard => unreachable!(),
                Pattern::Ok(_binding) => {
                    let tag_fid = cx.rt_fns["rt_result_tag"];
                    let tag_fref = cx.module.declare_func_in_func(tag_fid, cx.builder.func);
                    let tag_call = cx.builder.ins().call(tag_fref, &[subj_val]);
                    let tag = cx.builder.inst_results(tag_call)[0];
                    let zero = cx.builder.ins().iconst(types::I64, 0);
                    cx.builder.ins().icmp(IntCC::Equal, tag, zero)
                }
                Pattern::Err(_binding) => {
                    let tag_fid = cx.rt_fns["rt_result_tag"];
                    let tag_fref = cx.module.declare_func_in_func(tag_fid, cx.builder.func);
                    let tag_call = cx.builder.ins().call(tag_fref, &[subj_val]);
                    let tag = cx.builder.inst_results(tag_call)[0];
                    let one = cx.builder.ins().iconst(types::I64, 1);
                    cx.builder.ins().icmp(IntCC::Equal, tag, one)
                }
                Pattern::Some(_binding) => {
                    let tag_fid = cx.rt_fns["rt_option_tag"];
                    let tag_fref = cx.module.declare_func_in_func(tag_fid, cx.builder.func);
                    let tag_call = cx.builder.ins().call(tag_fref, &[subj_val]);
                    let tag = cx.builder.inst_results(tag_call)[0];
                    let one = cx.builder.ins().iconst(types::I64, 1);
                    cx.builder.ins().icmp(IntCC::Equal, tag, one)
                }
                Pattern::None => {
                    let tag_fid = cx.rt_fns["rt_option_tag"];
                    let tag_fref = cx.module.declare_func_in_func(tag_fid, cx.builder.func);
                    let tag_call = cx.builder.ins().call(tag_fref, &[subj_val]);
                    let tag = cx.builder.inst_results(tag_call)[0];
                    let zero = cx.builder.ins().iconst(types::I64, 0);
                    cx.builder.ins().icmp(IntCC::Equal, tag, zero)
                }
                Pattern::VariantDestructure { variant, .. } => {
                    let tag_val = lookup_variant_tag_static(cx.enum_variants, variant).unwrap();
                    let pat_val = cx.builder.ins().iconst(types::I64, tag_val as i64);
                    let actual_tag =
                        cx.builder
                            .ins()
                            .load(types::I64, MemFlags::new(), subj_val, 0);
                    cx.builder.ins().icmp(IntCC::Equal, actual_tag, pat_val)
                }
            };

            let match_block = cx.builder.create_block();
            cx.builder
                .ins()
                .brif(matches_cond, match_block, &[], next_block, &[]);
            cx.builder.switch_to_block(match_block);
            cx.builder.seal_block(match_block);
        }

        // Bind pattern variables in the match block
        let saved_vars = cx.vars.clone();
        match &arm.pattern.node {
            Pattern::Ok(binding) | Pattern::Err(binding) => {
                let val_fid = cx.rt_fns["rt_result_value"];
                let val_fref = cx.module.declare_func_in_func(val_fid, cx.builder.func);
                let val_call = cx.builder.ins().call(val_fref, &[subj_val]);
                let raw_val = cx.builder.inst_results(val_call)[0];

                let turbo_ty = match &subj_tty {
                    TurboTy::Result(ok_tty, err_tty) => {
                        if matches!(&arm.pattern.node, Pattern::Ok(_)) {
                            *ok_tty.clone()
                        } else {
                            *err_tty.clone()
                        }
                    }
                    _ => TurboTy::Int,
                };

                let val = value_from_slot(cx, raw_val, &turbo_ty);
                let cl_ty = cx.builder.func.dfg.value_type(val);

                let var = Variable::new(cx.next_var);
                cx.next_var += 1;
                cx.builder.declare_var(var, cl_ty);
                cx.builder.def_var(var, val);
                cx.vars
                    .insert(binding.clone(), (var, cl_ty, turbo_ty.clone()));
            }
            Pattern::Some(binding) => {
                let val_fid = cx.rt_fns["rt_option_value"];
                let val_fref = cx.module.declare_func_in_func(val_fid, cx.builder.func);
                let val_call = cx.builder.ins().call(val_fref, &[subj_val]);
                let raw_val = cx.builder.inst_results(val_call)[0];

                let turbo_ty = match &subj_tty {
                    TurboTy::Optional(inner_tty) => *inner_tty.clone(),
                    _ => TurboTy::Int,
                };

                let bind_val = value_from_slot(cx, raw_val, &turbo_ty);
                let cl_ty = cx.builder.func.dfg.value_type(bind_val);

                let var = Variable::new(cx.next_var);
                cx.next_var += 1;
                cx.builder.declare_var(var, cl_ty);
                cx.builder.def_var(var, bind_val);
                cx.vars
                    .insert(binding.clone(), (var, cl_ty, turbo_ty.clone()));
            }
            Pattern::VariantDestructure { variant, bindings } => {
                let field_tys = if let TurboTy::Enum(ref enum_name) = subj_tty {
                    cx.enum_variant_fields
                        .get(&(enum_name.clone(), variant.clone()))
                        .cloned()
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };

                for (i, binding) in bindings.iter().enumerate() {
                    let offset = ((i + 1) * 8) as i32;
                    let raw_val =
                        cx.builder
                            .ins()
                            .load(types::I64, MemFlags::new(), subj_val, offset);

                    let field_tty = if i < field_tys.len() {
                        field_tys[i].clone()
                    } else {
                        TurboTy::Int
                    };

                    let val = value_from_slot(cx, raw_val, &field_tty);
                    let cl_ty = cx.builder.func.dfg.value_type(val);

                    let var = Variable::new(cx.next_var);
                    cx.next_var += 1;
                    cx.builder.declare_var(var, cl_ty);
                    cx.builder.def_var(var, val);
                    cx.vars
                        .insert(binding.clone(), (var, cl_ty, field_tty.clone()));
                }
            }
            Pattern::Ident(name) if is_catchall_pattern => {
                // Catch-all ident with guard: bind subject value as variable
                let cl_ty = cx.builder.func.dfg.value_type(subj_val);
                let var = Variable::new(cx.next_var);
                cx.next_var += 1;
                cx.builder.declare_var(var, cl_ty);
                cx.builder.def_var(var, subj_val);
                cx.vars.insert(name.clone(), (var, cl_ty, subj_tty.clone()));
            }
            _ => {}
        }

        // If there is a guard, evaluate it: true -> body, false -> next arm
        if let Some(ref guard) = arm.guard {
            let guard_result = compile_expr(cx, guard)?;
            if let Some((guard_val, _)) = guard_result {
                let body_block = cx.builder.create_block();
                cx.builder
                    .ins()
                    .brif(guard_val, body_block, &[], next_block, &[]);
                cx.builder.switch_to_block(body_block);
                cx.builder.seal_block(body_block);
            }
        }

        let body_result = compile_match_arm_value(cx, &arm.body)?;
        let body_origin = body_result
            .as_ref()
            .and_then(|(value, _)| generic_origin_for_value(cx, *value));
        cx.vars = saved_vars;
        emit_match_arm_jump(cx, merge_block, body_result, body_origin, &mut result_state);

        // Continue to next arm's check
        cx.builder.switch_to_block(next_block);
        cx.builder.seal_block(next_block);
    }

    // If no catchall was reached, we're in the fallthrough block (no arm matched).
    if !hit_catchall && !cx.builder.is_unreachable() {
        // Call rt_panic with a clear message instead of a bare trap
        let msg = cx.create_string("non-exhaustive match")?;
        cx.rt_call("rt_panic", &[msg]);
        cx.builder.ins().trap(TrapCode::unwrap_user(1));
    }

    cx.builder.switch_to_block(merge_block);
    cx.builder.seal_block(merge_block);

    if result_state.has_result {
        let param = cx.builder.block_params(merge_block)[0];
        if let Some(origin) = result_state.origin {
            mark_generic_value_origin(cx, param, origin);
        }
        if release_owned_subject {
            release_if_needed(cx, subj_val, &subj_tty);
        }
        Ok(Some((param, result_state.turbo_ty)))
    } else {
        if release_owned_subject {
            release_if_needed(cx, subj_val, &subj_tty);
        }
        Ok(None)
    }
}

fn compile_match_arm_value<M: Module>(
    cx: &mut Ctx<'_, M>,
    body_expr: &Spanned<Expr>,
) -> Result<MaybeTyped, CodegenError> {
    if matches!(body_expr.node, Expr::Block { .. }) {
        return compile_expr(cx, body_expr);
    }
    compile_expr(
        cx,
        &Spanned::new(
            Expr::Block {
                stmts: Vec::new(),
                tail_expr: Some(Box::new(body_expr.clone())),
            },
            body_expr.span.clone(),
        ),
    )
}

/// Helper: emit the jump from a compiled match arm body to the merge block.
fn emit_match_arm_jump<M: Module>(
    cx: &mut Ctx<'_, M>,
    merge_block: cranelift::prelude::Block,
    body_result: MaybeTyped,
    body_origin: Option<String>,
    result_state: &mut MatchResultState,
) {
    let needs_jump = !cx.builder.is_unreachable();
    if let Some((val, tty)) = body_result {
        if !result_state.has_result {
            result_state.has_result = true;
            let cl_ty = cx.builder.func.dfg.value_type(val);
            result_state.turbo_ty = tty;
            cx.builder.append_block_param(merge_block, cl_ty);
        }
        if needs_jump {
            if !result_state.origin_seen {
                result_state.origin = body_origin;
                result_state.origin_seen = true;
            } else if result_state.origin != body_origin {
                result_state.origin = None;
            }
            cx.builder.ins().jump(merge_block, &[val]);
        }
    } else if needs_jump {
        cx.builder.ins().jump(merge_block, &[]);
    }
}

/// Look up the integer tag for a variant name across all known enums.
fn lookup_variant_tag_static(
    enum_variants: &HashMap<String, Vec<String>>,
    variant_name: &str,
) -> Option<usize> {
    for variants in enum_variants.values() {
        if let Some(pos) = variants.iter().position(|v| v == variant_name) {
            return Some(pos);
        }
    }
    None
}

// ── Channel builtins ────────────────────────────────────────────────

/// Optional chaining: expr?.field
///
/// If expr is none, return none. If expr is some(v), unwrap v, access .field,
/// and wrap the result back in some(field_value). Result type is Optional<field_type>.
pub(crate) fn compile_optional_chain<M: Module>(
    cx: &mut Ctx<'_, M>,
    object: &Spanned<Expr>,
    field: &str,
) -> Result<MaybeTyped, CodegenError> {
    // Compile the object expression (should produce an Optional value)
    let (opt_val, val_tty) = compile_expr(cx, object)?.ok_or_else(|| CodegenError {
        code: ErrorCode::E0400,
        message: "compile_optional_chain: `object` produced no value during code generation"
            .to_string(),
    })?;

    // Get the inner TurboTy from Optional
    let inner_tty = match &val_tty {
        TurboTy::Optional(inner) => inner.as_ref().clone(),
        _ => {
            return Err(CodegenError {
                code: ErrorCode::E0400,
                message: "optional chaining `?.` requires an optional type".to_string(),
            })
        }
    };

    // Get struct name from inner type
    let struct_name = match &inner_tty {
        TurboTy::Struct(name) => name.clone(),
        _ => {
            return Err(CodegenError {
                code: ErrorCode::E0400,
                message: "optional chaining `?.` requires an optional struct type".to_string(),
            })
        }
    };

    // Find field index and type
    let fields = cx
        .struct_fields
        .get(&struct_name)
        .ok_or_else(|| CodegenError {
            code: ErrorCode::E0400,
            message: format!("undefined struct: {struct_name}"),
        })?
        .clone();

    let (field_idx, field_tty) = fields
        .iter()
        .enumerate()
        .find(|(_, (name, _))| name == field)
        .map(|(idx, (_, tty))| (idx, tty.clone()))
        .ok_or_else(|| CodegenError {
            code: ErrorCode::E0400,
            message: format!("struct `{struct_name}` has no field `{field}`"),
        })?;

    let offset = (field_idx as i32) * 8;

    // Extract tag: 0 = none, 1 = some
    let tag_fid = cx.rt_fns["rt_option_tag"];
    let tag_fref = cx.module.declare_func_in_func(tag_fid, cx.builder.func);
    let tag_call = cx.builder.ins().call(tag_fref, &[opt_val]);
    let tag = cx.builder.inst_results(tag_call)[0];

    // Check if tag == 1 (some)
    let one = cx.builder.ins().iconst(types::I64, 1);
    let is_some = cx.builder.ins().icmp(IntCC::Equal, tag, one);

    let some_block = cx.builder.create_block();
    let none_block = cx.builder.create_block();
    let merge_block = cx.builder.create_block();

    cx.builder
        .ins()
        .brif(is_some, some_block, &[], none_block, &[]);

    // Some path: unwrap, access field, wrap back in some
    cx.builder.switch_to_block(some_block);
    cx.builder.seal_block(some_block);

    let val_fid = cx.rt_fns["rt_option_value"];
    let val_fref = cx.module.declare_func_in_func(val_fid, cx.builder.func);
    let val_call = cx.builder.ins().call(val_fref, &[opt_val]);
    let inner_val = cx.builder.inst_results(val_call)[0];

    // Load field from struct pointer at offset
    let field_val = cx
        .builder
        .ins()
        .load(types::I64, MemFlags::new(), inner_val, offset);

    retain_if_needed(cx, field_val, &field_tty);

    // Wrap field value in some()
    let some_fid = cx.rt_fns["rt_option_some"];
    let some_fref = cx.module.declare_func_in_func(some_fid, cx.builder.func);
    let some_call = cx.builder.ins().call(some_fref, &[field_val]);
    let some_result = cx.builder.inst_results(some_call)[0];
    cx.builder.ins().jump(merge_block, &[some_result]);

    // None path: return none
    cx.builder.switch_to_block(none_block);
    cx.builder.seal_block(none_block);

    let none_fid = cx.rt_fns["rt_option_none"];
    let none_fref = cx.module.declare_func_in_func(none_fid, cx.builder.func);
    let none_call = cx.builder.ins().call(none_fref, &[]);
    let none_result = cx.builder.inst_results(none_call)[0];
    cx.builder.ins().jump(merge_block, &[none_result]);

    // Merge block
    cx.builder.append_block_param(merge_block, cx.ptr_type);
    cx.builder.switch_to_block(merge_block);
    cx.builder.seal_block(merge_block);
    let result = cx.builder.block_params(merge_block)[0];

    Ok(Some((result, TurboTy::Optional(Box::new(field_tty)))))
}
