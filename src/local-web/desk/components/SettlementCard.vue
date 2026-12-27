<script setup lang="ts">
import { computed } from 'vue'
import type { ReplayDataset, SettlementField, SettlementItem } from '../domain/types'
import { shipTierLabel } from '../domain/deskPresentation'
import { settlementItemLabel, presentFinishReason, presentSettlementResultValue, presentSettlementTeamResult, settlementAvailabilityAllowsResult, type SettlementItemKind } from '../domain/settlementText'
import { presentGameMode, presentGameType, strings } from '../strings'
import IconGlyph from './IconGlyph.vue'

/**
 * 最终结算（D22.F1／F2）。
 *
 * F1：按图 2 台账已记录的结构重排为「结果头（胜负 + 结束原因 + 玩家身份）」、
 * 「地图／模式／开局时间」、「在战斗中获得」、「战斗表现」；无来源字段整块不渲染，
 * 不再用 `—` 占位；图 2 中含义未确认的元素（绿色星形收益、数字 2 图形）不猜、不显示，
 * 氏族 tag 无字段也不显示。
 * F2：只显示长条勋带（去掉击穿／过穿／碎弹／跳弹等子勋带），图标 96px 宽，
 * 数量在图标内部右下角，名称在图标下方，优先单排、放不下换行。
 */
const props = defineProps<{ dataset: ReplayDataset }>()

const ownShip = computed(() => props.dataset.roster.find((entry) => entry.isOwnShip))
const ownResult = computed(() => props.dataset.settlement.players.find((player) => player.objectId === ownShip.value?.objectId))
/**
 * 结束原因：只翻译已确认枚举；其他原始值不当作正文，也不进 title／aria。
 * 原始值若将来需要排查，必须放进明确标注且默认折叠的排查详情（D30 TP19 R1）。
 */
const finishReasonText = computed(() => presentFinishReason(props.dataset.settlement.finishReason))
const result = computed(() => {
  const unknown = { text: strings.settlementResultUnknown, tone: 'unknown' as const }
  if (!settlementAvailabilityAllowsResult(props.dataset.settlement.availability)) return unknown
  // 只接受已确认的完整同义值；未命中再按阵营推导，仍未知才显示「胜负未记录」。
  return presentSettlementResultValue(props.dataset.settlement.finalResult)
    ?? presentSettlementTeamResult(props.dataset.settlement.winningTeamId, ownShip.value?.teamId)
    ?? unknown
})

/** D22.F1：字段不可见即不渲染；返回 undefined 表示「缺数据不显示」。 */
function visibleNumber(field: SettlementField<number> | undefined): string | undefined {
  if (!field || field.availability !== 'available' || field.value === undefined || !Number.isFinite(field.value)) return undefined
  return new Intl.NumberFormat('zh-CN').format(field.value)
}

function itemsFor(items: SettlementField<SettlementItem[]> | undefined): SettlementItem[] | undefined {
  if (items?.availability !== 'available' || !Array.isArray(items.value)) return undefined
  return items.value
}

/** D22.F2：图标下方显示短名；结算原始描述较长，只放在 title／aria 里。 */
function itemLabel(item: SettlementItem, kind: SettlementItemKind): string {
  return settlementItemLabel(item, kind)
}

function itemTitle(item: SettlementItem, kind: SettlementItemKind): string {
  const description = item.description?.trim()
  return description
    ? `${itemLabel(item, kind)} × ${item.count} · ${description}`
    : `${itemLabel(item, kind)} × ${item.count}`
}

/** D22.F2：只保留长条勋带；击穿／过穿／碎弹／跳弹按结算原始 key 硬排除。 */
const PENETRATION_KEYS = new Set([
  'RIBBON_MAIN_CALIBER_PENETRATION',
  'RIBBON_MAIN_CALIBER_OVER_PENETRATION',
  'RIBBON_MAIN_CALIBER_NO_PENETRATION',
  'RIBBON_MAIN_CALIBER_RICOCHET',
])
const allRibbons = computed(() => itemsFor(ownResult.value?.ribbons))
const ribbons = computed(() => allRibbons.value?.filter((item) => item.isSubribbon !== true && !PENETRATION_KEYS.has(item.key)))
const achievements = computed(() => itemsFor(ownResult.value?.achievements))

const tierText = computed(() => shipTierLabel(ownShip.value?.shipTier, ownShip.value?.isSupership))
const damageText = computed(() => visibleNumber(ownResult.value?.damage))
const killsText = computed(() => visibleNumber(ownResult.value?.kills))
const baseXpText = computed(() => visibleNumber(props.dataset.settlement.selfRewards.baseXp))
const totalXpText = computed(() => visibleNumber(props.dataset.settlement.selfRewards.totalXp))
const creditsText = computed(() => visibleNumber(props.dataset.settlement.selfRewards.credits))

