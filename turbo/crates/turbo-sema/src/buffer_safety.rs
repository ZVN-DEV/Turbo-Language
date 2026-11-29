//! Narrow v1 restrictions while Buffer mutation holds a captured receiver pin.
use turbo_ast::{Expr, InterpolPart, Spanned, Stmt};

pub(crate) fn contains_nonlocal_exit(expr: &Spanned<Expr>) -> bool {
    let walk = contains_nonlocal_exit;
    match &expr.node {
        Expr::Try(_) | Expr::Break | Expr::Continue => true,
        // A closure's return is local to its own invocation.
        Expr::Closure { .. } => false,
        Expr::UnaryOp { expr, .. }
        | Expr::Cast { expr, .. }
        | Expr::Await(expr)
        | Expr::Spawn(expr)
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
        Expr::ForIn { iterable, body, .. } => walk(iterable) || walk(body),
        Expr::ForClassic {
            init,
            condition,
            step,
            body,
        } => {
            init.as_deref().is_some_and(stmt_exits)
                || walk(condition)
                || step.as_deref().is_some_and(walk)
                || walk(body)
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
            value,
            then_branch,
            else_branch,
            ..
        } => walk(value) || walk(then_branch) || else_branch.as_deref().is_some_and(walk),
        Expr::Call { callee, args } => walk(callee) || args.iter().any(walk),
        Expr::Block { stmts, tail_expr } => {
            stmts.iter().any(stmt_exits) || tail_expr.as_deref().is_some_and(walk)
        }
        Expr::ArrayLit(items) => items.iter().any(walk),
        Expr::StructLit { fields, .. } => fields.iter().any(|(_, value)| walk(value)),
        Expr::MapLit(entries) => entries.iter().any(|(key, value)| walk(key) || walk(value)),
        Expr::Match { subject, arms } => {
            walk(subject)
                || arms
                    .iter()
                    .any(|arm| arm.guard.as_ref().is_some_and(walk) || walk(&arm.body))
        }
        Expr::Interpolation(parts) => parts
            .iter()
            .any(|part| matches!(part, InterpolPart::Expr(value) if walk(value))),
        _ => false,
    }
}

fn stmt_exits(stmt: &Spanned<Stmt>) -> bool {
    match &stmt.node {
        Stmt::Return(_) => true,
        Stmt::Let { value, .. }
        | Stmt::LetDestructure { value, .. }
        | Stmt::Expr(value)
        | Stmt::Defer(value) => contains_nonlocal_exit(value),
    }
}
