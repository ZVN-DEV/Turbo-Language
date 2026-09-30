use crate::{Expr, InterpolPart, Item, Module, Spanned, Stmt};

/// Assign stable, module-global closure ids in final AST traversal order.
///
/// Parser-produced ids are only local to a parsed file. Call this after import
/// expansion/linking and before backend closure extraction so two imported
/// closures with identical source spans still get distinct metadata keys.
pub fn assign_closure_ids(module: &mut Module) {
    let mut next = 0;
    for item in &mut module.items {
        assign_item(item, &mut next);
    }
}

fn assign_item(item: &mut Spanned<Item>, next: &mut usize) {
    match &mut item.node {
        Item::Function(f) => assign_expr(&mut f.body, next),
        Item::Impl(imp) => {
            for method in &mut imp.methods {
                assign_expr(&mut method.node.body, next);
            }
        }
        Item::Trait(t) => {
            for method in &mut t.methods {
                if let Some(body) = &mut method.default_body {
                    assign_expr(body, next);
                }
            }
        }
        Item::Const(c) => assign_expr(&mut c.value, next),
        Item::Struct(_) | Item::Enum(_) | Item::Import { .. } | Item::Extern(_) => {}
    }
}

fn assign_stmt(stmt: &mut Spanned<Stmt>, next: &mut usize) {
    match &mut stmt.node {
        Stmt::Let { value, .. } | Stmt::LetDestructure { value, .. } => assign_expr(value, next),
        Stmt::Expr(expr) | Stmt::Defer(expr) | Stmt::Return(Some(expr)) => assign_expr(expr, next),
        Stmt::Return(None) => {}
    }
}

fn assign_expr(expr: &mut Spanned<Expr>, next: &mut usize) {
    match &mut expr.node {
        Expr::UnaryOp { expr, .. }
        | Expr::Cast { expr, .. }
        | Expr::Await(expr)
        | Expr::Spawn(expr)
        | Expr::Try(expr)
        | Expr::OkExpr(expr)
        | Expr::ErrExpr(expr)
        | Expr::SomeExpr(expr)
        | Expr::OptionalChain { object: expr, .. }
        | Expr::FieldAccess { object: expr, .. } => assign_expr(expr, next),
        Expr::BinaryOp { left, right, .. }
        | Expr::Range {
            start: left,
            end: right,
        }
        | Expr::Index {
            object: left,
            index: right,
        }
        | Expr::NullCoalesce {
            value: left,
            default: right,
        } => {
            assign_expr(left, next);
            assign_expr(right, next);
        }
        Expr::Call { callee, args } => {
            assign_expr(callee, next);
            for arg in args {
                assign_expr(arg, next);
            }
        }
        Expr::If {
            condition,
            then_branch,
            else_branch,
        } => {
            assign_expr(condition, next);
            assign_expr(then_branch, next);
            if let Some(else_branch) = else_branch {
                assign_expr(else_branch, next);
            }
        }
        Expr::Block { stmts, tail_expr } => {
            for stmt in stmts {
                assign_stmt(stmt, next);
            }
            if let Some(tail_expr) = tail_expr {
                assign_expr(tail_expr, next);
            }
        }
        Expr::Assign { value, .. }
        | Expr::CompoundAssign { value, .. }
        | Expr::ArrayPush { value, .. } => {
            assign_expr(value, next);
        }
        Expr::FieldAssign { object, value, .. } => {
            assign_expr(object, next);
            assign_expr(value, next);
        }
        Expr::IndexAssign {
            object,
            index,
            value,
        } => {
            assign_expr(object, next);
            assign_expr(index, next);
            assign_expr(value, next);
        }
        Expr::While { condition, body } => {
            assign_expr(condition, next);
            assign_expr(body, next);
        }
        Expr::ForIn { iterable, body, .. } => {
            assign_expr(iterable, next);
            assign_expr(body, next);
        }
        Expr::ForClassic {
            init,
            condition,
            step,
            body,
        } => {
            if let Some(init) = init {
                assign_stmt(init, next);
            }
            assign_expr(condition, next);
            if let Some(step) = step {
                assign_expr(step, next);
            }
            assign_expr(body, next);
        }
        Expr::ArrayLit(elems) => {
            for elem in elems {
                assign_expr(elem, next);
            }
        }
        Expr::StructLit { fields, .. } => {
            for (_, value) in fields {
                assign_expr(value, next);
            }
        }
        Expr::Match { subject, arms } => {
            assign_expr(subject, next);
            for arm in arms {
                if let Some(guard) = &mut arm.guard {
                    assign_expr(guard, next);
                }
                assign_expr(&mut arm.body, next);
            }
        }
        Expr::Interpolation(parts) => {
            for part in parts {
                if let InterpolPart::Expr(expr) = part {
                    assign_expr(expr, next);
                }
            }
        }
        Expr::Closure { node_id, body, .. } => {
            *node_id = *next;
            *next += 1;
            assign_expr(body, next);
        }
        Expr::IfLet {
            value,
            then_branch,
            else_branch,
            ..
        } => {
            assign_expr(value, next);
            assign_expr(then_branch, next);
            if let Some(else_branch) = else_branch {
                assign_expr(else_branch, next);
            }
        }
        Expr::MapLit(entries) => {
            for (key, value) in entries {
                assign_expr(key, next);
                assign_expr(value, next);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ConstDef, FnDef};

    fn sp<T>(node: T) -> Spanned<T> {
        Spanned::new(node, 0..0)
    }

    fn closure(node_id: usize, body: Expr) -> Spanned<Expr> {
        sp(Expr::Closure {
            node_id,
            params: Vec::new(),
            return_type: None,
            body: Box::new(sp(body)),
        })
    }

    #[test]
    fn assign_closure_ids_is_deterministic_and_global() {
        let mut module = Module {
            items: vec![
                sp(Item::Const(ConstDef {
                    name: "c".to_string(),
                    ty: None,
                    value: closure(99, Expr::Unit),
                })),
                sp(Item::Function(FnDef {
                    name: "f".to_string(),
                    is_async: false,
                    is_test: false,
                    is_bench: false,
                    is_unsafe: false,
                    type_params: Vec::new(),
                    params: Vec::new(),
                    return_type: None,
                    body: closure(
                        99,
                        Expr::Block {
                            stmts: vec![sp(Stmt::Expr(closure(99, Expr::Unit)))],
                            tail_expr: None,
                        },
                    ),
                    doc: None,
                })),
            ],
            ..Module::default()
        };

        assign_closure_ids(&mut module);

        let Item::Const(c) = &module.items[0].node else {
            panic!("expected const");
        };
        assert!(matches!(c.value.node, Expr::Closure { node_id: 0, .. }));

        let Item::Function(f) = &module.items[1].node else {
            panic!("expected function");
        };
        let Expr::Closure { node_id, body, .. } = &f.body.node else {
            panic!("expected outer closure");
        };
        assert_eq!(*node_id, 1);
        let Expr::Block { stmts, .. } = &body.node else {
            panic!("expected block");
        };
        assert!(matches!(
            stmts[0].node,
            Stmt::Expr(Spanned {
                node: Expr::Closure { node_id: 2, .. },
                ..
            })
        ));
    }
}
