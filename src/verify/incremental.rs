use crate::ast::*;
use crate::check::{CheckResult, check_and_link};
use crate::frontend::fn_key::{Digest, proof_keys};
use crate::smt::{
    FnVerification, VerifyStatus, concrete_from_linked, functions_to_prove, is_generated,
    verify_pending,
};
use crate::util::sha256::to_hex;
use crate::verify::solver::cache_key;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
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
    let (rep, stats) = check_at(m, &dir);
    (rep.tier0, rep.verifications, stats)
}

/// One-shot callers need verification results, not copies of both module hash maps.
/// The caller selects the cache directory before entering this shared path.
pub(crate) fn check_at(m: &Module, dir: &Path) -> (CheckOutcome, ProofCacheStats) {
    let mut db = IncrementalDb::load_from_dir(dir);
    let start = Instant::now();
    let rep = db.check_in_place(m);
    let elapsed_us = start.elapsed().as_micros();
    db.persist_changes(dir);
    let stats = ProofCacheStats {
        z3_invocations: rep.z3_invocations,
        cache_hits: rep.cache_hits,
        early_cutoffs: rep.early_cutoffs,
        elapsed_us,
        disk_entries: db.cache_len(),
    };
    (rep, stats)
}

/// Proofs of other versions and modules to keep, whatever the size of the module.
const SPARE_PROOFS: usize = 1024;

/// First line of the cache file. A proof is only as good as the checker that made it, so a
/// file from another compiler build is ignored and replaced.
fn proof_cache_header() -> String {
    format!("axiom-proof-cache\t{}", crate::build_id())
}

/// Second line of the cache file. A file that this user's compiler did not write, or wrote with
/// another solver, is ignored and replaced, too.
fn proof_cache_seal(payload: &str) -> Option<String> {
    let sealed = cache_key::seal(payload.as_bytes());
    sealed.map(|seal| to_hex(&seal))
}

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

#[derive(Debug, Clone)]
pub(crate) struct CheckOutcome {
    pub tier0: CheckResult,
    pub verifications: Vec<FnVerification>,
    pub z3_invocations: usize,
    pub cache_hits: usize,
    pub early_cutoffs: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct ResidentReport {
    pub module_name: String,
    pub outcome: CheckOutcome,
    pub elapsed_us: u128,
}

#[derive(Debug, Clone)]
struct VerifiedSource {
    source: Arc<str>,
    report: Arc<ResidentReport>,
    warm: bool,
}

// Keep the AST for one request only. A repeat check or linked run needs no AST,
// but an interpreter test or a JIT cache miss still needs the original module.
pub(crate) enum ModuleInput<'a> {
    Borrowed(&'a Module),
    Loaded(Module),
    Inline {
        source: Arc<str>,
        parsed: Option<Module>,
    },
}

impl ModuleInput<'_> {
    pub(crate) fn module(&mut self) -> Result<&Module, String> {
        match self {
            Self::Borrowed(m) => Ok(m),
            Self::Loaded(m) => Ok(m),
            Self::Inline { source, parsed } => {
                if parsed.is_none() {
                    *parsed =
                        Some(crate::frontend::parser::parse_module(source).map_err(|e| e.message)?);
                }
                Ok(parsed.as_ref().unwrap())
            }
        }
    }
}

// Drafts fork the database before validation. Share immutable entries even when
// a miss requires a private index, and keep tuple lookups allocation-compatible.
type ProofIndex = BTreeMap<Arc<(String, String)>, Arc<CachedProof>>;

#[derive(Debug, Default, Clone)]
pub struct IncrementalDb {
    /// Only the most recent successful inline request. Never serialized.
    source: Option<VerifiedSource>,
    /// Keyed by `(fn_name, full_hash)` -> verified proof certificate
    proof_cache: Arc<ProofIndex>,
    proof_cache_changed: bool,
    /// Tracks previous `spec_hash` per symbol to count genuine Early Cutoff events
    last_spec_hashes: Arc<BTreeMap<String, String>>,
    /// Tracks previous `full_hash` per symbol
    last_full_hashes: Arc<BTreeMap<String, String>>,
    // Disk entries alone never describe a checked snapshot.
    last_complete: bool,
    // A source AST is a valid comparison base only if checking it required
    // neither stdlib injection nor constructor desugaring.
    checked_as_written: bool,
}

const CACHED_NOTE: &str = "CACHED: proof certificate reused in 0ms";

