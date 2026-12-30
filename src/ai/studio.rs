use crate::acp;
use crate::autofix::{auto_fix_source, render_autofix_json};
use crate::backend::worker;
use crate::codegen_llvm::compile_to_native;
use crate::json;
use crate::parser::parse_module;
use crate::smt::VerifyStatus;
use crate::tier_split::split_fullstack;
use crate::util::http::{self, Request};
use std::collections::BTreeSet;
use std::fs::DirBuilder;
use std::io;
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread;
use std::time::Instant;

pub struct RunningStudio {
    pub port: u16,
    pub url: String,
    /// Each request to `/api/` sends this in `X-Axiom-Token`.
    pub token: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl RunningStudio {
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

pub fn start_studio_background(port: u16) -> Result<RunningStudio, String> {
    let listener = TcpListener::bind(("127.0.0.1", port))
        .map_err(|e| format!("failed binding studio port {}: {}", port, e))?;
    let actual_port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = stop.clone();

    let token = secret()?;
    let studio = Arc::new(Studio {
        port: actual_port,
        token: token.clone(),
        work: Mutex::new(()),
    });
    let handle = thread::spawn(move || {
        for stream_res in listener.incoming() {
            if stop_clone.load(Ordering::SeqCst) {
                break;
            }
            if let Ok(mut stream) = stream_res {
                let studio = studio.clone();
                thread::spawn(move || studio.connection(&mut stream));
            }
        }
    });

    Ok(RunningStudio {
        port: actual_port,
        url: format!("http://127.0.0.1:{}", actual_port),
        token,
        stop,
        handle: Some(handle),
    })
}

pub fn serve_studio_blocking(port: u16) -> Result<(), String> {
    let st = start_studio_background(port)?;
    println!("✨ Axiom Studio live at {}/#{}", st.url, st.token);
    println!("   Open exactly this address. The part after # lets the page run your programs.");
    println!("   Interactive Z3 Verification, 1-Click Auto-Fix, 5% Audit, Native ARM64/Metal GPU & Wasm Split");
    if let Some(h) = st.handle {
        let _ = h.join();
    }
    Ok(())
}

/// What a connection needs to know about its server.
struct Studio {
    port: u16,
    token: String,
    /// One request at a time is worked on.
    work: Mutex<()>,
}

impl Studio {
    fn connection(&self, stream: &mut TcpStream) -> io::Result<()> {
        let request = match http::read_request(stream) {
            Ok(Some(request)) => request,
            Ok(None) => return Ok(()),
            Err(refusal) => return http::refuse(stream, refusal),
        };
        if let Err(refusal) = self.admit(&request) {
            return http::refuse(stream, refusal);
        }
        if (request.method.as_str(), request.path.as_str()) == ("GET", "/") {
            let page = STUDIO_HTML.as_bytes();
            return http::respond(stream, "200 OK", "text/html; charset=utf-8", page);
        }
        let api = match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/api/check") => check,
            ("POST", "/api/fix") => fix,
            ("POST", "/api/audit") => audit,
            ("POST", "/api/split") => split,
            ("POST", "/api/run_native") => run_native,
            _ => return http::refuse(stream, "404 Not Found"),
        };
        let payload = {
            let _one = self.work.lock().unwrap_or_else(|e| e.into_inner());
            api(&request.body)
        };
        let payload =
            payload.unwrap_or_else(|e| format!("{{\"ok\":false,\"error\":{}}}", json::esc(&e)));
        http::respond(stream, "200 OK", "application/json", payload.as_bytes())
    }

    /// The page itself is public on this machine. Everything else needs the token of the start URL.
    fn admit(&self, request: &Request) -> Result<(), http::Refusal> {
        request.from_this_site(self.port)?;
        let token = request.header("X-Axiom-Token")?;
        if request.path == "/" || token == Some(self.token.as_str()) {
            Ok(())
        } else {
            Err("403 Forbidden")
        }
    }
}

fn check(source: &str) -> Result<String, String> {
    let r = acp::analyze_source(source)?;
    Ok(format!(
        "{{\"ok\":true,\"human\":{},\"data\":{}}}",
        json::esc(&acp::render_check_human(&r)),
        acp::render_check_json(&r)
    ))
}

fn fix(source: &str) -> Result<String, String> {
    Ok(render_autofix_json(&auto_fix_source(source)?))
}

fn audit(source: &str) -> Result<String, String> {
    let text = acp::render_audit_manifest(source, false)?;
    Ok(format!("{{\"ok\":true,\"manifest\":{}}}", json::esc(&text)))
}

fn split(source: &str) -> Result<String, String> {
    let b = split_fullstack(&parse_module(source).map_err(|e| e.message)?)?;
    Ok(format!(
        "{{\"ok\":true,\"wasm_bytes\":{},\"exports\":{},\"schema_sql\":{},\"manifest\":{}}}",
        b.client_wasm.len(),
        json::str_array(&b.client_exports),
        json::esc(&b.schema_sql),
        b.rpc_manifest_json
    ))
}

fn run_native(source: &str) -> Result<String, String> {
    let rep = acp::analyze_source(source)?;
    if !rep.allows_codegen() {
        return Err(acp::render_check_human(&rep));
    }
    let proven: BTreeSet<String> = rep
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .map(|v| v.fn_name.clone())
        .collect();
    let m = parse_module(source).map_err(|e| e.message)?;
    let dir = std::env::temp_dir().join(format!("axiom_studio_{}", secret()?));
    let mut private = DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(&mut private, 0o700);
    private.create(&dir).map_err(|e| e.to_string())?;
    let ran = compile_to_native(&m, &proven, &dir.join("program"), false).map(|built| {
        let t0 = Instant::now();
        let outcome = worker::run(Command::new(&built.bin_path));
        (built, t0.elapsed(), outcome)
    });
    let _ = std::fs::remove_dir_all(&dir);
    let (built, time, outcome) = ran?;
    let status = outcome
        .result
        .map_err(|e| format!("{e}\n{}", outcome.output))?;
    Ok(format!(
        "{{\"ok\":true,\"compile_ms\":{},\"exec_ms\":{:.2},\"elided_checks\":{},\"status\":{},\"stdout\":{}}}",
        built.compile_ms,
        time.as_secs_f64() * 1000.0,
        built.elided_overflow_checks,
        json::esc(&status.to_string()),
        json::esc(&outcome.output)
    ))
}

fn secret() -> Result<String, String> {
    let bytes: [u8; 16] = worker::random().map_err(|e| e.to_string())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

const STUDIO_HTML: &str = r##"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>Axiom Studio — AI-Native Proof-Carrying IDE</title>
<style>
  :root { --bg:#0b0f17; --panel:#121826; --border:#243047; --fg:#e6edf7; --muted:#8fa3c0; --accent:#60a5fa; --ok:#34d399; --warn:#fbbf24; --err:#f87171; }
  * { box-sizing: border-box; }
  body { margin:0; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; background:var(--bg); color:var(--fg); height:100vh; display:flex; flex-direction:column; }
  header { padding:12px 20px; background:var(--panel); border-bottom:1px solid var(--border); display:flex; align-items:center; gap:12px; flex-wrap:wrap; }
  header h1 { margin:0; font-size:17px; letter-spacing:0.4px; }
  .badge { font-size:11px; padding:3px 8px; border-radius:999px; background:#1e293b; color:var(--accent); border:1px solid #334155; }
  .toolbar { display:flex; gap:8px; margin-left:auto; flex-wrap:wrap; }
  button, select { background:#1d283d; color:var(--fg); border:1px solid var(--border); padding:7px 13px; border-radius:8px; font-size:13px; cursor:pointer; transition:all .15s; }
  button:hover { border-color:var(--accent); background:#24334f; }
  button.primary { background:#2563eb; border-color:#3b82f6; font-weight:600; }
  button.magic { background:#059669; border-color:#10b981; font-weight:600; }
  main { flex:1; display:grid; grid-template-columns: 1.15fr 0.85fr; gap:1px; background:var(--border); min-height:0; }
  .pane { background:var(--bg); display:flex; flex-direction:column; min-height:0; }
  .pane-title { padding:8px 14px; font-size:12px; color:var(--muted); background:var(--panel); border-bottom:1px solid var(--border); text-transform:uppercase; letter-spacing:0.8px; }
  textarea { flex:1; width:100%; background:#0d1320; color:#dbeafe; border:none; padding:16px; font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size:13.5px; line-height:1.55; resize:none; outline:none; }
  pre { flex:1; margin:0; padding:16px; overflow:auto; font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size:13px; line-height:1.55; white-space:pre-wrap; }
</style>
</head>
<body>
<header>
  <h1>⚡ Axiom Studio</h1>
  <span class="badge">v0.4 · Z3 Formal Proofs · Apple Metal GPU · Wasm 1.0</span>
  <div class="toolbar">
    <select id="preset" onchange="loadPreset(this.value)">
      <option value="autofix">Preset: Messy Draft (Try Auto-Fix!)</option>
      <option value="gpu">Preset: 10M-Row Apple M5 Max GPU + SIMD</option>
      <option value="billing">Preset: Full-Stack Proven Billing</option>
    </select>
    <button class="primary" onclick="runApi('/api/check')">✓ Verify (Z3)</button>
    <button class="magic" onclick="runFix()">✨ Auto-Fix &amp; Synthesize</button>
    <button onclick="runApi('/api/audit')">🔍 5% Audit</button>
    <button onclick="runApi('/api/run_native')">🚀 Build &amp; Run Native/GPU</button>
    <button onclick="runApi('/api/split')">📦 Split Wasm</button>
  </div>
</header>
<main>
  <section class="pane">
    <div class="pane-title">Axiom Source (.ax)</div>
    <textarea id="editor" spellcheck="false"></textarea>
  </section>
  <section class="pane">
    <div class="pane-title">Compiler · Z3 Verifier · Silicon Output</div>
    <pre id="out">Click "✓ Verify (Z3)" or "✨ Auto-Fix &amp; Synthesize" to begin.</pre>
  </section>
</main>
<script>
const PRESETS = {
autofix: `module messy_draft

@server durable table Accounts {
    owner: u64,
    balance: u64,
}

typestate Payment {
    Pending { from: Key<Accounts>, to: Key<Accounts>, amount: u64 },
    Settled { receipt: u64 },
    Rejected { reason: str },
}

// Intentionally messy draft:
// 1. Missing \`uses { Accounts, Clock, AuditLog }\`
// 2. Missing u64 overflow guard on Accounts[p.to].balance += p.amount
// 3. Incomplete typed hole \`?delta\` in \`credit_exact\`
// Click "Auto-Fix & Synthesize" to repair everything to ✓ Proven!
@server
fn settle_draft(take p: Payment<Pending>, actor_id: u64) -> Payment<Settled> | Payment<Rejected>
    requires {
        p.amount > 0,
        p.from != p.to,
        Accounts[p.from].owner == actor_id,
    }
    ensures |result| {
        Accounts[p.from].balance + Accounts[p.to].balance
            == old(Accounts[p.from].balance + Accounts[p.to].balance),
    }
{
    if Accounts[p.from].balance < p.amount {
        return Payment.Rejected { reason: "insufficient_funds" };
    }
    Accounts[p.from].balance -= p.amount;
    Accounts[p.to].balance += p.amount;
    let ts = Clock.now();
    let id = AuditLog.record(p.from, p.to, p.amount, ts);
    Payment.Settled { receipt: id }
}

fn credit_exact(balance: u64, amount: u64) -> u64
    requires { balance <= 1000000, amount <= 1000000 }
    ensures |out| { out == balance + amount }
{
    balance + ?delta
}`,
gpu: `module silicon_10m

table Ledger {
    balance: u64,
}

fn main() -> u64
    uses { Ledger, Console }
{
    // 10,000,000 rows in 16KB page-aligned Unified Memory SoA!
    Ledger.fill_seq(10_000_000, 1);
    // Dispatches ZERO-COPY directly onto Apple Silicon Metal GPU:
    // balance[i] = balance[i] * 2 + 5
    Ledger.map_gpu(balance, 2, 5);
    // 16-way parallel NEON SIMD reduction across CPU cores!
    let total = Ledger.sum(balance);
    Console.print("10M-row Apple Metal GPU + SIMD total:", total);
    total
}`,
billing: `module billing_fullstack

@server durable table Accounts {
    owner: u64,
    balance: u64,
    ssn_last4: Secret<owner, str>,
}

@client reactive
fn render_balance(acct: Key<Accounts>) -> u64
    uses { Accounts }
{
    @server { Accounts[acct].balance }
}`
};

function loadPreset(k) { document.getElementById('editor').value = PRESETS[k]; }
loadPreset('autofix');

async function post(url) {
  const res = await fetch(url, {
    method: 'POST',
    headers: { 'X-Axiom-Token': location.hash.slice(1) },
    body: document.getElementById('editor').value,
  });
  if (res.status === 403) return { error: 'Open the address that `axiom studio` printed, with the part after #.' };
  if (!res.ok) return { error: await res.text() };
  return res.json();
}

async function runApi(url) {
  const out = document.getElementById('out');
  out.textContent = 'Running ' + url + '...';
  const data = await post(url);
  out.textContent = data.error ? data.error : data.status ? (
    `Compile: ${data.compile_ms}ms | Exec: ${data.exec_ms}ms | Elided Checks: ${data.elided_checks} | ${data.status}\n\n${data.stdout}`
  ) : data.human || data.manifest || JSON.stringify(data, null, 2);
}

async function runFix() {
  const out = document.getElementById('out');
  out.textContent = 'Running Auto-Fix + Z3 Synthesis...';
  const data = await post('/api/fix');
  if (data.error) { out.textContent = data.error; return; }
  if (data.fixed_source) document.getElementById('editor').value = data.fixed_source;
  out.textContent = `Fully Proven: ${data.fully_proven}\n\nApplied Fixes:\n` +
    (data.applied_fixes || []).map(x => '  • ' + x).join('\n') +
    '\n\nFinal Check:\n' + JSON.stringify(data.final_check, null, 2);
}
</script>
</body>
</html>
"##;
