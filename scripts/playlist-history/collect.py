#!/usr/bin/env python3
"""Keeps a private history of the playlist and guide, and reports what Home makes of it.

    collect.py                      fetch the lists, store them, read them and write the report
    collect.py add M3U XML TIME     store lists that are already on disk
    collect.py read [READER [OUT]]  read the whole history again, for example with a newer reader
    collect.py report               write the report again

The history is in ~/.local/share/zippa-history, or in ZIPPA_HISTORY. The addresses come
from source-configuration.json in that folder, or else from the installed desktop app.
Stored lists have no addresses, logins or films in them.
"""
import collections
import concurrent.futures
import io
import json
import os
import pathlib
import re
import statistics
import subprocess
import sys
import tempfile
import unicodedata
import urllib.parse
import urllib.request
import xml.etree.ElementTree as ET
from datetime import datetime, timedelta
from zoneinfo import ZoneInfo

HOME = pathlib.Path.home()
ROOT = pathlib.Path(os.environ.get("ZIPPA_HISTORY", HOME / ".local/share/zippa-history"))
# A computer without the desktop app has its own copy.
SETTINGS = [
    ROOT / "source-configuration.json",
    HOME / ".local/share/xyz.ponbac.sparrow/private-v1/source-configuration.json",
]
READER = ROOT / "bin/read_events"
ZONE = ZoneInfo("Europe/Stockholm")
STAMP = "%Y-%m-%dT%H%M"
NOT_LIVE = re.compile(r"^/(movie|series|vod|vods|timeshift)/", re.I)
# How the playlist writes a Channel that it made for one event.
DATED = re.compile(r"\b\d\d:\d\d\b.*\b\d\d/\d\d\b")

# Sports to look for in the guide, by a part of the title. The report compares them with Home.
# The first one that fits is the sport, so combined is before its two parts, and table tennis
# before tennis. The words for cross-country and biathlon are those of catalog/sports/races.rs.
SPORTS = {
    "nordic combined": r"nordi\w+ (kombin|combined)|kombinert",
    "table tennis": r"bordtennis|tischtennis|table tennis",
    "cross-country": r"\blängd\b|längd(skid|åkning)|langrenn|langrend|langlauf|maastohiih|cross.country ski"
                     r"|biegi narciarskie|esqu[ií] de fondo|sci di fondo|ski de fond|tour de ski",
    "biathlon": r"skidskytte|skisky[td]|biath?lon|ampumahiih",
    "alpine skiing": r"alpin|slalom|störtlopp|super-g|alppihiih",
    "ski jumping": r"backhopp|skihop|hopprenn|skispring|ski jumping|mäkihyp|vierschanzen",
    "speed skating": r"skridsko|skøyte|eisschnell|speed skating",
    "figure skating": r"konståkning|kunstløp|eiskunst|figure skating",
    "handball": r"handb[ao]ll?|håndbold|håndball|käsipallo",
    "floorball": r"innebandy|floorball|salibandy",
    "bandy": r"\bbandy|jääpallo",
    "tennis": r"\btennis",
    "golf": r"\bgolf|pga tour",
    "cycling": r"cykel|cycling|sykkel|radsport|cyclocross",
    "athletics": r"friidrott|friidrett|leichtathletik|athletics",
    "swimming": r"simning|svømning|schwimmen|swimming",
    "motorsport": r"formel ?1|formula ?1|\bf1\b|motogp|rally|speedway|nascar|indycar",
    "snooker": r"snooker",
    "darts": r"\bdarts?\b",
    "curling": r"curling",
    "trotting": r"\btrav\b|v75|v85",
}
SPORTS = {name: re.compile(words, re.I) for name, words in SPORTS.items()}
NOT_A_CONTEST = re.compile(r"studio|magas|höjdpunkt|høydepunkt|højdepunkt|highlight|repris|dokument|classic", re.I)


def fetch(address):
    request = urllib.request.Request(address, headers={"User-Agent": "Mozilla/5.0"})
    try:
        with urllib.request.urlopen(request, timeout=300) as answer:
            return answer.read()
    except Exception as error:
        # The error text can have the address in it.
        raise SystemExit(f"fetch failed: {type(error).__name__} {getattr(error, 'code', '')}") from None


