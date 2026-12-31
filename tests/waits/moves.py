"""What becomes of the library's files when `media:move` is cut, doubled, or met by others on its way.

`./tests/waits/moves.sh <server>` runs this. The command is a program of its own here, beside the example site and
its worker. The files go from the site's folder to a bucket and back again. After each scenario the same is asked:
every file the library shows is there, at the address it is shown at, and is what was uploaded; and neither place
holds a file that no record names.

The moments, and how each is held open: a proxy in front of the store holds one request back, and a second
connection holds an item's row.

- Killed while the first file is on its way to the store, once it is written and before it is read again, before
  its record is turned over, and while the old files are being removed. The next run leaves that file alone for as
  long as the killed one had claimed it (on PostgreSQL those three minutes are waited for; elsewhere the test ends
  the claim), and then goes on.
- Told to stop, by a signal, while a file is on its way.
- Two runs at once, of which the first is held at its first file: the second moves all others, no file is copied
  twice, and both end well.
- While a file is on its way: it is deleted, another one is deleted, a third one is given a new title, a picture's
  sizes are made, and a copy of the site that still stores new files at the old place takes an upload.
- A store that says it is full, that refuses, that has no such bucket, and that answers with another file than it
  was given.
- A file of 96 megabytes, and how much memory it takes to move it.

The store's key and secret come in MEDIA_TEST_STORE_KEY and MEDIA_TEST_STORE_SECRET and the test
accounts' password in WAITS_PASSWORD; none is printed, and neither key is in anything the command said.
"""
import asyncio
import hashlib
import json
import os
import re
import signal
import subprocess
import sys
import time
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import slow  # noqa: E402  (reads the same settings; nothing of it runs on being read)
import stops  # noqa: E402
import waits as w  # noqa: E402

THERE = ["--from", "public", "--to", "s3"]
BACK = ["--from", "s3", "--to", "public"]
# What every program of the site is started with while new files go to its folder.
AT_HOME = {"MEDIA_DISK": "public"}
# The most memory the command may take, in megabytes, whatever it moves. As it is built for the tests it takes about forty on
# macOS and just under a hundred on Linux, for a file of 96 megabytes as for one of 288. One that held the file would take
# that and the file's length.
MOST_MEMORY = 130
# Runs a command, and says the most memory it took. A small program does it: Linux counts what whoever starts a command had
# itself into the command's own, and this test holds files.
SAYS_ITS_MEMORY = """
import resource, subprocess, sys
code = subprocess.call(sys.argv[1:], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
print(resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss)
sys.exit(code)
"""


class Store(stops.HeldStore):
    """The proxy in front of the store, which notes each file that is written and can answer in the store's place."""

    def __init__(self):
        self.written, self.says, self.alters = [], None, False
        super().__init__()

    async def handle(self, sender, back):
        try:
            store, to_store = await asyncio.open_connection("127.0.0.1", slow.STORE)
        except OSError:
            back.close()
            return
        asked = {"back": back}
        await asyncio.gather(self.pump(sender, to_store, True, asked), self.pump(store, back, False, asked))

    async def handed_on(self, data, asked):
        """What is done before a sender's bytes go on: whether they do."""
        kind, _, rest = data.partition(b" ")
        if kind not in (b"PUT", b"GET", b"HEAD", b"POST", b"DELETE"):
            return True
        asked["last"] = kind
        if kind == b"PUT":
            path = rest.split(b" ", 1)[0].decode().split("?")[0]
            self.written.append(path.split(slow.FOLDER_OF_THE_BUCKET + "/", 1)[-1])
            if self.says:
                status, code = self.says
                body = f'<?xml version="1.0"?><Error><Code>{code}</Code><Message>{code}</Message></Error>'
                asked["back"].write(f"HTTP/1.1 {status}\r\ncontent-type: application/xml\r\ncontent-length: {len(body)}\r\n"
                                    f"connection: close\r\n\r\n{body}".encode())
                await asked["back"].drain()
                asked["back"].close()
                return False
        if self.kind == kind:
            if self.passes:
                self.passes -= 1
            else:
                self.kind = None
                await self.held_back()
        return True

    async def pump(self, reader, writer, to_the_store, asked):
        try:
            while True:
                data = await reader.read(65536)
                if not data:
                    break
                if to_the_store:
                    if not await self.handed_on(data, asked):
                        break
                elif self.alters and asked.get("last") == b"GET":
                    head, _, body = data.partition(b"\r\n\r\n") if data.startswith(b"HTTP/") else (b"", b"", data)
                    if body and b" 200 " in (head[:16] or b" 200 "):
                        data = data[:-1] + bytes([data[-1] ^ 1])
                writer.write(data)
                await writer.drain()
        except OSError:
            pass
        finally:
            try:
                writer.close()
            except OSError:
                pass


