//! Request handler for the line-oriented `axiom sessions` protocol.

use super::items::{Declaration, Replacement};
use super::{CommitError, Snapshot, Transaction, Workspace};
use crate::patch::PatchOp;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{btree_map::Entry, BTreeMap};
use std::fmt::Display;
use std::sync::{Arc, Mutex, OnceLock, Weak};

#[derive(Default)]
struct Pending(Mutex<BTreeMap<String, Weak<Mutex<()>>>>);

impl Pending {
    // Unrelated commits must not queue behind a slow test worker.
    fn gate(&self, id: &str) -> Arc<Mutex<()>> {
        let mut gates = self.0.lock().unwrap_or_else(|e| e.into_inner());
        gates.retain(|_, gate| gate.strong_count() != 0);
        if let Some(gate) = gates.get(id).and_then(Weak::upgrade) {
            return gate;
        }
        let gate = Arc::new(Mutex::new(()));
        gates.insert(id.to_owned(), Arc::downgrade(&gate));
        gate
    }
}

/// Connections share the first successfully opened or restored workspace.
#[derive(Clone, Default)]
pub struct SessionHub {
    pub(crate) allow_tests: bool,
    pub(crate) require_tests: bool,
    pub(crate) policy: super::policy::CommitPolicy,
    pub(crate) sandbox: bool,
    workspace: Arc<OnceLock<Workspace>>,
    pending: Arc<Pending>,
    unguarded_tests: Arc<Mutex<()>>,
    #[cfg(unix)]
    durable: Option<Arc<Durable>>,
}

#[cfg(unix)]
struct Durable {
    store: super::storage::Store,
    initialize: std::sync::Mutex<()>,
}

impl SessionHub {
    /// Hold exclusive ownership of a private directory and revalidate any saved head.
    #[cfg(unix)]
    pub fn persistent(dir: &std::path::Path) -> Result<Self, String> {
        let (store, checkpoint) = super::storage::Store::open(dir)?;
        let workspace = OnceLock::new();
        if let Some(value) = checkpoint {
            let restored =
                Workspace::restore(value).map_err(|e| format!("invalid saved checkpoint: {e}"))?;
            workspace.set(restored).unwrap_or_else(|_| unreachable!());
        }
        Ok(Self {
            allow_tests: false,
            require_tests: false,
            policy: Default::default(),
            sandbox: false,
            workspace: Arc::new(workspace),
            pending: Default::default(),
            unguarded_tests: Default::default(),
            durable: Some(Arc::new(Durable {
                store,
                initialize: Default::default(),
            })),
        })
    }

    fn persist(&self, _snapshot: &Snapshot) -> Result<(), CommitError> {
        #[cfg(unix)]
        if let Some(durable) = &self.durable {
            durable
                .store
                .save(&_snapshot.checkpoint())
                .map_err(CommitError::Storage)?;
        }
        Ok(())
    }

    fn commit(
        &self,
        workspace: &Workspace,
        mut tx: Transaction,
        expected_head: Option<u64>,
        expected_digest: Option<&str>,
        commit_id: Option<&str>,
    ) -> Result<Snapshot, Value> {
        let persist = |snapshot: &mut Snapshot| {
            if let Some(id) = commit_id {
                *snapshot = snapshot.with_receipt(id);
            }
            self.persist(snapshot)
        };
        if !self.require_tests && self.policy == Default::default() {
            return workspace
                .publish(tx, expected_head, |snapshot| {
                    check_digest(snapshot, expected_digest)?;
                    persist(snapshot)
                })
                .map_err(commit_error);
        }

        // Queue before capture so each unguarded writer tests its merged candidate once.
        let _turn = expected_head.is_none().then(|| {
            self.unguarded_tests
                .lock()
                .unwrap_or_else(|e| e.into_inner())
        });
        let current = workspace
            .capture(&tx, expected_head)
            .map_err(commit_error)?;
        let draft = tx.draft.take();
        let candidate = tx.prepare(&current, draft).map_err(commit_error)?;
        check_digest(&candidate.snapshot, expected_digest).map_err(commit_error)?;
        self.policy
            .check(&current, &candidate)
            .map_err(|e| error("policy_violation", e))?;
        if self.require_tests {
            let report = run_tests(&candidate.snapshot, self.sandbox)?;
            if report["success"] != true {
                let mut failure =
                    error("tests_failed", "expected a nonempty suite of passing tests");
                if self.sandbox {
                    failure["report"] = report;
                }
                return Err(failure);
            }
        }

        // A guarded writer can win during testing. Never replay a tested candidate.
        let mut head = workspace.head.lock().expect("workspace lock poisoned");
        let expected = current.snapshot.revision();
        let actual = head.snapshot.revision();
        if actual != expected {
            return Err(commit_error(CommitError::StaleHead { expected, actual }));
        }
        Workspace::install(&mut head, candidate, &tx, persist).map_err(commit_error)
    }

