export interface ShipClassLike {
  shipClass?: string
}

const shipClassOrder: Record<string, number> = {
  aircarrier: 0,
  carrier: 0,
  battleship: 1,
  cruiser: 2,
  destroyer: 3,
  submarine: 4,
}

function shipClassRank(entry: ShipClassLike): number {
  return shipClassOrder[entry.shipClass?.toLowerCase() ?? ''] ?? 5
}

/**
 * 按舰种排列，同舰种保持原始稳定顺序。
 *
 * `mirror` 只反转**舰种分组**的先后，不反转同舰种内部顺序：顶部两个队列要按
 * 「航母靠边、驱逐靠中心」对齐，敌方队列需与己方镜像，但同一舰种的相对次序
 * 必须与回放原始顺序一致（D20.H1）。
 */
export function orderShipsByClass<T extends ShipClassLike>(
  entries: readonly T[],
  options: { mirror?: boolean } = {},
): T[] {
  const ordered = entries
    .map((entry, index) => ({ entry, index }))
    .sort((left, right) => {
      const leftRank = shipClassRank(left.entry)
      const rightRank = shipClassRank(right.entry)
      if (leftRank !== rightRank) return leftRank - rightRank
      return left.index - right.index
    })
    .map(({ entry }) => entry)

  if (!options.mirror) return ordered

  const groups = new Map<number, T[]>()
  for (const entry of ordered) {
    const rank = shipClassRank(entry)
    const group = groups.get(rank)
    if (group) group.push(entry)
    else groups.set(rank, [entry])
  }
  return [...groups.keys()]
    .sort((left, right) => right - left)
    .flatMap((rank) => groups.get(rank) ?? [])
}

const ROMAN_TIERS = ['I', 'II', 'III', 'IV', 'V', 'VI', 'VII', 'VIII', 'IX', 'X'] as const

/**
 * 名单舰级文案（D20.R1）。
 *
 * 数据来自 core 的可选字段 `ship_tier` / `is_supership`，缺失即不显示：
 * 超舰级用 `★` 替代 `XI`，1—10 用罗马数字；`11` 在不是超舰级时按数据真值显示
 * `XI`，绝不按舰名、实体 id 或数组顺序推断，也不补 0。
 */
export function shipTierLabel(tier: number | null | undefined, isSupership: boolean | null | undefined): string | undefined {
  if (isSupership === true) return '★'
  if (tier === null || tier === undefined || !Number.isInteger(tier) || tier <= 0) return undefined
  if (tier <= ROMAN_TIERS.length) return ROMAN_TIERS[tier - 1]
  if (tier === 11) return 'XI'
  return String(tier)
}

export function hpPercent(current: number | undefined, maximum: number | undefined): number | undefined {
  if (current === undefined || maximum === undefined || !Number.isFinite(current) || !Number.isFinite(maximum) || maximum <= 0) return undefined
  return Math.max(0, Math.min(100, (current / maximum) * 100))
}

/**
 * 回放速度原值与图面位移换算出的放大节数近似一致。
 * 游戏舰船移动按 5.22 倍缩放，显示值保留至整节。
 */
export function replaySpeedKnots(raw: number | undefined): number | undefined {
  return raw !== undefined && Number.isFinite(raw) && raw >= 0 ? raw / 5.22 : undefined
}

/** Reject guessed, absent, or malformed targets before drawing score progress. */
export function hasTrustedScoreTarget(target: number | undefined, source: string | undefined): boolean {
  return target !== undefined && Number.isFinite(target) && target > 0 && !!source?.trim()
}

/** A score bar is meaningful only with a finite sample and a sourced positive target. */
export function scoreProgressPercent(score: number | undefined, target: number | undefined, source: string | undefined): number | undefined {
  if (score === undefined || !Number.isFinite(score) || !hasTrustedScoreTarget(target, source)) return undefined
  if (target === undefined) return undefined
  return Math.max(0, Math.min(100, (score / target) * 100))
}

export function burningSectionCount(mask: number | undefined): number | undefined {
  if (mask === undefined || !Number.isInteger(mask) || mask < 0 || mask > 0b1111) return undefined
  let remaining = mask
  let count = 0
  while (remaining > 0) {
    count += remaining & 1
    remaining >>>= 1
  }
  return count
}
