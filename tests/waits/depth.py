"""How deep a deletion goes, against the site as cargo builds it for development.

`./tests/waits/depth.sh <server>` runs this. It starts the site itself: with the stack a thread
usually has, and with three quarters of it. A thread the site's runtime starts takes its stack from
RUST_MIN_STACK (two megabytes where that is not set), and the thread a console command runs on is
the program's first, whose stack is the limit the program was started under.

Each time:

- the library holds two hundred files, the most one request may name: one of them is saved, and
  all of them are deleted in one request: answered as done, no item left, and the site still
  answers;
- the library holds three hundred files, and Spatie's command for clearing media is run as a
  program of the site, under the same stack: it ends well, and no item and no record is left.

The files are always uploaded to a site that runs with the usual stack: the library's own work on
a deletion is what is asked here. What the admin's own layers take in front of it is not little
in a build without optimisation. Measured on SQLite, the least stack a thread needs, on the
admin's 0.2.0 with its 0.1.1 merged in: 1.2 MB to sign in, for the library's page, a save and a
deletion alike, and 1.36 MB for an upload; built with optimisation, 0.38 and 0.41 MB. (Before the
merge a sign-in took 0.95 MB, and the deletion was run with half a thread's stack.) The command,
which no layer of the admin's stands in front of, runs with half the program's.

With a second argument, a number of bytes, the deletion and the command run with that stack and
no other: how `./tests/waits/depth.sh postgres 786432` looks for the least they need.
"""
import os
import resource
import subprocess
import sys
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import waits as w  # noqa: E402  (reads the same settings; nothing of it runs on being read)

# What a thread of a Rust program takes unless it is told, in bytes.
USUAL = 2 * 1024 * 1024
MOST_IN_ONE_REQUEST = 200
FOR_THE_COMMAND = 300


def environment(stack):
    """What a program of the site is started with: nothing of the shell's but these."""
    told = {"PATH": os.environ.get("PATH", ""), "HOME": os.environ.get("HOME", ""), "E2E_PASSWORD": w.PASSWORD}
    if stack:
        told["RUST_MIN_STACK"] = str(stack)
    return told


