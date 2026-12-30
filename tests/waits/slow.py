"""What a store that is slow does to everyone else, and to an upload whose sender changes meanwhile.

`./tests/waits/slow.sh <server>` runs this. The example site keeps its files in the test servers'
store and reaches it through a proxy that this test starts: a file is handed on at one megabyte a
second, so a file of nine megabytes is nine seconds on its way, as it is to a bucket far away.
Whether a file is on its way is asked of the proxy, which counts what it has handed on.

What is asked:

- While one person's file of nine megabytes is on its way, and fourteen small changes of the same
  person arrive: another author's upload, an editor's library page, an editor's save and a
  stranger's sign-in page are each answered at once, the fourteen too, and the site holds one
  connection of its database in a transaction: the upload's. So are an editor's save of a new
  title and an administrator's deletion, which each hold Spatie's row of their file: by its key, since
  a server that is asked to hold the rows of an owner may look at, and so wait for, the row the
  upload on its way has written (MariaDB did). And so is an administrator's deletion of sixty files,
  most of the library: asked for many rows in one statement, MySQL and MariaDB read the whole
  table, so there each row is named by a statement of its own. Not asked on SQLite: with its
  rows there the library keeps no file in a bucket, and this test's site keeps its files in a
  folder of its own.
- A deletion that names someone else's file beside files that are being written is refused at
  once, and holds nothing.
- An upload asks who is sending when its file is written, in a transaction that begins after
  the write. While the file is on its way the sender is given a role without the right, loses the
  right from their role, is deleted, gets a new password, or signs out. On every server the
  upload is refused and nothing of it is left: no item, no record of Spatie's, no file in the
  bucket, and the work it left queued ends with nothing made and nothing failed.
- While a file is on its way, the one transaction the site has open is Spatie's own, which has
  written to Spatie's table and to no other.
- A session the database ends while a file is on its way (a limit on a transaction that is idle,
  set to three seconds on PostgreSQL and on MariaDB) ends Spatie's transaction. The upload is
  answered 503 in its own JSON, with words to send the file again, and nothing is left in the
  bucket. A file small enough to arrive within the limit is taken.
- An upload whose sender hangs up, at each of several moments of its way, is stored and
  recorded, or neither.
- The database goes away while a file is on its way: every connection of the site's is ended and
  none is let in. Neither Spatie's library nor this one can then ask whether a record was kept,
  and the file is removed all the same, by the one path that was noted for the upload.
- The store takes a file, its answers are lost, and it lets nothing be removed at that moment. The
  upload is answered 503, and the file's removal is queued: once the store answers again and a
  worker runs, the file is gone. With the queue's table away as well, the log says which file is left.

The proxy hands on 64 megabytes in all and then nothing: the test's store keeps its files in
memory. The store's key and secret come in MEDIA_TEST_STORE_KEY and MEDIA_TEST_STORE_SECRET and
the test accounts' password in WAITS_PASSWORD; none is printed.
"""
import asyncio
import json
import os
import struct
import subprocess
import sys
import threading
import time
import uuid
import zlib

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import waits as w  # noqa: E402  (reads the same settings; nothing of it runs on being read)

STORE, SLOW = 9961, 9963
# What the proxy hands on to the store, for each connection, in bytes a second.
RATE = 1_000_000
# What it hands on in all.
MOST = 64 * 1024 * 1024
FOLDER_OF_THE_BUCKET = os.environ.get("WAITS_BUCKET_FOLDER", "")
KEY, SECRET = os.environ.get("MEDIA_TEST_STORE_KEY", ""), os.environ.get("MEDIA_TEST_STORE_SECRET", "")
if not FOLDER_OF_THE_BUCKET.startswith("slow") or not KEY or not SECRET:
    sys.exit("Run this through ./tests/waits/slow.sh, which names the bucket's folder and asks for the store's key.")

# What can become of a person while their file is on its way. The look an upload takes stands in a
# transaction that begins after the file is written, so on every database it sees each of these:
# the upload is refused and leaves nothing.
CHANGES = ["a role without the right", "the right unticked from their role", "deleted", "a new password", "signed out"]


class SlowStore:
    """A proxy in front of the store, on a thread of its own: what a sender sends goes on at
    `RATE` for each connection, answers come back as fast as they come. While `loses_answers`,
    what the store answers a file that was written is lost, and while `keeps_all` no removal
    reaches the store: either ends the connection, as a network that fails does."""

    def __init__(self):
        self.passed = 0
        self.loses_answers, self.keeps_all = False, False
        self.loop = asyncio.new_event_loop()
        self.ready = threading.Event()
        self.thread = threading.Thread(target=self.run, daemon=True)
        self.thread.start()
        if not self.ready.wait(timeout=30):
            raise RuntimeError("the proxy in front of the store did not start")

    def run(self):
        asyncio.set_event_loop(self.loop)
        self.server = self.loop.run_until_complete(asyncio.start_server(self.handle, "127.0.0.1", SLOW))
        self.ready.set()
        self.loop.run_forever()

    async def pump(self, reader, writer, slow, asked):
        try:
            while True:
                data = await reader.read(16384)
                if not data:
                    break
                if not slow and self.loses_answers and asked.get("last") == b"PUT" and b" 100 " not in data[:16]:
                    break
                if slow:
                    kind = data.split(b" ", 1)[0]
                    if kind in (b"PUT", b"GET", b"HEAD", b"POST", b"DELETE"):
                        asked["last"] = kind
                    if kind == b"DELETE" and self.keeps_all:
                        break
                    if self.passed + len(data) > MOST:
                        break
                    self.passed += len(data)
                writer.write(data)
                await writer.drain()
                if slow:
                    await asyncio.sleep(len(data) / RATE)
        except OSError:
            pass
        finally:
            try:
                writer.close()
            except OSError:
                pass

    async def handle(self, sender, back):
        try:
            store, to_store = await asyncio.open_connection("127.0.0.1", STORE)
        except OSError:
            back.close()
            return
        asked = {}
        await asyncio.gather(self.pump(sender, to_store, True, asked), self.pump(store, back, False, asked))

    def until_passed(self, since, least, seconds=90):
        """Waits until the proxy has handed on `least` bytes more than `since`."""
        deadline = time.time() + seconds
        while time.time() < deadline:
            if self.passed - since >= least:
                return True
            time.sleep(0.02)
        return False


