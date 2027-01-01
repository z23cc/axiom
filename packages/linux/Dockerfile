FROM rust:1-trixie

RUN sed -i 's|http://deb.debian.org|https://deb.debian.org|g' /etc/apt/sources.list.d/debian.sources \
 && echo 'Acquire::Retries "5";' > /etc/apt/apt.conf.d/80-retries \
 && apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      clang z3 nodejs python3 pkg-config openssl postgresql redis-server libhiredis-dev \
      libicu-dev libpq-dev libsqlite3-dev libcurl4-openssl-dev \
 && rm -rf /var/lib/apt/lists/*

# Cache only locked Cargo dependencies. The test run uses the mounted checkout.
WORKDIR /deps
COPY Cargo.toml Cargo.lock ./
COPY packages/crypto/Cargo.toml packages/crypto/Cargo.lock packages/crypto/
COPY packages/textobs/Cargo.toml packages/textobs/Cargo.lock packages/textobs/
RUN for crate in . packages/crypto packages/textobs; do \
      mkdir -p "$crate/src" && touch "$crate/src/lib.rs" \
      && cargo fetch --locked --manifest-path "$crate/Cargo.toml" || exit 1; \
    done

WORKDIR /work
ENV CARGO_NET_OFFLINE=true
CMD ["bash", "/checkout/packages/linux/check.sh"]
