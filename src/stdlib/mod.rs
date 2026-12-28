//! Standard library opaque resources. Native code uses the C ABI directly.
//! Interpreter snapshots share the same allocation until their last reference dies.
mod dispatch;
pub(crate) use dispatch::{json_field, Resources};

use crate::{ast::TypeExpr, backend::jit_rt, runtime::Value};
use std::{
    ffi::{c_void, CString},
    sync::Arc,
};

pub(crate) fn module_source(name: &str) -> Option<&'static str> {
    match name {
        "std_ffi" => Some(include_str!("std_ffi.ax")),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resource {
    KvCache,
    Gguf,
    HttpRouter,
    Tokenizer,
    JsonDoc,
}

impl Resource {
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "KvCache" => Some(Self::KvCache),
            "Gguf" => Some(Self::Gguf),
            "HttpRouter" => Some(Self::HttpRouter),
            "Tokenizer" => Some(Self::Tokenizer),
            "JsonDoc" => Some(Self::JsonDoc),
            _ => None,
        }
    }
    pub fn constructor(receiver: &str, method: &str) -> Option<Self> {
        match (receiver, method) {
            ("Json", "parse") => Some(Self::JsonDoc),
            ("Gguf", "open") => Some(Self::Gguf),
            ("KvCache" | "Gguf" | "HttpRouter" | "Tokenizer", "new") => Self::named(receiver),
            _ => None,
        }
    }
    pub(crate) fn result_type(self, method: &str) -> Option<TypeExpr> {
        use TypeExpr::*;
        if let Some(name) = self.owned_result(method) {
            return Some(Named(name.into()));
        }
        Some(match (self, method) {
            (Self::KvCache, "append")
            | (Self::Gguf, "add_tensor" | "add_q4_tensor" | "set_meta_u64")
            | (Self::HttpRouter, "route" | "route_method" | "route_fn") => Unit,
            (Self::Gguf, "save") | (Self::JsonDoc, "is_valid" | "has" | "get_bool") => Bool,
            (Self::KvCache | Self::JsonDoc, "len")
            | (Self::Gguf, "count" | "get_meta_u64")
            | (Self::Tokenizer, "add_token" | "vocab_size")
            | (Self::HttpRouter, "serve" | "serve_async") => U64,
            (Self::JsonDoc, "get_u64") => Tainted(Box::new(U64)),
            (Self::JsonDoc, "get_str") => Tainted(Box::new(Str)),
            (Self::Tokenizer, "decode") => Str,
            _ => return None,
        })
    }

    pub fn owned_result(self, method: &str) -> Option<&'static str> {
        match (self, method) {
            (Self::KvCache, "attend") | (Self::Gguf, "get_tensor") => Some("Tensor"),
            (Self::Tokenizer, "encode") => Some("Vec"),
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct Handle {
    kind: Resource,
    addr: usize,
}

impl Handle {
    pub(crate) fn construct(kind: Resource, method: &str, args: &[Value]) -> Arc<Self> {
        let string = || match args.first() {
            Some(Value::Str(s)) => CString::new(s.as_str()).unwrap_or_default(),
            _ => CString::default(),
        };
        let dim = |i: usize| args.get(i).and_then(Value::as_i128).unwrap_or(64) as u64;
        let ptr = unsafe {
            match kind {
                Resource::KvCache => jit_rt::axiom_kv_new(dim(0), dim(1)),
                Resource::Gguf if method == "open" => jit_rt::axiom_gguf_open(string().as_ptr()),
                Resource::Gguf => jit_rt::axiom_gguf_new(),
                Resource::HttpRouter => jit_rt::axiom_http_router_new(),
                Resource::JsonDoc => jit_rt::axiom_json_parse(string().as_ptr()),
                Resource::Tokenizer => jit_rt::axiom_tokenizer_new(),
            }
        };
        Arc::new(Self {
            kind,
            addr: ptr as usize,
        })
    }
    pub(crate) fn addr(&self) -> usize {
        self.addr
    }
    pub(crate) fn kind(&self) -> Resource {
        self.kind
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if self.addr == 0 {
            return;
        }
        let release = match self.kind {
            Resource::KvCache => jit_rt::axiom_kv_drop,
            Resource::HttpRouter => jit_rt::axiom_http_router_drop,
            Resource::Gguf => jit_rt::axiom_gguf_drop,
            Resource::Tokenizer => jit_rt::axiom_tokenizer_drop,
            Resource::JsonDoc => jit_rt::axiom_json_doc_drop,
        };
        unsafe { release(self.addr as *mut c_void) }
    }
}

// Interpreter aliases (including trace snapshots) share a single release flag.
// Only malloc can create a foreign allocation, never an integer supplied by Axiom.
#[derive(Debug)]
pub struct ForeignPtr(std::sync::atomic::AtomicPtr<c_void>);

impl PartialEq for ForeignPtr {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl ForeignPtr {
    pub(crate) fn allocate(bytes: usize) -> Arc<Self> {
        extern "C" {
            fn malloc(size: usize) -> *mut c_void;
        }
        Arc::new(Self(std::sync::atomic::AtomicPtr::new(unsafe {
            malloc(bytes)
        })))
    }

    pub(crate) fn release(&self) {
        extern "C" {
            fn free(ptr: *mut c_void);
        }
        let ptr = self
            .0
            .swap(std::ptr::null_mut(), std::sync::atomic::Ordering::AcqRel);
        unsafe {
            free(ptr);
        }
    }
}

impl Drop for ForeignPtr {
    fn drop(&mut self) {
        self.release();
    }
}
