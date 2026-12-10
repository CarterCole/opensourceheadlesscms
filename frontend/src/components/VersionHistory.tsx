import { useState } from 'react'
import { graphql, useLazyLoadQuery, useMutation } from 'react-relay'
import { History, Loader2, RotateCcw } from 'lucide-react'
import type { VersionHistoryQuery as VersionHistoryQueryType } from './__generated__/VersionHistoryQuery.graphql'
import type { VersionHistoryRestoreMutation as VersionHistoryRestoreMutationType } from './__generated__/VersionHistoryRestoreMutation.graphql'

const VersionsQuery = graphql`
  query VersionHistoryQuery($type: String!, $id: ID!) {
    contentVersions(type: $type, id: $id) {
      version
      status
      createdBy
      createdAt
      fields
    }
  }
`

const RestoreMutation = graphql`
  mutation VersionHistoryRestoreMutation($type: String!, $id: ID!, $version: Int!) {
    restoreContentVersion(type: $type, id: $id, version: $version) {
      id
      status
      fields
    }
  }
`

type Fields = Record<string, unknown>

/** Names of fields whose value differs between two versions. */
function changedFields(a: Fields, b: Fields): string[] {
  const keys = new Set([...Object.keys(a), ...Object.keys(b)])
  return [...keys].filter((k) => JSON.stringify(a[k] ?? null) !== JSON.stringify(b[k] ?? null)).sort()
}

interface Props {
  type: string
  id: string
  current: Fields
  /** Bumped after a save so the list refetches. */
  refreshKey: number
  onRestored: (fields: Fields, status: string) => void
}

export default function VersionHistory({ type, id, current, refreshKey, onRestored }: Props) {
  const data = useLazyLoadQuery<VersionHistoryQueryType>(
    VersionsQuery,
    { type, id },
    { fetchPolicy: 'network-only', fetchKey: refreshKey },
  )
  const [commitRestore, isRestoring] = useMutation<VersionHistoryRestoreMutationType>(RestoreMutation)
  const [error, setError] = useState<string | null>(null)
  const versions = data.contentVersions

  const restore = (version: number) => {
    if (!window.confirm(`Replace the current fields with version ${version}? The current text stays in history.`)) return
    setError(null)
    commitRestore({
      variables: { type, id, version },
      onCompleted: (r) => onRestored(r.restoreContentVersion.fields as Fields, r.restoreContentVersion.status),
      onError: (e) => setError(e.message),
    })
  }

  return (
    <div className="rounded-xl border border-gray-200 bg-white p-4 shadow-xs">
      <h2 className="mb-3 flex items-center gap-2 text-sm font-semibold text-gray-700">
        <History size={14} /> History
      </h2>
      {versions.length === 0 && <p className="text-sm text-gray-400">No earlier versions yet.</p>}
      <ol className="space-y-2">
        {versions.map((v) => {
          const changed = changedFields(v.fields as Fields, current)
          return (
            <li key={v.version} className="flex items-start justify-between gap-3 border-b border-gray-100 pb-2 last:border-0">
              <div className="min-w-0 text-sm">
                <p className="font-medium text-gray-800">
                  Version {v.version} <span className="font-normal text-gray-400">· {v.status}</span>
                </p>
                <p className="text-xs text-gray-500">
                  {new Date(v.createdAt as string).toLocaleString()} · by {v.createdBy.slice(0, 8)}
                </p>
                <p className="truncate text-xs text-gray-400">
                  {changed.length === 0 ? 'Same as now' : `Differs in: ${changed.join(', ')}`}
                </p>
              </div>
              <button
                type="button"
                disabled={isRestoring || changed.length === 0}
                onClick={() => restore(v.version)}
                className="flex shrink-0 items-center gap-1 rounded-md border border-gray-300 px-2 py-1 text-xs text-gray-600 hover:bg-gray-50 disabled:opacity-40"
              >
                {isRestoring ? <Loader2 size={12} className="animate-spin" /> : <RotateCcw size={12} />}
                Restore
              </button>
            </li>
          )
        })}
      </ol>
      {error && <p className="mt-2 text-sm text-red-600">Restore failed: {error}</p>}
    </div>
  )
}
