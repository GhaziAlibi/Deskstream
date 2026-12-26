FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY . .
# The caches make the next build compile only what changed.
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
    cargo build --release --locked -p server && cp target/release/deskstream-server /deskstream-server

FROM debian:bookworm-slim
RUN useradd --system --create-home --home-dir /var/lib/deskstream deskstream
COPY --from=build /deskstream-server /usr/local/bin/
USER deskstream
VOLUME /var/lib/deskstream
EXPOSE 8443/tcp 8443/udp
ENTRYPOINT ["deskstream-server"]
CMD ["run"]
