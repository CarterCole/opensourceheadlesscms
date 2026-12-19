import { useState } from 'react'
import { ImagePlus, X } from 'lucide-react'
import { pickImageFile, uploadMedia, type ContentTypeField } from '../lib/api'
import BlockEditor from './editor/BlockEditor'

interface Props {
  field: ContentTypeField
  value: unknown
  onChange: (val: unknown) => void
}

export default function FieldEditor({ field, value, onChange }: Props) {
  const label = field.label || field.name

  const inputClass =
    'block w-full rounded-md border border-gray-300 px-3 py-2 text-sm shadow-xs focus:border-brand-500 focus:outline-hidden focus:ring-1 focus:ring-brand-500'

  const fieldType = field.type.toLowerCase()

  if (fieldType.includes('richtext') || fieldType.includes('rich_text')) {
    return (
      <div>
        <label className="mb-1 block text-sm font-medium text-gray-700">{label}</label>
        <BlockEditor
          value={typeof value === 'string' ? value : ''}
          onChange={onChange}
        />
      </div>
    )
  }

  if (fieldType === 'image') {
    return <ImageField label={label} required={field.required} value={value} onChange={onChange} inputClass={inputClass} />
  }

  if (field.list) {
    return <ListInput label={label} value={value} onChange={onChange} className={inputClass} />
  }

  if (fieldType === 'markdown') {
    return (
      <div>
        <label className="mb-1 block text-sm font-medium text-gray-700">
          {label}
          {field.required && <span className="ml-1 text-red-500">*</span>}
        </label>
        <textarea
          value={typeof value === 'string' ? value : ''}
          onChange={(e) => onChange(e.target.value)}
          rows={Math.min(30, Math.max(6, String(value ?? '').split('\n').length + 1))}
          spellCheck
          className={`${inputClass} font-mono`}
        />
      </div>
    )
  }

  if (fieldType.includes('bool')) {
    return (
      <label className="flex items-center gap-2 text-sm font-medium text-gray-700">
        <input
          type="checkbox"
          checked={Boolean(value)}
          onChange={(e) => onChange(e.target.checked)}
          className="h-4 w-4 rounded-sm border-gray-300 text-brand-600 focus:ring-brand-500"
        />
        {label}
      </label>
    )
  }

  if (fieldType.includes('number')) {
    return (
      <div>
        <label className="mb-1 block text-sm font-medium text-gray-700">{label}</label>
        <input
          type="number"
          value={String(value ?? '')}
          onChange={(e) => onChange(Number(e.target.value))}
          className={inputClass}
        />
      </div>
    )
  }

  if (fieldType.includes('date')) {
    return (
      <div>
        <label className="mb-1 block text-sm font-medium text-gray-700">{label}</label>
        <input
          type="datetime-local"
          value={String(value ?? '')}
          onChange={(e) => onChange(e.target.value)}
          className={inputClass}
        />
      </div>
    )
  }

  // Default: text / slug / relation IDs / list (comma-separated)
  return (
    <div>
      <label className="mb-1 block text-sm font-medium text-gray-700">
        {label}
        {field.required && <span className="ml-1 text-red-500">*</span>}
      </label>
      <input
        type="text"
        value={String(value ?? '')}
        onChange={(e) => onChange(e.target.value)}
        className={inputClass}
        placeholder={fieldType.includes('slug') ? 'auto-generated from title' : ''}
      />
    </div>
  )
}

function ImageField({
  label,
  required,
  value,
  onChange,
  inputClass,
}: {
  label: string
  required: boolean
  value: unknown
  onChange: (val: unknown) => void
  inputClass: string
}) {
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const url = typeof value === 'string' ? value : ''

  const upload = async () => {
    const file = await pickImageFile()
    if (!file) return
    setBusy(true)
    setError(null)
    try {
      const media = await uploadMedia(file)
      onChange(media.url)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <div>
      <label className="mb-1 block text-sm font-medium text-gray-700">
        {label}
        {required && <span className="ml-1 text-red-500">*</span>}
      </label>
      <div className="flex items-start gap-3">
        <div className="flex h-24 w-32 shrink-0 items-center justify-center overflow-hidden rounded-md border border-gray-200 bg-gray-50">
          {url ? (
            <img src={url} alt="" className="h-full w-full object-cover" />
          ) : (
            <span className="text-xs text-gray-400">No image</span>
          )}
        </div>
        <div className="flex min-w-0 flex-1 flex-col gap-2">
          <div className="flex gap-2">
            <button
              type="button"
              onClick={upload}
              disabled={busy}
              className="inline-flex items-center gap-1.5 rounded-md border border-gray-300 bg-white px-3 py-1.5 text-sm font-medium text-gray-700 hover:bg-gray-50 disabled:opacity-50"
            >
              <ImagePlus size={14} />
              {busy ? 'Uploading…' : 'Upload image'}
            </button>
            {url && (
              <button
                type="button"
                onClick={() => onChange('')}
                className="inline-flex items-center gap-1 rounded-md px-2 py-1.5 text-sm text-gray-500 hover:text-red-600"
              >
                <X size={14} /> Remove
              </button>
            )}
          </div>
          <input
            type="text"
            value={url}
            onChange={(e) => onChange(e.target.value)}
            className={inputClass}
            placeholder="or paste an image URL"
          />
          {error && <p className="text-xs text-red-600">{error}</p>}
        </div>
      </div>
    </div>
  )
}

/** A list of strings, typed comma-separated. Keeps its own draft so a trailing comma survives typing. */
function ListInput({
  label,
  value,
  onChange,
  className,
}: {
  label: string
  value: unknown
  onChange: (val: unknown) => void
  className: string
}) {
  const joined = Array.isArray(value) ? value.join(', ') : ''
  const [draft, setDraft] = useState<string | null>(null)

  return (
    <div>
      <label className="mb-1 block text-sm font-medium text-gray-700">{label} (comma-separated)</label>
      <input
        type="text"
        value={draft ?? joined}
        onChange={(e) => {
          setDraft(e.target.value)
          onChange(
            e.target.value
              .split(',')
              .map((s) => s.trim())
              .filter(Boolean),
          )
        }}
        onBlur={() => setDraft(null)}
        className={className}
      />
    </div>
  )
}
