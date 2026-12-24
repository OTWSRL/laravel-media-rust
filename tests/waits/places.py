"""The Media Settings screen on a real server: what two administrators do to the places at once,
and what becomes of a change of the places whose sender changes while it waits.

`./tests/waits/places.sh <server>` runs this. The example site keeps its rows in the database
`media_waits` of one of the three servers of tests/databases.yml, and whoever runs it has named
the test servers' store as a service of their own, so a bucket of it can be added on the screen.
A second connection to that database, opened here, holds rows: every change of the places holds
every place first, so a change that is sent while one place is held waits for it, and the server
itself is asked whether it waits. Nothing here sleeps and hopes.

What is asked:

- The same bucket and folder, added by two administrators at the same moment, is one place: one
  row, and one of the two is told so. Twenty times: ten with no place there yet, where nothing
  can be held and the table's own unique column decides, and ten with one there.
- Each change of the places (a bucket added, a bucket changed, a bucket chosen for new files, the
  environment chosen, this server's disk chosen, a bucket removed) waits behind a held place.
  Its sender loses the right to the screen meanwhile: the change is refused and the table is as
  it was. Beside each a control that waited the same way and went through.
- A bucket's form that is saved while someone else's save of the same bucket lands is refused,
  and nothing of it is written over theirs.
- With eleven places there and a twelfth being added, another place is added meanwhile: the one
  that waited is refused, and there are twelve.
- A place whose address fitted beside the others when its form was sent, and no longer fits when
  it is written, since another place's address grew meanwhile, is refused.
- One administrator has two changes of the places on their way, and a third is refused at once,
  whichever change of the places it is.
- A change that waits for longer than the server waits for a row, or than it lets a statement take,
  is answered after that one wait, with words to try again, and the table is as it was.

The store's key and secret come in MEDIA_TEST_STORE_KEY and MEDIA_TEST_STORE_SECRET and the test
accounts' password in WAITS_PASSWORD; none is printed.
"""
import json
import os
import sys
import threading
import time
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import waits as w  # noqa: E402  (reads the same settings; nothing of it runs on being read)

STORE = "http://127.0.0.1:9961"
BUCKET = "media-tests"
FOLDER = os.environ.get("WAITS_BUCKET_FOLDER", "")
KEY, SECRET = os.environ.get("MEDIA_TEST_STORE_KEY", ""), os.environ.get("MEDIA_TEST_STORE_SECRET", "")
if not FOLDER.startswith("places") or not KEY or not SECRET:
    sys.exit("Run this through ./tests/waits/places.sh, which names the bucket's folder and asks for the store's key.")
SETTINGS = "/admin/media-settings"
ADMIN, SECOND = "admin@example.test", "editor@example.test"
TRUE = "true" if w.SERVER == "postgres" else "1"


def typed_again(session, send):
    """Sends a request of the screen, typing the password again when the screen asks for it."""
    answer = send()
    if answer.status in (302, 303) and answer.location.endswith("/confirm"):
        w.call(session, "POST", "/admin/confirm", {"password": w.PASSWORD})
        answer = send()
    return answer


def form_of(folder, use_now, public=""):
    return [("values[service]", "other"), ("values[bucket]", BUCKET), ("values[region]", ""), ("values[endpoint]", STORE),
            ("values[path_style]", "1"), ("values[folder]", folder), ("values[public_url]", public),
            ("values[key_id]", json.dumps(KEY)), ("values[secret]", json.dumps(SECRET)),
            ("values[use_now]", "1" if use_now else "")]


def add(session, folder, use_now=False):
    return typed_again(session, lambda: w.call(session, "POST", SETTINGS, form_of(folder, use_now)))


def change(session, key, public=""):
    form = [("values[path_style]", "1"), ("values[public_url]", public), ("values[key_id]", ""), ("values[secret]", "")]
    return typed_again(session, lambda: w.call(session, "PUT", f"{SETTINGS}/{int(key)}/edit", form))


def act(session, action, keys):
    form = [("action", action)] + [("ids[]", key) for key in keys]
    return typed_again(session, lambda: w.call(session, "POST", f"{SETTINGS}/bulk", form))


def the_disk(session):
    return typed_again(session, lambda: w.call(session, "PUT", f"{SETTINGS}/disk/edit", [("values[confirm]", "1")]))


def said(session):
    """What the last change of this session was told: a refused form's words and an action's."""
    props = w.call(session, "GET", "/admin", inertia=True).json()["props"]
    return json.dumps(props.get("errors")) + " " + json.dumps(props.get("admin", {}).get("notice"))


