import { useEffect, useState } from 'react'
import { ArrowRight, Plus, Save, Trash2 } from 'lucide-react'
import { getRedirects, saveRedirects, RedirectValidationError, type RedirectRule } from '../lib/api'

const input =
  'block w-full rounded-md border border-gray-300 px-2.5 py-1.5 font-mono text-sm focus:border-brand-500 focus:outline-hidden focus:ring-1 focus:ring-brand-500 disabled:bg-gray-50'

export default function Redirects() {
  const [rules, setRules] = useState<RedirectRule[]>([])
  const [canEdit, setCanEdit] = useState(false)
  const [loading, setLoading] = useState(true)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [rowErrors, setRowErrors] = useState<Record<number, string>>({})
  const [saved, setSaved] = useState(false)

  useEffect(() => {
    getRedirects()
      .then((r) => {
        setRules(r.redirects)
        setCanEdit(r.can_edit)
      })
      .catch((e: unknown) => {
        const msg = e instanceof Error ? e.message : String(e)
        setError(msg.includes('403') || msg === '' ? 'You do not have permission to view redirects.' : msg)
      })
      .finally(() => setLoading(false))
  }, [])

  const update = (i: number, patch: Partial<RedirectRule>) => {
    setRules((rs) => rs.map((r, j) => (j === i ? { ...r, ...patch } : r)))
    setSaved(false)
  }

  const save = async () => {
    setSaving(true)
    setError(null)
    setRowErrors({})
    // Drop blank rows first, so error indexes from the server match the rows shown.
    const toSave = rules.filter((x) => x.from.trim() || x.to.trim())
    setRules(toSave)
    try {
      const r = await saveRedirects(toSave)
      setRules(r.redirects)
      setSaved(true)
    } catch (e) {
      if (e instanceof RedirectValidationError) {
        setRowErrors(Object.fromEntries(e.errors.map((x) => [x.index, x.error])))
        setError('Fix the highlighted rows, then save again.')
      } else {
        setError(e instanceof Error ? e.message : String(e))
      }
    } finally {
      setSaving(false)
    }
  }

  return (
    <div className="mx-auto max-w-4xl">
      <div className="mb-6 flex items-start justify-between gap-4">
        <div>
          <h1 className="text-2xl font-bold text-gray-900">Redirects</h1>
          <p className="mt-1 max-w-2xl text-sm text-gray-500">
            Your site reads these from <code className="font-mono">/api/v1/redirects</code>. Use an exact path, or end
            the <em>from</em> path with <code className="font-mono">*</code> to match everything under it. A{' '}
            <code className="font-mono">*</code> in the target is replaced with what matched.
          </p>
        </div>
        {canEdit && (
          <button
            onClick={save}
            disabled={saving}
            className="inline-flex shrink-0 items-center gap-2 rounded-md bg-brand-600 px-4 py-2 text-sm font-medium text-white hover:bg-brand-700 disabled:opacity-50"
          >
            <Save size={15} />
            {saving ? 'Saving…' : saved ? 'Saved' : 'Save'}
          </button>
        )}
      </div>

      {error && <div className="mb-4 rounded-md bg-red-50 px-4 py-3 text-sm text-red-700">{error}</div>}

      {loading ? (
        <p className="text-sm text-gray-500">Loading…</p>
      ) : (
        <div className="rounded-xl border border-gray-200 bg-white p-4 shadow-xs">
          {rules.length === 0 && <p className="px-1 py-6 text-center text-sm text-gray-500">No redirects yet.</p>}
          {rules.length > 0 && (
            <div className="mb-2 grid grid-cols-[1fr_auto_1fr_auto_auto] gap-2 px-1 text-xs font-semibold uppercase tracking-wide text-gray-400">
              <span>From</span>
              <span />
              <span>To</span>
              <span>Permanent</span>
              <span />
            </div>
          )}
          {rules.map((r, i) => (
            <div key={i} className="mb-2">
              <div className="grid grid-cols-[1fr_auto_1fr_auto_auto] items-center gap-2">
                <input
                  value={r.from}
                  onChange={(e) => update(i, { from: e.target.value })}
                  placeholder="/old-path"
                  disabled={!canEdit}
                  aria-label={`Redirect ${i + 1} from`}
                  className={`${input} ${rowErrors[i] ? 'border-red-400' : ''}`}
                />
                <ArrowRight size={14} className="text-gray-400" />
                <input
                  value={r.to}
                  onChange={(e) => update(i, { to: e.target.value })}
                  placeholder="/new-path or https://…"
                  disabled={!canEdit}
                  aria-label={`Redirect ${i + 1} to`}
                  className={`${input} ${rowErrors[i] ? 'border-red-400' : ''}`}
                />
                <label className="flex items-center justify-center gap-1.5 px-2 text-xs text-gray-600" title="301 when on, 302 when off">
                  <input
                    type="checkbox"
                    checked={r.permanent}
                    onChange={(e) => update(i, { permanent: e.target.checked })}
                    disabled={!canEdit}
                    className="h-4 w-4 rounded-sm border-gray-300 text-brand-600"
                  />
                  {r.permanent ? '301' : '302'}
                </label>
                <button
                  onClick={() => {
                    setRules((rs) => rs.filter((_, j) => j !== i))
                    setSaved(false)
                  }}
                  disabled={!canEdit}
                  aria-label={`Delete redirect ${i + 1}`}
                  className="rounded-sm p-1.5 text-gray-400 hover:bg-red-50 hover:text-red-600 disabled:invisible"
                >
                  <Trash2 size={14} />
                </button>
              </div>
              {rowErrors[i] && <p className="mt-1 px-1 text-xs text-red-600">{rowErrors[i]}</p>}
            </div>
          ))}
          {canEdit && (
            <button
              onClick={() => {
                setRules((rs) => [...rs, { from: '', to: '', permanent: true }])
                setSaved(false)
              }}
              className="mt-2 inline-flex items-center gap-1.5 rounded-md px-2 py-1.5 text-sm text-brand-700 hover:bg-brand-50"
            >
              <Plus size={14} /> Add redirect
            </button>
          )}
        </div>
      )}
    </div>
  )
}
