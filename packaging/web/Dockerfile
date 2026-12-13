# Editor build only. Browser and store builds consume the resulting archive.
FROM docker.io/library/rust:1.100.1-bookworm@sha256:e8e9a26557403bec5a37ba8b0c3f57ec0992f984ade7dee820071ab418a86b85 AS build
ENV CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR=/work/target DIST=/out
RUN apt-get update && apt-get install -y --no-install-recommends clang zip && rm -rf /var/lib/apt/lists/*
RUN rustup target add wasm32-unknown-unknown
WORKDIR /work
# Use the CLI that matches the locked library. Do not install it on the host.
RUN --mount=type=bind,source=Cargo.lock,target=/work/Cargo.lock --mount=type=cache,id=aha-effectcraft-web-registry,target=/usr/local/cargo/registry version="$(awk '/^name = "wasm-bindgen"/ {getline; split($0, v, "\""); print v[2]; exit}' Cargo.lock)" && \
    test -n "$version" && cargo install wasm-bindgen-cli --locked --version "=$version"
ARG EFFECTCRAFT_BUILD_SHA=local-worktree
# Keep source and intermediate objects out of the output layers. Export only /out.
RUN --mount=type=bind,source=.,target=/work,rw --mount=type=cache,id=aha-effectcraft-web-registry,target=/usr/local/cargo/registry --mount=type=cache,id=aha-effectcraft-web-git,target=/usr/local/cargo/git \
    sed -i 's/\r$//' packaging/env.sh packaging/web/package.sh && \
    cargo fetch --locked --target wasm32-unknown-unknown --target "$(rustc -vV | awk '/^host:/ {print $2}')" && \
    sha256sum Cargo.lock > /tmp/input-lock && \
    CARGO_NET_OFFLINE=true bash packaging/web/package.sh && sha256sum -c /tmp/input-lock
FROM scratch
COPY --from=build /out/ /