    /// Start a connection with its own session names and uncommitted drafts.
    pub fn connect(&self) -> Sessions {
        Sessions {
            hub: self.clone(),
            active: BTreeMap::new(),
        }
    }

    fn install(&self, workspace: Workspace) -> Result<(), Value> {
        // A losing initializer must never overwrite the winner's checkpoint.
        #[cfg(unix)]
        let _guard = self
            .durable
            .as_ref()
            .map(|d| d.initialize.lock().expect("initialization lock poisoned"));
        if self.workspace.get().is_some() {
            return Err(already_open());
        }
        self.persist(&workspace.snapshot()).map_err(commit_error)?;
        self.workspace.set(workspace).map_err(|_| already_open())
    }
}

/// One connection. The default creates an independent workspace hub.
#[derive(Default)]
pub struct Sessions {
    hub: SessionHub,
    active: BTreeMap<String, Transaction>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request<'a> {
    Open(Input),
    OpenWorkspace {
        root: std::path::PathBuf,
    },
    Flush {
        #[serde(default, deserialize_with = "expected_revision")]
        expected_head: Option<u64>,
    },
    Checkpoint {},
    Restore {
        checkpoint: Value,
    },
    Begin {
        session: &'a str,
    },
    RestoreBody {
        session: &'a str,
        name: &'a str,
        checkpoint: Value,
    },
    Patch(#[serde(borrow)] Edit<'a>),
    AddFn {
        #[serde(default)]
        normalize: bool,
        session: &'a str,
        code: String,
    },
    AddStruct {
        session: &'a str,
        code: String,
    },
    AddTest {
        #[serde(default)]
        normalize: bool,
        session: &'a str,
        code: String,
    },
    EditAndVerify {
        session: &'a str,
        edits: Vec<Replacement>,
    },
    Batch {
        #[serde(default)]
        normalize: bool,
        session: &'a str,
        edits: Vec<Replacement>,
    },
    Symbols {
        session: &'a str,
    },
    PlanAddParam {
        session: &'a str,
        name: &'a str,
        new_name: &'a str,
        param: &'a str,
        default_value: u64,
    },
    PlanRename {
        session: &'a str,
        name: &'a str,
        new_name: &'a str,
    },
    MigrateFn {
        session: &'a str,
        name: &'a str,
        symbol_id: &'a str,
        code: String,
        callers: Vec<Replacement>,
    },
    Dependents {
        session: &'a str,
        name: &'a str,
    },
    Impact {
        session: &'a str,
    },
    Symbol {
        session: &'a str,
        name: &'a str,
    },
    ObserveTransitive {
        session: &'a str,
        name: &'a str,
    },
    Observe {
        session: &'a str,
        name: &'a str,
    },
    Read {
        session: &'a str,
    },
    Rebase {
        session: &'a str,
    },
    Test {
        session: &'a str,
    },
    Preview {
        session: &'a str,
    },
    Commit {
        session: &'a str,
        #[serde(default, deserialize_with = "expected_revision")]
        expected_head: Option<u64>,
        #[serde(default, deserialize_with = "expected_digest")]
        expected_digest: Option<&'a str>,
        #[serde(default, deserialize_with = "optional_id")]
        commit_id: Option<&'a str>,
    },
    Receipt {
        #[serde(deserialize_with = "parse_id")]
        commit_id: &'a str,
    },
    Abort {
        session: &'a str,
    },
    History {
        #[serde(default, deserialize_with = "expected_revision")]
        since: Option<u64>,
        #[serde(default = "history_limit")]
        limit: usize,
    },
    Changes {
        since: u64,
    },
    Head {
        name: Option<&'a str>,
    },
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Input {
    Inline {
        source: String,
    },
    Project {
        entry: String,
        files: BTreeMap<String, String>,
    },
}

#[derive(Deserialize)]
struct Edit<'a> {
    #[serde(default)]
    normalize: bool,
    session: &'a str,
    #[serde(flatten)]
    action: Action,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Action {
    Body(BodyEdit),
    Declaration(Declaration),
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum BodyEdit {
    ReplaceBody {
        fn_name: String,
        code: String,
    },
    FillHole {
        fn_name: String,
        hole_id: String,
        code: String,
    },
}

fn error(code: &str, message: impl Display) -> Value {
    json!({"ok": false, "error": {"code": code, "message": message.to_string()}})
}

fn unknown_session() -> Value {
    error("unknown_session", "no active session with this name")
}

fn already_open() -> Value {
    error("already_open", "workspace already open")
}

// An explicit null must never turn a guarded commit into an unconditional one.
fn parse_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<&'de str, D::Error> {
    let id = <&str>::deserialize(d)?;
    if !super::checkpoint::valid_receipt_id(id) {
        return Err(serde::de::Error::custom("invalid commit_id"));
    }
    Ok(id)
}

fn optional_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<&'de str>, D::Error> {
    parse_id(d).map(Some)
}

fn history_limit() -> usize {
    32
}

fn expected_revision<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    u64::deserialize(d).map(Some)
}

