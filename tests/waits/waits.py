"""Changes that wait for a row someone else holds, on a real server.

`./tests/waits/waits.sh <server>` starts the example site on the database `media_waits` of one of
the three servers of tests/databases.yml and runs this against it. A second connection to that
database, opened here through the server's own client, holds a row. A request that needs the row
waits for it, and the server itself is asked whether it waits: nothing here sleeps and hopes.

What is asked:

- A person who is changed while their change waits is refused, and nothing is changed: a role
  taken away, a new password, a right over other people's files taken from their role, the right
  to enter the admin taken from their role, signing out, every session of theirs ended. Beside
  each a control that waited the same way and went through.
- An upload whose sender hangs up keeps its place among the uploads on their way until it is done.
- Changes of the same files, all at once and against each other, while a manager saves their
  author: every one is answered.
- One person has two changes on their way in a copy: beside a deletion of two hundred files,
  ten or more of twelve saves of the same person are refused at the door, at most one waits for
  a row, and everyone else is answered; a turn is given back however its change ends.
- A size that a worker writes while its file is being deleted is not left in the store.
- A change that is refused holds nothing: an author's deletion and an author's save of an
  editor's file are refused while the rows they would need are held, and the editor's own save
  of that file is answered meanwhile.
- Two deletions of one file delete it once, and the second says that it deleted nothing.
- A save of a picture's title that meets a worker writing a size down waits for it, and is saved.
- A change the server ends to break a deadlock is run again: the deadlock is made here, with a
  second connection, so that it is met in every run.
- A wait for a row that the server ends by its own limit (two seconds here, set for the test's
  database and taken off again) is not run again: a save and a deletion are answered after one
  wait, with words to try again, and nothing is changed. So is a statement that the server ends by
  its limit on a statement's time, whose words don't say that someone else holds the file.
- An upload that is refused when its file is written leaves no file in the store, and no size of
  it that a worker writes down while the upload is taken back.
- `media:leftovers --delete` waits for a record it is about to remove. An item that arrives
  meanwhile keeps it, and so does a record that says by then that it is young. One that is held for
  too long is named, and the next is removed. Two runs at once remove a record once.
- Spatie's own command for clearing media, run as a program, takes the library's items with
  their media.

`tests/waits/slow.py` uses what is here against the same site with its files in a store that is
slow: it reads this file as a module, and nothing runs then.

The test accounts' password comes in WAITS_PASSWORD, made up by the script. It is never printed.
It exits 1 if any check failed, and says which.
"""
import http.cookiejar
import json
import os
import socket
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
import zlib
import struct

# Where the site is. Not a setting: the test signs in with the test accounts' password.
BASE = "http://127.0.0.1:8963"
DATABASE = "media_waits"
SERVER = sys.argv[1] if len(sys.argv) > 1 else ""
PASSWORD = os.environ.get("WAITS_PASSWORD", "")
SITE = os.environ.get("WAITS_SITE", "")
FOLDER = os.environ.get("WAITS_FOLDER", "")
# SQLite is a file and no server: only tests/waits/slow.py runs on it, and asks it nothing about waits.
SERVERS = ("postgres", "mysql", "mariadb") if __name__ == "__main__" else ("postgres", "mysql", "mariadb", "sqlite")
if SERVER not in SERVERS or not PASSWORD or not SITE or not FOLDER:
    sys.exit("Run this through ./tests/waits/waits.sh, which starts the site and makes up the password.")
CONTAINER = f"media-tests-{SERVER}-1"
CLIENT = {
    "postgres": ["psql", "-U", "postgres", "-At", "-q", "-v", "ON_ERROR_STOP=1", "-d", DATABASE],
    "mysql": ["mysql", "-uroot", "-N", "-B", "--unbuffered", DATABASE],
    "mariadb": ["mariadb", "-uroot", "-N", "-B", "--unbuffered", DATABASE],
}.get(SERVER)
# How each server is asked how many statements of other connections wait for a lock.
WAITING = {
    "postgres": f"select count(*) from pg_stat_activity where datname = '{DATABASE}' and wait_event_type = 'Lock'",
    "mysql": "select (select count(*) from information_schema.innodb_trx where trx_state = 'LOCK WAIT') + (select "
             "count(*) from information_schema.processlist where state like 'Waiting for table%')",
    # It names a pair for each that a statement waits behind.
    "mariadb": "select (select count(distinct requesting_trx_id) from information_schema.innodb_lock_waits) + (select count(*) from "
               "information_schema.processlist where state like 'Waiting for table%')",
}.get(SERVER)

wrong = []
checked = 0


def check(scenario, what, got, wanted):
    global checked
    checked += 1
    if got != wanted:
        wrong.append(f"{scenario}: {what} is {got!r}, and should be {wanted!r}")


def holds(scenario, what, condition, detail=""):
    global checked
    checked += 1
    if not condition:
        wrong.append(f"{scenario}: {what}" + (f" ({detail})" if detail else ""))


def sql(statement):
    """One answer from the test's own database, on a connection of its own."""
    if SERVER == "sqlite":
        import sqlite3
        with sqlite3.connect(os.path.join(FOLDER, "storage", "app", "waits.sqlite"), timeout=60) as file:
            rows = file.execute(statement).fetchall()
        return "\n".join("|".join("" if cell is None else str(cell) for cell in row) for row in rows).strip()
    done = subprocess.run(["docker", "exec", "-i", CONTAINER] + CLIENT, input=statement + ";\n", capture_output=True,
                          text=True, timeout=60)
    if done.returncode != 0:
        raise RuntimeError(f"the database refused a question of the test's: {done.stderr.strip()[:300]}")
    return done.stdout.strip()


def waiting():
    """How many statements of other connections wait for a lock at this moment."""
    if SERVER in ("mysql", "mariadb"):
        # Asked again within a tenth of a second, InnoDB answers what it answered before: a wait that is over is still in it.
        time.sleep(0.12)
    return int(sql(WAITING) or 0)


def until_waiting(count, what, seconds=30):
    """Waits until the server says that `count` statements wait for a lock."""
    deadline = time.time() + seconds
    while time.time() < deadline:
        if waiting() >= count:
            return True
        time.sleep(0.1)
    wrong.append(f"{what}: the server never showed {count} waiting, so nothing was tested")
    return False


class Held:
    """A second connection that holds what its statements lock, until it is released."""

    def __init__(self, *statements):
        self.client = subprocess.Popen(["docker", "exec", "-i", CONTAINER] + CLIENT, stdin=subprocess.PIPE,
                                       stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.table = any(statement.lower().startswith("lock tables") for statement in statements)
        if not self.table:
            self.say("begin" if SERVER == "postgres" else "start transaction")
        for statement in statements:
            self.say(statement)
        # The connection answers when it has run them: it holds what it asked for.
        self.say("select 'held'")
        answer = ""
        while "held" not in answer:
            line = self.client.stdout.readline()
            if not line:
                raise RuntimeError("the second connection ended: " + self.client.stderr.read()[:300])
            answer = line

    def say(self, statement):
        self.client.stdin.write(statement + ";\n")
        self.client.stdin.flush()

    def release(self, keep=True):
        """Ends the connection's transaction: what it wrote is kept, or, with `keep` false, undone."""
        try:
            self.say("unlock tables" if self.table else ("commit" if keep else "rollback"))
            self.client.stdin.close()
        except OSError:
            pass  # the server ended this connection's statement, and its client has gone
        self.client.wait(timeout=30)

    def asks(self, statement, mark):
        """Sends a statement that may have to wait, and answers at once. `answered` says later
        whether it was answered: the connection then says `mark`."""
        self.marks = getattr(self, "marks", [])
        if not hasattr(self, "reader"):
            def read():
                for line in self.client.stdout:
                    self.marks.append(line.strip())
            self.reader = threading.Thread(target=read, daemon=True)
            self.reader.start()
        self.say(statement)
        self.say(f"select '{mark}'")

    def answered(self, mark, seconds=30):
        """Whether the statement sent with `mark` was answered: `True`. `False` when the server
        ended it, which ends this connection's client; `None` when neither happened in time."""
        deadline = time.time() + seconds
        while time.time() < deadline:
            if mark in self.marks:
                return True
            if self.client.poll() is not None:
                return mark in self.marks
            time.sleep(0.05)
        return None


def hold_row(table, key):
    return Held(f"select id from {table} where id = {int(key)} for update")


def hold_writes_to(table):
    """Holds every write to a table back, and lets what reads other tables go on."""
    if SERVER == "postgres":
        return Held(f"lock table {table} in share row exclusive mode")
    return Held(f"lock tables {table} write")


class Answer:
    def __init__(self, status, headers, body):
        self.status = status
        self.location = headers.get("Location", "") or headers.get("X-Inertia-Location", "")
        self.headers = headers
        self.body = body

    def json(self):
        return json.loads(self.body.decode("utf-8", "replace"))


def client():
    class NoRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, *args, **kwargs):
            return None

    jar = http.cookiejar.CookieJar()
    session = urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPCookieProcessor(jar),
                                          NoRedirect)
    session.jar = jar
    return session


def send(session, request, timeout=120):
    request.add_header("Sec-Fetch-Site", "same-origin")
    request.add_header("Origin", BASE)
    request.add_header("Connection", "close")
    try:
        answer = session.open(request, timeout=timeout)
        return Answer(answer.status, answer.headers, answer.read())
    except urllib.error.HTTPError as error:
        return Answer(error.code, error.headers, error.read())


VERSION = []


def version():
    """The version of the admin's page, which a visit of one of its pages has to name. Read once."""
    if not VERSION:
        page = call(client(), "GET", "/admin/login").body.decode()
        start = page.index('"version":"') + len('"version":"')
        VERSION.append(page[start:page.index('"', start)].replace("\\/", "/"))
    return VERSION[0]


def call(session, method, path, form=None, inertia=False, timeout=120, come_from=None):
    """With `inertia` the request is a visit inside the open page, which says where it comes from
    as a browser does: from the very page it asks for, as a list's search and the redirect after
    a save do, or from the page at `come_from`."""
    data = urllib.parse.urlencode(form, doseq=True).encode() if form is not None else None
    request = urllib.request.Request(BASE + path, data=data, method=method)
    if inertia:
        request.add_header("X-Inertia", "true")
        request.add_header("X-Inertia-Version", version())
        request.add_header("Referer", BASE + (come_from or path))
    return send(session, request, timeout=timeout)


def multipart(name, content):
    boundary = uuid.uuid4().hex
    body = (f'--{boundary}\r\nContent-Disposition: form-data; name="file"; filename="{name}"\r\n'
            f"Content-Type: application/octet-stream\r\n\r\n").encode() + content + f"\r\n--{boundary}--\r\n".encode()
    return body, f"multipart/form-data; boundary={boundary}"


