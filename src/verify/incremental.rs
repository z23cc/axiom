use crate::ast::*;
use crate::check::{check_module, CheckResult};
use crate::frontend::fn_key::{proof_keys, Digest};
use crate::smt::{
    fn_has_smt_obligations, spawn_prover, with_concrete_types, Definitions, FnVerification,
    VerifyStatus,
};
use crate::util::sha256::to_hex;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

const PROOF_CACHE_FILE: &str = "proof_cache.tsv";
static CACHE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Default)]
pub struct ProofCacheStats {
    pub z3_invocations: usize,
    pub cache_hits: usize,
    pub early_cutoffs: usize,
    pub elapsed_us: u128,
    pub disk_entries: usize,
}

/// Resolve the persistent CSG Z3 proof cache directory for `root_dir`, respecting
/// `AXIOM_PROOF_CACHE_DIR` if explicitly configured by the user or CI environment.
pub fn resolve_proof_cache_dir(root_dir: &Path) -> PathBuf {
    if let Ok(override_dir) = std::env::var("AXIOM_PROOF_CACHE_DIR") {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    root_dir.to_path_buf()
}

/// One-shot persistent disk-backed CSG Z3 verification:
/// loads `<cache_dir>/.axiom/proof_cache.tsv`, reuses verified certificates for unchanged
/// functions (with Spec/Body Early Cutoff), runs Z3 only on cache misses in parallel,
/// and atomically saves updated certificates back to disk.
pub fn verify_module_with_disk_cache(
    m: &Module,
    cache_dir: &Path,
) -> (CheckResult, Vec<FnVerification>, ProofCacheStats) {
    let dir = resolve_proof_cache_dir(cache_dir);
    let mut db = IncrementalDb::load_from_dir(&dir);
    let rep = db.check_incremental(m);
    let _ = db.save_to_dir(&dir);
    let stats = ProofCacheStats {
        z3_invocations: rep.z3_invocations,
        cache_hits: rep.cache_hits,
        early_cutoffs: rep.early_cutoffs,
        elapsed_us: rep.elapsed_us,
        disk_entries: db.cache_len(),
    };
    (rep.tier0, rep.verifications, stats)
}

/// Proofs of other versions and modules to keep, whatever the size of the module.
const SPARE_PROOFS: usize = 1024;

/// First line of the cache file. A proof is only as good as the checker that made it, so a
/// file from another compiler build is ignored and replaced.
const PROOF_CACHE_HEADER: &str = concat!("axiom-proof-cache\t", env!("AXIOM_BUILD_ID"));

/// Salsa-style Incremental Query Engine with Spec/Body Early Cutoff.
///
/// Both hashes come from `frontend::fn_key`:
/// - `spec_hash` covers what callers may rely on: the contract, or the body as well when there
///   is no contract, plus every item those mention, transitively.
/// - `full_hash` covers the function itself plus the `spec_hash` of everything it mentions.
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

    pub fn cache_len(&self) -> usize {
        self.proof_cache.len()
    }

    pub fn load_from_dir(root_dir: &Path) -> Self {
        let mut db = Self::new();
        let cache_file = root_dir.join(".axiom").join(PROOF_CACHE_FILE);
        if let Ok(text) = fs::read_to_string(cache_file) {
            let mut lines = text.lines();
            if lines.next() != Some(PROOF_CACHE_HEADER) {
                return db;
            }
            for line in lines {
                let parts: Vec<&str> = line.split('\t').collect();
                if parts.len() == 6 {
                    let name = parts[0].to_string();
                    let full_hash = parts[1].to_string();
                    let spec_hash = parts[2].to_string();
                    let status = match parts[3] {
                        "PROVEN" => VerifyStatus::Proven,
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
        let mut out = format!("{PROOF_CACHE_HEADER}\n");
        for ((name, _), entry) in &self.proof_cache {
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
        // Atomic temp-file write + rename prevents torn reads under concurrent `axiom check`/`build`.
        let seq = CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = dir.join(format!(
            ".{PROOF_CACHE_FILE}.{}.{}.tmp",
            std::process::id(),
            seq
        ));
        fs::write(&tmp_path, out).map_err(|e| e.to_string())?;
        let dst = dir.join(PROOF_CACHE_FILE);
        if let Err(e) = fs::rename(&tmp_path, &dst) {
            let _ = fs::remove_file(&tmp_path);
            return Err(e.to_string());
        }
        Ok(())
    }

    pub fn check_incremental(&mut self, m: &Module) -> IncrementalCheckReport {
        let t0 = Instant::now();
        let tier0 = check_module(m);
        let m = &*with_concrete_types(m);
        let keys = proof_keys(m);
        let hex_by_name = |pick: fn(&crate::frontend::fn_key::FnKey) -> Digest| {
            keys.iter()
                .map(|k| (k.name.to_string(), to_hex(&pick(k))))
                .collect::<BTreeMap<String, String>>()
        };
        let spec_hashes = hex_by_name(|k| k.summary);
        let full_hashes = hex_by_name(|k| k.key);

        // Detect which callees changed body while preserving their spec_hash!
        let mut body_only_changed: BTreeMap<String, bool> = BTreeMap::new();
        for (name, sh) in &spec_hashes {
            let prev_s = self.last_spec_hashes.get(name);
            let prev_f = self.last_full_hashes.get(name);
            let cur_f = full_hashes.get(name);
            let is_body_only = prev_s == Some(sh) && prev_f.is_some() && prev_f != cur_f;
            body_only_changed.insert(name.clone(), is_body_only);
        }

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
            let refinements_map: BTreeMap<String, RefinementTypeDef> = m
                .items
                .iter()
                .filter_map(|it| match it {
                    Item::TypeAlias(td) => Some((td.name.clone(), td.clone())),
                    _ => None,
                })
                .collect();
            let fns_map: BTreeMap<String, FnDef> = fn_items
                .iter()
                .map(|f| (f.name.clone(), (*f).clone()))
                .collect();

            let mut slots: Vec<Option<FnVerification>> = vec![None; fn_items.len()];
            let mut misses: Vec<(usize, String, String, String)> = Vec::new();

            for (idx, (f, k)) in fn_items.iter().zip(&keys).enumerate() {
                let fh = to_hex(&k.key);
                let sh = to_hex(&k.summary);
                let key = (f.name.clone(), fh.clone());

                if let Some(cached) = self.proof_cache.get(&key) {
                    cache_hits += 1;
                    let had_body_only_dep = k
                        .callees
                        .iter()
                        .any(|&d| body_only_changed.get(d) == Some(&true));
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
                    if fn_has_smt_obligations(f, &refinements_map, &fns_map) {
                        z3_invocations += 1;
                    }
                    misses.push((idx, f.name.clone(), fh, sh));
                }
            }

            // Verify cache-missing functions in parallel across our multi-core Z3 pool!
            let verified: Vec<FnVerification> = if misses.is_empty() {
                Vec::new()
            } else {
                let defs = Definitions::new(m);
                let workers = crate::z3_pool::recommended_parallelism().min(misses.len());
                let (defs, fn_items) = (&defs, &fn_items);
                std::thread::scope(|s| {
                    let handles: Vec<_> = misses
                        .chunks(misses.len().div_ceil(workers))
                        .map(|chunk| {
                            spawn_prover(s, move || {
                                chunk
                                    .iter()
                                    .map(|x| defs.verify(fn_items[x.0]))
                                    .collect::<Vec<_>>()
                            })
                        })
                        .collect();
                    handles
                        .into_iter()
                        .flat_map(|h| h.join().expect("incremental verification worker failed"))
                        .collect()
                })
            };

            for ((idx, name, fh, sh), v) in misses.into_iter().zip(verified) {
                // `FallbackSim` may only mean that the solver ran out of time or did not start.
                if matches!(v.status, VerifyStatus::Proven | VerifyStatus::Unchecked) {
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

            verifications = slots.into_iter().flatten().collect();
        }

        // Older versions stay cached for undo and branch switches, but not without bound.
        if self.proof_cache.len() > 2 * keys.len() + SPARE_PROOFS {
            let current: BTreeSet<(&str, String)> =
                keys.iter().map(|k| (k.name, to_hex(&k.key))).collect();
            self.proof_cache
                .retain(|(name, hash), _| current.contains(&(name.as_str(), hash.clone())));
        }
        self.last_spec_hashes.clone_from(&spec_hashes);
        self.last_full_hashes.clone_from(&full_hashes);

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