def environment():
    """What a program of the site is started with: nothing of the shell's but these."""
    return {"PATH": os.environ.get("PATH", ""), "HOME": os.environ.get("HOME", ""), "E2E_PASSWORD": w.PASSWORD,
            "AWS_ACCESS_KEY_ID": KEY, "AWS_SECRET_ACCESS_KEY": SECRET}


def site(*arguments):
    done = subprocess.run([w.SITE] + list(arguments), cwd=w.FOLDER, env=environment(), capture_output=True, text=True,
                          timeout=300)
    if done.returncode != 0:
        raise RuntimeError(f"the site's `{arguments[0]}` ended with {done.returncode}: {done.stderr.strip()[-300:]}")


def served():
    """Starts the site as a server and waits until it answers."""
    log = open(os.path.join(w.FOLDER, "site.log"), "w")
    server = subprocess.Popen([w.SITE, "serve", "--host", "127.0.0.1", "--port", "8963"], cwd=w.FOLDER,
                              env=environment(), stdout=log, stderr=subprocess.STDOUT)
    for _ in range(120):
        if server.poll() is not None:
            break
        try:
            if w.call(w.client(), "GET", "/up", timeout=5).status == 200:
                return server
        except OSError:
            pass
        time.sleep(0.5)
    server.kill()
    raise RuntimeError("the site didn't answer on port 8963")


def objects(named=""):
    """How many files this run's folder of the bucket holds, asked of the store itself: all of
    them, or those whose path has `named` in it."""
    done = subprocess.run(
        ["docker", "exec", "media-tests-minio-1", "sh", "-c",
         'export MC_HOST_store="http://$MINIO_ROOT_USER:$MINIO_ROOT_PASSWORD@127.0.0.1:9000"; '
         'mc ls --recursive "store/media-tests/$1/"', "sh", FOLDER_OF_THE_BUCKET],
        capture_output=True, text=True, timeout=60)
    if done.returncode != 0:
        raise RuntimeError("the store didn't list this run's folder")
    return sum(1 for line in done.stdout.splitlines() if line.strip() and named in line)


def unfinished():
    """The uploads that were begun in this run's folder of the bucket and never finished, by the
    path each was to have. This store lists them for a whole bucket, and for a folder says none."""
    done = subprocess.run(
        ["docker", "exec", "media-tests-minio-1", "sh", "-c",
         'export MC_HOST_store="http://$MINIO_ROOT_USER:$MINIO_ROOT_PASSWORD@127.0.0.1:9000"; '
         'mc ls --recursive --incomplete store/media-tests/'], capture_output=True, text=True, timeout=60)
    if done.returncode != 0:
        raise RuntimeError("the store didn't list its unfinished uploads")
    paths = [line.split()[-1] for line in done.stdout.splitlines() if line.strip()]
    return [path for path in paths if path.startswith(FOLDER_OF_THE_BUCKET + "/")]


def without_unfinished(paths):
    """Removes unfinished uploads from the store, each by its own path."""
    for path in paths:
        subprocess.run(["docker", "exec", "media-tests-minio-1", "sh", "-c",
                        'export MC_HOST_store="http://$MINIO_ROOT_USER:$MINIO_ROOT_PASSWORD@127.0.0.1:9000"; '
                        'mc rm --quiet --incomplete --recursive --force "store/media-tests/$1"', "sh", path], capture_output=True, timeout=60)


def pdf(megabytes):
    return b"%PDF-1.4\n%" + b"A" * (megabytes * 1024 * 1024) + b"\n%%EOF\n"


def picture_of_three_megabytes():
    """A picture that does not pack: 1100 by 900 pixels of noise, which the worker would make three sizes of."""
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    wide, high = 1100, 900
    rows = b"".join(b"\x00" + os.urandom(wide * 3) for _ in range(high))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", wide, high, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows, 1)) + chunk(b"IEND", b""))


def timed(request):
    started = time.time()
    try:
        status = request().status
    except OSError as error:
        status = type(error).__name__
    return status, round(time.time() - started, 2)


# How each server is asked how many connections of the site are in a transaction or at work.
OUT = {
    "postgres": f"select count(*) from pg_stat_activity where datname = '{w.DATABASE}' and pid <> pg_backend_pid() "
                "and state <> 'idle'",
    "mysql": f"select count(*) from information_schema.processlist where db = '{w.DATABASE}' and id <> connection_id() "
             "and (command <> 'Sleep' or id in (select trx_mysql_thread_id from information_schema.innodb_trx))",
    "mariadb": f"select count(*) from information_schema.processlist where db = '{w.DATABASE}' and id <> connection_id() "
               "and (command <> 'Sleep' or id in (select trx_mysql_thread_id from information_schema.innodb_trx))",
}.get(w.SERVER)


