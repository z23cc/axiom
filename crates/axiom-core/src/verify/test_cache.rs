//! Unison-inspired content-addressed caching for deterministic pure `test "..."` blocks
//! and pure documentation tests (`axiom doc --test`).
//!
//! A test is eligible for caching only when Tier 0 statically confirms that the test body
//! and everything it transitively calls perform zero host effects (no `Fs`, `Net`, `Clock`,
//! `Io`, `Console`, `Env`, `Gpu`, `Out`, `Mem`, `Arena`, `Task`, `AuditLog`, `Db`, or `Ffi`),
//! zero `extern fn` FFI calls, and zero concurrent spawns or tier RPCs. Cached pass records
//! are keyed by `(engine_tag, digest)` using α-equivalent transitive AST digests
//! (`fn_key::test_keys`) and sealed with the per-user HMAC key (`solver::cache_key`) so
//! tampered or cross-build entries are rejected.

use crate::ast::*;
use crate::check::check_module;
use crate::frontend::fn_key::{Digest, item_keys};
use crate::util::sha256::{sha256_bytes, to_hex};
use crate::verify::builtins::builtin_effects;
use crate::verify::effects::collect_block_calls;
use crate::verify::incremental::resolve_proof_cache_dir;
use crate::verify::smt::index::{Node, walk_block};
use crate::verify::solver::cache_key;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

const TEST_CACHE_FILE: &str = "test_cache.tsv";
const EVAL_CACHE_FILE: &str = "eval_cache.tsv";
const MAX_ENTRIES: usize = 2048;
static TEST_CACHE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn test_cache_header() -> String {
    format!("axiom-test-cache\t{}", crate::build_id())
}

fn eval_cache_header() -> String {
    format!("axiom-eval-cache\t{}", crate::build_id())
}

fn test_cache_seal(payload: &str) -> Option<String> {
    cache_key::seal(payload.as_bytes()).map(|seal| to_hex(&seal))
}

fn block_has_impure_construct(block: &Block) -> bool {
    let mut impure = false;
    walk_block(block, &mut |node| {
        if matches!(
            node,
            Node::Stmt(Stmt::Spawn { .. }) | Node::Expr(Expr::TierRpc { .. })
        ) {
            impure = true;
        }
    });
    impure
}

fn reaches_extern_or_impure_construct(module: &Module, entry: &Block) -> bool {
    if block_has_impure_construct(entry) {
        return true;
    }
    let externs: BTreeSet<&str> = module
        .items
        .iter()
        .filter_map(|item| match item {
            Item::ExternFn(ef) => Some(ef.name.as_str()),
            _ => None,
        })
        .collect();
    let mut fn_blocks: BTreeMap<String, Vec<&Block>> = BTreeMap::new();
    for item in &module.items {
        match item {
            Item::Fn(f) => {
                fn_blocks.entry(f.name.clone()).or_default().push(&f.body);
            }
            Item::Impl(im) => {
                for m in &im.methods {
                    fn_blocks.entry(m.name.clone()).or_default().push(&m.body);
                    fn_blocks
                        .entry(format!("{}.{}", im.target_ty, m.name))
                        .or_default()
                        .push(&m.body);
                }
            }
            _ => {}
        }
    }

    let mut queue = VecDeque::new();
    let mut visited = BTreeSet::new();
    let enqueue_block = |blk: &Block, q: &mut VecDeque<String>, vis: &mut BTreeSet<String>| {
        let mut calls = BTreeSet::new();
        collect_block_calls(blk, &mut calls);
        for c in calls {
            let name = c.strip_prefix("fn:").unwrap_or(&c);
            if vis.insert(name.to_owned()) {
                q.push_back(name.to_owned());
            }
        }
    };
    enqueue_block(entry, &mut queue, &mut visited);

    while let Some(callee) = queue.pop_front() {
        if externs.contains(callee.as_str()) {
            return true;
        }
        let method_tail = callee.rsplit_once('.').map(|(_, m)| m);
        for lookup in std::iter::once(callee.as_str()).chain(method_tail) {
            if let Some(blocks) = fn_blocks.get(lookup) {
                for &blk in blocks {
                    if block_has_impure_construct(blk) {
                        return true;
                    }
                    enqueue_block(blk, &mut queue, &mut visited);
                }
            }
        }
    }
    false
}