/** 「在战斗中获得」只放有来源的收益；银币／自由经验／倍率缺数据即整项不显示。 */
interface EarnedItem { key: string; label: string; value: string }
const earnedItems = computed<EarnedItem[]>(() => {
  const items: EarnedItem[] = []
  if (totalXpText.value !== undefined) items.push({ key: 'total-xp', label: strings.settlementEarnedXp, value: totalXpText.value })
  if (creditsText.value !== undefined) items.push({ key: 'credits', label: strings.settlementEarnedCredits, value: creditsText.value })
  if (baseXpText.value !== undefined) items.push({ key: 'base-xp', label: strings.settlementBaseXp, value: baseXpText.value })
  return items
})

const earnedAchievements = computed(() => achievements.value ?? [])

const identityLine = computed(() => [
  ownShip.value?.playerName || strings.playerUnknown,
  tierText.value,
  ownShip.value?.shipName || strings.shipNameUnknown,
].filter((part): part is string => !!part).join(' · '))
</script>

<template>
  <section class="settlement-card" aria-labelledby="settlement-title">
    <header class="settlement-card__head">
      <div class="settlement-card__result" :class="`is-${result.tone}`">
        <p class="settlement-card__eyebrow">{{ strings.settlementCard }}</p>
        <h2 id="settlement-title">{{ result.text }}</h2>
        <p class="settlement-card__finish">{{ finishReasonText }}</p>
        <p class="settlement-card__identity">{{ identityLine }}</p>
      </div>
      <div class="settlement-card__context">
        <span>{{ dataset.metadata.mapDisplayName || strings.metadataUnavailable }}</span>
        <span>{{ presentGameType(dataset.metadata.gameType) || presentGameMode(dataset.metadata.gameMode) || strings.metadataUnavailable }}</span>
        <span v-if="dataset.metadata.startTimeRaw">{{ dataset.metadata.startTimeRaw }}</span>
      </div>
    </header>

    <section v-if="earnedItems.length || earnedAchievements.length" class="earned-block" :aria-label="strings.settlementEarned">
      <h3>{{ strings.settlementEarned }}</h3>
      <dl v-if="earnedItems.length" class="earned-row">
        <div v-for="item in earnedItems" :key="item.key" class="earned-stat">
          <dt>{{ item.label }}</dt>
          <dd>{{ item.value }}</dd>
        </div>
      </dl>
      <ul v-if="earnedAchievements.length" class="earned-achievements">
        <li v-for="item in earnedAchievements" :key="`achievement-${item.key}`" class="earned-achievement">
          <IconGlyph kind="achievement" :asset-key="item.key" :label="itemLabel(item, 'achievement')" :size="44" />
          <span>{{ itemLabel(item, 'achievement') }}</span>
          <small v-if="item.count > 1">×{{ item.count }}</small>
        </li>
      </ul>
    </section>

    <section class="combat-block" :aria-label="`${strings.ownShip}${strings.settlementBattlePerformance}`">
      <h3>{{ strings.settlementBattlePerformance }}</h3>
      <dl class="combat-stats">
        <div v-if="damageText !== undefined" class="combat-stat combat-stat--primary">
          <dt>{{ strings.settlementDamage }}</dt>
          <dd>{{ damageText }}</dd>
        </div>
        <div v-if="killsText !== undefined" class="combat-stat">
          <dt>{{ strings.settlementKills }}</dt>
          <dd>{{ killsText }}</dd>
        </div>
      </dl>
    </section>

    <section v-if="ribbons === undefined || ribbons.length" class="result-list" aria-labelledby="ribbon-title">
      <h3 id="ribbon-title">{{ strings.settlementRibbons }}</h3>
      <ul v-if="ribbons?.length" class="ribbon-row">
        <!-- D22.F2：96px 宽长条勋带，数量在内部右下，名称在下方。 -->
        <li v-for="item in ribbons" :key="`ribbon-${item.key}`" class="ribbon-item" :aria-label="`${itemLabel(item, 'ribbon')} × ${item.count}`" :title="itemTitle(item, 'ribbon')">
          <span class="ribbon-item__icon">
            <IconGlyph kind="ribbon" :asset-key="item.isSubribbon ? `${item.key}::subribbon` : item.isSubribbon === false ? `${item.key}::ribbon` : item.key" :label="itemLabel(item, 'ribbon')" :width="96" :height="28" />
            <b class="ribbon-item__count">×{{ item.count }}</b>
          </span>
          <span class="ribbon-item__name">{{ itemLabel(item, 'ribbon') }}</span>
        </li>
      </ul>
      <p v-else class="result-empty">{{ strings.settlementNoRibbons }}</p>
    </section>
  </section>