# How each server is asked what the site's open transactions have written to while a file is on its
# way: PostgreSQL names the tables, MySQL and MariaDB count them for each transaction.
WRITTEN = {
    "postgres": "select coalesce(string_agg(distinct c.relname, ',' order by c.relname), '') from pg_locks l "
                "join pg_class c on c.oid = l.relation join pg_stat_activity a on a.pid = l.pid "
                f"where a.datname = '{w.DATABASE}' and a.pid <> pg_backend_pid() and a.state = 'idle in transaction' "
                "and l.mode = 'RowExclusiveLock' and c.relkind = 'r'",
    "mysql": "select concat(count(*), ' transaction, ', coalesce(sum(trx_tables_locked), 0), ' table') "
             "from information_schema.innodb_trx",
    "mariadb": "select concat(count(*), ' transaction, ', coalesce(sum(trx_tables_locked), 0), ' table') "
               "from information_schema.innodb_trx",
}.get(w.SERVER)
WRITTEN_BY_SPATIE_ALONE = {"postgres": "media", "mysql": "1 transaction, 1 table", "mariadb": "1 transaction, 1 table"}.get(w.SERVER)


def written_but_not_kept(newest_item, newest_media):
    """How many items and how many of Spatie's records lie written and not yet kept, read as only
    MySQL and MariaDB let another connection read: past what is committed."""
    return w.sql("set session transaction isolation level read uncommitted; "
                 f"select concat((select count(*) from media_items where id > {int(newest_item)}), ' item, ', "
                 f"(select count(*) from media where id > {int(newest_media)}), ' record')")


