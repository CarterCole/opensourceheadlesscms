import { useCallback, useEffect, useState } from 'react'
import { apiDelete, apiGet, apiPost, useAdminConfig } from '../lib/api'
import { Copy, Send, Trash2, Webhook as WebhookIcon } from 'lucide-react'

interface Hook {
  id: string
  name: string
  url: string
  events: string[]
  content_types: string[]
  last_status: number | null
  last_error: string | null
  last_delivered_at: string | null
}

interface ConfigHook {
  url: string
  events: string[]
  content_types: string[]
}

const EVENT_HELP =
  'Comma-separated: *, article.*, *.published, article.updated. Events: created, updated, deleted, transitioned, published, unpublished.'

export default function Webhooks() {
  const { config } = useAdminConfig()
  const [hooks, setHooks] = useState<Hook[]>([])
  const [configHooks, setConfigHooks] = useState<ConfigHook[]>([])
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<string | null>(null)
  const [name, setName] = useState('')
  const [url, setUrl] = useState('')
  const [events, setEvents] = useState('*.published, *.unpublished')
  const [types, setTypes] = useState<string[]>([])
  const [secret, setSecret] = useState<{ name: string; secret: string } | null>(null)
  const [testResult, setTestResult] = useState<Record<string, string>>({})

  const load = useCallback(() => {
    apiGet<{ webhooks: Hook[]; config_webhooks: ConfigHook[] }>('/api/admin/webhooks')
      .then((d) => {
        setHooks(d.webhooks)
        setConfigHooks(d.config_webhooks)
      })
      .catch((e: Error) => setError(e.message))
      .finally(() => setLoading(false))
  }, [])
  useEffect(load, [load])

  async function create(e: React.FormEvent) {
    e.preventDefault()
    setError(null)
    try {
      const h = await apiPost<Hook & { secret: string }>('/api/admin/webhooks', {
        name,
        url,
        events: events.split(',').map((s) => s.trim()).filter(Boolean),
        content_types: types,
      })
      setSecret({ name: h.name, secret: h.secret })
      setName('')
      setUrl('')
      load()
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    }
  }

  async function test(h: Hook) {
    setTestResult((r) => ({ ...r, [h.id]: 'Sending…' }))
    try {
      const r = await apiPost<{ ok: boolean; status: number | null; error: string | null }>(
        `/api/admin/webhooks/${encodeURIComponent(h.id)}/test`,
        {},
      )
      setTestResult((x) => ({ ...x, [h.id]: r.ok ? `OK (${r.status})` : `Failed: ${r.error}` }))
      load()
    } catch (err) {
      setTestResult((x) => ({ ...x, [h.id]: String(err) }))
    }
  }

  async function remove(h: Hook) {
    if (!window.confirm(`Delete webhook "${h.name}"?`)) return
    await apiDelete(`/api/admin/webhooks/${encodeURIComponent(h.id)}`)
    load()
  }

  const input = 'rounded-md border border-gray-300 px-3 py-2 text-sm'
  const lastResult = (h: Hook) =>
    !h.last_delivered_at
      ? 'Never sent'
      : `${h.last_error ? `Failed (${h.last_error})` : `OK (${h.last_status})`} · ${new Date(h.last_delivered_at).toLocaleString()}`

  return (
    <div className="space-y-6">
      <div>
        <h1 className="text-2xl font-bold text-gray-900">Webhooks</h1>
        <p className="mt-1 text-sm text-gray-500">
          Call a URL when content changes, for example to rebuild a static site or clear a CDN.
          Requests are signed with <code className="font-mono text-xs">X-CMS-Signature</code> and
          carry only the fields the public can see.
        </p>
      </div>

      {secret && (
        <div className="rounded-xl border border-green-300 bg-green-50 p-4">
          <p className="text-sm font-medium text-green-800">
            Signing secret for “{secret.name}”. Copy it now; it won’t be shown again.
          </p>
          <div className="mt-2 flex items-center gap-2">
            <code className="flex-1 break-all rounded-sm bg-white px-2 py-1 font-mono text-xs">{secret.secret}</code>
            <button
              type="button"
              className="rounded-md border border-gray-300 bg-white p-2 hover:bg-gray-50"
              onClick={() => void navigator.clipboard.writeText(secret.secret)}
              aria-label="Copy secret"
            >
              <Copy size={14} />
            </button>
          </div>
        </div>
      )}

      <form onSubmit={create} className="space-y-3 rounded-xl border border-gray-200 bg-white p-4 shadow-xs">
        <div className="flex flex-wrap gap-3">
          <label className="flex flex-col text-xs font-medium text-gray-600">
            Name
            <input className={input} value={name} onChange={(e) => setName(e.target.value)} placeholder="Rebuild site" required maxLength={100} />
          </label>
          <label className="flex flex-1 flex-col text-xs font-medium text-gray-600">
            URL
            <input className={input} type="url" value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://api.netlify.com/build_hooks/…" required />
          </label>
        </div>
        <label className="flex flex-col text-xs font-medium text-gray-600">
          Events
          <input className={input} value={events} onChange={(e) => setEvents(e.target.value)} required />
          <span className="mt-1 font-normal text-gray-400">{EVENT_HELP}</span>
        </label>
        {config && config.content_types.length > 1 && (
          <fieldset className="text-xs font-medium text-gray-600">
            <legend>Only these types (none ticked = all)</legend>
            <div className="flex flex-wrap gap-3 py-1">
              {config.content_types.map((ct) => (
                <label key={ct.name} className="flex items-center gap-1 font-normal">
                  <input
                    type="checkbox"
                    checked={types.includes(ct.name)}
                    onChange={(e) => setTypes((cur) => (e.target.checked ? [...cur, ct.name] : cur.filter((x) => x !== ct.name)))}
                  />
                  {ct.label || ct.name}
                </label>
              ))}
            </div>
          </fieldset>
        )}
        <button type="submit" className="flex items-center gap-1 rounded-md bg-brand-600 px-4 py-2 text-sm font-medium text-white hover:bg-brand-700">
          <WebhookIcon size={14} /> Add webhook
        </button>
      </form>

      {error && <p className="text-sm text-red-600">{error}</p>}
      {loading && <p className="text-sm text-gray-400">Loading…</p>}
      {!loading && hooks.length === 0 && <p className="text-sm text-gray-500">No webhooks yet.</p>}

      {hooks.length > 0 && (
        <div className="divide-y divide-gray-100 rounded-xl border border-gray-200 bg-white shadow-xs">
          {hooks.map((h) => (
            <div key={h.id} className="flex items-start justify-between gap-4 p-4">
              <div className="min-w-0 text-sm">
                <p className="font-medium text-gray-800">{h.name}</p>
                <p className="truncate font-mono text-xs text-gray-500">{h.url}</p>
                <p className="mt-1 text-xs text-gray-500">
                  {h.events.join(', ')}
                  {h.content_types.length > 0 && ` · ${h.content_types.join(', ')}`}
                </p>
                <p className="text-xs text-gray-400">{testResult[h.id] ?? lastResult(h)}</p>
              </div>
              <div className="flex shrink-0 gap-2">
                <button type="button" onClick={() => void test(h)} className="flex items-center gap-1 rounded-md border border-gray-300 px-2 py-1 text-xs text-gray-600 hover:bg-gray-50">
                  <Send size={12} /> Test
                </button>
                <button type="button" onClick={() => void remove(h)} className="text-gray-400 hover:text-red-600" aria-label={`Delete ${h.name}`}>
                  <Trash2 size={16} />
                </button>
              </div>
            </div>
          ))}
        </div>
      )}

      {configHooks.length > 0 && (
        <div>
          <h2 className="mb-2 text-sm font-semibold text-gray-700">From cms.toml (read-only)</h2>
          <ul className="space-y-1 text-xs text-gray-500">
            {configHooks.map((h, i) => (
              <li key={i} className="font-mono">
                {h.url} · {h.events.join(', ')}
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  )
}
