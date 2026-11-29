//! Structured ABI call metadata for tracing and fault injection.

use crate::abi::RemoteInfo;

/// Borrowed values whose lifetimes cover one synchronous ABI call.
pub enum Argument<'a> {
    Text(Option<&'a str>),
    Int(i64),
    Uint(u64),
    Bool(bool),
    Handle(Option<usize>),
    Info(Option<&'a RemoteInfo>),
}

/// An ABI call and its named, safe arguments.
pub struct Call<'a> {
    pub name: &'static str,
    pub arguments: &'a [(&'static str, Argument<'a>)],
}
