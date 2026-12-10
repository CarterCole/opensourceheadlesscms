import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { useEditor, EditorContent, type Editor } from '@tiptap/react'
import StarterKit from '@tiptap/starter-kit'
import { Placeholder } from '@tiptap/extensions'
import Image from '@tiptap/extension-image'
import {
  Bold,
  Italic,
  Strikethrough,
  List,
  ListOrdered,
  Heading1,
  Heading2,
  Heading3,
  Code,
  SquareCode,
  Quote,
  Minus,
  Link as LinkIcon,
  Unlink,
  Image as ImageIcon,
  ImagePlus,
  Undo,
  Redo,
  Plus,
  Bookmark as BookmarkIcon,
  Trash2,
} from 'lucide-react'
import { DOMSerializer } from '@tiptap/pm/model'
import { htmlToMarkdown, markdownToHtml, sanitizeHtml } from './convert'
import {
  CALLOUT_COLORS,
  CARD_EXTENSIONS,
  MAX_GALLERY_IMAGES,
  safeHref,
  toEmbed,
  type GalleryImage,
} from './cards'
import {
  createSnippet,
  deleteSnippet,
  linkPreview,
  listSnippets,
  pickImageFile,
  pickImageFiles,
  uploadMedia,
  type Snippet,
} from '../../lib/api'

interface Props {
  value: string
  onChange: (val: unknown) => void
}

type Mode = 'visual' | 'markdown' | 'html'

const MODES: { id: Mode; label: string }[] = [
  { id: 'visual', label: 'Visual' },
  { id: 'markdown', label: 'Markdown' },
  { id: 'html', label: 'HTML' },
]

/** Accept absolute http(s)/mailto URLs and site-relative paths; reject javascript: and friends. */
function safeUrl(input: string, allowMailto: boolean): string | null {
  const url = input.trim()
  if (!url) return null
  if (url.startsWith('/') || url.startsWith('#')) return url
  const withScheme = /^[a-z][a-z0-9+.-]*:/i.test(url) ? url : `https://${url}`
  try {
    const parsed = new URL(withScheme)
    const ok = ['http:', 'https:', ...(allowMailto ? ['mailto:'] : [])]
    return ok.includes(parsed.protocol) ? withScheme : null
  } catch {
    return null
  }
}

export default function BlockEditor({ value, onChange }: Props) {
  const [mode, setMode] = useState<Mode>('visual')
  // Canonical HTML for the current content, kept in step with whichever mode is active.
  const [html, setHtml] = useState(value || '')
  const [markdown, setMarkdown] = useState('')

  const update = (next: string) => {
    setHtml(next)
    onChange(next)
  }

  const editor = useEditor({
    extensions: [
      // v3 StarterKit bundles Link, Underline and ListKeymap.
      StarterKit.configure({
        heading: { levels: [1, 2, 3] },
        underline: false,
        listKeymap: false,
        link: {
          openOnClick: false,
          autolink: true,
          defaultProtocol: 'https',
          protocols: ['http', 'https', 'mailto'],
        },
      }),
      Image.configure({ inline: false }),
      ...CARD_EXTENSIONS,
      Placeholder.configure({ placeholder: 'Start writing…' }),
    ],
    content: value || '',
    // v3 no longer re-renders on every transaction; the toolbar's active/disabled state needs it.
    shouldRerenderOnTransaction: true,
    onUpdate: ({ editor }) => update(editor.getHTML()),
  })

  const switchMode = (next: Mode) => {
    if (next === mode || !editor) return
    if (next === 'markdown') setMarkdown(htmlToMarkdown(html))
    if (next === 'visual') editor.commands.setContent(html, { emitUpdate: false })
    setMode(next)
  }

  const preview = useMemo(
    () => (mode === 'markdown' ? markdownToHtml(markdown) : mode === 'html' ? sanitizeHtml(html) : ''),
    [mode, markdown, html],
  )

  if (!editor) return null

  return (
    <div className="rounded-md border border-gray-300 focus-within:border-brand-500 focus-within:ring-1 focus-within:ring-brand-500">
      <div className="flex items-center gap-1 border-b border-gray-200 bg-gray-50 px-2 pt-1.5" role="tablist">
        {MODES.map((m) => (
          <button
            key={m.id}
            type="button"
            role="tab"
            aria-selected={mode === m.id}
            onClick={() => switchMode(m.id)}
            className={`-mb-px rounded-t border px-3 py-1 text-xs font-medium ${
              mode === m.id
                ? 'border-gray-200 border-b-white bg-white text-gray-900'
                : 'border-transparent text-gray-500 hover:text-gray-800'
            }`}
          >
            {m.label}
          </button>
        ))}
      </div>

      <div className={mode === 'visual' ? '' : 'hidden'}>
        <Toolbar editor={editor} />
        <EditorContent editor={editor} className="rich-content max-w-none px-4 py-3" />
      </div>

      {mode === 'markdown' && (
        <SplitPane
          source={markdown}
          onSource={(md) => {
            setMarkdown(md)
            update(markdownToHtml(md))
          }}
          placeholder="Write Markdown…"
          previewHtml={preview}
        />
      )}

      {mode === 'html' && (
        <SplitPane source={html} onSource={update} placeholder="<p>Raw HTML…</p>" previewHtml={preview} />
      )}
    </div>
  )
}

