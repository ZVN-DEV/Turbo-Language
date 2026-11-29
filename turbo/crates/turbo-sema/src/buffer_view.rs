//! Local lexical loans. Identity belongs to bindings, never source names or
//! shared allocations; an owning COW alias is independently mutable.
use crate::{Checker, Ty};
use turbo_ast::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoanKind {
    Shared,
    ReservedExclusive,
    Exclusive,
}

pub(crate) struct Loan {
    pub(crate) root: usize,
    pub(crate) kind: LoanKind,
}

pub(crate) fn contains_view(ty: &Ty) -> bool {
    match ty {
        Ty::View | Ty::MutView => true,
        Ty::Array(t) | Ty::Optional(t) | Ty::Future(t) => contains_view(t),
        Ty::Result(a, b) | Ty::HashMap(a, b) => contains_view(a) || contains_view(b),
        Ty::Fn(args, ret) => args.iter().any(contains_view) || contains_view(ret),
        _ => false,
    }
}

pub(crate) fn type_contains_view(ty: &TypeExpr) -> bool {
    match ty {
        TypeExpr::View(_) | TypeExpr::MutView(_) => true,
        TypeExpr::Array(t) | TypeExpr::Buffer(t) | TypeExpr::Optional(t) | TypeExpr::Future(t) => {
            type_contains_view(&t.node)
        }
        TypeExpr::Result { ok_type, err_type } => {
            type_contains_view(&ok_type.node) || type_contains_view(&err_type.node)
        }
        TypeExpr::HashMap(k, v) => type_contains_view(&k.node) || type_contains_view(&v.node),
        TypeExpr::FnType { params, ret } => {
            params.iter().any(|p| type_contains_view(&p.node)) || type_contains_view(&ret.node)
        }
        _ => false,
    }
}

impl Checker {
    pub(crate) fn binding_id(&self, name: &str) -> Option<usize> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.binding_ids.get(name).copied())
    }

    pub(crate) fn view_root(&self, name: &str) -> Option<usize> {
        let id = self.binding_id(name)?;
        self.scopes
            .iter()
            .find_map(|scope| scope.view_roots.get(&id).copied())
    }

    pub(crate) fn owner_is_borrowed(&self, name: &str) -> bool {
        self.binding_id(name).is_some_and(|id| {
            self.scopes
                .iter()
                .any(|scope| scope.loans.iter().any(|loan| loan.root == id))
        })
    }

    pub(crate) fn reject_borrowed_owner(&mut self, name: &str, span: &Span) {
        if self.owner_is_borrowed(name) {
            self.error(ErrorCode::E0532, format!("Buffer `{name}` is borrowed by a lexical View; mutation, rebinding and whole-owner transfer are forbidden"), span.clone());
        }
    }

    /// Permissions are consumed by check_expr at entry, not inherited by
    /// arbitrary children of the approved receiver/initializer expression.
    pub(crate) fn check_view_receiver(&mut self, expr: &Spanned<Expr>) -> Ty {
        if let Expr::Ident(name) = &expr.node {
            if self.binding_id(name).is_some_and(|id| {
                self.scopes.iter().any(|scope| {
                    scope
                        .loans
                        .iter()
                        .any(|loan| loan.root == id && loan.kind == LoanKind::Exclusive)
                })
            }) {
                self.error(ErrorCode::E0532, format!("Buffer `{name}` is exclusively borrowed by a lexical MutView; owner reads are forbidden"), expr.span.clone());
            }
        }
        self.allow_view_result = true;
        self.allow_borrowed_owner = true;
        let ty = self.check_expr(expr);
        if matches!(ty, Ty::View | Ty::MutView) && !matches!(expr.node, Expr::Ident(_)) {
            self.error(
                ErrorCode::E0531,
                "View reads require a direct named receiver".into(),
                expr.span.clone(),
            );
        }
        ty
    }

    pub(crate) fn check_view_initializer(&mut self, expr: &Spanned<Expr>) -> Ty {
        self.allow_view_result = true;
        self.check_expr(expr)
    }

    pub(crate) fn view_initializer_root(
        &mut self,
        expr: &Spanned<Expr>,
    ) -> Option<(usize, LoanKind)> {
        match &expr.node {
            Expr::Ident(name) => self.view_root(name).map(|root| (root, LoanKind::Shared)),
            Expr::Call { callee, .. } => {
                let Expr::FieldAccess { object, field } = &callee.node else {
                    return None;
                };
                if field != "view" && field != "viewMut" {
                    return None;
                }
                let Expr::Ident(name) = &object.node else {
                    return None;
                };
                match self.lookup_var(name)?.ty {
                    Ty::Buffer => self.binding_id(name).map(|root| {
                        (
                            root,
                            if field == "viewMut" {
                                LoanKind::ReservedExclusive
                            } else {
                                LoanKind::Shared
                            },
                        )
                    }),
                    Ty::View if field == "view" => {
                        self.view_root(name).map(|root| (root, LoanKind::Shared))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    pub(crate) fn reserve_view_loan(&mut self, root: usize, kind: LoanKind, span: &Span) {
        if self.scopes.iter().any(|scope| {
            scope.loans.iter().any(|loan| {
                loan.root == root && (kind != LoanKind::Shared || loan.kind != LoanKind::Shared)
            })
        }) {
            self.error(
                ErrorCode::E0532,
                "conflicting lexical View/MutView loan".into(),
                span.clone(),
            );
        }
        if let Some(scope) = self.scopes.last_mut() {
            scope.loans.push(Loan { root, kind });
        } else {
            self.error(
                ErrorCode::E0531,
                "View requires a lexical function scope".into(),
                span.clone(),
            );
        }
    }

    pub(crate) fn reject_view_annotation(&mut self, ty: &Spanned<TypeExpr>) {
        if type_contains_view(&ty.node) {
            self.error(
                ErrorCode::E0531,
                "View is local-only and cannot occur in signatures, storage or nested annotations"
                    .into(),
                ty.span.clone(),
            );
        }
    }
}
