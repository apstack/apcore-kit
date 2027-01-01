# One trusted Node process per invocation

Run these commands from the repository root with the TypeScript package built
and its embedded CLI peers installed. Node 20.10 or newer is required.

```sh
node typescript/examples/cli/isolated/run.mjs greet --name Ada --json
node typescript/examples/cli/isolated/run.mjs greet --name Ada --mode crash
EXAMPLE_TIMEOUT_MS=1000 node typescript/examples/cli/isolated/run.mjs greet --name Ada --mode stall
node typescript/examples/cli/isolated/run.mjs greet --name Ada --mode wait
```

Press Ctrl+C during the last command to observe cooperative cleanup. A Node
parent that starts the launcher with `fork` can send `child.send("cancel")`
on any platform. On Windows, use that message for programmatic cancellation
because `child.kill("SIGINT")` terminates the process immediately. The
launcher always writes one JSON outcome to stdout. The first command prints

```json
{"ok":true,"exitCode":0,"result":{"greeting":"Hello, Ada","calls":1},"moduleId":"example.greet"}
```

Import `runIsolated(args, { timeoutMs, signal })` from `./host.mjs` to opt in
from a long-lived host. Each invocation forks the fixed `worker.mjs` entry.
Its Core registry, in-memory audit sink and ESM state start fresh every time.
Both worker output streams go to the parent's stderr, including module-load
logs. Only the embedded `runCli` outcome travels back over IPC.

The parent waits for the child to close. Normal CLI outcomes keep their exit
codes. The example maps crashes to 1, an invalid timeout to 2, timeout to 124
and cancellation to 130. The deadline includes startup and defaults to ten
seconds. The parent asks the worker to abort and allows 300 ms for cleanup
before force-stopping the direct child. A forced stop cannot undo side effects
or guarantee an audit record. Avoid automatic retries of writes.

**Use only trusted code.** This example provides no security sandbox. The
worker inherits the host's environment and OS permissions. The allow-all
authorizer is for this local demo only. The host manages one direct child
with no process tree supervision, pooling or result streaming.
