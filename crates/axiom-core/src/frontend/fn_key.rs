//! Cache keys for per-function results: machine code and proofs.
//!
//! A cached result may be reused only while everything it was computed from is unchanged.
//! Picking those inputs by hand is how a changed struct field or helper body slips through
//! and an old result comes back. Here nothing is picked by hand:
//!
//! - `Hash` is derived on the AST, so a key covers every field of a node.
//! - Every string hashed on the way is looked up in the module's symbol table. The compiler
//!   and the checker reach other items only by name, so each item a function can reach is in
//!   its key. A string that only looks like a symbol costs at most a needless recompile.
//! - A mentioned item counts with all the items it mentions in turn.
//! - Which of two items with one name a mention means depends on their order, so an item's
//!   rank among them is part of its digest.
//!
//! What a function contributes to its *callers* is a summary, so editing a body leaves the
//! callers cached whenever they cannot see that body.

mod alpha;

use crate::ast::*;
use crate::util::sha256::sha256_bytes;
use crate::verify::effects::{CallGraph, changed_takes, collect_expr_calls};
use crate::verify::smt::index::{Node, walk_block};
use crate::verify::smt::with_own_drop;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};

/// Large enough for the readers of numbers in `std_result`.
const MAX_OPENED_NODES: usize = 72;

/// The size of `f` if its callers contain its body. Their cached code then depends on the body, so
/// `codegen_keys` asks here too.
pub fn opened_size(f: &FnDef, is_enum: impl Fn(&str) -> bool) -> Option<usize> {
    let on_enum = |ty: &TypeExpr| {
        matches!(
            crate::opt::generic_types::unlabelled(ty),
            TypeExpr::Named(name) | TypeExpr::Typestate(name, _) if is_enum(&name)
        )
    };
    if !(on_enum(&f.ret_ty) || f.params.iter().any(|p| on_enum(&p.ty)))
        || f.memo
        || f.fast_math
        || f.reactive
        || f.tier == Tier::Gpu
        || !f.type_params.is_empty()
        || f.origin_module.as_deref() == Some("<stdlib>/std_bytes")
    {
        return None;
    }
    let mut size = 0;
    let mut fits = true;
    walk_block(&f.body, &mut |node| {
        size += 1;
        fits &= match node {
            Node::Stmt(Stmt::ParFor { .. } | Stmt::Parallel { .. } | Stmt::Spawn { .. }) => false,
            Node::Expr(Expr::Call { callee, .. }) => callee != &f.name,
            Node::Expr(
                Expr::TableIndex { .. }
                | Expr::Handle { .. }
                | Expr::Closure { .. }
                | Expr::TierRpc { .. },
            ) => false,
            _ => true,
        };
    });
    (fits && size <= MAX_OPENED_NODES).then_some(size)
}

pub type Digest = [u8; 32];

pub struct FnKey<'a> {
    pub name: &'a str,
    /// Changes when the result of compiling or checking this function can change.
    pub key: Digest,
    /// Changes when the results of its callers can change.
    pub summary: Digest,
    /// Other functions named directly in the signature, contract or body.
    pub callees: Vec<&'a str>,
}

/// Purely structural α-equivalent digest of a function (independent of both the function's own
/// name and all locally bound parameter/variable names, inspired by Unison content addressing).
pub fn alpha_fn_digest(f: &FnDef) -> Digest {
    let symbols = Symbols::default();
    let mut h = KeyHasher::new(&symbols);
    alpha::hash_fn_alpha(f, false, &mut h);
    h.into_parts().0
}

/// Keys for machine code, one per function in module order. A caller's code depends on a
/// callee's signature and purity, and on the body of a callee that it contains.
pub fn codegen_keys(m: &Module, is_pure: impl Fn(&str) -> bool) -> Vec<FnKey<'_>> {
    let enums = m.items.iter().filter_map(|item| match item {
        Item::Typestate(t) => Some(t.name.as_str()),
        _ => None,
    });
    let enums: HashSet<_> = enums.collect();
    fn_keys(m, |f, h| {
        let mut scope = alpha::hash_fn_header_alpha(f, true, h);
        if opened_size(f, |name| enums.contains(name)).is_some() {
            alpha::hash_block_alpha(&f.body, &mut scope, h);
        }
        is_pure(&f.name).hash(h);
        None
    })
}