def place(folder):
    """The key of the place with this folder, or None."""
    found = w.sql(f"select id from media_storage where folder = '{folder}'")
    return int(found) if found else None


def table():
    """The table of places as it is, for comparing before and after."""
    return w.sql("select id, kind, folder, path_style, public_url, served_from, coalesce(current, false), used, "
                 "updated_at from media_storage order by id")


def added(session, folder, use_now=False):
    answer = add(session, folder, use_now)
    key = place(folder)
    if key is None:
        raise RuntimeError(f"the bucket's folder {folder} was not added: {answer.status} {said(session)[:300]}")
    return key


def administrators():
    """The site's administrator, and a second one: the editor, given that role for this test."""
    admin = w.sign_in(ADMIN)
    w.role_of(SECOND, admin, "administrator")
    return admin, w.sign_in(SECOND)


def the_same_place_added_twice_at_once_is_one_place(admin, second):
    for there, how in [(False, "with no place there yet"), (True, "with a place there")]:
        scenario = f"the same place added twice at once, {how}"
        w.sql("delete from media_storage")
        if there:
            added(admin, f"{FOLDER}/there")
        answers = {}
        for round_of in range(10):
            folder = f"{FOLDER}/twin-{int(there)}-{round_of}"
            go = threading.Barrier(2)

            def send(name, session):
                go.wait(timeout=30)
                answers[name] = add(session, folder)

            threads = [threading.Thread(target=send, args=pair, daemon=True) for pair in (("first", admin), ("second", second))]
            for thread in threads:
                thread.start()
            for thread in threads:
                thread.join(timeout=120)
            rows = w.sql(f"select count(*) from media_storage where folder = '{folder}'")
            w.check(scenario, f"round {round_of}: rows for the place", rows, "1")
            w.holds(scenario, f"round {round_of}: both were answered, neither with an error",
                    all(name in answers and answers[name].status in (302, 303) for name in ("first", "second")),
                    str({name: answer.status for name, answer in answers.items()}))
            told = [said(admin), said(second)]
            refused = [words for words in told if "already among the storages" in words or "at the same moment" in words]
            w.holds(scenario, f"round {round_of}: one of the two is told that the place is there, and one that it was added",
                    len(refused) == 1 and sum(1 for words in told if "Storage added" in words) == 1,
                    " | ".join(words[:160] for words in told))
            w.sql(f"delete from media_storage where folder = '{folder}'")
    w.sql("delete from media_storage")


def changes(admin, second):
    """Each change of the places there is: its name, what it needs first, how it is sent, and
    how the table tells that it went through."""
    mark = uuid.uuid4().hex[:6]
    unused, target = f"{FOLDER}/unused-{mark}", f"{FOLDER}/target-{mark}"
    return [
        ("a bucket added", lambda: None,
         lambda: add(second, f"{FOLDER}/new-{mark}"), lambda: place(f"{FOLDER}/new-{mark}") is not None),
        ("a bucket changed", lambda: added(admin, target),
         lambda: change(second, place(target), f"{STORE}/{BUCKET}"),
         lambda: w.sql(f"select public_url from media_storage where folder = '{target}'") == f"{STORE}/{BUCKET}"),
        ("a bucket chosen for new files", lambda: added(admin, target),
         lambda: act(second, "use", [place(target)]),
         lambda: w.sql(f"select count(*) from media_storage where folder = '{target}' and current and used") == "1"),
        ("the environment chosen", lambda: None,
         lambda: act(second, "use", ["environment"]),
         lambda: w.sql("select count(*) from media_storage where current") == "0"),
        ("this server's disk chosen", lambda: None,
         lambda: the_disk(second),
         lambda: w.sql("select count(*) from media_storage where kind = 'disk' and current and used") == "1"),
        ("a bucket removed", lambda: added(admin, unused),
         lambda: act(second, "remove", [place(unused)]), lambda: place(unused) is None),
    ]