class Move:
    """One run of the command."""
    said_by_all = []

    def __init__(self, *arguments, **settings):
        self.log = os.path.join(w.FOLDER, f"move-{len(self.said_by_all)}.log")
        self.said_by_all.append(self.log)
        with open(self.log, "w") as log:
            self.program = subprocess.Popen([w.SITE, "media:move", *arguments], cwd=w.FOLDER, stdout=log,
                                            stderr=subprocess.STDOUT, env={**slow.environment(), **settings})

    def said(self):
        with open(self.log) as log:
            return log.read()

    def ended(self, seconds=120):
        """The code it ended with, or None when it goes on still."""
        try:
            return self.program.wait(timeout=seconds)
        except subprocess.TimeoutExpired:
            return None

    def killed(self):
        self.program.kill()
        self.program.wait(timeout=30)


def records():
    """The library's records, as Spatie's table has them."""
    text = {"postgres": "encode(convert_to(data::text, 'UTF8'), 'hex')", "mysql": "hex(cast(data as char))",
            "mariadb": "hex(data)"}[w.SERVER]
    return [json.loads(bytes.fromhex(row)) for row in
            w.sql(f"select {text} from media where owner_kind = 'media_item' order by id").split()]


def shown(record):
    """Where the library shows a record's files from: its own first, then its sizes."""
    return [(record["disk"], record["original_path"])] + [
        (record["conversions_disk"], path) for path in (record.get("generated_conversions") or {}).values()]


def elsewhere(record):
    return [(lies["disk"], lies["path"]) for lies in (record.get("files_elsewhere") or {}).get("files", [])]


def claimed():
    return [record["id"] for record in records() if (record.get("files_elsewhere") or {}).get("claim")]


def files():
    top = os.path.join(w.FOLDER, "storage", "app", "public")
    at_home = {os.path.relpath(os.path.join(at, name), top) for at, _, names in os.walk(top) for name in names}
    return {("public", path) for path in at_home} | {("s3", path) for path in stops.paths()}


def fetched(place):
    disk, path = place
    base = f"{w.BASE}/storage" if disk == "public" else f"http://127.0.0.1:9961/media-tests/{slow.FOLDER_OF_THE_BUCKET}"
    try:
        with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(f"{base}/{path}", timeout=60) as answer:
            return answer.read()
    except OSError as error:
        return str(error).encode()


# What was uploaded, by each record's uuid.
UPLOADED = {}


def uploads(author, name, content):
    key = w.uploaded(author, name, content)
    record = records()[-1]
    UPLOADED[record["uuid"]] = hashlib.sha256(content).hexdigest()
    return key


def all_is_well(scenario, there=None):
    """What is asked after everything: see the first lines of this file. `there`: the one place all is shown from."""
    known, now = records(), files()
    w.check(scenario, "files that the library shows and that aren't there",
            [place for record in known for place in shown(record) if place not in now], [])
    w.check(scenario, "files that no record names",
            sorted(now - {place for record in known for place in shown(record) + elsewhere(record)}), [])
    w.check(scenario, "files that are shown and aren't what was uploaded",
            [record["file_name"] for record in known
             if hashlib.sha256(fetched(shown(record)[0])).hexdigest() != UPLOADED[record["uuid"]]], [])
    if there:
        w.check(scenario, "the storages the library shows files from",
                {disk for record in known for disk, _ in shown(record)}, {there})
    return known


