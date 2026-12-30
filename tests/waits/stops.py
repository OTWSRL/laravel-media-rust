"""What a copy that is told to stop leaves of a change that is on its way.

`./tests/waits/stops.sh <server>` runs this. A deployment stops a copy with SIGTERM, and the
framework then waits, twenty seconds unless told otherwise, for what is on its way. A sender who
has gone is no longer on its way: whether the copy waits for their change is what is asked here.
Each scenario holds a change at one moment, closes its sender's connection, sends SIGTERM to the
copy, lets the moment go, and counts when the copy has ended: the items, Spatie's records, the
files in the store, and the line the log has of the change.

The moments, and how each is held open:

- An upload whose file is on its way to the store, its sender gone before the copy is told to stop
  and after. On the three servers a proxy in front of the store holds the request that writes the
  file; on SQLite, where the files are in a folder, a trigger makes Spatie's record take seconds.
- An upload between Spatie's commit and the item's. Spatie's library queues a picture's sizes once
  its record is kept: a second connection holds the queue's table, and on SQLite a trigger makes
  a row of it take seconds.
- A deletion with the queue's table away, so that the request removes the files itself. The proxy
  holds the first removal; on SQLite a trigger makes the queue's refusal take seconds.
- An upload whose last bytes arrive once the copy is stopping, its sender staying, and its sender
  leaving while the file is on its way.
- "Test connection", its file written and not yet read back: the proxy holds the reading.
- A change of where new files go, waiting for a place's row that a second connection holds; on
  SQLite a trigger makes the row take seconds.
- A save, a deletion, a change of where new files go and a connection test whose last bytes arrive
  once the copy is stopping, their senders staying: each is made and answered.

And on SQLite, whose one writer this test can hold: what each door is answered when the copy is
stopping and the change can't be begun any more.

Last, what a stop leaves that comes to its deadline, two seconds here: the README says it, and its
own words are run. An upload cut between the two commits leaves its file and Spatie's record of it
with no item; the README's query for each database names exactly that record, once it is an hour
old, and the README's command removes it and its file. A large file cut on its way to the store,
there or by a kill, can leave an unfinished upload in the bucket, and leaves nothing else.

And what is left that no record names, or that a record names and isn't there. A copy killed once an
upload's file is written, with Spatie's transaction open, leaves the file alone; a worker killed once
a size is written, and before it is written down, leaves that size beside the one the next try makes.
Spatie's sweep of the record's folder removes each, and nothing else there. And where the database
goes away while an item waits to be written, the file is taken back and Spatie's record of it stays:
the README's query names it, and the README's command removes it.

The store's key and secret come in MEDIA_TEST_STORE_KEY and MEDIA_TEST_STORE_SECRET and the test
accounts' password in WAITS_PASSWORD; none is printed.
"""
import asyncio
import json
import os
import signal
import socket
import sqlite3
import subprocess
import sys
import threading
import time
import urllib.parse
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import slow  # noqa: E402  (reads the same settings; nothing of it runs on being read)
import waits as w  # noqa: E402

SQLITE = w.SERVER == "sqlite"
SETTINGS = "/admin/media-settings"
# What the framework says on the copy's console once it has begun to stop.
STOPPING = "Stopping. Waiting up to"
UPLOADED, DELETED = "Media: a file was uploaded", "Media: files were permanently deleted"
CHOSEN = "Media: where new files are stored was changed"


class HeldStore(slow.SlowStore):
    """The proxy in front of the store, handing everything on as it comes. Told to hold a kind of
    request, it keeps the next one of that kind back, whole, until it is let go: the request, or,
    with `answer`, what the store says to it."""

    def __init__(self):
        self.kind, self.passes, self.answer = None, 0, False
        self.asked, self.let_go = threading.Event(), threading.Event()
        super().__init__()

    def hold(self, kind, passes=0, answer=False):
        """Holds the next request of this kind, or the one after the first `passes` of them."""
        self.asked.clear()
        self.let_go.clear()
        self.kind, self.passes, self.answer = kind.encode(), passes, answer

    def release(self):
        self.kind = None
        self.let_go.set()

    async def held_back(self):
        self.asked.set()
        while not self.let_go.is_set():
            await asyncio.sleep(0.02)

    async def pump(self, reader, writer, to_the_store, said):
        try:
            while True:
                data = await reader.read(65536)
                if not data:
                    break
                if not to_the_store and self.answer and said.get("held") and b" 100 " not in data[:16]:
                    await self.held_back()
                if to_the_store:
                    if self.kind and data.split(b" ", 1)[0] == self.kind:
                        if self.passes:
                            self.passes -= 1
                        elif self.answer:
                            said["held"] = True
                        else:
                            await self.held_back()
                    if self.passed + len(data) > slow.MOST:
                        break
                    self.passed += len(data)
                writer.write(data)
                await writer.drain()
        except OSError:
            pass
        finally:
            try:
                writer.close()
            except OSError:
                pass