</template>

<style scoped>
.settlement-card {
  --card-ink: #e4edf0;
  --card-muted: #a9bbc1;
  --card-border: rgba(201, 221, 225, .15);
  color: var(--card-ink);
  overflow: hidden;
  border: 1px solid var(--card-border);
  background: #142c36;
  box-shadow: inset 0 1px rgba(255, 255, 255, .035);
}

.settlement-card__head {
  display: flex;
  min-height: 112px;
  align-items: center;
  justify-content: space-between;
  gap: 24px;
  padding: 18px 22px;
  border-bottom: 1px solid var(--card-border);
  background:
    linear-gradient(90deg, rgba(37, 70, 81, .72), transparent 64%),
    repeating-linear-gradient(0deg, transparent 0 47px, rgba(255, 255, 255, .025) 48px);
}

.settlement-card__eyebrow,
.settlement-card h3 {
  margin: 0;
  color: #c6d4d8;
  font-size: .9rem;
  font-weight: 700;
  letter-spacing: .04em;
}

.settlement-card__result h2 { margin: 1px 0 0; font-size: clamp(2rem, 4.4vw, 3rem); line-height: 1.05; letter-spacing: -.04em; }
.settlement-card__result.is-loss h2 { color: #eea195; }
.settlement-card__result.is-win h2 { color: #d9c379; }
.settlement-card__result.is-draw h2 { color: #b7c6cb; }
.settlement-card__finish { margin: 6px 0 0; color: var(--card-muted); font-size: .86rem; }
.settlement-card__identity { margin: 4px 0 0; color: #dce6e6; font-size: .86rem; }

.settlement-card__context { display: grid; gap: 4px; justify-items: end; color: #c5d1d5; font-size: .84rem; text-align: right; }

.earned-block, .combat-block, .result-list { padding: 14px 22px; border-bottom: 1px solid var(--card-border); }
.result-list:last-child { border-bottom: 0; }
.settlement-card h3 { margin-bottom: 9px; font-size: .95rem; }

.earned-row { display: flex; flex-wrap: wrap; align-items: baseline; gap: 8px 26px; margin: 0; }
.earned-stat { display: flex; align-items: baseline; gap: 8px; }
.earned-stat dt { color: var(--card-muted); font-size: .82rem; }
.earned-stat dd { margin: 0; color: #f2f4f4; font-size: 1.32rem; font-weight: 700; font-variant-numeric: tabular-nums; }
.earned-achievements { display: flex; flex-wrap: wrap; gap: 10px 16px; margin: 10px 0 0; padding: 0; list-style: none; }
.earned-achievement { display: grid; justify-items: center; gap: 3px; min-width: 76px; color: #d4c891; text-align: center; }
.earned-achievement span { overflow-wrap: anywhere; font-size: .76rem; line-height: 1.25; }
.earned-achievement small { color: var(--card-muted); }

.combat-stats { display: flex; flex-wrap: wrap; align-items: flex-end; gap: 10px 34px; margin: 0; }
.combat-stat { display: grid; gap: 3px; }
.combat-stat dt { color: var(--card-muted); font-size: .82rem; }
.combat-stat dd { margin: 0; font-size: 1.32rem; font-weight: 700; font-variant-numeric: tabular-nums; }
.combat-stat--primary dd { font-size: clamp(1.9rem, 3.6vw, 2.6rem); line-height: 1; letter-spacing: -.03em; }

.ribbon-row { display: flex; flex-wrap: wrap; gap: 12px 16px; margin: 0; padding: 0; list-style: none; }
.ribbon-item { display: grid; width: 96px; gap: 4px; }
.ribbon-item__icon { position: relative; display: block; width: 96px; height: 28px; }
.ribbon-item__icon :deep(.icon-glyph) { width: 96px; height: 28px; }
.ribbon-item__count { position: absolute; right: 2px; bottom: 0; color: #fff; font: 700 12px var(--mono, monospace); line-height: 1; text-shadow: 0 1px 2px #000a, 0 0 3px #0008; pointer-events: none; }
.ribbon-item__name { overflow: hidden; color: #c6d4d8; font-size: .74rem; line-height: 1.25; text-overflow: ellipsis; text-align: center; }
.result-empty { margin: 0; color: #91a4aa; font-size: .84rem; }

@media (max-width: 600px) {
  .settlement-card__head { align-items: flex-start; flex-direction: column; gap: 12px; padding: 16px; }
  .settlement-card__context { justify-items: start; text-align: left; }
  .earned-block, .combat-block, .result-list { padding: 12px 16px; }
}
</style>