/// Keys for proofs, one per function in module order. The checker uses a callee's contract, or
/// inlines its body if it has none. For `decreases` it follows the calls of the whole module.
pub(crate) fn proof_keys(m: &Module) -> Vec<FnKey<'_>> {
    let mut keys = contract_keys(m);
    let fns = m.items.iter().filter_map(|item| match item {
        Item::Fn(f) => Some(f),
        _ => None,
    });
    let ending = keys.iter_mut().zip(fns);
    let mut ending = ending.filter(|(_, f)| f.decreases.is_some()).peekable();
    if ending.peek().is_some() {
        let module = module_digest(m);
        let mut scratch = DigestBuffer::default();
        ending.for_each(|(key, _)| key.key = scratch.combine([key.key], [module].into_iter()));
    }
    // Whether a call in a clause ends, whether a function changes a value that it takes, and which
    // types run code when a generic function drops them, depend on bodies that the function under
    // proof does not name. Most modules have none of these, and then no key changes.
    let own_drops: Vec<_> = with_own_drop(m).into_iter().collect();
    let from_bodies = [
        endless_in_clauses(m),
        changed_takes(m).join(" "),
        own_drops.join(" "),
    ];
    if from_bodies.iter().any(|names| !names.is_empty()) {
        let digests = from_bodies.map(|names| sha256_bytes(names.as_bytes()));
        let mut scratch = DigestBuffer::default();
        for key in &mut keys {
            key.key = scratch.combine([key.key], digests.into_iter());
        }
    }
    keys
}

/// The names of the functions that a clause calls and that need not end.
fn endless_in_clauses(m: &Module) -> String {
    let mut has_call = false;
    let mut look = |clause: &Expr| {
        let mut calls = BTreeSet::new();
        collect_expr_calls(clause, &mut calls);
        has_call |= !calls.is_empty();
    };
    for item in &m.items {
        let fns = match item {
            Item::Fn(f) => std::slice::from_ref(f),
            Item::Impl(i) => &i.methods[..],
            Item::TypeAlias(t) => {
                look(&t.predicate);
                continue;
            }
            _ => continue,
        };
        for f in fns {
            f.requires.iter().chain(&f.ensures).for_each(&mut look);
            walk_block(&f.body, &mut |part| {
                if let Node::Stmt(Stmt::While { invariants, .. }) = part {
                    invariants.iter().for_each(&mut look);
                }
            });
        }
    }
    if !has_call {
        return String::new();
    }
    let graph = CallGraph::build(m);
    let names: Vec<_> = graph.endless_in_clauses().into_iter().collect();
    names.join(" ")
}

/// A digest of everything that `m` says.
pub fn module_digest(m: &Module) -> Digest {
    let symbols = Symbols::default();
    let mut h = KeyHasher::new(&symbols);
    m.hash(&mut h);
    h.into_parts().0
}

pub struct ItemKey {
    /// Changes with the item and with every item that it can reach.
    pub digest: Digest,
    /// The items that this one names, with itself if it has a name.
    pub mentions: Vec<usize>,
}

fn item_summaries(m: &Module) -> Vec<Summary> {
    let symbols = Symbols::new(m);
    let summarize = |(item, ranks): (&Item, &Vec<usize>)| {
        let mut h = KeyHasher::new(&symbols);
        ranks.hash(&mut h);
        alpha::hash_item_alpha(item, &mut h);
        let (digest, mentions) = h.into_parts();
        Summary {
            digest,
            mentions,
            full_function: None,
        }
    };
    m.items.iter().zip(&symbols.ranks).map(summarize).collect()
}

/// Content-addressed key for one `test "..."` block in module order.
pub struct TestKey<'a> {
    pub name: &'a str,
    /// α-equivalent digest covering this test and every item it transitively reaches.
    pub key: Digest,
}

/// One key per `test "..."` block in module order.
/// Unrelated functions and α-equivalent local renames leave a test's key unchanged.
pub fn test_keys(m: &Module) -> Vec<TestKey<'_>> {
    let keys = item_keys(m);
    m.items
        .iter()
        .zip(keys)
        .filter_map(|(item, item_key)| match item {
            Item::Test(t) => Some(TestKey {
                name: &t.name,
                key: item_key.digest,
            }),
            _ => None,
        })
        .collect()
}