def a_change_that_waited_is_refused_once_its_sender_lost_the_right(admin, second):
    for taken_away in (True, False):
        for number in range(6):
            # A table of its own for each: one place that takes new files, which is held.
            w.sql("delete from media_storage")
            base = added(admin, f"{FOLDER}/base-{uuid.uuid4().hex[:6]}", use_now=True)
            name, prepare, send, went_through = changes(admin, second)[number]
            scenario = f"{name}, while " + ("its sender lost the right to the screen" if taken_away else "nothing changed (the control)")
            prepare()
            before_it = table()
            held = w.hold_row("media_storage", base)
            answered = {}
            thread = threading.Thread(target=lambda: answered.update(answer=send()), daemon=True)
            before = w.waiting()
            thread.start()
            waits = w.until_waiting(before + 1, scenario)
            try:
                if waits and taken_away:
                    w.role_of(SECOND, admin, "editor")
            finally:
                held.release()
                thread.join(timeout=120)
            answer = answered.get("answer")
            w.holds(scenario, "the change waited and was answered", waits and answer is not None)
            if taken_away:
                w.check(scenario, "the answer", answer.status if answer else None, 403)
                w.check(scenario, "the table afterwards", table(), before_it)
                w.role_of(SECOND, admin, "administrator")
                second = w.sign_in(SECOND)
            else:
                w.holds(scenario, "it went through", answer is not None and answer.status in (302, 303) and went_through(),
                        f"{answer.status if answer else None} {said(second)[:200]}")
    w.sql("delete from media_storage")
    return second


def a_save_over_someone_elses_is_refused(admin):
    scenario = "a bucket's form saved while someone else's save lands"
    w.sql("delete from media_storage")
    folder = f"{FOLDER}/stale-{uuid.uuid4().hex[:6]}"
    key = added(admin, folder)
    # Someone else's save, as it lands: it holds the row, writes it, and is kept.
    later = ("updated_at + interval '1 second'" if w.SERVER == "postgres" else "date_add(updated_at, interval 1 second)")
    theirs = w.Held(f"select id from media_storage where id = {key} for update",
                    f"update media_storage set updated_at = {later} where id = {key}")
    answered = {}
    thread = threading.Thread(target=lambda: answered.update(answer=change(admin, key, f"{STORE}/{BUCKET}")), daemon=True)
    before = w.waiting()
    thread.start()
    waits = w.until_waiting(before + 1, scenario)
    theirs.release(keep=True)
    thread.join(timeout=120)
    answer = answered.get("answer")
    w.holds(scenario, "the save waited and was answered", waits and answer is not None)
    w.holds(scenario, "it was answered as a form that is refused", answer is not None and answer.status in (302, 303),
            str(answer.status if answer else None))
    w.check(scenario, "what was written of it", w.sql(f"select public_url from media_storage where id = {key}"), "")
    # The control: the same save with nobody else's in between is written.
    again = change(admin, key, f"{STORE}/{BUCKET}")
    w.holds(scenario, "the same save, with nobody else's in between, is written",
            again.status in (302, 303) and w.sql(f"select public_url from media_storage where id = {key}") == f"{STORE}/{BUCKET}",
            said(admin)[:200])
    w.sql("delete from media_storage")


def planted(number, served_from=""):
    """A place as another copy saved it, written into the table: a statement for it."""
    return ("insert into media_storage (kind, service, bucket, region, endpoint, path_style, folder, public_url, "
            "served_from, " + ("\"keys\"" if w.SERVER == "postgres" else "`keys`") + ", what, used, created_at, updated_at) values "
            f"('bucket', 'other', 'planted', 'us-east-1', 'https://storage.example.com', {TRUE}, 'p{number}', '', "
            f"'{served_from}', 'written by another copy', 'https://storage.example.com planted p{number}', {TRUE}, "
            "current_timestamp, current_timestamp)")


def no_more_than_twelve_places_where_it_is_written(admin):
    scenario = "a twelfth place added while another is"
    w.sql("delete from media_storage")
    for number in range(11):
        w.sql(planted(number))
    first = int(w.sql("select min(id) from media_storage"))
    folder = f"{FOLDER}/twelfth-{uuid.uuid4().hex[:6]}"
    # Another administrator's place, as it lands while this one waits: the twelfth.
    theirs = w.Held(f"select id from media_storage where id = {first} for update", planted(11))
    answered = {}
    thread = threading.Thread(target=lambda: answered.update(answer=add(admin, folder)), daemon=True)
    before = w.waiting()
    thread.start()
    waits = w.until_waiting(before + 1, scenario)
    theirs.release(keep=True)
    thread.join(timeout=120)
    w.holds(scenario, "the one that waited was answered", waits and "answer" in answered)
    w.check(scenario, "how many places there are", w.sql("select count(*) from media_storage"), "12")
    w.check(scenario, "the place that waited", place(folder), None)
    w.holds(scenario, "it is told that the library keeps twelve", "keeps at most 12 storages" in said(admin), said(admin)[:200])
    # The control: with eleven there and nobody else adding, the twelfth is added.
    w.sql("delete from media_storage where folder = 'p11'")
    w.holds(scenario, "with eleven there and nobody else adding, a twelfth is added",
            add(admin, folder).status in (302, 303) and place(folder) is not None, said(admin)[:200])
    w.sql("delete from media_storage")


