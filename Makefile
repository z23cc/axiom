.PHONY: build bootstrap test test-fast seed package clean

# Fast 3-stage pure-assembly self-hosting build (ZERO Rust, ZERO LLVM; ~3s)
build:
	sh bootstrap/rebuild-asm.sh --fast

# Full 3-stage pure-assembly self-hosting build + all 65+ compiler test suites
bootstrap:
	sh bootstrap/rebuild-asm.sh

# Run the full self-hosted verification and compiler test suite
test: build
	sh bootstrap/check.sh "$(CURDIR)/target/bootstrap/axiomc-native"
	./axiom self-host

# Run all 64 compiler test suites in parallel across CPU cores (~25-30s)
test-fast: build
	sh bootstrap/run-fast-tests.sh "$(CURDIR)/target/bootstrap/axiomc-native"
	./axiom self-host

# Regenerate pure-assembly Stage-0 seeds (arm64 + x86_64) and SHA256SUMS
seed:
	sh bootstrap/update-seed.sh

# Package standalone zero-Rust toolchain tarball into dist/
package:
	sh scripts/package-axiomc.sh

clean:
	rm -rf target/bootstrap dist