fn expected_digest<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<&'de str>, D::Error> {
    let digest = <&str>::deserialize(d)?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(serde::de::Error::custom(
            "expected_digest must be 64 lowercase hex digits",
        ));
    }
    Ok(Some(digest))
}

fn snapshot_reply(snapshot: &Snapshot) -> Value {
    json!({
        "ok": true,
        "revision": snapshot.revision(),
        "source": snapshot.source(),
        "files": snapshot.files(),
        "entry": snapshot.entry(),
        "digest": snapshot.content_digest()
    })
}

fn check_digest(snapshot: &Snapshot, expected: Option<&str>) -> Result<(), CommitError> {
    if expected.is_some_and(|digest| digest != snapshot.content_digest()) {
        return Err(CommitError::DigestMismatch {
            actual: snapshot.content_digest().to_owned(),
        });
    }
    Ok(())
}

#[cfg(unix)]
fn run_tests(snapshot: &Snapshot, sandbox: bool) -> Result<Value, Value> {
    super::runner::test(snapshot, sandbox).map_err(|e| error("test_error", e))
}

#[cfg(not(unix))]
fn run_tests(_: &Snapshot, _: bool) -> Result<Value, Value> {
    Err(error("tests_disabled", "tests require Unix"))
}

fn commit_error(err: CommitError) -> Value {
    match err {
        CommitError::Conflict { ref symbol } => {
            let mut response = error("conflict", &err);
            response["error"]["symbol"] = json!(symbol);
            response
        }
        CommitError::StaleHead { expected, actual } => {
            let mut response = error("stale_head", &err);
            response["error"]["expected"] = json!(expected);
            response["error"]["actual"] = json!(actual);
            response
        }
        CommitError::Rejected(_) => error("rejected", err),
        CommitError::DigestMismatch { ref actual } => {
            let mut response = error("digest_mismatch", &err);
            response["error"]["actual"] = json!(actual);
            response
        }
        CommitError::Storage(_) => error("storage_error", err),
        CommitError::Foreign => error("foreign", err),
        CommitError::Empty => error("empty", err),
    }
}

fn normalize_edits(edits: &mut [Replacement]) -> Result<(), String> {
    for edit in edits {
        let (code, body) = match edit {
            Replacement::Body { code, .. } => (code, true),
            Replacement::Declaration(
                Declaration::AddFn { code, .. }
                | Declaration::AddTest { code, .. }
                | Declaration::AddStruct { code, .. }
                | Declaration::AddEnum { code, .. }
                | Declaration::ReplaceStruct { code, .. }
                | Declaration::ReplaceEnum { code, .. },
            ) => (code, false),
            _ => continue,
        };
        *code = super::normalize(code, body)?;
    }
    Ok(())
}