def a_place_that_no_longer_fits_when_it_is_written_is_refused(admin):
    """One answer of the admin names 1,024 bytes of picture sources. Three places are there, each
    with an address of 236 bytes; a fourth of that length fits beside them and a fifth does not.
    The fourth is being added, and waits; another place of that length is saved meanwhile."""
    scenario = "a place whose address no longer fits when it is written"
    w.sql("delete from media_storage")
    long_address = lambda number: f"https://cdn.example.com/{number}{'a' * 210}/"
    for number in range(3):
        w.sql(planted(number, long_address(number)))
    first = int(w.sql("select min(id) from media_storage"))
    folder = f"{FOLDER}/" + "b" * (200 - len(FOLDER) - 1)
    theirs = w.Held(f"select id from media_storage where id = {first} for update", planted(3, long_address(3)))
    answered = {}
    thread = threading.Thread(target=lambda: answered.update(answer=add(admin, folder)), daemon=True)
    before = w.waiting()
    thread.start()
    waits = w.until_waiting(before + 1, scenario)
    theirs.release(keep=True)
    thread.join(timeout=120)
    w.holds(scenario, "the one that waited was answered", waits and "answer" in answered)
    w.check(scenario, "the place that waited", place(folder), None)
    w.holds(scenario, "it is told that its address is too long to be named beside the others",
            "too long to be named beside the other storages" in said(admin), said(admin)[:200])
    # The control: with three such places there and nobody else saving, the fourth fits.
    w.sql("delete from media_storage where folder = 'p3'")
    w.holds(scenario, "with three there and nobody else saving, the fourth is added",
            add(admin, folder).status in (302, 303) and place(folder) is not None, said(admin)[:200])
    w.sql("delete from media_storage")


def one_administrator_has_two_changes_of_the_places_on_their_way(admin, second):
    scenario = "one administrator's changes of the places at once"
    w.sql("delete from media_storage")
    base = added(admin, f"{FOLDER}/turns-{uuid.uuid4().hex[:6]}", use_now=True)
    sessions = [w.sign_in(ADMIN) for _ in range(3)]
    held = w.hold_row("media_storage", base)
    before = w.waiting()
    answers = {}
    two = [threading.Thread(target=lambda n=number: answers.update({n: act(sessions[n], "use", ["environment"])}), daemon=True)
           for number in range(2)]
    for thread in two:
        thread.start()
    both_wait = w.until_waiting(before + 2, scenario)
    w.holds(scenario, "two changes of one administrator are let in", both_wait)
    # What everyone else gets while every place is held and changes of the places wait: what
    # they get otherwise. An upload, a page of the library and a coming to one read the places
    # and hold nothing. The coming is answered with a load of the page as a document, whose
    # policy names the buckets that are saved.
    author = w.sign_in("author@example.test")
    started = time.time()
    taken = w.upload(author, f"Beside the places {uuid.uuid4().hex[:6]}.pdf", w.PDF)
    listed = w.call(author, "GET", "/admin/media", inertia=True)
    come_to = w.call(author, "GET", "/admin/media", inertia=True, come_from="/admin")
    loaded = w.call(author, "GET", "/admin/media")
    w.holds(scenario, "an author's upload and library page are answered while the places are held",
            taken.status == 201 and listed.status == 200 and loaded.status == 200 and time.time() - started < 5,
            f"{taken.status}, {listed.status}, {loaded.status}, {time.time() - started:.1f} s")
    w.check(scenario, "what a coming to the library from the dashboard is told", (come_to.status, come_to.location),
            (409, "/admin/media"))
    if taken.status == 201:
        w.call(author, "POST", "/admin/media/bulk", [("action", "delete"), ("ids[]", taken.json()["row"]["id"])])
    # A third is refused at once, with the reason, whichever change of the places it is: each
    # is counted at its own door.
    thirds = [
        ("a place chosen", lambda: act(sessions[2], "use", ["environment"])),
        ("a bucket added", lambda: add(sessions[2], f"{FOLDER}/third-{uuid.uuid4().hex[:6]}")),
        ("a bucket changed", lambda: change(sessions[2], base, f"{STORE}/{BUCKET}")),
        ("this server's disk chosen", lambda: the_disk(sessions[2])),
        ("a bucket removed", lambda: act(sessions[2], "remove", [base])),
    ]
    state = table()
    for what, send in thirds:
        third = send()
        w.holds(scenario, f"{what}, as a third change, is refused at once, with the reason",
                third.status in (302, 303) and w.ANOTHER_CHANGE in said(sessions[2]), said(sessions[2])[:200])
    w.check(scenario, "the table after the five that were refused", table(), state)
    # Someone else's change of the places is not counted with theirs: it waits for the row.
    theirs = {}
    other = threading.Thread(target=lambda: theirs.update(answer=act(second, "use", ["environment"])), daemon=True)
    other.start()
    w.holds(scenario, "another administrator's change beside them is let in", w.until_waiting(before + 3, scenario))
    held.release()
    for thread in two + [other]:
        thread.join(timeout=120)
    w.holds(scenario, "every change that was let in went through",
            all(answer.status in (302, 303) for answer in list(answers.values()) + list(theirs.values()))
            and len(answers) == 2 and w.sql("select count(*) from media_storage where current") == "0",
            str([answer.status for answer in answers.values()]))
    after = act(sessions[2], "use", [base])
    w.holds(scenario, "afterwards the administrator's change is let in as ever",
            after.status in (302, 303) and w.sql(f"select count(*) from media_storage where id = {base} and current") == "1",
            said(sessions[2])[:200])
    w.sql("delete from media_storage")


