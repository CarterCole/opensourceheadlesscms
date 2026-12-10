import DOMPurify from 'dompurify'
import { marked } from 'marked'
import TurndownService from 'turndown'
import { CARD_SELECTOR, isAllowedEmbedSrc } from './cards'

// Embed cards hold iframes; keep only those pointing at the YouTube/Vimeo players.
DOMPurify.addHook('uponSanitizeElement', (node, data) => {
  if (data.tagName === 'iframe' && !isAllowedEmbedSrc((node as Element).getAttribute?.('src'))) {
    node.parentNode?.removeChild(node)
  }
})

/** Sanitise HTML before it is rendered into the DOM or stored from a preview. */
export function sanitizeHtml(html: string): string {
  return DOMPurify.sanitize(html, {
    USE_PROFILES: { html: true },
    ADD_TAGS: ['iframe'],
    ADD_ATTR: ['allow', 'allowfullscreen', 'loading', 'referrerpolicy'],
  })
}

const turndown = new TurndownService({
  headingStyle: 'atx',
  hr: '---',
  bulletListMarker: '-',
  codeBlockStyle: 'fenced',
  emDelimiter: '*',
  strongDelimiter: '**',
  linkStyle: 'inlined',
})

// TipTap wraps list item content in <p>; turndown's default rule would then emit
// blank lines between items ("loose" lists). Collapse them to keep lists tight.
turndown.addRule('tightListItemParagraph', {
  filter: (node) =>
    node.nodeName === 'P' &&
    node.parentNode?.nodeName === 'LI' &&
    node.parentNode.childNodes.length === 1,
  replacement: (content) => content,
})

// Use "- item" / "1. item" rather than turndown's default 3-space padding after the marker;
// continuation lines are indented to the content column so nested lists stay valid CommonMark.
turndown.addRule('listItem', {
  filter: 'li',
  replacement: (content, node) => {
    const parent = node.parentNode as HTMLElement | null
    let prefix = '- '
    if (parent?.nodeName === 'OL') {
      const start = Number(parent.getAttribute('start') ?? '1') || 1
      prefix = `${start + Array.prototype.indexOf.call(parent.children, node)}. `
    }
    const indent = ' '.repeat(prefix.length)
    const body = content
      .replace(/^\n+/, '')
      .replace(/\n+$/, '\n')
      .replace(/\n(?=.)/g, `\n${indent}`)
    return prefix + body + (node.nextSibling && !/\n$/.test(body) ? '\n' : '')
  },
})

// Cards have no Markdown form: keep them as raw HTML blocks, which Markdown allows.
// (addRule outranks the built-in paragraph and link rules; keep() would not.)
turndown.addRule('cards', {
  filter: (node) => node.nodeType === 1 && node.matches(CARD_SELECTOR),
  replacement: (_content, node) => `\n\n${(node as HTMLElement).outerHTML}\n\n`,
})

// Strikethrough (TipTap's <s>) → GFM ~~text~~, which marked renders back to <del>.
turndown.addRule('strikethrough', {
  filter: ['del', 's'],
  replacement: (content) => `~~${content}~~`,
})

export function htmlToMarkdown(html: string): string {
  if (!html.trim() || html === '<p></p>') return ''
  return turndown.turndown(sanitizeHtml(html))
}

export function markdownToHtml(markdown: string): string {
  if (!markdown.trim()) return ''
  const raw = marked.parse(markdown, { async: false, gfm: true, breaks: false })
  return sanitizeHtml(raw)
}
