# The rendezvous server, as a container.
#
# Built from the workspace root:
#
#   docker build -f rendezvous/deploy/Dockerfile -t multiout-rendezvous .
#   docker run -p 45780:45780/udp multiout-rendezvous
#
# The port is UDP — a platform that only forwards TCP (Railway, most PaaS
# front ends) cannot host this. A plain VPS or Fly.io can.

FROM rust:1-slim AS build
WORKDIR /src
COPY . .
# Only the server and the crate it depends on; the audio engine, the GUI and
# the Windows-only crates never enter the container.
RUN cargo build --release -p multiout-rendezvous

FROM debian:stable-slim
# No shell tricks, no state on disk: the server keeps everything in memory and
# forgets a room a minute after both sides stop talking.
COPY --from=build /src/target/release/rendezvous /usr/local/bin/rendezvous
EXPOSE 45780/udp
USER nobody
ENTRYPOINT ["/usr/local/bin/rendezvous"]
CMD ["--port", "45780"]