def first_threads(part):
    """Sets the stack of the program's first thread to `part` of what this test was started under."""
    def limit():
        soft, hard = resource.getrlimit(resource.RLIMIT_STACK)
        if part and soft != resource.RLIM_INFINITY:
            resource.setrlimit(resource.RLIMIT_STACK, (int(soft * part) // 4096 * 4096, hard))
    return limit


def site(stack, part, *arguments, timeout=600):
    return subprocess.run([w.SITE] + list(arguments), cwd=w.FOLDER, env=environment(stack), capture_output=True,
                          text=True, timeout=timeout, preexec_fn=first_threads(part))


def served(stack, part):
    log = open(os.path.join(w.FOLDER, "site.log"), "a")
    server = subprocess.Popen([w.SITE, "serve", "--host", "127.0.0.1", "--port", "8963"], cwd=w.FOLDER,
                              env=environment(stack), stdout=log, stderr=subprocess.STDOUT,
                              preexec_fn=first_threads(part))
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


def filled(sessions, how_many, mark):
    """Uploads `how_many` small files, a picture among every four, and answers with their keys."""
    keys, lock = [], threading.Lock()

    def sender(session, numbers):
        for number in numbers:
            name, content = (f"Deep {mark} {number}.png", w.png(8 + number % 5, 8)) if number % 4 == 0 else \
                (f"Deep {mark} {number}.pdf", w.PDF)
            for _ in range(20):
                answer = w.upload(session, name, content)
                if answer.status != 429:
                    break
                time.sleep(0.2)
            if answer.status == 201:
                with lock:
                    keys.append(int(answer.json()["row"]["id"]))

    threads = [threading.Thread(target=sender, args=(session, range(start, how_many, len(sessions))), daemon=True)
               for start, session in enumerate(sessions)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join(timeout=600)
    return sorted(keys)


def stopped(server):
    server.terminate()
    try:
        server.wait(timeout=30)
    except subprocess.TimeoutExpired:
        server.kill()


def fill(how_many, mark):
    """Fills the library through a site that runs with the usual stack, and stops that site."""
    server = served(None, None)
    try:
        # Four people who may upload, two uploads each at a time.
        sessions = [w.sign_in(f"{who}@example.test") for who in ("admin", "editor", "author", "author2")]
        return filled(sessions, how_many, mark)
    finally:
        stopped(server)


def a_deletion_of_the_most_files_and_spaties_command(stack, part, said):
    scenario = f"with {said}"
    keys = fill(MOST_IN_ONE_REQUEST, "request")
    w.check(scenario, "files in the library before the deletion", len(keys), MOST_IN_ONE_REQUEST)
    server = served(stack, part)
    try:
        try:
            admin = w.sign_in("admin@example.test")
            # A save first, of a caption and of a title: its task is made on top of everything
            # the admin's own handling of the request has on the stack by then.
            saved = [w.call(admin, "PUT", f"/admin/media/{keys[0]}/edit", form, timeout=60).status
                     for form in ([("values[title]", w.item(keys[0])), ("values[caption]", "A caption")],
                                  [("values[title]", "Renamed")])]
            answer = w.call(admin, "POST", "/admin/media/bulk",
                            [("action", "delete")] + [("ids[]", key) for key in keys], timeout=300)
            status = answer.status
        except (OSError, RuntimeError) as error:
            saved, status = locals().get("saved", type(error).__name__), type(error).__name__
        w.holds(scenario, "a save of a caption and a save of a title are answered as saved",
                saved in ([302, 302], [303, 303]), str(saved))
        w.holds(scenario, f"a deletion of {MOST_IN_ONE_REQUEST} files in one request is answered as done",
                status in (302, 303), str(status))
        w.check(scenario, "items left after it", w.sql("select count(*) from media_items"), "0")
        w.holds(scenario, "the site is still there after it", server.poll() is None)
        try:
            up = w.call(w.client(), "GET", "/up", timeout=10).status
        except OSError as error:
            up = type(error).__name__
        w.check(scenario, "what the site answers after it", up, 200)
    finally:
        stopped(server)
    keys = fill(FOR_THE_COMMAND, "command")
    w.check(scenario, "files in the library before the command", len(keys), FOR_THE_COMMAND)
    done = site(stack, part, "media-library:clear", "media_item", "--force")
    w.check(scenario, "how Spatie's command ended over a library of three hundred",
            (done.returncode, done.stderr.strip()[-160:] if done.returncode else ""), (0, ""))
    w.check(scenario, "items left, and records of their files left, after the command",
            (w.sql("select count(*) from media_items"), w.sql("select count(*) from media where owner_kind = 'media_item'")),
            ("0", "0"))
    with open(os.path.join(w.FOLDER, "site.log")) as log:
        w.holds(scenario, "no thread of the site ran out of stack", "overflowed its stack" not in log.read())


def main():
    once = int(sys.argv[2]) if len(sys.argv) > 2 else None
    for arguments in (["key:generate"], ["migrate:fresh", "--force"], ["e2e:seed"]):
        done = site(None, None, *arguments)
        if done.returncode != 0:
            raise RuntimeError(f"the site's `{arguments[0]}` ended with {done.returncode}: {done.stderr.strip()[-300:]}")
    if once:
        a_deletion_of_the_most_files_and_spaties_command(once, once / USUAL, f"a stack of {once} bytes")
    else:
        a_deletion_of_the_most_files_and_spaties_command(None, None, "the stack a thread usually has")
        a_deletion_of_the_most_files_and_spaties_command(USUAL * 3 // 4, 0.5, "three quarters of the stack a thread usually has")
    if w.wrong:
        print(f"\n{len(w.wrong)} of {w.checked} checks failed on {w.SERVER}:")
        for line in w.wrong:
            print("  " + line)
        with open(os.path.join(w.FOLDER, "site.log")) as log:
            print("".join(log.readlines()[-12:])[:2000])
        sys.exit(1)
    print(f"All {w.checked} checks passed on {w.SERVER}: the largest deletions there are fit a thread's stack, and three quarters of it.")


main()