/// Returns `true` iff `block` (in `origin` module) and everything it transitively invokes
/// have zero host effects, zero `extern fn` FFI calls, and zero `spawn`/`TierRpc` nodes.
pub fn is_deterministic_pure_block(
    module: &Module,
    origin: Option<&str>,
    block: &Block,
    span: Span,
) -> bool {
    if reaches_extern_or_impure_construct(module, block) {
        return false;
    }
    let built_in = builtin_effects();
    // Only user-defined in-memory tables are allowed; all built-in host effects are disallowed.
    let tables: Vec<String> = module
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Table(t) if !built_in.contains(t.name.as_str()) => Some(t.name.clone()),
            _ => None,
        })
        .collect();
    let mut normalized = block.clone();
    if let Some(last) = normalized.tail.take() {
        let last_span = last.span();
        normalized.stmts.push(Stmt::ExprStmt {
            expr: *last,
            span: last_span,
        });
    }
    let mod_name = origin.unwrap_or(&module.name);
    let mut probe_fn = FnDef::of_body("$pure_test_probe".into(), mod_name, normalized, span);
    probe_fn.uses = tables;
    let mut probe = module.clone();
    probe.items.push(Item::Fn(probe_fn));
    let diags = check_module(&probe).diagnostics;
    !diags.iter().any(|d| {
        matches!(
            d.code.as_str(),
            "UNDECLARED_EFFECT" | "PURE_EFFECT_VIOLATION" | "CALLBACK_EFFECT"
        )
    })
}

/// Returns `true` iff `test` and all items it transitively invokes have zero host effects
/// and zero `extern fn` FFI calls, guaranteeing identical deterministic behavior on every run.
pub fn is_deterministic_pure_test(module: &Module, test: &TestDef) -> bool {
    is_deterministic_pure_block(module, test.origin_module.as_deref(), &test.body, test.span)
}

/// Computes an α-equivalent content-addressed digest for a doctest fence against a module.
pub fn doctest_key(
    module: &Module,
    origin: &str,
    mode: &str,
    expected: Option<&str>,
    line_pin: usize,
    body: &str,
) -> Digest {
    let mut buf = Vec::with_capacity(256 + body.len());
    buf.extend_from_slice(b"axiom-doctest-v1\0");
    buf.extend_from_slice(origin.as_bytes());
    buf.push(0);
    buf.extend_from_slice(mode.as_bytes());
    buf.push(0);
    if let Some(exp) = expected {
        buf.push(1);
        buf.extend_from_slice(exp.as_bytes());
    } else {
        buf.push(0);
    }
    buf.push(0);
    buf.extend_from_slice(&(line_pin as u64).to_le_bytes());
    buf.extend_from_slice(body.as_bytes());
    buf.push(0);
    // Include α-normalized digest of every item in the workspace module so unrelated
    // α-renames stay cached while any semantic change or compile error invalidates.
    for key in item_keys(module) {
        buf.extend_from_slice(&key.digest);
    }
    buf.extend_from_slice(&(module.visibility_violations.len() as u64).to_le_bytes());
    sha256_bytes(&buf)
}

/// Sealed, content-addressed disk cache of passed deterministic pure tests & doctests.
#[derive(Debug, Default, Clone)]
pub struct TestCache {
    /// `(engine_tag, test_key_hex)` -> test name (for diagnostics/inspection)
    passed: BTreeMap<(String, String), String>,
    dirty: bool,
}

impl TestCache {
    pub fn load_from_dir(root_dir: &Path) -> Self {
        let dir = resolve_proof_cache_dir(root_dir);
        let mut cache = Self::default();
        let cache_file = dir.join(".axiom").join(TEST_CACHE_FILE);
        let Ok(mut text) = fs::read_to_string(cache_file) else {
            return cache;
        };
        let header = test_cache_header();
        let Some(rest) = text
            .strip_prefix(header.as_str())
            .and_then(|s| s.strip_prefix('\n'))
        else {
            return cache;
        };
        let Some((seal, _)) = rest.split_once('\n') else {
            return cache;
        };
        let seal = seal.to_owned();
        let start = header.len() + 1;
        text.replace_range(start..start + seal.len() + 1, "");
        if test_cache_seal(&text).as_deref() != Some(seal.as_str()) {
            return cache;
        }
        for line in text[start..].lines() {
            let mut parts = line.splitn(3, '\t');
            if let (Some(engine), Some(hash), Some(name)) =
                (parts.next(), parts.next(), parts.next())
                && !engine.is_empty()
                && hash.len() == 64
            {
                cache
                    .passed
                    .insert((engine.to_owned(), hash.to_owned()), name.to_owned());
            }
        }
        cache
    }

