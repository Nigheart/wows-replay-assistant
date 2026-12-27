import { presentConsumableKind, presentShipClass, strings } from '../strings'

declare global {
  interface ImportMetaEnv {
    readonly DEV: boolean
  }

  interface ImportMeta {
    readonly env: ImportMetaEnv
  }
}

export const ICON_KINDS = [
  'class',
  'kill',
  'consumable',
  'ribbon',
  'achievement',
  'silhouette',
  'map',
] as const

export type IconKind = typeof ICON_KINDS[number]

export interface ResolvedLocalAsset {
  src: string
  label: string
  official: true
}

interface AssetSpec {
  file: string
  label?: string
}

const LOCAL_PREVIEW_BASE = '/__local-preview-assets__'

const classAssets: Record<string, AssetSpec> = {
  AIRCARRIER: { file: 'roster-type-icons/aircarrier.png' },
  CARRIER: { file: 'roster-type-icons/aircarrier.png' },
  BATTLESHIP: { file: 'roster-type-icons/battleship.png' },
  CRUISER: { file: 'roster-type-icons/cruiser.png' },
  DESTROYER: { file: 'roster-type-icons/destroyer.png' },
  SUBMARINE: { file: 'roster-type-icons/submarine.png' },
}

const shipIconFiles: Record<string, string> = {
  Battleship: 'Battleship',
  Cruiser: 'Cruiser',
  Destroyer: 'Destroyer',
  AirCarrier: 'AirCarrier',
  Carrier: 'AirCarrier',
  Submarine: 'Submarine',
  Auxiliary: 'Auxiliary',
}

const killCauseAssets: Record<string, AssetSpec> = {
  AERIALDEPTHCHARGE: { file: 'kill-icons/icon_frag_depthbomb.png', label: '航空深水炸弹' },
  AERIALROCKET: { file: 'kill-icons/icon_frag_rocket.png', label: '航空火箭弹' },
  AERIALTORPEDO: { file: 'kill-icons/icon_frag_torpedo.png', label: '航空鱼雷' },
  APSHELL: { file: 'kill-icons/icon_frag_main_caliber.png', label: '穿甲弹' },
  ARTILLERY: { file: 'kill-icons/icon_frag_main_caliber.png', label: '火炮' },
  CSSHELL: { file: 'kill-icons/icon_frag_main_caliber.png', label: '半穿甲弹' },
  DEPTHCHARGE: { file: 'kill-icons/icon_frag_depthbomb.png', label: '深水炸弹' },
  DETONATION: { file: 'kill-icons/icon_frag_detonate.png', label: '弹药库殉爆' },
  DIVEBOMBER: { file: 'kill-icons/icon_frag_bomb.png', label: '航空炸弹' },
  FIRE: { file: 'kill-icons/icon_frag_burning.png', label: '火灾' },
  FLOODING: { file: 'kill-icons/icon_frag_flood.png', label: '进水' },
  HESHELL: { file: 'kill-icons/icon_frag_main_caliber.png', label: '高爆弹' },
  MISSILE: { file: 'kill-icons/icon_frag_missile.png', label: '导弹' },
  RAMMING: { file: 'kill-icons/icon_frag_ram.png', label: '撞击' },
  SECONDARIES: { file: 'kill-icons/icon_frag_atba.png', label: '副炮' },
  SKIPBOMBS: { file: 'kill-icons/icon_frag_skip.png', label: '跳弹轰炸' },
  TORPEDO: { file: 'kill-icons/icon_frag_torpedo.png', label: '鱼雷' },
}

