//! Declaration-only transfer of one managed reference, not allocation uniqueness.
use crate::{Checker, Ty};
use turbo_ast::*;

impl Checker {
    pub(crate) fn reject_moved_binding(&mut self, name: &str, span: &Span) -> bool {
        if self.binding_id(name).is_some_and(|id| {
            self.scopes
                .iter()
                .any(|scope| scope.moved_bindings.contains(&id))
        }) {
            self.error(ErrorCode::E0533, format!("Buffer binding `{name}` is unavailable after transfer; declare a fresh binding instead"), span.clone());
            true
        } else {
            false
        }
    }

    pub(crate) fn transfer_initializer_binding(&mut self, expr: &Spanned<Expr>) -> Option<usize> {
        let Expr::Call { callee, .. } = &expr.node else {
            return None;
        };
        let Expr::FieldAccess { object, field } = &callee.node else {
            return None;
        };
        let Expr::Ident(name) = &object.node else {
            return None;
        };
        if field == "transfer" && self.lookup_var(name)?.ty == Ty::Buffer {
            self.binding_id(name)
        } else {
            None
        }
    }

    pub(crate) fn check_buffer_transfer(
        &mut self,
        object: &Spanned<Expr>,
        args: &[Spanned<Expr>],
        allowed: bool,
        span: &Span,
    ) -> Ty {
        let Expr::Ident(name) = &object.node else {
            self.error(
                ErrorCode::E0533,
                "transfer() requires a direct named Buffer local".into(),
                span.clone(),
            );
            for arg in args {
                self.check_expr(arg);
            }
            return Ty::Buffer;
        };
        self.reject_borrowed_owner(name, span);
        let local = self.lookup_var(name).is_some_and(|info| info.from_let)
            && self.var_scope_index(name) == self.scopes.len().checked_sub(1);
        if !allowed
            || !local
            || !args.is_empty()
            || self.edition != Edition::TypeScript2027
            || self.in_unsafe_context
            || self.view_forbidden > 0
            || !self.capture_contexts.is_empty()
            || self.scopes.last().is_some_and(|scope| scope.has_defer)
        {
            self.error(ErrorCode::E0533, "transfer() is only supported as a direct const/let declaration initializer from a live Buffer local in the same lexical scope, without arguments, defer, closure, async or unsafe contexts".into(), span.clone());
        }
        for arg in args {
            self.check_expr(arg);
        }
        Ty::Buffer
    }
}