def without_addresses(playlist):
    """The live Channels, with only the number of the stream left of each address."""
    out, info = ["#EXTM3U"], None
    for line in playlist.decode("utf-8", "replace").splitlines():
        if line.startswith("#EXTINF"):
            info = re.sub(r' (?:tvg-logo|xui-id)="[^"]*"', "", line)
        elif line.strip() and not line.startswith("#") and info:
            path = urllib.parse.urlsplit(line.strip()).path
            if not NOT_LIVE.match(path):
                out += [info, "http://history.invalid/" + path.rsplit("/", 1)[-1]]
            info = None
    return "\n".join(out) + "\n"


def without_icons(guide):
    text = guide.decode("utf-8", "replace")
    text = re.sub(r"<tv\b[^>]*>", "<tv>", text, count=1)
    return re.sub(r"\s*<(icon|url)\b[^>]*?(/>|>.*?</\1>)", "", text)


def secrets(settings):
    """What must never be stored: the hosts, and every value and path part that logs in."""
    found = set()
    for address in (settings.get("m3uLocation"), settings.get("epgLocation")):
        if address:
            url = urllib.parse.urlsplit(address)
            found.add(url.hostname)
            query = dict(urllib.parse.parse_qsl(url.query))
            found |= {value for key, value in query.items() if key in ("username", "password", "token")}
            found |= {url.username, url.password}
            found |= {part for part in url.path.split("/") if len(part) > 5 and "." not in part}
    return {secret for secret in found if secret}


def store(playlist, guide, at, settings):
    playlist, guide = without_addresses(playlist), without_icons(guide)
    channels, programmes = playlist.count("#EXTINF"), guide.count("<programme ")
    if channels < 500 or programmes < 1000:
        raise SystemExit(f"not stored: only {channels} channels and {programmes} programmes")
    for secret in secrets(settings):
        if secret in playlist or secret in guide:
            raise SystemExit("not stored: a login or host is left in the lists")
    name = at.strftime(STAMP)
    (ROOT / "lists").mkdir(parents=True, exist_ok=True)
    for kind, text in (("m3u", playlist), ("xml", guide)):
        path = ROOT / "lists" / f"{name}.{kind}.zst"
        part = path.with_suffix(".part")
        subprocess.run(["zstd", "-q", "-f", "-12", "-o", part], input=text.encode(), check=True)
        part.rename(path)
    print(f"stored {name}: {channels} channels, {programmes} programmes")
    return name


def lists(name):
    unpack = lambda kind: subprocess.run(["zstd", "-dcq", ROOT / "lists" / f"{name}.{kind}.zst"], check=True, capture_output=True).stdout
    return unpack("m3u"), unpack("xml")


def snapshots():
    return sorted(path.name[:15] for path in (ROOT / "lists").glob("*.xml.zst"))


def when(name):
    return datetime.strptime(name, STAMP).replace(tzinfo=ZONE)


def read(name, reader=READER, out=None):
    """Runs the app's own code on one snapshot, and notes what it left out."""
    out = out or ROOT / "events"
    playlist, guide = lists(name)
    with tempfile.TemporaryDirectory() as directory:
        paths = [pathlib.Path(directory, kind) for kind in ("m3u", "xml")]
        for path, data in zip(paths, (playlist, guide)):
            path.write_bytes(data)
        command = [reader, *paths, when(name).isoformat()]
        lines = subprocess.run(command, check=True, capture_output=True, text=True).stdout
    events = [json.loads(line) for line in lines.splitlines()]
    used = {way["channel"] for event in events for way in event["ways"]}
    names = [line.rsplit('",', 1)[-1].strip() for line in playlist.decode().splitlines() if line.startswith("#EXTINF")]
    result = dict(
        events=events,
        unread=[channel for channel in names if DATED.search(channel) and channel not in used],
        broadcasts=broadcasts(guide),
    )
    out.mkdir(parents=True, exist_ok=True)
    (out / f"{name}.json").write_text(json.dumps(result, ensure_ascii=False))


def sport_of(text):
    return next((sport for sport, words in SPORTS.items() if words.search(text)), None)


def network(channel):
    """Who runs a Channel, by the rule of the app: `network` in catalog/sports/races.rs."""
    # Some names in the guide have "SE|" where the playlist has "SE:".
    country, colon, name = channel.replace("|", ":").partition(":")
    name = name if colon and len(country.strip()) <= 3 else channel
    plain = unicodedata.normalize("NFKD", name.lower())
    words = re.findall(r"[^\W_]+", "".join(letter for letter in plain if not unicodedata.combining(letter)))
    if not words:
        return ""
    found = "".join(words[:2]) if len(words[0]) <= 2 else words[0]
    letters = found.rstrip("0123456789")
    return "eurosport" if letters == "tnt" else letters if len(letters) >= 3 else found


