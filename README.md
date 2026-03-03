# asi-ants

Little antzy utils for working on ASI Chain.

## Usage

### Environment variables

Set these to avoid passing flags every time:

```bash
export ASI_CHAIN_PRIVATE_KEY="<hex-encoded private key>"
export ASI_NODE_HOST="localhost"      # default
export ASI_GRPC_PORT="40402"          # default
export ASI_HTTP_PORT="40403"          # default: gRPC port + 1
```

### `call` — Call a deployed contract

```
asi-ants call [OPTIONS] <URI> <METHOD> [ARGS]...
```

Looks up a contract by registry URI, invokes it with the given method and arguments, and prints the result from the `deployId` channel.

**Arguments:**

| Argument   | Description |
|------------|-------------|
| `<URI>`    | Registry URI (`rho:id:...`) |
| `<METHOD>` | Method name (e.g. `getNonce`, `lock`) |
| `[ARGS]`   | Arguments — auto-converted to Rholang types (see below) |

**Options:**

| Flag | Description |
|------|-------------|
| `-k`, `--private-key` | Private key hex (or `ASI_CHAIN_PRIVATE_KEY` env) |
| `-H`, `--host` | Node hostname (default: `localhost`) |
| `-p`, `--port` | gRPC port (default: `40402`) |
| `--http-port` | HTTP port for status checks (default: gRPC port + 1) |
| `-b`, `--big-phlo` | Use 5 billion phlo limit (needed for large deploys) |
| `--no-method` | Skip method dispatch — pass args directly to the contract |
| `--deploy-only` | Deploy without proposing; prints the deploy ID and exits |

**Argument type conversion:**

| Input | Rholang type |
|-------|-------------|
| `42`, `-1` | Int |
| `true`, `false` | Bool |
| `"hello"` | String (pass with shell quotes: `'"hello"'`) |
| `[1,2,3]` | List |
| `{"k":1}` | Map |
| `anything else` | String (auto-quoted) |

**Examples:**

```bash
# Query a contract (no extra args)
asi-ants call rho:id:abc123 getNonce -k $KEY

# Call with arguments
asi-ants call rho:id:abc123 lock 1000 '"0xRecipient"' -k $KEY

# Large deploy with big phlo
asi-ants call rho:id:abc123 deploy '[1,2,3]' -b -k $KEY

# Skip method dispatch
asi-ants call rho:id:abc123 "" 42 --no-method -k $KEY

# Deploy only (don't propose/wait)
asi-ants call rho:id:abc123 lock 1000 --deploy-only -k $KEY
```

### `result` — Get deploy result

```
asi-ants result [OPTIONS] <DEPLOY_ID>
```

Polls the node until the deploy is included in a block, then fetches the data from the `deployId` channel. Useful after `call --deploy-only`.

**Arguments:**

| Argument | Description |
|----------|-------------|
| `<DEPLOY_ID>` | Deploy ID hex returned by a previous deploy |

**Options:**

| Flag | Description |
|------|-------------|
| `-k`, `--private-key` | Private key hex (or `ASI_CHAIN_PRIVATE_KEY` env) |
| `-H`, `--host` | Node hostname (default: `localhost`) |
| `-p`, `--port` | gRPC port (default: `40402`) |
| `--http-port` | HTTP port (default: gRPC port + 1) |
| `--poll-interval` | Seconds between polls (default: `2`) |
| `--max-attempts` | Max poll attempts before giving up (default: `60`) |

**Example:**

```bash
# Deploy, then check result later
DEPLOY_ID=$(asi-ants call rho:id:abc123 lock 1000 --deploy-only -k $KEY)
asi-ants result $DEPLOY_ID -k $KEY
```

## Output

- Status messages and the generated Rholang code go to **stderr**.
- Contract return data goes to **stdout** (one line per value), making it easy to pipe or capture.

## License

Apache-2.0
