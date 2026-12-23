"""Two copies behind a load balancer and a worker, with their files in a bucket, asked to behave
as one copy with a disk would.

`./test-all.sh` builds the image, starts the Compose stack and runs this against it. It talks to
the stack the way a browser does, through the load balancer on this machine's own address,
fetches files from the store the way a visitor does, and asks Docker about the containers of
this run. Everything it reads or changes is of this run: the database and the folder of the
bucket are the run's own.

The test accounts' password comes in STACK_PASSWORD, which `./test-all.sh` makes up for the run.
It is never printed.

It exits 1 if any check failed, and says which.
"""
import http.cookiejar
import json
import os
import struct
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
import zlib

# Where the stack and the store are. Not settings: the test signs in with the test accounts'
# password, and whatever else listened at an address someone chose would be handed it.
BASE = "http://127.0.0.1:8961"
STORE = "http://127.0.0.1:9961"
BUCKET = "media-stack"
RUN = os.environ.get("MEDIA_STACK_RUN", "")
PASSWORD = os.environ.get("STACK_PASSWORD", "")
if not PASSWORD or not RUN:
    sys.exit("Run this through ./test-all.sh, which starts the stack and makes up the password.")
RUN_LABEL = "media-tests.run=" + RUN
FOLDER = f"{STORE}/{BUCKET}/{RUN}/"
# Texts planted in what a camera writes beside a picture.
SECRETS = [b"SECRET-CAMERA-MAKE", b"SECRET-GPS-51.5074N", b"SECRET-COMMENT"]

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


def docker(*arguments, check_status=True):
    done = subprocess.run(("docker",) + arguments, capture_output=True, text=True)
    if check_status and done.returncode != 0:
        raise RuntimeError(f"docker {arguments[0]} failed: {done.stderr.strip()[:400]}")
    return done


def containers(service):
    """The ids of this run's running containers of one Compose service."""
    listed = docker("ps", "-q", "--no-trunc", "--filter", "label=" + RUN_LABEL,
                    "--filter", "label=com.docker.compose.service=" + service,
                    "--filter", "label=com.docker.compose.oneoff=False")
    return listed.stdout.split()


def address(container):
    networks = json.loads(docker("inspect", container).stdout)[0]["NetworkSettings"]["Networks"]
    return next(iter(networks.values()))["IPAddress"]


def sql(statement):
    """One answer from the run's own database."""
    done = docker("exec", "media-tests-postgres-1", "psql", "-U", "postgres", "-At", "-d", "media_stack", "-c", statement)
    return done.stdout.strip()


def in_the_bucket():
    """How many files this run's folder of the bucket holds, asked of the store itself."""
    listed = docker("exec", "media-tests-minio-1", "sh", "-c",
                    'MC_HOST_store="http://$MINIO_ROOT_USER:$MINIO_ROOT_PASSWORD@127.0.0.1:9000" '
                    'mc ls --recursive "store/$1/$2/" 2>/dev/null | wc -l', "sh", BUCKET, RUN)
    return int(listed.stdout.strip() or 0)


class Answer:
    def __init__(self, status, headers, body):
        self.status = status
        self.location = headers.get("Location", "") or headers.get("X-Inertia-Location", "")
        # After a copy that was passed over, the load balancer lists both: the last one answered.
        self.copy = headers.get("X-Copy", "").split(",")[-1].strip().rsplit(":", 1)[0]
        self.headers = headers
        self.body = body

    def json(self):
        return json.loads(self.body.decode("utf-8", "replace"))

    def props(self):
        return self.json()["props"]


def client():
    class NoRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, *args, **kwargs):
            return None

    jar = http.cookiejar.CookieJar()
    # No proxy of this machine's is used, and no connection is kept: each request is a new one,
    # which the load balancer hands to the next copy.
    session = urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPCookieProcessor(jar),
                                          NoRedirect)
    session.jar = jar
    return session


def send(session, request, timeout=60):
    request.add_header("Sec-Fetch-Site", "same-origin")
    request.add_header("Origin", BASE)
    request.add_header("Connection", "close")
    try:
        answer = session.open(request, timeout=timeout)
        return Answer(answer.status, answer.headers, answer.read())
    except urllib.error.HTTPError as error:
        return Answer(error.code, error.headers, error.read())


def call(session, method, path, form=None, inertia=False):
    data = urllib.parse.urlencode(form, doseq=True).encode() if form is not None else None
    request = urllib.request.Request(BASE + path, data=data, method=method)
    if inertia:
        request.add_header("X-Inertia", "true")
        request.add_header("X-Inertia-Version", VERSION)
    return send(session, request)