def upload(session, name, content, timeout=120):
    body, kind = multipart(name, content)
    request = urllib.request.Request(BASE + "/admin/media/upload", data=body, method="POST")
    request.add_header("Content-Type", kind)
    request.add_header("Accept", "application/json")
    return send(session, request, timeout=timeout)


def sent_and_hung_up(session, name, content):
    """Sends an upload whole and answers with its connection, still open: the sender has not
    read an answer, and hangs up when the connection is closed."""
    body, kind = multipart(name, content)
    cookies = "; ".join(f"{cookie.name}={cookie.value}" for cookie in session.jar)
    head = (f"POST /admin/media/upload HTTP/1.1\r\nHost: 127.0.0.1:8963\r\nContent-Type: {kind}\r\n"
            f"Content-Length: {len(body)}\r\nAccept: application/json\r\nOrigin: {BASE}\r\n"
            f"Sec-Fetch-Site: same-origin\r\nCookie: {cookies}\r\n\r\n").encode()
    connection = socket.create_connection(("127.0.0.1", 8963), timeout=30)
    connection.sendall(head + body)
    return connection


def sent_and_hung_up_with(session, method, path, form):
    """Sends a form whole and answers with its connection, still open: the sender has not read
    an answer, and hangs up when the connection is closed."""
    body = urllib.parse.urlencode(form, doseq=True).encode()
    cookies = "; ".join(f"{cookie.name}={cookie.value}" for cookie in session.jar)
    head = (f"{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:8963\r\nContent-Type: application/x-www-form-urlencoded\r\n"
            f"Content-Length: {len(body)}\r\nOrigin: {BASE}\r\nSec-Fetch-Site: same-origin\r\n"
            f"Cookie: {cookies}\r\n\r\n").encode()
    connection = socket.create_connection(("127.0.0.1", 8963), timeout=30)
    connection.sendall(head + body)
    return connection


def sign_in(email, password=None):
    session = client()
    call(session, "GET", "/admin/login")
    answer = call(session, "POST", "/admin/login", {"email": email, "password": password or PASSWORD})
    if answer.status not in (302, 303) or not answer.location.endswith("/admin"):
        raise RuntimeError(f"{email} was not signed in: {answer.status} to {answer.location!r}")
    return session


def png(width, height):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    row = b"\x00" + b"\x30\x60\x90" * width
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(row * height)) + chunk(b"IEND", b""))


PDF = b"%PDF-1.4\n%%EOF\n"


def saved_by_the_form(admin, path, change):
    """Saves one of the admin's own forms as its screen does: what the form shows, with `change`
    put in, after the password is typed again where the screen asks for it."""
    def typed_again():
        call(admin, "POST", "/admin/confirm", {"password": PASSWORD})

    shown = call(admin, "GET", path, inertia=True)
    if shown.status != 200:
        typed_again()
        shown = call(admin, "GET", path, inertia=True)
    props = shown.json()["props"]
    values = dict(props["values"])
    values.update(change)
    form = [(f"values[{key}]", value) for key, value in values.items() if value is not None]
    if props.get("seen"):
        form.append(("seen", props["seen"]))
    answer = call(admin, "PUT", path, form)
    if answer.status in (302, 303) and "confirm" in answer.location:
        typed_again()
        answer = call(admin, "PUT", path, form)
    if answer.status not in (302, 303):
        raise RuntimeError(f"the form at {path} was not saved: {answer.status}")


def user(email):
    return int(sql(f"select id from accounts where email = '{email}'"))


def role_of(email, admin, role):
    saved_by_the_form(admin, f"/admin/users/{user(email)}/edit", {"role": role, "password": ""})


def password_of(email, admin, password):
    # The Users screen takes a password as the text a person typed, written as JSON.
    saved_by_the_form(admin, f"/admin/users/{user(email)}/edit", {"password": json.dumps(password)})


def may(role, admin, capability, holds_it):
    key = int(sql(f"select id from roles where name = '{role}'"))
    saved_by_the_form(admin, f"/admin/roles/{key}/edit", {"can_" + capability: "1" if holds_it else ""})


def signed_out(session):
    """Signs the person out, as their own click does: the session they came in on is ended."""
    answer = call(session, "POST", "/admin/logout")
    if answer.status not in (302, 303, 409):
        raise RuntimeError(f"signing out was answered {answer.status}")


def sessions_ended(email):
    """Ends every session of a person's, as whoever runs the site does it in the database."""
    sql(f"delete from sessions where user_id = '{user(email)}'")
    left = sql(f"select count(*) from sessions where user_id = '{user(email)}'")
    if left != "0":
        raise RuntimeError(f"{left} sessions of {email} are still stored")


def changes_of(email, role, admin):
    """What can become of a person while a change of theirs waits: each as what is done, how it
    is undone, and what it is called. `session` is the session the waiting change came in on."""
    return [
        (lambda session: role_of(email, admin, "subscriber"), lambda: role_of(email, admin, role),
         "their role was taken away"),
        (lambda session: password_of(email, admin, PASSWORD + "-new"), lambda: password_of(email, admin, PASSWORD),
         "their password was changed"),
        (lambda session: may(role, admin, "access_admin", False), lambda: may(role, admin, "access_admin", True),
         "their role lost the right to enter the admin"),
        (lambda session: signed_out(session), lambda: None, "they signed out"),
        (lambda session: sessions_ended(email), lambda: None, "every session of theirs was ended"),
    ]


def owner_of(key):
    """The key an item's media is owned under in Spatie's table: a number made for its upload,
    which the item keeps."""
    return int(sql(f"select owner from media_items where id = {int(key)}"))


def item(key):
    """An item's title, or None when it is gone."""
    said = sql(f"select title from media_items where id = {int(key)}")
    return said if said else None


def uploaded(session, name, content=PDF):
    answer = upload(session, name, content)
    if answer.status != 201:
        raise RuntimeError(f"{name} was not taken: {answer.status}")
    return int(answer.json()["row"]["id"])


def behind_a_held_row(key, request):
    """Sends `request` while the row of the item `key` is held, and hands back what is needed to
    go on once the server says the request waits: the hold, and the thread whose answer comes."""
    held = hold_row("media_items", key)
    answered = {}
    thread = threading.Thread(target=lambda: answered.update(answer=request()), daemon=True)
    before = waiting()
    thread.start()
    waits = until_waiting(before + 1, "a request behind a held row")
    return held, thread, answered, waits


def let_go(held, thread, answered):
    held.release()
    thread.join(timeout=120)
    return answered.get("answer")


def a_save_and_a_delete_that_waited_are_refused_once_the_person_changed(admin):
    """The file's row is held; a save, then a delete, waits for it; the person is changed
    meanwhile; the row is let go. Each must be refused, with the file as it was."""
    author = "author@example.test"
    for change, undo, what in changes_of(author, "author", admin):
        for action in ["save", "delete"]:
            scenario = f"{action}, while {what}"
            arts = sign_in(author)
            key = uploaded(arts, f"Waits {uuid.uuid4().hex[:6]}.pdf")
            title = item(key)
            if action == "save":
                request = lambda: call(arts, "PUT", f"/admin/media/{key}/edit", [("values[title]", "Changed meanwhile")])
            else:
                request = lambda: call(arts, "POST", "/admin/media/bulk", [("action", "delete"), ("ids[]", key)])
            held, thread, answered, waits = behind_a_held_row(key, request)
            try:
                if waits:
                    change(arts)
            finally:
                answer = let_go(held, thread, answered)
                undo()
            holds(scenario, "the request was answered", answer is not None)
            if answer is None:
                continue
            check(scenario, "the answer", answer.status, 403)
            check(scenario, "the file afterwards", item(key), title)


def an_editor_who_lost_a_right_over_others_files_is_refused(admin):
    author, editor = "author@example.test", "editor@example.test"
    for action, capability in [("save", "edit_others_media"), ("delete", "delete_others_media")]:
        scenario = f"an editor's {action} of an author's file, while editors lost {capability}"
        key = uploaded(sign_in(author), f"Others {uuid.uuid4().hex[:6]}.pdf")
        title = item(key)
        eves = sign_in(editor)
        if action == "save":
            request = lambda: call(eves, "PUT", f"/admin/media/{key}/edit", [("values[title]", "Changed meanwhile")])
        else:
            request = lambda: call(eves, "POST", "/admin/media/bulk", [("action", "delete"), ("ids[]", key)])
        held, thread, answered, waits = behind_a_held_row(key, request)
        try:
            if waits:
                may("editor", admin, capability, False)
        finally:
            answer = let_go(held, thread, answered)
            may("editor", admin, capability, True)
        holds(scenario, "the request was answered", answer is not None)
        if answer is None:
            continue
        check(scenario, "the answer", answer.status, 403)
        check(scenario, "the file afterwards", item(key), title)


def a_save_and_a_delete_that_only_waited_go_through():
    """The controls: the same wait, and nothing changed meanwhile."""
    arts = sign_in("author@example.test")
    key = uploaded(arts, "Control save.pdf")
    held, thread, answered, waits = behind_a_held_row(
        key, lambda: call(arts, "PUT", f"/admin/media/{key}/edit", [("values[title]", "Saved after the wait")]))
    answer = let_go(held, thread, answered)
    holds("control, save", "it waited and was answered", waits and answer is not None)
    if answer is not None:
        holds("control, save", "it went through", answer.status in (302, 303), str(answer.status))
    check("control, save", "the title afterwards", item(key), "Saved after the wait")
    held, thread, answered, waits = behind_a_held_row(
        key, lambda: call(arts, "POST", "/admin/media/bulk", [("action", "delete"), ("ids[]", key)]))
    answer = let_go(held, thread, answered)
    holds("control, delete", "it waited and was answered", waits and answer is not None)
    if answer is not None:
        holds("control, delete", "it went through", answer.status in (302, 303), str(answer.status))
    check("control, delete", "the file afterwards", item(key), None)


