import { type CanonicalParam, type ParamValue, type ParamValues } from '../types'

export type ParamEdits = {
  values: { [key in CanonicalParam]?: ParamValue | null }
  systemPrompt?: string
}

export const NO_EDITS: ParamEdits = { values: {} }

export function withEdits(loaded: ParamValues, edits: ParamEdits): ParamValues {
  const merged = Object.entries({ ...loaded.values, ...edits.values }).filter(([, value]) => value !== null)
  const systemPrompt = edits.systemPrompt ?? loaded.system_prompt
  return { values: Object.fromEntries(merged), system_prompt: systemPrompt || null }
}
