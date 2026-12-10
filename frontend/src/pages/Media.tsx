import { useCallback, useEffect, useState } from 'react'
import { Copy, ImagePlus, Trash2 } from 'lucide-react'
import { deleteMedia, listMedia, pickImageFile, uploadMedia, type MediaItem } from '../lib/api'

function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(0)} KB`
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`
}

/** Smallest resized copy, for thumbnails; the original when there are none. */
function thumb(m: MediaItem): string {
  const widths = Object.keys(m.sizes).map(Number).sort((a, b) => a - b)
  return widths.length ? m.sizes[String(widths[0])] : m.url
}

export default function Media() {
  const [items, setItems] = useState<MediaItem[]>([])
  const [total, setTotal] = useState(0)
  const [page, setPage] = useState(1)
  const [loading, setLoading] = useState(true)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [copied, setCopied] = useState<string | null>(null)

  const load = useCallback(async () => {
    setLoading(true)
    try {
      const data = await listMedia(page)
      setItems(data.items)
      setTotal(data.total)
      setError(null)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setLoading(false)
    }
  }, [page])

  useEffect(() => {
    load()
  }, [load])

  const upload = async () => {
    const file = await pickImageFile()
    if (!file) return
    const alt = window.prompt('Alt text (describe the image for screen readers)') ?? ''
    setBusy(true)
    try {
      await uploadMedia(file, alt)
      // The newest upload is on page 1. Changing the page reloads through the effect;
      // already on page 1, reload here.
      if (page === 1) await load()
      else setPage(1)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  const remove = async (m: MediaItem) => {
    if (!window.confirm(`Delete ${m.filename}? Content that links to it will show a broken image.`)) return
    try {
      await deleteMedia(m.id)
      await load()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    }
  }

  const copy = async (m: MediaItem) => {
    const abs = new URL(m.url, window.location.origin).toString()
    await navigator.clipboard.writeText(abs)
    setCopied(m.id)
    setTimeout(() => setCopied(null), 1500)
  }

  const pages = Math.max(1, Math.ceil(total / 40))

  return (
    <div>
      <div className="mb-6 flex items-center justify-between">
        <div>
          <h1 className="text-2xl font-bold text-gray-900">Media</h1>
          <p className="mt-1 text-sm text-gray-500">
            Uploaded images get resized copies for responsive srcset. {total} file{total === 1 ? '' : 's'}.
          </p>
        </div>
        <button
          onClick={upload}
          disabled={busy}
          className="inline-flex items-center gap-2 rounded-md bg-brand-600 px-4 py-2 text-sm font-medium text-white hover:bg-brand-700 disabled:opacity-50"
        >
          <ImagePlus size={16} />
          {busy ? 'Uploading…' : 'Upload image'}
        </button>
      </div>

      {error && <div className="mb-4 rounded-md bg-red-50 px-4 py-3 text-sm text-red-700">{error}</div>}

      {loading ? (
        <p className="text-sm text-gray-500">Loading…</p>
      ) : items.length === 0 ? (
        <div className="rounded-lg border-2 border-dashed border-gray-200 px-6 py-16 text-center text-sm text-gray-500">
          No media yet. Upload an image, or use the upload button in the editor.
        </div>
      ) : (
        <div className="grid grid-cols-2 gap-4 sm:grid-cols-3 lg:grid-cols-4 xl:grid-cols-5">
          {items.map((m) => (
            <div key={m.id} className="group overflow-hidden rounded-lg border border-gray-200 bg-white">
              <div className="flex aspect-4/3 items-center justify-center bg-gray-50">
                {m.content_type.startsWith('image/') ? (
                  <img src={thumb(m)} alt={m.alt ?? ''} loading="lazy" className="h-full w-full object-cover" />
                ) : (
                  <span className="text-xs uppercase text-gray-400">{m.content_type.split('/')[1]}</span>
                )}
              </div>
              <div className="px-3 py-2">
                <p className="truncate text-sm font-medium text-gray-800" title={m.filename}>
                  {m.filename}
                </p>
                <p className="text-xs text-gray-500">
                  {m.width && m.height ? `${m.width}×${m.height} · ` : ''}
                  {formatSize(m.size)}
                </p>
                <div className="mt-2 flex gap-1">
                  <button
                    onClick={() => copy(m)}
                    className="inline-flex items-center gap-1 rounded-sm px-2 py-1 text-xs text-gray-600 hover:bg-gray-100"
                  >
                    <Copy size={12} /> {copied === m.id ? 'Copied' : 'Copy URL'}
                  </button>
                  <button
                    onClick={() => remove(m)}
                    className="ml-auto inline-flex items-center gap-1 rounded-sm px-2 py-1 text-xs text-gray-500 hover:bg-red-50 hover:text-red-600"
                    aria-label={`Delete ${m.filename}`}
                  >
                    <Trash2 size={12} />
                  </button>
                </div>
              </div>
            </div>
          ))}
        </div>
      )}

      {pages > 1 && (
        <div className="mt-6 flex items-center justify-center gap-3 text-sm">
          <button disabled={page <= 1} onClick={() => setPage(page - 1)} className="rounded-sm px-3 py-1 hover:bg-gray-100 disabled:opacity-40">
            Previous
          </button>
          <span className="text-gray-500">
            Page {page} of {pages}
          </span>
          <button disabled={page >= pages} onClick={() => setPage(page + 1)} className="rounded-sm px-3 py-1 hover:bg-gray-100 disabled:opacity-40">
            Next
          </button>
        </div>
      )}
    </div>
  )
}
