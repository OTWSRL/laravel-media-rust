# syntax=docker/dockerfile:1
#
# The example site, as one image for every copy: it serves, migrates and works the queue, by
# its argument. `./test-all.sh` builds it for the two-copy test, from the folder that holds
# this repository and the admin's beside it:
#
#   docker build -f laravel-media-rust/tests/stack/Dockerfile -t media-site .
#
# What goes to the builder is named in Dockerfile.dockerignore beside this file: the two
# crates' sources and nothing else.

FROM rust:1.100.1-slim-trixie AS build
# A C compiler, cmake and perl for the crates that carry C: the TLS library the store's client
# is built with.
RUN apt-get update \
    && apt-get install -y --no-install-recommends build-essential cmake perl pkg-config \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
# How many crates cargo builds at once. Unset, it uses every core the builder has.
ARG CARGO_BUILD_JOBS
COPY laravel-admin-rust laravel-admin-rust
COPY laravel-media-rust laravel-media-rust
WORKDIR /src/laravel-media-rust
# The registry and the build folder are kept between builds in the builder's cache, and are in
# no layer of the image. `--locked`: the versions are the lock file's, or the build stops.
#
# cargo knows what changed by the files' times, and a file copied in keeps the time it had on
# the machine it came from, which can be older than what the kept build folder was built from:
# a tree checked out from an older commit, or another tree altogether, would then be linked
# from the newer one's work. So the two crates' own files are given this moment's time:
# whenever this step runs, both are compiled from what was copied in, and only the crates they
# depend on are reused. The kept build folder itself is left as it is.
RUN --mount=type=cache,id=media-tests-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=media-tests-target,target=/src/laravel-media-rust/target \
    find /src/laravel-admin-rust /src/laravel-media-rust -path /src/laravel-media-rust/target -prune -o -type f -exec touch {} + \
    && cargo build --locked --profile stack -p media-site --no-default-features --features postgres,s3 \
    && cp target/stack/media-site /media-site

FROM debian:trixie-slim
# The certificate authorities, for a store reached over TLS.
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=build /media-site /media-site
# Not root, and by number.
USER 10001:10001
WORKDIR /srv
ENV SERVER_HOST=0.0.0.0 \
    SERVER_PORT=8000
EXPOSE 8000
STOPSIGNAL SIGTERM
ENTRYPOINT ["/media-site"]
