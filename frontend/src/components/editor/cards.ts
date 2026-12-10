/**
 * Editor cards: callout, toggle, button, embed, bookmark and gallery.
 *
 * Each card saves as plain, classed HTML (documented in the README) so any frontend can
 * style it without a renderer. Every card carries `data-type`, which is how the editor
 * recognises it when the HTML is loaded again.
 */
import { Node, mergeAttributes } from '@tiptap/react'

export const CALLOUT_COLORS = ['grey', 'blue', 'green', 'yellow', 'red', 'purple'] as const
export type CalloutColor = (typeof CALLOUT_COLORS)[number]

/** http(s) or site-relative only; anything else becomes null. */
export function safeHref(input: string | null | undefined): string | null {
  const url = (input ?? '').trim()
  if (!url) return null
  if (url.startsWith('/') && !url.startsWith('//')) return url
  try {
    const parsed = new URL(url)
    return parsed.protocol === 'http:' || parsed.protocol === 'https:' ? parsed.href : null
  } catch {
    return null
  }
}

// ---------------------------------------------------------------- embeds

const YOUTUBE_ID = /^[A-Za-z0-9_-]{11}$/
const ALLOWED_EMBED = [
  /^https:\/\/www\.youtube-nocookie\.com\/embed\/[A-Za-z0-9_-]{11}$/,
  /^https:\/\/player\.vimeo\.com\/video\/\d{1,12}$/,
]

/** True for the only iframe sources cards may hold. The sanitiser uses this too. */
export function isAllowedEmbedSrc(src: string | null | undefined): boolean {
  return !!src && ALLOWED_EMBED.some((re) => re.test(src))
}

/** Turn a YouTube or Vimeo page URL into its privacy-friendly player URL. */
export function toEmbed(input: string): { provider: 'youtube' | 'vimeo'; src: string } | null {
  let url: URL
  try {
    url = new URL(input.trim())
  } catch {
    return null
  }
  if (url.protocol !== 'https:' && url.protocol !== 'http:') return null
  const host = url.hostname.replace(/^(www\.|m\.)/, '')
  let id: string | null = null
  if (host === 'youtu.be') id = url.pathname.slice(1).split('/')[0]
  else if (host === 'youtube.com' || host === 'youtube-nocookie.com') {
    const parts = url.pathname.split('/').filter(Boolean)
    if (parts[0] === 'watch') id = url.searchParams.get('v')
    else if (['embed', 'shorts', 'live', 'v'].includes(parts[0])) id = parts[1] ?? null
  }
  if (id && YOUTUBE_ID.test(id)) {
    return { provider: 'youtube', src: `https://www.youtube-nocookie.com/embed/${id}` }
  }
  if (host === 'vimeo.com' || host === 'player.vimeo.com') {
    const m = url.pathname.match(/^\/(?:video\/)?(\d{1,12})(?:\/|$)/)
    if (m) return { provider: 'vimeo', src: `https://player.vimeo.com/video/${m[1]}` }
  }
  return null
}

// ---------------------------------------------------------------- callout

export const Callout = Node.create({
  name: 'callout',
  group: 'block',
  content: 'block+',
  defining: true,

  addAttributes() {
    return {
      emoji: {
        default: '💡',
        parseHTML: (el) => el.getAttribute('data-emoji') ?? '',
        renderHTML: (a) => (a.emoji ? { 'data-emoji': a.emoji } : {}),
      },
      color: {
        default: 'blue',
        parseHTML: (el) =>
          CALLOUT_COLORS.find((c) => el.classList.contains(`cms-callout-${c}`)) ?? 'blue',
        renderHTML: (a) => ({ class: `cms-callout cms-callout-${a.color}` }),
      },
    }
  },

  parseHTML() {
    return [{ tag: 'aside[data-type="callout"]' }]
  },

  renderHTML({ HTMLAttributes }) {
    return ['aside', mergeAttributes({ 'data-type': 'callout' }, HTMLAttributes), 0]
  },
})

// ---------------------------------------------------------------- toggle

