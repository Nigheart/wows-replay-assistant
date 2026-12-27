import catalog from '../../../shared/map-display-names.zh_sg.json'

const OFFICIAL_BUILD = Number(catalog.source.build)
const DISPLAY_NAMES = catalog.maps as Record<string, string | null>

/** 旧数据未携带 locale 时沿用中文界面兼容策略；显式非中文请求保留其 metadata。 */
export function usesChineseMapCatalog(locale: string | null | undefined): boolean {
  if (!locale?.trim()) return true
  const normalized = locale.trim().replace(/-/g, '_').toLowerCase()
  return normalized === 'zh' || normalized === 'zh_cn' || normalized === 'zh_sg'
}

/**
 * 兼容尚未使用本机已核验 zh_sg catalog 的旧数据集。
 * 未知 build 或 catalog 缺项返回 undefined，由调用方保留数据集原始地图名。
 */
export function mapDisplayNameForBuild(
  build: number | null | undefined,
  mapName: string | undefined,
): string | undefined {
  if (build !== OFFICIAL_BUILD || !mapName) return undefined

  const segments = mapName.trim().replace(/\\/g, '/').split('/').filter(Boolean)
  if (segments.some((segment) => segment === '.' || segment === '..')) return undefined
  if (segments[0]?.toLowerCase() === 'spaces') segments.shift()
  if (segments.length !== 1 || !/^[A-Za-z0-9_-]+$/.test(segments[0] ?? '')) return undefined

  const displayName = DISPLAY_NAMES[segments[0]]
  return typeof displayName === 'string' && displayName.trim() ? displayName : undefined
}
