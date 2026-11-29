//! Built-in function compilation helpers.
//!
//! Each `compile_*` function handles a specific built-in function call
//! (print, assert, len, string ops, math, IO, JSON, HTTP, channels, etc.).

mod array_ops;
mod concurrency;
mod control_flow;
mod core_ops;
mod hashmap;
mod io_fs;
mod math_time;
mod net_json;
mod sqlite;
mod string_ops;

pub(crate) use array_ops::*;
pub(crate) use concurrency::*;
pub(crate) use control_flow::*;
pub(crate) use core_ops::*;
pub(crate) use hashmap::*;
pub(crate) use io_fs::*;
pub(crate) use math_time::*;
pub(crate) use net_json::*;
pub(crate) use sqlite::*;
pub(crate) use string_ops::*;

/// Lower an integer argument to the native runtime's 64-bit ABI.
fn compile_i64_arg<M: cranelift_module::Module>(
    cx: &mut crate::Ctx<'_, M>,
    arg: &turbo_ast::Spanned<turbo_ast::Expr>,
) -> Result<cranelift::prelude::Value, crate::CodegenError> {
    let (value, ty) = crate::compile_expr(cx, arg)?.ok_or_else(|| crate::CodegenError {
        code: turbo_ast::ErrorCode::E0400,
        message: "expected an integer argument, found unit".to_string(),
    })?;
    Ok(crate::value_to_slot(cx, value, &ty))
}