const killIconAssets: Record<string, AssetSpec> = {
  ACID: { file: 'kill-icons/icon_frag_acid.png', label: '酸性伤害' },
  ATBA: { file: 'kill-icons/icon_frag_atba.png', label: '副炮' },
  BOMB: { file: 'kill-icons/icon_frag_bomb.png', label: '航空炸弹' },
  BURNING: { file: 'kill-icons/icon_frag_burning.png', label: '火灾' },
  DEPTHBOMB: { file: 'kill-icons/icon_frag_depthbomb.png', label: '深水炸弹' },
  DETONATE: { file: 'kill-icons/icon_frag_detonate.png', label: '弹药库殉爆' },
  FEL: { file: 'kill-icons/icon_frag_fel.png', label: '特殊伤害' },
  FLOOD: { file: 'kill-icons/icon_frag_flood.png', label: '进水' },
  LASER: { file: 'kill-icons/icon_frag_laser.png', label: '激光' },
  MAIN_CALIBER: { file: 'kill-icons/icon_frag_main_caliber.png', label: '主炮' },
  MINE: { file: 'kill-icons/icon_frag_mine.png', label: '水雷' },
  MISSILE: { file: 'kill-icons/icon_frag_missile.png', label: '导弹' },
  NAVAL_MINE: { file: 'kill-icons/icon_frag_naval_mine.png', label: '海雷' },
  OCTAGON: { file: 'kill-icons/icon_frag_octagon.png', label: '特殊伤害' },
  PORTAL: { file: 'kill-icons/icon_frag_portal.png', label: '特殊伤害' },
  RAM: { file: 'kill-icons/icon_frag_ram.png', label: '撞击' },
  ROCKET: { file: 'kill-icons/icon_frag_rocket.png', label: '火箭弹' },
  SKIP: { file: 'kill-icons/icon_frag_skip.png', label: '跳弹轰炸' },
  TORPEDO: { file: 'kill-icons/icon_frag_torpedo.png', label: '鱼雷' },
  WAVE: { file: 'kill-icons/icon_frag_wave.png', label: '波浪攻击' },
}

const consumableAssets: Record<string, AssetSpec> = {
  CALLFIGHTERS: { file: 'consumable-icons/consumable_PCY004_Fighter.png', label: '呼叫战斗机' },
  CATAPULTFIGHTER: { file: 'consumable-icons/consumable_PCY004_Fighter.png', label: '弹射战斗机' },
  DAMAGECONTROL: { file: 'consumable-icons/consumable_PCY001_CrashCrew.png', label: '损管' },
  DEFENSIVEANTIAIRCRAFT: { file: 'consumable-icons/consumable_PCY003_AirDefenseDisp.png', label: '防空弹幕' },
  ENHANCEDRUDDERS: { file: 'consumable-icons/consumable_PCY046_FastDeepRudders.png', label: '强化舵' },
  HYDROACOUSTICSEARCH: { file: 'consumable-icons/consumable_PCY008_SonarSearch.png', label: '水声搜索' },
  HYDROPHONE: { file: 'consumable-icons/consumable_PCY045_Hydrophone.png', label: '水听器' },
  MAINBATTERYRELOADBOOSTER: { file: 'consumable-icons/consumable_PCY021_ArtilleryBooster.png', label: '主炮装填助推' },
  RADAR: { file: 'consumable-icons/consumable_PCY019_RLSSearch.png', label: '雷达' },
  REGENERATEHEALTH: { file: 'consumable-icons/consumable_PCY002_RegenCrew.png', label: '维修小组' },
  REPAIRPARTY: { file: 'consumable-icons/consumable_PCY002_RegenCrew.png', label: '维修小组' },
  SMOKE: { file: 'consumable-icons/consumable_PCY006_SmokeGenerator.png', label: '发烟器' },
  SPEEDBOOST: { file: 'consumable-icons/consumable_PCY007_SpeedBooster.png', label: '引擎增压' },
  SPOTTINGAIRCRAFT: { file: 'consumable-icons/consumable_PCY005_Spotter.png', label: '侦察机' },
  SUBMARINESURVEILLANCE: { file: 'consumable-icons/consumable_PCY048_SubmarineLocator.png', label: '潜艇搜索' },
  TORPEDORELOADBOOSTER: { file: 'consumable-icons/consumable_PCY017_TorpedoReloader.png', label: '鱼雷装填助推' },
  // These exact normalized names are also used by the existing front-end labels.
  RADAR_KIND: { file: 'consumable-icons/consumable_PCY019_RLSSearch.png', label: '雷达' },
  HYDROACOUSTIC_SEARCH: { file: 'consumable-icons/consumable_PCY008_SonarSearch.png', label: '水声搜索' },
  ENGINE_BOOST: { file: 'consumable-icons/consumable_PCY007_SpeedBooster.png', label: '引擎增压' },
  SMOKE_GENERATOR: { file: 'consumable-icons/consumable_PCY006_SmokeGenerator.png', label: '发烟器' },
  REPAIR_PARTY: { file: 'consumable-icons/consumable_PCY002_RegenCrew.png', label: '维修小组' },
  DEFENSIVE_AA_FIRE: { file: 'consumable-icons/consumable_PCY003_AirDefenseDisp.png', label: '防空弹幕' },
  FIGHTER: { file: 'consumable-icons/consumable_PCY004_Fighter.png', label: '战斗机' },
  SPOTTER: { file: 'consumable-icons/consumable_PCY005_Spotter.png', label: '侦察机' },
}