def a_change_whose_wait_the_server_ends_is_told_to_try_again(admin, second, kind):
    """The server waits only so long for a row (`wait`), or lets a statement take only so long, a
    wait included (`statement`): two seconds here, set for the test's database and taken off
    again. A place's row is held from a second connection for longer. Each change of the places
    there is waits for it once, for the limit and no longer, and is told to try again: that the
    storages are being changed by someone else, or that the database did not finish it in time,
    as the server says it. The table is as it was."""
    words = "storages are being changed by someone else just now" if kind == "wait" else w.OUT_OF_TIME
    limited = "waits" if kind == "wait" else "lets a statement take"
    w.server_limit(kind, w.LOCK_LIMIT)
    try:
        for number in range(6):
            w.sql("delete from media_storage")
            base = added(admin, f"{FOLDER}/base-{uuid.uuid4().hex[:6]}", use_now=True)
            name, prepare, send, _ = changes(admin, second)[number]
            scenario = f"{name}, while a place is held for longer than the server {limited}"
            prepare()
            # The password was typed lately, so that the change itself is what is timed.
            w.call(second, "POST", "/admin/confirm", {"password": w.PASSWORD})
            before_it = table()
            held = w.hold_row("media_storage", base)
            started = time.time()
            try:
                answer = send()
            finally:
                held.release(keep=False)
            took = round(time.time() - started, 2)
            w.holds(scenario, "it is answered as a refusal of its own form or action, not with the error page",
                    answer.status in (302, 303), str(answer.status))
            # One wait of the limit, and the connection test that a bucket's change runs first.
            w.holds(scenario, "it waited once for the limit, and was not run again",
                    w.LOCK_LIMIT - 0.5 <= took < 2 * w.LOCK_LIMIT - 0.3, f"{took} s with a limit of {w.LOCK_LIMIT} s")
            told = said(second)
            w.holds(scenario, f"it is told that \"{words}\", and to try again", words in told and "ry again" in told, told[:300])
            w.check(scenario, "the table afterwards", table(), before_it)
    finally:
        w.server_limit(kind, None)
        w.sql("delete from media_storage")


def main():
    admin, second = administrators()
    try:
        the_same_place_added_twice_at_once_is_one_place(admin, second)
        second = a_change_that_waited_is_refused_once_its_sender_lost_the_right(admin, second)
        a_save_over_someone_elses_is_refused(admin)
        no_more_than_twelve_places_where_it_is_written(admin)
        a_place_that_no_longer_fits_when_it_is_written_is_refused(admin)
        one_administrator_has_two_changes_of_the_places_on_their_way(admin, second)
        a_change_whose_wait_the_server_ends_is_told_to_try_again(admin, second, "wait")
        a_change_whose_wait_the_server_ends_is_told_to_try_again(admin, second, "statement")
    finally:
        w.role_of(SECOND, w.sign_in(ADMIN), "editor")

    if w.wrong:
        print(f"\n{len(w.wrong)} of {w.checked} checks failed on {w.SERVER}:")
        for line in w.wrong:
            print("  " + line)
        sys.exit(1)
    print(f"All {w.checked} checks passed on {w.SERVER}: two administrators' changes of the places went one after the "
          "other, and what waited was asked again.")


if __name__ == "__main__":
    main()
