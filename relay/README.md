# cpy relay

Lets paired cpy devices sync when they are not on the same network.

The relay only moves bytes. Every session between two devices is a Noise handshake
end to end, and items held for an offline device are sealed to that device's key
(Noise `X`). The relay cannot read clipboard content.

## What it does

- Keeps a control connection per online device.
- Joins two devices when one dials the other (`/ws`, see `src/main.rs` for the protocol).
- Holds items for offline devices: up to 10 MB each, 50 MB per device, 24 hours.
  Held items live in memory, so a restart drops them.

## Run

```sh
cargo run --release            # listens on :8787
PORT=9000 cargo run --release  # another port
```

`CPY_RELAY_MAX_HELD_MB` caps memory used for held items (default 2048).

`GET /` answers `cpy relay ok` for health checks.

## Deploy

```sh
docker build -t cpy-relay relay/
docker run -d --restart unless-stopped -p 8787:8787 --name cpy-relay cpy-relay
```

Put it behind HTTPS (Caddy, Traefik or nginx) on a domain, for example
`relay.example.com`, with WebSocket upgrades passed through. Then in each cpy app,
open **Different networks > Relay server** and enter `wss://relay.example.com`.

Caddy example:

```
relay.example.com {
    reverse_proxy 127.0.0.1:8787
}
```

## Limits to know

- A device's id is its public key. Anyone who knows it could ask the relay to deliver
  items held for it. They would get only sealed blobs they cannot open, but the
  rightful device would then miss them. Ids are shared only during pairing.
- No rate limiting yet. Put it behind a proxy that limits connections per IP if it is
  open to the internet.