class Copy:
    """The example site as a program of its own: started, told to stop, and started again."""

    log = os.path.join(w.FOLDER, "site.log")

    def __init__(self):
        self.start()

    def start(self, **settings):
        with open(self.log, "a") as log:
            self.program = subprocess.Popen([w.SITE, "serve", "--host", "127.0.0.1", "--port", "8963"], cwd=w.FOLDER,
                                            env={**slow.environment(), **settings}, stdout=log, stderr=subprocess.STDOUT)
        for _ in range(200):
            if self.program.poll() is not None:
                break
            try:
                if w.call(w.client(), "GET", "/up", timeout=5).status == 200:
                    return
            except OSError:
                pass
            time.sleep(0.1)
        self.program.kill()
        raise RuntimeError("the site didn't answer on port 8963")

    def said(self):
        with open(self.log) as log:
            return log.read()

    def told_to_stop(self):
        """Sends SIGTERM and waits until the copy says that it is stopping, or has ended."""
        before = self.said().count(STOPPING)
        self.program.send_signal(signal.SIGTERM)
        for _ in range(100):
            if self.said().count(STOPPING) > before or self.program.poll() is not None:
                return
            time.sleep(0.02)
        raise RuntimeError("the copy was sent SIGTERM and did not say that it is stopping")

    def ended(self, seconds=40):
        """How long the copy went on, in seconds, or None when it is still there."""
        started = time.time()
        try:
            self.program.wait(timeout=seconds)
        except subprocess.TimeoutExpired:
            return None
        return round(time.time() - started, 1)

    def killed(self):
        self.program.kill()
        self.program.wait(timeout=30)


def books():
    """What there is: items, Spatie's records of the library's files, files in the store, records
    no item owns, and items without a record."""
    as_text = "cast(owner as text)" if w.SERVER in ("postgres", "sqlite") else "cast(owner as char(20))"
    return {
        "items": int(w.sql("select count(*) from media_items")),
        "records": int(w.sql("select count(*) from media where owner_kind = 'media_item'")),
        "files": w.files_in_the_store() if SQLITE else slow.objects(),
        "records without an item": int(w.sql(
            f"select count(*) from media where owner_kind = 'media_item' and owner_id not in (select {as_text} from media_items)")),
        "items without a record": int(w.sql(
            f"select count(*) from media_items where {as_text} not in (select owner_id from media where owner_kind = 'media_item')")),
    }


def moved(before):
    return {what: count - before[what] for what, count in books().items() if count != before[what]}


def triggered(*statements):
    """Runs statements of this test's own against SQLite: its triggers."""
    with sqlite3.connect(os.path.join(w.FOLDER, "storage", "app", "waits.sqlite"), timeout=60) as file:
        file.executescript(";\n".join(statements) + ";")


def slowly(seconds, table, then="", when="", each="insert"):
    """On SQLite, makes each new row of `table` take about `seconds`: a trigger that counts. Then
    `then` happens, such as the row being refused. `each` names another change than a new row."""
    counts = max(1, int(PACE["a second"] * seconds))
    triggered("drop view if exists waits_count", "drop trigger if exists waits_slowly",
              f"create view waits_count as with recursive n(x) as (select 1 union all select x + 1 from n where x < {counts}) "
              "select count(*) as counted from n",
              f"create trigger waits_slowly before {each} on {table} {when} begin select counted from waits_count; {then} end")


def as_it_was():
    triggered("drop trigger if exists waits_slowly", "drop view if exists waits_count")


# How far the site's own SQLite counts in a second: measured, since the test's client is another build of it.
PACE = {"a second": 0.0}


def paced(session):
    PACE["a second"] = 1.0
    slowly(1_500_000, "media")
    try:
        started = time.time()
        w.uploaded(session, "Paced.pdf")
        PACE["a second"] = 1_500_000 / max(0.05, time.time() - started)
    finally:
        as_it_was()


def until(condition, seconds=20):
    deadline = time.time() + seconds
    while time.time() < deadline:
        if condition():
            return True
        time.sleep(0.02)
    return False


