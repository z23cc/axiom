# Verify a session edit in one request

For trusted code on Unix, run `axiom sessions --allow-tests`. Send each
request on its own line.

```jsonl
{"op":"open","source":"module app\nfn amount() -> u64 { 1 }\ntest \"value\" { assert_eq(amount(), 2); }\n"}
{"op":"begin","session":"a"}
{"op":"edit_and_verify","session":"a","edits":[{"fn_name":"amount","code":"{ 2 }"}]}
```

Use the same nonempty edits array as `batch`. The server normalizes each
body or declaration fragment before staging it. The ordinary batch checker
validates the combined result, reusing incremental results for body edits.
Structural changes can require a fresh check. The candidate rebases onto
one captured head before test selection.

The server compares linked test digests against that head, including earlier
edits in the draft. Each digest covers the test and its transitive references.
The compiler conservatively treats matching strings as possible references.
New and changed tests run in the session test worker. Unchanged tests are
skipped. Zero selected tests is a successful check with both counts zero.

Success replaces the private draft and returns `ok`, `cache_hits`, numeric
`tests.total` and `tests.passed`, `head_revision` and `digest`. Pass the last
two as `expected_head` and `expected_digest` to a separate `commit` to
publish exactly what ran. No source, symbol graph or worker output is included.

Failure leaves the previous draft and published state intact. Check
`error.code` and `error.message`. A `test_failed` reply includes counts and
up to five failure messages of at most 256 characters each. A selected test
without checks fails. Without test permission the request returns
`tests_disabled`, even if no tests would have been selected.