fn normalized(code: &str, body: bool) -> Result<String, Value> {
    super::normalize(code, body).map_err(|e| error("rejected", e))
}

impl Sessions {
    pub(crate) fn transaction(&self, name: &str) -> Result<&Transaction, String> {
        self.active
            .get(name)
            .ok_or_else(|| format!("unknown session '{name}'"))
    }

    pub(crate) fn handle_line(&mut self, line: &[u8]) -> Value {
        match serde_json::from_slice(line) {
            Ok(request) => self.handle(&request),
            Err(err) => error("invalid_request", err),
        }
    }

    /// Handle one decoded JSON request. Keep the same handler for the entire stream.
    pub fn handle(&mut self, request: &Value) -> Value {
        // Commit consumes its transaction, so retain the immutable inputs for
        // conflict explanations. Parse only the affected symbol on failure.
        let inputs = request["session"]
            .as_str()
            .and_then(|id| self.active.get(id))
            .map(|tx| (tx.base.snapshot.clone(), tx.files().clone()));
        let mut result = match Request::deserialize(request) {
            Ok(request) => self.dispatch(request).unwrap_or_else(|err| err),
            Err(err) => error("invalid_request", err),
        };
        if result["error"]["code"] == "conflict" {
            if let (Some((base, draft)), Some(workspace), Some(symbol)) = (
                inputs,
                self.hub.workspace.get(),
                result["error"]["symbol"].as_str(),
            ) {
                let head = workspace.snapshot();
                let (change, slot) = super::merge::explain(&base, &draft, &head, symbol);
                result["error"]["change"] = json!(change);
                result["error"]["slot"] = json!(slot);
                result["error"]["rebase_base"] = json!(head.revision());
            }
        }
        result
    }

    fn patch_single(&mut self, session: &str, op: PatchOp) -> Result<Value, Value> {
        let tx = self.active.get_mut(session).ok_or_else(unknown_session)?;
        tx.patch(op).map_err(|e| error("rejected", e))?;
        Ok(json!({"ok": true, "cache_hits": tx.cache_hits()}))
    }

    fn patch(
        &mut self,
        session: &str,
        mut edits: Vec<Replacement>,
        normalize: bool,
    ) -> Result<Value, Value> {
        if normalize {
            normalize_edits(&mut edits).map_err(|e| error("rejected", e))?;
        }
        let tx = self.active.get_mut(session).ok_or_else(unknown_session)?;
        tx.edit_items(edits).map_err(|e| error("rejected", e))?;
        Ok(json!({"ok": true, "cache_hits": tx.cache_hits()}))
    }