    pub fn is_passed(&self, engine_tag: &str, key: &Digest) -> bool {
        let hex = to_hex(key);
        self.passed.contains_key(&(engine_tag.to_owned(), hex))
    }

    pub fn record_passed(&mut self, engine_tag: &str, key: &Digest, name: &str) {
        let hex = to_hex(key);
        let k = (engine_tag.to_owned(), hex);
        let clean = name.replace(['\t', '\n', '\r'], " ");
        if self.passed.get(&k).map(String::as_str) != Some(clean.as_str()) {
            if self.passed.len() >= MAX_ENTRIES
                && let Some(first) = self.passed.keys().next().cloned()
            {
                self.passed.remove(&first);
            }
            self.passed.insert(k, clean);
            self.dirty = true;
        }
    }

    pub fn len(&self) -> usize {
        self.passed.len()
    }

    pub fn is_empty(&self) -> bool {
        self.passed.is_empty()
    }

    pub fn persist_changes(&mut self, root_dir: &Path) {
        if !self.dirty {
            return;
        }
        let dir = resolve_proof_cache_dir(root_dir).join(".axiom");
        if fs::create_dir_all(&dir).is_err() {
            return;
        }
        let mut entries = format!("{}\n", test_cache_header());
        let start = entries.len();
        for ((engine, hash), name) in &self.passed {
            let _ = writeln!(entries, "{engine}\t{hash}\t{name}");
        }
        let Some(seal) = test_cache_seal(&entries) else {
            return;
        };
        entries.insert_str(start, &format!("{seal}\n"));
        let seq = TEST_CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(
            ".{TEST_CACHE_FILE}.{}.{}.tmp",
            std::process::id(),
            seq
        ));
        if fs::write(&tmp, entries).is_ok() {
            let dst = dir.join(TEST_CACHE_FILE);
            if fs::rename(&tmp, &dst).is_ok() {
                self.dirty = false;
            } else {
                let _ = fs::remove_file(&tmp);
            }
        }
    }
}

/// Cached result of a deterministic pure watch / eval expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalCacheEntry {
    pub ty: String,
    pub value: String,
}

/// Sealed, content-addressed cache of pure expression evaluations (`axiom eval` / LSP `//>` / MCP `axiom_eval`).
#[derive(Debug, Default, Clone)]
pub struct EvalCache {
    entries: BTreeMap<String, EvalCacheEntry>,
    dirty: bool,
}

impl EvalCache {
    pub fn load_from_dir(root_dir: &Path) -> Self {
        let dir = resolve_proof_cache_dir(root_dir);
        let mut cache = Self::default();
        let cache_file = dir.join(".axiom").join(EVAL_CACHE_FILE);
        let Ok(mut text) = fs::read_to_string(cache_file) else {
            return cache;
        };
        let header = eval_cache_header();
        let Some(rest) = text
            .strip_prefix(header.as_str())
            .and_then(|s| s.strip_prefix('\n'))
        else {
            return cache;
        };
        let Some((seal, _)) = rest.split_once('\n') else {
            return cache;
        };
        let seal = seal.to_owned();
        let start = header.len() + 1;
        text.replace_range(start..start + seal.len() + 1, "");
        if test_cache_seal(&text).as_deref() != Some(seal.as_str()) {
            return cache;
        }
        for line in text[start..].lines() {
            let Some((hash, payload)) = line.split_once('\t') else {
                continue;
            };
            if hash.len() != 64 {
                continue;
            }
            if let Some(crate::json::Value::Object(map)) = crate::json::parse(payload)
                && let (
                    Some(crate::json::Value::String(ty)),
                    Some(crate::json::Value::String(value)),
                ) = (map.get("ty"), map.get("value"))
            {
                cache.entries.insert(
                    hash.to_owned(),
                    EvalCacheEntry {
                        ty: ty.clone(),
                        value: value.clone(),
                    },
                );
            }
        }
        cache
    }

