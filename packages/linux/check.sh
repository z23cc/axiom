#!/usr/bin/env bash
# Runs inside the disposable container, with only loopback networking.
set -euo pipefail
cd /work
test "$(uname -sm)" = 'Linux x86_64'
rustc --version
pkg-config --print-errors --exists 'libcurl >= 8.14.1' hiredis hiredis_ssl
curl --version
curl --version | grep -w 'wss'
redis-server --version
echo "hiredis_ssl $(pkg-config --modversion hiredis_ssl)"

# Compile a fresh copy without writing to the host or importing host artifacts.
tar -C /checkout --exclude=target --exclude=.axiom --exclude=__pycache__ -cf - \
    Cargo.toml Cargo.lock build.rs src runtime packages tests examples bench bootstrap docs README.md \
    | tar -xf -
cargo build --locked --bin axiom
cargo test --locked --test optimization -- native_link:: compact_native_link::

export AXIOM="$PWD/target/debug/axiom"
for pkg in proc osio temporal crypto https postgres sqlite redis textobs example; do
    bash "packages/$pkg/verify.sh"
done
check_consumer() {
    local project=$1 result
    "$AXIOM" build "packages/$project" -o target/consumer
    LC_ALL=C readelf -h target/consumer | grep -E "Machine:.*X86-64"
    result=$(target/consumer)
    echo "$project $result"
    test "$result" = '[Axiom Native] true'
}
check_consumer all_native

# Exercise real libpq on a private socket. No TCP listener or host credentials.
export PGHOST PGUSER=postgres
PGHOST=$(mktemp -d)
chown postgres "$PGHOST"
pgbin=$(pg_config --bindir)
runuser -u postgres -- "$pgbin/initdb" -D "$PGHOST/db" --auth=trust --no-sync >/dev/null
runuser -u postgres -- "$pgbin/pg_ctl" -D "$PGHOST/db" -l "$PGHOST/log" \
    -o "-k $PGHOST -c listen_addresses=''" -w start
trap 'runuser -u postgres -- "$pgbin/pg_ctl" -D "$PGHOST/db" -m fast -w stop' EXIT
check_consumer postgres/pooled_example