def uploads_that_wait_for_their_turn(admin):
    """A copy looks at four uploads at a time. Four people's uploads, one each, are held where
    they write their rows, so a fifth, an editor's, waits for its turn after it was let in. The
    editor is changed meanwhile, and the fifth must be refused when its turn comes.

    Four people, one upload each, so that which upload holds which turn depends on nobody's
    second upload. The site has four people who may upload besides its manager, so the
    contributor and the subscriber are authors for as long as this runs.

    The fifth waits inside the site, not at the server: the server is asked that the four wait,
    and the fifth is then given two seconds to arrive, which is the one wait here that no
    server can be asked about."""
    editor = "editor@example.test"
    lent = [("contributor@example.test", "contributor"), ("subscriber@example.test", "subscriber")]
    for email, _ in lent:
        role_of(email, admin, "author")
    try:
        for change, undo, what in [(None, None, "nothing changed (the control)")] + changes_of(editor, "editor", admin):
            scenario = f"an upload, while {what}"
            mark = uuid.uuid4().hex[:6]
            eves = sign_in(editor)
            holders = [sign_in(email) for email in ["author@example.test", "author2@example.test"] + [email for email, _ in lent]]
            files_before = files_in_the_store()
            held = hold_writes_to("media_items")
            before = waiting()
            answers = {}
            four = [threading.Thread(target=lambda n=number: answers.update(
                        {n: upload(holders[n], f"Turn {mark} {n}.pdf", PDF)}), daemon=True) for number in range(4)]
            for thread in four:
                thread.start()
            waits = until_waiting(before + 4, "four uploads that hold every turn")
            fifth = threading.Thread(target=lambda: answers.update(fifth=upload(eves, f"Fifth {mark}.pdf", PDF)), daemon=True)
            fifth.start()
            time.sleep(2)
            # The fifth holds nothing at the server while it waits for its turn.
            check(scenario, "what waits at the server while the fifth waits for its turn", waiting() - before, 4)
            try:
                if waits and change:
                    change(eves)
            finally:
                held.release()
                for thread in four + [fifth]:
                    thread.join(timeout=120)
                if undo:
                    undo()
            check(scenario, "the four that held the turns", sorted(answers[n].status for n in range(4) if n in answers), [201] * 4)
            answer = answers.get("fifth")
            holds(scenario, "the fifth was answered", answer is not None)
            if answer is None:
                continue
            stored = sql(f"select count(*) from media_items where title = 'Fifth {mark}'")
            # An upload asks who is sending when its file is written: a refused one has written
            # a file by then, and removes it.
            if change:
                check(scenario, "the fifth's answer", answer.status, 403)
                check(scenario, "items the fifth left", stored, "0")
                check(scenario, "files the five left in the store", files_in_the_store() - files_before, 4)
            else:
                check(scenario, "the fifth's answer", answer.status, 201)
                check(scenario, "items the fifth left", stored, "1")
                check(scenario, "files the five left in the store", files_in_the_store() - files_before, 5)
    finally:
        for email, role in lent:
            role_of(email, admin, role)


def an_upload_whose_sender_hung_up_keeps_its_place_until_it_is_done():
    """A person has two places among the uploads on their way. An upload is run to its end
    whatever becomes of its sender, so it holds its file after the sender has hung up: its
    place goes with it. Here writes to the library's table are held, an author's upload arrives
    whole and waits there, and its sender hangs up. The author's next upload takes their
    second place, and a third finds none. When the first has ended, both places are back."""
    scenario = "an upload whose sender hung up"
    author = "author@example.test"
    arts = sign_in(author)
    mark = uuid.uuid4().hex[:6]
    held = hold_writes_to("media_items")
    before = waiting()
    answers = {}
    second = None
    try:
        gone = sent_and_hung_up(arts, f"Hung up {mark}.pdf", PDF)
        waits = until_waiting(before + 1, "an upload that waits to write its row")
        gone.close()
        # The site learns that the sender is gone when it next looks at the connection.
        time.sleep(2)
        second = threading.Thread(target=lambda: answers.update(second=upload(arts, f"Second {mark}.pdf", PDF)), daemon=True)
        second.start()
        waits = until_waiting(before + 2, "the same person's second upload, behind the first") and waits
        if waits:
            try:
                answers["third"] = upload(arts, f"Third {mark}.pdf", PDF, timeout=10)
            except OSError as error:
                answers["third"] = type(error).__name__
    finally:
        held.release()
        if second:
            second.join(timeout=120)
    third = answers.get("third")
    check(scenario, "the third upload, while the first still holds its file",
          third.status if hasattr(third, "status") else third, 429)
    if hasattr(third, "status") and third.status == 429:
        check(scenario, "when the third is told to come back", third.headers.get("Retry-After"), "1")
    holds(scenario, "the second upload was taken", "second" in answers and answers["second"].status == 201,
          str(answers.get("second") and answers["second"].status))
    # The first was read whole, so it is stored, though nobody waited for its answer.
    deadline = time.time() + 30
    while time.time() < deadline and sql(f"select count(*) from media_items where title = 'Hung up {mark}'") != "1":
        time.sleep(0.2)
    check(scenario, "the upload whose sender hung up", sql(f"select count(*) from media_items where title = 'Hung up {mark}'"), "1")
    check(scenario, "what the third left", sql(f"select count(*) from media_items where title = 'Third {mark}'"), "0")
    # Both places are back: two more uploads of theirs wait together, and both are taken.
    held = hold_writes_to("media_items")
    before = waiting()
    after = {}
    two = [threading.Thread(target=lambda n=number: after.update({n: upload(arts, f"After {mark} {n}.pdf", PDF)}), daemon=True)
           for number in range(2)]
    try:
        time.sleep(1)
        for thread in two:
            thread.start()
        until_waiting(before + 2, "two uploads of the same person, once the places are back")
    finally:
        held.release()
        for thread in two:
            thread.join(timeout=120)
    check(scenario, "two uploads afterwards", sorted(answer.status for answer in after.values()), [201, 201])


# How each server is asked how many deadlocks it has ended since it started.
DEADLOCKS = {
    "postgres": f"select deadlocks from pg_stat_database where datname = '{DATABASE}'",
    "mysql": "select count from information_schema.innodb_metrics where name = 'lock_deadlocks'",
    "mariadb": "select variable_value from information_schema.global_status where variable_name = 'INNODB_DEADLOCKS'",
}.get(SERVER)


def changes_at_once_are_each_answered(admin):
    """Changes of the same files, all at once and against each other, while a manager saves
    their author on the Users screen: the author's two uploads and two saves of one file, and
    an editor's two deletions that name the same file, the newest file and files that aren't
    there. Two changes a person: a copy lets one person have two on their way and refuses a
    third at the door, which `one_persons_changes_at_once_leave_everyone_else_answered` asks.
    Each change holds the rows of
    the files it changes and Spatie's rows for them, in that order, and nobody's own row: the
    changes wait for each other and are each answered, none with an error. The servers end no
    deadlock here since no change holds the person's row; the count is printed, and a deadlock
    that is made on purpose is in `a_change_the_server_ends_to_break_a_deadlock_is_run_again`."""
    scenario = "changes at once"
    author = "author@example.test"
    arts = [sign_in(author) for _ in range(4)]
    eves = [sign_in("editor@example.test") for _ in range(2)]
    person = user(author)
    ended_before = int(sql(DEADLOCKS) or 0)
    statuses = {"upload": {}, "save": {}, "delete": {}, "manager": {}}
    unanswered = []
    newest = [uploaded(arts[0], f"At once first {n}.pdf") for n in range(3)]
    for turn in range(12):
        kept, both, newer = newest
        go = threading.Barrier(7)

        def run(kind, request):
            try:
                go.wait(timeout=30)
                answer = request()
                statuses[kind][answer.status] = statuses[kind].get(answer.status, 0) + 1
                return answer
            except Exception as error:  # a reset connection or a time-out is no answer
                unanswered.append(f"{kind}: {type(error).__name__}")
                return None

        taken = []
        # Pictures, and on every other turn a file that is no picture: a picture's file is made
        # at the door and handed over once, and made again when its change is run again.
        first = ("a.pdf", PDF) if turn % 2 == 0 else ("a.png", png(60 + turn, 20))
        second = ("b.png", png(40 + turn, 30))
        pictures = {}

        def one(kind, request, sent=None):
            answer = run(kind, request)
            if kind == "upload" and answer is not None and answer.status == 201:
                key = int(answer.json()["row"]["id"])
                taken.append(key)
                if sent is not None and sent[0].endswith(".png"):
                    pictures[key] = sent[1]

        requests = [
            ("upload", lambda: upload(arts[0], f"At once {turn} {first[0]}", first[1]), first),
            ("upload", lambda: upload(arts[1], f"At once {turn} {second[0]}", second[1]), second),
            ("save", lambda: call(arts[2], "PUT", f"/admin/media/{kept}/edit", [("values[title]", f"Saved {turn} a")])),
            ("save", lambda: call(arts[3], "PUT", f"/admin/media/{kept}/edit", [("values[title]", f"Saved {turn} b")])),
            ("delete", lambda: call(eves[0], "POST", "/admin/media/bulk",
                                    [("action", "delete"), ("ids[]", both), ("ids[]", newer), ("ids[]", 900000000 + turn)])),
            ("delete", lambda: call(eves[1], "POST", "/admin/media/bulk",
                                    [("action", "delete"), ("ids[]", both), ("ids[]", 800000000 + turn)])),
        ]
        threads = [threading.Thread(target=one, args=request, daemon=True) for request in requests]

        def manager():
            try:
                go.wait(timeout=30)
                saved_by_the_form(admin, f"/admin/users/{person}/edit", {"name": f"Art Author {turn}", "password": ""})
                statuses["manager"][302] = statuses["manager"].get(302, 0) + 1
            except Exception as error:
                unanswered.append(f"manager: {type(error).__name__}: {str(error)[:80]}")

        threads.append(threading.Thread(target=manager, daemon=True))
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join(timeout=120)
        holds(scenario, f"turn {turn}: both uploads were taken", len(taken) == 2, str(statuses["upload"]))
        for key, sent in pictures.items():
            media = sql(f"select id from media where owner_kind = 'media_item' and owner_id = '{owner_of(key)}'")
            stored = files_of(media) if media else []
            check(scenario, f"turn {turn}: the files of a picture that was taken", len(stored), 1)
            if len(stored) == 1:
                with open(os.path.join(FOLDER, "storage", "app", "public", media, stored[0]), "rb") as file:
                    holds(scenario, f"turn {turn}: the picture is stored as it was sent, whole", file.read() == sent)
        check(scenario, f"turn {turn}: the files both deletions named", (item(both), item(newer)), (None, None))
        holds(scenario, f"turn {turn}: the file that was saved twice has one of the two titles",
              item(kept) in (f"Saved {turn} a", f"Saved {turn} b"), str(item(kept)))
        if len(taken) != 2:
            break
        newest = [kept] + taken
    check(scenario, "requests that got no answer", unanswered, [])
    check(scenario, "what the uploads were answered", statuses["upload"], {201: 24})
    holds(scenario, "every save and every deletion went through",
          set(statuses["save"]) | set(statuses["delete"]) <= {302, 303}
          and sum(statuses["save"].values()) == 24 and sum(statuses["delete"].values()) == 24,
          f"saves {statuses['save']}, deletions {statuses['delete']}")
    check(scenario, "the manager's saves of the person", statuses["manager"], {302: 12})
    # An item and its file's record are written and deleted together, whatever was run again.
    as_text = "cast(owner as text)" if SERVER == "postgres" else "cast(owner as char(20))"
    check(scenario, "items without a record of their file, and records without an item",
          (sql(f"select count(*) from media_items where {as_text} not in (select owner_id from media "
               "where owner_kind = 'media_item')"),
           sql("select count(*) from media where owner_kind = 'media_item' and owner_id not in "
               f"(select {as_text} from media_items)")), ("0", "0"))
    saved_by_the_form(admin, f"/admin/users/{person}/edit", {"name": "Art Author", "password": ""})
    print(f"Changes at once on {SERVER}: the server ended {int(sql(DEADLOCKS) or 0) - ended_before} deadlocks among "
          f"them, and every change was answered.")