function SplitPane({
  source,
  onSource,
  placeholder,
  previewHtml,
}: {
  source: string
  onSource: (val: string) => void
  placeholder: string
  previewHtml: string
}) {
  return (
    <div className="grid divide-y divide-gray-200 md:grid-cols-2 md:divide-x md:divide-y-0">
      <textarea
        value={source}
        onChange={(e) => onSource(e.target.value)}
        placeholder={placeholder}
        spellCheck={false}
        className="min-h-[260px] w-full resize-y border-0 bg-white px-4 py-3 font-mono text-sm text-gray-800 focus:outline-hidden focus:ring-0"
      />
      <div className="min-h-[260px] overflow-auto px-4 py-3">
        <div className="mb-2 text-[10px] font-semibold uppercase tracking-wide text-gray-400">Preview</div>
        {/* previewHtml is sanitised with DOMPurify in convert.ts */}
        <div className="rich-content" dangerouslySetInnerHTML={{ __html: previewHtml }} />
      </div>
    </div>
  )
}

function Toolbar({ editor }: { editor: Editor }) {
  const setLink = () => {
    const prev = (editor.getAttributes('link').href as string | undefined) ?? ''
    const input = window.prompt('Link URL (leave empty to remove)', prev)
    if (input === null) return
    if (!input.trim()) {
      editor.chain().focus().extendMarkRange('link').unsetLink().run()
      return
    }
    const href = safeUrl(input, true)
    if (!href) {
      window.alert('Only http(s), mailto and site-relative links are allowed.')
      return
    }
    editor.chain().focus().extendMarkRange('link').setLink({ href }).run()
  }

  const [uploading, setUploading] = useState(false)

  const uploadImage = async () => {
    const file = await pickImageFile()
    if (!file) return
    const alt = window.prompt('Alt text (describe the image for screen readers)') ?? ''
    setUploading(true)
    try {
      const media = await uploadMedia(file, alt)
      editor.chain().focus().setImage({ src: media.url, alt }).run()
    } catch (e) {
      window.alert(`Upload failed: ${e instanceof Error ? e.message : String(e)}`)
    } finally {
      setUploading(false)
    }
  }

  const addImage = () => {
    const input = window.prompt('Image URL')
    if (!input) return
    const src = safeUrl(input, false)
    if (!src) {
      window.alert('Only http(s) and site-relative image URLs are allowed.')
      return
    }
    const alt = window.prompt('Alt text (optional)') ?? ''
    editor.chain().focus().setImage({ src, alt }).run()
  }

  const c = () => editor.chain().focus()

  return (
    <div className="flex flex-wrap items-center gap-0.5 border-b border-gray-200 px-2 py-1.5">
      <Btn title="Heading 1" active={editor.isActive('heading', { level: 1 })} onClick={() => c().toggleHeading({ level: 1 }).run()}>
        <Heading1 size={14} />
      </Btn>
      <Btn title="Heading 2" active={editor.isActive('heading', { level: 2 })} onClick={() => c().toggleHeading({ level: 2 }).run()}>
        <Heading2 size={14} />
      </Btn>
      <Btn title="Heading 3" active={editor.isActive('heading', { level: 3 })} onClick={() => c().toggleHeading({ level: 3 }).run()}>
        <Heading3 size={14} />
      </Btn>
      <Sep />
      <Btn title="Bold" active={editor.isActive('bold')} onClick={() => c().toggleBold().run()}>
        <Bold size={14} />
      </Btn>
      <Btn title="Italic" active={editor.isActive('italic')} onClick={() => c().toggleItalic().run()}>
        <Italic size={14} />
      </Btn>
      <Btn title="Strikethrough" active={editor.isActive('strike')} onClick={() => c().toggleStrike().run()}>
        <Strikethrough size={14} />
      </Btn>
      <Btn title="Inline code" active={editor.isActive('code')} onClick={() => c().toggleCode().run()}>
        <Code size={14} />
      </Btn>
      <Btn title="Link" active={editor.isActive('link')} onClick={setLink}>
        <LinkIcon size={14} />
      </Btn>
      {editor.isActive('link') && (
        <Btn title="Remove link" onClick={() => c().extendMarkRange('link').unsetLink().run()}>
          <Unlink size={14} />
        </Btn>
      )}
      <Sep />
      <Btn title="Bullet list" active={editor.isActive('bulletList')} onClick={() => c().toggleBulletList().run()}>
        <List size={14} />
      </Btn>
      <Btn title="Numbered list" active={editor.isActive('orderedList')} onClick={() => c().toggleOrderedList().run()}>
        <ListOrdered size={14} />
      </Btn>
      <Btn title="Blockquote" active={editor.isActive('blockquote')} onClick={() => c().toggleBlockquote().run()}>
        <Quote size={14} />
      </Btn>
      <Btn title="Code block" active={editor.isActive('codeBlock')} onClick={() => c().toggleCodeBlock().run()}>
        <SquareCode size={14} />
      </Btn>
      <Btn title="Horizontal rule" onClick={() => c().setHorizontalRule().run()}>
        <Minus size={14} />
      </Btn>
      <Btn title={uploading ? 'Uploading…' : 'Upload image'} onClick={uploadImage} disabled={uploading}>
        <ImagePlus size={14} />
      </Btn>
      <Btn title="Image from URL" onClick={addImage}>
        <ImageIcon size={14} />
      </Btn>
      <Sep />
      <CardMenu editor={editor} />
      <SnippetMenu editor={editor} />
      <CardControls editor={editor} />
      <div className="ml-auto flex gap-0.5">
        <Btn title="Undo" onClick={() => c().undo().run()} disabled={!editor.can().undo()}>
          <Undo size={14} />
        </Btn>
        <Btn title="Redo" onClick={() => c().redo().run()} disabled={!editor.can().redo()}>
          <Redo size={14} />
        </Btn>
      </div>
    </div>
  )
}

