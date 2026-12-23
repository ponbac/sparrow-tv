#!/usr/bin/env python3
"""Writes crates/sparrow-core/src/catalog/sports/teams.tsv, the teams Home can draw.

Run it once a season, after promotions, and read the diff:
    python3 scripts/teams.py
Columns: league, crest path on ESPN's image host, two kit colours, names.
"""
import json
import pathlib
import urllib.request

API = "https://site.api.espn.com/apis/site/v2/sports/{}/teams?limit=300"
OUT = pathlib.Path(__file__).parent.parent / "crates/sparrow-core/src/catalog/sports/teams.tsv"

# A team keeps the first league that lists it. An empty name says nothing about the competition:
# a cup, or national teams, which share their names across sports.
LEAGUES = {
    "soccer/eng.1": "Premier League",
    "soccer/esp.1": "La Liga",
    "soccer/ger.1": "Bundesliga",
    "soccer/ita.1": "Serie A",
    "soccer/fra.1": "Ligue 1",
    "soccer/swe.1": "Allsvenskan",
    "soccer/eng.2": "Championship",
    "soccer/ger.2": "2. Bundesliga",
    "soccer/esp.2": "La Liga 2",
    "soccer/ita.2": "Serie B",
    "soccer/eng.3": "League One",
    "soccer/ned.1": "Eredivisie",
    "soccer/por.1": "Primeira Liga",
    "soccer/sco.1": "Scottish Premiership",
    "soccer/nor.1": "Eliteserien",
    "soccer/den.1": "Superligaen",
    "soccer/bel.1": "Pro League",
    "soccer/tur.1": "Süper Lig",
    "soccer/uefa.champions": "",
    "soccer/uefa.europa": "",
    "soccer/uefa.europa.conf": "",
    "hockey/nhl": "NHL",
    "football/nfl": "NFL",
    "basketball/nba": "NBA",
    "soccer/usa.1": "MLS",
    "soccer/uefa.nations": "",
    "soccer/fifa.world": "",
}

# What Scandinavian listings call a team, by ESPN's name for it.
ALIASES = {
    "AC Milan": "Milan",
    "Athletic Club": "Athletic Bilbao",
    "Bayer Leverkusen": "Leverkusen",
    "Bayern Munich": "Bayern München|FC Bayern",
    "Borussia Mönchengladbach": "Mönchengladbach|Gladbach|M'gladbach",
    "Brighton & Hove Albion": "Brighton",
    "Celta Vigo": "Celta",
    "Deportivo": "Deportivo A Coruña|Deportivo La Coruña|La Coruña",
    "FC Cologne": "Köln|1. FC Köln",
    "Eintracht Frankfurt": "Frankfurt",
    "Alavés": "Deportivo Alavés",
    "Hamburg SV": "HSV|Hamburger SV",
    "Hannover 96": "Hannover",
    "Hertha Berlin": "Hertha",
    "Internazionale": "Inter",
    "Manchester City": "Man City",
    "Manchester United": "Man United|Man Utd",
    "Nottingham Forest": "Nottm Forest|Nott'm Forest|Nottingham",
    "1. FC Nürnberg": "Nürnberg",
    "VfL Osnabruck": "Osnabrück",
    "Paris Saint-Germain": "PSG|Paris SG",
    "RB Leipzig": "Leipzig",
    "TSG Hoffenheim": "Hoffenheim",
    "Tottenham Hotspur": "Tottenham|Spurs",
    "VfB Stuttgart": "Stuttgart",
    "VfL Wolfsburg": "Wolfsburg",
    "SC Freiburg": "Freiburg",
    "SC Paderborn 07": "Paderborn",
    "Werder Bremen": "Bremen",
    "West Bromwich Albion": "West Brom|WBA",
    "Wolverhampton Wanderers": "Wolves|Wolverhampton",
    "New York Rangers": "NY Rangers",
    "New York Islanders": "NY Islanders",
    "Los Angeles Kings": "LA Kings",
    "Los Angeles Lakers": "LA Lakers",
    "LA Clippers": "Los Angeles Clippers",
    "Montreal Canadiens": "Montréal",
    "Malmö FF": "Malmö",
    "IFK Göteborg": "Göteborg",
    "F.C. København": "København|FC København",
    "AS Roma": "Roma",
    "TSV Eintracht Braunschweig": "Braunschweig",
    "Lincoln City": "Lincoln",
    "Norwich City": "Norwich",
    "Albania": "Albanien",
    "Argentina": "Argentina",
    "Austria": "Österrike|Østerrike|Østrig",
    "Belgium": "Belgien|Belgia",
    "Bosnia-Herzegovina": "Bosnien|Bosnia|Bosnien-Hercegovina",
    "Brazil": "Brasilien|Brasil",
    "Bulgaria": "Bulgarien",
    "Canada": "Kanada",
    "Croatia": "Kroatien|Kroatia",
    "Czechia": "Tjeckien|Tsjekkia|Tjekkiet",
    "Denmark": "Danmark",
    "Estonia": "Estland",
    "Faroe Islands": "Färöarna|Færøyene|Færøerne",
    "France": "Frankrike|Frankrig",
    "Germany": "Tyskland",
    "Greece": "Grekland|Hellas|Grækenland",
    "Hungary": "Ungern|Ungarn",
    "Iceland": "Island",
    "Italy": "Italien|Italia",
    "Latvia": "Lettland|Latvia",
    "Lithuania": "Litauen",
    "Mexico": "Mexiko",
    "Morocco": "Marocko|Marokko",
    "Netherlands": "Nederländerna|Nederland|Holland",
    "North Macedonia": "Nordmakedonien|Nord-Makedonia",
    "Northern Ireland": "Nordirland",
    "Norway": "Norge",
    "Poland": "Polen",
    "Republic of Ireland": "Irland|Ireland",
    "Romania": "Rumänien|Rumænien",
    "Scotland": "Skottland|Skotland",
    "Serbia": "Serbien",
    "Slovakia": "Slovakien|Slovakiet",
    "Slovenia": "Slovenien",
    "South Korea": "Sydkorea|Sør-Korea",
    "Spain": "Spanien|Spania",
    "Sweden": "Sverige",
    "Switzerland": "Schweiz|Sveits",
    "Türkiye": "Turkiet|Tyrkia|Tyrkiet",
    "United States": "USA",
}

