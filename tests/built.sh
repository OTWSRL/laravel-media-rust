#!/bin/sh
# Checks that e2e/build.sh hands back the binary cargo built, where a cargo settings file sends
# the build somewhere else: ./tests/built.sh
#
# It builds a program of three lines in a folder of its own under target/, whose settings name
# a build target, as a developer's ~/.cargo/config.toml may. Cargo then builds into
# target/<triple>/debug, and at target/debug, where a path put together by hand would look, a
# stand-in waits that says so when it is run.
set -eu
unset CDPATH CARGO_BUILD_TARGET CARGO_TARGET_DIR
cd "$(dirname "$0")/.."
build="$PWD/e2e/build.sh"
work="$PWD/target/built-check"
rm -rf "$work"
mkdir -p "$work/src" "$work/.cargo" "$work/target/debug"
host=$(rustc -vV | sed -n 's/^host: //p')
cat > "$work/Cargo.toml" <<TOML
[package]
name = "built-check"
version = "0.0.0"
edition = "2024"

[[bin]]
name = "built-check"
path = "src/main.rs"

[workspace]
TOML
printf '[build]\ntarget = "%s"\n' "$host" > "$work/.cargo/config.toml"
printf 'fn main() {\n    println!("built now");\n}\n' > "$work/src/main.rs"
printf '#!/bin/sh\necho "an earlier build"\n' > "$work/target/debug/built-check"
chmod +x "$work/target/debug/built-check"
(cd "$work" && cargo generate-lockfile --offline >/dev/null 2>&1)

bin=$(cd "$work" && "$build" built-check 2>/dev/null)
said=$("$bin")
if [ "$said" != "built now" ]; then
    echo "e2e/build.sh handed back '$bin', which says '$said': not the binary cargo built." >&2
    exit 1
fi
case "$bin" in
    "$work/target/$host/debug/built-check") ;;
    *)
        echo "e2e/build.sh handed back '$bin', and cargo built into target/$host/debug." >&2
        exit 1
        ;;
esac
rm -rf "$work"
echo "e2e/build.sh hands back the binary cargo built."
