/**
 * 本地数据包资源清单（D26 TP11，2026-10-22 图标回归修复；D29 版本分流）。
 *
 * 只做纯统计：包内资源按 key 前缀归类。D35 起界面不再展示包内资源数量／版本等工程
 * 说明，统计结果仅作为内部记录保留。
 */

export interface LocalAssetInventory {
  /** 地形底图数量（`terrain/<basename>.png`）。 */
  terrain: number
  /** 舰种图标数量（`roster-type-icons/*.png`）。 */
  rosterTypeIcons: number
  /** 舰船剪影数量（`ship-silhouettes/*.png`）。 */
  shipSilhouettes: number
  /** 其它白名单资源数量（当前包合同不收集，保留计数以便说明）。 */
  other: number
  total: number
}

/** 按 `assets[].key` 前缀统计包内资源；大小写不敏感。 */
export function summarizeLocalAssets(assets: readonly { key: string }[]): LocalAssetInventory {
  let terrain = 0
  let rosterTypeIcons = 0
  let shipSilhouettes = 0
  let other = 0
  for (const asset of assets) {
    const key = asset.key.toLowerCase()
    if (key.startsWith('terrain/')) terrain += 1
    else if (key.startsWith('roster-type-icons/')) rosterTypeIcons += 1
    else if (key.startsWith('ship-silhouettes/')) shipSilhouettes += 1
    else other += 1
  }
  return { terrain, rosterTypeIcons, shipSilhouettes, other, total: assets.length }
}