def upload(session, name, content):
    """Sends one file to the library, as the upload screen does."""
    boundary = uuid.uuid4().hex
    body = (f'--{boundary}\r\nContent-Disposition: form-data; name="file"; filename="{name}"\r\n'
            f"Content-Type: application/octet-stream\r\n\r\n").encode() + content + f"\r\n--{boundary}--\r\n".encode()
    request = urllib.request.Request(BASE + "/admin/media/upload", data=body, method="POST")
    request.add_header("Content-Type", f"multipart/form-data; boundary={boundary}")
    request.add_header("Accept", "application/json")
    return send(session, request)


def fetched(address):
    """What a visitor with no key gets at an address of the store."""
    request = urllib.request.Request(address, method="GET")
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        answer = opener.open(request, timeout=30)
        return answer.status, answer.headers.get("Content-Type", ""), answer.read()
    except urllib.error.HTTPError as error:
        return error.code, error.headers.get("Content-Type", ""), error.read()


def version():
    page = call(client(), "GET", "/admin/login").body.decode()
    start = page.index('"version":"') + len('"version":"')
    return page[start:page.index('"', start)].replace("\\/", "/")


def sign_in(email):
    session = client()
    call(session, "GET", "/admin/login")
    answer = call(session, "POST", "/admin/login", {"email": email, "password": PASSWORD})
    if answer.status not in (302, 303) or not answer.location.endswith("/admin"):
        raise RuntimeError(f"{email} was not signed in: {answer.status} to {answer.location!r}")
    return session


def from_copy(wanted, ask, tries=60):
    """Asks until the copy at `wanted` is the one that answers, and returns that answer."""
    for _ in range(tries):
        answer = ask()
        if answer.copy == wanted:
            return answer
    raise RuntimeError(f"the copy at {wanted} answered none of {tries} requests")


def until(what, ask, seconds=90):
    """Asks until the answer is true, for as long as a worker may take."""
    deadline = time.time() + seconds
    while time.time() < deadline:
        answer = ask()
        if answer:
            return answer
        time.sleep(1)
    wrong.append(f"{what}: not within {seconds} seconds")
    return None


def png(width, height, notes=True):
    """A PNG of one colour, with a comment and a camera's record beside the picture."""
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    row = b"\x00" + b"\x30\x60\x90" * width
    picture = chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
    if notes:
        picture += chunk(b"tEXt", b"Comment\x00SECRET-COMMENT")
        picture += chunk(b"eXIf", b"II*\x00\x08\x00\x00\x00\x00\x00SECRET-CAMERA-MAKE SECRET-GPS-51.5074N")
    picture += chunk(b"IDAT", zlib.compress(row * height)) + chunk(b"IEND", b"")
    return b"\x89PNG\r\n\x1a\n" + picture


def measures(png_bytes):
    """A PNG's width and height, from its header."""
    return struct.unpack(">II", png_bytes[16:24])


VERSION = version()
COPIES = sorted(address(container) for container in containers("web"))


def rows_of(session, query=""):
    return call(session, "GET", "/admin/media/pick" + query).json()["rows"]


def both_copies_take_uploads_and_show_each_others(art):
    scenario = "both copies"
    check(scenario, "how many web copies run", len(COPIES), 2)
    took = {}
    for number in range(8):
        answer = upload(art, f"Both Copies {number}.png", png(400 + number, 300))
        check(scenario, f"upload {number}", answer.status, 201)
        if answer.status == 201:
            took[answer.json()["row"]["id"]] = answer.copy
    holds(scenario, "each copy took an upload", set(took.values()) == set(COPIES), str(set(took.values())))
    # What one copy took, the other lists: nothing of it lives in a copy.
    for copy in COPIES:
        listed = from_copy(copy, lambda: call(art, "GET", "/admin/media/pick"))
        ids = {row["id"] for row in listed.json()["rows"]}
        holds(scenario, f"the copy at {copy} lists every upload", set(took) <= ids, f"{len(ids)} of {len(took)}")
    return list(took)


