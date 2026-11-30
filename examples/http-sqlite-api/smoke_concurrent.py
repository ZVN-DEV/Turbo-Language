"""Run from the repo root: python3 examples/http-sqlite-api/smoke_concurrent.py turbo/target/release/turbolang"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
from http.client import HTTPConnection
import json
from pathlib import Path
import socket
import sqlite3
import subprocess
from tempfile import TemporaryDirectory
from threading import Barrier
import time


def request(port, title=None, status=None, path="/todos"):
    conn = HTTPConnection("127.0.0.1", port, timeout=5)
    try:
        if title is None:
            conn.request("GET", path)
        else:
            conn.request("POST", path, title.encode(), {"Content-Type": "text/plain"})
        response = conn.getresponse()
        expected = status or (200 if title is None else 201)
        assert response.status == expected, (response.status, response.read())
        assert response.getheader("Content-Type").split(";")[0] == "application/json"
        return json.loads(response.read())
    finally:
        conn.close()


@contextmanager
def server(command, directory):
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        port = reservation.getsockname()[1]
    child = subprocess.Popen([*command, str(port)], cwd=directory, stdout=subprocess.DEVNULL)
    try:
        deadline = time.monotonic() + 20
        while True:
            if child.poll() is not None:
                raise RuntimeError(f"server exited with status {child.returncode}")
            try:
                request(port)
                break
            except ConnectionRefusedError:
                pass
            if time.monotonic() >= deadline:
                raise TimeoutError("server did not start")
            time.sleep(0.05)
        yield port
    finally:
        child.kill()
        child.wait(timeout=5)


def exercise(port):
    seed = request(port)
    assert seed == [
        {"id": 1, "title": "learn turbo", "done": 1},
        {"id": 2, "title": "ship sqlite builtin", "done": 0},
    ], seed
    titles = []
    snapshots = []
    with ThreadPoolExecutor(max_workers=4) as pool:
        for wave in range(4):
            barrier = Barrier(4, timeout=5)

            def client(title):
                barrier.wait()
                return request(port, title=title)

            new_titles = [f'Plan "{wave}"', f"Pack café order {wave}"]
            batch = [new_titles[0], None, new_titles[1], None]
            jobs = [pool.submit(client, title) for title in batch]
            for title, job in zip(batch, jobs):
                result = job.result(timeout=10)
                if title is None:
                    assert len(seed) + len(titles) <= len(result) <= len(seed) + len(titles) + 2
                    snapshots.append(result)
                else:
                    assert result == {"ok": True, "title": title}, result
            titles.extend(new_titles)
    rows = request(port)
    assert rows[:2] == seed
    assert [row["id"] for row in rows] == list(range(1, len(titles) + 3)), rows
    assert sorted((row["title"], row["done"]) for row in rows[2:]) == sorted((t, 0) for t in titles)
    assert all(snapshot == rows[:len(snapshot)] for snapshot in snapshots), snapshots
    return rows


def complete(port, todo_id, status=200):
    return request(port, title="", status=status, path=f"/todos/complete?id={todo_id}")


def exercise_completion(port, directory, rows):
    # A reader can allow UPDATE ... RETURNING to yield a row, then prevent
    # the write transaction from committing. Success requires a committed update.
    target = rows[-1]
    with closing(sqlite3.connect(directory / "todos.db")) as reader:
        reader.execute("BEGIN")
        reader.execute("SELECT done FROM todos WHERE id=?", (target["id"],)).fetchone()
        assert complete(port, target["id"], 500)["error"]
    assert request(port) == rows

    for path in ("/todos/complete", "/todos/complete?id=0", "/todos/complete?id=12x",
                 "/todos/complete?id=-1", "/todos/complete?id=9223372036854775808"):
        assert request(port, title="", status=400, path=path)["error"]
    assert complete(port, 999999, 404)["error"]
    assert request(port) == rows

    # Two clients retry the same ID while two others complete different rows.
    selected = [target, target, rows[2], rows[3]]
    barrier = Barrier(len(selected), timeout=5)

    def finish(row):
        barrier.wait()
        assert complete(port, row["id"]) == dict(row, done=1)

    with ThreadPoolExecutor(max_workers=len(selected)) as pool:
        list(pool.map(finish, selected))
    ids = {row["id"] for row in selected}
    expected = [dict(row, done=1) if row["id"] in ids else row for row in rows]
    assert request(port) == expected
    return expected


def run(compiler, mode):
    with TemporaryDirectory(prefix="turbo-todos-") as tmp:
        directory = Path(tmp)
        source = Path(__file__).resolve().with_name("main.tb")
        if mode == "aot":
            binary = directory / "todo-api"
            subprocess.run([compiler, "build", source, "-o", binary], cwd=directory,
                           check=True, timeout=90)
            command = [binary]
        else:
            command = [compiler, "run", source, "--"]
        with server(command, directory) as port:
            # Verify this server reads our temporary DB before submitting any writes.
            with closing(sqlite3.connect(directory / "todos.db")) as db:
                db.execute("BEGIN EXCLUSIVE")
                assert request(port, status=500)["error"]
                assert request(port, title="waiting for the database", status=500)["error"]
            rows = exercise_completion(port, directory, exercise(port))
        with server(command, directory) as port:
            restored = request(port)
            assert restored == rows, restored
            assert complete(port, rows[-1]["id"]) == rows[-1]
        print(f"{mode}: four waves of 2 POSTs and 2 GETs passed, locked GET and POST "
              f"returned 500, completion/retry/rollback verified, all {len(rows)} rows matched after restart")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    args = parser.parse_args()
    for mode in ("aot", "jit"):
        run(args.compiler.resolve(), mode)
