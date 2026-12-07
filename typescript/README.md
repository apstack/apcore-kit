# APCore Kit for TypeScript

```sh
npm install apcore-kit
```

Import Core from `apcore-kit/core`, the Toolkit from `apcore-kit/toolkit` or the package root, and browser-safe code from `apcore-kit/toolkit/browser`. Server and command-line integrations are available from `apcore-kit/mcp`, `apcore-kit/a2a`, and `apcore-kit/cli`. Core's Node-only entries live under `apcore-kit/core/{full,config,discovery,sys-modules,events,compiler}`.

The package installs the `apcore-mcp`, `apcore-a2a`, and `apcore-cli` commands. The CLI's keyring-based device login requires a separate `keytar` installation. To use file-based login storage, set `auth.device.token_storage` to `file`.

[APCore Kit documentation](https://apcore-kit.apstack.org/)