/// One key per item in module order.
pub fn item_keys(m: &Module) -> Vec<ItemKey> {
    let summaries = item_summaries(m);
    let digests = reachable_digests(&summaries);
    let keys = digests.into_iter().zip(summaries);
    keys.map(|(digest, Summary { mentions, .. })| ItemKey { digest, mentions })
        .collect()
}

fn contract_keys(m: &Module) -> Vec<FnKey<'_>> {
    fn_keys(m, |f, h| {
        if f.requires.is_empty() && f.ensures.is_empty() {
            // Rust can hash a rank slice via write(bytes). It may name a symbol
            // (e.g. an inherent impl's empty trait name) absent from the body.
            let reuse = h.mentions.len() == h.symbols.ambient.len();
            let start = h.bytes.len();
            alpha::hash_fn_alpha(f, true, h);
            reuse.then(|| sha256_bytes(&h.bytes[start..]))
        } else {
            alpha::hash_fn_header_alpha(f, true, h);
            None
        }
    })
}

/// Destructured so that a new `FnDef` field cannot be left out by accident.
pub(crate) fn hash_without_body(f: &FnDef, h: &mut impl std::hash::Hasher) {
    let FnDef {
        tier,
        reactive,
        memo,
        fast_math,
        is_drop_glue: _,
        is_priv,
        origin_module,
        name,
        type_params,
        type_bounds,
        effect_params,
        params,
        ret_ty,
        uses,
        fails,
        requires,
        ensures_bind,
        ensures,
        decreases,
        body: _,
        span: _,
    } = f;
    (
        tier,
        reactive,
        memo,
        fast_math,
        is_priv,
        origin_module,
        name,
    )
        .hash(h);
    (
        type_params,
        type_bounds,
        effect_params,
        params,
        ret_ty,
        uses,
        fails,
    )
        .hash(h);
    (requires, ensures_bind, ensures, decreases).hash(h);
}

#[test]
fn proof_body_dependencies_exclude_mentions_from_the_rank() {
    let m = crate::parser::parse_module(
        "module demo
         struct X { x: u64 }
         impl X { fn get(self) -> u64 { self.x } }
         fn main() -> u64 { 42 }",
    )
    .unwrap();
    let separate = fn_keys(&m, |f, h| {
        alpha::hash_fn_alpha(f, true, h);
        None
    });
    assert_eq!(proof_keys(&m)[0].key, separate[0].key);
}

#[test]
fn alpha_equivalence_ignores_local_and_param_names_but_preserves_semantics() {
    let a = crate::parser::parse_module(
        "module m
         struct Box2 { x: u64, y: u64 }
         fn calc(a: u64, b: u64) -> u64
             requires { a < 100, b < 100 }
             ensures |r| { r == a + b }
         {
             let mut acc = a;
             for i in 0..b { acc += 1; }
             let clo = |z| z + 0;
             let box2 = new Box2 { x: clo(acc), y: b };
             box2.x
         }",
    )
    .unwrap();
    let b = crate::parser::parse_module(
        "module m
         struct Box2 { x: u64, y: u64 }
         fn calc(lhs: u64, rhs: u64) -> u64
             requires { lhs < 100, rhs < 100 }
             ensures |out| { out == lhs + rhs }
         {
             let mut total = lhs;
             for step in 0..rhs { total += 1; }
             let id = |v| v + 0;
             let pair = new Box2 { x: id(total), y: rhs };
             pair.x
         }",
    )
    .unwrap();
    assert_eq!(proof_keys(&a)[0].key, proof_keys(&b)[0].key);
    assert_eq!(proof_keys(&a)[0].summary, proof_keys(&b)[0].summary);
    assert_eq!(
        codegen_keys(&a, |_| true)[0].key,
        codegen_keys(&b, |_| true)[0].key
    );
    assert_eq!(item_keys(&a)[1].digest, item_keys(&b)[1].digest);

    // Function rename still preserves purely structural `alpha_fn_digest`.
    let renamed = crate::parser::parse_module(
        "module m
         struct Box2 { x: u64, y: u64 }
         fn renamed_calc(p: u64, q: u64) -> u64
             requires { p < 100, q < 100 }
             ensures |ans| { ans == p + q }
         {
             let mut s = p;
             for k in 0..q { s += 1; }
             let f = |w| w + 0;
             let b2 = new Box2 { x: f(s), y: q };
             b2.x
         }",
    )
    .unwrap();
    let (Item::Fn(fa), Item::Fn(fr)) = (&a.items[1], &renamed.items[1]) else {
        unreachable!()
    };
    assert_eq!(alpha_fn_digest(fa), alpha_fn_digest(fr));

    // Distinct semantics MUST produce distinct digests: swapped operands, field names, shadowing.
    let swapped = crate::parser::parse_module(
        "module m
         fn sub(a: u64, b: u64) -> u64 { a - b }",
    )
    .unwrap();
    let swapped2 = crate::parser::parse_module(
        "module m
         fn sub(a: u64, b: u64) -> u64 { b - a }",
    )
    .unwrap();
    assert_ne!(proof_keys(&swapped)[0].key, proof_keys(&swapped2)[0].key);

    let field_x = crate::parser::parse_module(
        "module m
         struct P { x: u64, y: u64 }
         fn get(p: P) -> u64 { p.x }",
    )
    .unwrap();
    let field_y = crate::parser::parse_module(
        "module m
         struct P { x: u64, y: u64 }
         fn get(p: P) -> u64 { p.y }",
    )
    .unwrap();
    assert_ne!(proof_keys(&field_x)[0].key, proof_keys(&field_y)[0].key);
}

