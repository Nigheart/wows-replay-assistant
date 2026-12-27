import planeTypeTable from '../../../shared/plane-type-assets.json'
import type { PlaneTypeInfo } from './types'

/**
 * D22.M6：共享飞机类别图标表（`src/shared/plane-type-assets.json`，core／server／web 共用）。
 *
 * 输入是 core 真实合同经 adapter 归一后的 `{ species?, ammo?, category? }`：
 * - `species`／`ammo` 可缺省；`ammo` 为空表示「显式无弹药」（Scout 等），按无 ammo 处理；
 * - **`category` 必须存在且能匹配到条目，否则一律无映射、回退自绘**（不因缺类别就通配官方）。
 *
 * 匹配顺序（root 确认）：
 * 1. exact species + ammo；
 * 2. species 通配（表内该 species 的 `ammo` 缺省）；
 * 3. category-only 兜底（表内 `species` 缺省的条目，如 airsupport 通用图标）。
 *
 * 表内 `species` 可缺省（第 9 条 Airsupport 兜底）；输入 `species` 仍须有真实值才参与 1／2。
 */
export interface PlaneTypeAssetEntry {
  species?: string
  ammo?: string
  categories: string[]
  filename: string
  source_path: string
  mapping_basis?: string
}

const table = planeTypeTable as PlaneTypeAssetEntry[]

function normalize(value?: string): string | undefined {
  const trimmed = value?.trim().toLowerCase()
  return trimmed ? trimmed : undefined
}

export function matchPlaneTypeAsset(planeType?: PlaneTypeInfo): PlaneTypeAssetEntry | undefined {
  const category = normalize(planeType?.category)
  if (!category) return undefined
  const species = normalize(planeType?.species)
  const ammo = normalize(planeType?.ammo)
  const pool = table.filter((entry) => entry.categories.some((item) => normalize(item) === category))
  if (species) {
    const exact = ammo
      ? pool.find((entry) => normalize(entry.species) === species && normalize(entry.ammo) === ammo)
      : undefined
    if (exact) return exact
    const speciesFallback = pool.find((entry) => normalize(entry.species) === species && !normalize(entry.ammo))
    if (speciesFallback) return speciesFallback
  }
  return pool.find((entry) => !normalize(entry.species))
}

export function planeTypeAssetEntries(): PlaneTypeAssetEntry[] {
  return table.slice()
}
