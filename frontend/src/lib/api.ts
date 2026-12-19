import { useEffect, useState } from 'react'
import { useAuthStore } from './store'

export const API_BASE = ''

function sessionExpired(): never {
  useAuthStore.getState().clearSession()
  window.location.href = `${import.meta.env.BASE_URL}login`
  throw new Error('Unauthorized')
}

// Authentication is the HttpOnly session cookie, sent automatically on same-origin requests.
export async function apiPost<T>(path: string, body: unknown): Promise<T> {
  const res = await fetch(`${API_BASE}${path}`, {
    method: 'POST',
    credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  })
  if (res.status === 401) sessionExpired()
  if (!res.ok) throw new Error(await res.text())
  return res.json()
}

export async function apiPut<T>(path: string, body: unknown): Promise<T> {
  const res = await fetch(`${API_BASE}${path}`, {
    method: 'PUT',
    credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  })
  if (res.status === 401) sessionExpired()
  if (!res.ok) {
    const text = await res.text()
    let msg = text || `${res.status} ${res.statusText}`
    try {
      msg = (JSON.parse(text) as { error?: string }).error ?? msg
    } catch {
      /* not JSON */
    }
    throw new Error(msg)
  }
  return res.json()
}

export async function apiDelete(path: string): Promise<void> {
  const res = await fetch(`${API_BASE}${path}`, { method: 'DELETE', credentials: 'same-origin' })
  if (res.status === 401) sessionExpired()
  if (!res.ok && res.status !== 404) throw new Error(await res.text())
}

export async function apiGet<T>(path: string): Promise<T> {
  const res = await fetch(`${API_BASE}${path}`, { credentials: 'same-origin' })
  if (res.status === 401) sessionExpired()
  if (!res.ok) throw new Error(await res.text())
  return res.json()
}

export interface LoginResponse {
  access_token: string // also set as an HttpOnly cookie; the UI does not keep it
  user_id: string
  roles: string[]
}

export async function login(email: string, password: string): Promise<LoginResponse> {
  // Not apiPost: a 401 here means "wrong password", not "session expired".
  const res = await fetch(`${API_BASE}/api/auth/login`, {
    method: 'POST',
    credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ email, password }),
  })
  if (res.status === 429) throw new Error('Too many attempts. Try again later.')
  if (!res.ok) throw new Error('Invalid email or password')
  return res.json()
}

export interface SsoConfig {
  enabled: boolean
  name?: string
}

/** Whether "Sign in with …" (OpenID Connect, e.g. Kith) is configured on the server. */
export async function ssoConfig(): Promise<SsoConfig> {
  try {
    const res = await fetch(`${API_BASE}/api/auth/oidc/config`, { credentials: 'same-origin' })
    if (res.ok) return (await res.json()) as SsoConfig
  } catch {
    /* network error: no SSO button */
  }
  return { enabled: false }
}

/** Ask the server whether the session cookie is valid; fills the auth store either way. */
export async function restoreSession(): Promise<void> {
  try {
    const res = await fetch(`${API_BASE}/api/auth/me`, { credentials: 'same-origin' })
    if (res.ok) {
      const me = (await res.json()) as { user_id: string; roles: string[] }
      useAuthStore.getState().setSession(me.user_id, me.roles)
      return
    }
  } catch {
    /* network error: treat as signed out */
  }
  useAuthStore.getState().clearSession()
}

/** Revoke the session on the server (invalidates the token everywhere), then clear local state. */
export async function logout(): Promise<void> {
  try {
    await fetch(`${API_BASE}/api/auth/logout`, { method: 'POST', credentials: 'same-origin' })
  } finally {
    useAuthStore.getState().clearSession()
  }
}

export interface ContentTypeField {
  name: string
  type: string
  required: boolean
  list?: boolean
  label: string | null
}

export interface ContentTypeDef {
  name: string
  label: string
  fields: ContentTypeField[]
  workflow: string | null
}

export interface AdminConfig {
  content_types: ContentTypeDef[]
  workflows: Record<string, { states: string[] }>
  globals: { slug: string; label: string }[]
}

export type GlobalKind = 'single' | 'list' | 'set' | 'map'
export type GlobalItem = 'text' | 'url' | 'json'

export interface GlobalDef {
  slug: string
  name: string
  label: string
  description: string | null
  kind: GlobalKind
  item: GlobalItem
  public: boolean
  storage: 'database' | 'flatfile' | 'redis'
  max_items: number | null
  value: unknown
  updated_at: string | null
  updated_by: string | null
}

export async function getGlobals(): Promise<{ globals: GlobalDef[]; can_edit: boolean }> {
  return apiGet('/api/admin/globals')
}

export async function saveGlobal(slug: string, value: unknown): Promise<GlobalDef> {
  return apiPut(`/api/admin/globals/${encodeURIComponent(slug)}`, { value })
}

export async function getAdminConfig(): Promise<AdminConfig> {
  return apiGet<AdminConfig>('/api/admin/config')
}

/// Static per-request-session config shared across the sidebar/dashboard/editor -
/// fetched once and cached at module scope since it rarely changes.
let adminConfigPromise: Promise<AdminConfig> | null = null

