# Waydrop

Sends files, photos and copied text between your phone and your computer, over your own Wi-Fi.
Nothing goes through a server.

Being built: finding, pairing and sending work, on the command line
(`cargo run --release --example try`). The apps come next.

- `crates/link`: finds the other device, pairs with it, and sends files, encrypted (Noise `XX`).
  Two devices only trust each other once someone accepted the same six digits on both.
