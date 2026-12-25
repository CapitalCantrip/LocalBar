import { describe, expect, it } from 'vitest'
import { type ParamValues } from '../types'
import { NO_EDITS, withEdits } from './paramEdits'

const loaded: ParamValues = {
  values: { temperature: { type: 'double', value: 0.7 } },
  system_prompt: 'be brief',
}

describe('withEdits', () => {
  it('shows the loaded params when nothing was edited', () => {
    expect(withEdits(loaded, NO_EDITS)).toEqual(loaded)
  })

  it('keeps an unsaved edit when newer params are loaded', () => {
    const edits = { values: { temperature: { type: 'double' as const, value: 0.33 } } }
    const newer: ParamValues = { ...loaded, system_prompt: 'new' }
    expect(withEdits(newer, edits)).toEqual({ values: edits.values, system_prompt: 'new' })
  })

  it('leaves out a cleared field and a cleared system prompt', () => {
    expect(withEdits(loaded, { values: { temperature: null }, systemPrompt: '' })).toEqual({ values: {}, system_prompt: null })
  })
})
