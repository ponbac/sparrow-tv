/**
 * Sport: the closed set of sport labels the Hub assigns to Events.
 *
 * The wire values and the choices offered to the decision model derive from
 * {@link SPORTS}, and so does validation: the parsers of model answers (`decision-model.ts`),
 * sport Follows and watch-record subjects, and the stored-row parsers in `d1-enrichment-cache.ts`
 * and `history.ts` all use {@link SPORT_IDS}. D1 has no constraint on Sport ids, so
 * adding a Sport means adding it here; the decision model's cache identity changes with
 * it, so no cached answer to the old question is reused. The model also gets one choice
 * that is not a Sport, for a listing that does not say which sport (`decision-model.ts`).
 */

/** Every Sport id with the description the decision model sees for it. */
export const SPORTS = {
  football: 'Association football (soccer), any league, cup or national team',
  ice_hockey: 'Ice hockey, including SHL, HockeyAllsvenskan, NHL, KHL and national teams',
  handball: 'Team handball, including Handbollsligan and EHF competitions',
  basketball: 'Basketball, including NBA, EuroLeague and domestic leagues',
  floorball: 'Floorball (innebandy), including SSL',
  bandy: 'Bandy, played on ice with a ball, including Elitserien bandy',
  tennis: 'Tennis and padel',
  motorsport: 'Motor racing of any kind: Formula 1, rally, MotoGP, speedway, NASCAR',
  winter: 'Winter sports: alpine and cross-country skiing, biathlon, ski jumping, skating',
  combat: 'Combat sports: boxing, MMA, UFC, wrestling, judo',
  golf: 'Golf',
  cue_darts: 'Snooker, pool, billiards and darts',
  equestrian: 'Horse racing, trotting (travsport) and equestrian events',
  american: 'American football (NFL, college football)',
  volleyball: 'Volleyball and beach volleyball',
  athletics: 'Athletics (track and field), marathon and road running',
  esports: 'Competitive video gaming (esports)',
  other_sport: 'A sport not listed above, such as cycling, rugby, cricket, baseball or swimming',
  not_sport: 'Not a sports broadcast: news, film, series, entertainment or a studio show',
} as const satisfies Record<string, string>

/**
 * A Sport id; the wire, the cache and the decision model share this closed set. A client
 * reads an id it does not know as `other_sport`, so adding a Sport breaks no client.
 */
export type SportId = keyof typeof SPORTS

/** All Sport ids in declaration order. */
export const SPORT_IDS: readonly [SportId, ...SportId[]] = Object.keys(SPORTS) as [
  // SAFETY: `SPORTS` is a non-empty literal object whose keys are exactly `SportId`.
  SportId,
  ...SportId[],
]