const normalRibbonSuffixes = new Set([
  'acid', 'acoustic_hit', 'assist', 'base_capture_assist', 'base_capture', 'base_defense',
  'bomb', 'building_kill', 'burn', 'citadel', 'crit', 'dbomb_mine', 'dbomb',
  'demining_mine', 'demining_minefield', 'demining', 'detected', 'drop', 'flood', 'frag',
  'main_caliber', 'mine', 'missile', 'phaser_laser', 'plane', 'rocket', 'secondary_caliber',
  'shield', 'splane', 'suppressed', 'torpedo', 'wave',
])

const subRibbonSuffixes = new Set([
  'acoustic_hit_vehicle_block', 'acoustic_hit_vehicle_curr', 'acoustic_hit_vehicle_new',
  'base_capture_assist', 'base_capture', 'base_defense', 'bomb_bulge', 'bomb_no_penetration',
  'bomb_over_penetration', 'bomb_penetration', 'bomb_ricochet', 'bomb', 'bulge', 'burn',
  'citadel', 'crit', 'dbomb_full_damage', 'dbomb_partial_damage', 'flood', 'frag',
  'main_caliber_no_penetration', 'main_caliber_over_penetration', 'main_caliber_penetration',
  'main_caliber_ricochet', 'main_caliber', 'plane', 'rocket_bulge', 'rocket_no_penetration',
  'rocket_over_penetration', 'rocket_penetration', 'rocket_ricochet', 'secondary_caliber',
  'shield_hit', 'shield_removed', 'suppressed', 'torpedo', 'wave_cut_wave',
  'wave_hit_vehicle', 'wave_kill_torpedo',
])

const liveRibbonKeys = new Set([
  'ASSIST', 'BASE_DEFENSE', 'BULGE', 'CITADEL', 'CRIT', 'DETECTED', 'FRAG',
  'MAIN_CALIBER_NO_PENETRATION', 'MAIN_CALIBER_OVER_PENETRATION', 'MAIN_CALIBER_PENETRATION',
  'MAIN_CALIBER_RICOCHET', 'PLANE', 'SECONDARY_CALIBER',
])

const liveRibbonSubribbonKeys = new Set([
  'BULGE', 'MAIN_CALIBER_NO_PENETRATION', 'MAIN_CALIBER_OVER_PENETRATION',
  'MAIN_CALIBER_PENETRATION', 'MAIN_CALIBER_RICOCHET',
])

/** Convert the live-stat enum key into the existing explicitly selected ribbon asset form. */
export function liveRibbonAssetKey(rawName: string): string {
  const normalized = normalizeIdentifier(rawName).replace(/^RIBBON_/i, '').toUpperCase()
  if (!liveRibbonKeys.has(normalized)) return rawName
  const suffix = (liveRibbonSubribbonKeys.has(normalized)||(!normalRibbonSuffixes.has(normalized.toLowerCase())&&subRibbonSuffixes.has(normalized.toLowerCase()))) ? '::subribbon' : '::ribbon'
  return `RIBBON_${normalized}${suffix}`
}

const ROUTED_ASSET_CATEGORIES = new Set([
  'roster-type-icons', 'ship-icons', 'ship-silhouettes', 'kill-icons', 'consumable-icons', 'ribbon-icons', 'achievement-icons', 'plane-types',
])

function isRoutedAssetPath(file: string): boolean {
  const segments = file.split('/')
  const category = segments[0]
  if (!category || !ROUTED_ASSET_CATEGORIES.has(category)) return false
  if (category === 'ribbon-icons') {
    return segments.length === 2 || (segments.length === 3 && segments[1] === 'subribbons')
  }
  return segments.length === 2
}

function normalizeIdentifier(value?: string): string {
  const trimmed = value?.trim() ?? ''
  const known = /^Known\(([^()]+)\)$/i.exec(trimmed)
  return (known?.[1] ?? trimmed).replace(/\s+/g, '')
}