def claims_are_over():
    """Has every claim be over, as three minutes would."""
    path = "'{files_elsewhere,claim,until}', '1'" if w.SERVER == "postgres" else "'$.files_elsewhere.claim.until', 1"
    ids = ",".join(str(record) for record in claimed())
    if ids:
        w.sql(f"update media set data = {'jsonb_set(data::jsonb' if w.SERVER == 'postgres' else 'json_set(data'}, {path}) "
              f"where id in ({ids})")


def runs_to_its_end(scenario, *arguments, code=0, **settings):
    run = Move(*arguments, **settings)
    w.check(scenario, f"the code `{' '.join(arguments)}` ended with", run.ended(300), code)
    return run


def home_again(scenario):
    """Moves everything back to the site's folder, and removes what is left in the bucket."""
    for more in ([], ["--remove-old"]):
        runs_to_its_end(scenario + ", and back", *BACK, *more, **AT_HOME)
    w.check(scenario, "what is left in the bucket", stops.paths(), set())
    all_is_well(scenario + ", and back", "public")


def killed_at_each_step(store):
    first = int(w.sql("select min(id) from media_items"))
    for step in ("on its way", "written, and not read again", "copied, and its record not turned over"):
        scenario = f"killed with a file {step}"
        held = None
        waited = w.waiting()
        if step == "on its way":
            store.hold("PUT", passes=1)
        elif step.startswith("written"):
            store.hold("GET", passes=0)
        else:
            held = w.hold_row("media_items", first)
        run = Move(*THERE)
        there = w.until_waiting(waited + 1, scenario) if held else store.asked.wait(60)
        w.holds(scenario, "it came to that step", there, run.said()[-300:])
        run.killed()
        store.release()
        if held:
            held.release()
        w.check(scenario, "records it holds", len(claimed()), 1)
        known = all_is_well(scenario, "public")
        w.holds(scenario, "a copy that was begun is named by its record",
                any(place[0] == "s3" for record in known for place in elsewhere(record)))
        started = time.time()
        if step == "on its way" and w.SERVER == "postgres":
            run = runs_to_its_end(scenario + ", then again", *THERE)
            took = time.time() - started
            w.holds(scenario, "the claim of the killed one was waited for, and no longer", 120 < took < 200, f"{took:.0f} s")
            w.holds(scenario, "it said that it waits", "Another run was at a file" in run.said(), run.said())
        else:
            claims_are_over()
            runs_to_its_end(scenario + ", then again", *THERE)
            took = time.time() - started
            w.holds(scenario, "nothing was waited for", took < 60, f"{took:.0f} s")
        w.check(scenario, "records that are held still", claimed(), [])
        all_is_well(scenario + ", then again", "s3")
        print(f"  {scenario}: shown from the old place all the while; the next run went on, after {took:.0f} s")
        home_again(scenario)

    scenario = "killed with old files half removed"
    runs_to_its_end(scenario, *THERE)
    runs_to_its_end(scenario, *BACK, **AT_HOME)
    before = len(stops.paths())
    store.hold("DELETE", passes=1)
    run = Move(*BACK, "--remove-old", **AT_HOME)
    w.holds(scenario, "it came to that step", store.asked.wait(60), run.said()[-300:])
    run.killed()
    store.release()
    time.sleep(0.5)
    w.holds(scenario, "some old files are gone and others there", 0 < len(stops.paths()) < before, str(len(stops.paths())))
    all_is_well(scenario, "public")
    claims_are_over()
    runs_to_its_end(scenario + ", then again", *BACK, "--remove-old", **AT_HOME)
    w.check(scenario, "what is left in the bucket", stops.paths(), set())
    all_is_well(scenario + ", then again", "public")
    print(f"  {scenario}: everything shown was there, and the next run removed the rest")


def told_to_stop(store):
    scenario = "told to stop with a file on its way"
    store.hold("PUT", passes=1)
    run = Move(*THERE)
    w.holds(scenario, "it came to that step", store.asked.wait(60), run.said()[-300:])
    run.program.send_signal(signal.SIGTERM)
    started = time.time()
    w.check(scenario, "the code it ended with", run.ended(30), 130)
    took = time.time() - started
    store.release()
    w.holds(scenario, "it ended at once", took < 5, f"{took:.1f} s")
    w.holds(scenario, "it said how to go on", "Run this again to go on." in run.said(), run.said())
    w.check(scenario, "records it holds", claimed(), [])
    all_is_well(scenario, "public")
    runs_to_its_end(scenario + ", then again", *THERE)
    all_is_well(scenario + ", then again", "s3")
    print(f"  {scenario}: it let go of the file and ended after {took:.1f} s")
    home_again(scenario)