fn cacheable(status: &VerifyStatus) -> bool {
    matches!(status, VerifyStatus::Proven | VerifyStatus::Unchecked)
}

impl IncrementalDb {
    pub fn new() -> Self {
        Self::default()
    }

    /// The last checked module only, excluding historical versions kept for undo.
    pub(crate) fn current_proofs(&self) -> Option<impl Iterator<Item = (&str, &CachedProof)>> {
        self.last_complete.then(|| {
            self.proof_cache.iter().filter_map(|(key, proof)| {
                let (name, hash) = key.as_ref();
                (self.last_full_hashes.get(name) == Some(hash))
                    .then_some((name.as_str(), proof.as_ref()))
            })
        })
    }

    pub fn cache_len(&self) -> usize {
        self.proof_cache.len()
    }

    pub fn load_from_dir(root_dir: &Path) -> Self {
        let mut db = Self::new();
        let cache_file = root_dir.join(".axiom").join(PROOF_CACHE_FILE);
        if let Ok(mut text) = fs::read_to_string(cache_file) {
            let header = proof_cache_header();
            let Some(rest) = text
                .strip_prefix(header.as_str())
                .and_then(|s| s.strip_prefix('\n'))
            else {
                return db;
            };
            let Some((seal, _)) = rest.split_once('\n') else {
                return db;
            };
            let seal = seal.to_owned();
            // Restore the signed payload in place, retaining the header newline.
            let start = header.len() + 1;
            text.replace_range(start..start + seal.len() + 1, "");
            if proof_cache_seal(&text).as_deref() != Some(seal.as_str()) {
                return db;
            }
            let entries = &text[start..];
            let specs = Arc::make_mut(&mut db.last_spec_hashes);
            let full = Arc::make_mut(&mut db.last_full_hashes);
            let proofs = Arc::make_mut(&mut db.proof_cache);
            for line in entries.lines() {
                let mut fields = line.split('\t');
                let mut parts = [""; 6];
                let mut count = 0;
                for (dst, src) in parts.iter_mut().zip(&mut fields) {
                    *dst = src;
                    count += 1;
                }
                if count == 6 && fields.next().is_none() {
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
                    specs.insert(name.clone(), spec_hash.clone());
                    full.insert(name.clone(), full_hash.clone());
                    proofs.insert(
                        Arc::new((name, full_hash.clone())),
                        Arc::new(CachedProof {
                            full_hash,
                            spec_hash,
                            status,
                            obligations_checked: checked,
                            obligations_proven: proven,
                        }),
                    );
                }
            }
        }
        db
    }

    /// One-shot CLI checks write back to their input directory. An unchanged
    /// snapshot must not replace a newer cache saved by a concurrent check.
    pub(crate) fn persist_changes(&mut self, root_dir: &Path) {
        if self.proof_cache_changed && self.save_to_dir(root_dir).is_ok() {
            self.proof_cache_changed = false;
        }
    }

    pub fn save_to_dir(&self, root_dir: &Path) -> Result<(), String> {
        let dir = root_dir.join(".axiom");
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let mut entries = format!("{}\n", proof_cache_header());
        let start = entries.len();
        for (key, entry) in self.proof_cache.iter() {
            let name = &key.0;
            writeln!(
                entries,
                "{}\t{}\t{}\t{}\t{}\t{}",
                name,
                entry.full_hash,
                entry.spec_hash,
                entry.status.as_str(),
                entry.obligations_checked,
                entry.obligations_proven
            )
            .expect("writing to a string is infallible");
        }
        let seal = proof_cache_seal(&entries).ok_or("no directory for the key of the cache")?;
        entries.insert_str(start, &format!("{seal}\n"));
        // Atomic temp-file write + rename prevents torn reads under concurrent `axiom check`/`build`.
        let seq = CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = dir.join(format!(
            ".{PROOF_CACHE_FILE}.{}.{}.tmp",
            std::process::id(),
            seq
        ));
        fs::write(&tmp_path, entries).map_err(|e| e.to_string())?;
        let dst = dir.join(PROOF_CACHE_FILE);
        if let Err(e) = fs::rename(&tmp_path, &dst) {
            let _ = fs::remove_file(&tmp_path);
            return Err(e.to_string());
        }
        Ok(())
    }

