# bxwrp

A sandboxing tool (CLI, MCP).

Supports [bashkit](https://bashkit.sh), [bubblewrap](https://github.com/containers/bubblewrap) (Linux), and seatbelt / `sandbox-exec` (macOS).

## Usage

bxwrp documents itself:

- `bxwrp --help` lists the commands, the reference topics and the exit statuses.
- `bxwrp COMMAND --help` is a command's whole contract: its options and the config keys they set, what it reads and writes, its stdout and stderr, and its exit status.
- `bxwrp docs` lists the reference topics, and `bxwrp docs TOPIC` prints one: `config` (every key, where files are read from, how they merge), `example`, `mounts`, `backends`, `tools`, `mcp`, `shell` and `environment`.

It can also be used as a drop-in, non-interactive shell when symlinked to a name that is `sh` or `bash` or ends with `-sh` or `-bash`; see `bxwrp docs shell`.
