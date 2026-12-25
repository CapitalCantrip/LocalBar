import { useEffect, useState } from 'react'
import { listen } from '@tauri-apps/api/event'
import { ipc, type ParamSchemaEntry } from '../ipc'
import { type CanonicalParam, type ParamValue, type ParamValues, type ServerInstanceConfig } from '../types'
import { NO_EDITS, withEdits, type ParamEdits } from './paramEdits'
import { s } from './styles'

export function ParamEditor({ instance, onRefresh }: {
  instance: ServerInstanceConfig
  onRefresh: () => void
}) {
  const [loaded, setLoaded] = useState<ParamValues | null>(null)
  const [edits, setEdits] = useState<ParamEdits>(NO_EDITS)
  const [schema, setSchema] = useState<ParamSchemaEntry[]>([])
  const [busy, setBusy] = useState(false)
  const [reloads, setReloads] = useState(0)
  const [takesEffectOnNextStart, setTakesEffectOnNextStart] = useState(false)

  useEffect(() => {
    setTakesEffectOnNextStart(false)
  }, [instance.selected_model_key])

  useEffect(() => {
    const unlisten = listen('phase-changed', () => setReloads(n => n + 1))
    return () => { void unlisten.then(f => f()) }
  }, [])

  useEffect(() => {
    let current = true
    ipc.getEffectiveParams(instance.id).then(p => { if (current) setLoaded(p) }).catch(() => {})
    return () => { current = false }
  }, [instance.id, instance.selected_model_key, reloads])

  useEffect(() => {
    ipc.getParamSchema(instance.server_type).then(setSchema).catch(() => {})
  }, [instance.server_type])

  const setField = (key: CanonicalParam, raw: string, kind: 'double' | 'int') => {
    const num = kind === 'int' ? parseInt(raw, 10) : parseFloat(raw)
    if (raw !== '' && isNaN(num)) return
    const value = raw === '' ? null : { type: kind, value: num } as ParamValue
    setEdits(prev => ({ ...prev, values: { ...prev.values, [key]: value } }))
  }

  const apply = async (params: ParamValues) => {
    setBusy(true)
    try {
      const saved = await ipc.updateInstanceParams(instance.id, params)
      setTakesEffectOnNextStart(saved.takes_effect_on_next_start)
      setLoaded(params)
      setEdits(NO_EDITS)
      setReloads(n => n + 1)
      onRefresh()
    } finally { setBusy(false) }
  }

  if (!loaded) return null
  const params = withEdits(loaded, edits)

  return (
    <div style={s.field}>
      <span style={s.fieldLabel}>Parameters</span>
      {schema.map(f => (
        <div key={f.key} style={{ display: 'flex', alignItems: 'center', gap: 8, marginBottom: 4 }}>
          <label style={{ fontSize: 12, color: '#555', width: 110 }}>{f.label}</label>
          <input
            style={{ ...s.input, width: 90 }}
            type="number"
            step={f.kind === 'double' ? '0.01' : '1'}
            value={(params.values[f.key]?.value as number | undefined) ?? ''}
            disabled={busy}
            onChange={e => setField(f.key, e.target.value, f.kind)}
          />
        </div>
      ))}
      <div style={{ marginBottom: 4 }}>
        <label style={{ fontSize: 12, color: '#555' }}>System prompt</label>
        <textarea
          style={{ ...s.input, height: 56, marginTop: 4, resize: 'vertical' as const, display: 'block' }}
          value={edits.systemPrompt ?? loaded.system_prompt ?? ''}
          disabled={busy}
          onChange={e => setEdits(prev => ({ ...prev, systemPrompt: e.target.value }))}
          placeholder="Optional system prompt…"
        />
      </div>
      <button style={s.btn()} onClick={() => apply(params)} disabled={busy}>
        {busy ? 'Saving…' : 'Save params'}
      </button>
      {takesEffectOnNextStart && <span style={s.refreshNote}>Saved. Takes effect on next start.</span>}
    </div>
  )
}