    pub(crate) fn check_source(
        &mut self,
        source: &str,
    ) -> Result<(ModuleInput<'static>, Arc<ResidentReport>), String> {
        let start = Instant::now();
        if let Some(hit) = self.source.as_mut().filter(|s| &*s.source == source) {
            let report = Arc::make_mut(&mut hit.report);
            if !hit.warm {
                report.outcome.cache_hits = report.outcome.verifications.len();
                report.outcome.early_cutoffs = 0;
                report.outcome.z3_invocations = 0;
                for v in &mut report.outcome.verifications {
                    v.note = Some(CACHED_NOTE.into());
                }
                hit.warm = true;
            }
            report.elapsed_us = start.elapsed().as_micros();
            return Ok((
                ModuleInput::Inline {
                    source: hit.source.clone(),
                    parsed: None,
                },
                hit.report.clone(),
            ));
        }
        let module = crate::frontend::parser::parse_module(source).map_err(|e| e.message)?;
        let report = Arc::new(self.check_resident(&module));
        // Inconclusive results (including missing solvers) must be retried.
        if !report.outcome.tier0.has_errors()
            && report
                .outcome
                .verifications
                .iter()
                .all(|v| cacheable(&v.status))
        {
            let source = Arc::<str>::from(source);
            self.source = Some(VerifiedSource {
                source: source.clone(),
                report: report.clone(),
                warm: false,
            });
            Ok((
                ModuleInput::Inline {
                    source,
                    parsed: Some(module),
                },
                report,
            ))
        } else {
            Ok((ModuleInput::Loaded(module), report))
        }
    }

    pub fn check_incremental(&mut self, m: &Module) -> IncrementalCheckReport {
        let report = self.check_resident(m);
        self.export_report(report)
    }

    pub(crate) fn check_resident(&mut self, m: &Module) -> ResidentReport {
        let t0 = Instant::now();
        ResidentReport {
            module_name: m.name.clone(),
            outcome: self.check_in_place(m),
            elapsed_us: t0.elapsed().as_micros(),
        }
    }

    pub(crate) fn check_source_report(
        &mut self,
        source: &str,
    ) -> Result<IncrementalCheckReport, String> {
        let (_, report) = self.check_source(source)?;
        Ok(self.export_report(Arc::unwrap_or_clone(report)))
    }

    fn export_report(&self, report: ResidentReport) -> IncrementalCheckReport {
        let t0 = Instant::now();
        let outcome = report.outcome;
        IncrementalCheckReport {
            module_name: report.module_name,
            tier0: outcome.tier0,
            verifications: outcome.verifications,
            spec_hashes: (*self.last_spec_hashes).clone(),
            full_hashes: (*self.last_full_hashes).clone(),
            z3_invocations: outcome.z3_invocations,
            cache_hits: outcome.cache_hits,
            early_cutoffs: outcome.early_cutoffs,
            elapsed_us: report.elapsed_us + t0.elapsed().as_micros(),
        }
    }

    /// Session checks need the outcome but do not export a copy of the hash tables.
    pub(crate) fn check_in_place(&mut self, m: &Module) -> CheckOutcome {
        let (tier0, linked) = check_and_link(m);
        self.finish_check(tier0, linked)
    }

    /// Rejected session candidates never export hashes or replace the last valid inputs.
    pub(crate) fn check_candidate(
        &mut self,
        m: &Module,
        previous: Option<&Module>,
    ) -> Result<CheckOutcome, Box<CheckResult>> {
        let (tier0, linked) =
            crate::check::check_edit(m, previous.filter(|_| self.checked_as_written));
        if tier0.has_errors() {
            return Err(Box::new(tier0));
        }
        Ok(self.finish_check(tier0, linked))
    }