def all_but_the_end(session, method, path, body, kind):
    """Sends a request but for the last bytes of its body, and answers with its connection and with them."""
    cookies = "; ".join(f"{cookie.name}={cookie.value}" for cookie in session.jar)
    head = (f"{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:8963\r\nContent-Type: {kind}\r\nContent-Length: {len(body)}\r\n"
            f"Accept: {'application/json' if path.endswith('/upload') else 'text/html'}\r\nOrigin: {w.BASE}\r\n"
            f"Sec-Fetch-Site: same-origin\r\nCookie: {cookies}\r\n\r\n").encode()
    connection = socket.create_connection(("127.0.0.1", 8963), timeout=60)
    connection.sendall(head + body[:-3])
    return connection, body[-3:]


def answer_on(connection):
    """The status and the body of the answer that comes on a connection."""
    read = b""
    try:
        while True:
            data = connection.recv(65536)
            if not data:
                break
            read += data
            head, _, body = read.partition(b"\r\n\r\n")
            length = [line.split(b":")[1] for line in head.split(b"\r\n") if line.lower().startswith(b"content-length:")]
            if body and length and len(body) >= int(length[0]):
                break
    except OSError:
        pass
    finally:
        connection.close()
    head, _, body = read.partition(b"\r\n\r\n")
    return (int(head.split(b" ")[1]) if head else None), body.decode("utf-8", "replace")


def form(pairs):
    return urllib.parse.urlencode(pairs, doseq=True).encode(), "application/x-www-form-urlencoded"


def counted(scenario, copy, before, log_before, wanted, line, times=1):
    """Waits for the copy to end, counts, and starts it again."""
    took = copy.ended()
    w.holds(scenario, "the copy ended", took is not None and took < 25, str(took))
    if took is None:
        copy.killed()
    said = copy.said()[log_before:].count(line) if line else None
    left = moved(before)
    w.check(scenario, "what moved in the store and in both tables", left, wanted)
    if line:
        w.check(scenario, f"lines of the log that say \"{line}\"", said, times)
    copy.start()
    print(f"  {scenario}: the copy went on for {took} s; what moved: {left}" + (f"; lines of the change: {said}" if line else ""))


def an_upload_whose_file_is_on_its_way(copy, store, author):
    """(a): the file is on its way to the store when its sender hangs up and the copy is told to
    stop, in either order."""
    for first in ("the sender leaves, then the stop", "the stop, then the sender leaves"):
        scenario = f"a file on its way; {first}"
        before, log = books(), len(copy.said())
        if SQLITE:
            slowly(2.5, "media")
        else:
            store.hold("PUT")
        try:
            connection = w.sent_and_hung_up(author, f"On its way {uuid.uuid4().hex[:6]}.pdf", w.PDF)
            begun = (time.sleep(0.8) or moved(before) == {}) if SQLITE else store.asked.wait(20)
            w.holds(scenario, "the change had begun", begun)
            if first.startswith("the sender"):
                connection.close()
                time.sleep(0.2)
                copy.told_to_stop()
            else:
                copy.told_to_stop()
                connection.close()
            time.sleep(0.3)
        finally:
            store.release()
        counted(scenario, copy, before, log, {"items": 1, "records": 1, "files": 1}, UPLOADED)
        if SQLITE:
            as_it_was()


def an_upload_between_the_two_commits(copy, author):
    """(b): Spatie's record is kept and the item is not written yet."""
    scenario = "between Spatie's commit and the item's"
    before, log = books(), len(copy.said())
    held = None
    if SQLITE:
        slowly(1.2, "jobs")
    else:
        held = w.hold_writes_to("jobs")
    try:
        connection = w.sent_and_hung_up(author, f"Between {uuid.uuid4().hex[:6]}.png", w.png(400, 300))
        between = {"records": 1, "files": 1, "records without an item": 1}
        w.holds(scenario, "the record was kept and the item was not there yet", until(lambda: moved(before) == between),
                str(moved(before)))
        connection.close()
        time.sleep(0.2)
        copy.told_to_stop()
        time.sleep(0.3)
    finally:
        if held:
            held.release()
    counted(scenario, copy, before, log, {"items": 1, "records": 1, "files": 1}, UPLOADED)
    if SQLITE:
        as_it_was()
    # The sizes that were queued are no part of what is asked next.
    w.sql("delete from jobs")


def a_deletion_that_removes_its_files_itself(copy, store, author):
    """(c): the queue does not take the removals, so the request removes the files itself, after
    the items and the records are gone."""
    scenario = "a deletion whose files the request removes"
    number = 40 if SQLITE else 6
    keys = [w.uploaded(author, f"Doomed {uuid.uuid4().hex[:6]}.pdf") for _ in range(number)]
    before, log = books(), len(copy.said())
    if SQLITE:
        slowly(1.5, "jobs", then="select raise(abort, 'the queue is away');")
    else:
        w.sql("alter table jobs rename to jobs_away")
        store.hold("DELETE")
    try:
        connection = w.sent_and_hung_up_with(author, "POST", "/admin/media/bulk",
                                             [("action", "delete")] + [("ids[]", key) for key in keys])
        gone = {"items": -number, "records": -number}
        w.holds(scenario, "the rows were gone and the files were not yet",
                until(lambda: moved(before) == gone) and (SQLITE or store.asked.wait(20)), str(moved(before)))
        connection.close()
        time.sleep(0.2)
        copy.told_to_stop()
        time.sleep(0.3)
    finally:
        store.release()
    counted(scenario, copy, before, log, {"items": -number, "records": -number, "files": -number}, DELETED)
    if SQLITE:
        as_it_was()
    else:
        w.sql("alter table jobs_away rename to jobs")