    fn dispatch(&mut self, request: Request<'_>) -> Result<Value, Value> {
        use Request::*;
        match (self.hub.workspace.get(), request) {
            (
                _,
                Commit {
                    expected_digest: Some(_),
                    expected_head: None,
                    ..
                },
            ) => {
                return Err(error(
                    "invalid_request",
                    "expected_digest requires expected_head",
                ));
            }
            (
                _,
                Commit {
                    commit_id: Some(_),
                    expected_digest: None,
                    ..
                },
            ) => {
                return Err(error(
                    "invalid_request",
                    "commit_id requires expected_head and expected_digest",
                ));
            }
            (Some(workspace), Receipt { commit_id }) => {
                let (revision, digest) = workspace
                    .snapshot()
                    .receipt(commit_id)
                    .ok_or_else(|| error("unknown_commit", "no published receipt for this ID"))?;
                return Ok(json!({"ok":true, "revision":revision, "digest":digest}));
            }
            (Some(_), Open(_) | OpenWorkspace { .. } | Restore { .. }) => {
                return Err(already_open())
            }
            (None, Restore { checkpoint }) => {
                let workspace =
                    Workspace::restore(checkpoint).map_err(|e| error("invalid_checkpoint", e))?;
                let snapshot = workspace.snapshot();
                self.hub.install(workspace)?;
                return Ok(
                    json!({"ok":true, "revision":snapshot.revision(), "digest":snapshot.content_digest()}),
                );
            }
            (Some(workspace), Checkpoint {}) => {
                return Ok(json!({"ok":true, "checkpoint":workspace.checkpoint()}));
            }
            (None, OpenWorkspace { root }) => {
                let workspace =
                    Workspace::open_workspace(&root).map_err(|e| error("invalid_workspace", e))?;
                let snapshot = workspace.snapshot();
                self.hub.install(workspace)?;
                return Ok(
                    json!({"ok":true,"entry":snapshot.entry(),"revision":snapshot.revision(),"digest":snapshot.content_digest()}),
                );
            }
            (Some(workspace), Flush { expected_head }) => {
                let (snapshot, written) = workspace.flush(expected_head).map_err(commit_error)?;
                return Ok(
                    json!({"ok":true,"written":written,"revision":snapshot.revision(),"digest":snapshot.content_digest()}),
                );
            }
            (None, Open(input)) => {
                let workspace = match input {
                    Input::Inline { source } => Workspace::new(source),
                    Input::Project { entry, files } => Workspace::from_files(entry, files),
                }
                .map_err(|e| error("invalid_source", e))?;
                let revision = workspace.snapshot().revision();
                self.hub.install(workspace)?;
                return Ok(json!({"ok": true, "revision": revision}));
            }
            (None, _) => return Err(error("not_open", "open or restore a workspace first")),
            (Some(workspace), Begin { session }) => {
                if session.trim().is_empty() {
                    return Err(error("invalid_request", "session name cannot be blank"));
                }
                let Entry::Vacant(slot) = self.active.entry(session.to_owned()) else {
                    return Err(error("duplicate_session", "session already active"));
                };
                let tx = slot.insert(workspace.begin());
                return Ok(json!({"ok": true, "base_revision": tx.base_revision()}));
            }
            (
                _,
                RestoreBody {
                    session,
                    name,
                    checkpoint,
                },
            ) => {
                let tx = self.active.get_mut(session).ok_or_else(unknown_session)?;
                tx.restore_body(name, checkpoint)
                    .map_err(|e| error("rejected", e))?;
                return Ok(json!({"ok": true, "cache_hits": tx.cache_hits()}));
            }
            (
                _,
                Patch(Edit {
                    session,
                    action,
                    normalize,
                }),
            ) => {
                let edit = match action {
                    Action::Body(BodyEdit::ReplaceBody { fn_name, code }) => {
                        Replacement::Body { fn_name, code }
                    }
                    Action::Body(BodyEdit::FillHole {
                        fn_name,
                        hole_id,
                        code,
                    }) => {
                        let tx = self.active.get_mut(session).ok_or_else(unknown_session)?;
                        tx.patch(PatchOp::FillHole {
                            fn_name,
                            hole_id,
                            expr_src: if normalize {
                                let block = normalized(&format!("{{ {code} }}"), true)?;
                                block
                                    .strip_prefix('{')
                                    .and_then(|s| s.strip_suffix('}'))
                                    .ok_or_else(|| error("rejected", "invalid expression"))?
                                    .trim()
                                    .to_owned()
                            } else {
                                code
                            },
                        })
                        .map_err(|e| error("rejected", e))?;
                        return Ok(json!({"ok": true, "cache_hits": tx.cache_hits()}));
                    }
                    Action::Declaration(d) => Replacement::Declaration(d),
                };
                return self.patch(session, vec![edit], normalize);
            }
            (
                _,
                AddFn {
                    session,
                    code,
                    normalize,
                },
            ) => {
                let code = if normalize {
                    normalized(&code, false)?
                } else {
                    code
                };
                return self.patch_single(session, PatchOp::AddFn { fn_src: code });
            }
            (_, AddStruct { session, code }) => {
                let module =
                    crate::parser::parse_module(&code).map_err(|e| error("rejected", e.message))?;
                let [crate::ast::Item::Struct(item)] = module.items.as_slice() else {
                    return Err(error("rejected", "expected a single struct declaration"));
                };
                return self.patch(
                    session,
                    vec![Replacement::Declaration(Declaration::AddStruct {
                        name: item.name.clone(),
                        code,
                    })],
                    false,
                );
            }
            (
                _,
                AddTest {
                    session,
                    code,
                    normalize,
                },
            ) => {
                let code = if normalize {
                    normalized(&code, false)?
                } else {
                    code
                };
                return self.patch_single(session, PatchOp::AddTest { test_src: code });
            }
            (
                _,
                Batch {
                    session,
                    edits,
                    normalize,
                },
            ) => return self.patch(session, edits, normalize),
            (_, Symbols { session }) => {
                let tx = self.active.get(session).ok_or_else(unknown_session)?;
                return Ok(
                    json!({"ok":true, "base_revision":tx.base_revision(), "symbols":tx.symbols()}),
                );
            }
            (
                _,
                PlanAddParam {
                    session,
                    name,
                    new_name,
                    param,
                    default_value,
                },
            ) => {
                let tx = self.active.get(session).ok_or_else(unknown_session)?;
                return tx
                    .plan_add_param(name, new_name, param, default_value)
                    .map_err(|e| error("rejected", e));
            }
            (
                _,
                PlanRename {
                    session,
                    name,
                    new_name,
                },
            ) => {
                let tx = self.active.get(session).ok_or_else(unknown_session)?;
                return tx
                    .plan_rename(name, new_name)
                    .map_err(|e| error("rejected", e));
            }
            (
                _,
                MigrateFn {
                    session,
                    name,
                    symbol_id,
                    code,
                    callers,
                },
            ) => {
                let tx = self.active.get_mut(session).ok_or_else(unknown_session)?;
                if callers
                    .iter()
                    .any(|item| !matches!(item, Replacement::Body { .. }))
                {
                    return Err(error(
                        "invalid_request",
                        "callers must contain only function names and bodies",
                    ));
                }
                tx.migrate_fn(name, symbol_id, code, callers)
                    .map_err(|e| error("rejected", e))?;
                return Ok(json!({"ok":true, "cache_hits":tx.cache_hits()}));
            }
            (_, Dependents { session, name }) => {
                let tx = self.active.get(session).ok_or_else(unknown_session)?;
                let mut reply = tx.dependents(name).map_err(|e| error("rejected", e))?;
                reply["ok"] = json!(true);
                return Ok(reply);
            }
            (_, Impact { session }) => {
                let tx = self.active.get(session).ok_or_else(unknown_session)?;
                let mut reply = tx.impact().map_err(|e| error("rejected", e))?;
                reply["ok"] = json!(true);
                return Ok(reply);
            }
            (_, Symbol { session, name }) => {
                let tx = self.active.get_mut(session).ok_or_else(unknown_session)?;
                let mut reply = tx.symbol(name).map_err(|e| error("rejected", e))?;
                reply["ok"] = json!(true);
                return Ok(reply);
            }
            (_, ObserveTransitive { session, name }) => {
                let tx = self.active.get_mut(session).ok_or_else(unknown_session)?;
                let observed = tx
                    .observe_transitive(name)
                    .map_err(|e| error("rejected", e))?;
                return Ok(json!({"ok": true, "observed": observed}));
            }
            (_, Observe { session, name }) => {
                self.active
                    .get_mut(session)
                    .ok_or_else(unknown_session)?
                    .observe(name)
                    .map_err(|e| error("rejected", e))?;
            }
            (_, Read { session }) => {
                let tx = self.active.get(session).ok_or_else(unknown_session)?;
                return Ok(json!({
                    "ok": true, "base_revision": tx.base_revision(), "source": tx.source(), "files": tx.files()
                }));
            }
            (Some(workspace), Rebase { session }) => {
                let tx = self.active.get_mut(session).ok_or_else(unknown_session)?;
                workspace.rebase(tx).map_err(commit_error)?;
                return Ok(json!({
                    "ok": true, "base_revision": tx.base_revision(), "source": tx.source(),
                    "files": tx.files(), "cache_hits": tx.cache_hits()
                }));
            }
            (_, Test { .. } | EditAndVerify { .. }) if !self.hub.allow_tests => {
                return Err(error(
                    "tests_disabled",
                    "start sessions with --allow-tests for trusted code",
                ));
            }
            (Some(workspace), EditAndVerify { session, edits }) => {
                let tx = self.active.get_mut(session).ok_or_else(unknown_session)?;
                return edit_and_verify(workspace, tx, edits, self.hub.sandbox);
            }
            (Some(workspace), Test { session }) => {
                let tx = self.active.get(session).ok_or_else(unknown_session)?;
                let snapshot = workspace.preview(tx).map_err(commit_error)?;
                let mut reply = run_tests(&snapshot, self.hub.sandbox)?;
                reply["ok"] = json!(true);
                reply["head_revision"] = json!(snapshot.revision() - 1);
                reply["digest"] = json!(snapshot.content_digest());
                return Ok(reply);
            }
            (Some(workspace), Preview { session }) => {
                let tx = self.active.get(session).ok_or_else(unknown_session)?;
                let snapshot = workspace.preview(tx).map_err(commit_error)?;
                let mut response = snapshot_reply(&snapshot);
                // A candidate is exactly one revision ahead of its captured parent.
                response["head_revision"] = json!(snapshot.revision() - 1);
                return Ok(response);
            }
            (
                Some(workspace),
                Commit {
                    session,
                    expected_head,
                    expected_digest,
                    commit_id,
                },
            ) => {
                let gate = commit_id.map(|id| self.hub.pending.gate(id));
                let _guard = gate
                    .as_ref()
                    .map(|g| g.lock().unwrap_or_else(|e| e.into_inner()));
                if let Some((revision, digest)) =
                    commit_id.and_then(|id| workspace.snapshot().receipt(id))
                {
                    if expected_head != Some(revision - 1) || expected_digest != Some(&digest) {
                        return Err(error(
                            "idempotency_conflict",
                            "commit_id already published with different guards",
                        ));
                    }
                    return Ok(
                        json!({"ok":true,"replayed":true,"revision":revision,"digest":digest}),
                    );
                }
                let tx = self.active.remove(session).ok_or_else(unknown_session)?;
                let snapshot =
                    self.hub
                        .commit(workspace, tx, expected_head, expected_digest, commit_id)?;
                return Ok(
                    json!({"ok": true, "revision": snapshot.revision(), "digest":snapshot.content_digest()}),
                );
            }
            (_, Abort { session }) => {
                self.active.remove(session).ok_or_else(unknown_session)?;
            }
            (Some(workspace), History { since, limit }) => {
                return super::history::page(&workspace.snapshot(), since, limit);
            }
            (Some(workspace), Changes { since }) => {
                let snapshot = workspace.snapshot();
                let changes = snapshot
                    .changes_since(since)
                    .map_err(|e| error("invalid_revision", e))?;
                return Ok(json!({
                    "ok": true, "revision": snapshot.revision(),
                    "digest": snapshot.content_digest(), "changes": changes
                }));
            }
            (Some(workspace), Head { name }) => {
                let snapshot = workspace.snapshot();
                let mut response = snapshot_reply(&snapshot);
                if let Some(name) = name {
                    response["version"] = json!(snapshot.version(name));
                }
                return Ok(response);
            }
        }
        Ok(json!({"ok": true}))
    }
}

