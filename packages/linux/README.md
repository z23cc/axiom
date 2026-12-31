# Linux amd64 native checks

From the checkout root, run `bash packages/linux/verify.sh` with Docker and
BuildKit. On an Arm host, Docker must support Linux amd64 emulation.

The build installs system dependencies and fetches locked Cargo dependencies
into the local `axiom-native-linux:trixie` image. To reuse the image after
source-only edits, run the check directly from the checkout root.

```sh
docker run --rm --platform linux/amd64 --network none \
  -v "$PWD:/checkout:ro" axiom-native-linux:trixie
```

The container copies sources into its own filesystem, builds the compiler,
runs the two native linker test suites and all package checks, then builds and
runs `all_native` and the pooled PostgreSQL example. PostgreSQL listens on a
private Unix socket. Loopback services and build outputs disappear on exit.
