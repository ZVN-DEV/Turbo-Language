# http-sqlite-api

**HTTP in, SQLite under, JSON out, one binary.**

A tiny todo API backed by a real, embedded SQLite database — written entirely
in Turbo. There is no external database server and no `libsqlite3` dependency:
the SQLite engine is vendored into the compiler and linked straight into the
binary, so `turbolang build` produces a single self-contained executable.

## Run it

Straight from source with the JIT:

```bash
turbolang run examples/http-sqlite-api/main.tb
```

Or build the self-contained native binary:

```bash
turbolang build examples/http-sqlite-api/main.tb -o todo-api
./todo-api
```

Either way it opens (creating on first run) a `todos.db` file in the current
directory, inserts the two initial rows once, and listens on <http://127.0.0.1:8080>.

Pass an optional port to run another instance: `./todo-api 9000` or
`turbolang run examples/http-sqlite-api/main.tb -- 9000`. Use a separate working
directory for an independent database.

## Routes

| Method | Path      | Description                                   |
|--------|-----------|-----------------------------------------------|
| GET    | `/todos`  | Returns all todos as a JSON array.            |
| POST   | `/todos`  | Body is the todo title (plain text). Inserts it and returns an acknowledgement with the saved title. |
| POST   | `/todos/complete?id=2` | Marks the todo with the given `id` complete. Returns HTTP 200 and the todo as JSON, including `done: 1`, on every successful request. Returns HTTP 404 for a missing todo and HTTP 400 if `id` is missing or is invalid. |

## Try it with curl

List the seeded todos:

```bash
curl -s http://127.0.0.1:8080/todos
# [{"id":1,"title":"learn turbo","done":1},{"id":2,"title":"ship sqlite builtin","done":0}]
```

Add a todo (the request body is the title):

```bash
curl -s -X POST -d 'write the README' http://127.0.0.1:8080/todos
# {"ok":true,"title":"write the README"}
```

List again — the new row has been persisted to SQLite:

```bash
curl -s http://127.0.0.1:8080/todos
# [ ... ,{"id":3,"title":"write the README","done":0}]
```

Mark the todo complete by passing its positive 64-bit integer ID in the query
string. The request needs no body. Repeat it to get the same response.

```bash
curl -s -X POST 'http://127.0.0.1:8080/todos/complete?id=3'
# {"id":3,"title":"write the README","done":1}

curl -si -X POST 'http://127.0.0.1:8080/todos/complete?id=9999'
# HTTP 404 with {"error":"todo not found"}
```

Because the data lives in `todos.db`, it survives restarts. Delete the file to
start fresh:

```bash
rm todos.db
```

## How it works

The relevant SQLite builtins:

```turbo
let db = sqlite_open("todos.db")?              // i64 ! str  (Result)
sqlite_exec(db, "CREATE TABLE ...")?           // unit ! str
let stmt = sqlite_prepare(db, "SELECT ...")?   // i64 ! str
while sqlite_step(stmt) == 1 {                 // 1 = row, 0 = done, -1 = error
    let id    = sqlite_column_int(stmt, 0)
    let title = sqlite_column_str(stmt, 1)
    let done  = sqlite_column_int(stmt, 2)
}
sqlite_finalize(stmt)

let ins = sqlite_prepare(db, "INSERT INTO todos (title, done) VALUES (?, 0)")?
sqlite_bind_str(ins, 1, title)                 // 1-based parameter index
sqlite_step(ins)
sqlite_finalize(ins)
```

The completion handler binds the `id` with `sqlite_bind_int` and uses a single
`UPDATE ... RETURNING` statement to set `done` and read the updated row. A
statement that finishes without a row produces a 404. When a row is returned,
the handler steps the statement through completion before sending a 200.

Failures surface as `Result` errors carrying the SQLite error message, so
nothing panics — the handlers turn any error into a JSON `{"error": ...}`
response with HTTP 500. Startup failures exit before listening.

Response strings are encoded by `to_json` / `to_json_array`, including quotes,
backslashes, Unicode and non-NUL control characters. Embedded NUL bytes remain
outside the current runtime string contract.

## Regression tests

The CLI integration tests build and run this example in both JIT and native AOT
on macOS/Linux, then exercise POST, GET and persistence across a forced restart:

```bash
cargo test -p turbo-cli --manifest-path turbo/Cargo.toml --test http_sqlite_api
```

They use temporary databases and isolated ports. The serializer-only test also
runs on Windows; HTTP tests wait for native Windows networking support.

For the concurrent Linux smoke, run
`python3 examples/http-sqlite-api/smoke_concurrent.py turbo/target/release/turbolang`
from the repository root. It checks interleaved reads and writes, simultaneous
completion requests for the same todo, invalid and missing IDs, and a write
that fails at commit. After a forced restart it verifies every saved row in
both JIT and native AOT.
