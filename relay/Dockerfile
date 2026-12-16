# cpy relay. Build: docker build -t cpy-relay relay/
FROM rust:1-slim AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

FROM debian:stable-slim
RUN useradd --system --no-create-home relay
COPY --from=build /src/target/release/cpy-relay /usr/local/bin/cpy-relay
USER relay
ENV PORT=8787
EXPOSE 8787
CMD ["cpy-relay"]
