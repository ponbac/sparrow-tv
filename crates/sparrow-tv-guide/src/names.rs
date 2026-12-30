//! What the names in our own tables are called in other languages. The English ones also
//! identify a sport, league or team in saved preferences.

use sparrow_core::{Sport, SportsEvent};
use sparrow_language::{Language, Text, text};

/// The channels of a playlist that are in no group.
pub const UNGROUPED: Text = text("Ungrouped", "Utan grupp");

/// The name of a sport, league or team of ours. Most leagues and teams have only one.
pub fn local_name(name: &str, language: Language) -> &str {
    match language {
        Language::English => name,
        Language::Swedish => match Sport::from_name(name) {
            Some(sport) => swedish_sport(sport),
            None => swedish_name(name),
        },
    }
}

/// The competition, or else what a listing calls the occasion.
pub fn occasion(event: &SportsEvent, language: Language) -> Option<&str> {
    let competition = event.competition.map(|name| local_name(name, language));
    competition.or_else(|| event.occasion())
}

const fn swedish_sport(sport: Sport) -> &'static str {
    match sport {
        Sport::Alpine => "Alpin skidåkning",
        Sport::AmericanFootball => "Amerikansk fotboll",
        Sport::Athletics => "Friidrott",
        Sport::Bandy => "Bandy",
        Sport::Basketball => "Basket",
        Sport::Biathlon => "Skidskytte",
        Sport::CrossCountry => "Längdskidor",
        Sport::Cycling => "Cykel",
        Sport::Darts => "Dart",
        Sport::Fighting => "Boxning och MMA",
        Sport::Floorball => "Innebandy",
        Sport::Football => "Fotboll",
        Sport::Freestyle => "Freestyle och snowboard",
        Sport::Golf => "Golf",
        Sport::Handball => "Handboll",
        Sport::HorseRacing => "Hästsport",
        Sport::IceHockey => "Ishockey",
        Sport::Motorsport => "Motorsport",
        Sport::Powerboat => "Båtracing",
        Sport::Shooting => "Skytte",
        Sport::SkiJumping => "Backhoppning",
        Sport::Sliding => "Bob och rodel",
        Sport::Tennis => "Tennis",
        Sport::Volleyball => "Volleyboll",
    }
}

fn swedish_name(name: &str) -> &str {
    match name {
        "Women" => "Damer",
        "Youth" => "Ungdom",
        "League Cup" => "Ligacupen",
        "Albania" => "Albanien",
        "Algeria" => "Algeriet",
        "Armenia" => "Armenien",
        "Australia" => "Australien",
        "Austria" => "Österrike",
        "Azerbaijan" => "Azerbajdzjan",
        "Belgium" => "Belgien",
        "Bosnia-Herzegovina" => "Bosnien och Hercegovina",
        "Brazil" => "Brasilien",
        "Bulgaria" => "Bulgarien",
        "Canada" => "Kanada",
        "Cape Verde" => "Kap Verde",
        "Congo DR" => "Kongo-Kinshasa",
        "Croatia" => "Kroatien",
        "Cyprus" => "Cypern",
        "Czechia" => "Tjeckien",
        "Denmark" => "Danmark",
        "Egypt" => "Egypten",
        "Estonia" => "Estland",
        "Faroe Islands" => "Färöarna",
        "France" => "Frankrike",
        "Georgia" => "Georgien",
        "Germany" => "Tyskland",
        "Greece" => "Grekland",
        "Hungary" => "Ungern",
        "Iceland" => "Island",
        "Iraq" => "Irak",
        "Italy" => "Italien",
        "Ivory Coast" => "Elfenbenskusten",
        "Jordan" => "Jordanien",
        "Kazakhstan" => "Kazakstan",
        "Latvia" => "Lettland",
        "Lithuania" => "Litauen",
        "Luxembourg" => "Luxemburg",
        "Mexico" => "Mexiko",
        "Moldova" => "Moldavien",
        "Morocco" => "Marocko",
        "Netherlands" => "Nederländerna",
        "New Zealand" => "Nya Zeeland",
        "North Macedonia" => "Nordmakedonien",
        "Northern Ireland" => "Nordirland",
        "Norway" => "Norge",
        "Poland" => "Polen",
        "Republic of Ireland" => "Irland",
        "Romania" => "Rumänien",
        "Saudi Arabia" => "Saudiarabien",
        "Scotland" => "Skottland",
        "Serbia" => "Serbien",
        "Slovakia" => "Slovakien",
        "Slovenia" => "Slovenien",
        "South Africa" => "Sydafrika",
        "South Korea" => "Sydkorea",
        "Spain" => "Spanien",
        "Sweden" => "Sverige",
        "Switzerland" => "Schweiz",
        "Tunisia" => "Tunisien",
        "Türkiye" => "Turkiet",
        "Ukraine" => "Ukraina",
        "United States" => "USA",
        name => name,
    }
}
