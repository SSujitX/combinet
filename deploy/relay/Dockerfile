# Combinet relay server image.
#   docker build -f deploy/relay/Dockerfile -t combinet-relay .
#   docker run -d --name combinet-relay --cap-add NET_ADMIN --device /dev/net/tun \
#     -p 51877:51877/udp -e COMBINET_KEY=<key> combinet-relay
FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked -p combinet-relay

FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends iproute2 iptables curl ca-certificates \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/combinet-relay /usr/local/bin/combinet-relay
EXPOSE 51877/udp
ENTRYPOINT ["combinet-relay"]
CMD ["serve"]
