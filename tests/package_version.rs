use axiom::{acp, cert, parser::parse_module};

#[test]
fn mcp_initialize_reports_the_package_version() {
    let response = acp::handle_mcp_message(
        &mut acp::McpState::default(),
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
    )
    .unwrap();
    let reply: serde_json::Value = serde_json::from_str(&response).unwrap();
    assert_eq!(
        reply["result"]["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );
}

#[test]
fn proof_certificates_record_the_compiler_package_version() {
    let module = parse_module("module m\nfn main() -> u64 { 0 }").unwrap();
    let report = acp::analyze_module(&module);
    let certificate = cert::build_proof_certificate(&module, &report, "native", b"program");
    assert_eq!(certificate.version, env!("CARGO_PKG_VERSION"));
}
