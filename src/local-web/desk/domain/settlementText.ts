/**
 * D30 TP19 R1：结算卡的玩家可读文案（纯函数，便于单测）。
 *
 * 两条规则：
 * 1. 结算条目的 `label` 缺失时按**条目类型**给可读未知词（未知勋带／未知勋章），
 *    不把内部 `key` 当名称显示；已有 `label` 原样保留，它可能是合法的游戏内名称。
 * 2. 结束原因是内部枚举；只翻译已确认取值，其余统一「结束原因未记录」，
 *    原始值不进入普通正文、title 或 aria。
 */
import { strings } from '../strings'

export type SettlementItemKind = 'ribbon' | 'achievement'

/** `key` 仅用于调用方对齐条目身份，**不参与**展示文字。 */
export function settlementItemLabel(
  item: { label?: string; key: string },
  kind: SettlementItemKind,
): string {
  const label = item.label?.trim()
  if (label) return label
  return kind === 'achievement' ? strings.unknownAchievement : strings.unknownRibbon
}

/**
 * 结束原因的真实取值口径：只来自上游 `FinishType::name()`
 * （`third_party/wows-toolkit/crates/wows-core/src/game_types.rs`，由 `wbr-core/parser.rs`
 * 序列化）。只翻译名称／描述能确认语义的值；`UNKNOWN`／`FAILURE`／`TECHNICAL`
 * 无玩家可确认结论，一律「结束原因未记录」，不按字面自造含义（上游不存在 SURRENDER）。
 */
export function presentFinishReason(rawValue: string | undefined): string {
  const reason = rawValue?.trim()
  if (!reason) return strings.settlementFinishUnknown
  const normalized = reason.replace(/^Known\((.*)\)$/i, '$1').replace(/[ -]/g, '_').toUpperCase()
  if (normalized === 'TIMEOUT') return strings.settlementFinishTimeout
  if (normalized === 'SCORE' || normalized === 'SCORE_EXCESS') return strings.settlementFinishScore
  if (normalized === 'SCORE_ON_TIMEOUT') return strings.settlementFinishScoreOnTimeout
  if (normalized === 'EXTERMINATION') return strings.settlementFinishExtermination
  if (normalized === 'BASE') return strings.settlementFinishBase
  if (normalized === 'SCORE_ZERO') return strings.settlementFinishScoreZero
  if (normalized === 'PVE_MAIN_TASK_SUCCEEDED') return strings.settlementFinishPveTaskSucceeded
  if (normalized === 'PVE_MAIN_TASK_FAILED') return strings.settlementFinishPveTaskFailed
  return strings.settlementFinishUnknown
}

/** 已确认的胜负同义值：**完整匹配**，不做子串匹配。 */
const WIN_VALUES = new Set(['victory', 'win', 'won', '胜利', '获胜'])
const LOSS_VALUES = new Set(['defeat', 'loss', 'lost', 'lose', '失败', '战败'])
const DRAW_VALUES = new Set(['draw', 'tie', '平局'])

export type SettlementResultTone = 'win' | 'loss' | 'draw' | 'unknown'

export interface SettlementResultText {
  text: string
  tone: SettlementResultTone
}

/**
 * 结算结果是否允许读取（`available`／`partial`）。
 *
 * 播放台与列表摘要共用同一门控，避免两处口径漂移。
 */
export function settlementAvailabilityAllowsResult(
  availability: string | null | undefined,
): boolean {
  return availability === 'available' || availability === 'partial'
}

/**
 * 胜负原值 → 可读结果；未知值返回 `null`（调用方再决定是否按阵营推导）。
 *
 * D34 R1 收紧：只接受已确认的完整同义值（大小写不敏感）。`not_victory`、`window`
 * 这类包含关键字的未知串不得被误判为胜负。
 */
export function presentSettlementResultValue(
  rawValue: string | null | undefined,
): SettlementResultText | null {
  const value = rawValue?.trim().toLocaleLowerCase()
  if (!value) return null
  if (WIN_VALUES.has(value)) return { text: strings.settlementWin, tone: 'win' }
  if (LOSS_VALUES.has(value)) return { text: strings.settlementLoss, tone: 'loss' }
  if (DRAW_VALUES.has(value)) return { text: strings.settlementDraw, tone: 'draw' }
  return null
}

/**
 * 阵营标识：只接受非负有限整数。
 *
 * `NaN`／`-1`／小数等异常值视为不可用，不参与胜负推导。
 */
export function validTeamId(value: number | null | undefined): number | undefined {
  return typeof value === 'number' && Number.isInteger(value) && value >= 0 ? value : undefined
}

/** 按胜方与本舰阵营推导胜负；任一侧不可用返回 `null`（不猜）。 */
export function presentSettlementTeamResult(
  winningTeamId: number | null | undefined,
  selfTeamId: number | null | undefined,
): SettlementResultText | null {
  const winner = validTeamId(winningTeamId)
  const own = validTeamId(selfTeamId)
  if (winner === undefined || own === undefined) return null
  return winner === own
    ? { text: strings.settlementWin, tone: 'win' }
    : { text: strings.settlementLoss, tone: 'loss' }
}
