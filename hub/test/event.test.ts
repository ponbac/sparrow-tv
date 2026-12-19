import { describe, expect, it } from 'vitest'
import { classifierInput, type EventText } from '../src/event'

const inputOf = (fields: Partial<EventText>) => classifierInput({ title: 'Listing', group: 'XYZ', ...fields })

describe('classifierInput', () => {
  it('sends the group, both sides instead of the title, and the label', () => {
    expect(inputOf({ title: 'Paris FC ‧ Le Mans XYZ 5', home: 'Paris FC', away: 'Le Mans', label: 'Ligue 2', group: 'XYZ SE' })).toBe(
      'Channel group: XYZ SE\nSides: Paris FC vs Le Mans\nLabel: Ligue 2',
    )
  })

  it('sends the title when a side is missing', () => {
    expect(inputOf({ title: 'Biathlon: World Cup Östersund', home: 'Sweden' })).toBe(
      'Channel group: XYZ\nListing: Biathlon: World Cup Östersund',
    )
  })

  it('leaves out the group line for a Channel without a Channel Group', () => {
    expect(inputOf({ title: 'Wimbledon Centre Court', group: '' })).toBe('Listing: Wimbledon Centre Court')
  })

  it('is identical for the same listing with different spacing or Unicode composition', () => {
    const composed = inputOf({ home: 'Malmö FF', away: 'AIK' })
    expect(inputOf({ home: 'Malmö  FF', away: ' AIK' })).toBe(composed)
  })

  it.each([
    ['label', { label: 'Hockey World Championship' }, { label: 'World Cup qualifier' }],
    ['group', { group: 'XYZ Hockey' }, { group: 'XYZ Football' }],
  ])('keeps the %s, which separates the same sides in two sports', (_case, left, right) => {
    const sides = { home: 'Sweden', away: 'Finland' }
    expect(inputOf({ ...sides, ...left })).not.toBe(inputOf({ ...sides, ...right }))
  })
})