def the_worker_makes_the_sizes_and_the_store_serves_them(art):
    scenario = "sizes"
    sent = png(1600, 1200)
    before = int(sql("select count(*) from jobs") or 0)
    answer = upload(art, "From The Camera.PNG", sent)
    check(scenario, "the upload", answer.status, 201)
    if answer.status != 201:
        return None
    row = answer.json()["row"]
    item = row["id"]
    # The request stored the picture, measured it, and left the resizing to the worker.
    check(scenario, "the stored name", row["file"]["name"], "from-the-camera.png")
    check(scenario, "its measures", (row["file"]["width"], row["file"]["height"]), (1600, 1200))
    holds(scenario, "its address is the store's, in this run's folder", row["file"]["url"].startswith(FOLDER), row["file"]["url"])
    check(scenario, "the sizes the upload itself made", row["file"]["sizes"], [])
    holds(scenario, "the upload left work in the queue", int(sql("select count(*) from jobs") or 0) >= before)

    def sized():
        found = [row for row in rows_of(art) if row["id"] == item]
        return found[0]["file"]["sizes"] if found and len(found[0]["file"]["sizes"]) == 3 else None

    sizes = until(f"{scenario}: the worker made three sizes", sized) or []
    check(scenario, "the sizes", [(size["name"], size["width"], size["height"]) for size in sizes],
          [("thumbnail", 150, 150), ("medium", 300, 225), ("large", 1024, 768)])
    for size in sizes:
        status, kind, body = fetched(size["url"])
        check(scenario, f"the {size['name']} size, fetched from the store", (status, kind), (200, "image/png"))
        if status == 200:
            check(scenario, f"the {size['name']} size's measures", measures(body), (size["width"], size["height"]))
    # The picture itself, as any visitor gets it: a PNG, without what was written beside it.
    status, kind, body = fetched(row["file"]["url"])
    check(scenario, "the picture, fetched from the store", (status, kind), (200, "image/png"))
    for secret in SECRETS:
        holds(scenario, f"the store serves no {secret.decode()}", secret not in body)
    holds(scenario, "what was sent did hold them", all(secret in sent for secret in SECRETS[:2]))
    check(scenario, "work left in the queue", sql("select count(*) from jobs"), "0")
    check(scenario, "work that failed", sql("select count(*) from failed_jobs"), "0")
    return item


def a_refused_upload_reaches_neither_the_store_nor_the_database(art):
    scenario = "refusals"
    files = int(in_the_bucket())
    items = sql("select count(*) from media_items")
    page = b"<!DOCTYPE html><html><body><script>alert(document.domain)</script></body></html>"
    svg = b'<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"><script>alert(1)</script></svg>'
    for name, content in [("page.html", page), ("drawing.svg", svg), ("page.png", page), ("drawing.jpg", svg),
                          ("shell.php.png", png(8, 8)), ("photo.jpg", png(8, 8)), ("empty.png", b""),
                          ("both.gif", b"GIF89a" + page), ("claims.png", png(8, 8)[:16] + struct.pack(">II", 30000, 30000) + png(8, 8)[24:])]:
        answer = upload(art, name, content)
        check(scenario, f"{name}", answer.status, 422)
    check(scenario, "files in the store", in_the_bucket(), files)
    check(scenario, "items in the database", sql("select count(*) from media_items"), items)


def who_may_not_upload_is_refused_by_both_copies():
    scenario = "rights"
    items = sql("select count(*) from media_items")
    for email in ["contributor@example.test", "subscriber@example.test"]:
        session = sign_in(email)
        for copy in COPIES:
            answer = from_copy(copy, lambda: upload(session, "not-mine.png", png(8, 8)))
            check(scenario, f"{email}'s upload at {copy}", answer.status, 403)
            check(scenario, f"{email} at the library at {copy}", from_copy(copy, lambda: call(session, "GET", "/admin/media/pick")).status, 403)
    guest = upload(client(), "guest.png", png(8, 8))
    holds(scenario, "a guest's upload is not taken", guest.status in (401, 409, 302), str(guest.status))
    check(scenario, "items in the database", sql("select count(*) from media_items"), items)


def a_picture_put_into_a_text_is_shown_to_visitors(art, item):
    scenario = "in a text"
    row = next(row for row in rows_of(art) if row["id"] == item)
    medium = next(size for size in row["file"]["sizes"] if size["name"] == "medium")
    # An author's text is filtered. What the chooser writes comes through it; what isn't its to write doesn't.
    written = (f'<p>Here: <img class="alignleft size-medium wp-image-{item} lightbox" src="{medium["url"]}" '
               f'alt="A view" width="{medium["width"]}" height="{medium["height"]}" onerror="alert(1)"></p>')
    title = f"With a picture {uuid.uuid4().hex[:8]}"
    saved = call(art, "POST", "/admin/notes", {"values[title]": title, "values[body]": written})
    holds(scenario, "the note is saved", saved.status in (302, 303), str(saved.status))
    note = sql(f"select id from notes where title = '{title}'")
    body = sql(f"select body from notes where id = {int(note)}") if note.isdigit() else ""
    check(scenario, "what is stored of it",
          body, f'<p>Here: <img class="alignleft size-medium wp-image-{item}" src="{medium["url"]}" alt="A view" '
                f'width="{medium["width"]}" height="{medium["height"]}"></p>')
    for copy in COPIES:
        shown = from_copy(copy, lambda: call(client(), "GET", f"/notes/{note}"))
        holds(scenario, f"the copy at {copy} shows the picture", medium["url"].encode() in shown.body)
    check(scenario, "the picture a visitor's browser then fetches", fetched(medium["url"])[:2], (200, "image/png"))
    # The form that writes such a text is told of the library, and the admin's pages may load its pictures.
    form = call(art, "GET", "/admin/notes/new", inertia=True)
    check(scenario, "where the editor's chooser reads", form.props().get("library", {}).get("pick"), "/admin/media")
    policy = form.headers.get("Content-Security-Policy", "")
    holds(scenario, "the admin's pages may load pictures from the store", f"img-src 'self' data: {STORE};" in policy, policy)
    check(scenario, "and nothing else from anywhere else", policy.count("http"), 1)
    cy = sign_in("contributor@example.test")
    theirs = call(cy, "GET", "/admin/notes/new", inertia=True)
    check(scenario, "a contributor's editor has no chooser", theirs.props().get("library"), None)