def an_upload_whose_last_bytes_come_after_the_stop(copy, store, author):
    """(d): the copy is stopping when the file's last bytes arrive. What it has begun to read it
    still takes, and the change that begins then is run to its end as well."""
    for leaves in (False, True):
        scenario = f"the last bytes after the stop, the sender {'leaving' if leaves else 'staying'}"
        before, log = books(), len(copy.said())
        body, kind = w.multipart(f"Late {uuid.uuid4().hex[:6]}.pdf", w.PDF)
        if leaves and SQLITE:
            slowly(2.5, "media")
        elif leaves:
            store.hold("PUT")
        try:
            connection, end = all_but_the_end(author, "POST", "/admin/media/upload", body, kind)
            time.sleep(0.5)
            copy.told_to_stop()
            w.holds(scenario, "the copy waits for the body", copy.program.poll() is None)
            connection.sendall(end)
            if leaves:
                begun = (time.sleep(1.0) or moved(before) == {}) if SQLITE else store.asked.wait(20)
                w.holds(scenario, "the change had begun", begun)
                connection.close()
                time.sleep(0.3)
            else:
                status, said = answer_on(connection)
                w.check(scenario, "the answer", status, 201)
                if status != 201:
                    print(f"  {scenario}: {status} {said[:200]}")
        finally:
            store.release()
        counted(scenario, copy, before, log, {"items": 1, "records": 1, "files": 1}, UPLOADED)
        if SQLITE:
            as_it_was()


def typed_again(admin):
    w.call(admin, "POST", "/admin/confirm", {"password": w.PASSWORD})


def a_place(admin):
    """A bucket among the storages, reached through the proxy: added on the screen, or, on SQLite,
    where none is added, left there by the database the site was moved from, its keys typed again."""
    folder = f"{slow.FOLDER_OF_THE_BUCKET}/place"
    keys = [("values[key_id]", json.dumps(slow.KEY)), ("values[secret]", json.dumps(slow.SECRET))]
    typed_again(admin)
    if SQLITE:
        w.sql("insert into media_storage (kind, service, bucket, region, endpoint, path_style, folder, public_url, served_from, "
              "keys, used, what, created_at, updated_at) values ('bucket', 'other', 'media-tests', 'us-east-1', "
              f"'http://127.0.0.1:{slow.SLOW}', 1, '{folder}', '', 'http://127.0.0.1:{slow.SLOW}/media-tests/{folder}/', "
              "'saved elsewhere', 1, 'the bucket of this test', '2026-12-24 10:00:00', '2026-12-24 10:00:00')")
        key = int(w.sql(f"select id from media_storage where folder = '{folder}'"))
        answer = w.call(admin, "PUT", f"{SETTINGS}/{key}/edit",
                        [("values[path_style]", "1"), ("values[public_url]", "")] + keys)
    else:
        answer = w.call(admin, "POST", SETTINGS, [
            ("values[service]", "other"), ("values[bucket]", "media-tests"), ("values[region]", ""),
            ("values[endpoint]", f"http://127.0.0.1:{slow.SLOW}"), ("values[path_style]", "1"), ("values[folder]", folder),
            ("values[public_url]", ""), ("values[use_now]", "")] + keys)
    found = w.sql(f"select id from media_storage where folder = '{folder}'"
                  + (" and keys <> 'saved elsewhere'" if SQLITE else ""))
    if not found:
        raise RuntimeError(f"the bucket was not saved: {answer.status} {w.said_to(admin)[:300]}")
    return int(found)


def a_connection_test(copy, store, admin, place):
    """(e): "Test connection" has written its file and not yet read it back."""
    scenario = "\"Test connection\", its file written"
    tests = slow.objects("connection-test-")
    before, log = books(), len(copy.said())
    store.hold("GET")
    try:
        connection = w.sent_and_hung_up_with(admin, "POST", f"{SETTINGS}/bulk", [("action", "test"), ("ids[]", place)])
        written = store.asked.wait(20)
        w.holds(scenario, "the test's file was written", written and slow.objects("connection-test-") == tests + 1)
        connection.close()
        time.sleep(0.2)
        copy.told_to_stop()
        time.sleep(0.3)
    finally:
        store.release()
    counted(scenario, copy, before, log, {}, "")
    w.check(scenario, "files of the test left in the bucket", slow.objects("connection-test-"), tests)