struct Summary {
    digest: Digest,
    mentions: Vec<usize>,
    full_function: Option<Digest>,
}

fn fn_keys(
    m: &Module,
    summarize: impl Fn(&FnDef, &mut KeyHasher) -> Option<Digest>,
) -> Vec<FnKey<'_>> {
    let symbols = Symbols::new(m);
    let mut summaries = Vec::with_capacity(m.items.len());
    for (idx, item) in m.items.iter().enumerate() {
        let mut h = KeyHasher::new(&symbols);
        symbols.ranks[idx].hash(&mut h);
        let full_function = match item {
            Item::Fn(f) => summarize(f, &mut h),
            other => {
                alpha::hash_item_alpha(other, &mut h);
                None
            }
        };
        let (digest, mentions) = h.into_parts();
        summaries.push(Summary {
            digest,
            mentions,
            full_function,
        });
    }
    let reachable = reachable_digests(&summaries);

    let mut scratch = DigestBuffer::default();
    let mut keys = Vec::with_capacity(m.items.len());
    for (idx, (item, summary)) in m.items.iter().zip(summaries).enumerate() {
        let Item::Fn(f) = item else { continue };
        let (own, mentions) = if let Some(own) = summary.full_function {
            (own, summary.mentions)
        } else {
            let mut h = KeyHasher::new(&symbols);
            alpha::hash_fn_alpha(f, true, &mut h);
            h.into_parts()
        };
        let callees = mentions
            .iter()
            .filter_map(|&i| match &m.items[i] {
                Item::Fn(g) if i != idx => Some(g.name.as_str()),
                _ => None,
            })
            .collect();
        keys.push(FnKey {
            name: &f.name,
            key: scratch.combine([own], mentions.iter().map(|&i| reachable[i])),
            summary: reachable[idx],
            callees,
        });
    }
    keys
}

// Reuse the sorting and encoding storage across a whole graph traversal.
#[derive(Default)]
struct DigestBuffer {
    own: Vec<Digest>,
    deps: Vec<Digest>,
    bytes: Vec<u8>,
}

impl DigestBuffer {
    /// Order-independent digest of two groups. The count keeps the groups apart.
    fn combine(
        &mut self,
        own: impl IntoIterator<Item = Digest>,
        deps: impl Iterator<Item = Digest>,
    ) -> Digest {
        let Self {
            own: members,
            deps: edges,
            bytes,
        } = self;
        members.clear();
        edges.clear();
        bytes.clear();
        members.extend(own);
        edges.extend(deps);
        members.sort_unstable();
        edges.sort_unstable();
        edges.dedup();
        bytes.reserve(8 + 32 * (members.len() + edges.len()));
        bytes.extend_from_slice(&(members.len() as u64).to_le_bytes());
        for digest in members.iter().chain(edges.iter()) {
            bytes.extend_from_slice(digest);
        }
        sha256_bytes(bytes)
    }
}

