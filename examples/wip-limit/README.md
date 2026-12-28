# A plugin for persuader-server

It limits how many work items may be in a lane of a board.

```sh
rustup target add wasm32-wasip2
cargo build --release --target wasm32-wasip2
```

Upload `target/wasm32-wasip2/release/wip_limit.wasm` on the page "Plugins", write the limits into its settings, for
example `{"in_progress": 3, "review": 2}`, and turn it on. The lanes are `backlog`, `ready`, `in_progress`, `review`
and `done`.

For a plugin of your own, copy this folder and [`plugin.wit`](../../wit/plugin.wit), and change the `path` in
`src/lib.rs`. What a plugin gets is in the [README of the server](../../README.md#plugins).