def nobody_waits_for_a_file_on_its_way(store):
    """One person's file of nine megabytes is on its way to the store, and the same person sends
    fourteen small changes. Nobody waits for the file: not the fourteen, not another author's
    upload, not an editor's page, save or save of a new title, not an administrator's deletion, not a stranger's sign-in
    page; and the site holds one connection of its database in a transaction."""
    scenario = "a file on its way"
    author, other, editor = (w.sign_in(f"{who}@example.test") for who in ("author", "author2", "editor"))
    # The two deletions beside the upload are an administrator's, and the two saves the editor's:
    # a copy lets one person have two changes on their way, and four of one person's at once
    # would be told so when the machine is slow enough for them to meet.
    boss = w.sign_in("admin@example.test")
    mark = uuid.uuid4().hex[:6]
    theirs = w.uploaded(editor, f"Editors {mark}.pdf")
    title = w.item(theirs)
    # Two more files of the editor's, for a save of a title and for a deletion: each holds
    # Spatie's row of its file, beside the rows the upload on its way is writing.
    renamed, doomed = w.uploaded(editor, f"Editors second {mark}.pdf"), w.uploaded(editor, f"Editors third {mark}.pdf")
    gone = []
    # And most of the library's files, twice, for a deletion of sixty at once: asked for most of
    # a table's rows in one statement, MySQL and MariaDB read the whole table, the row the upload
    # on its way has written among them.
    crowds = [[w.uploaded(editor, f"Editors crowd {mark} {turn} {number}.pdf") for number in range(60)] for turn in range(2)]
    crowd = list(crowds[1])
    honest = {
        "an editor's library page": (lambda: w.call(editor, "GET", "/admin/media", inertia=True, timeout=90), (200,)),
        "a stranger's sign-in page": (lambda: w.call(w.client(), "GET", "/admin/login", timeout=90), (200,)),
        "another author's small upload": (
            lambda: w.upload(other, f"Small {uuid.uuid4().hex[:6]}.png", w.png(100, 100), timeout=90), (201,)),
        "an editor's save of their own file": (
            lambda: w.call(editor, "PUT", f"/admin/media/{theirs}/edit",
                           [("values[title]", title), ("values[caption]", uuid.uuid4().hex)], timeout=90), (302, 303)),
        "an editor's save of a file's title": (
            lambda: w.call(editor, "PUT", f"/admin/media/{renamed}/edit",
                           [("values[title]", f"Renamed {uuid.uuid4().hex[:6]}")], timeout=90), (302, 303)),
        "an administrator's deletion of a file": (
            lambda: w.call(boss, "POST", "/admin/media/bulk",
                           [("action", "delete"), ("ids[]", gone[-1] if gone else doomed)], timeout=90), (302, 303)),
        "an administrator's deletion of sixty files": (
            lambda: w.call(boss, "POST", "/admin/media/bulk",
                           [("action", "delete")] + [("ids[]", key) for key in crowds.pop(0)], timeout=90), (302, 303)),
    }
    alone = {what: timed(request) for what, (request, _) in honest.items()}
    # The control deleted the third file: the deletion beside the upload has another.
    gone.append(w.uploaded(editor, f"Editors fourth {mark}.pdf"))
    newest = int(w.sql("select coalesce(max(id), 0) from media_items"))
    newest_media = int(w.sql("select coalesce(max(id), 0) from media"))
    answers = {}
    since = store.passed
    sending = threading.Thread(target=lambda: answers.update(
        upload=timed(lambda: w.upload(author, f"On its way {mark}.pdf", pdf(9), timeout=300))), daemon=True)
    sending.start()
    if not store.until_passed(since, 1_000_000):
        w.wrong.append(f"{scenario}: the file was never on its way to the store, so nothing was tested")
        sending.join(timeout=300)
        return
    # Asked now, with nothing else on its way: the one transaction the site has open is Spatie's
    # own, around its own write. The library has written nothing yet, and holds no connection.
    written = w.sql(WRITTEN)
    not_kept = written_but_not_kept(newest, newest_media) if w.SERVER != "postgres" else "0 item, 1 record"
    # The same person's fourteen changes: deletions of files that are not there, each of which
    # asks who is asking. And one that ticks the editor's file beside files that are being written.
    small = {}
    threads = [threading.Thread(target=lambda n=number: small.update({n: timed(lambda: w.call(
        author, "POST", "/admin/media/bulk", [("action", "delete"), ("ids[]", 900000000 + n)], timeout=90))}), daemon=True)
        for number in range(14)]
    for thread in threads:
        thread.start()
    # The fourteen first, and the fifteenth once they are answered: a copy lets one person have
    # two changes on their way, and this one is asked what it is answered when it is let in.
    for thread in threads:
        thread.join(timeout=300)
    threads = [threading.Thread(target=lambda: small.update(refused=timed(lambda: w.call(
        author, "POST", "/admin/media/bulk",
        [("action", "delete"), ("ids[]", theirs)] + [("ids[]", newest + more) for more in range(1, 6)], timeout=90))),
        daemon=True)]
    threads[0].start()
    time.sleep(1.0)
    out = int(w.sql(OUT) or 0)
    beside = {}
    asking = [threading.Thread(target=lambda what=what, request=request: beside.update({what: timed(request)}), daemon=True)
              for what, (request, _) in honest.items()]
    for thread in asking:
        thread.start()
    for thread in asking + threads:
        thread.join(timeout=300)
    on_its_way = "upload" not in answers and store.passed - since < 9 * 1024 * 1024
    sending.join(timeout=300)
    w.holds(scenario, "the file was still on its way when everyone else had been answered", on_its_way)
    for what, (_, wanted) in honest.items():
        status, took = beside.get(what, (None, 0))
        w.holds(scenario, f"{what} is answered", status in wanted, str(status))
        # Three seconds over what it takes with no file on its way: a deletion of sixty files is
        # itself a second or more on a busy machine, and the file is nine seconds on its way.
        w.holds(scenario, f"{what} does not wait for the file", took < alone[what][1] + 3,
                f"{took} s, and {alone[what][1]} s alone")
    fourteen = [small.get(number, (None, 0)) for number in range(14)]
    w.holds(scenario, "the same person's fourteen changes are each answered",
            all(status in (302, 303) for status, _ in fourteen), str(sorted({str(status) for status, _ in fourteen})))
    w.holds(scenario, "none of the fourteen waits for the file", max(took for _, took in fourteen) < 3,
            f"the longest took {max(took for _, took in fourteen)} s")
    w.check(scenario, "a deletion of the editor's file and of files being written", small.get("refused", (None, 0))[0], 403)
    w.holds(scenario, "that deletion does not wait for the file", small.get("refused", (None, 9))[1] < 3,
            str(small.get("refused")))
    w.check(scenario, "the editor's file afterwards", w.item(theirs), title)
    w.check(scenario, "the files that were deleted, alone and beside the upload", (w.item(doomed), w.item(gone[-1])), (None, None))
    w.check(scenario, "what is left of the sixty files deleted beside the upload",
            w.sql(f"select count(*) from media_items where id in ({', '.join(str(key) for key in crowd)})"), "0")
    w.holds(scenario, "connections of the database the site holds while the file is on its way: the upload's, and at "
                      "most one beside it", out <= 2, str(out))
    w.check(scenario, "what the site's open transactions have written to while the file is on its way: Spatie's "
                      "table, and no table of the library's", written, WRITTEN_BY_SPATIE_ALONE)
    w.check(scenario, "what lies written and not kept while the file is on its way", not_kept, "0 item, 1 record")
    w.check(scenario, "the upload itself", answers.get("upload", (None, 0))[0], 201)
    print(f"A file on its way on {w.SERVER}: the upload took {answers.get('upload', (None, 0))[1]} s; meanwhile "
          + "; ".join(f"{what} {beside[what][1]} s ({alone[what][1]} s alone)" for what in honest)
          + f"; the fourteen at most {max(took for _, took in fourteen)} s; {out} connections out.")


def made(admin, email, role):
    """Adds a user on the Users screen, as a manager does."""
    def typed_again():
        w.call(admin, "POST", "/admin/confirm", {"password": w.PASSWORD})

    form = [("values[name]", "Passing Through"), ("values[email]", email), ("values[password]", json.dumps(w.PASSWORD)),
            ("values[role]", role)]
    answer = w.call(admin, "POST", "/admin/users", form)
    if answer.status in (302, 303) and "confirm" in answer.location:
        typed_again()
        answer = w.call(admin, "POST", "/admin/users", form)
    if answer.status not in (302, 303) or not w.sql(f"select id from accounts where email = '{email}'"):
        raise RuntimeError(f"{email} was not added: {answer.status}")


def deleted(admin, email):
    """Deletes a user on the Users screen."""
    form = [("action", "delete"), ("ids[]", w.user(email))]
    answer = w.call(admin, "POST", "/admin/users/bulk", form)
    if answer.status in (302, 303) and "confirm" in answer.location:
        w.call(admin, "POST", "/admin/confirm", {"password": w.PASSWORD})
        answer = w.call(admin, "POST", "/admin/users/bulk", form)
    if answer.status not in (302, 303) or w.sql(f"select id from accounts where email = '{email}'"):
        raise RuntimeError(f"{email} was not deleted: {answer.status}")