def two_at_once(store):
    scenario = "two runs at once"
    before = len(store.written)
    store.hold("PUT", passes=1)
    first = Move(*THERE)
    w.holds(scenario, "the first was at a file", store.asked.wait(60), first.said()[-300:])
    second = Move(*THERE)
    many = len(records())
    w.holds(scenario, "the second moved all others meanwhile",
            stops.until(lambda: sum(record["disk"] == "s3" for record in records()) == many - 1, 60), second.said())
    w.check(scenario, "the first is at its file still", first.program.poll(), None)
    store.release()
    w.check(scenario, "the codes they ended with", (first.ended(300), second.ended(300)), (0, 0))
    all_is_well(scenario, "s3")
    copies = [path for path in store.written[before:] if not path.startswith("storage-test-")]
    w.check(scenario, "files that were copied twice", sorted({path for path in copies if copies.count(path) > 1}), [])
    print(f"  {scenario}: {many} files between them, {len(copies)} written with their sizes, none twice")
    home_again(scenario)


def beside_others(store, author, editor):
    """The site still sends new files to its folder, as a copy does that was not started anew yet."""
    scenario = "beside uploads, deletions and saves"
    sizes = lambda key: next(len(shown(record)) for record in records() if record["id"] == w.media_of(key))  # noqa: E731
    on_its_way, deleted, renamed, pictured = (int(key) for key in w.sql(
        "select id from media_items order by id").split()[:4])
    unmade = uploads(author, "Sizes to come.png", w.png(900, 700))
    w.check(scenario, "files of a picture whose sizes aren't made", sizes(unmade), 1)
    store.hold("PUT", passes=1)
    run = Move(*THERE)
    w.holds(scenario, "a file was on its way", store.asked.wait(60), run.said()[-300:])
    w.check(scenario, "whose that is", claimed(), [w.media_of(on_its_way)])
    for key in (on_its_way, deleted):
        w.call(editor, "POST", "/admin/media/bulk", [("action", "delete"), ("ids[]", key)])
    w.call(editor, "PUT", f"/admin/media/{renamed}/edit", [("values[title]", "Saved meanwhile")])
    late = uploads(author, "To the old place.pdf", w.PDF + b"late")
    stops.worked()
    w.check(scenario, "files of the picture once its sizes are made", sizes(unmade) > 1, True)
    w.check(scenario, "where the upload lies", {disk for disk, _ in shown(records()[-1])}, {"public"})
    store.release()
    w.check(scenario, "the code it ended with", run.ended(300), 0)
    stops.worked()
    all_is_well(scenario, "s3")
    w.check(scenario, "the two that were deleted", (w.item(on_its_way), w.item(deleted)), (None, None))
    w.check(scenario, "the title", w.item(renamed), "Saved meanwhile")
    w.check(scenario, "the upload that came late", w.item(late) is not None, True)
    w.check(scenario, "work that failed", w.sql("select count(*) from failed_jobs"), "0")
    # What was removed at once is removed once more when the claim would be over, and nothing is there then.
    waits = int(w.sql("select count(*) from jobs"))
    w.check(scenario, "removals that wait for the end of the claim", waits, 1)
    w.sql("update jobs set available_at = '2001-01-01 00:00:00'")
    stops.worked()
    w.check(scenario, "work that is left or failed",
            (w.sql("select count(*) from jobs"), w.sql("select count(*) from failed_jobs")), ("0", "0"))
    all_is_well(scenario + ", later", "s3")
    print(f"  {scenario}: {run.said().strip().splitlines()[1]}")
    home_again(scenario)