    fn finish_check(
        &mut self,
        tier0: CheckResult,
        linked: std::borrow::Cow<'_, Module>,
    ) -> CheckOutcome {
        self.source = None;
        self.checked_as_written =
            !tier0.has_errors() && matches!(linked, std::borrow::Cow::Borrowed(_));
        let (concrete, sources) = concrete_from_linked(linked);
        let m = &*concrete;
        let functions = || {
            m.items.iter().filter_map(|it| match it {
                Item::Fn(f) => Some(f),
                _ => None,
            })
        };
        let keys = proof_keys(m).into_iter().zip(functions());
        let keys = keys.filter(|(_, f)| !is_generated(f)).map(|(key, _)| key);
        let keys: Vec<_> = keys.collect();
        let hex_by_name = |pick: fn(&crate::frontend::fn_key::FnKey) -> Digest| {
            keys.iter()
                .map(|k| (k.name.to_string(), to_hex(&pick(k))))
                .collect::<BTreeMap<String, String>>()
        };
        let spec_hashes = hex_by_name(|k| k.summary);
        let mut full_hashes = hex_by_name(|k| k.key);
        for name in functions_to_prove(m) {
            full_hashes
                .entry(name.into())
                .or_default()
                .push_str("+proof");
        }

        // Detect which callees changed body while preserving their spec_hash!
        let mut body_only_changed = BTreeSet::new();
        for (name, sh) in &spec_hashes {
            let prev_s = self.last_spec_hashes.get(name);
            let prev_f = self.last_full_hashes.get(name);
            let cur_f = full_hashes.get(name);
            if prev_s == Some(sh) && prev_f.is_some() && prev_f != cur_f {
                body_only_changed.insert(name.as_str());
            }
        }

        let mut verifications = Vec::new();
        let mut z3_invocations = 0usize;
        let mut cache_hits = 0usize;
        let mut early_cutoffs = 0usize;

        if !tier0.has_errors() {
            let fn_items = functions().filter(|f| !is_generated(f));
            let mut slots = vec![None; keys.len()];
            let mut misses = Vec::new();

            for (idx, (f, k)) in fn_items.zip(&keys).enumerate() {
                let key = (f.name.clone(), full_hashes[&f.name].clone());

                if let Some(cached) = self.proof_cache.get(&key) {
                    cache_hits += 1;
                    let had_body_only_dep =
                        k.callees.iter().any(|&d| body_only_changed.contains(d));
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
                            CACHED_NOTE.into()
                        }),
                    });
                } else {
                    misses.push((idx, f));
                }
            }

            z3_invocations = verify_pending(m, sources, &misses, &mut slots);
            for (idx, f) in misses {
                let v = slots[idx].as_ref().expect("missing verification result");
                // `FallbackSim` may only mean that the solver ran out of time or did not start.
                if cacheable(&v.status) {
                    let fh = &full_hashes[&f.name];
                    self.proof_cache_changed = true;
                    Arc::make_mut(&mut self.proof_cache).insert(
                        Arc::new((f.name.clone(), fh.clone())),
                        Arc::new(CachedProof {
                            full_hash: fh.clone(),
                            spec_hash: spec_hashes[&f.name].clone(),
                            status: v.status.clone(),
                            obligations_checked: v.obligations_checked,
                            obligations_proven: v.obligations_proven,
                        }),
                    );
                }
            }

            verifications = slots
                .into_iter()
                .map(|v| v.expect("missing verification result"))
                .collect();
        }

        // Older versions stay cached for undo and branch switches, but not without bound.
        if self.proof_cache.len() > 2 * keys.len() + SPARE_PROOFS {
            self.proof_cache_changed = true;
            Arc::make_mut(&mut self.proof_cache)
                .retain(|key, _| full_hashes.get(&key.0) == Some(&key.1));
        }
        self.last_complete = !tier0.has_errors()
            && verifications.len() == full_hashes.len()
            && verifications.iter().all(|v| cacheable(&v.status));
        self.last_spec_hashes = Arc::new(spec_hashes);
        self.last_full_hashes = Arc::new(full_hashes);

        CheckOutcome {
            tier0,
            verifications,
            z3_invocations,
            cache_hits,
            early_cutoffs,
        }
    }
}

#[cfg(test)]
mod current_proofs {
    use super::*;

    #[test]
    fn proof_inputs_match_independent_linking_even_after_a_type_error() {
        for (body, invalid) in [("Some(1)", false), ("None", false), ("Some(true)", true)] {
            let source = format!(
                "module app\nfn f() -> Option<u64> {{ {body} }}\nfn g() -> u64 {{ match f() {{ Some(n) => n, None => 0 }} }}"
            );
            let m = crate::parser::parse_module(&source).unwrap();
            let (result, linked) = check_and_link(&m);
            assert_eq!(result.has_errors(), invalid, "{source}");
            assert_eq!(
                concrete_from_linked(linked).0,
                crate::smt::with_concrete_types(&m)
            );
            let report = IncrementalDb::new().check_incremental(&m);
            assert_eq!(report.tier0.has_errors(), invalid);
            assert_eq!(report.verifications.is_empty(), invalid);
        }
    }