def worker(*arguments):
    """Runs the site's queue worker as a program of its own, as a deployment does."""
    environment = {"PATH": os.environ.get("PATH", ""), "HOME": os.environ.get("HOME", "")}
    return subprocess.Popen([SITE, "queue:work", "--sleep=0"] + list(arguments), cwd=FOLDER, env=environment,
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def files_of(media):
    """The files the store holds in a media's own folder."""
    folder = os.path.join(FOLDER, "storage", "app", "public", str(int(media)))
    found = []
    for root, _, names in os.walk(folder):
        found += [os.path.relpath(os.path.join(root, name), folder) for name in names]
    return sorted(found)


ANOTHER_CHANGE = "two other changes of yours are still on their way"


def refused_at_the_door(session):
    """Whether the change this session sent last was refused because two of the person's own
    were on their way: said by the form it is sent back to, or by the notice of an action."""
    props = call(session, "GET", "/admin", inertia=True).json()["props"]
    return ANOTHER_CHANGE in json.dumps(props.get("errors")) + json.dumps(props.get("admin", {}).get("notice"))


def one_persons_changes_at_once_leave_everyone_else_answered():
    """A change that waits for a row another change holds waits with one of the site's ten
    connections of the database. One person's deletion of two hundred files (the most a request
    names) with saves of those files beside it once took them all, and everyone else's request
    waited for a connection until the deletion had ended. So a copy lets one person have two
    changes on their way, counted at the door of every change, and answers a third at once, with
    words of its own and with nothing asked of the database.

    An author deletes two hundred files of their own in one request. Once the deletion holds
    their rows, twelve saves of those files arrive from the same author at once. Asked: at most
    one of them waits for a row at any moment, so the author has no more than two connections
    out; ten or more of the twelve are told that two changes of theirs are on their way; an
    editor's page, a stranger's sign-in page, another author's save and another author's upload
    are answered meanwhile; the deletion deletes the two hundred; nothing waits afterwards, and
    the removals the deletion queued are worked off."""
    scenario = "one person's changes at once"
    author = "author@example.test"
    arts = [sign_in(author) for _ in range(13)]
    other, editor = sign_in("author2@example.test"), sign_in("editor@example.test")
    mark = uuid.uuid4().hex[:6]
    theirs = uploaded(other, f"Beside {mark}.pdf")
    many = [uploaded(arts[number % 6], f"Many {mark} {number}.pdf") for number in range(200)]

    def timed(request):
        started = time.time()
        try:
            status = request().status
        except OSError as error:
            status = type(error).__name__
        return status, round(time.time() - started, 2)

    neighbours = {
        "an editor's library page": (lambda: call(editor, "GET", "/admin/media", inertia=True, timeout=90), (200,)),
        "a stranger's sign-in page": (lambda: call(client(), "GET", "/admin/login", timeout=90), (200,)),
        "another author's save": (lambda: call(other, "PUT", f"/admin/media/{theirs}/edit",
                                               [("values[title]", f"Beside {mark} {uuid.uuid4().hex[:4]}")], timeout=90),
                                  (302, 303)),
        "another author's upload": (lambda: upload(other, f"Beside {uuid.uuid4().hex[:6]}.png", png(50, 50), timeout=90),
                                    (201,)),
    }
    alone = {what: timed(request) for what, (request, _) in neighbours.items()}
    before, ended_before = waiting(), int(sql(DEADLOCKS) or 0)
    answers, beside, most = {}, {}, [0]
    over = threading.Event()

    def watch():
        while not over.is_set():
            most[0] = max(most[0], waiting() - before)

    # The deletion is kept on its way for as long as the test needs: Spatie's row of one of its
    # files is held here, and the deletion, which holds its two hundred files' rows by then,
    # waits for it. The server is asked that it waits.
    blocker = hold_row("media", media_of(many[-1]))
    deleting = threading.Thread(target=lambda: answers.update(deletion=timed(lambda: call(
        arts[0], "POST", "/admin/media/bulk", [("action", "delete")] + [("ids[]", key) for key in many], timeout=180))),
        daemon=True)
    deleting.start()
    on_its_way = until_waiting(before + 1, "a deletion of two hundred files that is on its way")
    watching = threading.Thread(target=watch, daemon=True)
    watching.start()

    def save(number):
        answers[number] = timed(lambda: call(arts[1 + number], "PUT", f"/admin/media/{many[number]}/edit",
                                             [("values[title]", f"Going {mark} {number}")], timeout=180))
        answers[f"refused {number}"] = refused_at_the_door(arts[1 + number])

    saving = [threading.Thread(target=save, args=(number,), daemon=True) for number in range(12)]
    asking = [threading.Thread(target=lambda what=what, request=request: beside.update({what: timed(request)}), daemon=True)
              for what, (request, _) in neighbours.items()]
    for thread in saving + asking:
        thread.start()
    # Everyone else is answered while the deletion is still on its way, and so are the saves
    # that were refused. Twenty seconds for it, on a machine that may be busy.
    deadline = time.time() + 20
    while time.time() < deadline and (len(beside) < len(neighbours)
                                      or sum(1 for number in range(12) if f"refused {number}" in answers) < 10):
        time.sleep(0.05)
    meanwhile = {what: beside.get(what) for what in neighbours}
    refused_meanwhile = sum(1 for number in range(12) if answers.get(f"refused {number}"))
    still_on_its_way = "deletion" not in answers
    # Asked of the server while nothing moves: the deletion waits for the row held here, and
    # whichever of the person's saves was let in waits for a row of the deletion's.
    most[0] = max(most[0], waiting() - before)
    blocker.release()
    for thread in saving + asking + [deleting]:
        thread.join(timeout=300)
    over.set()
    watching.join(timeout=60)
    holds(scenario, "the deletion was on its way while the others were sent, so something was tested",
          on_its_way and still_on_its_way)
    deletion = answers.get("deletion", (None, 0))
    holds(scenario, "the deletion went through", deletion[0] in (302, 303), str(deletion))
    check(scenario, "what is left of the two hundred files",
          sql(f"select count(*) from media_items where title like 'Many {mark} %' or title like 'Going {mark} %'"), "0")
    refused = sum(1 for number in range(12) if answers.get(f"refused {number}"))
    holds(scenario, "ten or more of the twelve saves were told at once that two changes of theirs are on their way",
          refused_meanwhile >= 10, f"{refused_meanwhile} of 12 while the deletion was on its way, {refused} in all")
    holds(scenario, "each of the twelve was answered, none with an error",
          all(answers.get(number, (None, 0))[0] in (302, 303, 404) for number in range(12)),
          str(sorted({str(answers.get(number, (None, 0))[0]) for number in range(12)})))
    # The deletion, which waits for the row held here, and at most one save that waits for a
    # row of the deletion's: the person has no more than two connections out.
    holds(scenario, "the person had no more than two changes on their way, each with one connection", most[0] <= 2,
          f"{most[0]} statements waited at once")
    for what, (_, wanted) in neighbours.items():
        answered = meanwhile.get(what)
        holds(scenario, f"{what} is answered while the deletion is on its way", answered is not None,
              "it waited until the deletion had ended")
        status, took = beside.get(what, (None, 0))
        holds(scenario, f"{what}, beside them, is answered as ever", status in wanted, str(status))
        holds(scenario, f"{what} takes no more than three seconds over its time alone", took < alone[what][1] + 3,
              f"{took} s, and {alone[what][1]} s alone")
    deadline = time.time() + 10
    while waiting() - before > 0 and time.time() < deadline:
        time.sleep(0.2)
    check(scenario, "what waits at the server afterwards", waiting() - before, 0)

    # A turn is given back however its change ended: done, refused at the door, refused behind
    # the rows, or with its sender gone. The same person's next two changes are let in at once
    # (they wait for a row this test holds), and a third is refused; another person's change
    # beside them is not counted with theirs.
    for round_of, what in enumerate(["after the flood", "after two that were refused behind their rows",
                                     "after two whose sender hung up"]):
        first, second = uploaded(arts[0], f"Turns {mark} {round_of} a.pdf"), uploaded(arts[0], f"Turns {mark} {round_of} b.pdf")
        held = [hold_row("media_items", first), hold_row("media_items", second)]
        base = waiting()
        waited = {}
        connections = []
        if round_of == 2:
            # Sent whole, and the sender gone before any answer: the changes run to their end.
            for key in (first, second):
                connections.append(sent_and_hung_up_with(arts[0], "PUT", f"/admin/media/{key}/edit",
                                                         [("values[title]", f"Hung up {mark}")]))
        else:
            for number, key in enumerate((first, second)):
                threading.Thread(target=lambda n=number, k=key: waited.update({n: call(
                    arts[1 + n], "PUT", f"/admin/media/{k}/edit", [("values[title]", f"Waited {mark} {n}")])}),
                    daemon=True).start()
        both_wait = until_waiting(base + 2, f"two changes of one person that wait, {what}")
        for connection in connections:
            connection.close()
        third = call(arts[3], "PUT", f"/admin/media/{first}/edit", [("values[title]", "A third")])
        holds(scenario, f"{what}: two changes of the person are let in, and a third is refused at once",
              both_wait and third.status in (302, 303) and refused_at_the_door(arts[3]), str(third.status))
        theirs_too = timed(lambda: call(other, "PUT", f"/admin/media/{theirs}/edit",
                                        [("values[title]", f"Beside {mark} {round_of}")]))
        holds(scenario, f"{what}: another person's change beside them is saved, and waits for nothing",
              theirs_too[0] in (302, 303) and not refused_at_the_door(other) and theirs_too[1] < 5, str(theirs_too))
        check(scenario, f"{what}: what the third change left of the title", item(first), f"Turns {mark} {round_of} a")
        if round_of == 1:
            # Refused behind their rows: the person may no longer upload once the rows are let go.
            admin = sign_in("admin@example.test")
            role_of(author, admin, "subscriber")
        for hold in held:
            hold.release()
        deadline = time.time() + 30
        while (len(waited) < 2 and round_of != 2 or waiting() - base > 0) and time.time() < deadline:
            time.sleep(0.1)
        if round_of == 1:
            holds(scenario, "the two that waited were refused once the person had no right",
                  sorted(answer.status for answer in waited.values()) == [403, 403],
                  str([answer.status for answer in waited.values()]))
            role_of(author, admin, "author")
            arts = [sign_in(author) for _ in range(13)]
        if round_of == 2:
            # The two whose sender left ran to their end, and are done when their titles are saved.
            deadline = time.time() + 30
            while (item(first), item(second)) != (f"Hung up {mark}",) * 2 and time.time() < deadline:
                time.sleep(0.1)
            check(scenario, "the changes whose sender hung up", (item(first), item(second)), (f"Hung up {mark}",) * 2)
    after = uploaded(arts[0], f"Turns {mark} last.pdf")
    saved = call(arts[0], "PUT", f"/admin/media/{after}/edit", [("values[title]", f"Saved {mark} at last")])
    holds(scenario, "afterwards the person's change is let in as ever",
          saved.status in (302, 303) and not refused_at_the_door(arts[0]) and item(after) == f"Saved {mark} at last",
          str(item(after)))

    queued = sql("select count(*) from jobs")
    started = time.time()
    rest = worker("--queue=media,default,media-sizes", "--stop-when-empty")
    rest.wait(timeout=300)
    check(scenario, "work left, and work that failed", (sql("select count(*) from jobs"), sql("select count(*) from failed_jobs")),
          ("0", "0"))
    print(f"One person's changes at once on {SERVER}: the deletion of 200 files took {deletion[1]} s; {refused} of the "
          f"person's twelve saves beside it were refused at the door; at most {most[0]} statements waited for a row at "
          f"once; the server ended {int(sql(DEADLOCKS) or 0) - ended_before} deadlocks; meanwhile "
          + "; ".join(f"{what} {beside[what][1]} s ({alone[what][1]} s alone)" for what in neighbours)
          + f"; a worker then took {round(time.time() - started, 1)} s for the {queued} jobs it had queued.")


def many_peoples_changes_at_once_leave_everyone_else_answered(admin):
    """Two changes are on their way for one person, and the site has ten connections: five
    people whose files something of the application's holds, an import say, once took them all,
    and every page waited until it let them go. A change of a person's now goes in turn with
    all that packages change for people, which the admin counts, and has a few seconds that the
    database's server knows of too.

    Six people press Update twice each on a file of theirs whose row is held here. Asked: seven
    at the most wait at the server; a stranger's sign-in page, an administrator's screens and
    somebody's sign-out are answered meanwhile; the twelve are told to try again while the rows
    are held still, with nothing saved and nothing left waiting; and once they are let go the
    next change is saved."""
    scenario = "many people's changes at once"
    lent = [("contributor@example.test", "contributor"), ("subscriber@example.test", "subscriber")]
    for email, _ in lent:
        role_of(email, admin, "author")
    people = ["admin@example.test", "editor@example.test", "author@example.test", "author2@example.test"] + [
        email for email, _ in lent]
    mark = uuid.uuid4().hex[:6]
    sessions = {email: (sign_in(email), sign_in(email)) for email in people}
    files = {email: uploaded(sessions[email][0], f"Held {mark}.pdf") for email in people}
    leaving = sign_in("editor@example.test")
    before, answers, beside = waiting(), {}, {}

    def timed(kept, what, request):
        started = time.time()
        try:
            status = request().status
        except OSError as error:
            status = type(error).__name__
        kept[what] = (status, round(time.time() - started, 2))

    held = Held(*[f"select id from media_items where id = {key} for update" for key in sorted(files.values())])
    saving = [threading.Thread(target=timed, daemon=True, args=(answers, (email, number), lambda e=email, n=number: call(
        sessions[e][n], "PUT", f"/admin/media/{files[e]}/edit", [("values[title]", f"Pressed {mark}")], timeout=90)))
        for email in people for number in (0, 1)]
    for thread in saving:
        thread.start()
    on_their_way = until_waiting(before + 6, "saves of files that something holds")
    neighbours = {
        "a stranger's sign-in page": lambda: call(client(), "GET", "/admin/login", timeout=60),
        "an administrator's first page": lambda: call(admin, "GET", "/admin", inertia=True, timeout=60),
        "an administrator's list of users": lambda: call(admin, "GET", "/admin/users", inertia=True, timeout=60),
        "an editor's sign-out": lambda: call(leaving, "POST", "/admin/logout", timeout=60),
    }
    asking = [threading.Thread(target=timed, daemon=True, args=(beside, what, request))
              for what, request in neighbours.items()]
    for thread in asking:
        thread.start()
    for thread in asking:
        thread.join(timeout=3)
    in_time, most = dict(beside), waiting() - before
    holds(scenario, "the saves were on their way while the others asked, so something was tested",
          on_their_way and len(answers) < len(saving))
    for what in neighbours:
        status, took = in_time.get(what, (None, None))
        holds(scenario, f"{what} is answered while the saves wait", status in (200, 302, 303, 409), f"{status} in {took} s")
    holds(scenario, "seven of the saves at the most wait at the server", 0 < most <= 7, str(most))
    # None of them waits for longer than its request does, whoever holds the rows for however long.
    deadline = time.time() + 40
    for thread in saving:
        thread.join(timeout=max(0, deadline - time.time()))
    holds(scenario, "each of the twelve is answered while the rows are held",
          sorted({status for status, _ in answers.values()}) == [302] and len(answers) == len(saving),
          f"{len(answers)}: {sorted({str(status) for status, _ in answers.values()})}")
    told = [said_to(sessions[email][number]) for email in people for number in (0, 1)]
    holds(scenario, "and told that nothing was saved, and to try again",
          all("Nothing was saved" in said and "Try again in a moment" in said for said in told), str(set(told))[:300])
    # The server ends by itself what nobody waits for any more, a second or two later.
    deadline = time.time() + 4
    while waiting() - before > 0 and time.time() < deadline:
        time.sleep(0.2)
    check(scenario, "what waits at the server while the rows are held still", waiting() - before, 0)
    held.release()
    check(scenario, "the titles", {item(key) for key in files.values()}, {f"Held {mark}"})
    again = call(sessions["editor@example.test"][0], "PUT", f"/admin/media/{files['editor@example.test']}/edit",
                 [("values[title]", f"Again {mark}")])
    holds(scenario, "the next change is saved",
          again.status in (302, 303) and item(files["editor@example.test"]) == f"Again {mark}", str(again.status))
    for email, role in lent:
        role_of(email, admin, role)


def a_size_written_while_its_file_is_deleted_is_not_left_in_the_store():
    """Spatie's row of a picture is held. A worker makes a size of the picture and waits to write
    it down; then the picture is deleted, and the deletion waits too. Let go, the worker writes
    its size down first. The deletion must know of that size, or its file stays in the store with
    nothing that names it."""
    scenario = "a size and a deletion"
    arts = sign_in("author@example.test")
    key = uploaded(arts, f"Raced {uuid.uuid4().hex[:6]}.png", png(640, 480))
    media = int(sql(f"select id from media where owner_kind = 'media_item' and owner_id = '{owner_of(key)}'"))
    check(scenario, "the picture's files before", len(files_of(media)), 1)
    check(scenario, "sizes that wait", sql("select count(*) from jobs where queue = 'media-sizes'"), "2")
    held = hold_row("media", media)
    before = waiting()
    making = worker("--queue=media-sizes", "--max-jobs=1", "--stop-when-empty")
    deleting = None
    answered = {}
    try:
        if until_waiting(before + 1, "a worker that waits to write its size down", seconds=90):
            deleting = threading.Thread(target=lambda: answered.update(
                answer=call(arts, "POST", "/admin/media/bulk", [("action", "delete"), ("ids[]", key)])), daemon=True)
            deleting.start()
            until_waiting(before + 2, "a deletion that waits behind the worker")
    finally:
        held.release()
        making.wait(timeout=120)
        if deleting:
            deleting.join(timeout=120)
    answer = answered.get("answer")
    holds(scenario, "the deletion was answered", answer is not None)
    if answer is not None:
        holds(scenario, "the picture is deleted", answer.status in (302, 303), str(answer.status))
    check(scenario, "the picture afterwards", item(key), None)
    # Every job that is left: the other size, and the removal of the files.
    rest = worker("--queue=media,default,media-sizes", "--stop-when-empty")
    rest.wait(timeout=180)
    check(scenario, "work left in the queue", sql("select count(*) from jobs"), "0")
    check(scenario, "work that failed", sql("select count(*) from failed_jobs"), "0")
    check(scenario, "what the store still holds of the deleted picture", files_of(media), [])


def answered_in(seconds, request):
    """The answer to `request`, or the name of what went wrong when none came within `seconds`."""
    try:
        return request(seconds)
    except OSError as error:
        return type(error).__name__


def status_of(answer):
    return answer.status if hasattr(answer, "status") else answer


def media_of(key):
    """The key of the record Spatie's library keeps for the item `key`."""
    return int(sql(f"select id from media where owner_kind = 'media_item' and owner_id = '{owner_of(key)}'"))


def a_change_that_is_refused_holds_nothing():
    """An editor's file, and an author who may not touch it.

    Spatie's row of the file is held by a second connection. A deletion takes the item's row and
    then needs Spatie's: one that reached the item's row would wait there, holding it. The
    author's deletions of the file are sent, alone and with a file of the author's own beside it,
    and each is refused at once: it was refused before it held a row. The editor's own save of
    the file is answered while Spatie's row is still held. Then the item's own row is held, and
    the author's save of the file is refused without waiting for it."""
    scenario = "a refused change"
    eves, arts = sign_in("editor@example.test"), sign_in("author@example.test")
    mark = uuid.uuid4().hex[:6]
    key = uploaded(eves, f"Editors {mark}.pdf")
    own = uploaded(arts, f"Authors {mark}.pdf")
    title = item(key)
    held = hold_row("media", media_of(key))
    before = waiting()
    try:
        for what, ticked in [("the editor's file", [key]), ("their own file and the editor's", [own, key]),
                             ("the editor's file and one that isn't there", [key, 900000001])]:
            answer = answered_in(15, lambda seconds: call(
                arts, "POST", "/admin/media/bulk", [("action", "delete")] + [("ids[]", ticked_key) for ticked_key in ticked],
                timeout=seconds))
            check(scenario, f"an author's deletion of {what}, while a row it would need is held", status_of(answer), 403)
        check(scenario, "what waits at the server once the deletions were sent", waiting() - before, 0)
        saved = answered_in(15, lambda seconds: call(
            eves, "PUT", f"/admin/media/{key}/edit", [("values[title]", title), ("values[caption]", f"Saved meanwhile {mark}")],
            timeout=seconds))
        holds(scenario, "the editor's own save of the file is answered meanwhile", status_of(saved) in (302, 303),
              str(status_of(saved)))
    finally:
        held.release()
    check(scenario, "the editor's file and the author's own, afterwards", (item(key), item(own) is not None), (title, True))
    check(scenario, "the editor's caption", sql(f"select caption from media_items where id = {key}"), f"Saved meanwhile {mark}")
    held = hold_row("media_items", key)
    before = waiting()
    try:
        answer = answered_in(15, lambda seconds: call(
            arts, "PUT", f"/admin/media/{key}/edit", [("values[title]", "Mine now")], timeout=seconds))
        check(scenario, "an author's save of the editor's file, while its row is held", status_of(answer), 403)
        check(scenario, "what waits at the server once the save was sent", waiting() - before, 0)
    finally:
        held.release()
    check(scenario, "the editor's file after the author's save", item(key), title)


def notice_of(session):
    """What the last action of this session said, read from the page it sent the person to."""
    shown = call(session, "GET", "/admin/media?mode=list", inertia=True)
    said = shown.json()["props"]["admin"].get("notice") if shown.status == 200 else None
    return json.dumps(said) if said else ""


def two_deletions_of_one_file_delete_it_once():
    """A file, and two people who may delete it. Spatie's row of it is held. The first deletion
    removes the item's row and waits for Spatie's; the second has read the file as there, and
    waits for the item's row. Let go, the first deletes the file. The second finds its row gone:
    it has deleted nothing, says so, and nothing of its own is left half done."""
    scenario = "two deletions of one file"
    arts, eves = sign_in("author@example.test"), sign_in("editor@example.test")
    key = uploaded(arts, f"Twice {uuid.uuid4().hex[:6]}.pdf")
    held = hold_row("media", media_of(key))
    before = waiting()
    answers = {}
    first = threading.Thread(target=lambda: answers.update(first=call(
        arts, "POST", "/admin/media/bulk", [("action", "delete"), ("ids[]", key)])), daemon=True)
    second = threading.Thread(target=lambda: answers.update(second=call(
        eves, "POST", "/admin/media/bulk", [("action", "delete"), ("ids[]", key)])), daemon=True)
    try:
        first.start()
        if until_waiting(before + 1, "a deletion that waits for Spatie's row"):
            second.start()
            until_waiting(before + 2, "a second deletion that waits for the item's row")
    finally:
        held.release()
        first.join(timeout=120)
        if second.is_alive() or "second" in answers:
            second.join(timeout=120)
    holds(scenario, "both were answered",
          all(name in answers and answers[name].status in (302, 303) for name in ("first", "second")),
          str({name: answer.status for name, answer in answers.items()}))
    check(scenario, "the file afterwards", item(key), None)
    holds(scenario, "the first says it deleted the file", "permanently deleted" in notice_of(arts), notice_of(arts))
    holds(scenario, "the second says it deleted nothing", "No files were deleted" in notice_of(eves), notice_of(eves))
    rest = worker("--queue=media,default,media-sizes", "--stop-when-empty")
    rest.wait(timeout=180)
    check(scenario, "work that failed", sql("select count(*) from failed_jobs"), "0")


NAME_OF = {
    "postgres": "select data->>'name' from media where id = {}",
    "mysql": "select json_unquote(json_extract(data, '$.name')) from media where id = {}",
    "mariadb": "select json_unquote(json_extract(data, '$.name')) from media where id = {}",
}.get(SERVER)
SIZES_OF = {
    "postgres": "select count(*) from json_object_keys((select data->'generated_conversions' from media where id = {}))",
    "mysql": "select json_length(json_extract(data, '$.generated_conversions')) from media where id = {}",
    "mariadb": "select json_length(json_extract(data, '$.generated_conversions')) from media where id = {}",
}.get(SERVER)


def a_title_saved_while_a_size_is_written_down_is_saved():
    """Spatie's row of a picture is held. A worker makes a size of the picture and waits to write
    it down. A save of the picture's title is sent, and waits behind the worker. Let go, the
    worker writes its size down first, and the save then meets a row that is no longer as any
    earlier reading had it: it must have read the row behind its own hold, or Spatie's library
    refuses the record and the save with it."""
    scenario = "a title and a size"
    arts = sign_in("author@example.test")
    mark = uuid.uuid4().hex[:6]
    key = uploaded(arts, f"Sized {mark}.png", png(640, 480))
    media = media_of(key)
    held = hold_row("media", media)
    before = waiting()
    making = worker("--queue=media-sizes", "--max-jobs=1", "--stop-when-empty")
    saving = None
    answered = {}
    try:
        if until_waiting(before + 1, "a worker that waits to write its size down", seconds=90):
            saving = threading.Thread(target=lambda: answered.update(answer=call(
                arts, "PUT", f"/admin/media/{key}/edit", [("values[title]", f"Renamed {mark}")])), daemon=True)
            saving.start()
            until_waiting(before + 2, "a save that waits behind the worker")
    finally:
        held.release()
        making.wait(timeout=120)
        if saving:
            saving.join(timeout=120)
    answer = answered.get("answer")
    holds(scenario, "the save was answered", answer is not None)
    if answer is not None:
        holds(scenario, "the save went through", answer.status in (302, 303), str(answer.status))
    check(scenario, "the picture's title, and the name Spatie's library knows it by",
          (item(key), sql(NAME_OF.format(media))), (f"Renamed {mark}", f"Renamed {mark}"))
    rest = worker("--queue=media,default,media-sizes", "--stop-when-empty")
    rest.wait(timeout=180)
    check(scenario, "the sizes Spatie's record names once the worker is done", sql(SIZES_OF.format(media)), "2")
    check(scenario, "work that failed", sql("select count(*) from failed_jobs"), "0")


def titles_saved_while_sizes_are_made_are_each_saved():
    """Four new pictures, and a worker that makes their sizes while two sessions of an editor
    save each picture's title again and again: every save is answered as saved. Two, since a
    copy lets one person have two changes on their way at once."""
    scenario = "titles saved while sizes are made"
    arts = sign_in("author@example.test")
    eves = [sign_in("editor@example.test") for _ in range(2)]
    mark = uuid.uuid4().hex[:6]
    keys = [uploaded(arts, f"Storm {mark} {number}.png", png(900 + number, 700)) for number in range(4)]
    seen = {}
    stop = threading.Event()

    def saver(number):
        turn = 0
        while not stop.is_set():
            for key in keys:
                turn += 1
                try:
                    status = call(eves[number], "PUT", f"/admin/media/{key}/edit",
                                  [("values[title]", f"Storm {mark} {number}-{turn}")]).status
                except OSError as error:
                    status = type(error).__name__
                seen[status] = seen.get(status, 0) + 1
                if refused_at_the_door(eves[number]):
                    seen["refused at the door"] = seen.get("refused at the door", 0) + 1

    savers = [threading.Thread(target=saver, args=(number,), daemon=True) for number in range(2)]
    for thread in savers:
        thread.start()
    making = worker("--queue=media-sizes", "--stop-when-empty")
    making.wait(timeout=300)
    # A worker that was quick is no reason to have tried too little.
    deadline = time.time() + 60
    while sum(seen.values()) < 12 and time.time() < deadline:
        time.sleep(0.2)
    stop.set()
    for thread in savers:
        thread.join(timeout=120)
    holds(scenario, "every save was answered as saved", set(seen) <= {302, 303} and sum(seen.values()) >= 12, str(seen))
    check(scenario, "work that failed", sql("select count(*) from failed_jobs"), "0")
    print(f"Titles saved while sizes were made on {SERVER}: {sum(seen.values())} saves, answered {seen}.")


def heavier(held):
    """Makes the second connection's transaction the one a server keeps when it ends another to
    break a deadlock: MySQL and MariaDB end the one that has written least. What it writes here
    is undone when it is let go."""
    if SERVER != "postgres":
        held.say("insert into cache (`key`, `value`, `expiration`) values "
                 + ", ".join(f"('waits-{uuid.uuid4().hex}', 'x', now())" for _ in range(8)))


def a_change_the_server_ends_to_break_a_deadlock_is_run_again():
    """A deadlock, made on purpose: the changes of the library hold their rows in one order and
    meet none among themselves, so a second connection holds them in the other.

    A save of a picture's title holds the item's row and then waits for Spatie's row, which the
    second connection holds. The second connection then asks for the item's row. One of the two
    is ended by the server. When it is the save, the save must be run again and answered as
    saved; when the server ends the second connection instead, nothing was tested, and it is
    tried again.

    On MySQL and MariaDB an upload was ended the same way while the library wrote its item
    before the file. It writes its item last now, in a transaction of its own, so the same two
    holds end nothing: the upload waits for the place of Spatie's next record and holds no row
    of the library's meanwhile, and is stored once when the place is let go."""
    scenario = "a deadlock"
    arts = sign_in("author@example.test")
    ended_before = int(sql(DEADLOCKS) or 0)
    tested = False
    for attempt in range(6):
        mark = uuid.uuid4().hex[:6]
        key = uploaded(arts, f"Deadlock {mark}.png", png(64, 48))
        held = hold_row("media", media_of(key))
        heavier(held)
        before = waiting()
        answered = {}
        saving = threading.Thread(target=lambda: answered.update(answer=call(
            arts, "PUT", f"/admin/media/{key}/edit", [("values[title]", f"Run again {mark}")])), daemon=True)
        saving.start()
        survived = None
        try:
            if until_waiting(before + 1, "a save that waits for Spatie's row"):
                held.asks(f"select id from media_items where id = {key} for update", "second")
                survived = held.answered("second")
        finally:
            held.release(keep=False)
            saving.join(timeout=120)
        if survived:
            tested = True
            answer = answered.get("answer")
            holds(scenario, "the save the server ended was answered as saved",
                  answer is not None and answer.status in (302, 303), str(answer and answer.status))
            check(scenario, "the title, and the name Spatie's library knows the picture by",
                  (item(key), sql(NAME_OF.format(media_of(key)))), (f"Run again {mark}", f"Run again {mark}"))
            break
    holds(scenario, "the server ended the save in one of six tries, so that its being run again was tested", tested)
    ended = int(sql(DEADLOCKS) or 0) - ended_before
    holds(scenario, "the server counted the deadlock it ended", ended >= 1, str(ended))
    if SERVER != "postgres":
        # An upload met a deadlock the same way while the library wrote its item before the
        # file: it held the item's row and waited for the place of Spatie's next record. It now
        # writes nothing of the library's until its file is stored, so the same two holds of a
        # second connection end nothing: the upload waits for the place and holds nothing the
        # second connection could wait for.
        mark = uuid.uuid4().hex[:6]
        ended_before = int(sql(DEADLOCKS) or 0)
        newest_item = int(sql("select coalesce(max(id), 0) from media_items"))
        newest_media = int(sql("select coalesce(max(id), 0) from media"))
        held = Held(f"select id from media where id > {newest_media} for update")
        before = waiting()
        answered = {}
        sent = png(86, 60)
        uploading = threading.Thread(target=lambda: answered.update(answer=upload(arts, f"Held back {mark}.png", sent)),
                                     daemon=True)
        uploading.start()
        asked = None
        try:
            if until_waiting(before + 1, "an upload that waits to write Spatie's record"):
                held.asks(f"select id from media_items where id > {newest_item} for update", "second")
                asked = held.answered("second", seconds=10)
                # Read past what is kept, as these two servers let another connection read.
                check(scenario, "an upload that waits for the place of Spatie's next record: what the library has "
                                "written of it", sql("set session transaction isolation level read uncommitted; "
                                                     f"select count(*) from media_items where id > {newest_item}"), "0")
        finally:
            held.release(keep=False)
            uploading.join(timeout=120)
        holds(scenario, "a second connection that asks for the items' rows meanwhile is answered: the upload holds none",
              asked is True, str(asked))
        answer = answered.get("answer")
        check(scenario, "the upload, once the place is let go", answer.status if answer else None, 201)
        check(scenario, "items the upload left", sql(f"select count(*) from media_items where title = 'Held back {mark}'"), "1")
        if answer is not None and answer.status == 201:
            media = media_of(int(answer.json()["row"]["id"]))
            stored = files_of(media)
            check(scenario, "the files of the picture", len(stored), 1)
            if len(stored) == 1:
                with open(os.path.join(FOLDER, "storage", "app", "public", str(media), stored[0]), "rb") as file:
                    holds(scenario, "the picture is stored as it was sent", file.read() == sent)
        check(scenario, "deadlocks the server ended for that upload", int(sql(DEADLOCKS) or 0) - ended_before, 0)
    rest = worker("--queue=media,default,media-sizes", "--stop-when-empty")
    rest.wait(timeout=180)
    print(f"A deadlock made on purpose on {SERVER}: the server ended {ended}, and the change it ended was run again.")


read_so_far = 0


def logged():
    """What the site has logged since this was last asked."""
    global read_so_far
    with open(os.path.join(FOLDER, "site.log"), encoding="utf-8") as log:
        log.seek(read_so_far)
        lines = log.readlines()
        read_so_far = log.tell()
    return lines


def said_to(session):
    """What the change this session sent last was told: the form it was sent back to, or the
    notice of an action, as the next page of the admin shows them."""
    props = call(session, "GET", "/admin", inertia=True).json()["props"]
    return json.dumps(props.get("errors")) + json.dumps(props.get("admin", {}).get("notice"))


# What a person is told whose change met a row that someone else held for longer than the
# database waits.
BEING_CHANGED = "being changed by someone else just now"
# How long the server waits for a row, or lets a statement take, in this test, in seconds.
LOCK_LIMIT = 2
# What a person is told whose change took longer than the server lets a statement take: whether it
# waited for someone or was slow, the server doesn't say.
OUT_OF_TIME = "the database did not finish it in time"
# How each server is told how long it may wait for a row, and how long a statement may take: the
# setting, how many of it make a second, and what it is as the server comes.
LIMITS = {
    ("postgres", "wait"): ("lock_timeout", 1000, 0),
    ("postgres", "statement"): ("statement_timeout", 1000, 0),
    ("mysql", "wait"): ("innodb_lock_wait_timeout", 1, 50),
    # MySQL's ends a reading and nothing else: a save's first statement, which reads its row and holds it.
    ("mysql", "statement"): ("max_execution_time", 1000, 0),
    ("mariadb", "wait"): ("innodb_lock_wait_timeout", 1, 50),
    ("mariadb", "statement"): ("max_statement_time", 1, 0),
}


def server_limit(kind, seconds):
    """Sets one of the server's limits for the site's connections, or with `None` takes it off
    again. The site's connections are ended, so that new ones carry it."""
    setting, in_a_second, as_it_comes = LIMITS[(SERVER, kind)]
    if SERVER == "postgres":
        sql(f"alter database {DATABASE} set {setting} = {int(seconds * in_a_second)}" if seconds
            else f"alter database {DATABASE} reset {setting}")
        sql(f"select count(pg_terminate_backend(pid)) from pg_stat_activity where datname = '{DATABASE}' "
            "and pid <> pg_backend_pid()")
        said = sql(f"select setting from pg_settings where name = '{setting}'")
    else:
        sql(f"set global {setting} = {int(seconds * in_a_second) if seconds else as_it_comes}")
        said = sql(f"select @@global.{setting}")
    wanted = seconds * in_a_second if seconds else as_it_comes
    if float(said) != float(wanted):
        raise RuntimeError(f"the server's {setting} is {said} and not {wanted}")
    if SERVER != "postgres":
        for connection in sql(f"select id from information_schema.processlist where db = '{DATABASE}' "
                              "and id <> connection_id()").split():
            try:
                sql(f"kill {int(connection)}")
            except RuntimeError:
                pass  # it ended by itself meanwhile
    time.sleep(1)
    # The site's pool opens again: its first requests may meet a connection that was ended.
    for _ in range(4):
        try:
            call(client(), "GET", "/admin/login", timeout=30)
        except OSError:
            pass


def a_wait_the_server_ends_is_answered_after_one_wait_with_words_to_try_again(kind):
    """The server waits only so long for a row (`wait`: `innodb_lock_wait_timeout` on MySQL and
    MariaDB, `lock_timeout` on PostgreSQL), and lets a statement take only so long, a wait
    included (`statement`: `statement_timeout`, `max_execution_time`, `max_statement_time`). A
    second connection holds a file's row for longer than that. An editor's save of the file and an
    editor's deletion of it and of another file each wait once, for the limit and no longer, and
    are told to try again: that the file is being changed by someone else, when the server says
    that it waited for a row, and that it did not finish in time, when that is what the server
    says. Nothing is changed, and nothing is run a second time."""
    scenario = "a wait the server ends" if kind == "wait" else "a statement the server ends"
    words = dict.fromkeys(("save", "deletion"), BEING_CHANGED if kind == "wait" else OUT_OF_TIME)
    limits = dict.fromkeys(words, LOCK_LIMIT)
    # MySQL's limit on a statement is on readings alone: a deletion there ends by the other limit,
    # which is set to come later.
    both = kind == "statement" and SERVER == "mysql"
    if both:
        words["deletion"], limits["deletion"] = BEING_CHANGED, 2 * LOCK_LIMIT
    # Two sessions of the editor: each change is sent back to a page of its own session.
    saver, deleter = sign_in("editor@example.test"), sign_in("editor@example.test")
    mark = uuid.uuid4().hex[:6]
    held_file, other = uploaded(saver, f"Held {mark}.pdf"), uploaded(saver, f"Beside {mark}.pdf")
    title = item(held_file)
    if both:
        server_limit("wait", limits["deletion"])
    server_limit(kind, LOCK_LIMIT)
    try:
        saver, deleter = sign_in("editor@example.test"), sign_in("editor@example.test")
        control = call(saver, "PUT", f"/admin/media/{other}/edit", [("values[title]", f"Beside {mark}"), ("values[caption]", "x")])
        after = said_to(saver)
        holds(scenario, "a save that meets no held row is saved",
              control.status in (302, 303) and BEING_CHANGED not in after and OUT_OF_TIME not in after, str(control.status))
        held = hold_row("media_items", held_file)
        logged()
        answers, given = {}, {}

        def sent(what, request):
            started = time.time()
            try:
                given[what] = request()
                status = given[what].status
            except OSError as error:
                status = type(error).__name__
            answers[what] = (status, round(time.time() - started, 2))

        # One after the other, so that each waits for the held row alone: PostgreSQL counts its
        # limit anew for a change that first waited behind another change in the same queue.
        try:
            sent("save", lambda: call(
                saver, "PUT", f"/admin/media/{held_file}/edit", [("values[title]", f"Waited {mark}")], timeout=90))
            sent("deletion", lambda: call(
                deleter, "POST", "/admin/media/bulk", [("action", "delete"), ("ids[]", other), ("ids[]", held_file)],
                inertia=True, timeout=90))
        finally:
            held.release(keep=False)
        # The save is sent back to its form. The deletion's page stays as it stands, with what is ticked, and says what it is
        # answered with: a 409 for a row that another change holds, a 504 at the end of the time.
        told_of = {"save": lambda: said_to(saver), "deletion": lambda: given["deletion"].json()["message"]}
        refused = {"save": (302, 303), "deletion": (409 if words["deletion"] == BEING_CHANGED else 504,)}
        for what in ("save", "deletion"):
            status, took = answers.get(what, (None, 0))
            holds(scenario, f"the {what} is answered as a refusal of its own, not with the error page",
                  status in refused[what], str(status))
            # One wait of the limit: under two of them, with room for a busy machine.
            holds(scenario, f"the {what} waited once for the limit, and was not run again",
                  limits[what] - 0.5 <= took < 2 * limits[what] - 0.3, f"{took} s with a limit of {limits[what]} s")
            told = told_of[what]()
            holds(scenario, f"the {what} is told that \"{words[what]}\" and nothing else, and to try again",
                  words[what] in told and (BEING_CHANGED in told) != (OUT_OF_TIME in told) and "ry again" in told, told[:300])
        # Once, and with whose it was and which files, whether the framework reports the answer or the package logs it.
        lines = [line for line in logged() if "Media: a deletion" in line or "Nothing was deleted" in line]
        check(scenario, "how often the log has the deletion", len(lines), 1)
        named = [str(name) for name in (held_file, other, user("editor@example.test"))]
        holds(scenario, "the log says whose deletion it was, and of which files",
              any(all(name in line for name in named) for line in lines), str(lines)[:600])
        check(scenario, "the held file's title afterwards", item(held_file), title)
        check(scenario, "the other file of the deletion afterwards", item(other), f"Beside {mark}")
        check(scenario, "what waits at the server afterwards", waiting(), 0)
        print(f"{scenario[0].upper()}{scenario[1:]} on {SERVER} with a limit of {LOCK_LIMIT} s: the save was answered "
              f"{answers.get('save')}, the deletion {answers.get('deletion')}.")
    finally:
        server_limit(kind, None)
        if both:
            server_limit("wait", None)


def items_refused(refused):
    """Has the database refuse the item of a file whose title begins with "Refused", or take it
    again: what a full disk, a rule of the application's own or a failover does to an insert."""
    if SERVER == "postgres":
        sql("drop trigger if exists waits_refused on media_items")
        if refused:
            sql("create or replace function waits_refused() returns trigger as $$ begin if new.title like 'Refused%' then "
                "raise exception 'refused by this test'; end if; return new; end $$ language plpgsql")
            sql("create trigger waits_refused before insert on media_items for each row execute function waits_refused()")
    else:
        sql("drop trigger if exists waits_refused")
        if refused:
            # No owner is no item: the column takes no empty value.
            sql("create trigger waits_refused before insert on media_items for each row "
                "set new.owner = if(new.title like 'Refused%', null, new.owner)")


def a_size_written_while_its_upload_is_taken_back_is_not_left_in_the_store():
    """A picture is stored and recorded, and its item is about to be refused: the item waits,
    since a second connection holds every write to that table. Spatie's row of the picture is
    held as well. A worker makes a size of it and waits to write it down. Then the item is let go
    and refused, and the upload is taken back, which waits for the row behind the worker. Let go,
    the worker writes its size down first. Taking the upload back must know of that size, or its
    file stays in the store with nothing that names it."""
    scenario = "a size and an upload that is taken back"
    arts = sign_in("author@example.test")
    title = f"Refused {uuid.uuid4().hex[:6]}"
    newest = int(sql("select coalesce(max(id), 0) from media"))
    before = waiting()
    answered = {}
    making, held = None, None
    items_refused(True)
    items = hold_writes_to("media_items")
    sending = threading.Thread(target=lambda: answered.update(answer=upload(arts, f"{title}.png", png(640, 480))), daemon=True)
    try:
        sending.start()
        until_waiting(before + 1, "an upload whose item waits to be written")
        media = int(sql(f"select coalesce(max(id), 0) from media where id > {newest}"))
        holds(scenario, "Spatie's record is kept when the item waits", media > 0)
        held = hold_row("media", media)
        making = worker("--queue=media-sizes", "--max-jobs=1", "--stop-when-empty")
        until_waiting(before + 2, "a worker that waits to write its size down", seconds=90)
        check(scenario, "the picture's files when its size was made", len(files_of(media)), 2)
        items.release()
        items = None
        # The item is refused, and taking the upload back needs the row the worker waits for.
        until_waiting(before + 2, "an upload that is taken back, behind the worker")
        time.sleep(0.5)
        holds(scenario, "both wait for the row", waiting() - before >= 2, str(waiting() - before))
    finally:
        if items:
            items.release()
        if held:
            held.release()
        if making:
            making.wait(timeout=120)
        sending.join(timeout=120)
        items_refused(False)
    answer = answered.get("answer")
    check(scenario, "the upload's answer", status_of(answer), 503)
    check(scenario, "items it left, and records", (sql(f"select count(*) from media_items where title = '{title}'"),
                                                  sql(f"select count(*) from media where id = {media}")), ("0", "0"))
    rest = worker("--queue=media,default,media-sizes", "--stop-when-empty")
    rest.wait(timeout=180)
    check(scenario, "work left in the queue, and work that failed",
          (sql("select count(*) from jobs"), sql("select count(*) from failed_jobs")), ("0", "0"))
    check(scenario, "what the store still holds of the picture", files_of(media), [])


def made(record, seconds_ago):
    """The statement that has a record of Spatie's say that it was made `seconds_ago`."""
    then = int(time.time()) - seconds_ago
    said = {"postgres": f"jsonb_set(data::jsonb, '{{created_at}}', '{then}')::json"}.get(
        SERVER, f"json_set(data, '$.created_at', {then})")
    return f"update media set data = {said} where id = {int(record)}"


def leftovers_removed():
    """`media:leftovers --delete`, run as a program of its own."""
    environment = {"PATH": os.environ.get("PATH", ""), "HOME": os.environ.get("HOME", "")}
    return subprocess.Popen([SITE, "media:leftovers", "--delete"], cwd=FOLDER, env=environment, stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE, text=True)


def ended(run):
    """How a run ended, and what it said."""
    out, error = run.communicate(timeout=60)
    return run.returncode, out + error


def what_a_leftover_becomes_while_its_removal_waits():
    """A record with no item is held by a second connection. `media:leftovers --delete` lists it and
    waits for it. By the time it is let go, its item has arrived; or the record says that it is
    young; or, for the control, nothing has happened. Then one is not let go in time, and another is
    behind it. Last, two runs wait for one record."""
    arts = sign_in("author@example.test")
    two_days = 2 * 24 * 3600

    def left(name):
        """A record whose item isn't there, and the item as it was, in a table of its own."""
        key = uploaded(arts, f"{name} {uuid.uuid4().hex[:6]}.pdf")
        record = media_of(key)
        sql("drop table if exists waits_put_away")
        sql(f"create table waits_put_away as select * from media_items where id = {key}")
        sql(f"delete from media_items where id = {key}")
        sql(made(record, two_days))
        return key, record

    def there(record):
        return sql(f"select count(*) from media where id = {record}"), len(files_of(record))

    for what, by_then, says, kept in [
            ("its item arrives", "insert into media_items select * from waits_put_away", "is not left over any more. It stays.", True),
            ("it turns out to be young", "young", "is not left over any more. It stays.", True),
            ("nothing happens", None, "1 removed.", False)]:
        scenario = f"media:leftovers, and while it waits {what}"
        key, record = left("Late")
        held = hold_row("media", record)
        before = waiting()
        run = leftovers_removed()
        try:
            until_waiting(before + 1, scenario)
            if by_then == "young":
                held.say(made(record, 60))
            elif by_then:
                sql(by_then)
        finally:
            held.release()
        code, said = ended(run)
        holds(scenario, "it listed the record before it waited", f"{record}  2 days" in said, said[-300:])
        holds(scenario, "what it said", says in said, said[-300:])
        check(scenario, "how it ended", code, 0)
        worker("--queue=media,default,media-sizes", "--stop-when-empty").wait(timeout=180)
        check(scenario, "the record and its files afterwards", there(record), ("1", 1) if kept else ("0", 0))
        check(scenario, "whether the item is there", item(key) is not None, (by_then or "").startswith("insert"))

    scenario = "media:leftovers, and the record is held for longer than it waits"
    (_, stuck), (_, other) = left("Stuck"), left("Other")
    held = hold_row("media", stuck)
    before = waiting()
    run = leftovers_removed()
    try:
        until_waiting(before + 1, scenario)
        code, said = ended(run)
    finally:
        held.release()
    check(scenario, "how it ended", code, 1)
    holds(scenario, "it names the one that it could not remove", f"{stuck} could not be removed" in said, said[-300:])
    worker("--queue=media,default,media-sizes", "--stop-when-empty").wait(timeout=180)
    check(scenario, "that record and its files, and the other's", there(stuck) + there(other), ("1", 1, "0", 0))
    # Left to the last scenario, which empties the library.
    sql(made(stuck, 60))

    scenario = "media:leftovers, twice at once"
    _, record = left("Once")
    held = hold_row("media", record)
    before = waiting()
    runs = []
    try:
        for more in (1, 2):
            runs.append(leftovers_removed())
            until_waiting(before + more, scenario)
    finally:
        held.release()
    answers = [ended(run) for run in runs]
    check(scenario, "how both ended", [code for code, _ in answers], [0, 0])
    check(scenario, "how many removed it", sum("1 removed." in said for _, said in answers), 1)
    check(scenario, "how many found it removed", sum("was removed by someone else meanwhile" in said for _, said in answers), 1)
    check(scenario, "removals that were queued", sql("select count(*) from jobs"), "1")
    worker("--queue=media,default,media-sizes", "--stop-when-empty").wait(timeout=180)
    check(scenario, "the record and its files afterwards", there(record), ("0", 0))
    check(scenario, "work that failed", sql("select count(*) from failed_jobs"), "0")
    sql("drop table waits_put_away")


def files_in_the_store():
    """How many files the store holds, of every item."""
    return sum(len(names) for _, _, names in os.walk(os.path.join(FOLDER, "storage", "app", "public")))


def spaties_own_command_takes_the_items_with_their_media():
    """Spatie's console command for clearing media, run as a program against the library's
    items, as whoever runs a site might: it deletes their media, and each item goes with its
    media in the same transaction. It is the last thing here: it empties the library."""
    scenario = "Spatie's clear command"
    arts = sign_in("author@example.test")
    uploaded(arts, "Cleared one.pdf")
    uploaded(arts, "Cleared two.png", png(40, 30))
    holds(scenario, "the library has items", int(sql("select count(*) from media_items")) >= 2)
    environment = {"PATH": os.environ.get("PATH", ""), "HOME": os.environ.get("HOME", "")}
    done = subprocess.run([SITE, "media-library:clear", "media_item", "--force"], cwd=FOLDER, env=environment,
                          capture_output=True, text=True, timeout=300)
    check(scenario, "how the command ended", (done.returncode, done.stderr.strip()[-200:] if done.returncode else ""), (0, ""))
    check(scenario, "items left, and records of their files left",
          (sql("select count(*) from media_items"), sql("select count(*) from media where owner_kind = 'media_item'")), ("0", "0"))
    listed = call(arts, "GET", "/admin/media/pick")
    check(scenario, "what the library lists afterwards", (listed.status, listed.json().get("rows") if listed.status == 200 else None),
          (200, []))
    rest = worker("--queue=media,default,media-sizes", "--stop-when-empty")
    rest.wait(timeout=300)
    check(scenario, "work that failed", sql("select count(*) from failed_jobs"), "0")
    left = []
    for root, _, names in os.walk(os.path.join(FOLDER, "storage", "app", "public")):
        left += [os.path.join(root, name) for name in names]
    check(scenario, "files left in the store", len(left), 0)


def main():
    admin = sign_in("admin@example.test")
    a_save_and_a_delete_that_only_waited_go_through()
    a_save_and_a_delete_that_waited_are_refused_once_the_person_changed(admin)
    an_editor_who_lost_a_right_over_others_files_is_refused(admin)
    uploads_that_wait_for_their_turn(admin)
    an_upload_whose_sender_hung_up_keeps_its_place_until_it_is_done()
    changes_at_once_are_each_answered(admin)
    one_persons_changes_at_once_leave_everyone_else_answered()
    many_peoples_changes_at_once_leave_everyone_else_answered(admin)
    a_size_written_while_its_file_is_deleted_is_not_left_in_the_store()
    a_change_that_is_refused_holds_nothing()
    two_deletions_of_one_file_delete_it_once()
    a_title_saved_while_a_size_is_written_down_is_saved()
    titles_saved_while_sizes_are_made_are_each_saved()
    a_change_the_server_ends_to_break_a_deadlock_is_run_again()
    a_size_written_while_its_upload_is_taken_back_is_not_left_in_the_store()
    a_wait_the_server_ends_is_answered_after_one_wait_with_words_to_try_again("wait")
    a_wait_the_server_ends_is_answered_after_one_wait_with_words_to_try_again("statement")
    what_a_leftover_becomes_while_its_removal_waits()
    spaties_own_command_takes_the_items_with_their_media()

    if wrong:
        print(f"\n{len(wrong)} of {checked} checks failed on {SERVER}:")
        for line in wrong:
            print("  " + line)
        sys.exit(1)
    print(f"All {checked} checks passed on {SERVER}: what waited was asked again, and nothing was left behind.")


if __name__ == "__main__":
    main()