export const ToggleSummary = Node.create({
  name: 'toggleSummary',
  content: 'inline*',
  defining: true,
  parseHTML() {
    return [{ tag: 'details[data-type="toggle"] > summary' }]
  },
  renderHTML() {
    return ['summary', { class: 'cms-toggle-heading' }, 0]
  },
})

export const ToggleContent = Node.create({
  name: 'toggleContent',
  content: 'block+',
  defining: true,
  parseHTML() {
    return [{ tag: 'div[data-toggle-content]' }]
  },
  renderHTML() {
    return ['div', { 'data-toggle-content': '', class: 'cms-toggle-content' }, 0]
  },
})

export const Toggle = Node.create({
  name: 'toggle',
  group: 'block',
  content: 'toggleSummary toggleContent',
  defining: true,
  parseHTML() {
    return [{ tag: 'details[data-type="toggle"]' }]
  },
  renderHTML() {
    return ['details', { 'data-type': 'toggle', class: 'cms-toggle' }, 0]
  },
  // In the editor a <details> would hide its body; show both parts while editing.
  addNodeView() {
    return () => {
      const dom = document.createElement('div')
      dom.className = 'cms-toggle cms-toggle-editing'
      return { dom, contentDOM: dom }
    }
  },
})

// ---------------------------------------------------------------- button

export const ButtonCard = Node.create({
  name: 'buttonCard',
  group: 'block',
  atom: true,
  draggable: true,
  selectable: true,

  addAttributes() {
    return {
      href: { default: '', rendered: false },
      text: { default: 'Click here', rendered: false },
    }
  },

  parseHTML() {
    return [
      {
        tag: 'p[data-type="button"]',
        // Ahead of the plain paragraph rule, which also matches <p>.
        priority: 100,
        getAttrs: (el) => {
          const a = (el as HTMLElement).querySelector('a')
          const href = safeHref(a?.getAttribute('href'))
          return href ? { href, text: a?.textContent?.trim() || 'Click here' } : false
        },
      },
    ]
  },

  renderHTML({ node }) {
    return [
      'p',
      { 'data-type': 'button', class: 'cms-button-card' },
      ['a', { class: 'cms-button', href: safeHref(node.attrs.href) ?? '#' }, node.attrs.text],
    ]
  },
})

// ---------------------------------------------------------------- embed

export const Embed = Node.create({
  name: 'embed',
  group: 'block',
  atom: true,
  draggable: true,
  selectable: true,

  addAttributes() {
    return {
      src: { default: '', rendered: false },
      provider: { default: '', rendered: false },
    }
  },

  parseHTML() {
    return [
      {
        tag: 'figure[data-type="embed"]',
        getAttrs: (el) => {
          const src = (el as HTMLElement).querySelector('iframe')?.getAttribute('src')
          if (!isAllowedEmbedSrc(src)) return false
          return { src, provider: (el as HTMLElement).getAttribute('data-provider') ?? '' }
        },
      },
    ]
  },

  renderHTML({ node }) {
    const src = isAllowedEmbedSrc(node.attrs.src) ? node.attrs.src : 'about:blank'
    return [
      'figure',
      { 'data-type': 'embed', 'data-provider': node.attrs.provider, class: 'cms-embed' },
      [
        'iframe',
        {
          src,
          title: node.attrs.provider === 'vimeo' ? 'Vimeo video' : 'YouTube video',
          loading: 'lazy',
          allow: 'autoplay; encrypted-media; picture-in-picture; fullscreen',
          allowfullscreen: 'true',
          referrerpolicy: 'strict-origin-when-cross-origin',
        },
      ],
    ]
  },
})

// ---------------------------------------------------------------- bookmark

export interface BookmarkAttrs {
  url: string
  title: string | null
  description: string | null
  image: string | null
  publisher: string | null
  icon: string | null
}