    #[test]
    fn only_untransformed_successful_predecessors_allow_scalar_reuse() {
        let mut db = IncrementalDb::new();
        let source = |body| {
            crate::parser::parse_module(&format!("module app\nfn f() -> u64 {{ {body} }}")).unwrap()
        };
        let old = source("1");
        db.check_candidate(&old, None).unwrap();
        assert!(db.checked_as_written);
        assert!(db.check_candidate(&source("true"), Some(&old)).is_err());
        assert!(db.checked_as_written);
        let linked =
            crate::parser::parse_module("module app\nfn f() -> Option<u64> { Some(1) }").unwrap();
        db.check_candidate(&linked, None).unwrap();
        assert!(!db.checked_as_written);
        db.check_candidate(&old, None).unwrap();
        assert!(db.checked_as_written);
    }

    #[test]
    fn rejected_candidate_preserves_inputs_but_full_reports_track_invalid_source() {
        let parse = |body| {
            crate::parser::parse_module(&format!("module app\nfn f() -> u64 {{ {body} }}")).unwrap()
        };
        let mut db = IncrementalDb::new();
        let good = parse("1");
        let bad = parse("true");
        let first = db.check_incremental(&good);
        let hashes = db.last_full_hashes.clone();
        assert!(db.check_candidate(&bad, Some(&good)).is_err());
        assert!(Arc::ptr_eq(&hashes, &db.last_full_hashes));
        assert_eq!(
            db.check_candidate(&good, Some(&good)).unwrap().cache_hits,
            1
        );
        let report = db.check_incremental(&bad);
        assert!(report.tier0.has_errors());
        assert_ne!(report.full_hashes["f"], first.full_hashes["f"]);
    }

    #[test]
    fn forks_share_certificates_but_not_new_proof_entries() {
        let program = |n| {
            crate::parser::parse_module(&format!(
                "module app\nfn fixed() -> u64 {{ 0 }}\nfn changed() -> u64 {{ {n} }}"
            ))
            .unwrap()
        };
        let mut base = IncrementalDb::new();
        let first = base.check_incremental(&program(1));
        let mut draft = base.clone();
        assert!(Arc::ptr_eq(&base.last_full_hashes, &draft.last_full_hashes));
        assert!(Arc::ptr_eq(&base.last_spec_hashes, &draft.last_spec_hashes));
        assert_eq!(draft.check_incremental(&program(1)).cache_hits, 2);
        assert!(Arc::ptr_eq(&base.proof_cache, &draft.proof_cache));
        let edited = draft.check_in_place(&program(2));
        assert_eq!(*base.last_full_hashes, first.full_hashes);
        assert_ne!(*draft.last_full_hashes, first.full_hashes);
        assert_eq!(*base.last_spec_hashes, first.spec_hashes);
        let cold = IncrementalDb::new().check_incremental(&program(2));
        assert_eq!(*draft.last_spec_hashes, cold.spec_hashes);
        assert_eq!(*draft.last_full_hashes, cold.full_hashes);
        assert_eq!(edited.cache_hits, 1);
        let fixed = ("fixed".to_owned(), first.full_hashes["fixed"].clone());
        assert!(Arc::ptr_eq(
            &base.proof_cache[&fixed],
            &draft.proof_cache[&fixed]
        ));
        assert_eq!(base.cache_len(), 2);
        assert_eq!(draft.cache_len(), 3);
        assert_eq!(base.check_incremental(&program(2)).cache_hits, 1);
        assert_eq!(draft.check_incremental(&program(1)).cache_hits, 2);
    }

    #[test]
    fn only_the_last_successful_inputs_are_visible() {
        let mut db = IncrementalDb::new();
        assert!(db.current_proofs().is_none());
        for body in ["1", "2", "1"] {
            let m = crate::parser::parse_module(&format!("module app\nfn f() -> u64 {{ {body} }}"))
                .unwrap();
            let report = db.check_incremental(&m);
            let proofs: Vec<_> = db.current_proofs().unwrap().collect();
            assert_eq!(proofs.len(), 1);
            assert_eq!(proofs[0].0, "f");
            assert_eq!(proofs[0].1.full_hash, report.full_hashes["f"]);
        }
        let invalid =
            crate::parser::parse_module("module app\nfn f() -> u64 { missing() }").unwrap();
        assert!(db.check_incremental(&invalid).tier0.has_errors());
        assert!(db.current_proofs().is_none());
    }
}