def a_change_of_the_storages(copy, admin, place):
    """Where new files go is changed: the change waits for a row, its sender leaves, the copy is
    told to stop."""
    scenario = "a change of where new files go"
    before, log = books(), len(copy.said())
    held = None
    if SQLITE:
        slowly(2.5, "media_storage")
        request = ("PUT", f"{SETTINGS}/disk/edit", [("values[confirm]", "1")])
    else:
        held = w.hold_row("media_storage", place)
        request = ("POST", f"{SETTINGS}/bulk", [("action", "use"), ("ids[]", place)])
    try:
        connection = w.sent_and_hung_up_with(admin, *request)
        if SQLITE:
            time.sleep(1.0)
        else:
            w.until_waiting(1, scenario)
        connection.close()
        time.sleep(0.2)
        copy.told_to_stop()
        time.sleep(0.3)
    finally:
        if held:
            held.release()
    counted(scenario, copy, before, log, {}, CHOSEN)
    chosen = w.sql(f"select kind from media_storage where current = {'true' if w.SERVER == 'postgres' else '1'}")
    w.check(scenario, "where new files go afterwards", chosen, "disk" if SQLITE else "bucket")
    if SQLITE:
        as_it_was()
        w.sql("delete from media_storage where kind = 'disk'")
    else:
        w.sql("update media_storage set current = null")


def changes_whose_last_bytes_come_after_the_stop(copy, author, admin, place):
    """Every other door, when the copy is stopping before the change begins: it is made all the same,
    and answered as it always is."""
    doomed, renamed = w.uploaded(author, "Doomed late.pdf"), w.uploaded(author, "Renamed late.pdf")
    record = w.media_of(renamed)
    chosen = "select kind from media_storage where current = " + ("true" if w.SERVER == "postgres" else "1")
    use = (("PUT", f"{SETTINGS}/disk/edit", form([("values[confirm]", "1")])) if SQLITE
           else ("POST", f"{SETTINGS}/bulk", form([("action", "use"), ("ids[]", place)])))
    named = {"postgres": "data->>'name'", "sqlite": "json_extract(data, '$.name')"}.get(
        w.SERVER, "json_unquote(json_extract(data, '$.name'))")
    doors = [
        ("a save", author, "PUT", f"/admin/media/{renamed}/edit", form([("values[title]", "Renamed at last")]), {},
         "details were saved", lambda: (w.item(renamed), w.sql(f"select {named} from media where id = {record}")),
         ("Renamed at last", "Renamed at last")),
        ("a deletion", author, "POST", "/admin/media/bulk", form([("action", "delete"), ("ids[]", doomed)]),
         {"items": -1, "records": -1}, DELETED, lambda: w.item(doomed), None),
        ("a change of where new files go", admin, *use, {}, CHOSEN, lambda: w.sql(chosen), "disk" if SQLITE else "bucket"),
        ("a connection test", admin, "POST", f"{SETTINGS}/bulk", form([("action", "test"), ("ids[]", place)]), {}, "",
         lambda: slow.objects("connection-test-"), slow.objects("connection-test-")),
    ]
    for what, session, method, path, (body, kind), wanted, line, look, found in doors:
        scenario = f"{what} whose last bytes come after the stop"
        before, log = books(), len(copy.said())
        connection, end = all_but_the_end(session, method, path, body, kind)
        time.sleep(0.5)
        copy.told_to_stop()
        connection.sendall(end)
        status, _ = answer_on(connection)
        counted(scenario, copy, before, log, wanted, line)
        w.holds(scenario, "it is answered as it always is", status in (302, 303), str(status))
        told = w.said_to(session)
        w.holds(scenario, "nobody is told to try again", "ry again" not in told, told[:300])
        w.check(scenario, "what became of it", look(), found)
    if SQLITE:
        w.sql("delete from media_storage where kind = 'disk'")
    else:
        w.sql("update media_storage set current = null")
    w.sql("delete from jobs")