export const Bookmark = Node.create({
  name: 'bookmark',
  group: 'block',
  atom: true,
  draggable: true,
  selectable: true,

  addAttributes() {
    return {
      url: { default: '', rendered: false },
      title: { default: null, rendered: false },
      description: { default: null, rendered: false },
      image: { default: null, rendered: false },
      publisher: { default: null, rendered: false },
      icon: { default: null, rendered: false },
    }
  },

  parseHTML() {
    return [
      {
        tag: 'figure[data-type="bookmark"]',
        getAttrs: (node) => {
          const el = node as HTMLElement
          const text = (sel: string) => el.querySelector(sel)?.textContent?.trim() || null
          const url = safeHref(el.querySelector('a')?.getAttribute('href'))
          if (!url) return false
          return {
            url,
            title: text('.cms-bookmark-title'),
            description: text('.cms-bookmark-description'),
            publisher: text('.cms-bookmark-publisher'),
            image: safeHref(el.querySelector('img.cms-bookmark-thumbnail')?.getAttribute('src')),
            icon: safeHref(el.querySelector('img.cms-bookmark-icon')?.getAttribute('src')),
          }
        },
      },
    ]
  },

  renderHTML({ node }) {
    const a = node.attrs as BookmarkAttrs
    const url = safeHref(a.url) ?? '#'
    const image = safeHref(a.image)
    const icon = safeHref(a.icon)
    const meta: unknown[] = ['div', { class: 'cms-bookmark-metadata' }]
    if (icon) meta.push(['img', { class: 'cms-bookmark-icon', src: icon, alt: '' }])
    meta.push(['span', { class: 'cms-bookmark-publisher' }, a.publisher || new URL(url, 'https://x').hostname])
    const content: unknown[] = [
      'div',
      { class: 'cms-bookmark-content' },
      ['div', { class: 'cms-bookmark-title' }, a.title || url],
    ]
    if (a.description) content.push(['div', { class: 'cms-bookmark-description' }, a.description])
    content.push(meta)
    const link: unknown[] = ['a', { class: 'cms-bookmark-link', href: url, rel: 'noopener' }, content]
    if (image) link.push(['img', { class: 'cms-bookmark-thumbnail', src: image, alt: '', loading: 'lazy' }])
    // DOMOutputSpec's recursive type is awkward to spell for built-up arrays.
    return ['figure', { 'data-type': 'bookmark', class: 'cms-bookmark' }, link] as never
  },
})

// ---------------------------------------------------------------- gallery

export interface GalleryImage {
  src: string
  alt: string
}

export const MAX_GALLERY_IMAGES = 9

export const Gallery = Node.create({
  name: 'gallery',
  group: 'block',
  atom: true,
  draggable: true,
  selectable: true,

  addAttributes() {
    return { images: { default: [], rendered: false } }
  },

  parseHTML() {
    return [
      {
        tag: 'figure[data-type="gallery"]',
        getAttrs: (node) => {
          const images = Array.from((node as HTMLElement).querySelectorAll('img'))
            .map((img) => ({ src: safeHref(img.getAttribute('src')), alt: img.getAttribute('alt') ?? '' }))
            .filter((i): i is GalleryImage => !!i.src)
            .slice(0, MAX_GALLERY_IMAGES)
          return images.length ? { images } : false
        },
      },
    ]
  },

  renderHTML({ node }) {
    const images = (node.attrs.images as GalleryImage[]).filter((i) => safeHref(i.src))
    const rows: unknown[] = []
    for (let i = 0; i < images.length; i += 3) {
      const row = images.slice(i, i + 3)
      rows.push([
        'div',
        { class: 'cms-gallery-row' },
        ...row.map((img) => [
          'div',
          { class: 'cms-gallery-image' },
          ['img', { src: img.src, alt: img.alt, loading: 'lazy' }],
        ]),
      ])
    }
    return ['figure', { 'data-type': 'gallery', class: 'cms-gallery' }, ...rows] as never
  },
})

export const CARD_EXTENSIONS = [Callout, ToggleSummary, ToggleContent, Toggle, ButtonCard, Embed, Bookmark, Gallery]

/** Selector matching every card's outer element; used to keep cards intact in Markdown. */
export const CARD_SELECTOR = ['callout', 'toggle', 'button', 'embed', 'bookmark', 'gallery']
  .map((t) => `[data-type="${t}"]`)
  .join(',')
