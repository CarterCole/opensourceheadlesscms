import { useCallback, useEffect, useState } from 'react'
import { apiDelete, apiGet, apiPost } from '../lib/api'
import { useAuthStore } from '../lib/store'
import { Copy, KeyRound, Trash2 } from 'lucide-react'

type Kind = 'content' | 'admin'

interface ApiKey {
  id: string
  name: string
  kind: Kind
  roles: string[]
  expires_at: string | null
  last_used: string | null
  created_at: string
}

interface CreatedKey extends ApiKey {
  key: string
}

const fmt = (d: string | null) => (d ? new Date(d).toLocaleString() : '—')

export default function ApiKeys() {
  const roles = useAuthStore((s) => s.roles)
  const [keys, setKeys] = useState<ApiKey[]>([])
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<string | null>(null)
  const [name, setName] = useState('')
  const [kind, setKind] = useState<Kind>('content')
  const [chosenRoles, setChosenRoles] = useState<string[]>([])
  const [expires, setExpires] = useState('')
  const [created, setCreated] = useState<CreatedKey | null>(null)

  const load = useCallback(() => {
    apiGet<{ keys: ApiKey[] }>('/api/admin/api-keys')
      .then((d) => setKeys(d.keys))
      .catch((e: Error) => setError(e.message))
      .finally(() => setLoading(false))
  }, [])

  useEffect(load, [load])

  async function create(e: React.FormEvent) {
    e.preventDefault()
    setError(null)
    try {
      const body: Record<string, unknown> = { name, kind }
      if (kind === 'admin' && chosenRoles.length > 0) body.roles = chosenRoles
      if (expires) body.expires_in_days = Number(expires)
      const k = await apiPost<CreatedKey>('/api/admin/api-keys', body)
      setCreated(k)
      setName('')
      load()
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    }
  }

  async function revoke(k: ApiKey) {
    if (!window.confirm(`Revoke "${k.name}"? Anything using it stops working at once.`)) return
    try {
      await apiDelete(`/api/admin/api-keys/${encodeURIComponent(k.id)}`)
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    }
    load()
  }

  const input = 'rounded-md border border-gray-300 px-3 py-2 text-sm'

  return (
    <div className="space-y-6">
      <div>
        <h1 className="text-2xl font-bold text-gray-900">API keys</h1>
        <p className="mt-1 text-sm text-gray-500">
          A <b>content key</b> reads published content and is safe to put in a website. An{' '}
          <b>admin key</b> acts as you, limited to the roles you pick, for build steps and
          scripts. Keep admin keys secret.
        </p>
      </div>

      {created && (
        <div className="rounded-xl border border-green-300 bg-green-50 p-4">
          <p className="text-sm font-medium text-green-800">
            Copy “{created.name}” now. It won’t be shown again.
          </p>
          <div className="mt-2 flex items-center gap-2">
            <code className="flex-1 break-all rounded-sm bg-white px-2 py-1 font-mono text-xs">
              {created.key}
            </code>
            <button
              type="button"
              className="rounded-md border border-gray-300 bg-white p-2 hover:bg-gray-50"
              onClick={() => void navigator.clipboard.writeText(created.key)}
              aria-label="Copy key"
            >
              <Copy size={14} />
            </button>
          </div>
          <p className="mt-2 text-xs text-green-700">
            Send it as <code>Authorization: Bearer …</code>
            {created.kind === 'content' && <>, or as <code>?key=…</code> on read requests</>}.
          </p>
        </div>
      )}

      <form
        onSubmit={create}
        className="flex flex-wrap items-end gap-3 rounded-xl border border-gray-200 bg-white p-4 shadow-xs"
      >
        <label className="flex flex-col text-xs font-medium text-gray-600">
          Name
          <input
            className={input}
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder="Marketing site"
            required
            maxLength={100}
          />
        </label>
        <label className="flex flex-col text-xs font-medium text-gray-600">
          Kind
          <select className={input} value={kind} onChange={(e) => setKind(e.target.value as Kind)}>
            <option value="content">Content (read-only)</option>
            <option value="admin">Admin</option>
          </select>
        </label>
        {kind === 'admin' && (
          <fieldset className="flex flex-col text-xs font-medium text-gray-600">
            <legend>Roles (none ticked = all of yours)</legend>
            <div className="flex gap-3 py-2">
              {roles.map((r) => (
                <label key={r} className="flex items-center gap-1 font-normal">
                  <input
                    type="checkbox"
                    checked={chosenRoles.includes(r)}
                    onChange={(e) =>
                      setChosenRoles((cur) =>
                        e.target.checked ? [...cur, r] : cur.filter((x) => x !== r),
                      )
                    }
                  />
                  {r}
                </label>
              ))}
            </div>
          </fieldset>
        )}
        <label className="flex flex-col text-xs font-medium text-gray-600">
          Expires after (days)
          <input
            className={`${input} w-32`}
            type="number"
            min={1}
            max={3650}
            value={expires}
            onChange={(e) => setExpires(e.target.value)}
            placeholder="never"
          />
        </label>
        <button
          type="submit"
          className="flex items-center gap-1 rounded-md bg-brand-600 px-4 py-2 text-sm font-medium text-white hover:bg-brand-700"
        >
          <KeyRound size={14} /> Create key
        </button>
      </form>

      {error && <p className="text-sm text-red-600">{error}</p>}
      {loading && <p className="text-sm text-gray-400">Loading…</p>}

      {!loading && keys.length === 0 && (
        <p className="text-sm text-gray-500">You have no API keys yet.</p>
      )}

      {keys.length > 0 && (
        <div className="overflow-hidden rounded-xl border border-gray-200 bg-white shadow-xs">
          <table className="min-w-full divide-y divide-gray-200 text-sm">
            <thead className="bg-gray-50 text-left text-xs font-semibold uppercase tracking-wider text-gray-500">
              <tr>
                <th className="px-4 py-3">Name</th>
                <th className="px-4 py-3">Kind</th>
                <th className="px-4 py-3">Last used</th>
                <th className="px-4 py-3">Expires</th>
                <th className="px-4 py-3">Created</th>
                <th className="px-4 py-3" />
              </tr>
            </thead>
            <tbody className="divide-y divide-gray-100">
              {keys.map((k) => (
                <tr key={k.id}>
                  <td className="px-4 py-3 font-medium text-gray-800">{k.name}</td>
                  <td className="px-4 py-3 text-gray-600">
                    {k.kind === 'admin' ? `Admin (${k.roles.join(', ')})` : 'Content'}
                  </td>
                  <td className="px-4 py-3 text-gray-500">{fmt(k.last_used)}</td>
                  <td className="px-4 py-3 text-gray-500">{fmt(k.expires_at)}</td>
                  <td className="px-4 py-3 text-gray-500">{fmt(k.created_at)}</td>
                  <td className="px-4 py-3 text-right">
                    <button
                      type="button"
                      onClick={() => void revoke(k)}
                      className="text-gray-400 hover:text-red-600"
                      aria-label={`Revoke ${k.name}`}
                    >
                      <Trash2 size={16} />
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  )
}