def guide_time(value):
    """Reads the same forms as the app: with or without an offset, or a space before it."""
    value = (value or "").replace(" ", "")
    try:
        return datetime.strptime(value if value[14:] else value + "+0000", "%Y%m%d%H%M%S%z").timestamp()
    except ValueError:
        return None


def broadcasts(guide):
    """Sports that several networks start within 20 minutes, which a replay is not."""
    names, found = {}, collections.defaultdict(list)
    for _, element in ET.iterparse(io.BytesIO(guide)):
        if element.tag == "channel":
            names[element.get("id")] = element.findtext("display-name") or ""
        elif element.tag == "programme":
            title = element.findtext("title") or ""
            start = guide_time(element.get("start"))
            sport = sport_of(title)
            if sport and start is not None and not NOT_A_CONTEST.search(title):
                found[sport].append((start, network(names.get(element.get("channel"), "")), title))
            element.clear()
    result = []
    for sport, airings in found.items():
        group = []
        for airing in [*sorted(airings), (float("inf"), "", "")]:
            if group and airing[0] - group[0][0] > 20 * 60:
                shown = sorted({name for _, name, _ in group})
                if len(shown) >= 2:
                    titles = collections.Counter(title for *_, title in group)
                    result.append(dict(sport=sport, start=int(group[0][0]), networks=shown, title=titles.most_common(1)[0][0]))
                group = []
            group.append(airing)
    return result


def table(head, rows):
    rows = [[str(cell).replace("|", "/") for cell in row] for row in rows]
    return "\n".join("| " + " | ".join(row) + " |" for row in [head, ["---"] * len(head), *rows]) if rows else "None."


def closest(known, starts, far):
    """Pairs each start with the key of a known one, at most `far` seconds away, the closest first."""
    pairs = sorted((abs(start - old), i, key) for i, start in enumerate(starts) for key, old in known.items())
    found = {}
    for distance, i, key in pairs:
        if distance <= far and i not in found and key not in found.values():
            found[i] = key
    return found