    pub fn get(&self, key: &Digest) -> Option<&EvalCacheEntry> {
        self.entries.get(&to_hex(key))
    }

    pub fn record(&mut self, key: &Digest, ty: &str, value: &str) {
        let hex = to_hex(key);
        let next = EvalCacheEntry {
            ty: ty.to_owned(),
            value: value.to_owned(),
        };
        if self.entries.get(&hex) != Some(&next) {
            if self.entries.len() >= MAX_ENTRIES
                && let Some(first) = self.entries.keys().next().cloned()
            {
                self.entries.remove(&first);
            }
            self.entries.insert(hex, next);
            self.dirty = true;
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn persist_changes(&mut self, root_dir: &Path) {
        if !self.dirty {
            return;
        }
        let dir = resolve_proof_cache_dir(root_dir).join(".axiom");
        if fs::create_dir_all(&dir).is_err() {
            return;
        }
        let mut out = format!("{}\n", eval_cache_header());
        let start = out.len();
        for (hash, entry) in &self.entries {
            let _ = writeln!(
                out,
                "{hash}\t{{\"ty\":{},\"value\":{}}}",
                crate::json::esc(&entry.ty),
                crate::json::esc(&entry.value)
            );
        }
        let Some(seal) = test_cache_seal(&out) else {
            return;
        };
        out.insert_str(start, &format!("{seal}\n"));
        let seq = TEST_CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(
            ".{EVAL_CACHE_FILE}.{}.{}.tmp",
            std::process::id(),
            seq
        ));
        if fs::write(&tmp, out).is_ok() {
            let dst = dir.join(EVAL_CACHE_FILE);
            if fs::rename(&tmp, &dst).is_ok() {
                self.dirty = false;
            } else {
                let _ = fs::remove_file(&tmp);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frontend::fn_key::test_keys;
    use crate::parser::parse_module;

    #[test]
    fn distinguishes_pure_and_effectful_tests_and_preserves_alpha_equivalence() {
        let src_a = r#"module tc
            extern fn c_rand() -> u64;
            fn leaf_ffi() -> u64 uses { Ffi } { c_rand() }
            fn wrap_ffi() -> u64 uses { Ffi } { leaf_ffi() }
            fn add(x: u64, y: u64) -> u64 { x + y }
            fn touch() -> u64 uses { Console } { Console.print("hi"); 1 }
            test "pure math" { assert_eq(add(2, 3), 5); }
            test "console print" { assert_eq(touch(), 1); }
            test "deep ffi" { assert_eq(wrap_ffi(), 1); }
        "#;
        let src_b = r#"module tc
            extern fn c_rand() -> u64;
            fn leaf_ffi() -> u64 uses { Ffi } { c_rand() }
            fn wrap_ffi() -> u64 uses { Ffi } { leaf_ffi() }
            fn add(lhs: u64, rhs: u64) -> u64 { lhs + rhs }
            fn touch() -> u64 uses { Console } { Console.print("hi"); 1 }
            fn unrelated() -> u64 { 999 }
            test "pure math" { assert_eq(add(2, 3), 5); }
            test "console print" { assert_eq(touch(), 1); }
            test "deep ffi" { assert_eq(wrap_ffi(), 1); }
        "#;
        let ma = parse_module(src_a).unwrap();
        let mb = parse_module(src_b).unwrap();
        let tests_a: Vec<&TestDef> = ma
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Test(t) => Some(t),
                _ => None,
            })
            .collect();
        assert!(is_deterministic_pure_test(&ma, tests_a[0]));
        assert!(!is_deterministic_pure_test(&ma, tests_a[1]));
        assert!(!is_deterministic_pure_test(&ma, tests_a[2]));

        let ka = test_keys(&ma);
        let kb = test_keys(&mb);
        assert_eq!(
            ka[0].key, kb[0].key,
            "α-rename + unrelated fn keeps test key"
        );

        // Changing helper body MUST change the test key!
        let src_c = src_a.replace("x + y", "x + y + 0");
        let mc = parse_module(&src_c).unwrap();
        assert_ne!(ka[0].key, test_keys(&mc)[0].key);
    }
}