def a_change_that_cant_be_begun_any_more(copy, author, admin, place):
    """The copy is stopping, and the database does not let the change begin: here SQLite's one
    writer is held for longer than the site waits for it, and let go before the session is
    saved. Nothing is changed, and each door says so in words of its own."""
    key = w.uploaded(author, "Stays as it is.pdf")
    upload = w.multipart("Too late.pdf", w.PDF)
    doors = [
        ("an upload", author, "POST", "/admin/media/upload", upload, "The file was not stored"),
        ("a save", author, "PUT", f"/admin/media/{key}/edit", form([("values[title]", "Changed too late")]), "Nothing was saved"),
        ("a deletion", author, "POST", "/admin/media/bulk", form([("action", "delete"), ("ids[]", key)]), "Nothing was deleted"),
        ("a change of where new files go", admin, "PUT", f"{SETTINGS}/disk/edit", form([("values[confirm]", "1")]),
         "Nothing was changed"),
        ("a storage's removal", admin, "POST", f"{SETTINGS}/bulk", form([("action", "remove"), ("ids[]", place)]),
         "Nothing was changed"),
        ("a connection test", admin, "POST", f"{SETTINGS}/bulk", form([("action", "test"), ("ids[]", place)]),
         "The connection test did not start"),
    ]
    for what, session, method, path, (body, kind), words in doors:
        scenario = f"{what} that can't be begun any more"
        before, tests = books(), slow.objects("connection-test-")
        connection, end = all_but_the_end(session, method, path, body, kind)
        time.sleep(0.5)
        copy.told_to_stop()
        writer = sqlite3.connect(os.path.join(w.FOLDER, "storage", "app", "waits.sqlite"), timeout=60, isolation_level=None)
        writer.execute("begin immediate")
        try:
            connection.sendall(end)
            time.sleep(6.5)
        finally:
            writer.execute("rollback")
            writer.close()
        status, said = answer_on(connection)
        counted(scenario, copy, before, 0, {}, "")
        if path.endswith("/upload"):
            w.check(scenario, "the answer", status, 503)
            why = "Send it again."
        else:
            w.holds(scenario, "the answer sends the person back to the page", status in (302, 303), str(status))
            said = w.said_to(session)
            why = ": the site was being stopped or restarted just then. Try again in a moment."
        w.holds(scenario, "it says that nothing was changed, why, and to try again", words in said and why in said, said[:300])
        w.check(scenario, "files of a connection test", slow.objects("connection-test-"), tests)
    w.check("a change that can't be begun any more", "the file's title", w.item(key), "Stays as it is")


def the_readmes_query():
    """The query the README gives for this test's database: the SQL whose first line names it."""
    with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "README.md"), encoding="utf-8") as readme:
        blocks = [block.split("```")[0] for block in readme.read().split("```sql\n")[1:]]
    name = {"postgres": "PostgreSQL", "mysql": "MySQL", "mariadb": "MariaDB", "sqlite": "SQLite"}[w.SERVER]
    found = [block for block in blocks if name in block.splitlines()[0]]
    if len(found) != 1:
        raise RuntimeError(f"the README has {len(found)} queries for {name}")
    return " ".join(line for line in found[0].splitlines()[1:]).strip().rstrip(";")


def an_hour_older(record):
    """Has a record of Spatie's say that it was made two hours before it was."""
    earlier = int(time.time()) - 7200
    w.sql({"postgres": f"update media set data = jsonb_set(data::jsonb, '{{created_at}}', '{earlier}')::json where id = {record}"}.get(
        w.SERVER, f"update media set data = json_set(data, '$.created_at', {earlier}) where id = {record}"))


def what_a_stop_leaves_at_its_deadline(copy, store, author):
    scenario = "a stop at its deadline, between the two commits"
    healthy = w.uploaded(author, "Whole and old.pdf")
    an_hour_older(w.media_of(healthy))
    copy.program.terminate()
    copy.ended(30)
    copy.start(SERVER_SHUTDOWN_TIMEOUT="2")
    before = books()
    newest = int(w.sql("select max(id) from media"))
    held = None
    if SQLITE:
        slowly(8, "jobs")
    else:
        held = w.hold_writes_to("jobs")
    try:
        connection = w.sent_and_hung_up(author, f"Cut {uuid.uuid4().hex[:6]}.png", w.png(400, 300))
        until(lambda: moved(before).get("records") == 1)
        connection.close()
        copy.told_to_stop()
        took = copy.ended(20)
    finally:
        if held:
            held.release()
    w.holds(scenario, "the copy ended soon after its deadline", took is not None and 1.5 < took < 6, str(took))
    if SQLITE:
        as_it_was()
    left = moved(before)
    w.check(scenario, "what it left", left, {"records": 1, "files": 1, "records without an item": 1})
    record = w.sql(f"select id from media where id > {newest}")
    query = the_readmes_query()
    w.check(scenario, "what the README's query names while the record is young", w.sql(query), "")
    an_hour_older(record)
    w.check(scenario, "what it names once the record is old", w.sql(query), record)
    slow.site("media-library:clear", "media_item", "--ids", record, "--force")
    slow.site("queue:work", "--sleep=0", "--queue=media,default,media-sizes", "--stop-when-empty")
    w.check(scenario, "what is left once the README's command and a worker have run", moved(before), {})
    w.check(scenario, "what the query names afterwards", w.sql(query), "")
    print(f"  {scenario}: the copy went on for {took} s and left {left}; the README's query named record {record} alone")

    copy.start(SERVER_SHUTDOWN_TIMEOUT="2")


