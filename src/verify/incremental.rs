use crate::ast::*;
use crate::check::{check_module, CheckResult};
use crate::csg::{semantic_hash, SemanticGraph};
use crate::smt::{verify_single_fn, FnVerification, VerifyStatus};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::Instant;

// Older entries may omit unsupported contract clauses.
const PROOF_CACHE_FILE: &str = "proof_cache_v2.tsv";

/// Salsa-style Incremental Query Engine with Spec/Body Early Cutoff.
///
/// Key property:
/// - `spec_hash` hashes ONLY a symbol's Axiom contract (signature, tier, uses, fails, requires, ensures)
///   plus its type dependencies' `spec_hash`es.
/// - `full_hash` hashes `spec_hash` + canonical body + direct callees' `spec_hash`es (NOT callee bodies!).
///
/// Therefore, editing a callee's implementation body without altering its Axiom Spec triggers
/// EARLY CUTOFF: only the edited callee is re-verified by Z3; all callers hit cache in O(1)!
#[derive(Debug, Clone)]
pub struct CachedProof {
    pub full_hash: String,
    pub spec_hash: String,
    pub status: VerifyStatus,
    pub obligations_checked: usize,
    pub obligations_proven: usize,
}

#[derive(Debug, Clone)]
pub struct IncrementalCheckReport {
    pub module_name: String,
    pub tier0: CheckResult,
    pub verifications: Vec<FnVerification>,
    pub spec_hashes: BTreeMap<String, String>,
    pub full_hashes: BTreeMap<String, String>,
    pub z3_invocations: usize,
    pub cache_hits: usize,
    pub early_cutoffs: usize,
    pub elapsed_us: u128,
}

#[derive(Debug, Default, Clone)]
pub struct IncrementalDb {
    /// Keyed by `(fn_name, full_hash)` -> verified proof certificate
    proof_cache: BTreeMap<(String, String), CachedProof>,
    /// Tracks previous `spec_hash` per symbol to count genuine Early Cutoff events
    last_spec_hashes: BTreeMap<String, String>,
    /// Tracks previous `full_hash` per symbol
    last_full_hashes: BTreeMap<String, String>,
}

impl IncrementalDb {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load_from_dir(root_dir: &Path) -> Self {
        let mut db = Self::new();
        let cache_file = root_dir.join(".axiom").join(PROOF_CACHE_FILE);
        if let Ok(text) = fs::read_to_string(cache_file) {
            for line in text.lines() {
                let parts: Vec<&str> = line.split('\t').collect();
                if parts.len() == 6 {
                    let name = parts[0].to_string();
                    let full_hash = parts[1].to_string();
                    let spec_hash = parts[2].to_string();
                    let status = match parts[3] {
                        "PROVEN" => VerifyStatus::Proven,
                        "FALLBACK_SIM" => VerifyStatus::FallbackSim,
                        "UNCHECKED" => VerifyStatus::Unchecked,
                        _ => continue,
                    };
                    let checked = parts[4].parse().unwrap_or(0);
                    let proven = parts[5].parse().unwrap_or(0);
                    db.last_spec_hashes.insert(name.clone(), spec_hash.clone());
                    db.last_full_hashes.insert(name.clone(), full_hash.clone());
                    db.proof_cache.insert(
                        (name, full_hash.clone()),
                        CachedProof {
                            full_hash,
                            spec_hash,
                            status,
                            obligations_checked: checked,
                            obligations_proven: proven,
                        },
                    );
                }
            }
        }
        db
    }

