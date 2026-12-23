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
  title and an editor's deletion, which each hold Spatie's row of their file: by its key, since
  a server that is asked to hold the rows of an owner may look at, and so wait for, the row the
  upload on its way has written (MariaDB did). And so is an editor's deletion of sixty files,
  most of the library: asked for many rows in one statement, MySQL and MariaDB read the whole
  table, so there each row is named by a statement of its own. Not asked on SQLite, where it is not so: SQLite
  has one writer, and whatever writes waits for a file on its way.
- A deletion that names someone else's file beside files that are being written is refused at
  once, and holds nothing.
- An upload asks who is sending when its file is written. While the file is on its way the sender
  is given a role without the right, loses the right from their role, is deleted, gets a new
  password, or signs out. Where the database lets the look see it (`SEEN` below, from runs on
  each), the upload is refused and nothing of it is left: no item, no file in the bucket. Where
  it does not, the upload is kept, and the person's next request is refused.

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

# What the look that an upload takes when its file is written sees of each thing that can become
# of its sender meanwhile, on each database: found by running this on each, and held here. `True`:
# the upload is refused and leaves nothing. `False`: the upload is kept, and the person's next
# request is refused. `None`: on that database the change itself waits until the upload is done,
# so there is nothing for the look to see, and the upload is kept.
CHANGES = ["a role without the right", "the right unticked from their role", "deleted", "a new password", "signed out"]
SEEN = {
    "postgres": {change: True for change in CHANGES},
    "sqlite": {change: None for change in CHANGES},
    "mysql": {change: False for change in CHANGES},
    "mariadb": {change: False for change in CHANGES},
}[w.SERVER]


class SlowStore:
    """A proxy in front of the store, on a thread of its own: what a sender sends goes on at
    `RATE` for each connection, answers come back as fast as they come."""

    def __init__(self):
        self.passed = 0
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

    async def pump(self, reader, writer, slow):
        try:
            while True:
                data = await reader.read(16384)
                if not data:
                    break
                if slow:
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
        await asyncio.gather(self.pump(sender, to_store, True), self.pump(store, back, False))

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


def objects():
    """How many files this run's folder of the bucket holds, asked of the store itself."""
    done = subprocess.run(
        ["docker", "exec", "media-tests-minio-1", "sh", "-c",
         'export MC_HOST_store="http://$MINIO_ROOT_USER:$MINIO_ROOT_PASSWORD@127.0.0.1:9000"; '
         'mc ls --recursive "store/media-tests/$1/" | wc -l', "sh", FOLDER_OF_THE_BUCKET],
        capture_output=True, text=True, timeout=60)
    if done.returncode != 0:
        raise RuntimeError("the store didn't list this run's folder")
    return int(done.stdout.strip() or 0)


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


def nobody_waits_for_a_file_on_its_way(store):
    """One person's file of nine megabytes is on its way to the store, and the same person sends
    fourteen small changes. Nobody waits for the file: not the fourteen, not another author's
    upload, not an editor's page, save, save of a new title or deletion, not a stranger's sign-in
    page; and the site holds one connection of its database in a transaction."""
    scenario = "a file on its way"
    author, other, editor = (w.sign_in(f"{who}@example.test") for who in ("author", "author2", "editor"))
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
        "an editor's deletion of a file": (
            lambda: w.call(editor, "POST", "/admin/media/bulk",
                           [("action", "delete"), ("ids[]", gone[-1] if gone else doomed)], timeout=90), (302, 303)),
        "an editor's deletion of sixty files": (
            lambda: w.call(editor, "POST", "/admin/media/bulk",
                           [("action", "delete")] + [("ids[]", key) for key in crowds.pop(0)], timeout=90), (302, 303)),
    }
    alone = {what: timed(request) for what, (request, _) in honest.items()}
    # The control deleted the third file: the deletion beside the upload has another.
    gone.append(w.uploaded(editor, f"Editors fourth {mark}.pdf"))
    newest = int(w.sql("select coalesce(max(id), 0) from media_items"))
    answers = {}
    since = store.passed
    sending = threading.Thread(target=lambda: answers.update(
        upload=timed(lambda: w.upload(author, f"On its way {mark}.pdf", pdf(9), timeout=300))), daemon=True)
    sending.start()
    if not store.until_passed(since, 1_000_000):
        w.wrong.append(f"{scenario}: the file was never on its way to the store, so nothing was tested")
        sending.join(timeout=300)
        return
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
    w.check(scenario, "the files the editor deleted, alone and beside the upload", (w.item(doomed), w.item(gone[-1])), (None, None))
    w.check(scenario, "what is left of the sixty files deleted beside the upload",
            w.sql(f"select count(*) from media_items where id in ({', '.join(str(key) for key in crowd)})"), "0")
    w.holds(scenario, "connections of the database the site holds while the file is on its way: the upload's, and at "
                      "most one beside it", out <= 2, str(out))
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
        before, queued = objects(), int(w.sql("select count(*) from jobs"))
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
        sizes = int(w.sql("select count(*) from jobs")) - queued
        after = timed(lambda: w.upload(session, f"Afterwards {mark}.pdf", w.PDF, timeout=60))[0]
        seen[what] = (status, kept, left, sizes, changed, after)
        if SEEN[what] is True:
            w.holds(scenario, "that became of them while the file was on its way", on_its_way, str(changed))
            w.check(scenario, "the upload's answer", status, 403)
            w.check(scenario, "items, files and queued sizes it left", (kept, left, sizes), ("0", 0, 0))
        elif SEEN[what] is False:
            w.holds(scenario, "that became of them while the file was on its way", on_its_way, str(changed))
            w.check(scenario, "the upload's answer, on a database whose transactions read what they first read", status, 201)
            w.check(scenario, "items, files and queued sizes it left", (kept, left, sizes), ("1", 1, 3))
            w.holds(scenario, "the person's next upload is refused", after != 201, str(after))
        else:
            w.check(scenario, "the upload, on a database with one writer, where the change waits for it",
                    (status, kept, left, sizes), (201, "1", 1, 3))
            w.holds(scenario, "the change was made once the upload was done", isinstance(changed, float), str(changed))
            w.holds(scenario, "the person's next upload is refused", after != 201, str(after))
        if what != "deleted":
            undo()
            if w.sql(f"select id from accounts where email = '{email}'"):
                deleted(admin, email)
    print(f"What the look of an upload saw on {w.SERVER} (the upload's answer, items kept, files left in the bucket, "
          f"sizes left queued, seconds the change took, the sender's next upload):")
    for what in CHANGES:
        print(f"  {what}: {seen[what]}")


def main():
    store = SlowStore()
    site("key:generate")
    site("migrate:fresh", "--force")
    site("e2e:seed")
    server = served()
    try:
        admin = w.sign_in("admin@example.test")
        # SQLite has one writer, and Spatie's library writes a file inside the transaction that
        # records it: there every request that writes waits for a file on its way, which the
        # README says, and which is why a site with a store that is slow runs on a server.
        if w.SERVER != "sqlite":
            nobody_waits_for_a_file_on_its_way(store)
        an_upload_asks_who_is_sending_when_its_file_is_written(store, admin)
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
    print(f"All {w.checked} checks passed on {w.SERVER}: nobody waited for a file, and an upload asked who was sending "
          f"when its file was written.")


main()