def what_a_large_file_leaves_that_is_cut_on_its_way(copy, store, author):
    """A file of nine megabytes goes to the store in two parts. The first is taken and the second is
    on its way when the copy is cut: at the deadline of a stop, where the storage client may
    still get a word through to the store that the upload is off, and by a kill, where it can't."""
    for how in ("a stop at its deadline", "a kill"):
        scenario = f"{how}, a large file on its way"
        before, unfinished = books(), slow.unfinished()
        store.hold("PUT", passes=1)
        try:
            connection = w.sent_and_hung_up(author, f"Large {uuid.uuid4().hex[:6]}.pdf", slow.pdf(9))
            w.holds(scenario, "the file was on its way", store.asked.wait(30))
            connection.close()
            if how == "a kill":
                copy.killed()
            else:
                copy.told_to_stop()
                took = copy.ended(20)
                w.holds(scenario, "the copy ended soon after its deadline", took is not None and took < 6, str(took))
        finally:
            store.release()
        time.sleep(1)
        left = moved(before)
        parts = [path for path in slow.unfinished() if path not in unfinished]
        w.check(scenario, "what moved in the store and in both tables", left, {})
        w.holds(scenario, "unfinished uploads it left in the bucket", len(parts) == 1 or (how != "a kill" and not parts), str(parts))
        slow.without_unfinished(parts)
        w.check(scenario, "unfinished uploads once this test has removed its own", slow.unfinished(), unfinished)
        print(f"  {scenario}: what moved: {left}; unfinished uploads left in the bucket: {len(parts)}")
        copy.start(SERVER_SHUTDOWN_TIMEOUT="2")


def paths():
    """The files in the store, by their paths under the disk or this run's folder of the bucket."""
    if SQLITE:
        top = os.path.join(w.FOLDER, "storage", "app", "public")
        return {os.path.relpath(os.path.join(at, name), top) for at, _, names in os.walk(top) for name in names}
    listed = subprocess.run(["docker", "exec", "media-tests-minio-1", "sh", "-c",
                             'export MC_HOST_store="http://$MINIO_ROOT_USER:$MINIO_ROOT_PASSWORD@127.0.0.1:9000"; '
                             'mc ls --recursive "store/media-tests/$1/"', "sh", slow.FOLDER_OF_THE_BUCKET],
                            capture_output=True, text=True, timeout=60, check=True)
    return {line.split()[-1] for line in listed.stdout.splitlines() if line.strip()}


def worked():
    slow.site("queue:work", "--sleep=0", "--queue=media,default,media-sizes", "--stop-when-empty")


def swept(path):
    """Spatie's sweep over the one folder at the top of the disk that a file lies in: its record's own."""
    folder = path.split("/")[0]
    slow.site("media-library:clean", "public" if SQLITE else "s3", f"--exclusive-prefix={folder}", "--force")


def what_a_kill_leaves_that_no_record_names(copy, store, author):
    scenario = "a kill, the file written and its record not kept"
    before, there = books(), paths()
    if SQLITE:
        slowly(8, "media", each="update")
    else:
        store.hold("PUT", answer=True)
    try:
        connection = w.sent_and_hung_up(author, f"Killed {uuid.uuid4().hex[:6]}.pdf", w.PDF)
        w.holds(scenario, "the file was written", until(lambda: moved(before) == {"files": 1}), str(moved(before)))
        copy.killed()
        connection.close()
    finally:
        store.release()
    if SQLITE:
        as_it_was()
    copy.start()
    worked()
    w.check(scenario, "what it left, once a worker has run", moved(before), {"files": 1})
    w.check(scenario, "what the README's query names", w.sql(the_readmes_query()), "")
    left = paths() - there
    for path in left:
        swept(path)
    w.check(scenario, "what is left after the sweep", (moved(before), paths() - there), ({}, set()))
    print(f"  {scenario}: it left the file alone, and Spatie's sweep of that record's folder removed it")

    scenario = "a kill of a worker, a size written and not yet written down"
    key = w.uploaded(author, f"Sizes {uuid.uuid4().hex[:6]}.png", w.png(900, 700))
    record = w.media_of(key)
    whole, there = books(), paths()
    held = None
    if SQLITE:
        slowly(8, "media", each="update")
    else:
        held = w.hold_row("media", record)
    try:
        with open(copy.log, "a") as log:
            worker = subprocess.Popen([w.SITE, "queue:work", "--sleep=0", "--queue=media,default,media-sizes", "--stop-when-empty"],
                                      cwd=w.FOLDER, env=slow.environment(), stdout=log, stderr=subprocess.STDOUT)
        w.holds(scenario, "a size was written", until(lambda: moved(whole) == {"files": 1}), str(moved(whole)))
        worker.kill()
        worker.wait(timeout=30)
        left = paths() - there
    finally:
        if held:
            held.release()
    if SQLITE:
        as_it_was()
    # What the killed worker had taken is given out again, as it is once its time is over.
    w.sql("update jobs set reserved_at = null")
    worked()
    w.check(scenario, "sizes that still wait", w.sql("select count(*) from jobs"), "0")
    w.check(scenario, "what a worker then adds, the two sizes and the one that was left", moved(whole), {"files": 3})
    for path in left:
        swept(path)
    w.check(scenario, "what is left of it after the sweep", (moved(whole), len(left), left & paths()), ({"files": 2}, 1, set()))
    print(f"  {scenario}: it left that size beside the one the next worker made, and Spatie's sweep removed it alone")