function resolveRibbon(identifier: string, subribbon?: boolean): AssetSpec | undefined {
  const match = /^RIBBON_([A-Z0-9_]+)$/i.exec(identifier)
  if (!match) return undefined
  const suffix = match[1].toLowerCase()
  if (subribbon === true && subRibbonSuffixes.has(suffix)) {
    return { file: `ribbon-icons/subribbons/subribbon_${suffix}.png` }
  }
  if (subribbon === false && normalRibbonSuffixes.has(suffix)) {
    return { file: `ribbon-icons/ribbon_${suffix}.png` }
  }
  if (subribbon === undefined) {

    if (normalRibbonSuffixes.has(suffix)) return { file: `ribbon-icons/ribbon_${suffix}.png` }
    if (subRibbonSuffixes.has(suffix)) return { file: `ribbon-icons/subribbons/subribbon_${suffix}.png` }
  }
  return undefined
}

const verifiedAchievementAssets: Record<string, AssetSpec> = {
  PCH005_SUPPORT: { file: 'achievement-icons/icon_achievement_SUPPORT.png' },
  PCH004_DREADNOUGHT: { file: 'achievement-icons/icon_achievement_DREADNOUGHT.png' },
  PCH016_FIRSTBLOOD: { file: 'achievement-icons/icon_achievement_FIRST_BLOOD.png' },
  PCH003_MAINCALIBER: { file: 'achievement-icons/icon_achievement_MAIN_CALIBER.png' },
  ICON_ACHIEVEMENT_SUPPORT_PNG: { file: 'achievement-icons/icon_achievement_SUPPORT.png' },
  ICON_ACHIEVEMENT_DREADNOUGHT_PNG: { file: 'achievement-icons/icon_achievement_DREADNOUGHT.png' },
  ICON_ACHIEVEMENT_FIRST_BLOOD_PNG: { file: 'achievement-icons/icon_achievement_FIRST_BLOOD.png' },
  ICON_ACHIEVEMENT_MAIN_CALIBER_PNG: { file: 'achievement-icons/icon_achievement_MAIN_CALIBER.png' },
}

function resolveAchievement(identifier: string): AssetSpec | undefined {
  // These settlement ids and filenames are cross-checked against summary.json
  // and the extracted achievement-icons/mapping.json for the Maine sample.
  return verifiedAchievementAssets[identifier.toUpperCase()]
}

function lookupAsset(kind: IconKind, rawName?: string, subribbon?: boolean): AssetSpec | undefined {
  const identifier = normalizeIdentifier(rawName)
  if (!identifier) return undefined
  const canonical = identifier.toUpperCase()

  switch (kind) {
    case 'class':
      return classAssets[canonical]
    case 'kill':
      return killCauseAssets[canonical] ?? killIconAssets[canonical]
    case 'consumable':
      return consumableAssets[canonical]
    case 'ribbon':
      return resolveRibbon(identifier, subribbon)
    case 'achievement':
      return resolveAchievement(identifier)
    case 'map':
      // Root-level minimap files are not exposed by the dev-only asset plugin.
      return undefined
    case 'silhouette':
      // The key comes from the parsed vehicle index; both the API whitelist and DEV bridge
      // restrict the request to one safe filename under ship-silhouettes/.
      return /^[A-Z0-9_-]+$/.test(canonical)
        ? { file: `ship-silhouettes/${canonical}.png`, label: strings.shipSilhouetteLabel }
        : undefined
  }
}

export function assetLabel(kind: IconKind, name?: string, subribbon?: boolean): string {
  const identifier = normalizeIdentifier(name)
  const asset = lookupAsset(kind, name, subribbon)
  if (asset?.label) return asset.label

  switch (kind) {
    case 'class':
      return presentShipClass(identifier || undefined)
    case 'kill':
      return '击沉原因不可得'
    case 'consumable':
      return presentConsumableKind(identifier) ?? strings.unknownConsumableType
    case 'ribbon':
      return '勋带图标不可得'
    case 'achievement':
      return '成就图标不可得'
    case 'silhouette':
      return '舰船剪影不可得'
    case 'map':
      return '海图资源不可得'
  }
}

/**
 * 官方资源基址（D20.M3）。
 *
 * 开发态由 Vite 的本机预览桥提供，生产态由服务端只读白名单路由提供；两者共享同一
 * `<category>/<file>` 形状（见 `.scratch/dev/d20/core-contract.md` §3.2）。是否可用不再
 * 受 `import.meta.env.DEV` 硬限制：由 `/api/assets/official/status` 与逐项 404 共同决定，
 * 缺资源时逐项回退自绘。
 */