    pub fn save_to_dir(&self, root_dir: &Path) -> Result<(), String> {
        let dir = root_dir.join(".axiom");
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let mut out = String::new();
        for ((name, _), entry) in &self.proof_cache {
            if entry.status == VerifyStatus::ProofFailed {
                continue;
            }
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\t{}\n",
                name,
                entry.full_hash,
                entry.spec_hash,
                entry.status.as_str(),
                entry.obligations_checked,
                entry.obligations_proven
            ));
        }
        fs::write(dir.join(PROOF_CACHE_FILE), out).map_err(|e| e.to_string())
    }

    pub fn check_incremental(&mut self, m: &Module) -> IncrementalCheckReport {
        let t0 = Instant::now();
        let csg = SemanticGraph::build(m);

        // Compute `spec_hash` for every node.
        // Contract-bearing functions use signature+contracts (enabling sound Early Cutoff!).
        // Contract-less helpers (which Z3 may inline) hash their full body for soundness.
        let mut has_contract_map: BTreeMap<String, bool> = BTreeMap::new();
        for item in &m.items {
            if let Item::Fn(f) = item {
                has_contract_map.insert(
                    f.name.clone(),
                    !f.requires.is_empty() || !f.ensures.is_empty(),
                );
            }
        }

        let mut base_spec_hashes: BTreeMap<String, String> = BTreeMap::new();
        for (name, node) in &csg.nodes {
            let summary_src = if node.kind == "fn" && !*has_contract_map.get(name).unwrap_or(&false)
            {
                &node.full_canonical
            } else {
                &node.signature
            };
            base_spec_hashes.insert(name.clone(), semantic_hash(summary_src, &[]));
        }

        let mut spec_hashes: BTreeMap<String, String> = BTreeMap::new();
        let mut full_hashes: BTreeMap<String, String> = BTreeMap::new();
        for (name, node) in &csg.nodes {
            let dep_spec_hashes: Vec<String> = node
                .deps
                .iter()
                .filter_map(|d| base_spec_hashes.get(d).cloned())
                .collect();
            let sh = semantic_hash(&node.signature, &dep_spec_hashes);
            // Notice: full_hash depends on THIS node's full_canonical + callees' SPEC hashes (NOT callee bodies!)
            let fh = semantic_hash(&node.full_canonical, &dep_spec_hashes);
            spec_hashes.insert(name.clone(), sh);
            full_hashes.insert(name.clone(), fh);
        }

        // Detect which callees changed body while preserving their spec_hash!
        let mut body_only_changed: BTreeMap<String, bool> = BTreeMap::new();
        for (name, sh) in &spec_hashes {
            let prev_s = self.last_spec_hashes.get(name);
            let prev_f = self.last_full_hashes.get(name);
            let cur_f = full_hashes.get(name);
            let is_body_only = prev_s == Some(sh) && prev_f.is_some() && prev_f != cur_f;
            body_only_changed.insert(name.clone(), is_body_only);
        }

        let tier0 = check_module(m);
        let mut verifications = Vec::new();
        let mut z3_invocations = 0usize;
        let mut cache_hits = 0usize;
        let mut early_cutoffs = 0usize;

        if !tier0.has_errors() {
            let fn_items: Vec<&FnDef> = m
                .items
                .iter()
                .filter_map(|it| match it {
                    Item::Fn(f) => Some(f),
                    _ => None,
                })
                .collect();

            let mut slots: Vec<Option<FnVerification>> = vec![None; fn_items.len()];
            let mut misses: Vec<(usize, String, String, String)> = Vec::new();

            for (idx, f) in fn_items.iter().enumerate() {
                let fh = full_hashes.get(&f.name).cloned().unwrap_or_default();
                let sh = spec_hashes.get(&f.name).cloned().unwrap_or_default();
                let key = (f.name.clone(), fh.clone());

                if let Some(cached) = self.proof_cache.get(&key) {
                    cache_hits += 1;
                    let had_body_only_dep = csg
                        .nodes
                        .get(&f.name)
                        .map(|n| {
                            n.deps
                                .iter()
                                .any(|d| *body_only_changed.get(d).unwrap_or(&false))
                        })
                        .unwrap_or(false);
                    if had_body_only_dep {
                        early_cutoffs += 1;
                    }
                    slots[idx] = Some(FnVerification {
                        fn_name: f.name.clone(),
                        status: cached.status.clone(),
                        obligations_checked: cached.obligations_checked,
                        obligations_proven: cached.obligations_proven,
                        counterexample: None,
                        note: Some(if had_body_only_dep {
                            "EARLY CUTOFF: callee spec unchanged -> proof certificate reused in 0ms"
                                .into()
                        } else {
                            "CACHED: proof certificate reused in 0ms".into()
                        }),
                    });
                } else {
                    if !f.requires.is_empty() || !f.ensures.is_empty() {
                        z3_invocations += 1;
                    }
                    misses.push((idx, f.name.clone(), fh, sh));
                }
            }

            // Verify cache-missing functions in parallel across our multi-core Z3 pool!
            let verified_misses: Vec<(usize, String, String, String, Option<FnVerification>)> =
                if misses.len() <= 1 {
                    misses
                        .into_iter()
                        .map(|(idx, name, fh, sh)| {
                            let v = verify_single_fn(m, &name);
                            (idx, name, fh, sh, v)
                        })
                        .collect()
                } else {
                    let workers = crate::z3_pool::recommended_parallelism().min(misses.len());
                    let chunk_size = misses.len().div_ceil(workers);
                    let mut out = Vec::with_capacity(misses.len());
                    std::thread::scope(|s| {
                        let mut handles = Vec::new();
                        for chunk in misses.chunks(chunk_size) {
                            handles.push(s.spawn(move || {
                                chunk
                                    .iter()
                                    .map(|(idx, name, fh, sh)| {
                                        (
                                            *idx,
                                            name.clone(),
                                            fh.clone(),
                                            sh.clone(),
                                            verify_single_fn(m, name),
                                        )
                                    })
                                    .collect::<Vec<_>>()
                            }));
                        }
                        for h in handles {
                            out.extend(h.join().expect("incremental verification worker failed"));
                        }
                    });
                    out
                };

            for (idx, name, fh, sh, vopt) in verified_misses {
                if let Some(v) = vopt {
                    if v.status != VerifyStatus::ProofFailed {
                        self.proof_cache.insert(
                            (name, fh.clone()),
                            CachedProof {
                                full_hash: fh,
                                spec_hash: sh,
                                status: v.status.clone(),
                                obligations_checked: v.obligations_checked,
                                obligations_proven: v.obligations_proven,
                            },
                        );
                    }
                    slots[idx] = Some(v);
                }
            }

            verifications = slots.into_iter().flatten().collect();
        }

        // Update snapshots
        for (k, v) in &spec_hashes {
            self.last_spec_hashes.insert(k.clone(), v.clone());
        }
        for (k, v) in &full_hashes {
            self.last_full_hashes.insert(k.clone(), v.clone());
        }

        IncrementalCheckReport {
            module_name: m.name.clone(),
            tier0,
            verifications,
            spec_hashes,
            full_hashes,
            z3_invocations,
            cache_hits,
            early_cutoffs,
            elapsed_us: t0.elapsed().as_micros(),
        }
    }
}