def what_is_left_when_the_database_goes_as_the_item_is_written(author):
    """The item's row waits for a table that a second connection holds, and the database ends every
    connection of the site's and lets none in. The item isn't there for sure, so the file is taken
    back; its record can't be."""
    scenario = "the database goes away as the item is written"
    before, answers = books(), []
    newest = int(w.sql("select max(id) from media"))
    held = w.hold_writes_to("media_items")
    try:
        waiting = w.waiting()
        sending = threading.Thread(target=lambda: answers.append(
            w.upload(author, f"Away {uuid.uuid4().hex[:6]}.pdf", w.PDF, timeout=120).status), daemon=True)
        sending.start()
        w.until_waiting(waiting + 1, scenario)
        slow.away(True)
        sending.join(timeout=120)
    finally:
        slow.away(False)
        held.release()
    for _ in range(6):
        w.call(w.client(), "GET", "/admin/login", timeout=30)
    w.holds(scenario, "the upload was not answered as taken", bool(answers) and answers[0] >= 500, str(answers))
    w.check(scenario, "what it left", moved(before), {"records": 1, "records without an item": 1})
    record = w.sql(f"select id from media where id > {newest}")
    an_hour_older(record)
    w.check(scenario, "what the README's query names", w.sql(the_readmes_query()), record)
    slow.site("media-library:clear", "media_item", "--ids", record, "--force")
    worked()
    w.check(scenario, "what is left once the README's command and a worker have run", moved(before), {})
    print(f"  {scenario}: the upload was answered {answers[0]}; the record stayed without its file, and the README's command removed it")


def main():
    store = HeldStore()
    slow.site("key:generate")
    slow.site("migrate:fresh", "--force")
    slow.site("e2e:seed")
    copy = Copy()
    try:
        author, admin = w.sign_in("author@example.test"), w.sign_in("admin@example.test")
        if SQLITE:
            paced(author)
        print(f"Copies told to stop on {w.SERVER}:")
        an_upload_whose_file_is_on_its_way(copy, store, author)
        an_upload_between_the_two_commits(copy, author)
        a_deletion_that_removes_its_files_itself(copy, store, author)
        an_upload_whose_last_bytes_come_after_the_stop(copy, store, author)
        place = a_place(admin)
        a_connection_test(copy, store, admin, place)
        a_change_of_the_storages(copy, admin, place)
        changes_whose_last_bytes_come_after_the_stop(copy, author, admin, place)
        if SQLITE:
            a_change_that_cant_be_begun_any_more(copy, author, admin, place)
        what_a_stop_leaves_at_its_deadline(copy, store, author)
        if not SQLITE:
            what_a_large_file_leaves_that_is_cut_on_its_way(copy, store, author)
            what_is_left_when_the_database_goes_as_the_item_is_written(author)
        what_a_kill_leaves_that_no_record_names(copy, store, author)
    finally:
        store.release()
        if copy.program.poll() is None:
            copy.program.terminate()
            if copy.ended(30) is None:
                copy.killed()
    if w.wrong:
        print(f"\n{len(w.wrong)} of {w.checked} checks failed on {w.SERVER}:")
        for line in w.wrong:
            print("  " + line)
        sys.exit(1)
    print(f"All {w.checked} checks passed on {w.SERVER}: a copy that was told to stop ended what was on its way, whether "
          "its sender stayed or left.")


if __name__ == "__main__":
    main()
