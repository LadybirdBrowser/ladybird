/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A lint against counting the generations of a cache by hand in so few bits that a generation can come around again,
//! where what the cache remembered long ago looks current. `ak::GenerationCounter` never gets there, and
//! `ak::SmallGenerationCounter` tells its owner when it does.

use rustc_ast::LitKind;
use rustc_data_structures::fx::FxHashSet;
use rustc_hir::{AssignOpKind, BinOpKind, Expr, ExprKind, QPath, UnOp};
use rustc_lint::{LateContext, LateLintPass, Lint};
use rustc_middle::ty::{self, IntTy, Ty, UintTy};
use rustc_session::{declare_lint, impl_lint_pass};
use rustc_span::{Span, Symbol};

use crate::gc_lints::emit_with_reason_check;

declare_lint! {
    /// An integer of fewer than 64 bits that its name calls a generation, a stamp, an epoch or a serial is counted up
    /// by hand. Use `ak::GenerationCounter`, or `ak::SmallGenerationCounter` where the size matters. When it cannot
    /// run out, or something else handles that, say so:
    /// `#[cfg_attr(ladybird_gc_lints, expect(raw_generation_counter, reason = "..."))]`.
    pub RAW_GENERATION_COUNTER,
    Deny,
    "a generation counted by hand in fewer than 64 bits"
}

pub static LINTS: &[&Lint] = &[RAW_GENERATION_COUNTER];

#[derive(Default)]
pub struct CounterLints {
    reported_attributes: FxHashSet<Span>,
}

impl_lint_pass!(CounterLints => [RAW_GENERATION_COUNTER]);

fn names_a_generation(name: Symbol) -> bool {
    let name = name.as_str();
    ["generation", "stamp", "epoch", "serial"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
        && !name.ends_with("timestamp")
}

/// The name of the generation that `expr` reads or writes, through what a `Cell`, a reference or an accessor adds.
fn generation_name(expr: &Expr<'_>) -> Option<Symbol> {
    let (name, inner) = match expr.kind {
        ExprKind::Field(_, field) => (Some(field.name), None),
        ExprKind::Path(QPath::Resolved(_, path)) => (path.segments.last().map(|segment| segment.ident.name), None),
        ExprKind::MethodCall(method, receiver, ..) => (Some(method.ident.name), Some(receiver)),
        ExprKind::Unary(UnOp::Deref, inner) | ExprKind::AddrOf(_, _, inner) => (None, Some(inner)),
        _ => (None, None),
    };
    name.filter(|&name| names_a_generation(name))
        .or_else(|| inner.and_then(generation_name))
}

fn is_one(expr: &Expr<'_>) -> bool {
    matches!(expr.kind, ExprKind::Lit(literal) if matches!(literal.node, LitKind::Int(value, _) if value.get() == 1))
}

fn has_fewer_than_64_bits(ty: Ty<'_>) -> bool {
    matches!(
        ty.peel_refs().kind(),
        ty::Uint(UintTy::U8 | UintTy::U16 | UintTy::U32) | ty::Int(IntTy::I8 | IntTy::I16 | IntTy::I32)
    )
}

impl<'tcx> LateLintPass<'tcx> for CounterLints {
    fn check_expr(&mut self, cx: &LateContext<'tcx>, expr: &'tcx Expr<'tcx>) {
        let counted = match expr.kind {
            ExprKind::AssignOp(operator, counted, step) if operator.node == AssignOpKind::AddAssign && is_one(step) => {
                counted
            }
            ExprKind::Binary(operator, counted, step) if operator.node == BinOpKind::Add && is_one(step) => counted,
            ExprKind::MethodCall(method, counted, [step], _)
                if method.ident.name.as_str() == "wrapping_add" && is_one(step) =>
            {
                counted
            }
            _ => return,
        };
        let Some(name) = generation_name(counted) else {
            return;
        };
        let ty = cx.typeck_results().expr_ty(counted);
        if !has_fewer_than_64_bits(ty) {
            return;
        }
        emit_with_reason_check(
            cx,
            &mut self.reported_attributes,
            RAW_GENERATION_COUNTER,
            expr.hir_id,
            expr.span,
            format!(
                "'{name}' is counted by hand in the bits of '{}'; use ak::GenerationCounter or \
                 ak::SmallGenerationCounter",
                ty.peel_refs()
            ),
        );
    }
}
