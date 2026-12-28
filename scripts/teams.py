#!/usr/bin/env python3
"""Writes crates/sparrow-core/src/catalog/sports/teams.tsv, the teams Home can draw.

Run it once a season, after promotions, and read the diff:
    python3 scripts/teams.py
Columns: league, crest path on the image host, two kit colours, names.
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

# Nordic hockey is not on ESPN. The crests are on TheSportsDB, whose page for a league has
# them all: https://www.thesportsdb.com/league/4419 (SHL), 5162 (HockeyAllsvenskan), 4931 (Liiga).
HOCKEY = {
    "SHL": """n7ngcn1700826181	f2c200	101010	Brynäs IF|Brynäs
eoxtmh1644937914	00305f	ffd400	Djurgårdens IF|Djurgården
1zbgup1656774483	00573f	c8102e	Frölunda HC|Frölunda
svvxxu1421610693	006b3f	ffc72c	Färjestad BK|Färjestad
k10ji41663411948	0a2240	ffc600	HV71|HV 71
0yuhv71700826189	006b3c	ffd200	IF Björklöven|Björklöven
330nt41783580950	00205b	c8102e	Linköping HC|Linköping
5l7gw41644937943	d7282f	ffc72c	Luleå HF|Luleå
j8gnby1644937928	c8102e	101820	Malmö Redhawks|Malmö Red Hawks
5b0pij1644937975	00693e	ffffff	Rögle BK|Rögle
rvqqtq1421696143	ffb81c	101010	Skellefteå AIK|Skellefteå
48lnn71624589534	c8102e	ffffff	Timrå IK|Timrå
5q04mx1644937962	00539b	f58220	Växjö Lakers
wqtspp1422389481	c8102e	101010	Örebro HK|Örebro Hockey|Örebro""",
    "HockeyAllsvenskan": """yg6wx11571572525	101010	ffd100	AIK Hockey|AIK
h2i61r1700826162	df041f	ffea00	Almtuna IS|Almtuna
k85ttj1700826172	002d74	ffffff	BIK Karlskoga|Karlskoga
g047d01571572694	003b81	ff142c	IK Oskarshamn|Oskarshamn
1oop2f1700826368	b90a0a	ffffff	Kalmar HC|Kalmar
ruij751571478402	0055a4	ffffff	Leksands IF|Leksand
wpvvyr1421609878	c8102e	00843d	MoDo Hockey|MoDo
3p58o01571572794	5a9822	ef2322	Mora IK|Mora
lxq87h1700826490	e93137	101010	Nybro Vikings|Nybro
5jkc0q1700826206	0064b0	f8db12	Södertälje SK|Södertälje
fu3agb1718712090	101010	c9a35a	Vimmerby HC|Vimmerby
gx7bzm1719659863	102039	fec700	Visby/Roma HK|Visby/Roma
5u1a2i1700826227	fdd200	101010	Västerås IK|VIK Västerås HK|VIK Västerås
hgrpy21700826197	006733	ffee00	Östersunds IK|Östersund""",
    "Liiga": """3ktweu1615670043	e61e32	082868	HIFK
4291v21615843616	d77f21	101010	HPK
c6omqh1615670134	fdca00	101010	Ilves
2hrpny1615901190	101010	ffffff	JYP
d55kx01615576109	ee1c24	fff400	Jokerit
alp8i31615845277	003172	fcf9e1	Jukurit
60lpvs1615670221	9e1517	fbcc19	KalPa
zighik1744201970	003da5	f3b301	Kiekko-Espoo|K-Espoo
fbwm0n1615670466	e8762d	101010	KooKoo
vd4yxz1615671162	101010	fce185	Kärpät
dwta4b1630267680	003da5	fbdd00	Lukko|Lukko Rauma
dv3nvi1615670617	02113a	89c6eb	Pelicans
ti4o4d1615844188	fee400	101010	SaiPa
l3l2nt1615670942	c8102e	101010	Vaasan Sport|Sport
fb4gwa1615670833	231f20	ffffff	TPS|TPS Turku
zlgguo1615670725	042077	f3680e	Tappara
wdlopg1615669899	e61e23	101010	Ässät""",
}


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
    for league, teams in HOCKEY.items():
        rows += [[league, *f"badge/{line}".split("\t")] for line in teams.splitlines()]
    unknown = (set(ALIASES) | PLAIN_CRESTS) - {row[4].split("|")[0] for row in rows}
    if unknown:
        raise SystemExit(f"No team has these names any more: {sorted(unknown)}")
    OUT.write_text("".join("\t".join(row) + "\n" for row in rows), encoding="utf-8")


if __name__ == "__main__":
    main()