def with_a_store_that_does_not_take_them(store):
    first = records()[0]["original_path"]
    for says, alters, words in [
        (("507 Insufficient Storage", "XMinioStorageFull"), False, "says it is full"),
        (("403 Forbidden", "AccessDenied"), False, "refused: check that its keys"),
        (("404 Not Found", "NoSuchBucket"), False, "says there is no such bucket"),
        (None, True, None),
    ]:
        scenario = f"a store that {'answers with another file' if alters else says[1]}"
        # The small file that is written first is taken, and nothing after it.
        store.hold("PUT", passes=1)
        run = Move(*THERE)
        w.holds(scenario, "it came to the first file", store.asked.wait(60), run.said()[-300:])
        store.says, store.alters = says, alters
        store.release()
        code = run.ended(180)
        w.check(scenario, "the code it ended with", code, 1)
        store.says, store.alters = None, False
        said = run.said()
        w.holds(scenario, "it named the file and the store", first in said and "`s3`" in said, said)
        w.holds(scenario, "it said what is wrong", words is None or words in said, said)
        w.holds(scenario, "it stopped after three", "0 files moved" in said and "3 files failed one after the other" in said, said)
        w.check(scenario, "records it holds", claimed(), [])
        all_is_well(scenario, "public")
        print(f"  {scenario}: {next(line for line in said.splitlines() if re.match('[0-9]+  ', line))}")
    scenario = "the store takes files again"
    runs_to_its_end(scenario, *THERE)
    all_is_well(scenario, "s3")
    home_again(scenario)


def one_large_file():
    """It goes past the proxy, which hands on 64 megabytes and no more."""
    scenario = "a file of 96 megabytes"
    record = next(record for record in records() if record["file_name"].endswith(".pdf"))
    large = os.path.join(w.FOLDER, "storage", "app", "public", record["original_path"])
    piece = os.urandom(1024 * 1024)
    with open(large, "wb") as file:
        for _ in range(96):
            file.write(piece)
    with open(large, "rb") as file:
        UPLOADED[record["uuid"]] = hashlib.file_digest(file, "sha256").hexdigest()
    run = subprocess.run([sys.executable, "-c", SAYS_ITS_MEMORY, w.SITE, "media:move", *THERE], cwd=w.FOLDER,
                         stdout=subprocess.PIPE, env={**slow.environment(), "AWS_ENDPOINT": "http://127.0.0.1:9961"})
    memory = int(run.stdout or 0) / (1024 * 1024 if sys.platform == "darwin" else 1024)
    w.check(scenario, "the code it ended with", run.returncode, 0)
    w.holds(scenario, f"it took less than {MOST_MEMORY} MB of memory", 0 < memory < MOST_MEMORY, f"{memory:.0f} MB")
    all_is_well(scenario, "s3")
    print(f"  {scenario}: moved with {memory:.0f} MB of memory at the most")


def main():
    sys.stdout.reconfigure(line_buffering=True)
    store = Store()
    slow.site("key:generate")
    slow.site("migrate:fresh", "--force")
    slow.site("e2e:seed")
    copy = stops.Copy.__new__(stops.Copy)
    copy.start(**AT_HOME)
    try:
        author, editor = w.sign_in("author@example.test"), w.sign_in("editor@example.test")
        for nth in range(5):
            uploads(author, f"Picture {nth}.png", w.png(500 + nth, 400))
            uploads(author, f"Paper {nth}.pdf", w.PDF + str(nth).encode())
        stops.worked()
        print(f"Files moved from one storage to another on {w.SERVER}:")
        all_is_well("as uploaded", "public")
        killed_at_each_step(store)
        told_to_stop(store)
        two_at_once(store)
        beside_others(store, author, editor)
        with_a_store_that_does_not_take_them(store)
        one_large_file()
        said = "".join(open(log).read() for log in Move.said_by_all)
        w.holds("everything the command said", "neither key is in it", slow.KEY not in said and slow.SECRET not in said)
    finally:
        store.release()
        copy.killed()
    if w.wrong:
        print(f"\n{len(w.wrong)} of {w.checked} checks failed on {w.SERVER}:")
        for line in w.wrong:
            print("  " + line)
        sys.exit(1)
    print(f"All {w.checked} checks passed on {w.SERVER}: whatever met or ended a run, every file was shown and whole, and none was "
          "left that nobody knows of.")


if __name__ == "__main__":
    main()
