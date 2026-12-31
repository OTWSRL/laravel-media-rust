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
import http.client
import http.cookiejar
import json
import os
import re
import select
import socket
import struct
import subprocess
import sys
import threading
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
# The load balancer's one address on the stack's network, as tests/stack/compose.yml names it,
# and an address there that nothing else has, for a visitor of the test's own.
BALANCER = "172.31.96.10"
VISITOR = "172.31.96.77"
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


def logged(container, since):
    """What a container wrote to its log from `since` (seconds since 1970) on."""
    done = docker("logs", "--since", f"{since:.3f}", container, check_status=False)
    return done.stdout + done.stderr


def files_in(container, folder="/tmp"):
    """The files in a container's folder, by their paths, but for the one nginx keeps its number in."""
    done = docker("exec", container, "find", folder, "-type", "f", "!", "-name", "nginx.pid", check_status=False)
    return [line for line in done.stdout.splitlines() if line.strip()]


def kilobytes_in(container, folder="/tmp"):
    """How much a container's folder holds, in kilobytes, as its file system counts it. A list of
    the files there would miss what matters: nginx takes a body's file out of the folder the
    moment it has made it, and goes on writing to it. The file system counts it all the same."""
    done = docker("exec", container, "df", "-k", folder)
    return int(done.stdout.splitlines()[-1].split()[2])


def kept_over(container, before, seconds=5):
    """How many kilobytes more than `before` a container's /tmp holds, once it has had a moment
    to let go of a request that was just answered."""
    deadline = time.time() + seconds
    while True:
        over = kilobytes_in(container) - before
        if over <= 0 or time.time() > deadline:
            return over
        time.sleep(0.2)


def half_sent(path, headers, body, look, port=8961, wait=1, in_pieces=False):
    """Sends the first half of a request's body, waits, calls `look`, sends the rest, and
    answers with what `look` said and the answer. The answer is None when the connection was
    closed on the sender before it had sent everything and read an answer. With `in_pieces` the
    body declares no length: it is sent in pieces of 32 kB, each with its own length in front."""
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
    seen = None

    def pieces(part):
        return b"".join(f"{len(part[at:at + 32768]):x}\r\n".encode() + part[at:at + 32768] + b"\r\n"
                        for at in range(0, len(part), 32768))

    try:
        connection.putrequest("POST", path)
        length = {"Transfer-Encoding": "chunked"} if in_pieces else {"Content-Length": str(len(body))}
        for key, value in dict(headers, **length).items():
            connection.putheader(key, value)
        connection.endheaders()
        half = len(body) // 2
        try:
            connection.send(pieces(body[:half]) if in_pieces else body[:half])
        except OSError:
            pass
        time.sleep(wait)
        seen = look()
        try:
            connection.send(pieces(body[half:]) + b"0\r\n\r\n" if in_pieces else body[half:])
        except OSError:
            pass
        taken = connection.getresponse()
        return seen, Answer(taken.status, taken.headers, taken.read())
    except (OSError, http.client.HTTPException):
        return (seen if seen is not None else look()), None
    finally:
        connection.close()


class Answer:
    def __init__(self, status, headers, body, whole=True):
        self.status = status
        # Whether all of the request had been sent when the answer came.
        self.whole = whole
        self.location = headers.get("Location", "") or headers.get("X-Inertia-Location", "")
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
    # The origin of the address the request goes to: the load balancer's, or a copy's own.
    request.add_header("Origin", "http://" + urllib.parse.urlsplit(request.full_url).netloc)
    request.add_header("Connection", "close")
    try:
        answer = session.open(request, timeout=timeout)
        return Answer(answer.status, answer.headers, answer.read())
    except urllib.error.HTTPError as error:
        return Answer(error.code, error.headers, error.read())


def call(session, method, path, form=None, inertia=False, at=None, come_from=None):
    """Asks through the load balancer, or one copy by its own address when `at` names it. With
    `inertia` the request is a visit inside the open page, which says where it comes from as a
    browser does: from the very page it asks for, as a list's search and the redirect after a
    save do, or from the address `come_from`."""
    data = urllib.parse.urlencode(form, doseq=True).encode() if form is not None else None
    request = urllib.request.Request((at or BASE) + path, data=data, method=method)
    if inertia:
        request.add_header("X-Inertia", "true")
        request.add_header("X-Inertia-Version", VERSION)
        request.add_header("Referer", come_from or (at or BASE) + path)
    return send(session, request)


def multipart(name, content):
    """A form with one file in it, and the type that says where its parts end."""
    boundary = uuid.uuid4().hex
    body = (f'--{boundary}\r\nContent-Disposition: form-data; name="file"; filename="{name}"\r\n'
            f"Content-Type: application/octet-stream\r\n\r\n").encode() + content + f"\r\n--{boundary}--\r\n".encode()
    return body, f"multipart/form-data; boundary={boundary}"


def upload_once(session, name, content, at=None, timeout=60):
    """Sends one file to the library once, and answers with whatever it was told. Like a browser
    it takes an answer that comes while the file is still being sent, and the answer says whether
    the whole file had gone by then. It raises where the connection was lost and nothing was told."""
    body, kind = multipart(name, content)
    address = urllib.parse.urlsplit((at or BASE) + "/admin/media/upload")
    # The session's cookies for that address, as the jar would send them.
    request = urllib.request.Request(address.geturl(), method="POST")
    session.jar.add_cookie_header(request)
    headers = {"Content-Type": kind, "Content-Length": str(len(body)), "Accept": "application/json",
               "Sec-Fetch-Site": "same-origin", "Origin": f"http://{address.netloc}",
               "Cookie": request.get_header("Cookie", ""), "Connection": "close"}
    connection = http.client.HTTPConnection(address.hostname, address.port, timeout=timeout)
    sent = 0
    try:
        connection.putrequest("POST", address.path)
        for key, value in headers.items():
            connection.putheader(key, value)
        connection.endheaders()
        try:
            while sent < len(body) and not select.select([connection.sock], [], [], 0)[0]:
                connection.send(body[sent:sent + 65536])
                sent += 65536
        except OSError:
            # The other side closed. Its answer may be there all the same: read it.
            pass
        answer = connection.getresponse()
        return Answer(answer.status, answer.headers, answer.read(), whole=sent >= len(body))
    finally:
        connection.close()


# How long the admin's page waits before it sends a file again: five more tries over half a
# minute.
AGAIN_AFTER = [1, 2, 4, 8, 16]


def upload(session, name, content, at=None, timeout=60):
    """Sends one file to the library as the upload screen does: six tries at the most, and a
    further one only when nothing of the file can have been kept. That is when it was told that
    there is no place among the uploads on their way (429), and when a proxy answered 502 while
    the file was still being sent. A 502 once the whole file had gone and a connection that was
    lost are the last word: there the page says to look whether the file is there."""
    for tries, wait in enumerate(AGAIN_AFTER + [None], 1):
        answer = upload_once(session, name, content, at=at, timeout=timeout)
        answer.tries = tries
        again = answer.status == 429 or (answer.status == 502 and not answer.whole)
        if wait is None or not again:
            return answer
        time.sleep(wait)


def raw(method, path, headers, body=b"", chunks=None, port=8961, timeout=30):
    """One request on a connection of its own, with exactly these headers, as a stranger's program
    sends one. Answers with the status and the headers, or with what went wrong on the way: a
    server may answer and close before it was sent everything."""
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    try:
        connection.putrequest(method, path, skip_host="Host" in headers, skip_accept_encoding=True)
        for key, value in headers.items():
            connection.putheader(key, value)
        if chunks is not None:
            connection.putheader("Transfer-Encoding", "chunked")
        elif body or method == "POST":
            connection.putheader("Content-Length", str(len(body)))
        connection.endheaders()
        try:
            if chunks is not None:
                for chunk in chunks:
                    connection.send(f"{len(chunk):x}\r\n".encode() + chunk + b"\r\n")
                connection.send(b"0\r\n\r\n")
            elif body:
                connection.send(body)
        except OSError:
            # The answer may be there all the same: read it.
            pass
        answer = connection.getresponse()
        answer.read()
        return answer.status, dict(answer.getheaders())
    except (OSError, http.client.HTTPException) as error:
        return type(error).__name__, {}
    finally:
        connection.close()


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


def own_address(container):
    """Where one web copy answers on this machine, past the load balancer: the test's own way to
    ask one copy and not the other (tests/stack/compose.test.yml)."""
    listens = docker("port", container, "8000").stdout.split()
    if not listens or not listens[0].startswith("127.0.0.1:"):
        raise RuntimeError(f"a web copy listens on {listens!r}, and not on this machine's own address")
    return "http://" + listens[0]


def took(item, since):
    """The web copy whose log says it took the upload that became `item`."""
    said = re.compile(r"a file was uploaded.*\bitem\W+" + re.escape(str(item)) + r"\b|\bitem\W+" + re.escape(str(item))
                      + r"\b.*a file was uploaded")
    for container in containers("web"):
        if any(said.search(line) for line in logged(container, since).splitlines()):
            return container
    return None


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


def png_of(width, height, bits=8, colours=2):
    """A PNG of one colour and of any size, a few hundred kilobytes at most: `bits` for each
    channel, and the colour type `colours` (2 is red, green and blue; 6 the same with what shows
    through)."""
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    channels = {2: 3, 6: 4}[colours]
    row = b"\x00" + b"\x40" * (width * channels * bits // 8)
    packer = zlib.compressobj(6)
    data = b"".join(packer.compress(row) for _ in range(height)) + packer.flush()
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, bits, colours, 0, 0, 0))
            + chunk(b"IDAT", data) + chunk(b"IEND", b""))