def an_upload_asks_who_is_sending_when_its_file_is_written(store, admin):
    """For each thing that can become of a person: someone new, who may upload, sends a picture
    of three megabytes; while it is on its way that thing becomes of them. A picture, so that a
    refused upload has sizes it must not leave queued, beside the item and the file."""
    seen = {}
    for what in CHANGES:
        scenario = f"an upload, while its sender was {what}" if what in ("deleted", "signed out") else \
            f"an upload, while its sender got {what}" if what != "the right unticked from their role" else \
            "an upload, while the right was unticked from its sender's role"
        mark = uuid.uuid4().hex[:8]
        email = f"passing-{mark}@example.test"
        made(admin, email, "author")
        session = w.sign_in(email)
        change, undo = {
            "a role without the right": (lambda: w.role_of(email, admin, "subscriber"), lambda: None),
            "the right unticked from their role": (lambda: w.may("author", admin, "upload_files", False),
                                                   lambda: w.may("author", admin, "upload_files", True)),
            "deleted": (lambda: deleted(admin, email), lambda: None),
            "a new password": (lambda: w.password_of(email, admin, w.PASSWORD + "-new"), lambda: None),
            "signed out": (lambda: w.signed_out(session), lambda: None),
        }[what]
        before, records = objects(), int(w.sql("select count(*) from media"))
        since = store.passed
        answers = {}
        sent = picture_of_three_megabytes()
        sending = threading.Thread(target=lambda: answers.update(
            upload=timed(lambda: w.upload(session, f"Meanwhile {mark}.png", sent, timeout=300))), daemon=True)
        sending.start()
        changed = None
        try:
            if store.until_passed(since, 500_000):
                started = time.time()
                try:
                    change()
                    changed = round(time.time() - started, 2)
                except (RuntimeError, OSError) as error:
                    changed = f"failed after {round(time.time() - started, 2)} s: {str(error)[:80]}"
            else:
                w.wrong.append(f"{scenario}: the file was never on its way to the store, so nothing was tested")
        finally:
            sending.join(timeout=300)
        status = answers.get("upload", (None, 0))[0]
        on_its_way = isinstance(changed, float) and changed < answers.get("upload", (None, 0))[1]
        kept = w.sql(f"select count(*) from media_items where title = 'Meanwhile {mark}'")
        left = objects() - before
        recorded = int(w.sql("select count(*) from media")) - records
        after = timed(lambda: w.upload(session, f"Afterwards {mark}.pdf", w.PDF, timeout=60))[0]
        seen[what] = (status, kept, recorded, left, changed, after)
        w.holds(scenario, "that became of them while the file was on its way", on_its_way, str(changed))
        w.check(scenario, "the upload's answer", status, 403)
        w.check(scenario, "items, records of Spatie's and files it left", (kept, recorded, left), ("0", 0, 0))
        w.holds(scenario, "the person's next upload is refused", after != 201, str(after))
        if what != "deleted":
            undo()
            if w.sql(f"select id from accounts where email = '{email}'"):
                deleted(admin, email)
    # What the refused uploads left queued is worked off: a size of a picture that is gone is not
    # made, the removal of its file finds it removed, and nothing fails.
    rest = subprocess.Popen([w.SITE, "queue:work", "--sleep=0", "--queue=media,default,media-sizes", "--stop-when-empty"],
                            cwd=w.FOLDER, env=environment(), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    rest.wait(timeout=600)
    scenario = "the work refused uploads left queued"
    w.check(scenario, "jobs left, and jobs that failed", (w.sql("select count(*) from jobs"), w.sql("select count(*) from failed_jobs")), ("0", "0"))
    # Each refused upload was a picture stored under a name with `meanwhile` in it.
    w.check(scenario, "files of the refused pictures in the bucket once the worker has run, their sizes among them",
            objects("meanwhile"), 0)
    print(f"What the look of an upload saw on {w.SERVER} (the upload's answer, items kept, records of Spatie's kept, "
          f"files left in the bucket, seconds the change took, the sender's next upload):")
    for what in CHANGES:
        print(f"  {what}: {seen[what]}")


# The limit on a transaction that is idle, set for the test's database and taken off again: how
# each server that has one is told, in seconds.
def idle_limit(seconds):
    if w.SERVER == "postgres":
        w.sql(f"alter database {w.DATABASE} set idle_in_transaction_session_timeout = '{int(seconds)}s'" if seconds
              else f"alter database {w.DATABASE} reset idle_in_transaction_session_timeout")
        # The site's connections were opened before: they are ended, so that new ones carry it.
        w.sql(f"select count(pg_terminate_backend(pid)) from pg_stat_activity where datname = '{w.DATABASE}' "
              "and pid <> pg_backend_pid()")
    else:
        w.sql(f"set global idle_transaction_timeout = {int(seconds)}")
        for connection in w.sql(f"select id from information_schema.processlist where db = '{w.DATABASE}' "
                                "and id <> connection_id()").split():
            try:
                w.sql(f"kill {int(connection)}")
            except RuntimeError:
                pass  # it ended by itself meanwhile
    time.sleep(1)


def a_session_the_database_ends_while_a_file_is_on_its_way_leaves_nothing(store):
    """PostgreSQL and MariaDB can end a session whose transaction is idle for longer than a limit,
    and hosted databases and poolers set such a limit. Spatie's library writes a file inside a
    transaction of its own, which is idle for as long as the file is on its way. With the limit
    at three seconds a file of six megabytes is six seconds on its way, and the database ends the
    session under it. The upload is told so in its own JSON, with 503, and its file is not left
    in the bucket; a file that is there within the limit is taken."""
    scenario = "a session the database ends while a file is on its way"
    author, editor = w.sign_in("author@example.test"), w.sign_in("editor@example.test")
    mark = uuid.uuid4().hex[:6]
    idle_limit(3)
    try:
        # The site's pool opens again: its first requests may meet a connection that was ended.
        for _ in range(4):
            timed(lambda: w.call(editor, "GET", "/admin/media", inertia=True, timeout=30))
        limit = w.sql("show idle_in_transaction_session_timeout" if w.SERVER == "postgres"
                      else "select @@global.idle_transaction_timeout")
        w.holds(scenario, "the limit is set", limit in ("3s", "3"), limit)
        small = timed(lambda: w.upload(author, f"Within the limit {mark}.pdf", w.PDF, timeout=60))[0]
        w.check(scenario, "a small upload, which is there within the limit", small, 201)
        before, records = objects(), int(w.sql("select count(*) from media"))
        since = store.passed
        answer = {}
        took = timed(lambda: answer.update(upload=w.upload(author, f"Ended {mark}.pdf", pdf(6), timeout=300)) or answer["upload"])
        handed_on = store.passed - since
        upload = answer.get("upload")
        w.holds(scenario, "the file was on its way for longer than the limit", took[1] > 3 and handed_on > 3_000_000,
                f"{took[1]} s, {handed_on} bytes handed on")
        w.check(scenario, "the upload's answer", upload.status if upload else took[0], 503)
        said = ""
        if upload is not None:
            try:
                said = upload.json().get("error") or ""
            except ValueError:
                said = ""
        w.holds(scenario, "the answer is the upload's own, and says to send the file again",
                "was not stored" in said and "Send it again" in said, said[:200] or (upload.body[:120].decode("utf-8", "replace") if upload else ""))
        w.check(scenario, "items it left", w.sql(f"select count(*) from media_items where title = 'Ended {mark}'"), "0")
        w.check(scenario, "records of Spatie's it left", int(w.sql("select count(*) from media")) - records, 0)
        w.check(scenario, "files it left in the bucket", objects() - before, 0)
        after = timed(lambda: w.upload(author, f"After the end {mark}.pdf", w.PDF, timeout=60))[0]
        w.check(scenario, "a small upload afterwards", after, 201)
        w.check(scenario, "the library's page afterwards", timed(lambda: w.call(editor, "GET", "/admin/media", inertia=True, timeout=60))[0], 200)
        print(f"A session the database ended on {w.SERVER}: a file of 6 MB, {round(handed_on / 1e6, 1)} MB of it handed "
              f"on, was answered {upload.status if upload else took[0]} after {took[1]} s; files left in the bucket: "
              f"{objects() - before - 1}.")
    finally:
        idle_limit(0)
        for _ in range(4):
            timed(lambda: w.call(editor, "GET", "/admin/media", inertia=True, timeout=30))


def away(gone):
    """Takes the site's database away from it, or gives it back: no connection of the site's is
    left, and none is let in, as while a database fails over. The test's own connection, which
    is the server's own client inside its container, is another account or another database."""
    if w.SERVER == "postgres":
        statements = [f"alter database {w.DATABASE} with allow_connections {'false' if gone else 'true'}"]
        if gone:
            # But for what a test holds with that client: the site's connections go while it is held.
            statements.append("select count(pg_terminate_backend(pid)) from pg_stat_activity "
                              f"where datname = '{w.DATABASE}' and application_name <> 'psql'")
        client = ["psql", "-U", "postgres", "-At", "-q", "-v", "ON_ERROR_STOP=1", "-d", "postgres"]
    else:
        # The site comes over the network, as root from anywhere; the test's client from inside.
        statements = [f"alter user 'root'@'%' account {'lock' if gone else 'unlock'}"]
        if gone:
            statements.append("select group_concat(concat('kill ', id) separator '; ') from information_schema.processlist "
                              "where host not like 'localhost%' and id <> connection_id()")
        client = [w.CLIENT[0], "-uroot", "-N", "-B", "mysql"]
    for statement in statements:
        done = subprocess.run(["docker", "exec", "-i", w.CONTAINER] + client, input=statement + ";\n", capture_output=True,
                              text=True, timeout=60)
        if done.returncode != 0:
            raise RuntimeError(f"the database refused the test's own statement: {done.stderr.strip()[:300]}")
        kills = done.stdout.strip()
        if kills.startswith("kill "):
            subprocess.run(["docker", "exec", "-i", w.CONTAINER] + client, input=kills + ";\n", capture_output=True,
                           text=True, timeout=60)


def the_database_goes_away_while_a_file_is_on_its_way_and_the_file_is_not_left(store):
    """While a file is on its way, the database ends every connection of the site's and lets none
    in, as one that fails over does. Spatie's library then has written the file and can keep no
    record of it, and can't ask afterwards whether it kept one: its own cleaning up does not
    run. Nor can the library ask. What removes the file is the one path the library noted for
    this upload: the bucket holds nothing more afterwards, and when the database is back there
    is no record and no item, and the site takes files again."""
    scenario = "the database goes away while a file is on its way"
    author = w.sign_in("author@example.test")
    mark = uuid.uuid4().hex[:6]
    before, records = objects(), int(w.sql("select count(*) from media"))
    since = store.passed
    answers = {}
    sending = threading.Thread(target=lambda: answers.update(
        upload=timed(lambda: w.upload(author, f"Went away {mark}.pdf", pdf(3), timeout=300))), daemon=True)
    sending.start()
    on_its_way = store.until_passed(since, 500_000)
    try:
        away(True)
        sending.join(timeout=300)
        # The file was handed on whole: the store had it.
        handed_on = store.passed - since
        time.sleep(2)
        left = objects() - before
    finally:
        away(False)
    for _ in range(6):
        timed(lambda: w.call(w.client(), "GET", "/admin/login", timeout=30))
    status = answers.get("upload", (None, 0))[0]
    w.holds(scenario, "the file was on its way when the database went, and was handed on whole",
            on_its_way and handed_on >= 3 * 1024 * 1024, f"{handed_on} bytes handed on")
    w.holds(scenario, "the upload was not answered as taken", isinstance(status, int) and status >= 500, str(status))
    w.check(scenario, "files it left in the bucket, while the database was away", left, 0)
    w.check(scenario, "items and records of Spatie's it left, once the database is back",
            (w.sql(f"select count(*) from media_items where title = 'Went away {mark}'"),
             int(w.sql("select count(*) from media")) - records), ("0", 0))
    w.check(scenario, "files it left in the bucket", objects() - before, 0)
    again = w.sign_in("author@example.test")
    w.check(scenario, "a small upload once the database is back", timed(lambda: w.upload(again, f"Back {mark}.pdf", w.PDF, timeout=60))[0], 201)
    print(f"The database went away on {w.SERVER} while a file of 3 MB was on its way ({round(handed_on / 1e6, 1)} MB handed on): "
          f"the upload was answered {status}; files left in the bucket: {left}.")


def a_file_the_store_does_not_let_go_of_is_removed_when_it_answers_again(store):
    """The store takes a file and its answers are lost: Spatie's library fails, with no record.
    The library removes the file by the path it noted, and the store lets nothing be removed at
    that moment. The removal is then queued, on the queue Spatie's own removals wait on: once the
    store answers again and a worker runs, the file is gone. And with the queue's table away at
    that moment too, nothing can take the removal, and the log names the file that is left."""
    author = w.sign_in("author@example.test")
    log = os.path.join(w.FOLDER, "site.log")
    for queue in (True, False):
        scenario = "a file the store does not let go of" + ("" if queue else ", and a queue that takes nothing")
        w.sql("delete from jobs")
        before, records, said = objects(), int(w.sql("select count(*) from media")), os.path.getsize(log)
        store.loses_answers = store.keeps_all = True
        if not queue:
            w.sql("alter table jobs rename to jobs_away")
        try:
            answer = w.upload(author, f"Kept back {uuid.uuid4().hex[:6]}.pdf", w.PDF, timeout=300)
        finally:
            store.loses_answers = store.keeps_all = False
            if not queue:
                w.sql("alter table jobs_away rename to jobs")
        w.check(scenario, "the upload's answer", answer.status, 503)
        w.check(scenario, "records and files it left at first",
                (int(w.sql("select count(*) from media")) - records, objects() - before), (0, 1))
        waiting = w.sql("select queue from jobs")
        w.check(scenario, "the queue its removal waits on", waiting, "media" if queue else "")
        rest = subprocess.Popen([w.SITE, "queue:work", "--sleep=0", "--queue=media,default,media-sizes", "--stop-when-empty"],
                                cwd=w.FOLDER, env=environment(), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        rest.wait(timeout=600)
        left = objects() - before
        w.check(scenario, "files left once the store answers and a worker has run", left, 0 if queue else 1)
        w.check(scenario, "jobs left, and jobs that failed",
                (w.sql("select count(*) from jobs"), w.sql("select count(*) from failed_jobs")), ("0", "0"))
        with open(log) as lines:
            lines.seek(said)
            lines = [line for line in lines if "a file could not be stored, and what was written of it" in line]
        w.holds(scenario, "the log says it once, with the file's path, and an error only when nothing will remove it",
                len(lines) == 1 and "path=" in lines[0] and ("ERROR" in lines[0]) != queue
                and ("its removal is queued" in lines[0]) == queue, str(lines)[:300])
        print(f"{scenario[0].upper()}{scenario[1:]} on {w.SERVER}: the upload was answered {answer.status}; files left once the "
              f"store answered again and a worker had run: {left}.")


def an_upload_whose_sender_hangs_up_is_stored_and_recorded_or_neither(store):
    """An upload is sent whole, and its sender hangs up: at once, and a third of a second, one
    second and two and a half seconds into the three its file is on its way. Whatever the
    moment, the file is in the bucket with its record and its item, or none of the three is."""
    scenario = "an upload whose sender hangs up"
    author = w.sign_in("author@example.test")
    outcomes = []
    for cut_after in (0.0, 0.3, 1.0, 2.5):
        mark = uuid.uuid4().hex[:6]
        before, records = objects(), int(w.sql("select count(*) from media"))
        since = store.passed
        connection = w.sent_and_hung_up(author, f"Hung up {mark}.pdf", pdf(3))
        store.until_passed(since, 1, seconds=20)
        time.sleep(cut_after)
        connection.close()
        # The upload runs to its end without its sender: until the file has been handed on and
        # a moment more, and no longer than half a minute.
        deadline = time.time() + 30
        while time.time() < deadline:
            passed = store.passed
            time.sleep(1.5)
            if store.passed == passed and store.passed - since >= 3 * 1024 * 1024:
                break
        time.sleep(1)
        left = (w.sql(f"select count(*) from media_items where title = 'Hung up {mark}'"),
                int(w.sql("select count(*) from media")) - records, objects() - before)
        outcomes.append((cut_after, left))
        w.holds(scenario, f"hung up {cut_after} s into its way: the item, Spatie's record and the file are all there, or "
                          "none is", left in (("1", 1, 1), ("0", 0, 0)), str(left))
    # An upload that was read whole runs to its end whatever becomes of its sender.
    w.holds(scenario, "each was read whole, and is stored", all(left == ("1", 1, 1) for _, left in outcomes), str(outcomes))
    print(f"Uploads whose sender hung up on {w.SERVER} (seconds into the file's way; items, records, files): {outcomes}")


def an_upload_asks_who_is_sending_when_its_file_is_written_where_the_database_has_one_writer(admin):
    """SQLite, with the files in a folder of this server: a file is not long on its way there.
    What makes an upload wait is the database's one writer: this test takes it, with a second
    connection, and the upload waits where Spatie's library writes its record. While it waits,
    that connection does what becomes of the sender, in the rows themselves: the account is
    deleted, is given another password, or loses its sessions. Let go, the upload writes its
    file and asks who is sending: it is refused, and nothing of it is left.

    A role taken away while a file is written is asked of every database in tests/kept.rs."""
    import sqlite3

    database = os.path.join(w.FOLDER, "storage", "app", "waits.sqlite")
    seen = {}
    for what in ("deleted", "a new password", "signed out"):
        scenario = f"an upload, while its sender was {what}" if what != "a new password" else \
            "an upload, while its sender got a new password"
        mark = uuid.uuid4().hex[:8]
        email = f"passing-{mark}@example.test"
        made(admin, email, "author")
        session = w.sign_in(email)
        person = w.user(email)
        change = {
            "deleted": f"delete from accounts where id = {person}",
            # Another account's password, as it is kept: another one than the session was begun with.
            "a new password": "update accounts set password = (select password from accounts where email = "
                              f"'admin@example.test') where id = {person}",
            "signed out": f"delete from sessions where user_id = '{person}'",
        }[what]
        files, records = w.files_in_the_store(), int(w.sql("select count(*) from media"))
        writer = sqlite3.connect(database, timeout=60, isolation_level=None)
        writer.execute("begin immediate")
        answers = {}
        sending = threading.Thread(target=lambda: answers.update(
            upload=timed(lambda: w.upload(session, f"Meanwhile {mark}.png", w.png(600, 400), timeout=120))), daemon=True)
        try:
            sending.start()
            time.sleep(1.5)
            waited = "upload" not in answers
            writer.execute(change)
        finally:
            writer.execute("commit")
            writer.close()
            sending.join(timeout=120)
        status = answers.get("upload", (None, 0))[0]
        left = (w.sql(f"select count(*) from media_items where title = 'Meanwhile {mark}'"),
                int(w.sql("select count(*) from media")) - records, w.files_in_the_store() - files)
        seen[what] = (status, left)
        w.holds(scenario, "the upload waited for the database's one writer while that became of them", waited)
        w.holds(scenario, "the upload is refused", status in (401, 403), str(status))
        w.check(scenario, "items, records of Spatie's and files it left", left, ("0", 0, 0))
        if w.sql(f"select id from accounts where email = '{email}'"):
            deleted(admin, email)
    rest = subprocess.Popen([w.SITE, "queue:work", "--sleep=0", "--queue=media,default,media-sizes", "--stop-when-empty"],
                            cwd=w.FOLDER, env=environment(), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    rest.wait(timeout=600)
    scenario = "the work refused uploads left queued"
    w.check(scenario, "jobs left, and jobs that failed", (w.sql("select count(*) from jobs"), w.sql("select count(*) from failed_jobs")), ("0", "0"))
    print(f"What the look of an upload saw on {w.SERVER} (the upload's answer; items, records and files left): {seen}")


def main():
    store = SlowStore()
    site("key:generate")
    site("migrate:fresh", "--force")
    site("e2e:seed")
    server = served()
    try:
        admin = w.sign_in("admin@example.test")
        # SQLite has one writer, and Spatie's library writes a file inside the transaction that
        # records it. So with its rows in SQLite the library keeps no file in a bucket, and the
        # site of this run keeps its files in a folder of its own.
        if w.SERVER == "sqlite":
            an_upload_asks_who_is_sending_when_its_file_is_written_where_the_database_has_one_writer(admin)
        else:
            nobody_waits_for_a_file_on_its_way(store)
            an_upload_asks_who_is_sending_when_its_file_is_written(store, admin)
            an_upload_whose_sender_hangs_up_is_stored_and_recorded_or_neither(store)
            a_file_the_store_does_not_let_go_of_is_removed_when_it_answers_again(store)
        # MySQL has no limit of its own on a transaction that is idle.
        if w.SERVER in ("postgres", "mariadb"):
            a_session_the_database_ends_while_a_file_is_on_its_way_leaves_nothing(store)
        if w.SERVER != "sqlite":
            the_database_goes_away_while_a_file_is_on_its_way_and_the_file_is_not_left(store)
    finally:
        server.terminate()
        try:
            server.wait(timeout=30)
        except subprocess.TimeoutExpired:
            server.kill()
    print(f"The proxy handed on {store.passed // 1024} kB to the store, of {MOST // 1024} kB at most.")
    if w.wrong:
        print(f"\n{len(w.wrong)} of {w.checked} checks failed on {w.SERVER}:")
        for line in w.wrong:
            print("  " + line)
        with open(os.path.join(w.FOLDER, "site.log")) as log:
            print("".join(log.readlines()[-20:])[:3000])
        sys.exit(1)
    print(f"All {w.checked} checks passed on {w.SERVER}: an upload asked who was sending when its file was written, and "
          f"left nothing where it was refused or ended.")


if __name__ == "__main__":
    main()