const OFFICIAL_ASSET_BASE = '/game'
// 本地版构建时封装原图，省去服务器状态探测。
export async function refreshOfficialAssetsAvailability(){return true}
export function officialAssetsBaseUrl(): string {
  return import.meta.env.DEV ? `${LOCAL_PREVIEW_BASE}/map` : OFFICIAL_ASSET_BASE
}

function officialAssetUrl(file: string): string {
  return `${officialAssetsBaseUrl()}/${file}`
}

/**
 * 底图 URL。
 *
 * 开发态预览桥把底图放在 `/terrain/`（与 `/map/` 资产目录不同层），生产态则由服务端
 * `/api/assets/official/files/terrain/` 提供；两者不能共用同一个拼接函数。
 */
function terrainUrl(basename: string): string {
  const encoded = encodeURIComponent(basename)
  return import.meta.env.DEV
    ? `${LOCAL_PREVIEW_BASE}/terrain/${encoded}.png`
    : `${OFFICIAL_ASSET_BASE}/terrain/${encoded}.png`
}

/** 纯路径规格：只做白名单映射，不含 URL 与可用性状态，供三种资源上下文复用。 */
export interface AssetFileSpec {
  file: string
  label: string
}

export function assetFileSpec(
  kind: IconKind,
  name?: string,
  options: { subribbon?: boolean } = {},
): AssetFileSpec | undefined {
  const asset = lookupAsset(kind, name, options.subribbon)
  if (!asset || !isRoutedAssetPath(asset.file)) return undefined
  return { file: asset.file, label: assetLabel(kind, name, options.subribbon) }
}

export function shipClassFileSpec(shipClass?: string): AssetFileSpec | undefined {
  if (!shipClass) return undefined
  const file = shipIconFiles[shipClass.trim()]
  const relativePath = file ? `ship-icons/${file}.svg` : undefined
  if (!relativePath || !isRoutedAssetPath(relativePath)) return undefined
  return { file: relativePath, label: presentShipClass(shipClass) }
}

/**
 * D22.M6：官方飞机类别图标（`plane-types/<filename>`）。
 *
 * 只接受共享表给出的文件名（单层 PNG），不接收任意路径。
 */
export function planeTypeFileSpec(filename?: string): AssetFileSpec | undefined {
  const trimmed = filename?.trim()
  if (!trimmed) return undefined
  if (!/^[A-Za-z0-9_.-]+\.png$/i.test(trimmed)) return undefined
  const relativePath = `plane-types/${trimmed}`
  if (!isRoutedAssetPath(relativePath)) return undefined
  return { file: relativePath, label: trimmed }
}

/** 底图 basename（去掉 `spaces/` 前缀，只接受单一安全 basename）。 */
export function terrainBasename(mapName?: string): string | undefined {
  if (!mapName) return undefined
  const segments = mapName.trim().replace(/\\/g, '/').split('/').filter(Boolean)
  if (segments.some((segment) => segment === '.' || segment === '..')) return undefined
  if (segments[0]?.toLowerCase() === 'spaces') segments.shift()
  if (segments.length !== 1) return undefined
  const basename = segments[segments.length - 1]
  if (!basename || !/^[A-Za-z0-9_-]+$/.test(basename)) return undefined
  return basename
}

export function resolveLocalAsset(
  kind: IconKind,
  name?: string,
  options: { subribbon?: boolean } = {},
): ResolvedLocalAsset | undefined {

  const spec = assetFileSpec(kind, name, options)
  if (!spec) return undefined
  return { src: officialAssetUrl(spec.file), label: spec.label, official: true }
}

export function resolveLocalShipAsset(shipClass?: string): ResolvedLocalAsset | undefined {

  const spec = shipClassFileSpec(shipClass)
  if (!spec) return undefined
  return { src: officialAssetUrl(spec.file), label: spec.label, official: true }
}

/**
 * D22.M6：官方飞机类别图标 URL。
 *
 * 资源根不可用或文件名非法时返回 undefined，调用方必须回退自绘且不得标记为官方。
 */
export function resolvePlaneTypeAsset(filename?: string): ResolvedLocalAsset | undefined {

  const spec = planeTypeFileSpec(filename)
  if (!spec) return undefined
  return { src: officialAssetUrl(spec.file), label: spec.label, official: true }
}

export function resolveLocalTerrain(mapName?: string): string | undefined {

  const basename = terrainBasename(mapName)
  if (!basename) return undefined
  // 可用性由资源服务逐项核定；未提取的地图会 404 并按无底图状态显示战术网格。
  return terrainUrl(basename)
}