def jpeg_of(width, height, channels=3, progressive=False):
    """A JPEG of one colour and of any size, written here, with one table: of three channels, or of
    four as a printer's picture has them (CMYK); baseline, or progressive, of which this is the
    first scan and the whole picture. A progressive JPEG of four channels is the kind of picture
    that takes a worker the most memory: its decoder keeps every number of every block."""
    def segment(marker, data):
        return b"\xff" + bytes([marker]) + struct.pack(">H", len(data) + 2) + data

    picture = b"\xff\xd8"
    if channels == 4:
        # Adobe's record: the four channels are cyan, magenta, yellow and black, as they are.
        picture += segment(0xEE, b"Adobe\x00\x64\x00\x00\x00\x00\x00")
    else:
        picture += segment(0xE0, b"JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00")
    picture += segment(0xDB, b"\x00" + bytes([16] * 64))
    frame = struct.pack(">BHHB", 8, height, width, channels)
    for number in range(1, channels + 1):
        frame += bytes([number, 0x11, 0])
    picture += segment(0xC2 if progressive else 0xC0, frame)
    # Tables that hold what a picture of one colour needs: "no change", and "the block ends here".
    picture += segment(0xC4, b"\x00" + bytes([1] + [0] * 15) + b"\x00")
    if not progressive:
        picture += segment(0xC4, b"\x10" + bytes([1] + [0] * 15) + b"\x00")
    scan = bytes([channels])
    for number in range(1, channels + 1):
        scan += bytes([number, 0x00])
    # A baseline scan holds every number of a block, a progressive picture's first scan the first.
    picture += segment(0xDA, scan + (b"\x00\x00\x00" if progressive else b"\x00\x3f\x00"))
    # Each block of each channel says "the same grey as the block before", and a baseline one
    # then "the block ends here": a bit each, both nothing.
    blocks = ((width + 7) // 8) * ((height + 7) // 8) * channels
    picture += b"\x00" * ((blocks * (1 if progressive else 2) + 7) // 8)
    return picture + b"\xff\xd9"


def measures(png_bytes):
    """A PNG's width and height, from its header."""
    return struct.unpack(">II", png_bytes[16:24])


VERSION = version()
# Each web copy, by the address it answers at on this machine.
COPIES = sorted(own_address(container) for container in containers("web"))
STARTED = time.time() - 5


def rows_of(session, query=""):
    return call(session, "GET", "/admin/media/pick" + query).json()["rows"]


def both_copies_take_uploads_and_show_each_others(art):
    scenario = "both copies"
    check(scenario, "how many web copies run", len(COPIES), 2)
    sent = []
    for number in range(8):
        answer = upload(art, f"Both Copies {number}.png", png(400 + number, 300))
        check(scenario, f"upload {number}", answer.status, 201)
        if answer.status == 201:
            sent.append(answer.json()["row"]["id"])
    # Which copy took each is read from the copies' own logs.
    by = {item: took(item, STARTED) for item in sent}
    holds(scenario, "each upload was taken by a copy that says so", None not in by.values(), str(by))
    holds(scenario, "each copy took an upload", set(by.values()) == set(containers("web")), str(set(by.values())))
    # What one copy took, the other lists: nothing of it lives in a copy.
    for copy in COPIES:
        listed = call(art, "GET", "/admin/media/pick", at=copy)
        check(scenario, f"the list of the copy at {copy}", listed.status, 200)
        ids = {row["id"] for row in listed.json()["rows"]} if listed.status == 200 else set()
        holds(scenario, f"the copy at {copy} lists every upload", set(sent) <= ids, f"{len(ids)} of {len(sent)}")
    return sent


def the_worker_makes_the_sizes_and_the_store_serves_them(art):
    scenario = "sizes"
    sent = png(1600, 1200)
    # The worker first ends what earlier uploads left it, so that what waits afterwards is this upload's.
    until(f"{scenario}: the worker had nothing left to do", lambda: sql("select count(*) from jobs") == "0")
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
            answer = upload(session, "not-mine.png", png(8, 8), at=copy)
            check(scenario, f"{email}'s upload at {copy}", answer.status, 403)
            check(scenario, f"{email} at the library at {copy}", call(session, "GET", "/admin/media/pick", at=copy).status, 403)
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
        shown = call(client(), "GET", f"/notes/{note}", at=copy)
        holds(scenario, f"the copy at {copy} shows the picture", medium["url"].encode() in shown.body)
    check(scenario, "the picture a visitor's browser then fetches", fetched(medium["url"])[:2], (200, "image/png"))
    # The form that writes such a text is told of the library, and the admin's pages may load its pictures.
    form = call(art, "GET", "/admin/notes/new", inertia=True)
    check(scenario, "where the editor's chooser reads", form.props().get("library", {}).get("pick"), "/admin/media")
    policy = form.headers.get("Content-Security-Policy", "")
    holds(scenario, "the admin's pages may load pictures from this run's folder of the store",
          f"img-src 'self' data: {FOLDER};" in policy, policy)
    holds(scenario, "and the picture's address is in that folder", medium["url"].startswith(FOLDER), medium["url"])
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
        refused = call(art, "POST", "/admin/media/bulk", [("action", "delete"), ("ids[]", theirs)], at=copy)
        check(scenario, f"an author deleting an editor's file at {copy}", refused.status, 403)
    holds(scenario, "the editor's file is still there", theirs in {row["id"] for row in rows_of(eve)})


def one_copy_is_stopped_and_the_other_goes_on(art):
    scenario = "one copy stopped"
    stopped = containers("web")[0]
    docker("stop", "-t", "20", stopped)
    left = containers("web")
    check(scenario, "how many web copies are left", len(left), 1)
    # For a moment the load balancer still names the copy that is gone. A request it hands
    # there waits two seconds for a connection and is then handed to the copy that is left,
    # or, while the name is being dropped, answered 504. That moment is over within seconds,
    # and nothing a visitor is answered in it is anything else.
    stopped_at = time.time()
    answers, settled = {}, 0
    while settled < 10 and time.time() - stopped_at < 30:
        status = call(client(), "GET", "/up").status
        answers[status] = answers.get(status, 0) + 1
        settled = settled + 1 if status == 200 else 0
    holds(scenario, "visitors are answered again within seconds", settled >= 10 and time.time() - stopped_at < 15,
          f"{time.time() - stopped_at:.1f} s, {answers}")
    holds(scenario, "a visitor was answered 200, or 504 in that moment", set(answers) <= {200, 504}, str(answers))
    holds(scenario, "at most a few were not answered", answers.get(504, 0) <= 4, str(answers))
    since = time.time() - 1
    taken = []
    for number in range(6):
        answer = upload(art, f"After the stop {number}.png", png(200 + number, 200))
        check(scenario, f"upload {number}", answer.status, 201)
        if answer.status == 201:
            taken.append(answer.json()["row"]["id"])
    holds(scenario, "each was taken by the copy that is left", all(took(item, since) == left[0] for item in taken))
    for number in range(20):
        check(scenario, f"a visitor's page, {number}", call(client(), "GET", "/up").status, 200)
    listed = [row for row in rows_of(art, "?s=After+the+stop")]
    check(scenario, "uploads listed afterwards", len(listed), 6)
    until(f"{scenario}: the worker made their sizes",
          lambda: all(len(row["file"]["sizes"]) == 1 for row in rows_of(art, "?s=After+the+stop")))


def refused_uploads_take_no_copy_out():
    """Anyone can send uploads the admin refuses without reading them: a stranger, and someone
    signed in who may not add files. The copy answers such an upload at once and closes, with
    the body unread: that is by design, and the load balancer, still handing the body on, may
    tell such a sender 502 where the copy said 403. What matters is asserted: the load balancer
    does not count that against a copy, or a stream of such requests would take every copy out
    and answer every visitor with 502. A visitor's page is answered 200 throughout."""
    scenario = "refused uploads"
    body, kind = multipart("flood.png", b"\x00" * (256 * 1024))
    sue = sign_in("subscriber@example.test")
    senders = {
        "a stranger, at the address for uploads": ("/admin/media/upload", {"Content-Type": kind}),
        "a stranger whose browser says the form is this site's": ("/admin/media/upload",
                                                                 {"Content-Type": kind, "Sec-Fetch-Site": "same-origin"}),
        "a stranger, at a list's action": ("/admin/media/bulk", {"Content-Type": kind}),
        "a subscriber, signed in": ("/admin/media/upload", {
            "Content-Type": kind, "Sec-Fetch-Site": "same-origin", "Origin": BASE,
            "Cookie": "; ".join(f"{cookie.name}={cookie.value}" for cookie in sue.jar)}),
    }
    stop = threading.Event()
    told = {who: {} for who in senders}

    def flood(who):
        path, headers = senders[who]
        while not stop.is_set():
            status, _ = raw("POST", path, headers, body, timeout=10)
            told[who][status] = told[who].get(status, 0) + 1

    floods = [threading.Thread(target=flood, args=(who,), daemon=True) for who in senders]
    for sender in floods:
        sender.start()
    answers = {}
    until_then = time.time() + 12
    while time.time() < until_then:
        for path in ["/", "/up"]:
            status, _ = raw("GET", path, {}, timeout=10)
            answers[status] = answers.get(status, 0) + 1
    stop.set()
    for sender in floods:
        sender.join(timeout=30)
    for who, statuses in told.items():
        holds(scenario, f"{who}: sent refused uploads all the while", sum(statuses.values()) >= 20, str(statuses))
        # Refused by the copy (redirected to sign in, forbidden, more than that address takes by the
        # length it states, no form with files here), or that answer lost by the load balancer on
        # the way. Never taken, and never a copy's error.
        holds(scenario, f"{who}: every upload was refused", set(statuses) <= {302, 401, 403, 409, 413, 415, 502}, str(statuses))
    print("Refused uploads were answered: " + "; ".join(f"{who}: {statuses}" for who, statuses in told.items()))
    holds(scenario, "a visitor asked many times meanwhile", sum(answers.values()) >= 100, str(answers))
    check(scenario, "what a visitor was answered while refused uploads were sent", answers, {200: answers.get(200, 0)})
    check(scenario, "how many web copies run afterwards", len(containers("web")), 2)
    for container in containers("web"):
        check(scenario, "a web copy's temporary folder afterwards: its files, and its kilobytes",
              (files_in(container), kept_over(container, 0)), ([], 0))
    check(scenario, "items the senders left", sql("select count(*) from media_items where title like 'flood%'"), "0")


def a_file_without_a_name_is_seen(container):
    """Tries the look itself: a file that is written to after its name was taken away, as nginx
    writes a body it keeps, is counted in the folder's kilobytes. Answers how many it found."""
    said = docker("exec", container, "sh", "-c",
                  "exec 3>/tmp/look; rm /tmp/look; head -c 262144 /dev/zero >&3; df -k /tmp | tail -n 1", check_status=False)
    return int(said.stdout.split()[2]) if len(said.stdout.split()) > 2 else -1


def held_back(count, path, headers_of, body, look):
    """Opens `count` connections through the load balancer, sends on each a request with all of
    its body but the last 4 kB, calls `look` when every one of them has sent that, and then
    lets each end: it reads the answer that has come, or sends the rest and reads it. Answers
    with what `look` said and each connection's status."""
    statuses = [None] * count
    sent = threading.Semaphore(0)
    go = threading.Event()

    def one(number):
        connection = None
        try:
            connection = socket.create_connection(("127.0.0.1", 8961), timeout=60)
            head = f"POST {path} HTTP/1.1\r\nHost: 127.0.0.1:8961\r\nContent-Length: {len(body)}\r\nConnection: close\r\n"
            head += "".join(f"{key}: {value}\r\n" for key, value in headers_of(number).items()) + "\r\n"
            try:
                connection.sendall(head.encode() + body[:-4096])
            finally:
                sent.release()
            go.wait(timeout=120)
            if not select.select([connection], [], [], 0)[0]:
                try:
                    connection.sendall(body[-4096:])
                except OSError:
                    pass
            answer = b""
            while b"\r\n" not in answer:
                piece = connection.recv(4096)
                if not piece:
                    break
                answer += piece
            statuses[number] = int(answer.split(b" ", 2)[1]) if answer.startswith(b"HTTP/") else "closed"
        except OSError as error:
            statuses[number] = type(error).__name__
        finally:
            if connection:
                connection.close()

    threads = [threading.Thread(target=one, args=(number,), daemon=True) for number in range(count)]
    for thread in threads:
        thread.start()
    for _ in range(count):
        sent.acquire(timeout=60)
    time.sleep(1)
    seen = look()
    go.set()
    for thread in threads:
        thread.join(timeout=120)
    return seen, statuses


def the_load_balancer_keeps_no_body_at_any_address():
    """The load balancer hands every body on as it arrives and writes none of it down, at any
    address and whoever sends it: what is read of a body is the application's to decide. With a
    small limit and its own keeping left on, it kept up to that limit for every connection."""
    scenario = "bodies at the load balancer"
    proxy = containers("proxy")[0]
    copies = containers("web")
    before = kilobytes_in(proxy)
    # The look, tried first: it does see a file that has no name any more.
    seen = a_file_without_a_name_is_seen(proxy) - before
    holds(scenario, "a file without a name in the load balancer's folder is seen by the look", 256 <= seen <= 300, f"{seen} kB")
    check(scenario, "what the load balancer holds when that file is closed, in kilobytes over before", kept_over(proxy, before), 0)

    def folders():
        most = 0
        for _ in range(5):
            most = max(most, kilobytes_in(proxy) - before)
            time.sleep(0.2)
        return most, [tmp_of(copy)[1] for copy in copies]

    # Three hundred strangers' forms with a file of 60 kB each, at the sign-in, all held back at
    # once. A third carry a visitor's own session and its token, a third a browser's word that
    # the form is this site's, a third nothing.
    guest = client()
    call(guest, "GET", "/admin/login")
    token = urllib.parse.unquote(next((cookie.value for cookie in guest.jar if cookie.name == "XSRF-TOKEN"), ""))
    cookies = "; ".join(f"{cookie.name}={cookie.value}" for cookie in guest.jar)
    body, kind = multipart("held.pdf", b"%PDF-1.4\n" + b"\n" * (60 * 1024))

    def headers_of(number):
        said = {"Content-Type": kind}
        if number % 3 == 0:
            said.update({"X-XSRF-TOKEN": token, "Cookie": cookies})
        elif number % 3 == 1:
            said["Sec-Fetch-Site"] = "same-origin"
        return said

    (kept, in_copies), statuses = held_back(300, "/admin/login", headers_of, body, folders)
    count = {status: statuses.count(status) for status in sorted(set(statuses), key=str)}
    check(scenario, "what the load balancer kept of 300 forms of 60 kB on their way, in kilobytes", kept, 0)
    check(scenario, "what the copies kept of them, in kilobytes", in_copies, [0] * len(copies))
    # The application's own answer, from the form's headers: it takes no form with a file
    # there. Each form is refused before it has arrived, so the load balancer may lose an
    # answer on the way and say 502 itself; most arrive. How many are lost is the machine's
    # pace: 11 to 14 of the 300 in runs on a machine with little else to do, 23 and 34 beside
    # other work. Two in three is asked, so that a busy machine does not fail the test.
    holds(scenario, "each form was answered that no form with a file is taken there (415), or that answer was lost (502)",
          set(statuses) <= {415, 502} and statuses.count(415) >= 200, str(count))
    check(scenario, "what the load balancer holds after them, in kilobytes over before", kept_over(proxy, before), 0)
    print(f"Three hundred forms with a file, held back at the sign-in, were answered: {count}.")

    # A stranger's text of 1.9 MB, just under what the application takes of a body that is no
    # upload, sent to the sign-in and looked at when half of it has arrived.
    text = json.dumps({"email": "nobody@example.test", "password": "x" * (1900 * 1024)}).encode()
    seen, answer = half_sent("/admin/login", {"Content-Type": "application/json", "Accept": "application/json"}, text,
                             lambda: (kilobytes_in(proxy) - before, [tmp_of(copy)[1] for copy in copies]))
    check(scenario, "what the load balancer and the copies hold of a text of 1.9 MB on its way", seen, (0, [0] * len(copies)))
    holds(scenario, "that text signs nobody in", answer is None or answer.status not in (200, 201, 302, 303) or
          not answer.location.endswith("/admin"), str(answer and answer.status))
    check(scenario, "what the load balancer holds afterwards, in kilobytes over before", kept_over(proxy, before), 0)

    # The same of bodies that declare no length, sent in pieces: spoken to in HTTP's older way,
    # a copy can't be handed such a body as it arrives, and the load balancer keeps it whole
    # first. A stranger's text to the sign-in, and a stranger's form with a file of 9 MB to the
    # address for uploads.
    form, kind = multipart("in-pieces.pdf", b"%PDF-1.4\n" + b"\n" * (9 * 1024 * 1024) + b"%%EOF\n")
    for what, path, said, body in (("a text of 1.9 MB", "/admin/login", "application/json", text),
                                   ("a form with a file of 9 MB", "/admin/media/upload", kind, form)):
        seen, answer = half_sent(path, {"Content-Type": said, "Accept": "application/json"}, body,
                                 lambda: (kilobytes_in(proxy) - before, [tmp_of(copy)[1] for copy in copies]),
                                 in_pieces=True)
        check(scenario, f"what the load balancer and the copies hold of {what} that declares no length, on its way",
              seen, (0, [0] * len(copies)))
        holds(scenario, f"{what} that declares no length is not taken", answer is None or answer.status not in (200, 201),
              str(answer and answer.status))
        check(scenario, "what the load balancer holds afterwards, in kilobytes over before", kept_over(proxy, before), 0)

    # A signed-in editor's saves, sent as the admin's page sends a form (JSON), each longer than
    # the 64 kB a proxy with a small limit took: they reach the application, and what becomes
    # of them is the application's to say. A note of 190 kB is kept, since a note's text may
    # be that long. A description of 300 kB is refused by the application's own rule for that
    # field, and not by the load balancer's 413.
    eve = sign_in("editor@example.test")

    def saved_as_json(method, path, values):
        request = urllib.request.Request(BASE + path, method=method, data=json.dumps({"values": values}).encode())
        request.add_header("Content-Type", "application/json")
        request.add_header("X-Inertia", "true")
        request.add_header("X-Inertia-Version", VERSION)
        return send(eve, request)

    mark = uuid.uuid4().hex[:8]
    text = "<p>" + "A sentence of a long note. " * (190 * 1024 // 27) + "</p>"
    noted = saved_as_json("POST", "/admin/notes", {"title": f"Long note {mark}", "body": text})
    holds(scenario, "an editor's note of 190 kB is taken by the application", noted.status in (302, 303), str(noted.status))
    kept_text = sql(f"select length(body) from notes where title = 'Long note {mark}'")
    holds(scenario, "the application kept the note's text, all of it",
          kept_text.isdigit() and int(kept_text) >= len(text) - 16, f"{kept_text} of {len(text)}")
    answer = upload(eve, "Long description.pdf", b"%PDF-1.4\n%%EOF\n")
    check(scenario, "the upload of a file to describe", answer.status, 201)
    if answer.status == 201:
        key = answer.json()["row"]["id"]
        long = "A sentence of a long description. " * (300 * 1024 // 34)
        described = saved_as_json("PUT", f"/admin/media/{key}/edit", {"title": "Long description", "caption": "", "description": long})
        holds(scenario, "an editor's save of 300 kB is answered by the application (sent back to the form), not with 413",
              described.status in (302, 303, 422), str(described.status))
        shown = call(eve, "GET", f"/admin/media/{key}/edit", inertia=True)
        said = json.dumps(shown.props().get("errors", {})) if shown.status == 200 else ""
        holds(scenario, "the application says which field is too long", "description" in said, said[:200])
        check(scenario, "what was kept of a description longer than the field takes",
              sql(f"select length(description) from media_items where id = {int(key)}"), "0")
        call(eve, "POST", "/admin/media/bulk", [("action", "delete"), ("ids[]", key)])


def the_load_balancer_takes_no_more_than_the_application_does():
    """The load balancer's own limit is the application's: 2 MB of a body that is no upload, at
    every address but the one for uploads. A longer body that says its length is refused by
    the load balancer at once; one that doesn't is handed on until it is too long, and is
    never taken. Nothing of either is kept."""
    scenario = "the load balancer"
    proxy = containers("proxy")[0]
    before = kilobytes_in(proxy)
    host = {"Content-Type": "application/x-www-form-urlencoded"}
    ten = b"a=" + b"b" * (10 * 1024 * 1024)
    pieces = [b"c" * 65536] * 160
    for path in ["/admin/login", "/", "/up", "/admin/media/bulk", "/admin/media/upload/", "/admin/media/upload/x",
                 "/admin/upload", "/admin/media/new/upload", "/nowhere"]:
        status, _ = raw("POST", path, host, ten)
        check(scenario, f"10 MB sent to {path}, its length said", status, 413)
        check(scenario, f"{path}: what the load balancer holds afterwards, in kilobytes over before", kept_over(proxy, before), 0)
        # The same with no length said: handed on as it arrives, and refused by whoever
        # finds it too long or not theirs to take, the application or the load balancer.
        status, _ = raw("POST", path, host, chunks=pieces)
        holds(scenario, f"10 MB sent to {path} in pieces, no length said, is not taken",
              not isinstance(status, int) or status >= 400, str(status))
        check(scenario, f"{path}, in pieces: what the load balancer holds afterwards, in kilobytes over before",
              kept_over(proxy, before), 0)
    # A form the size of the admin's own is handed on.
    status, _ = raw("POST", "/admin/login", host, b"email=nobody%40example.test&password=" + b"x" * 2000)
    holds(scenario, "a form of two kilobytes is handed on", status not in (413, 502), str(status))
    # At the address for uploads a stranger's 10 MB is handed on as it arrives, refused by the
    # admin without being read, and written nowhere: not here, and not in a copy.
    body, kind = multipart("stranger.pdf", b"%PDF-1.4\n" + b"\n" * (10 * 1024 * 1024))
    status, headers = raw("POST", "/admin/media/upload", {"Content-Type": kind}, body)
    holds(scenario, "a stranger's upload is refused", status != 201 and status != 413, str(status))
    check(scenario, "what the load balancer holds after a stranger's upload, in kilobytes over before", kept_over(proxy, before), 0)
    for container in containers("web"):
        check(scenario, "what a web copy holds after a stranger's upload: its files, and its kilobytes",
              (files_in(container), kept_over(container, 0)), ([], 0))


def the_load_balancer_names_no_copy():
    """Nothing a visitor is answered says where a copy is: no header carries an address of the
    network the copies are on, a copy's name there, or a header that is the test's alone."""
    scenario = "what an answer says of the copies"
    inside = {BALANCER}
    for service in ["web", "worker", "proxy"]:
        for container in containers(service):
            inside |= {address(container), container[:12], docker("inspect", "--format", "{{.Name}}", container).stdout.strip().lstrip("/")}
    answers = [("a page", raw("GET", "/", {})), ("the health check", raw("GET", "/up", {})),
               ("the sign-in page", raw("GET", "/admin/login", {})),
               ("the library, asked by a stranger", raw("GET", "/admin/media", {})),
               ("an address nothing answers at", raw("GET", "/nowhere", {})),
               ("a refused upload", raw("POST", "/admin/media/upload", {"Content-Type": "multipart/form-data; boundary=x"}, b"--x--\r\n")),
               ("a body the load balancer refuses", raw("POST", "/admin/login", {}, b"a" * (128 * 1024)))]
    for what, (status, headers) in answers:
        holds(scenario, f"{what} was answered", isinstance(status, int), str(status))
        said = " ".join(f"{name}: {value}" for name, value in headers.items())
        named = sorted(word for word in inside if word and word in said)
        check(scenario, f"{what}: what its headers name of the stack", (named, re.findall(r"\b172\.31\.96\.\d+\b", said)), ([], []))
        check(scenario, f"{what}: headers that name a copy", [name for name in headers if name.lower() in ("x-copy", "x-upstream", "x-served-by", "x-backend", "via")], [])


def tmp_of(container):
    """A web copy's temporary folder as its file system counts it: how many kilobytes it has
    room for, and how many it holds."""
    said = docker("exec", container, "df", "-k", "/tmp").stdout.splitlines()[-1].split()
    return int(said[1]), int(said[2])


def kept_up(session, name, content, until_then):
    """Sends an upload and keeps its connection up: everything but its last 64 kB at once, the
    rest at `until_then`, unless it has been answered by then. Answers with the status."""
    body, kind = multipart(name, content)
    connection = http.client.HTTPConnection("127.0.0.1", 8961, timeout=120)
    try:
        connection.putrequest("POST", "/admin/media/upload")
        for key, value in {"Content-Type": kind, "Content-Length": str(len(body)), "Accept": "application/json",
                           "Origin": BASE, "Sec-Fetch-Site": "same-origin",
                           "Cookie": "; ".join(f"{cookie.name}={cookie.value}" for cookie in session.jar)}.items():
            connection.putheader(key, value)
        connection.endheaders()
        connection.send(body[:-65536])
        answered = False
        while not answered and time.time() < until_then:
            answered = bool(select.select([connection.sock], [], [], 0.2)[0])
        if not answered:
            connection.send(body[-65536:])
        taken = connection.getresponse()
        taken.read()
        return taken.status
    except (OSError, http.client.HTTPException) as error:
        return type(error).__name__
    finally:
        connection.close()


def one_persons_uploads_hold_no_more_than_their_places(art):
    """An upload holds its file in a copy's temporary folder while it is on its way, so the
    admin counts uploads at the door: two a person, four a copy. One author sends 24 uploads of
    10 MB at once, then keeps twenty connections up for 25 seconds, each with an upload that is
    all but there, and keeps further uploads of 10 MB coming all that time, while an editor
    uploads files of 3 MB as the admin's page does. The copies' temporary folders never hold
    more than the README's sum.

    An upload that finds no place is answered 429 at once, and the copy closes with the body
    unread: nothing waits for a body that will not be taken. The load balancer is still handing
    that body on, and now and then it loses the answer and says 502 in its place. So the author
    is answered 201, 429, or a 502 that the load balancer's own log has a line for: never a 500,
    never an error of a copy's. The editor's uploads are sent as the page sends them, again
    after a 429 or a 502, six tries at the most, and each is taken. No copy is taken out.

    What is stored is bounded, since the test's store keeps its files in memory: the uploads
    that keep coming find every place of the author's taken by the connections kept up, so
    none of them is stored."""
    scenario = "uploads on their way"
    eve = sign_in("editor@example.test")
    big = b"%PDF-1.4\n" + b"\n" * (10 * 1024 * 1024 - 15) + b"%%EOF\n"
    honest = b"%PDF-1.4\n" + b"\n" * (3 * 1024 * 1024) + b"%%EOF\n"
    copies = containers("web")
    room = {copy: tmp_of(copy)[0] for copy in copies}
    check(scenario, "a copy's temporary folder, in megabytes", sorted(size // 1024 for size in room.values()), [TMP] * 2)
    fullest = {copy: 0 for copy in copies}
    over = threading.Event()

    def watch():
        while not over.is_set():
            for copy in copies:
                fullest[copy] = max(fullest[copy], tmp_of(copy)[1])
            time.sleep(0.1)

    def told(session, name, content):
        try:
            return upload_once(session, name, content, timeout=180).status
        except (OSError, http.client.HTTPException) as error:
            return type(error).__name__

    tries = []

    def as_the_page(session, name, content):
        try:
            answer = upload(session, name, content, timeout=180)
            tries.append(answer.tries)
            return answer.status
        except (OSError, http.client.HTTPException) as error:
            return type(error).__name__

    watching = threading.Thread(target=watch, daemon=True)
    watching.start()
    began = time.time()
    proxy = containers("proxy")[0]
    authors, editors = [], []
    # Twenty-four at once.
    flood = [threading.Thread(target=lambda n=number: authors.append(told(art, f"Flood {n}.pdf", big)), daemon=True)
             for number in range(24)]
    for sender in flood:
        sender.start()
    while any(sender.is_alive() for sender in flood):
        editors.append(as_the_page(eve, "Honest meanwhile.pdf", honest))
        time.sleep(0.5)
    for sender in flood:
        sender.join(timeout=200)
    at_once = list(authors)
    # Twenty connections kept up for 25 seconds, each holding an upload that is all but there.
    until_then = time.time() + 25
    kept = [threading.Thread(target=lambda n=number: authors.append(kept_up(art, f"Kept up {n}.pdf", big, until_then)),
                             daemon=True) for number in range(20)]
    for sender in kept:
        sender.start()
    # Once the connections kept up hold the author's places in both copies, four senders keep
    # whole uploads of 10 MB coming, one after another, until a second before the end.
    time.sleep(2)
    coming = []

    def keep_coming(number):
        # None of these is taken while the places are held. Should some be all the same (a
        # proxy that holds the kept-up uploads back holds no place for them), the senders stop
        # after a few: the test's store keeps its files in memory.
        while time.time() < until_then - 1 and coming.count(201) < 8:
            coming.append(told(art, f"Coming {number}.pdf", big))
            time.sleep(0.2)

    more = [threading.Thread(target=keep_coming, args=(number,), daemon=True) for number in range(4)]
    for sender in more:
        sender.start()
    while time.time() < until_then:
        editors.append(as_the_page(eve, "Honest meanwhile.pdf", honest))
        time.sleep(1)
    for sender in kept + more:
        sender.join(timeout=200)
    authors += coming
    over.set()
    watching.join(timeout=10)
    count = lambda answers: {status: answers.count(status) for status in sorted(set(answers), key=str)}
    # What the load balancer wrote into its own log about an upload it could not hand on to the
    # end: a line for each answer of its own.
    lost = [line for line in logged(proxy, began).splitlines() if "upstream" in line and "/admin/media/upload" in line]
    holds(scenario, "the author was taken (201), told to come back (429) or told 502 by the load balancer, every time",
          set(authors) <= {201, 429, 502}, str(count(authors)))
    holds(scenario, "each 502 is the load balancer's own: its log has a line for it",
          authors.count(502) <= len(lost), f"{authors.count(502)} answers, {len(lost)} lines")
    holds(scenario, "of 24 at once, some were taken and most were turned away",
          at_once.count(201) >= 2 and at_once.count(429) + at_once.count(502) >= 12, str(count(at_once)))
    # Two places a person in each of two copies: at most four connections hold an upload.
    turned_away = authors[len(at_once):len(at_once) + 20]
    holds(scenario, "of the twenty connections kept up, sixteen or more were turned away",
          turned_away.count(429) + turned_away.count(502) >= 16, str(count(turned_away)))
    # How many were sent in the time is the machine's pace: 200 and more of the author's that kept
    # coming and 20 to 22 of the editor's in most runs, 32 and 10 in one beside other work. A few
    # of each are asked, so that a busy machine does not fail the test.
    holds(scenario, "the uploads that kept coming were each turned away",
          len(coming) >= 8 and set(coming) <= {429, 502}, str(count(coming)))
    holds(scenario, "the editor's uploads, sent as the page sends them, were each taken within its six tries",
          len(editors) >= 4 and set(editors) == {201}, str(count(editors)))
    check(scenario, "how many web copies run afterwards", len(containers("web")), 2)
    check(scenario, "a visitor's page afterwards", call(client(), "GET", "/up").status, 200)
    for copy in copies:
        said = [line for line in logged(copy, began).splitlines() if "ERROR" in line]
        check(scenario, "errors a copy wrote into its log meanwhile", said[:2], [])
    for copy in copies:
        holds(scenario, "a copy's temporary folder never held more than the README's sum",
              20 * 1024 <= fullest[copy] <= TMP_SUM_KB and fullest[copy] < room[copy], f"{fullest[copy]} kB of {room[copy]}")
    print(f"The copies' temporary folders at their fullest: {sorted(fullest.values())} kB of {sorted(room.values())}; "
          f"the author: {count(authors)}; the editor: {count(editors)}, and how many tries they took: {count(tries)}.")
    # Afterwards the editor's upload is taken at the first try, and the folders are empty.
    check(scenario, "the editor's upload afterwards, at the first try", told(eve, "Honest afterwards.pdf", honest), 201)
    for copy in copies:
        check(scenario, "a copy's temporary folder afterwards, in kilobytes", kept_over(copy, 0), 0)
    # What was sent is deleted again: the store of the test keeps its files in memory.
    sent = sql("select id from media_items where title like 'Flood %' or title like 'Kept up %' or "
               "title like 'Coming %' or title like 'Honest %'").split()
    for start in range(0, len(sent), 20):
        deleted = call(eve, "POST", "/admin/media/bulk", [("action", "delete")] + [("ids[]", key) for key in sent[start:start + 20]])
        holds(scenario, "the uploads are deleted again", deleted.status in (302, 303), str(deleted.status))
    until(f"{scenario}: the worker removed their files", lambda: sql("select count(*) from jobs") == "0", seconds=300)
    check(scenario, "work that failed", sql("select count(*) from failed_jobs"), "0")


def a_strangers_form_with_a_file_is_written_nowhere():
    """A form with a file in it is read only for a request whose header proves where it comes
    from, and at the address for uploads only for someone who may upload. A stranger sends
    such a form with a token that is nobody's, to the address with a slash after it, and with
    the token any visitor is given: while half of it has arrived, and afterwards, no copy's
    temporary folder holds anything of it. Through the load balancer, and at each copy's own
    address, where no proxy stands in front."""
    scenario = "a stranger's form with a file"
    copies = containers("web")
    began = time.time()
    doors = [("through the load balancer", 8961)] + [(f"at the copy on {own_address(copy)[-4:]}", int(own_address(copy)[-4:]))
                                                     for copy in copies]
    for label, size in [("256 kB", 256 * 1024), ("10 MB", 10 * 1024 * 1024)]:
        body, kind = multipart("stranger.pdf", b"%PDF-1.4\n" + b"\n" * size)
        for door, port in doors:
            # A visitor's own session and its token, as anyone is given who asks for the sign-in page.
            guest = client()
            call(guest, "GET", "/admin/login", at=f"http://127.0.0.1:{port}")
            token = urllib.parse.unquote(next((cookie.value for cookie in guest.jar if cookie.name == "XSRF-TOKEN"), ""))
            cookies = "; ".join(f"{cookie.name}={cookie.value}" for cookie in guest.jar)
            holds(scenario, f"{door}: a visitor is given a token", bool(token) and bool(cookies))
            for what, path, headers in [
                ("a token that is nobody's", "/admin/media/upload", {"X-CSRF-TOKEN": "made-up", "X-XSRF-TOKEN": "made-up"}),
                ("a token that is nobody's, and a slash after the address", "/admin/media/upload/", {"X-CSRF-TOKEN": "made-up"}),
                ("a visitor's own token", "/admin/media/upload", {"X-XSRF-TOKEN": token, "Cookie": cookies}),
                ("a visitor's own token, and a slash after the address", "/admin/media/upload/",
                 {"X-XSRF-TOKEN": token, "Cookie": cookies}),
                ("a browser's word that it comes from this site", "/admin/media/upload", {"Sec-Fetch-Site": "same-origin"}),
            ]:
                seen, answer = half_sent(path, dict(headers, **{"Content-Type": kind}), body,
                                         lambda: [tmp_of(copy)[1] for copy in copies], port=port, wait=0.4)
                said = answer.status if answer is not None else "closed"
                # A copy refuses such a form before it has arrived, and closes. Through the load
                # balancer that answer is sometimes lost, and the load balancer says 502 itself
                # (see `one_persons_uploads_hold_no_more_than_their_places`). A copy never does.
                lost = said == 502 and port == 8961 and "nginx" in answer.headers.get("Server", "")
                holds(scenario, f"{label}, {what}, {door}: it is not taken, and no copy fails",
                      said not in (200, 201, 500, 502) or lost, str(said))
                check(scenario, f"{label}, {what}, {door}: kilobytes in the copies' temporary folders while it arrives",
                      seen, [0] * len(copies))
    for copy in copies:
        check(scenario, "a copy's temporary folder afterwards, in kilobytes", kept_over(copy, 0), 0)
        said = [line for line in logged(copy, began).splitlines() if "ERROR" in line]
        check(scenario, "errors a copy wrote into its log meanwhile", said[:2], [])
    check(scenario, "items a stranger left", sql("select count(*) from media_items where title like 'stranger%'"), "0")


def the_admins_pages_name_the_folder_pictures_come_from():
    """The library's files lie in a bucket that is addressed by a path, on a host that is every
    bucket's. The admin's policy names this application's own folder of it for pictures, and
    not the host."""
    scenario = "where pictures come from"
    for copy in COPIES:
        answer = call(client(), "GET", "/admin/login", at=copy)
        policy = answer.headers.get("Content-Security-Policy", "")
        pictures = next((part.strip() for part in policy.split(";") if part.strip().startswith("img-src")), "")
        check(scenario, f"what the copy at {copy} lets pictures come from", pictures, f"img-src 'self' data: {FOLDER}")
        check(scenario, f"addresses in the policy of the copy at {copy}", re.findall(r"https?://[^\s;]+", policy), [FOLDER])


def a_file_as_large_as_the_library_takes_goes_through(art):
    scenario = "a large file"
    proxy = containers("proxy")[0]
    sent = b"%PDF-1.4\n" + b"\n" * (9 * 1024 * 1024) + b"%%EOF\n"
    before = kilobytes_in(proxy)
    # The look itself is tried first: it sees a file that is written to after its name is gone.
    seen = a_file_without_a_name_is_seen(proxy) - before
    holds(scenario, "a file without a name in the load balancer's folder is seen by the look", 256 <= seen <= 300, f"{seen} kB")
    check(scenario, "what the load balancer holds when that file is closed, in kilobytes over before", kept_over(proxy, before), 0)
    # The upload, sent in two halves, with the same look between them: it is handed on as it
    # arrives, so while it is on its way the load balancer holds nothing of it.
    body, kind = multipart("Nine Megabytes.pdf", sent)
    seen, answer = half_sent("/admin/media/upload",
                             {"Content-Type": kind, "Accept": "application/json", "Origin": BASE, "Sec-Fetch-Site": "same-origin",
                              "Cookie": "; ".join(f"{cookie.name}={cookie.value}" for cookie in art.jar)}, body,
                             lambda: kilobytes_in(proxy) - before)
    holds(scenario, "the load balancer holds nothing of an upload that is on its way", seen <= 64, f"{seen} kB of {len(body) // 2048} sent")
    check(scenario, "an author's upload of 9 MB through the load balancer", answer.status, 201)
    if answer.status == 201:
        status, kind, body = fetched(answer.json()["row"]["file"]["url"])
        check(scenario, "the file, fetched from the store", (status, kind, len(body)), (200, "application/pdf", len(sent)))
    check(scenario, "what the load balancer holds afterwards, in kilobytes over before", kept_over(proxy, before), 0)
    for container in containers("web"):
        check(scenario, "what a web copy holds afterwards: its files, and its kilobytes",
              (files_in(container), kept_over(container, 0)), ([], 0))


def clients_of_refused_sign_ins():
    """Whom each copy wrote down as the client of each sign-in it refused, so far."""
    found = {}
    for container in containers("web"):
        found[container] = []
        for line in logged(container, 0).splitlines():
            if "sign-in refused" in line:
                found[container] += re.findall(r"client\W+((?:\d{1,3}\.){3}\d{1,3})", line)
    return found


def since_then(before):
    """The clients of the sign-ins refused since `before` was read."""
    now = clients_of_refused_sign_ins()
    return [client for container, clients in now.items() for client in clients[len(before.get(container, [])):]]


def from_the_network(*arguments):
    """Sends one request from a visitor on the stack's own network: a container of this run that
    has the address VISITOR there, and is gone when it has asked."""
    done = docker("run", "--rm", "--network", "media-tests_default", "--ip", VISITOR, "--label", RUN_LABEL,
                  "--read-only", "--cap-drop", "ALL", "--entrypoint", "curl", "nginx:1.29-alpine", "-q", "-sS",
                  "-o", "/dev/null", "-w", "%{http_code}", "--max-time", "20", *arguments, check_status=False)
    # A refused sign-in is sent back to its own page. The answer is not followed: a program that
    # sends the form again to where it is sent would be counted for each time.
    return (done.stdout + done.stderr).strip()


def the_copies_know_who_a_visitor_is():
    """The copies sit behind the load balancer and are told its address, and no other, as the one
    whose word about a visitor counts. So a visitor is known by their own address: a count of
    wrong passwords is theirs, and not everyone's."""
    scenario = "the visitor's address"
    stack = {address(container) for service in ["web", "worker", "proxy"] for container in containers(service)}
    check(scenario, "the load balancer's address", address(containers("proxy")[0]), BALANCER)
    # Each copy said at start whose word about a visitor it believes: the load balancer's, once.
    for container in containers("web"):
        said = [line for line in logged(container, 0).splitlines() if "about who a visitor is" in line]
        check(scenario, "how often a copy said at start whom it believes", len(said), 1)
        named = re.findall(r"(?:\d{1,3}\.){3}\d{1,3}(?:/\d+)?|\*|::", said[0].split("visitor is", 1)[-1]) if said else []
        check(scenario, "whom a copy believes", named, [BALANCER])
    # A copy answers to the site's own name alone: the load balancer has to hand on the one the
    # visitor's browser used, and not ask for the site by the name it knows the copies by.
    port = int(COPIES[0].rsplit(":", 1)[1])
    for name, wanted in (("127.0.0.1:8961", 200), ("web", 400)):
        check(scenario, f"a page asked of a copy as {name}", raw("GET", "/admin/login", {"Host": name}, port=port)[0], wanted)
    form = "email=visitor%40example.test&password=wrong-on-purpose"

    # From this machine, through the load balancer, saying to be someone else on the way.
    before = clients_of_refused_sign_ins()
    session = client()
    call(session, "GET", "/admin/login")
    request = urllib.request.Request(BASE + "/admin/login", data=form.encode(), method="POST")
    request.add_header("X-Forwarded-For", "203.0.113.7")
    request.add_header("Forwarded", "for=203.0.113.7")
    send(session, request)
    seen = since_then(before)
    check(scenario, "refused sign-ins the copies wrote down", len(seen), 1)
    holds(scenario, "the client is not the load balancer, nor anything of the stack", not (set(seen) & stack), str(seen))
    holds(scenario, "nor who the visitor said they were", "203.0.113.7" not in seen, str(seen))

    # From an address of the stack's own network, through the load balancer: that address.
    before = clients_of_refused_sign_ins()
    # Under the site's own name, as a visitor's browser asks: the application answers to no other.
    headers = ["--header", "Host: 127.0.0.1:8961", "--header", f"Origin: {BASE}", "--header",
               "Sec-Fetch-Site: same-origin", "--data", form]
    said = from_the_network("--header", "X-Forwarded-For: 203.0.113.8", *headers,
                            f"http://{BALANCER}:8080/admin/login")
    check(scenario, "what a sign-in sent through the load balancer is answered", said[:120], "302")
    check(scenario, "the client of a sign-in sent through the load balancer", since_then(before), [VISITOR])

    # From the same address straight to a copy, with a word about the visitor that only the
    # load balancer may give: it is not believed, though it comes from the stack's own network.
    before = clients_of_refused_sign_ins()
    copy = address(containers("web")[0])
    said = from_the_network("--header", "X-Forwarded-For: 203.0.113.9", *headers,
                            f"http://{copy}:8000/admin/login")
    check(scenario, "what a sign-in sent past the load balancer is answered", said[:120], "302")
    check(scenario, "the client of a sign-in sent past the load balancer with a forged word", since_then(before), [VISITOR])


def passwords_are_stored_at_the_cost_the_framework_sets():
    """Nothing in the example lowers what a stored password costs to guess."""
    scenario = "stored passwords"
    # The cost is the two digits after `$2y$`; nothing else of a hash leaves the database.
    lowest = sql("select min(cast(substr(password, 5, 2) as integer)) from accounts where password like '$2_$__$%'")
    others = sql("select count(*) from accounts where password not like '$2_$__$%'")
    check(scenario, "accounts whose password is stored some other way", others, "0")
    holds(scenario, "the lowest cost of a stored password is the framework's own or more", lowest.isdigit() and int(lowest) >= 12, lowest)


# What the README's "Sizes" says of a worker's memory, in megabytes: the most that was measured,
# and what to give a worker. The example (compose.yml) holds its worker to the second.
MEASURED = 465
GIVEN = 768
# What the README's "Several copies" says a copy's temporary folder has to hold, and what the
# example gives it, in megabytes: the places for uploads on their way (4), times the largest
# file (10 MB), twice over, and room to spare. The sum itself, in kilobytes: 4 x 2 x 10 MB and
# 64 kB for each upload's form.
TMP = 96
TMP_SUM_KB = 4 * 2 * 10 * 1024 + 4 * 64


def the_worker_makes_the_sizes_of_the_largest_pictures_within_its_memory(art):
    """The worker is held to the memory the README names for it. The pictures that take a worker
    the most, at the largest the library lets in, each get their sizes there, and the worker is
    not killed."""
    scenario = "the worker's memory"
    worker = containers("worker")[0]
    limit = json.loads(docker("inspect", worker).stdout)[0]["HostConfig"]["Memory"]
    check(scenario, "the worker's memory limit, in megabytes", limit // (1024 * 1024), GIVEN)
    largest = [
        # A progressive JPEG of four channels, as a printer's picture has them: the heaviest kind.
        ("Largest Print.jpg", jpeg_of(6324, 6324, 4, progressive=True)),
        # Eight bits and what shows through, at every pixel the library takes.
        ("Largest Clear.png", png_of(6324, 6324, 8, 6)),
        # Sixteen bits a channel, at the two thirds of the pixels the library takes of it.
        ("Largest Deep.png", png_of(5163, 5163, 16, 2)),
    ]
    for name, sent in largest:
        answer = upload(art, name, sent, timeout=120)
        check(scenario, f"{name}: the upload", answer.status, 201)
        if answer.status != 201:
            continue
        item = answer.json()["row"]["id"]

        def sized():
            found = [row for row in rows_of(art, "?s=Largest") if row["id"] == item]
            return found and len(found[0]["file"]["sizes"]) == 3

        until(f"{scenario}: {name} got its three sizes", sized, seconds=240)
    state = json.loads(docker("inspect", worker).stdout)[0]
    check(scenario, "the worker is still the one that started", containers("worker"), [worker])
    check(scenario, "the worker was killed for its memory", state["State"]["OOMKilled"], False)
    check(scenario, "how often the worker was started again", state["RestartCount"], 0)
    check(scenario, "work that failed", sql("select count(*) from failed_jobs"), "0")
    # What the kernel counted for the worker at its fullest. These pictures were the heavy ones
    # (the heaviest alone takes over 400 MB), and took no more than the README says was measured.
    counted = docker("exec", worker, "cat", "/sys/fs/cgroup/memory.peak", check_status=False).stdout.strip()
    peak = int(counted) // (1024 * 1024) if counted.isdigit() else 0
    holds(scenario, f"the worker's memory at its fullest is between 400 MB and the {MEASURED} MB the README names, with a tenth over",
          400 <= peak <= MEASURED * 11 // 10, f"{peak} MB")
    print(f"The worker's memory at its fullest, for the three heaviest kinds of picture: {peak} MB of {GIVEN}.")
    # One sixteen-bit picture more than the library takes is refused at the door, and says why.
    refused = upload(art, "Too Deep.png", png_of(6324, 3163, 16, 6), timeout=120)
    check(scenario, "a picture of sixteen bits over half the pixels", refused.status, 422)


def a_deleted_file_does_not_wait_behind_pictures(art):
    """Sizes wait on a queue of their own, which the worker takes last: a file someone deletes
    is gone from the store while another person's pictures still wait, and the application's
    own queued work is run while they still wait."""
    scenario = "a deletion and many pictures"
    eve = sign_in("editor@example.test")
    doomed = upload(eve, "Doomed.pdf", b"%PDF-1.4\n%%EOF\n")
    check(scenario, "the upload of the file to delete", doomed.status, 201)
    if doomed.status != 201:
        return
    row = doomed.json()["row"]
    check(scenario, "the file, before", fetched(row["file"]["url"])[0], 200)
    # Twelve pictures of forty megapixels: 36 sizes, about a second of work each. Four people
    # send three each, one after another: a person has two places among the uploads on their way.
    picture = png_of(6324, 6324)
    people = [art, sign_in("author2@example.test"), sign_in("admin@example.test"), sign_in("editor@example.test")]
    senders = [threading.Thread(target=lambda person=person, n=number: [
                   upload(person, f"Waiting {n} {turn}.png", picture, timeout=120) for turn in range(3)])
               for number, person in enumerate(people)]
    for sender in senders:
        sender.start()
    for sender in senders:
        sender.join()
    waiting = int(sql("select count(*) from jobs where queue = 'media-sizes'") or 0)
    holds(scenario, "many sizes wait", waiting >= 18, str(waiting))
    deleted = call(eve, "POST", "/admin/media/bulk", [("action", "delete"), ("ids[]", row["id"])])
    holds(scenario, "the file is deleted", deleted.status in (302, 303), str(deleted.status))
    gone = until(f"{scenario}: the deleted file left the store", lambda: fetched(row["file"]["url"])[0] in (403, 404), seconds=45)
    still = int(sql("select count(*) from jobs where queue = 'media-sizes'") or 0)
    holds(scenario, "sizes were still waiting when it had gone", bool(gone) and still >= waiting - 8, f"{still} of {waiting}")
    # The application's own queued work, its mail and its notices, is on `default`, which the
    # worker takes before the sizes. A job of the application's own stands in: a copy of the
    # newest size that waits, put on `default` by the test's own hand.
    before = int(sql("select count(*) from jobs where queue = 'media-sizes'") or 0)
    sql("insert into jobs (queue, payload, attempts, available_at, created_at) select 'default', payload, 0, "
        "available_at, created_at from jobs where queue = 'media-sizes' order by id desc limit 1")
    ran = until(f"{scenario}: the application's own job was run",
                lambda: sql("select count(*) from jobs where queue = 'default'") == "0", seconds=45)
    still = int(sql("select count(*) from jobs where queue = 'media-sizes'") or 0)
    holds(scenario, "the application's own job was run while sizes still waited",
          bool(ran) and before >= 8 and still >= before - 6, f"{still} of {before}")
    until(f"{scenario}: the worker then made every size", lambda: sql("select count(*) from jobs") == "0", seconds=600)
    check(scenario, "work that failed", sql("select count(*) from failed_jobs"), "0")


def files_under(bucket, folder):
    """How many files a folder of a bucket holds, asked of the store itself."""
    listed = docker("exec", "media-tests-minio-1", "sh", "-c",
                    'MC_HOST_store="http://$MINIO_ROOT_USER:$MINIO_ROOT_PASSWORD@127.0.0.1:9000" '
                    'mc ls --recursive "store/$1/$2/" 2>/dev/null | wc -l', "sh", bucket, folder)
    return int(listed.stdout.strip() or 0)


def an_administrator_chooses_where_files_go_and_both_copies_and_the_worker_follow_at_once(art):
    """Media Settings: a bucket saved through one copy is where the other copy stores the next
    upload and where the worker makes its sizes, and is named for pictures by the next document
    of a library page from either copy, with no request in between; a file stays where it was
    stored when new files go to a second bucket; a copy that is started again names what it
    named, and the sign-in page what it named with no place at all; a place that took files is
    not removed; and the keys are in no container's log."""
    scenario = "media settings"
    key, secret = os.environ.get("MEDIA_TEST_STORE_KEY", ""), os.environ.get("MEDIA_TEST_STORE_SECRET", "")
    if not key or not secret:
        wrong.append(f"{scenario}: the store's key and secret are not in the environment")
        return
    # Inside the stack the store is `minio:9000`: whoever runs it named that service as their
    # own (MEDIA_STORAGE_TRUSTED). This machine reaches the same store on its own port.
    inside, folder, since = "http://minio:9000", f"{RUN}-settings", int(time.time())
    here = lambda address: address.replace(inside, STORE)

    def bucket(name, endpoint=inside, public="", typed_key=key, typed_secret=secret):
        return {"values[service]": "other", "values[bucket]": name, "values[region]": "",
                "values[endpoint]": endpoint, "values[path_style]": "1", "values[folder]": folder,
                "values[public_url]": public, "values[key_id]": json.dumps(typed_key),
                "values[secret]": json.dumps(typed_secret), "values[use_now]": "1"}

    def said(session, path="/admin/media-settings/new", at=None):
        props = call(session, "GET", path, inertia=True, at=at).props()
        return json.dumps(props.get("errors")) + json.dumps(props["admin"].get("notice"))

    # Who is not an administrator reaches nothing of it, at either copy.
    for copy in COPIES:
        check(scenario, f"an author's look at the screen at {copy}",
              call(art, "GET", "/admin/media-settings", inertia=True, at=copy).status, 403)
        check(scenario, f"an author's bucket at {copy}",
              call(art, "POST", "/admin/media-settings", bucket("media-tests"), at=copy).status, 403)
    ada = sign_in("admin@example.test")

    def pictures_from(answer):
        policy = answer.headers.get("Content-Security-Policy", "")
        named = next((part.strip() for part in policy.split(";") if part.strip().startswith("img-src")), "")
        return sorted(source for source in named.split() if source.startswith("http"))

    # What each copy's sign-in page names with no place saved: the environment's folder alone.
    sign_in_before = {copy: call(client(), "GET", "/admin/login", at=copy).headers.get("Content-Security-Policy", "")
                      for copy in COPIES}

    # A name that is written as one of the internet's and leads into the stack's own network
    # (the load balancer's, by its other name there) is refused when it is looked up.
    refused = call(ada, "POST", "/admin/media-settings", bucket("media-tests", endpoint="https://storage.inside.example"),
                   at=COPIES[0])
    holds(scenario, "a name that leads inside is refused, in the words a name that stands for nothing is",
          "could not be looked up, or it does not lead to the internet" in said(ada, at=COPIES[0]),
          said(ada, at=COPIES[0])[:300])
    # So is the store by its address, and by a service nobody named. A host written as a number
    # is told that first, whatever it begins with.
    for endpoint, words in (("http://172.31.96.10", "by a name"),
                            ("https://172.31.96.10", "by a name"),
                            ("http://minio:9001", "has to begin with https://"),
                            ("https://minio", "by a name")):
        call(ada, "POST", "/admin/media-settings", bucket("media-tests", endpoint=endpoint), at=COPIES[0])
        holds(scenario, f"{endpoint} is refused", words in said(ada, at=COPIES[0]), said(ada, at=COPIES[0])[:300])
    # A wrong secret is not saved.
    call(ada, "POST", "/admin/media-settings", bucket("media-tests", typed_secret="not-the-secret-at-all"), at=COPIES[0])
    holds(scenario, "a wrong secret fails the test's first step", "failed at its first step" in said(ada, at=COPIES[0]))
    check(scenario, "places saved by refused forms", sql("select count(*) from media_storage"), "0")

    # The first bucket, saved through the first copy by the admin's own page.
    saved = call(ada, "POST", "/admin/media-settings", bucket("media-tests"), inertia=True, at=COPIES[0])
    check(scenario, "the answer that saved a bucket",
          (saved.status in (302, 303), saved.location.startswith("/admin/media-settings")), (True, True))
    first = sql("select id from media_storage where bucket = 'media-tests'")
    first_folder = f"{inside}/media-tests/{folder}/"
    # No copy was told anything. The next document of a library page names the bucket's folder,
    # from the copy that saved it and from the other, which has answered nothing since.
    for copy in reversed(COPIES):
        check(scenario, f"what a document of the library names at {copy}, right after the bucket was saved",
              pictures_from(call(ada, "GET", "/admin/media", at=copy)), sorted([FOLDER, first_folder]))
    check(scenario, "test files left in the first bucket", files_under("media-tests", folder), 0)

    # At once, the OTHER copy stores the next upload there, and the worker makes its sizes there.
    taken = upload(art, "settings-first.png", png(500, 400), at=COPIES[1])
    check(scenario, "an upload through the other copy", taken.status, 201)
    first_file = taken.json()["row"]["file"]["url"] if taken.status == 201 else ""
    holds(scenario, "it is stored in the bucket that was just saved", first_file.startswith(first_folder), first_file)
    first_item = taken.json()["row"]["id"] if taken.status == 201 else "0"
    check(scenario, "the item says which place holds it",
          sql(f"select storage from media_items where id = {int(first_item)}"), first)
    until("the worker makes the sizes in the first bucket", lambda: files_under("media-tests", folder) == 3)
    check(scenario, "the file as anyone fetches it", fetched(here(first_file))[0], 200)
    # Through the load balancer, which hands on the address the visitor's browser uses: someone
    # who comes to the library from the dashboard is given a whole document of it, and the
    # library asking for itself, by its search or a view, is drawn inside the page that is open.
    came = call(ada, "GET", "/admin/media?mode=list", inertia=True, come_from=BASE + "/admin")
    check(scenario, "what a coming to the library from the dashboard is told", (came.status, came.location),
          (409, "/admin/media?mode=list"))
    itself = call(ada, "GET", "/admin/media?mode=list&s=settings", inertia=True, come_from=BASE + "/admin/media?mode=list")
    check(scenario, "the library's own search, through the load balancer", (itself.status, itself.location), (200, ""))
    # A copy that is not told that address, as one that is asked at its own, takes nobody for the
    # page itself: more documents, and nothing else.
    untold = call(ada, "GET", "/admin/media?mode=list&s=settings", inertia=True, at=COPIES[0],
                  come_from=BASE + "/admin/media?mode=list")
    check(scenario, "the same search at a copy that is not told the browser's address", untold.status, 409)
    # A page that shows nothing of the library names what it named before, at either copy, and
    # so does the sign-in page, to the byte.
    for copy in COPIES:
        check(scenario, f"what a document of the dashboard names at {copy}",
              pictures_from(call(ada, "GET", "/admin", at=copy)), [FOLDER])
        check(scenario, f"the sign-in page's policy at {copy}, with a place saved",
              call(client(), "GET", "/admin/login", at=copy).headers.get("Content-Security-Policy", ""), sign_in_before[copy])

    # The second bucket, saved through the second copy: the first copy stores the next upload there.
    call(ada, "POST", "/admin/media-settings", bucket("media-stack"), inertia=True, at=COPIES[1])
    second = sql("select id from media_storage where bucket = 'media-stack'")
    taken = upload(art, "settings-second.png", png(500, 400), at=COPIES[0])
    second_file = taken.json()["row"]["file"]["url"] if taken.status == 201 else ""
    holds(scenario, "the next upload, through the first copy, is in the second bucket",
          second_file.startswith(f"{inside}/media-stack/{folder}/"), second_file)
    until("the worker makes the sizes in the second bucket", lambda: files_under("media-stack", folder) == 3)
    check(scenario, "the first bucket still holds its file and its sizes", files_under("media-tests", folder), 3)
    check(scenario, "the first file is still served", fetched(here(first_file))[0], 200)
    listed = {row["cells"]["title"]: row["file"]["url"] for row in rows_of(art, "?s=settings-")}
    check(scenario, "both are listed where they are", (listed.get("settings-first"), listed.get("settings-second")),
          (first_file, second_file))
    check(scenario, "how many places take new files", sql("select count(*) from media_storage where current"), "1")
    places = {row["id"]: row["cells"] for row in call(ada, "GET", "/admin/media-settings", inertia=True).props()["rows"]}
    check(scenario, "the screen counts one file in each bucket",
          (places.get(first, {}).get("files"), places.get(second, {}).get("files")), ("1", "1"))

    # A copy that is started again knows what it knew: nothing. It reads nothing of the places
    # when it starts, names both buckets in the next document of a library page, and its sign-in
    # page is what it was with no place at all.
    restarted = containers("web")[0]
    address = own_address(restarted)
    docker("restart", "-t", "20", restarted)
    def up_again():
        try:
            return call(client(), "GET", "/up", at=own_address(restarted)).status == 200
        except (OSError, RuntimeError):
            return False
    until("the copy that was started again answers", up_again)
    check(scenario, "where the copy that was started again answers", own_address(restarted), address)
    check(scenario, "the sign-in page's policy of the copy that was started again",
          call(client(), "GET", "/admin/login", at=address).headers.get("Content-Security-Policy", ""),
          sign_in_before[address])
    check(scenario, "what a document of the library names at the copy that was started again",
          pictures_from(call(ada, "GET", "/admin/media", at=address)),
          sorted([FOLDER, first_folder, f"{inside}/media-stack/{folder}/"]))

    # A file deleted from the library goes from the bucket that holds it.
    call(ada, "POST", "/admin/media/bulk", {"action": "delete", "ids[]": [first_item]})
    until("the worker removes the deleted file from the first bucket", lambda: files_under("media-tests", folder) == 0)
    check(scenario, "the second bucket keeps its own", files_under("media-stack", folder), 3)
    # The first bucket holds nothing now, and took files once: it is not removed.
    call(ada, "POST", "/admin/media-settings/bulk", {"action": "remove", "ids[]": [first]}, at=COPIES[0])
    holds(scenario, "a place that took files is not removed",
          "or ever took them, is not removed" in said(ada, "/admin/media-settings", at=COPIES[0])
          and sql(f"select count(*) from media_storage where id = {int(first)}") == "1",
          said(ada, "/admin/media-settings", at=COPIES[0])[:300])

    # Back to what the environment says: the next upload is in the run's own folder again.
    back = call(ada, "POST", "/admin/media-settings/bulk", {"action": "use", "ids[]": ["environment"]}, at=COPIES[0])
    check(scenario, "choosing the environment again", back.status in (302, 303), True)
    taken = upload(art, "settings-environment.png", png(20, 16), at=COPIES[1])
    last_file = taken.json()["row"]["file"]["url"] if taken.status == 201 else ""
    holds(scenario, "the next upload is where the environment says", last_file.startswith(FOLDER), last_file)

    # Neither the secret nor a typed wrong one is in any container's log, and the log says what was done.
    everything = "".join(logged(container, since) for container in containers("web") + containers("worker"))
    holds(scenario, "the log says a storage was added", "a storage was added" in everything)
    holds(scenario, "the store's secret is in no log", secret not in everything)
    holds(scenario, "a typed secret is in no log", "not-the-secret-at-all" not in everything)

    # What the scenario stored is removed again, through the library.
    left = [row["id"] for row in rows_of(art, "?s=settings-")]
    call(ada, "POST", "/admin/media/bulk", {"action": "delete", "ids[]": left})
    until("the worker removes the scenario's files", lambda: files_under("media-stack", folder) == 0)
    if last_file:
        until("the worker removes the file stored where the environment says", lambda: fetched(last_file)[0] == 404)


def a_private_bucket_is_opened_through_either_copy_and_by_nobody_past_them(art):
    """A closed bucket added through one copy: a file that the other copy stores there is shown with an address on this
    site, which leads any visitor from any copy to one that is signed at that moment. The store gives the file to nobody
    without it. The address is gone from both copies as soon as the file is deleted, and nothing signed is in a log."""
    scenario = "a private bucket"
    key, secret = os.environ.get("MEDIA_TEST_STORE_KEY", ""), os.environ.get("MEDIA_TEST_STORE_SECRET", "")
    if not key or not secret:
        wrong.append(f"{scenario}: the store's key and secret are not in the environment")
        return
    inside, folder, since = "http://minio:9000", f"{RUN}-private", int(time.time())
    host = urllib.parse.urlsplit(inside).netloc

    def from_the_store(address):
        """What the store answers at an address it has inside the stack, whose host the signature is made for."""
        request = urllib.request.Request(address.replace(inside, STORE), method="GET", headers={"Host": host})
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        try:
            answer = opener.open(request, timeout=30)
            return answer.status, answer.read()
        except urllib.error.HTTPError as error:
            return error.code, error.read()

    ada = sign_in("admin@example.test")
    call(ada, "POST", "/admin/media-settings", {
        "values[service]": "other", "values[bucket]": "media-closed", "values[region]": "", "values[endpoint]": inside,
        "values[path_style]": "1", "values[folder]": folder, "values[private]": "1", "values[public_url]": "",
        "values[key_id]": json.dumps(key), "values[secret]": json.dumps(secret), "values[use_now]": "1",
    }, inertia=True, at=COPIES[0])
    check(scenario, "the storage that was added", sql("select bucket, private, current from media_storage where private"),
          "media-closed|t|t")

    picture = png(500, 400)
    taken = upload(art, "private-photo.png", picture, at=COPIES[1])
    check(scenario, "an upload through the other copy", taken.status, 201)
    if taken.status != 201:
        return
    item = taken.json()["row"]["id"]
    until("the worker makes the sizes in the closed bucket", lambda: files_under("media-closed", folder) == 3)
    shown = next(row for row in rows_of(art, "?s=private-") if row["id"] == item)["file"]
    addresses = [shown["url"]] + [size["url"] for size in shown.get("sizes", [])]
    check(scenario, "how many addresses the file is shown with", len(addresses), 3)
    for address in addresses:
        holds(scenario, "a file is shown with an address on this site", address.startswith("/media/file-"), address)
    document = call(art, "GET", "/admin/media", at=COPIES[0]).body.decode()
    holds(scenario, "the page holds nothing that is signed", "X-Amz" not in document and key not in document)

    # Any visitor, through the load balancer and at each copy.
    led_to = ""
    for at in [None] + COPIES:
        for address in addresses:
            answer = call(client(), "GET", address, at=at)
            led_to = answer.location
            check(scenario, f"the answer at {at or 'the load balancer'}",
                  (answer.status, answer.headers.get("Cache-Control"), answer.headers.get("Set-Cookie")),
                  (302, "private, max-age=1800", None))
            holds(scenario, "it leads to the closed bucket, signed",
                  led_to.startswith(f"{inside}/media-closed/{folder}/") and "X-Amz-Signature=" in led_to,
                  led_to.split("?")[0])
            status, file = from_the_store(led_to)
            check(scenario, "the file at the signed address", (status, file[:4]), (200, b"\x89PNG"))
        whole = call(client(), "GET", addresses[0], at=at).location
        check(scenario, "the file itself is what was uploaded", measures(from_the_store(whole)[1]), measures(picture))
    check(scenario, "the same without the signature", from_the_store(led_to.split("?")[0])[0], 403)
    # With one character of the uuid changed it is nobody's.
    parts = addresses[0].split("/")
    parts[3] = ("1" if parts[3][0] == "0" else "0") + parts[3][1:]
    guessed = call(client(), "GET", "/".join(parts))
    check(scenario, "an address that is guessed", (guessed.status, guessed.headers.get("Cache-Control")), (404, "no-store"))

    call(ada, "POST", "/admin/media-settings/bulk", {"action": "use", "ids[]": ["environment"]}, at=COPIES[0])
    call(ada, "POST", "/admin/media/bulk", {"action": "delete", "ids[]": [item]}, at=COPIES[1])
    for copy in COPIES:
        check(scenario, f"the address at {copy} once the file is deleted",
              call(client(), "GET", addresses[0], at=copy).status, 404)
    until("the worker removes the file from the closed bucket", lambda: files_under("media-closed", folder) == 0)
    everything = "".join(logged(container, since)
                         for container in containers("web") + containers("worker") + containers("proxy"))
    holds(scenario, "the log says a storage was added", "a storage was added" in everything)
    holds(scenario, "nothing signed is in a log", "x-amz-signature" not in everything.lower())
    holds(scenario, "the store's secret is in no log", secret not in everything)


def main():
    passwords_are_stored_at_the_cost_the_framework_sets()
    the_copies_know_who_a_visitor_is()
    art = sign_in("author@example.test")
    first = both_copies_take_uploads_and_show_each_others(art)
    item = the_worker_makes_the_sizes_and_the_store_serves_them(art)
    a_refused_upload_reaches_neither_the_store_nor_the_database(art)
    who_may_not_upload_is_refused_by_both_copies()
    if item:
        a_picture_put_into_a_text_is_shown_to_visitors(art, item)
    refused_uploads_take_no_copy_out()
    the_load_balancer_takes_no_more_than_the_application_does()
    the_load_balancer_keeps_no_body_at_any_address()
    the_load_balancer_names_no_copy()
    the_admins_pages_name_the_folder_pictures_come_from()
    a_strangers_form_with_a_file_is_written_nowhere()
    a_file_as_large_as_the_library_takes_goes_through(art)
    the_worker_makes_the_sizes_of_the_largest_pictures_within_its_memory(art)
    one_persons_uploads_hold_no_more_than_their_places(art)
    a_deleted_file_does_not_wait_behind_pictures(art)
    a_copy_keeps_nothing()
    a_deleted_file_goes_from_the_store(art, first[:3])
    an_administrator_chooses_where_files_go_and_both_copies_and_the_worker_follow_at_once(art)
    a_private_bucket_is_opened_through_either_copy_and_by_nobody_past_them(art)
    one_copy_is_stopped_and_the_other_goes_on(art)

    if wrong:
        print(f"\n{len(wrong)} of {checked} checks failed:")
        for line in wrong:
            print("  " + line)
        sys.exit(1)
    print(f"All {checked} checks passed: two copies and a worker behaved as one would.")


main()
