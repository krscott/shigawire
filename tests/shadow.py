import datetime
import json
import shlex

nodes = (alpha, beta)
database_id = "dd7d9254-577f-44a8-a71c-2b25ec016a71"
couch = "http://127.0.0.1:15984"
admin_password = "/var/lib/heighliner-couchdb-password/password"


def alice(command):
    return f"su - alice -c {shlex.quote(command)}"


def declare(node, tables):
    node.succeed(alice(f"printf %s {shlex.quote(tables)} >> ~/.config/heighliner/config.toml"))


def cli(node, args):
    return node.succeed(alice("shigawire " + args), timeout=60).strip()


def ids(node, args):
    return {row["id"] for row in json.loads(cli(node, args + " --json"))}


def converged(expected):
    for node in nodes:
        def caught_up(last_try):
            actual = ids(node, "activity")
            if last_try:
                assert actual == expected, (
                    f"{node.name}: missing {expected - actual}, unexpected {actual - expected}"
                )
            return actual == expected

        retry(caught_up, timeout=datetime.timedelta(minutes=5))


def visible(node, expected):
    for command in ("list", "recall --keyword beacon", "recall lighthouse"):
        actual = ids(node, command)
        assert actual == expected, (node.name, command, actual, expected)


def admin(node, path):
    return json.loads(node.succeed(
        f"(printf 'user = heighliner:'; cat {admin_password}) | "
        f"curl -fsS --max-time 10 --config - {shlex.quote(couch + path)}"
    ))


def documents(node, name):
    rows = admin(node, f"/{name}/_all_docs?include_docs=true&conflicts=true")["rows"]
    return {row["id"]: row["doc"] for row in rows}


with subtest("Two local Database Clients on an isolated tailnet"):
    start_all()
    headscale.wait_for_unit("headscale")
    headscale.wait_for_open_port(443)
    headscale.succeed("headscale users create alice")
    key = headscale.succeed("headscale preauthkeys -u 1 create --reusable").strip()
    for node in nodes:
        node.wait_for_unit("tailscaled")
        node.succeed(f"tailscale up --login-server https://headscale --auth-key {key}")
    alpha.wait_until_succeeds("tailscale ping beta", timeout=60)
    for node in nodes:
        node.wait_until_succeeds(alice("test -e ~/.config/heighliner/config.toml"), timeout=90)
        declare(node, f'\n[databases.notes]\nid = "{database_id}"\n')
        node.wait_until_succeeds(alice("shigawire list"), timeout=90)

    original = cli(alpha, "remember 'beacon red'")
    shared = cli(beta, "remember 'beacon log'")
    stale = cli(alpha, "remember 'beacon draft'")
    initial = {original, shared, stale}
    converged(initial)
    for node in nodes:
        visible(node, initial)

with subtest("Unplug one guest and write on both sides"):
    alpha.block()
    alpha.fail("timeout 5 tailscale ping beta")
    north = cli(alpha, "remember 'beacon north'")
    south = cli(beta, "remember 'beacon south'")
    left = cli(alpha, f"correct --id {original} 'beacon blue'")
    right = cli(beta, f"correct --id {original} 'beacon green'")
    first = cli(alpha, f"forget {shared}")
    second = cli(beta, f"forget {shared}")
    hidden = cli(alpha, f"forget {stale}")
    late = cli(beta, f"correct --id {stale} 'beacon revised'")
    alpha_writes = {north, left, first, hidden}
    beta_writes = {south, right, second, late}
    visible(alpha, {north, left})
    visible(beta, {south, right, late})
    assert ids(alpha, "activity") == initial | alpha_writes
    assert ids(beta, "activity") == initial | beta_writes
    alpha.unblock()

with subtest("Both corrections survive, and the late correction stays forgotten"):
    operations = initial | alpha_writes | beta_writes
    converged(operations)
    for node in nodes:
        visible(node, {north, south, left, right})
        assert ids(node, "forgotten") == {shared, stale, late}

    merged = cli(beta, f"correct --id {left} --id {right} 'beacon teal'")
    undo = cli(alpha, f"restore --forget {first}")
    operations.update([merged, undo])
    converged(operations)
    for node in nodes:
        visible(node, {north, south, merged})

    operations.add(cli(beta, f"restore --forget {second}"))
    converged(operations)
    for node in nodes:
        visible(node, {north, south, merged, shared})
        index = "~/.cache/shigawire/index.sqlite3"
        node.succeed(alice(f"mv {index} {index}.old"))
        cli(node, "reindex")
        node.succeed(alice(f"test -s {index}"))
        visible(node, {north, south, merged, shared})
        assert ids(node, "forgotten") == {stale, late}

with subtest("Snapshot alpha to beta and keep writing"):
    snapshot = documents(alpha, "notes")
    assert snapshot.keys() == operations
    assert all(doc["record"]["id"] == key for key, doc in snapshot.items())
    declare(alpha, """
[backups.shadow]
databases = ["notes"]
destinations = ["beta:/srv/backups"]
""")
    source = json.loads(alpha.succeed("tailscale status --json"))["Self"]["ID"]
    dump = "/var/lib/heighliner/couchdb-dumps/shadow/notes.ndjson"
    beta.wait_until_succeeds(alice(
        f"umask 077 && RESTIC_PASSWORD_FILE=/etc/heighliner-restic restic -r /srv/backups/{source}"
        f" dump latest --tag heighliner-backup=shadow {dump} > notes.ndjson"
    ), timeout=300)
    header = json.loads(beta.succeed(alice("head -n 1 notes.ndjson")))
    assert header["database"] == database_id, header
    after = cli(alpha, "remember 'beacon after snapshot'")
    converged(operations | {after})
    current = documents(alpha, "notes")

with subtest("Inspect the isolated restore without changing either replica"):
    beta.succeed(
        "systemd-run --pipe --wait --quiet --collect "
        f"-p LoadCredential=couchdb-password:{admin_password} "
        "heighliner db restore /home/alice/notes.ndjson"
    )
    [target] = [db for db in admin(beta, "/_all_dbs") if db.startswith("heighliner-restore$")]
    assert documents(beta, target) == snapshot
    status = beta.succeed(alice(
        """(printf 'user = %s:' "$SHIGAWIRE_USERNAME"; cat "$SHIGAWIRE_PASSWORD_FILE") | """
        f"curl -sS --config - -o /dev/null -w '%{{http_code}}' {shlex.quote(couch + '/' + target)}"
    ))
    assert status == "403", status
    for node in nodes:
        assert documents(node, "notes") == current
        visible(node, {north, south, merged, shared, after})