def report():
    names = snapshots()
    history = {name: json.loads((ROOT / "events" / f"{name}.json").read_text()) for name in names}
    clock = lambda seconds: datetime.fromtimestamp(seconds, ZONE).strftime("%a %d %b %H:%M")
    # An event is on many snapshots. The latest one knows best.
    latest, first, starts, unread, broadcast = {}, {}, collections.defaultdict(set), {}, {}
    sessions = collections.defaultdict(list)
    for name in names:
        listed = collections.defaultdict(list)
        for event in history[name]["events"]:
            listed[datetime.fromtimestamp(event["start"], ZONE).date(), event["title"]].append(event)
        for (day, title), events in listed.items():
            known = {key: latest[key]["start"] for key in sessions[day, title]}
            # Darts has two sessions a day with the same title, and the first one leaves the playlist
            # before the second. So a start more than three hours away is another event.
            same = closest(known, [event["start"] for event in events], 3 * 3600)
            for i, event in enumerate(events):
                key = same.get(i) or (day, title, len(sessions[day, title]))
                if i not in same:
                    sessions[day, title].append(key)
                latest[key] = event
                first.setdefault(key, when(name).timestamp())
                starts[key].add(event["start"])
        for channel in history[name]["unread"]:
            unread[channel] = name
        for sport in SPORTS:
            items = [item for item in history[name]["broadcasts"] if item["sport"] == sport]
            known = {key: item["start"] for key, item in broadcast.items() if key[0] == sport}
            same = closest(known, [item["start"] for item in items], 20 * 60)
            for i, item in enumerate(items):
                key = same.get(i) or (sport, item["start"])
                if key not in broadcast or len(item["networks"]) >= len(broadcast[key]["networks"]):
                    broadcast[key] = item
    unknown, no_league = collections.Counter(), collections.Counter()
    for event in latest.values():
        for side in event["sides"]:
            if not side["team"]:
                unknown[side["name"]] += len(event["ways"])
        if event["sides"] and not event["competition"]:
            no_league[event["title"]] += len(event["ways"])

    # An event on Home counts only for the broadcast that starts closest to it.
    on_home = set()
    for event in latest.values():
        channels = " ".join(way["channel"] for way in event["ways"])
        sport = sport_of(f"{event['title']} {event['competition']}") or sport_of(channels)
        near = [(abs(event["start"] - item["start"]), key) for key, item in broadcast.items() if key[0] == sport]
        distance, key = min(near, default=(float("inf"), None))
        if distance <= 45 * 60:
            on_home.add(key)

    # The guide knows more days than the playlist, so only the days of a snapshot count.
    days = {when(name).date() for name in names}
    seen, missed = collections.Counter(), collections.defaultdict(list)
    winter = []
    for key, item in sorted(broadcast.items(), key=lambda pair: pair[1]["start"]):
        shown = key in on_home
        if item["sport"] in ("cross-country", "biathlon"):
            winter.append([clock(item["start"]), item["sport"], item["title"][:60], len(item["networks"]), "yes" if shown else "NO"])
        if len(item["networks"]) >= 3 and datetime.fromtimestamp(item["start"], ZONE).date() in days:
            seen[item["sport"]] += 1
            if not shown:
                missed[item["sport"]].append(item)
    # Only after a snapshot that is recent enough to say that the event was not listed yet.
    recent = {when(b).timestamp() for a, b in zip(names, names[1:]) if when(b) - when(a) <= timedelta(hours=18)}
    leads = [(event["start"] - first[key]) / 3600 for key, event in latest.items() if first[key] in recent]
    gaps = [(b, round((when(b) - when(a)) / timedelta(hours=1))) for a, b in zip(names, names[1:]) if when(b) - when(a) > timedelta(hours=18)]
    size = sum(path.stat().st_size for path in ROOT.rglob("*.*") if path.is_file())
    moved = [[key[0], key[1], ", ".join(clock(s)[-5:] for s in sorted(times))] for key, times in starts.items() if len(times) > 1]
    parts = [
        "# What the playlist history shows\n",
        f"{len(names)} snapshots from {names[0]} to {names[-1]}, {size / 1e6:.0f} MB. "
        f"{len(latest)} events. Gaps over 18 hours: {len(gaps)}{' (' + ', '.join(f'{h} h before {n}' for n, h in gaps[-5:]) + ')' if gaps else ''}.",
        "\n## Cross-country and biathlon\n\nWhat two or more networks start within 20 minutes. Home needs three.\n",
        table(["Start", "Sport", "Title", "Networks", "On Home"], winter[-40:]),
        "\n## Other sports on three or more networks\n\nThe words find some studio programmes and replays too. Check before you trust a row.\n",
        table(["Sport", "Broadcasts", "Not on Home", "Latest that Home left out"],
              [[s, n, len(missed[s]), f"{missed[s][-1]['title'][:50]}, {clock(missed[s][-1]['start'])}" if missed[s] else ""] for s, n in seen.most_common()]),
        "\n## Channels made for an event that Home could not read\n",
        table(["Channel", "Last seen"], sorted(unread.items(), key=lambda item: item[1], reverse=True)[:40]),
        "\n## Teams without a badge, by number of ways to watch\n",
        table(["Team", "Ways"], unknown.most_common(40)),
        "\n## Matches without a competition, by number of ways to watch\n",
        table(["Match", "Ways"], no_league.most_common(30)),
        "\n## Starts that changed\n",
        table(["Day", "Event", "Starts"], moved[-20:]),
        "\n## How early an event is listed\n",
        f"Half of {len(leads)} new events were first seen at most {statistics.median(leads):.0f} hours before the start." if leads else "Needs more snapshots.",
    ]
    (ROOT / "report.md").write_text("\n".join(parts) + "\n")
    print(f"report: {len(names)} snapshots, {len(latest)} events, {len(unread)} unread channels")


def main():
    os.umask(0o077)
    ROOT.mkdir(parents=True, exist_ok=True)
    command, *rest = sys.argv[1:] or ["collect"]
    if command in ("collect", "add"):
        settings = json.loads(next(path for path in SETTINGS if path.exists()).read_text())
        if command == "collect":
            at = datetime.now(ZONE)
            with concurrent.futures.ThreadPoolExecutor(2) as pool:
                playlist, guide = pool.map(fetch, (settings["m3uLocation"], settings["epgLocation"]))
        else:
            playlist, guide = (pathlib.Path(path).read_bytes() for path in rest[:2])
            at = datetime.fromisoformat(rest[2]).astimezone(ZONE)
        read(store(playlist, guide, at, settings))
    elif command == "read":
        reader = pathlib.Path(rest[0]) if rest else READER
        out = pathlib.Path(rest[1]) if rest[1:] else None
        with concurrent.futures.ThreadPoolExecutor(4) as pool:
            list(pool.map(lambda name: read(name, reader, out), snapshots()))
        if out:
            return
    elif command != "report":
        raise SystemExit(__doc__)
    report()


if __name__ == "__main__":
    main()