#[test]
fn digest_buffer_keeps_groups_separate_across_reuse() {
    let mut buffer = DigestBuffer::default();
    for n in [4, 0, 1, 2, 0] {
        let members = [[3; 32], [1; 32], [1; 32], [2; 32]];
        let edges = [[5; 32], [4; 32], [4; 32], [6; 32]];
        let mut expected = (n as u64).to_le_bytes().to_vec();
        let mut sorted = members[..n].to_vec();
        sorted.sort();
        expected.extend(sorted.concat());
        for edge in edges[..n].iter().collect::<std::collections::BTreeSet<_>>() {
            expected.extend_from_slice(edge);
        }
        assert_eq!(
            buffer.combine(members[..n].iter().copied(), edges[..n].iter().copied()),
            sha256_bytes(&expected)
        );
    }
}

/// For each node, a digest of everything reachable from it. Nodes on a cycle share one.
///
/// Tarjan's algorithm finishes a cycle after all its successors. It keeps its own stack,
/// because a long call chain would overflow the native one.
fn reachable_digests(nodes: &[Summary]) -> Vec<Digest> {
    const UNSEEN: usize = usize::MAX;
    let mut order = vec![UNSEEN; nodes.len()];
    let mut low = vec![0; nodes.len()];
    let mut result: Vec<Option<Digest>> = vec![None; nodes.len()];
    let mut scratch = DigestBuffer::default();
    let mut open = Vec::new();
    let mut calls: Vec<(usize, usize)> = Vec::new();
    let mut next = 0;
    for root in 0..nodes.len() {
        if order[root] != UNSEEN {
            continue;
        }
        calls.push((root, 0));
        while let Some(&mut (v, ref mut edge)) = calls.last_mut() {
            if *edge == 0 {
                order[v] = next;
                low[v] = next;
                next += 1;
                open.push(v);
            }
            if let Some(&w) = nodes[v].mentions.get(*edge) {
                *edge += 1;
                if order[w] == UNSEEN {
                    calls.push((w, 0));
                } else if result[w].is_none() {
                    low[v] = low[v].min(order[w]);
                }
                continue;
            }
            calls.pop();
            if let Some(&(parent, _)) = calls.last() {
                low[parent] = low[parent].min(low[v]);
            }
            if low[v] == order[v] {
                let start = open.iter().rposition(|&w| w == v).expect("v is open");
                let cycle = &open[start..];
                let deps = cycle
                    .iter()
                    .flat_map(|&w| &nodes[w].mentions)
                    .filter_map(|&w| result[w]);
                let digest = scratch.combine(cycle.iter().map(|&w| nodes[w].digest), deps);
                for &w in cycle {
                    result[w] = Some(digest);
                }
                open.truncate(start);
            }
        }
    }
    result
        .into_iter()
        .map(|d| d.expect("every node is visited"))
        .collect()
}

/// Calls `visit` with every string of a part of a module: names, types and literals.
pub fn visit_strings(part: &impl Hash, visit: impl FnMut(&str)) {
    part.hash(&mut StringVisitor(visit));
}

struct StringVisitor<F>(F);

impl<F: FnMut(&str)> Hasher for StringVisitor<F> {
    fn finish(&self) -> u64 {
        unreachable!("only the strings are of interest")
    }

    fn write(&mut self, bytes: &[u8]) {
        if let Ok(text) = std::str::from_utf8(bytes) {
            (self.0)(text);
        }
    }

    fn write_u8(&mut self, _: u8) {}
}

/// The names under which other code can reach each item.
#[derive(Default)]
struct Symbols<'a> {
    by_name: HashMap<&'a str, Vec<usize>>,
    /// For each item and each of its names, how many earlier items have that name.
    ranks: Vec<Vec<usize>>,
    /// Items whose name does not split into plain tokens. Everything depends on them.
    ambient: Vec<usize>,
}