#[cfg(not(unix))]
fn edit_and_verify(
    _: &Workspace,
    _: &mut Transaction,
    _: Vec<Replacement>,
    _: bool,
) -> Result<Value, Value> {
    Err(error("tests_disabled", "tests require Unix"))
}

#[cfg(unix)]
fn edit_and_verify(
    workspace: &Workspace,
    tx: &mut Transaction,
    mut edits: Vec<Replacement>,
    sandbox: bool,
) -> Result<Value, Value> {
    let rejected =
        |message: String| error("rejected", message.chars().take(1024).collect::<String>());
    normalize_edits(&mut edits).map_err(rejected)?;
    let mut candidate = tx.clone();
    candidate.edit_items(edits).map_err(rejected)?;
    workspace.rebase(&mut candidate).map_err(commit_error)?;
    // Keep selection, execution and commit guards on the same captured head.
    let snapshot = candidate
        .prepare(&candidate.base, None)
        .map_err(commit_error)?
        .snapshot;
    let tests = super::runner::affected(&candidate, &snapshot, sandbox)
        .map_err(|e| error("test_error", e))?;
    if tests["total"] != tests["passed"] {
        let mut reply = error(
            "test_failed",
            "affected tests failed or contained no checks",
        );
        reply["tests"] = tests;
        return Err(reply);
    }
    *tx = candidate;
    Ok(json!({"ok":true,"cache_hits":tx.cache_hits(),"tests":tests,
        "head_revision":tx.base_revision(),"digest":snapshot.content_digest()}))
}
