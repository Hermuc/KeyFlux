# Rust 插件模板

1. 复制本目录到 `plugins/examples/` 下，改 `plugin.json` 的 id。
2. 把 `Cargo.toml` 的 package/bin 名改成与 id 一致。
3. 加入 `plugins/Cargo.toml` 的 workspace members。
4. 运行 `make rust-plugins`，产物落到 `bin/<id>.exe`。
5. `make sync-plugins` 后，部署树 `data/plugins/<id>` 只包含 plugin.json 与 bin。

调试：插件可以直接运行，手工向 stdin 输入 JSON-RPC：

~~~text
{"jsonrpc":"2.0","id":"1","method":"plugin.hello","params":{}}
{"jsonrpc":"2.0","id":"2","method":"plugin.init","params":{}}
~~~

协议细节见 `docs/PLUGIN-PROTOCOL.md`（P1 产出）。