export function useAdminConfig(): { config: AdminConfig | null; isLoading: boolean } {
  const [config, setConfig] = useState<AdminConfig | null>(null)
  const [isLoading, setIsLoading] = useState(!config)

  useEffect(() => {
    let cancelled = false
    if (!adminConfigPromise) adminConfigPromise = getAdminConfig()
    adminConfigPromise.then((c) => {
      if (!cancelled) {
        setConfig(c)
        setIsLoading(false)
      }
    })
    return () => {
      cancelled = true
    }
  }, [])

  return { config, isLoading }
}

export interface RedirectRule {
  from: string
  to: string
  permanent: boolean
}

export interface RedirectsResponse {
  redirects: RedirectRule[]
  updated_at: string | null
  updated_by: string | null
  can_edit: boolean
}

export async function getRedirects(): Promise<RedirectsResponse> {
  return apiGet('/api/admin/redirects')
}

export class RedirectValidationError extends Error {
  constructor(public errors: { index: number; error: string }[]) {
    super('Some redirects are invalid')
  }
}

export async function saveRedirects(redirects: RedirectRule[]): Promise<RedirectsResponse> {
  const res = await fetch(`${API_BASE}/api/admin/redirects`, {
    method: 'PUT',
    credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ redirects }),
  })
  if (res.status === 401) sessionExpired()
  if (res.status === 422) {
    const body = (await res.json()) as { errors: { index: number; error: string }[] }
    throw new RedirectValidationError(body.errors)
  }
  if (!res.ok) throw new Error((await res.text()) || `${res.status} ${res.statusText}`)
  return res.json()
}

export interface MediaItem {
  id: string
  filename: string
  content_type: string
  size: number
  url: string
  path: string | null
  width: number | null
  height: number | null
  sizes: Record<string, string>
  alt: string | null
  created_at: string
}

/** Upload one file to the media library. Images get resized copies in `sizes`. */
export async function uploadMedia(file: File, alt = ''): Promise<MediaItem> {
  const form = new FormData()
  if (alt) form.append('alt', alt)
  form.append('file', file)
  const res = await fetch(`${API_BASE}/api/admin/media`, {
    method: 'POST',
    credentials: 'same-origin',
    body: form,
  })
  if (res.status === 401) sessionExpired()
  if (res.status === 413) throw new Error('That file is larger than the upload limit.')
  if (!res.ok) {
    const text = await res.text()
    let msg = text || `${res.status} ${res.statusText}`
    try {
      msg = (JSON.parse(text) as { error?: string }).error ?? msg
    } catch {
      /* not JSON */
    }
    throw new Error(msg)
  }
  return res.json()
}

export async function listMedia(page = 1): Promise<{ items: MediaItem[]; total: number }> {
  return apiGet(`/api/admin/media?page=${page}`)
}

export async function deleteMedia(id: string): Promise<void> {
  const res = await fetch(`${API_BASE}/api/admin/media/${encodeURIComponent(id)}`, {
    method: 'DELETE',
    credentials: 'same-origin',
  })
  if (res.status === 401) sessionExpired()
  if (!res.ok) throw new Error(await res.text())
}

/** Pick one image file with the browser's file dialog. Resolves null if cancelled. */
export function pickImageFile(): Promise<File | null> {
  return new Promise((resolve) => {
    const input = document.createElement('input')
    input.type = 'file'
    input.accept = 'image/jpeg,image/png,image/gif,image/webp,image/avif'
    input.onchange = () => resolve(input.files?.[0] ?? null)
    input.oncancel = () => resolve(null)
    input.click()
  })
}

/** Pick several image files at once. Resolves [] if cancelled. */
export function pickImageFiles(): Promise<File[]> {
  return new Promise((resolve) => {
    const input = document.createElement('input')
    input.type = 'file'
    input.multiple = true
    input.accept = 'image/jpeg,image/png,image/gif,image/webp,image/avif'
    input.onchange = () => resolve(Array.from(input.files ?? []))
    input.oncancel = () => resolve([])
    input.click()
  })
}

// ---------------------------------------------------------------- link previews

export interface LinkPreview {
  url: string
  title: string | null
  description: string | null
  image: string | null
  publisher: string | null
  icon: string | null
}

export async function linkPreview(url: string): Promise<LinkPreview> {
  return apiGet(`/api/admin/link-preview?url=${encodeURIComponent(url)}`)
}

// ---------------------------------------------------------------- snippets

export interface Snippet {
  id: string
  name: string
  html: string
  created_by: string
  updated_at: string
}

export async function listSnippets(): Promise<{
  snippets: Snippet[]
  can_create: boolean
  can_delete: boolean
}> {
  return apiGet('/api/admin/snippets')
}

export async function createSnippet(name: string, html: string): Promise<Snippet> {
  return apiPost('/api/admin/snippets', { name, html })
}

export async function deleteSnippet(id: string): Promise<void> {
  return apiDelete(`/api/admin/snippets/${encodeURIComponent(id)}`)
}