function Btn({
  title,
  active = false,
  disabled = false,
  onClick,
  children,
}: {
  title: string
  active?: boolean
  disabled?: boolean
  onClick: () => void
  children: ReactNode
}) {
  return (
    <button
      type="button"
      title={title}
      aria-label={title}
      aria-pressed={active}
      onClick={onClick}
      disabled={disabled}
      className={`rounded-sm p-1.5 text-gray-500 hover:bg-gray-100 disabled:opacity-40 ${active ? 'bg-gray-200 text-gray-900' : ''}`}
    >
      {children}
    </button>
  )
}

function Sep() {
  return <span className="mx-1 h-4 w-px bg-gray-200" />
}

function errorText(e: unknown): string {
  const raw = e instanceof Error ? e.message : String(e)
  try {
    return (JSON.parse(raw) as { error?: string }).error ?? raw
  } catch {
    return raw
  }
}

/** A toolbar button that opens a small menu; closes on outside click or Escape. */
function Dropdown({
  label,
  title,
  children,
}: {
  label: ReactNode
  title: string
  children: (close: () => void) => ReactNode
}) {
  const [open, setOpen] = useState(false)
  const ref = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (!open) return
    const onDown = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as globalThis.Node)) setOpen(false)
    }
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && setOpen(false)
    document.addEventListener('mousedown', onDown)
    document.addEventListener('keydown', onKey)
    return () => {
      document.removeEventListener('mousedown', onDown)
      document.removeEventListener('keydown', onKey)
    }
  }, [open])
  return (
    <div className="relative" ref={ref}>
      <button
        type="button"
        title={title}
        aria-label={title}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen((o) => !o)}
        className={`flex items-center gap-1 rounded-sm px-1.5 py-1 text-xs font-medium text-gray-600 hover:bg-gray-100 ${open ? 'bg-gray-200' : ''}`}
      >
        {label}
      </button>
      {open && (
        <div
          role="menu"
          className="absolute left-0 top-full z-20 mt-1 min-w-56 rounded-md border border-gray-200 bg-white py-1 text-sm shadow-lg"
        >
          {children(() => setOpen(false))}
        </div>
      )}
    </div>
  )
}