impl<'a> Symbols<'a> {
    fn new(m: &'a Module) -> Self {
        let mut symbols = Self {
            by_name: HashMap::new(),
            ranks: vec![Vec::new(); m.items.len()],
            ambient: Vec::new(),
        };
        for (idx, item) in m.items.iter().enumerate() {
            match item {
                Item::Struct(s) => symbols.add(&s.name, idx),
                Item::Table(t) => symbols.add(&t.name, idx),
                Item::Typestate(t) => symbols.add(&t.name, idx),
                Item::Effect(e) => {
                    symbols.add(&e.name, idx);
                    e.ops.iter().for_each(|op| symbols.add(&op.name, idx));
                }
                Item::Fn(f) => symbols.add(&f.name, idx),
                Item::ExternFn(f) => symbols.add(&f.name, idx),
                Item::TypeAlias(t) => symbols.add(&t.name, idx),
                Item::Trait(t) => {
                    symbols.add(&t.name, idx);
                    t.methods.iter().for_each(|f| symbols.add(&f.name, idx));
                }
                Item::Impl(i) => {
                    symbols.add(&i.trait_name, idx);
                    symbols.add(&i.target_ty, idx);
                    i.methods.iter().for_each(|f| symbols.add(&f.name, idx));
                }
                Item::Test(_) => {}
            }
        }
        symbols
    }

    fn add(&mut self, name: &'a str, idx: usize) {
        // An impl without a trait has an empty trait name.
        if name.is_empty() {
            return;
        }
        let namesakes = self.by_name.entry(name).or_default();
        self.ranks[idx].push(namesakes.len());
        namesakes.push(idx);
        if !name.chars().all(is_path_char) {
            self.ambient.push(idx);
        }
    }
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_path_char(c: char) -> bool {
    is_name_char(c) || c == ':' || c == '.'
}

/// Collects an injective encoding of what is hashed, plus the items its strings mention.
struct KeyHasher<'s> {
    symbols: &'s Symbols<'s>,
    bytes: Vec<u8>,
    mentions: Vec<usize>,
}

impl<'s> KeyHasher<'s> {
    fn new(symbols: &'s Symbols<'s>) -> Self {
        Self {
            symbols,
            bytes: Vec::with_capacity(512),
            mentions: symbols.ambient.clone(),
        }
    }

    fn into_parts(mut self) -> (Digest, Vec<usize>) {
        self.mentions.sort_unstable();
        self.mentions.dedup();
        (sha256_bytes(&self.bytes), self.mentions)
    }

    fn mention(&mut self, name: &str) {
        if let Some(items) = self.symbols.by_name.get(name) {
            self.mentions.extend_from_slice(items);
        }
    }

    /// One byte for small values, else a marker and all sixteen.
    fn int(&mut self, v: u128) {
        if v < 0xff {
            self.bytes.push(v as u8);
        } else {
            self.bytes.push(0xff);
            self.bytes.extend_from_slice(&v.to_le_bytes());
        }
    }
}

impl Hasher for KeyHasher<'_> {
    fn finish(&self) -> u64 {
        unreachable!("the key is a digest of the collected bytes")
    }

    /// Only strings arrive here, because every integer method is overridden below.
    /// `str` ends itself with the byte 0xff, which UTF-8 never contains.
    fn write(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
        let Ok(text) = std::str::from_utf8(bytes) else {
            return;
        };
        self.mention(text);
        // `Vec<geo::Point>` names `geo::Point`, `geo` and `Point`.
        if !text.chars().all(is_name_char) {
            text.split(|c| !is_path_char(c))
                .chain(text.split(|c| !is_name_char(c)))
                .for_each(|token| self.mention(token));
        }
    }

    fn write_u8(&mut self, v: u8) {
        self.bytes.push(v);
    }
    fn write_u16(&mut self, v: u16) {
        self.int(v.into());
    }
    fn write_u32(&mut self, v: u32) {
        self.int(v.into());
    }
    fn write_u64(&mut self, v: u64) {
        self.int(v.into());
    }
    fn write_u128(&mut self, v: u128) {
        self.int(v);
    }
    fn write_usize(&mut self, v: usize) {
        self.int(v as u128);
    }
    fn write_i8(&mut self, v: i8) {
        self.int(v as u128);
    }
    fn write_i16(&mut self, v: i16) {
        self.int(v as u128);
    }
    fn write_i32(&mut self, v: i32) {
        self.int(v as u128);
    }
    fn write_i64(&mut self, v: i64) {
        self.int(v as u128);
    }
    fn write_i128(&mut self, v: i128) {
        self.int(v as u128);
    }
    fn write_isize(&mut self, v: isize) {
        self.int(v as u128);
    }
}