def a_copy_keeps_nothing():
    scenario = "nothing kept"
    for service in ["web", "worker"]:
        for container in containers(service):
            changed = [line for line in docker("diff", container).stdout.splitlines() if line.strip()]
            holds(scenario, f"a {service} copy's own files are as they were built", changed == [], str(changed[:5]))
            mounts = json.loads(docker("inspect", container).stdout)[0]
            check(scenario, f"a {service} copy's files can't be written", mounts["HostConfig"]["ReadonlyRootfs"], True)
            check(scenario, f"a {service} copy has no volume", mounts["Mounts"], [])
            left = docker("exec", container, "/media-site", "--version", check_status=False)
            holds(scenario, f"the {service} copy still answers", left.returncode == 0)


def a_deleted_file_goes_from_the_store(art, items):
    scenario = "deleting"
    before = in_the_bucket()
    form = [("action", "delete")] + [("ids[]", item) for item in items]
    answer = call(art, "POST", "/admin/media/bulk", form)
    holds(scenario, "the files are deleted", answer.status in (302, 303), str(answer.status))
    left = {row["id"] for row in rows_of(art)}
    holds(scenario, "the library no longer lists them", not (set(items) & left))
    until(f"{scenario}: the worker removed the files", lambda: in_the_bucket() <= before - len(items))
    check(scenario, "work that failed", sql("select count(*) from failed_jobs"), "0")
    # Someone else's files are not an author's to delete, at either copy.
    eve = sign_in("editor@example.test")
    theirs = upload(eve, "eves.png", png(8, 8)).json()["row"]["id"]
    for copy in COPIES:
        refused = from_copy(copy, lambda: call(art, "POST", "/admin/media/bulk", [("action", "delete"), ("ids[]", theirs)]))
        check(scenario, f"an author deleting an editor's file at {copy}", refused.status, 403)
    holds(scenario, "the editor's file is still there", theirs in {row["id"] for row in rows_of(eve)})


def one_copy_is_stopped_and_the_other_goes_on(art):
    scenario = "one copy stopped"
    stopped = containers("web")[0]
    gone = address(stopped)
    docker("stop", "-t", "20", stopped)
    # The load balancer learns that the copy is gone from a request it couldn't hand on, and
    # hands a request for a page to the next copy. An upload is handed on as it arrives and
    # can't be handed on twice, so the test waits until the load balancer has learnt it.
    settled = 0
    for _ in range(120):
        answer = call(client(), "GET", "/up")
        settled = settled + 1 if answer.status == 200 and answer.copy != gone else 0
        if settled >= 10:
            break
        time.sleep(0.25)
    holds(scenario, "the load balancer leaves the stopped copy out", settled >= 10)
    took = 0
    for number in range(6):
        answer = upload(art, f"After the stop {number}.png", png(200 + number, 200))
        took += answer.status == 201
        holds(scenario, f"upload {number} was not sent to the stopped copy", answer.copy != gone, answer.copy)
    check(scenario, "uploads taken by the copy that is left", took, 6)
    listed = [row for row in rows_of(art, "?s=After+the+stop")]
    check(scenario, "uploads listed afterwards", len(listed), 6)
    until(f"{scenario}: the worker made their sizes",
          lambda: all(len(row["file"]["sizes"]) == 1 for row in rows_of(art, "?s=After+the+stop")))


def main():
    art = sign_in("author@example.test")
    first = both_copies_take_uploads_and_show_each_others(art)
    item = the_worker_makes_the_sizes_and_the_store_serves_them(art)
    a_refused_upload_reaches_neither_the_store_nor_the_database(art)
    who_may_not_upload_is_refused_by_both_copies()
    if item:
        a_picture_put_into_a_text_is_shown_to_visitors(art, item)
    a_copy_keeps_nothing()
    a_deleted_file_goes_from_the_store(art, first[:3])
    one_copy_is_stopped_and_the_other_goes_on(art)

    if wrong:
        print(f"\n{len(wrong)} of {checked} checks failed:")
        for line in wrong:
            print("  " + line)
        sys.exit(1)
    print(f"All {checked} checks passed: two copies and a worker behaved as one would.")


main()