function MenuItem({ onClick, children, hint }: { onClick: () => void; children: ReactNode; hint?: string }) {
  return (
    <button
      type="button"
      role="menuitem"
      onClick={onClick}
      className="flex w-full flex-col items-start px-3 py-1.5 text-left hover:bg-gray-50"
    >
      <span className="text-gray-800">{children}</span>
      {hint && <span className="text-xs text-gray-400">{hint}</span>}
    </button>
  )
}

function CardMenu({ editor }: { editor: Editor }) {
  const [busy, setBusy] = useState<string | null>(null)
  const c = () => editor.chain().focus()

  // Insert an atom card after the current block (never over a selected card) and
  // leave the cursor in a fresh paragraph below it.
  const insertCard = (type: string, attrs: Record<string, unknown>) => {
    const { selection } = editor.state
    // Top-level position just past the block holding the cursor or selection.
    const at = selection.$to.depth === 0 ? selection.to : selection.$to.after(1)
    const next = editor.state.doc.resolve(at).nodeAfter
    const roomBelow = next?.type.name === 'paragraph' && next.content.size === 0
    editor
      .chain()
      .focus()
      .insertContentAt(at, roomBelow ? [{ type, attrs }] : [{ type, attrs }, { type: 'paragraph' }])
      .run()
  }

  const callout = () => {
    // Wrap the current block(s) if possible, otherwise start an empty callout.
    if (!c().wrapIn('callout', { emoji: '💡', color: 'blue' }).run()) {
      c().insertContent({ type: 'callout', attrs: { emoji: '💡', color: 'blue' }, content: [{ type: 'paragraph' }] }).run()
    }
  }

  const toggle = () => {
    c()
      .insertContent({
        type: 'toggle',
        content: [
          { type: 'toggleSummary', content: [{ type: 'text', text: 'Toggle heading' }] },
          { type: 'toggleContent', content: [{ type: 'paragraph' }] },
        ],
      })
      .run()
  }

  const button = () => {
    const text = window.prompt('Button text', 'Subscribe')
    if (!text?.trim()) return
    const input = window.prompt('Button link (https://… or /path)')
    const href = safeHref(input && !/^[a-z]+:|^\//i.test(input.trim()) ? `https://${input.trim()}` : input)
    if (!href) {
      if (input) window.alert('Only http(s) and site-relative links are allowed.')
      return
    }
    insertCard('buttonCard', { href, text: text.trim() })
  }

  const embed = () => {
    const input = window.prompt('YouTube or Vimeo link')
    if (!input) return
    const e = toEmbed(input)
    if (!e) {
      window.alert('That isn\'t a YouTube or Vimeo video link.')
      return
    }
    insertCard('embed', e)
  }

  const bookmark = async () => {
    const input = window.prompt('Link to bookmark')
    const url = safeHref(input && !/^[a-z]+:/i.test(input.trim()) ? `https://${input.trim()}` : input)
    if (!url || url.startsWith('/')) {
      if (input) window.alert('Bookmarks need a full http(s) link.')
      return
    }
    setBusy('Fetching link…')
    let attrs: Record<string, unknown> = { url, title: null, description: null, image: null, publisher: null, icon: null }
    try {
      attrs = { ...(await linkPreview(url)) }
    } catch (e) {
      // Still insert the card; it just shows the link itself.
      window.alert(`Couldn't read that page (${errorText(e)}). The bookmark will show the link only.`)
    } finally {
      setBusy(null)
    }
    insertCard('bookmark', attrs)
  }

  const gallery = async () => {
    const files = (await pickImageFiles()).slice(0, MAX_GALLERY_IMAGES)
    if (!files.length) return
    const alt = window.prompt('Alt text for these images (optional)') ?? ''
    const images: GalleryImage[] = []
    try {
      for (const [i, f] of files.entries()) {
        setBusy(`Uploading ${i + 1} of ${files.length}…`)
        const m = await uploadMedia(f, alt)
        images.push({ src: m.url, alt })
      }
    } catch (e) {
      window.alert(`Upload failed: ${errorText(e)}`)
    } finally {
      setBusy(null)
    }
    if (images.length) insertCard('gallery', { images })
  }

  if (busy) return <span className="px-2 text-xs text-gray-500">{busy}</span>
  return (
    <Dropdown title="Insert card" label={<><Plus size={14} /> Card</>}>
      {(close) => {
        const run = (fn: () => void) => () => {
          close()
          fn()
        }
        return (
          <>
            <MenuItem onClick={run(callout)} hint="Highlighted note with an emoji">Callout</MenuItem>
            <MenuItem onClick={run(toggle)} hint="Heading that expands to show more">Toggle</MenuItem>
            <MenuItem onClick={run(button)} hint="Call-to-action link">Button</MenuItem>
            <MenuItem onClick={run(bookmark)} hint="Link card with title and image">Bookmark</MenuItem>
            <MenuItem onClick={run(embed)} hint="YouTube or Vimeo video">Video embed</MenuItem>
            <MenuItem onClick={run(gallery)} hint={`Up to ${MAX_GALLERY_IMAGES} images in rows of three`}>Gallery</MenuItem>
          </>
        )
      }}
    </Dropdown>
  )
}

/** Settings for the card under the cursor: callout emoji/colour, button text/link. */
function CardControls({ editor }: { editor: Editor }) {
  if (editor.isActive('callout')) {
    const { emoji, color } = editor.getAttributes('callout')
    return (
      <span className="ml-1 flex items-center gap-1 rounded-sm bg-gray-100 px-1.5 py-0.5 text-xs text-gray-600">
        Callout
        <button
          type="button"
          title="Change emoji"
          className="rounded-sm px-1 hover:bg-white"
          onClick={() => {
            const next = window.prompt('Emoji (leave empty for none)', emoji ?? '')
            if (next !== null) editor.chain().focus().updateAttributes('callout', { emoji: [...next.trim()].slice(0, 2).join('') }).run()
          }}
        >
          {emoji || '∅'}
        </button>
        <select
          aria-label="Callout colour"
          value={color}
          onChange={(e) => editor.chain().focus().updateAttributes('callout', { color: e.target.value }).run()}
          className="rounded-sm border-gray-300 py-0 pl-1 pr-6 text-xs"
        >
          {CALLOUT_COLORS.map((c) => (
            <option key={c} value={c}>
              {c}
            </option>
          ))}
        </select>
        <button type="button" className="rounded-sm px-1 hover:bg-white" onClick={() => editor.chain().focus().lift('callout').run()}>
          Unwrap
        </button>
      </span>
    )
  }
  if (editor.isActive('buttonCard')) {
    const { href, text } = editor.getAttributes('buttonCard')
    return (
      <span className="ml-1 flex items-center gap-1 rounded-sm bg-gray-100 px-1.5 py-0.5 text-xs text-gray-600">
        Button
        <button
          type="button"
          className="rounded-sm px-1 hover:bg-white"
          onClick={() => {
            const t = window.prompt('Button text', text)
            if (t === null) return
            const h = safeHref(window.prompt('Button link', href))
            if (!h) return window.alert('Only http(s) and site-relative links are allowed.')
            editor.chain().focus().updateAttributes('buttonCard', { text: t.trim() || text, href: h }).run()
          }}
        >
          Edit
        </button>
      </span>
    )
  }
  return null
}

/** Serialise the current selection (or the whole document) to HTML. */
function selectionHtml(editor: Editor): string {
  const { selection, schema } = editor.state
  if (selection.empty) return editor.getHTML()
  const div = document.createElement('div')
  div.appendChild(DOMSerializer.fromSchema(schema).serializeFragment(selection.content().content))
  return div.innerHTML
}

function SnippetMenu({ editor }: { editor: Editor }) {
  const [data, setData] = useState<{ snippets: Snippet[]; can_create: boolean; can_delete: boolean } | null>(null)
  const [error, setError] = useState<string | null>(null)

  const load = () => {
    setError(null)
    listSnippets()
      .then(setData)
      .catch((e) => setError(errorText(e)))
  }

  const save = async () => {
    const html = selectionHtml(editor)
    if (!html || html === '<p></p>') return window.alert('There is nothing to save yet.')
    const scope = editor.state.selection.empty ? 'the whole document' : 'the selection'
    const name = window.prompt(`Save ${scope} as a snippet. Name:`)
    if (!name?.trim()) return
    try {
      await createSnippet(name.trim(), html)
      load()
    } catch (e) {
      window.alert(`Couldn't save the snippet: ${errorText(e)}`)
    }
  }

  const remove = async (s: Snippet) => {
    if (!window.confirm(`Delete the snippet "${s.name}" for everyone?`)) return
    try {
      await deleteSnippet(s.id)
      load()
    } catch (e) {
      window.alert(`Couldn't delete: ${errorText(e)}`)
    }
  }

  return (
    <div onMouseDownCapture={() => data === null && error === null && load()}>
      <Dropdown title="Snippets" label={<><BookmarkIcon size={14} /> Snippets</>}>
        {(close) => (
          <>
            {error && <div className="px-3 py-1.5 text-xs text-red-600">{error}</div>}
            {!data && !error && <div className="px-3 py-1.5 text-xs text-gray-400">Loading…</div>}
            {data && data.snippets.length === 0 && (
              <div className="px-3 py-1.5 text-xs text-gray-400">No snippets yet.</div>
            )}
            {data?.snippets.map((s) => (
              <div key={s.id} className="group flex items-center hover:bg-gray-50">
                <button
                  type="button"
                  role="menuitem"
                  className="flex-1 truncate px-3 py-1.5 text-left text-gray-800"
                  onClick={() => {
                    close()
                    editor.chain().focus().insertContent(s.html).run()
                  }}
                >
                  {s.name}
                </button>
                {data.can_delete && (
                  <button
                    type="button"
                    title={`Delete ${s.name}`}
                    aria-label={`Delete ${s.name}`}
                    className="px-2 text-gray-300 hover:text-red-600"
                    onClick={() => remove(s)}
                  >
                    <Trash2 size={13} />
                  </button>
                )}
              </div>
            ))}
            {data?.can_create && (
              <div className="mt-1 border-t border-gray-100 pt-1">
                <MenuItem
                  onClick={() => {
                    close()
                    save()
                  }}
                  hint={editor.state.selection.empty ? 'Nothing selected: saves the whole document' : undefined}
                >
                  Save {editor.state.selection.empty ? 'document' : 'selection'} as snippet…
                </MenuItem>
              </div>
            )}
          </>
        )}
      </Dropdown>
    </div>
  )
}