# Their crest has only the colour of their kit, so it needs the white one behind it.
PLAIN_CRESTS = {
    "F.C. København",
    "Houston Rockets",
    "Mainz",
    "Malmö FF",
    "Queens Park Rangers",
    "Randers FC",
    "Schalke 04",
}

# Swedish hockey is not on ESPN. A crest-less row still gives a card its colours.
SHL = """Brynäs IF|Brynäs	f2c200	101010
Djurgårdens IF|Djurgården	00305f	ffd400
Frölunda HC|Frölunda	00573f	c8102e
Färjestad BK|Färjestad	006b3f	ffc72c
HV71	0a2240	ffc600
IF Björklöven|Björklöven	006b3c	ffd200
Leksands IF|Leksand	0055a4	ffffff
Linköping HC|Linköping	00205b	c8102e
Luleå HF|Luleå	d7282f	ffc72c
Malmö Redhawks	c8102e	101820
MoDo Hockey|MoDo	c8102e	00843d
Rögle BK|Rögle	00693e	ffffff
Skellefteå AIK|Skellefteå	ffb81c	101010
Timrå IK|Timrå	c8102e	ffffff
Växjö Lakers	00539b	f58220
Örebro HK|Örebro Hockey|Örebro	c8102e	101010
AIK Hockey	101010	ffd100"""


def crest_on_dark(logos):
    """Home draws a crest on the team's own colours, where the plain one can vanish."""
    dark = [logo for logo in logos if "dark" in logo["rel"]]
    href = next((logo["href"] for logo in dark + logos), "")
    return href.partition("/i/teamlogos/")[2].removesuffix(".png")


def main():
    rows, seen = [], set()
    for path, league in LEAGUES.items():
        with urllib.request.urlopen(API.format(path), timeout=20) as response:
            teams = json.load(response)["sports"][0]["leagues"][0]["teams"]
        for team in (entry["team"] for entry in teams):
            crest = crest_on_dark(team.get("logos") or [])
            if not crest or crest in seen:
                continue
            seen.add(crest)
            names = [team["displayName"], team.get("shortDisplayName"), team.get("location")]
            if not path.startswith("soccer"):
                names.append(team.get("name"))
            names += ALIASES.get(team["displayName"], "").split("|")
            names = list(dict.fromkeys(name for name in names if name))
            colours = [team.get(key) or "333344" for key in ("color", "alternateColor")]
            if team["displayName"] in PLAIN_CRESTS:
                colours = ["ffffff", "ffffff"]
            rows.append([league, crest, *(c.lower() for c in colours), "|".join(names)])
    for line in SHL.splitlines():
        names, *colours = line.split("\t")
        rows.append(["SHL", "", *colours, names])
    unknown = (set(ALIASES) | PLAIN_CRESTS) - {row[4].split("|")[0] for row in rows}
    if unknown:
        raise SystemExit(f"No team has these names any more: {sorted(unknown)}")
    OUT.write_text("".join("\t".join(row) + "\n" for row in rows), encoding="utf-8")


if __name__ == "__main__":
    main()
